//! The delay shown for each outbound. The core keeps only its latest URL test result and drops it
//! whenever a connection through a URLTest group fails, even when the destination was at fault (a
//! name that does not resolve), so its delays come and go with the traffic. The page keeps the
//! last result instead; a manual test starts the tested outbounds over.
//!
//! The core reports a failed test the same way as no test: it drops the result. A manual test
//! therefore runs until its own deadline. An outbound with no new result by then has failed when
//! the core has dropped its result; when the core still holds an older one, the test did not run
//! (the group was already being tested) or has not finished, and the older result shows again. A
//! result that arrives later replaces either.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use super::Probe;

#[derive(Debug, Default)]
pub struct Delays {
    /// Milliseconds, by outbound tag.
    known: HashMap<String, u32>,
    /// What the core last reported for each outbound with a result: milliseconds, Unix seconds.
    reported: HashMap<String, (u32, i64)>,
    /// The last manual test of each outbound, by tag.
    trials: HashMap<String, Trial>,
    /// Outbounds showing an older result after their manual test came due: the test may still
    /// run, and fail.
    restored: HashSet<String>,
}

#[derive(Debug, Clone, Copy)]
struct Trial {
    /// In Unix seconds. Results from before it are the old ones, still in the core's history
    /// while the test runs.
    since: i64,
    /// No new result by then: settled by [`Delays::settle`].
    due: Instant,
}

impl Delays {
    /// Takes what the core reports for `tag` (`delay` 0 when it has nothing, `time` in Unix
    /// seconds) and returns the delay to show.
    pub fn observe(&mut self, tag: &str, delay: i32, time: i64) -> Option<u32> {
        if delay > 0 {
            self.reported.insert(tag.to_owned(), (delay as u32, time));
        } else {
            self.reported.remove(tag);
            // The test that was still running has failed.
            if self.restored.remove(tag) {
                self.known.remove(tag);
            }
        }
        let fresh = self.trials.get(tag).is_none_or(|trial| time >= trial.since);
        if delay > 0 && fresh {
            self.known.insert(tag.to_owned(), delay as u32);
            self.restored.remove(tag);
        }
        self.shown(tag)
    }

    /// The delay to show for `tag`.
    pub fn shown(&self, tag: &str) -> Option<u32> {
        self.known.get(tag).copied()
    }

    /// A manual test of `tags` started at `now` (Unix seconds) and is due at `due`: forget what
    /// they showed.
    pub fn retest(&mut self, tags: impl IntoIterator<Item = String>, now: i64, due: Instant) {
        for tag in tags {
            self.known.remove(&tag);
            self.restored.remove(&tag);
            self.trials.insert(tag, Trial { since: now, due });
        }
    }

    /// Manual tests due by `now` without a new result take the core's older result when it still
    /// holds one.
    pub fn settle(&mut self, now: Instant) {
        for (tag, trial) in &self.trials {
            if now >= trial.due
                && !self.known.contains_key(tag)
                && let Some(&(delay, _)) = self.reported.get(tag)
            {
                self.known.insert(tag.clone(), delay);
                self.restored.insert(tag.clone());
            }
        }
    }

    /// The outbounds whose last manual test has no result to show, at `now`.
    pub fn probes(&self, now: Instant) -> BTreeMap<String, Probe> {
        self.trials
            .iter()
            .filter(|(tag, _)| !self.known.contains_key(*tag))
            .map(|(tag, trial)| (tag.clone(), if now < trial.due { Probe::Running } else { Probe::Failed }))
            .collect()
    }

