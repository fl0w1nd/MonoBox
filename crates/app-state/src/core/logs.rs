//! The core's log, from `SubscribeLog`: a reset with the lines the core kept, then batches of
//! new lines; an empty reset when the log is cleared.
//!
//! The attached API service gets every level, whatever `log.level` says (that only filters the
//! console); [`Logs::configured_level`] is the profile's `log.level`, the level shown by default.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use core_client::proto;

/// The attached API service keeps the same number (`defaultAttachedLogMaxLines`).
pub const MAX_LINES: usize = 3000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    /// Fatal and panic.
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

    /// As `log.level` spells it.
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

/// One line, parsed once when it arrives. Shared (`Arc`) between the buffer and the views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Counts every line since the subscription started; stable while the line is kept.
    pub seq: u64,
    pub level: Level,
    /// Whole seconds since the core started: the `[0012]` the core writes after the level.
    pub elapsed: Option<u32>,
    /// The line without its level and time, colors removed:
    /// `[3141592 5ms] inbound/mixed[mixed-in]: inbound connection from 127.0.0.1:52341`.
    pub text: Arc<str>,
    /// The connection the line is about.
    pub conn: Option<Conn>,
    /// `inbound/mixed[mixed-in]` (without the colon), within `text`.
    pub tag: Option<Range<usize>>,
    /// Colored stretches of `text` as the core colored them: xterm 256-color indices.
    pub colors: Vec<(Range<usize>, u8)>,
}

/// `[3141592 5ms]` in front of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conn {
    pub id: u32,
    /// The whole bracket, within `text`.
    pub range: Range<usize>,
    /// Just the number.
    pub id_range: Range<usize>,
}

impl Line {
    /// Parses the core's line: `LEVEL[0012] [id 5ms] tag: message`, any part but the message
    /// optional, with terminal colors.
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

    /// Wall-clock time in Unix milliseconds, from when the core started.
    pub fn time_ms(&self, started_at: Option<i64>) -> Option<i64> {
        Some(started_at? + i64::from(self.elapsed?) * 1000)
    }

    /// The line as copied or exported: `14:03:22 INFO  [3141592 5ms] tag: message`.
    pub fn to_plain(&self, started_at: Option<i64>) -> String {
        let time = match (self.time_ms(started_at), self.elapsed) {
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

    /// The color the core gave the stretch starting at `at`.
    pub fn color_at(&self, at: usize) -> Option<u8> {
        self.colors.iter().find(|(r, _)| r.start <= at && at < r.end).map(|(_, c)| *c)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Logs {
    /// The session the lines are from; `None` while none is connected.
    pub session: Option<super::SessionId>,
    lines: VecDeque<Arc<Line>>,
    next_seq: u64,
    /// Changes with every change.
    pub version: u64,
    /// Changes whenever the lines start over (the core resent them, cleared them, or a new core
    /// runs), so a reader that mirrors them knows to rebuild rather than append.
    pub epoch: u64,
    /// The profile's `log.level`; `None` until the core says.
    pub configured_level: Option<Level>,
}

impl Logs {
    pub fn lines(&self) -> &VecDeque<Arc<Line>> {
        &self.lines
    }

    pub fn apply(&mut self, log: proto::Log) {
        if log.reset {
            self.lines.clear();
            self.epoch += 1;
        }
        for message in log.messages {
            let level = Level::from_proto(message.level());
            self.lines.push_back(Arc::new(Line::parse(self.next_seq, level, &message.message)));
            self.next_seq += 1;
        }
        let excess = self.lines.len().saturating_sub(MAX_LINES);
        self.lines.drain(..excess);
        self.version += 1;
    }

    /// Empties the lines; returns whether there were any.
    pub fn clear(&mut self) -> bool {
        if self.lines.is_empty() {
            return false;
        }
        self.lines.clear();
        self.epoch += 1;
        self.version += 1;
        true
    }

    /// Forgets everything about the last core.
    pub fn reset(&mut self) {
        self.session = None;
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

/// What the search box asks for: words that must all appear, case aside.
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

    /// Where the words appear, sorted and merged, as byte ranges of `text`.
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

/// Case folding that keeps each character one character, so positions carry over.
fn fold(c: char) -> char {
    if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }
}

/// Non-overlapping occurrences of `needle` (folded) in `hay`.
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

/// `INFO[0012] ` → seconds and where the rest begins. The level is shown from the message's own
/// field, so the word goes even when what follows is not a time.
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

/// `[3141592 5ms] ` at the start.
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

/// `inbound/mixed[mixed-in]: ` or `router: ` at the start: a name of plain characters, maybe a
/// bracketed tag (which may hold anything but `]`), then a colon and a space.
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

/// Removes terminal color sequences (`ESC [ … m`) and remembers the 256-color foregrounds they
/// set, as ranges of the result.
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

/// The foreground an SGR sequence sets, as a 256-color index; `None` resets.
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(got, [(0, Level::Info, "kept 1", None), (1, Level::Warn, "kept 2", None), (2, Level::Fatal, "boom", Some(3))]);
        let epoch = logs.epoch;

        // Cleared by the core: an empty reset.
        logs.apply(log(true, &[]));
        assert!(logs.lines().is_empty());
        assert_eq!(logs.epoch, epoch + 1);

        let many: Vec<_> = (0..MAX_LINES + 10).map(|_| (proto::LogLevel::Debug, "x")).collect();
        logs.apply(log(false, &many));
        assert_eq!(logs.lines().len(), MAX_LINES);
        assert_eq!(logs.lines().front().unwrap().seq, 3 + 10, "oldest dropped, numbering continues");
        assert_eq!(logs.epoch, epoch + 1, "appending keeps the epoch");
    }

    #[test]
    fn parses_the_cores_line() {
        // As the platform formatter writes it, colors on.
        let raw = "\x1b[36mINFO\x1b[0m[0012] [\x1b[38;5;123m3141592\x1b[0m 5ms] inbound/mixed[mixed-in]: inbound connection from 127.0.0.1:52341";
        let line = Line::parse(7, Level::Info, raw);
        assert_eq!(line.elapsed, Some(12));
        assert_eq!(&*line.text, "[3141592 5ms] inbound/mixed[mixed-in]: inbound connection from 127.0.0.1:52341");
        let conn = line.conn.clone().unwrap();
        assert_eq!((conn.id, &line.text[conn.range.clone()], &line.text[conn.id_range.clone()]), (3141592, "[3141592 5ms]", "3141592"));
        assert_eq!(line.color_at(conn.id_range.start), Some(123));
        assert_eq!(&line.text[line.tag.clone().unwrap()], "inbound/mixed[mixed-in]");

        // A tag with spaces in its brackets, no connection.
        let line = Line::parse(0, Level::Warn, "WARN[0000] outbound/vless[香港 01]: dial failed: timeout");
        assert_eq!(line.conn, None);
        assert_eq!(&line.text[line.tag.clone().unwrap()], "outbound/vless[香港 01]");

        // No tag: a colon without a name before it, or none at all.
        for text in ["sing-box started (0.12s)", "open config: no such file", "[not a conn] x: y"] {
            let line = Line::parse(0, Level::Info, &format!("INFO[0000] {text}"));
            assert_eq!((&*line.text, line.tag.clone(), line.conn.clone()), (text, None, None), "{text}");
        }
        assert_eq!(&*Line::parse(0, Level::Info, "router: updated").text, "router: updated");
        assert_eq!(Line::parse(0, Level::Info, "router: updated").tag, Some(0..6));

        // Copied with its clock time.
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
}
