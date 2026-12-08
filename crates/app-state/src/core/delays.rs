use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct Delays {
    known: HashMap<String, u32>,
    tested_at: HashMap<String, i64>,
}

impl Delays {
    pub fn observe(&mut self, tag: &str, delay: i32, time: i64) -> Option<u32> {
        // sing-box can discard a URL-test result when a connection through the group fails.
        let fresh = self.tested_at.get(tag).is_none_or(|&since| time >= since);
        if delay > 0 && fresh {
            self.known.insert(tag.to_owned(), delay as u32);
        }
        self.known.get(tag).copied()
    }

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
        assert_eq!(delays.observe("a", 120, 100), None);
        assert_eq!(delays.observe("b", 80, 100), Some(80));
        assert_eq!(delays.observe("a", 0, 0), None);
        assert_eq!(delays.observe("a", 95, 300), Some(95));
        assert_eq!(delays.observe("a", 0, 0), Some(95));
    }
}
