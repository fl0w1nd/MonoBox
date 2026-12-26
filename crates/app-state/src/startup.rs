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
        if output.invocation_id != self.invocation_id || output.first_seq != self.written {
            self.lines.clear();
            self.written = output.first_seq;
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
    }

    pub fn clear(&mut self) {
        if self.invocation_id == 0 && self.lines.is_empty() {
            return;
        }
        *self = Self { epoch: self.epoch + 1, ..Self::default() };
    }
}

pub fn recent_output(startup: &StartupLog, logs: &Logs) -> String {
    let started = !logs.hides_startup_of(startup.invocation_id) && logs.session.is_none_or(|session| session.invocation_id() == startup.invocation_id);
    let mut lines: Vec<Arc<Line>> = if started { startup.lines.iter().cloned().collect() } else { Vec::new() };
    lines.truncate(lines.len() - overlap(&lines, logs.lines()));
    lines.extend(logs.lines().iter().cloned());
    plain(&lines, logs.spawn_time_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::SessionId;
    use crate::core::logs::Level;

    #[test]
    fn recent_output_joins_one_run_and_never_two() {
        use core_client::proto as core;
        let mut startup = StartupLog::default();
        startup.apply(output(4, 0, &["INFO[0000] router: updated", "INFO[0001] sing-box started"]));
        let mut logs = Logs::default();
        assert_eq!(recent_output(&startup, &logs), "+0s INFO  router: updated\n+1s INFO  sing-box started");
        logs.apply(core::Log { reset: true, messages: ["INFO[0001] sing-box started", "INFO[0002] dns: later"].map(|message| core::log::Message { level: core::LogLevel::Info as i32, message: message.into() }).to_vec() });
        logs.session = Some(SessionId::new(1, 4));
        assert_eq!(recent_output(&startup, &logs), "+0s INFO  router: updated\n+1s INFO  sing-box started\n+2s INFO  dns: later");
        logs.session = Some(SessionId::new(2, 5));
        assert_eq!(recent_output(&startup, &logs), "+1s INFO  sing-box started\n+2s INFO  dns: later");
        logs.session = Some(SessionId::new(1, 4));
        logs.finish_clearing(logs.epoch);
        assert_eq!(recent_output(&startup, &logs), "");
        logs.reset();
        assert_eq!(recent_output(&startup, &logs), "", "the core stopped");
        startup.apply(output(5, 0, &["INFO[0000] next"]));
        assert_eq!(recent_output(&startup, &logs), "+0s INFO  next");
    }

    fn output(invocation_id: u64, first_seq: u64, lines: &[&str]) -> proto::StartupOutput {
        proto::StartupOutput { invocation_id, first_seq, lines: lines.iter().map(|l| (*l).to_owned()).collect() }
    }

    fn texts(log: &StartupLog) -> Vec<&str> {
        log.lines().iter().map(|l| &*l.text).collect()
    }

    #[test]
    fn appends_until_a_gap_or_another_process() {
        let mut log = StartupLog::default();
        log.apply(output(3, 0, &["INFO[0000] network: updated default interface en0"]));
        log.apply(output(3, 1, &["INFO[0004] router: updated rule-set geosite-cn"]));
        assert_eq!((log.invocation_id, log.written(), log.epoch), (3, 2, 1));
        assert_eq!(texts(&log), ["network: updated default interface en0", "router: updated rule-set geosite-cn"]);
        assert_eq!(log.lines()[1].elapsed, Some(4));

        log.apply(output(3, 5, &["INFO[0005] after a gap"]));
        assert_eq!((texts(&log), log.lines()[0].seq, log.written(), log.epoch), (vec!["after a gap"], 5, 6, 2));
        log.apply(output(4, 0, &["INFO[0000] next"]));
        assert_eq!((log.invocation_id, texts(&log), log.lines()[0].seq, log.epoch), (4, vec!["next"], 0, 3));
    }

    #[test]
    fn a_crash_report_keeps_its_level_across_lines() {
        let mut log = StartupLog::default();
        log.apply(output(1, 0, &["panic: boom", "", "goroutine 1 [running]:"]));
        assert!(log.lines().iter().all(|l| l.level == Level::Fatal));
    }

    #[test]
    fn keeps_as_many_lines_as_helperd() {
        let mut log = StartupLog::default();
        let lines: Vec<String> = (0..KEPT_LINES + 3).map(|i| format!("INFO[0000] {i}")).collect();
        log.apply(proto::StartupOutput { invocation_id: 1, first_seq: 0, lines });
        assert_eq!((log.lines().len(), log.written()), (KEPT_LINES, KEPT_LINES as u64 + 3));
        assert_eq!(&*log.lines()[0].text, "3");
    }

    #[test]
    fn clearing_forgets_the_process() {
        let mut log = StartupLog::default();
        log.apply(output(2, 0, &["INFO[0000] a"]));
        log.clear();
        assert_eq!((log.invocation_id, log.lines().len(), log.epoch), (0, 0, 2));
    }
}
