use std::collections::VecDeque;
use std::sync::Arc;

use helper_api::proto;
use lifecycle::startup::KEPT_LINES;

use crate::core::logs::{Line, Logs, overlap, plain};

#[derive(Debug, Clone, Default)]
pub struct StartupLog {
    pub invocation_id: u64,
    lines: VecDeque<Arc<Line>>,
    written: u64,
    pub version: u64,
    pub epoch: u64,
}

impl StartupLog {
    pub fn lines(&self) -> &VecDeque<Arc<Line>> {
        &self.lines
    }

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

    pub fn clear(&mut self) {
        if self.invocation_id == 0 && self.lines.is_empty() {
            return;
        }
        *self = Self { epoch: self.epoch + 1, version: self.version + 1, ..Self::default() };
    }
}

pub fn recent_output(startup: &StartupLog, logs: &Logs) -> String {
    let started = !logs.cleared && logs.invocation_id.is_none_or(|id| id == startup.invocation_id);
    let mut lines: Vec<Arc<Line>> = if started { startup.lines.iter().cloned().collect() } else { Vec::new() };
    lines.truncate(lines.len() - overlap(&lines, logs.lines()));
    lines.extend(logs.lines().iter().cloned());
    plain(&lines, logs.spawn_time_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::logs::Level;

    #[test]
    fn recent_output_joins_one_run_and_never_two() {
        use core_client::proto as core;
        let mut startup = StartupLog::default();
        startup.apply(output(4, true, &["INFO[0000] router: updated", "INFO[0001] sing-box started"]));
        let mut logs = Logs::default();
        assert_eq!(recent_output(&startup, &logs), "+0s INFO  router: updated\n+1s INFO  sing-box started");
        logs.apply(core::Log { reset: true, messages: ["INFO[0001] sing-box started", "INFO[0002] dns: later"].map(|message| core::log::Message { level: core::LogLevel::Info as i32, message: message.into() }).to_vec() });
        logs.invocation_id = Some(4);
        assert_eq!(recent_output(&startup, &logs), "+0s INFO  router: updated\n+1s INFO  sing-box started\n+2s INFO  dns: later");
        logs.invocation_id = Some(5);
        assert_eq!(recent_output(&startup, &logs), "+1s INFO  sing-box started\n+2s INFO  dns: later");
        logs.invocation_id = Some(4);
        logs.cleared = true;
        assert_eq!(recent_output(&startup, &logs), "+1s INFO  sing-box started\n+2s INFO  dns: later");
    }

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
