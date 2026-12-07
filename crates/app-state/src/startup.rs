use std::collections::VecDeque;
use std::sync::Arc;

use helper_api::proto;
use lifecycle::startup::KEPT_LINES;

use crate::core::logs::Line;

/// What the latest core process wrote while it started (`WatchStartupOutput`), as log lines.
#[derive(Debug, Clone, Default)]
pub struct StartupLog {
    pub invocation_id: u64,
    lines: VecDeque<Arc<Line>>,
    written: u64,
    pub version: u64,
    /// Bumped when the lines are replaced, so views rebuild instead of appending.
    pub epoch: u64,
}

impl StartupLog {
    pub fn lines(&self) -> &VecDeque<Arc<Line>> {
        &self.lines
    }

    /// Lines received for this process, including those no longer kept.
    pub fn written(&self) -> u64 {
        self.written
    }

    pub fn apply(&mut self, output: proto::StartupOutput) {
        if output.reset || output.invocation_id != self.invocation_id {
            self.lines.clear();
            self.written = 0;
            self.epoch += 1;
            self.invocation_id = output.invocation_id;
        }
        for raw in &output.lines {
            let previous = self.lines.back().map(|line| line.level);
            self.lines.push_back(Arc::new(Line::parse_output(self.written, raw, previous)));
            self.written += 1;
        }
        let excess = self.lines.len().saturating_sub(KEPT_LINES);
        self.lines.drain(..excess);
        self.version += 1;
    }

    /// Helperd is gone or another one answers; what it sent no longer describes a process.
    pub fn clear(&mut self) {
        if self.invocation_id == 0 && self.lines.is_empty() {
            return;
        }
        *self = Self { epoch: self.epoch + 1, version: self.version + 1, ..Self::default() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::logs::Level;

    fn output(invocation_id: u64, reset: bool, lines: &[&str]) -> proto::StartupOutput {
        proto::StartupOutput { invocation_id, reset, lines: lines.iter().map(|l| (*l).to_owned()).collect() }
    }

    fn texts(log: &StartupLog) -> Vec<&str> {
        log.lines().iter().map(|l| &*l.text).collect()
    }

    #[test]
    fn appends_until_a_reset_or_another_process() {
        let mut log = StartupLog::default();
        log.apply(output(3, true, &["INFO[0000] network: updated default interface en0"]));
        log.apply(output(3, false, &["INFO[0004] router: updated rule-set geosite-cn"]));
        assert_eq!((log.invocation_id, log.written(), log.epoch), (3, 2, 1));
        assert_eq!(texts(&log), ["network: updated default interface en0", "router: updated rule-set geosite-cn"]);
        assert_eq!(log.lines()[1].elapsed, Some(4));

        log.apply(output(3, true, &["INFO[0000] again"]));
        assert_eq!((texts(&log), log.epoch), (vec!["again"], 2));
        log.apply(output(4, false, &["INFO[0000] next"]));
        assert_eq!((log.invocation_id, texts(&log), log.epoch), (4, vec!["next"], 3));
    }

    #[test]
    fn a_crash_report_keeps_its_level_across_lines() {
        let mut log = StartupLog::default();
        log.apply(output(1, true, &["panic: boom", "", "goroutine 1 [running]:"]));
        assert!(log.lines().iter().all(|l| l.level == Level::Fatal));
    }

    #[test]
    fn keeps_as_many_lines_as_helperd() {
        let mut log = StartupLog::default();
        let lines: Vec<String> = (0..KEPT_LINES + 3).map(|i| format!("INFO[0000] {i}")).collect();
        log.apply(proto::StartupOutput { invocation_id: 1, reset: true, lines });
        assert_eq!((log.lines().len(), log.written()), (KEPT_LINES, KEPT_LINES as u64 + 3));
        assert_eq!(&*log.lines()[0].text, "3");
    }

    #[test]
    fn clearing_forgets_the_process() {
        let mut log = StartupLog::default();
        log.apply(output(2, true, &["INFO[0000] a"]));
        log.clear();
        assert_eq!((log.invocation_id, log.lines().len(), log.epoch), (0, 0, 2));
    }
}
