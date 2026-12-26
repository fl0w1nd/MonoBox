use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use core_client::proto;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

// Matches sing-box's 3,000-line attached log buffer.
pub const MAX_LINES: usize = 3000;

// This range starts above the startup output, whose sequence numbers count up from zero.
pub const LOG_FIRST_SEQ: u64 = 1 << 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = LogLevel)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl Level {
    pub const ALL: [Level; 6] = [Level::Trace, Level::Debug, Level::Info, Level::Warn, Level::Error, Level::Fatal];

    pub fn from_proto(level: proto::LogLevel) -> Self {
        use proto::LogLevel as L;
        match level {
            L::Trace => Self::Trace,
            L::Debug => Self::Debug,
            L::Info => Self::Info,
            L::Warn => Self::Warn,
            L::Error => Self::Error,
            L::Fatal | L::Panic => Self::Fatal,
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Some(match label {
            "TRACE" => Self::Trace,
            "DEBUG" => Self::Debug,
            "INFO" => Self::Info,
            "WARN" => Self::Warn,
            "ERROR" => Self::Error,
            "FATAL" | "PANIC" => Self::Fatal,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
            Self::Fatal => "FATAL",
        }
    }

    pub fn config_name(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Fatal => "fatal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub seq: u64,
    pub level: Level,
    pub elapsed: Option<u32>,
    pub text: Arc<str>,
    pub conn: Option<Conn>,
    pub tag: Option<Range<usize>>,
    pub colors: Vec<(Range<usize>, u8)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conn {
    pub id: u32,
    pub range: Range<usize>,
    pub id_range: Range<usize>,
}

impl Line {
    pub fn parse(seq: u64, level: Level, raw: &str) -> Self {
        let (plain, colors) = strip_ansi(raw);
        let (elapsed, start) = time_prefix(&plain);
        let text: Arc<str> = Arc::from(&plain[start..]);
        let colors = colors
            .into_iter()
            .filter(|(r, _)| r.end > start)
            .map(|(r, c)| (r.start.max(start) - start..r.end - start, c))
            .collect();
        let conn = conn_prefix(&text);
        let rest = conn.as_ref().map_or(0, |c| c.range.end + 1).min(text.len());
        let tag = tag_prefix(&text[rest..]).map(|r| r.start + rest..r.end + rest);
        Self { seq, level, elapsed, text, conn, tag, colors }
    }

    pub fn parse_output(seq: u64, raw: &str, previous: Option<Level>) -> Self {
        if raw.starts_with("panic: ") || raw.starts_with("fatal error: ") {
            return Self::parse(seq, Level::Fatal, raw);
        }
        let label = raw.bytes().take_while(u8::is_ascii_uppercase).count();
        if let Some(level) = Level::from_label(&raw[..label]).filter(|_| raw[label..].starts_with('[')) {
            return Self::parse(seq, level, raw);
        }
        Self::parse(seq, previous.unwrap_or(Level::Info), raw)
    }

    pub fn time_ms(&self, spawn_time_ms: Option<i64>) -> Option<i64> {
        Some(spawn_time_ms? + i64::from(self.elapsed?) * 1000)
    }

    pub fn to_plain(&self, spawn_time_ms: Option<i64>) -> String {
        let time = match (self.time_ms(spawn_time_ms), self.elapsed) {
            (Some(ms), _) => crate::format::clock(ms),
            (None, Some(s)) => format!("+{s}s"),
            (None, None) => String::new(),
        };
        let mut out = String::with_capacity(time.len() + self.text.len() + 8);
        if !time.is_empty() {
            out.push_str(&time);
            out.push(' ');
        }
        out.push_str(&format!("{:<5} ", self.level.name()));
        out.push_str(&self.text);
        out
    }

    pub fn color_at(&self, at: usize) -> Option<u8> {
        self.colors.iter().find(|(r, _)| r.start <= at && at < r.end).map(|(_, c)| *c)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Logs {
    pub session: Option<super::SessionId>,
    pub received: bool,
    pub spawn_time_ms: Option<i64>,
    cleared_invocation: Option<u64>,
    lines: VecDeque<Arc<Line>>,
    next_seq: u64,
    pub version: u64,
    pub epoch: u64,
    pub configured_level: Option<Level>,
}

impl Logs {
    pub fn lines(&self) -> &VecDeque<Arc<Line>> {
        &self.lines
    }

    pub fn next_seq(&self) -> u64 {
        LOG_FIRST_SEQ + self.next_seq
    }

    pub fn apply(&mut self, log: proto::Log) {
        self.received = true;
        if log.reset {
            self.lines.clear();
            self.epoch += 1;
        }
        for message in log.messages {
            let level = Level::from_proto(message.level());
            self.lines.push_back(Arc::new(Line::parse(self.next_seq(), level, &message.message)));
            self.next_seq += 1;
        }
        let excess = self.lines.len().saturating_sub(MAX_LINES);
        self.lines.drain(..excess);
        self.version += 1;
    }

    // The log stream's reset can arrive before or after the ClearLogs reply, and sing-box drops it when the stream's queue is full.
    pub fn finish_clearing(&mut self, epoch_before: u64) {
        if self.epoch == epoch_before {
            self.lines.clear();
            self.epoch += 1;
        }
        self.cleared_invocation = self.session.map(super::SessionId::invocation_id);
        self.version += 1;
    }

    pub fn hides_startup_of(&self, invocation_id: u64) -> bool {
        self.cleared_invocation == Some(invocation_id)
    }

    pub fn forget_clearing(&mut self) -> bool {
        self.cleared_invocation.take().is_some()
    }

    pub fn reset(&mut self) {
        self.session = None;
        self.received = false;
        self.spawn_time_ms = None;
        self.lines.clear();
        self.epoch += 1;
        self.version += 1;
        self.configured_level = None;
    }

    pub fn set_configured_level(&mut self, level: Level) {
        self.configured_level = Some(level);
        self.version += 1;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    terms: Vec<Vec<char>>,
}

impl Query {
    pub fn parse(text: &str) -> Self {
        Self { terms: text.split_whitespace().map(|t| t.chars().map(fold).collect()).collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    pub fn matches(&self, text: &str) -> bool {
        self.terms.iter().all(|t| find(text, t).next().is_some())
    }

    pub fn ranges(&self, text: &str) -> Vec<Range<usize>> {
        let mut ranges: Vec<Range<usize>> = self.terms.iter().flat_map(|t| find(text, t)).collect();
        ranges.sort_by_key(|r| r.start);
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
        for r in ranges {
            match merged.last_mut() {
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ => merged.push(r),
            }
        }
        merged
    }
}

fn fold(c: char) -> char {
    if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }
}

fn find<'a>(hay: &'a str, needle: &'a [char]) -> impl Iterator<Item = Range<usize>> + 'a {
    let mut from = 0;
    std::iter::from_fn(move || {
        if needle.is_empty() {
            return None;
        }
        while from < hay.len() {
            let start = from;
            let mut chars = hay[start..].char_indices();
            let mut end = start;
            let matched = needle.iter().all(|n| match chars.next() {
                Some((i, c)) if fold(c) == *n => {
                    end = start + i + c.len_utf8();
                    true
                }
                _ => false,
            });
            from += hay[start..].chars().next().map_or(1, char::len_utf8);
            if matched {
                from = end;
                return Some(start..end);
            }
        }
        None
    })
}

fn time_prefix(s: &str) -> (Option<u32>, usize) {
    let word = s.bytes().take_while(u8::is_ascii_uppercase).count();
    let Some(inner) = s[word..].strip_prefix('[').filter(|_| word > 0) else { return (None, 0) };
    match inner.find(']') {
        Some(close) if close > 0 && inner[..close].bytes().all(|b| b.is_ascii_digit()) => {
            let end = word + 1 + close + 1;
            let end = if s[end..].starts_with(' ') { end + 1 } else { end };
            (inner[..close].parse().ok(), end)
        }
        _ => (None, word),
    }
}

fn conn_prefix(s: &str) -> Option<Conn> {
    let inner = s.strip_prefix('[')?;
    let digits = inner.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || !inner[digits..].starts_with(' ') {
        return None;
    }
    let close = inner.find(']')?;
    if close <= digits + 1 || inner[digits + 1..close].contains(' ') {
        return None;
    }
    Some(Conn { id: inner[..digits].parse().ok()?, range: 0..close + 2, id_range: 1..1 + digits })
}

fn tag_prefix(s: &str) -> Option<Range<usize>> {
    let name = s.bytes().take_while(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(b)).count();
    if name == 0 {
        return None;
    }
    let mut end = name;
    if s[end..].starts_with('[') {
        end += s[end..].find(']')? + 1;
    }
    s[end..].starts_with(": ").then_some(0..end)
}

fn strip_ansi(s: &str) -> (String, Vec<(Range<usize>, u8)>) {
    if !s.contains('\x1b') {
        return (s.to_owned(), Vec::new());
    }
    let mut out = String::with_capacity(s.len());
    let mut colors = Vec::new();
    let mut current: Option<(usize, u8)> = None;
    let mut rest = s;
    while let Some(at) = rest.find('\x1b') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let Some(params) = rest.strip_prefix('[') else { continue };
        let end = params.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(params.len());
        let (code, kind) = (&params[..end], params[end..].chars().next());
        rest = params.get(end + 1..).unwrap_or("");
        if kind != Some('m') {
            continue;
        }
        if let Some((start, color)) = current.take()
            && out.len() > start
        {
            colors.push((start..out.len(), color));
        }
        current = sgr_color(code).map(|c| (out.len(), c));
    }
    out.push_str(rest);
    if let Some((start, color)) = current
        && out.len() > start
    {
        colors.push((start..out.len(), color));
    }
    (out, colors)
}

fn sgr_color(code: &str) -> Option<u8> {
    let parts: Vec<&str> = code.split(';').collect();
    let mut color = None;
    let mut i = 0;
    while i < parts.len() {
        match parts[i].parse::<u16>().unwrap_or(0) {
            n @ 30..=37 => color = Some((n - 30) as u8),
            n @ 90..=97 => color = Some((n - 90 + 8) as u8),
            38 if parts.get(i + 1) == Some(&"5") => {
                color = parts.get(i + 2).and_then(|p| p.parse().ok());
                i += 2;
            }
            _ => {}
        }
        i += 1;
    }
    color
}

pub fn plain(lines: &[Arc<Line>], spawn_time_ms: Option<i64>) -> String {
    lines.iter().map(|l| l.to_plain(spawn_time_ms)).collect::<Vec<_>>().join("\n")
}

pub fn overlap(startup: &[Arc<Line>], log: &VecDeque<Arc<Line>>) -> usize {
    let same = |a: &Line, b: &Line| (a.level, a.elapsed, &a.text) == (b.level, b.elapsed, &b.text);
    (startup.len().saturating_sub(log.len())..startup.len())
        .find(|&from| startup[from..].iter().zip(log).all(|(a, b)| same(a, b)))
        .map_or(0, |from| startup.len() - from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_lines_take_their_own_level_or_continue_the_last() {
        let line = Line::parse_output(0, "WARN[0012] router: initialize rule-set take too much time to finish!", None);
        assert_eq!((line.level, line.elapsed, &*line.text), (Level::Warn, Some(12), "router: initialize rule-set take too much time to finish!"));
        assert_eq!(line.tag, Some(0..6));


        let line = Line::parse_output(0, "panic: runtime error: index out of range", Some(Level::Info));
        assert_eq!(line.level, Level::Fatal);
        let line = Line::parse_output(0, "goroutine 1 [running]:", Some(Level::Fatal));
        assert_eq!((line.level, &*line.text), (Level::Fatal, "goroutine 1 [running]:"));
        assert_eq!(Line::parse_output(0, "plain", None).level, Level::Info);
        assert_eq!(Line::parse_output(0, "a b c ERROR d", Some(Level::Debug)).level, Level::Debug);
    }

    fn log(reset: bool, lines: &[(proto::LogLevel, &str)]) -> proto::Log {
        proto::Log {
            reset,
            messages: lines
                .iter()
                .map(|(level, m)| proto::log::Message { level: *level as i32, message: (*m).into() })
                .collect(),
        }
    }

    #[test]
    fn reset_append_and_cap() {
        let mut logs = Logs::default();
        logs.apply(log(true, &[(proto::LogLevel::Info, "kept 1"), (proto::LogLevel::Warn, "kept 2")]));
        logs.apply(log(false, &[(proto::LogLevel::Panic, "\x1b[31mPANIC\x1b[0m[0003] boom")]));
        let got: Vec<_> = logs.lines().iter().map(|l| (l.seq, l.level, &*l.text, l.elapsed)).collect();
        let seq = |n: u64| LOG_FIRST_SEQ + n;
        assert_eq!(got, [(seq(0), Level::Info, "kept 1", None), (seq(1), Level::Warn, "kept 2", None), (seq(2), Level::Fatal, "boom", Some(3))]);
        let epoch = logs.epoch;

        logs.apply(log(true, &[]));
        assert!(logs.lines().is_empty());
        assert_eq!(logs.epoch, epoch + 1);

        let many: Vec<_> = (0..MAX_LINES + 10).map(|_| (proto::LogLevel::Debug, "x")).collect();
        logs.apply(log(false, &many));
        assert_eq!(logs.lines().len(), MAX_LINES);
        assert_eq!(logs.lines().front().unwrap().seq, seq(3 + 10), "oldest dropped, numbering continues");
        assert_eq!(logs.epoch, epoch + 1, "appending keeps the epoch");
    }

    #[test]
    fn clearing_removes_old_lines_whenever_the_cores_reset_arrives() {
        use crate::core::SessionId;
        let texts = |logs: &Logs| logs.lines().iter().map(|line| line.text.to_string()).collect::<Vec<_>>();
        let started = || {
            let mut logs = Logs { session: Some(SessionId::new(1, 4)), ..Default::default() };
            logs.apply(log(true, &[(proto::LogLevel::Info, "old")]));
            let epoch = logs.epoch;
            (logs, epoch)
        };
        let info = |text| [(proto::LogLevel::Info, text)];

        let (mut logs, epoch) = started();
        logs.apply(log(true, &[]));
        logs.apply(log(false, &info("new")));
        logs.finish_clearing(epoch);
        assert_eq!(texts(&logs), ["new"], "before the reply");

        let (mut logs, epoch) = started();
        logs.finish_clearing(epoch);
        assert!(texts(&logs).is_empty());
        logs.apply(log(false, &info("still old")));
        logs.apply(log(true, &info("new")));
        assert_eq!(texts(&logs), ["new"], "after the reply");

        let (mut logs, epoch) = started();
        logs.finish_clearing(epoch);
        logs.apply(log(false, &info("new")));
        assert_eq!(texts(&logs), ["new"], "never");
        let epoch = logs.epoch;
        logs.finish_clearing(epoch);
        assert!(texts(&logs).is_empty(), "cleared again");
        assert!(logs.hides_startup_of(4) && !logs.hides_startup_of(5));
        logs.reset();
        assert!(logs.hides_startup_of(4));
        assert!(logs.forget_clearing() && !logs.hides_startup_of(4));
    }

    #[test]
    fn parses_the_cores_line() {
        let raw = "\x1b[36mINFO\x1b[0m[0012] [\x1b[38;5;123m3141592\x1b[0m 5ms] inbound/mixed[mixed-in]: inbound connection from 127.0.0.1:52341";
        let line = Line::parse(7, Level::Info, raw);
        assert_eq!(line.elapsed, Some(12));
        assert_eq!(&*line.text, "[3141592 5ms] inbound/mixed[mixed-in]: inbound connection from 127.0.0.1:52341");
        let conn = line.conn.clone().unwrap();
        assert_eq!((conn.id, &line.text[conn.range.clone()], &line.text[conn.id_range.clone()]), (3141592, "[3141592 5ms]", "3141592"));
        assert_eq!(line.color_at(conn.id_range.start), Some(123));
        assert_eq!(&line.text[line.tag.clone().unwrap()], "inbound/mixed[mixed-in]");

        let line = Line::parse(0, Level::Warn, "WARN[0000] outbound/vless[香港 01]: dial failed: timeout");
        assert_eq!(line.conn, None);
        assert_eq!(&line.text[line.tag.clone().unwrap()], "outbound/vless[香港 01]");

        for text in ["sing-box started (0.12s)", "open config: no such file", "[not a conn] x: y"] {
            let line = Line::parse(0, Level::Info, &format!("INFO[0000] {text}"));
            assert_eq!((&*line.text, line.tag.clone(), line.conn.clone()), (text, None, None), "{text}");
        }
        assert_eq!(&*Line::parse(0, Level::Info, "router: updated").text, "router: updated");
        assert_eq!(Line::parse(0, Level::Info, "router: updated").tag, Some(0..6));

        let line = Line::parse(0, Level::Warn, "WARN[0002] router: x");
        assert_eq!(line.to_plain(None), "+2s WARN  router: x");
        assert_eq!(line.time_ms(Some(1_000)), Some(3_000));
    }

    #[test]
    fn query_matches_every_word_and_marks_them() {
        let q = Query::parse("  Mixed  127.0 ");
        assert!(q.matches("inbound/mixed[mixed-in]: from 127.0.0.1"));
        assert!(!q.matches("inbound/mixed[mixed-in]: from ::1"));
        assert_eq!(q.ranges("MIXED mixed 127.0.0.1"), [0..5, 6..11, 12..17]);
        assert_eq!(Query::parse("ab b").ranges("xabx"), vec![1..3], "overlaps merged");
        assert_eq!(Query::parse("香港").ranges("vless[香港 01]"), vec![6..12]);
        assert!(Query::parse("").is_empty());
        assert!(Query::parse("").matches("anything"));
    }

    fn lines(seq: u64, raw: &[&str]) -> Vec<Arc<Line>> {
        raw.iter().enumerate().map(|(i, raw)| Arc::new(Line::parse_output(seq + i as u64, raw, None))).collect()
    }

    #[test]
    fn the_startup_output_drops_only_the_lines_the_log_starts_with() {
        let startup = lines(0, &["INFO[0003] router: updated", "INFO[0018] api started", "INFO[0018] sing-box started (18.01s)"]);
        let log: VecDeque<_> = lines(1 << 32, &["INFO[0018] api started", "INFO[0018] sing-box started (18.01s)", "INFO[0019] later"]).into();
        assert_eq!(overlap(&startup, &log), 2);
        assert_eq!(overlap(&startup, &log.iter().skip(1).cloned().collect()), 1);
        assert_eq!(overlap(&startup, &log.iter().skip(2).cloned().collect()), 0);
        assert_eq!(overlap(&startup, &lines(1 << 32, &["INFO[0019] api started"]).into()), 0);
        assert_eq!(overlap(&startup, &VecDeque::new()), 0);
        assert_eq!(overlap(&[], &log), 0);
    }
}
