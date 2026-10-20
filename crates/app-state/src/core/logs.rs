//! The core's log, from `SubscribeLog`: a reset with the lines the core kept, then batches of
//! new lines; an empty reset when the log is cleared.

use std::collections::VecDeque;

use core_client::proto;

/// The attached API service keeps the same number (`defaultAttachedLogMaxLines`).
pub const MAX_LINES: usize = 3000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
    fn from_proto(level: proto::LogLevel) -> Self {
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Counts every line since the subscription started; stable while the line is kept.
    pub seq: u64,
    pub level: Level,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct Logs {
    lines: VecDeque<Line>,
    next_seq: u64,
    pub version: u64,
}

impl Logs {
    pub fn lines(&self) -> &VecDeque<Line> {
        &self.lines
    }

    pub fn apply(&mut self, log: proto::Log) {
        if log.reset {
            self.lines.clear();
        }
        for message in log.messages {
            self.lines.push_back(Line {
                seq: self.next_seq,
                level: Level::from_proto(message.level()),
                message: strip_level(&strip_ansi(&message.message)).to_owned(),
            });
            self.next_seq += 1;
        }
        let excess = self.lines.len().saturating_sub(MAX_LINES);
        self.lines.drain(..excess);
        self.version += 1;
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.version += 1;
    }
}

/// Drops the level the core writes in front of each line (`INFO[0012] …` → `[0012] …`); the
/// level is shown from the message's own field.
fn strip_level(s: &str) -> &str {
    let word = s.bytes().take_while(u8::is_ascii_uppercase).count();
    if word > 0 && s[word..].starts_with('[') { &s[word..] } else { s }
}

/// Drops terminal color sequences (`ESC [ … m`), in case the profile left colors on.
fn strip_ansi(s: &str) -> String {
    if !s.contains('\x1b') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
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
        let got: Vec<_> = logs.lines().iter().map(|l| (l.seq, l.level, l.message.as_str())).collect();
        assert_eq!(got, [(0, Level::Info, "kept 1"), (1, Level::Warn, "kept 2"), (2, Level::Fatal, "[0003] boom")]);

        // Cleared by the core: an empty reset.
        logs.apply(log(true, &[]));
        assert!(logs.lines().is_empty());

        let many: Vec<_> = (0..MAX_LINES + 10).map(|_| (proto::LogLevel::Debug, "x")).collect();
        logs.apply(log(false, &many));
        assert_eq!(logs.lines().len(), MAX_LINES);
        assert_eq!(logs.lines().front().unwrap().seq, 3 + 10, "oldest dropped, numbering continues");
    }
}
