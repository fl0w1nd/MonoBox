use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;

pub const KEPT_LINES: usize = 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupOutput {
    pub invocation_id: u64,
    pub lines: VecDeque<String>,
    pub lines_written: u64,
}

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
            output.lines_written += 1;
            true
        });
    }

    pub(crate) fn stop_recording(&self) {
        self.open.store(false, Ordering::Release);
    }
}

#[derive(Default)]
pub struct Delta {
    seen: Option<(u64, u64)>,
}

impl Delta {
    pub fn next(&mut self, output: &StartupOutput) -> Option<(u64, Vec<String>)> {
        let first_kept = output.lines_written - output.lines.len() as u64;
        let sent = self.seen.filter(|(invocation_id, _)| *invocation_id == output.invocation_id).map(|(_, sent)| sent);
        let first_seq = sent.map_or(first_kept, |sent| sent.max(first_kept));
        self.seen = Some((output.invocation_id, output.lines_written));
        let lines: Vec<String> = output.lines.iter().skip((first_seq - first_kept) as usize).cloned().collect();
        (sent.is_none() || !lines.is_empty()).then_some((first_seq, lines))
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
        second.stop_recording();
        second.write("after ready");
        let output = tx.borrow().clone();
        assert_eq!((output.invocation_id, Vec::from(output.lines), output.lines_written), (2, vec!["b".to_owned()], 1));
    }

    #[test]
    fn keeps_the_last_lines() {
        let (tx, sink) = sink(1);
        (0..KEPT_LINES + 5).for_each(|i| sink.write(&i.to_string()));
        let output = tx.borrow().clone();
        assert_eq!((output.lines.len(), output.lines_written), (KEPT_LINES, KEPT_LINES as u64 + 5));
        assert_eq!(output.lines.front().unwrap(), "5");
    }

    #[test]
    fn delta_numbers_new_lines_by_their_place_in_the_output() {
        let (tx, sink) = sink(1);
        let mut delta = Delta::default();
        assert_eq!(delta.next(&tx.borrow()), Some((0, vec![])));
        sink.write("a");
        sink.write("b");
        assert_eq!(delta.next(&tx.borrow()), Some((0, vec!["a".into(), "b".into()])));
        assert_eq!(delta.next(&tx.borrow()), None);
        sink.write("c");
        assert_eq!(delta.next(&tx.borrow()), Some((2, vec!["c".into()])));

        (0..=KEPT_LINES).for_each(|i| sink.write(&i.to_string()));
        let (first_seq, lines) = delta.next(&tx.borrow()).unwrap();
        assert_eq!((first_seq, lines.len(), lines[0].as_str()), (4, KEPT_LINES, "1"));

        let next = OutputSink::start(&tx, 2);
        next.write("x");
        assert_eq!(delta.next(&tx.borrow()), Some((0, vec!["x".into()])));
    }
}
