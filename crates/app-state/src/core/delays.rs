//! The delay shown for each outbound. The core keeps only its latest URL test result and drops it
//! whenever a connection through a URLTest group fails, even when the destination was at fault (a
//! name that does not resolve), so its delays come and go with the traffic. The page keeps the
//! last result instead; a manual test starts the tested outbounds over, so one that fails it
//! shows as untested rather than keeping its old delay.

use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct Delays {
    /// Milliseconds, by outbound tag.
    known: HashMap<String, u32>,
    /// When the last manual test of each outbound started, in Unix seconds: results from before
    /// it are the old ones, still in the core's history while the test runs.
    tested_at: HashMap<String, i64>,
}

impl Delays {
    /// Takes what the core reports for `tag` (`delay` 0 when it has nothing, `time` in Unix
    /// seconds) and returns the delay to show.
    pub fn observe(&mut self, tag: &str, delay: i32, time: i64) -> Option<u32> {
        let fresh = self.tested_at.get(tag).is_none_or(|&since| time >= since);
        if delay > 0 && fresh {
            self.known.insert(tag.to_owned(), delay as u32);
        }
        self.known.get(tag).copied()
    }

    /// A manual test of `tags` started at `now` (Unix seconds): forget what they showed.
    pub fn retest(&mut self, tags: impl IntoIterator<Item = String>, now: i64) {
        for tag in tags {
            self.known.remove(&tag);
            self.tested_at.insert(tag, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_delay_when_the_core_drops_it() {
        let mut delays = Delays::default();
        assert_eq!(delays.observe("a", 0, 0), None);
        assert_eq!(delays.observe("a", 120, 100), Some(120));
        assert_eq!(delays.observe("a", 0, 0), Some(120));
        assert_eq!(delays.observe("a", 90, 200), Some(90));
    }

    #[test]
    fn a_manual_test_starts_over() {
        let mut delays = Delays::default();
        delays.observe("a", 120, 100);
        delays.observe("b", 80, 100);
        delays.retest(["a".to_owned()], 300);
        // The old result is still in the core's history until the test replaces it.
        assert_eq!(delays.observe("a", 120, 100), None);
        assert_eq!(delays.observe("b", 80, 100), Some(80));
        // Failed: the core drops it, and nothing old comes back.
        assert_eq!(delays.observe("a", 0, 0), None);
        assert_eq!(delays.observe("a", 95, 300), Some(95));
        assert_eq!(delays.observe("a", 0, 0), Some(95));
    }
}