    /// The manual tests belonged to a core process that is gone.
    pub fn forget_trials(&mut self) {
        self.trials.clear();
        self.restored.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn running(tags: &[&str]) -> BTreeMap<String, Probe> {
        tags.iter().map(|t| (t.to_string(), Probe::Running)).collect()
    }

    fn failed(tags: &[&str]) -> BTreeMap<String, Probe> {
        tags.iter().map(|t| (t.to_string(), Probe::Failed)).collect()
    }

    #[test]
    fn keeps_the_last_delay_when_the_core_drops_it() {
        let mut delays = Delays::default();
        assert_eq!(delays.observe("a", 0, 0), None);
        assert_eq!(delays.observe("a", 120, 100), Some(120));
        assert_eq!(delays.observe("a", 0, 0), Some(120));
        assert_eq!(delays.observe("a", 90, 200), Some(90));
        assert!(delays.probes(Instant::now()).is_empty());
    }

    #[test]
    fn a_manual_test_starts_over() {
        let start = Instant::now();
        let due = start + Duration::from_secs(25);
        let mut delays = Delays::default();
        delays.observe("a", 120, 100);
        delays.observe("b", 80, 100);
        delays.retest(["a".to_owned()], 300, due);
        // The old result is still in the core's history until the test replaces it.
        assert_eq!(delays.observe("a", 120, 100), None);
        assert_eq!(delays.observe("b", 80, 100), Some(80));
        assert_eq!(delays.probes(start), running(&["a"]));
        // Failed: the core drops it, and nothing old comes back.
        assert_eq!(delays.observe("a", 0, 0), None);
        assert_eq!(delays.observe("a", 95, 300), Some(95));
        assert_eq!(delays.observe("a", 0, 0), Some(95));
        assert!(delays.probes(start).is_empty());
    }

    #[test]
    fn no_result_by_the_deadline_is_a_failure_until_one_arrives() {
        let start = Instant::now();
        let due = start + Duration::from_secs(25);
        let mut delays = Delays::default();
        delays.observe("a", 120, 100);
        delays.retest(["a".to_owned(), "b".to_owned()], 300, due);
        assert_eq!(delays.observe("a", 0, 0), None);
        delays.settle(due - Duration::from_secs(1));
        assert_eq!(delays.probes(due - Duration::from_secs(1)), running(&["a", "b"]));
        delays.settle(due);
        assert_eq!(delays.probes(due), failed(&["a", "b"]));
        // A late result still counts.
        assert_eq!(delays.observe("b", 60, 330), Some(60));
        assert_eq!(delays.probes(due), failed(&["a"]));
        // Another manual test runs again.
        let later = due + Duration::from_secs(60);
        delays.retest(["a".to_owned()], 400, later);
        assert_eq!(delays.probes(due), running(&["a"]));
    }

    #[test]
    fn an_older_result_still_held_at_the_deadline_shows_again() {
        let start = Instant::now();
        let due = start + Duration::from_secs(25);
        let mut delays = Delays::default();
        delays.observe("a", 120, 100);
        // The core skipped the test: it still reports the older result.
        delays.retest(["a".to_owned()], 300, due);
        assert_eq!(delays.observe("a", 120, 100), None);
        delays.settle(start);
        assert_eq!(delays.shown("a"), None);
        assert_eq!(delays.probes(start), running(&["a"]));
        delays.settle(due);
        assert_eq!(delays.shown("a"), Some(120));
        assert!(delays.probes(due).is_empty());
        // A new result still replaces it.
        assert_eq!(delays.observe("a", 90, 310), Some(90));
        assert_eq!(delays.observe("a", 0, 0), Some(90));
    }

    #[test]
    fn a_test_still_running_at_the_deadline_can_fail_later() {
        let start = Instant::now();
        let due = start + Duration::from_secs(25);
        let mut delays = Delays::default();
        delays.observe("a", 120, 100);
        delays.retest(["a".to_owned()], 300, due);
        delays.settle(due);
        assert_eq!(delays.shown("a"), Some(120));
        // The test ends after the deadline and fails: the core drops the older result.
        assert_eq!(delays.observe("a", 0, 0), None);
        assert_eq!(delays.probes(due), failed(&["a"]));
    }

    #[test]
    fn trials_of_a_gone_core_are_forgotten() {
        let start = Instant::now();
        let mut delays = Delays::default();
        delays.retest(["a".to_owned()], 300, start);
        assert_eq!(delays.probes(start), failed(&["a"]));
        delays.forget_trials();
        assert!(delays.probes(start).is_empty());
        assert_eq!(delays.observe("a", 50, 10), Some(50));
    }
}
