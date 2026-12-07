use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;

pub const KEPT_LINES: usize = 1000;

/// What the latest core process wrote from its creation until its API answered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupOutput {
    pub invocation_id: u64,
    /// The last `KEPT_LINES` lines.
    pub lines: VecDeque<String>,
    /// Every line written, including those no longer kept.
    pub written: u64,
}

/// Where one process writes its output; lines written after `close` are not recorded.
#[derive(Clone)]
pub struct OutputSink {
    output: watch::Sender<StartupOutput>,
    invocation_id: u64,
    open: Arc<AtomicBool>,
}

impl OutputSink {
    pub(crate) fn start(output: &watch::Sender<StartupOutput>, invocation_id: u64) -> Self {
        output.send_replace(StartupOutput { invocation_id, ..Default::default() });
        Self { output: output.clone(), invocation_id, open: Arc::new(AtomicBool::new(true)) }
    }

    /// A sink that records nothing, for launching outside a supervisor.
    pub fn discard() -> Self {
        Self { output: watch::channel(StartupOutput::default()).0, invocation_id: 0, open: Arc::new(AtomicBool::new(false)) }
    }

    pub fn write(&self, line: &str) {
        if !self.open.load(Ordering::Acquire) {
            return;
        }
        self.output.send_if_modified(|output| {
            if output.invocation_id != self.invocation_id {
                return false;
            }
            if output.lines.len() == KEPT_LINES {
                output.lines.pop_front();
            }
            output.lines.push_back(line.to_owned());
            output.written += 1;
            true
        });
    }

    pub(crate) fn close(&self) {
        self.open.store(false, Ordering::Release);
    }
}

/// Turns successive snapshots into what a subscriber has not seen: `(reset, lines)`, where
/// `reset` replaces everything before (another process, or lines dropped before they were sent).
#[derive(Default)]
pub struct Delta {
    seen: Option<(u64, u64)>,
}

impl Delta {
    pub fn next(&mut self, output: &StartupOutput) -> Option<(bool, Vec<String>)> {
        let first_kept = output.written - output.lines.len() as u64;
        let (reset, from) = match self.seen {
            Some((invocation_id, sent)) if invocation_id == output.invocation_id && sent >= first_kept => (false, sent),
            _ => (true, first_kept),
        };
        self.seen = Some((output.invocation_id, output.written));
        let lines: Vec<String> = output.lines.iter().skip((from - first_kept) as usize).cloned().collect();
        (reset || !lines.is_empty()).then_some((reset, lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(invocation_id: u64) -> (watch::Sender<StartupOutput>, OutputSink) {
        let (tx, _) = watch::channel(StartupOutput::default());
        let sink = OutputSink::start(&tx, invocation_id);
        (tx, sink)
    }

    #[test]
    fn a_closed_sink_and_an_older_process_record_nothing() {
        let (tx, first) = sink(1);
        first.write("a");
        let second = OutputSink::start(&tx, 2);
        first.write("late");
        second.write("b");
        second.close();
        second.write("after ready");
        let output = tx.borrow().clone();
        assert_eq!((output.invocation_id, Vec::from(output.lines), output.written), (2, vec!["b".to_owned()], 1));
    }

    #[test]
    fn keeps_the_last_lines() {
        let (tx, sink) = sink(1);
        (0..KEPT_LINES + 5).for_each(|i| sink.write(&i.to_string()));
        let output = tx.borrow().clone();
        assert_eq!((output.lines.len(), output.written), (KEPT_LINES, KEPT_LINES as u64 + 5));
        assert_eq!(output.lines.front().unwrap(), "5");
    }

    #[test]
    fn delta_sends_new_lines_and_resets_on_a_new_process_or_a_gap() {
        let (tx, sink) = sink(1);
        let mut delta = Delta::default();
        assert_eq!(delta.next(&tx.borrow()), Some((true, vec![])));
        sink.write("a");
        sink.write("b");
        assert_eq!(delta.next(&tx.borrow()), Some((false, vec!["a".into(), "b".into()])));
        assert_eq!(delta.next(&tx.borrow()), None);
        sink.write("c");
        assert_eq!(delta.next(&tx.borrow()), Some((false, vec!["c".into()])));

        // Dropped before being sent: everything kept again.
        (0..=KEPT_LINES).for_each(|i| sink.write(&i.to_string()));
        let (reset, lines) = delta.next(&tx.borrow()).unwrap();
        assert!(reset);
        assert_eq!(lines.len(), KEPT_LINES);

        let next = OutputSink::start(&tx, 2);
        next.write("x");
        assert_eq!(delta.next(&tx.borrow()), Some((true, vec!["x".into()])));
    }
}
