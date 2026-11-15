//! What the event capsule at the top of the window lists: interruptions that ended, from helperd's
//! record and, on Windows, the GUI's own (the system proxy it manages), newest first by their end.

use helper_api::proto;
use lifecycle::interruptions::{Interruption, Kind};

use crate::format;

/// Whose log directory has more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Logs {
    /// The helper's and the core's.
    Helper,
    App,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub interruption: Interruption,
    /// Where the process that recorded it logs.
    pub logs: Logs,
}

impl Event {
    pub fn title(&self) -> &'static str {
        match self.interruption.kind {
            Kind::CoreExited => "核心意外退出",
            Kind::HelperExited => "Helper 意外退出",
            Kind::SystemProxyOverwritten => "系统代理被其他程序修改",
            Kind::SystemProxyFailed => "系统代理出错",
        }
    }

    /// Unix ms.
    pub fn until(&self) -> i64 {
        self.interruption.until.unwrap_or(self.interruption.since)
    }

    /// How long it lasted, in ms; `None` for a point in time.
    pub fn lasted(&self) -> Option<i64> {
        Some(self.until() - self.interruption.since).filter(|ms| *ms > 0)
    }

    /// When, as a row shows it: the time, or the span and how long it lasted. Times of another day
    /// than `now` (unix ms) have their date.
    pub fn when(&self, now: i64) -> String {
        let stamp = |ms: i64| {
            let today = format::date_time(ms).get(..10) == format::date_time(now).get(..10);
            if today { format::clock(ms) } else { format::date_time(ms) }
        };
        match self.lasted() {
            None => stamp(self.until()),
            Some(lasted) => format!("{} – {} · {}", stamp(self.interruption.since), stamp(self.until()), format::duration(lasted)),
        }
    }
}

/// Both records as last received.
#[derive(Debug, Default)]
pub struct Events {
    helper: Vec<Interruption>,
    local: Vec<Interruption>,
}

impl Events {
    /// helperd's record; `None` (not connected) keeps the last one received.
    pub fn set_helper(&mut self, items: Option<&proto::Interruptions>) {
        if let Some(items) = items {
            self.helper = items.items.iter().filter_map(from_proto).collect();
        }
    }

    pub fn set_local(&mut self, items: &[Interruption]) {
        self.local = items.to_vec();
    }

    pub fn list(&self) -> Vec<Event> {
        let helper = self.helper.iter().map(|i| Event { interruption: i.clone(), logs: Logs::Helper });
        let local = self.local.iter().map(|i| Event { interruption: i.clone(), logs: Logs::App });
        let mut events: Vec<Event> = helper.chain(local).collect();
        events.sort_by_key(|event| std::cmp::Reverse(event.until()));
        events
    }

    /// Events that ended after `seen` (unix ms).
    pub fn unread(&self, seen: i64) -> usize {
        self.list().iter().filter(|event| event.until() > seen).count()
    }

    /// When the newest event ended; `seen` once the list has been opened.
    pub fn newest(&self) -> Option<i64> {
        self.list().first().map(Event::until)
    }
}

fn from_proto(item: &proto::Interruption) -> Option<Interruption> {
    use proto::InterruptionKind as P;
    let kind = match item.kind() {
        P::CoreExited => Kind::CoreExited,
        P::HelperExited => Kind::HelperExited,
        P::SystemProxyOverwritten => Kind::SystemProxyOverwritten,
        P::SystemProxyFailed => Kind::SystemProxyFailed,
        P::Unspecified => return None,
    };
    Some(Interruption {
        id: item.id,
        kind,
        since: item.since,
        until: Some(item.until),
        detail: item.detail.clone(),
        log: Some(item.log.clone()).filter(|log| !log.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(id: u64, kind: proto::InterruptionKind, since: i64, until: i64) -> proto::Interruption {
        proto::Interruption { id, kind: kind.into(), since, until, detail: "d".into(), log: String::new() }
    }

    fn local(id: u64, since: i64, until: i64) -> Interruption {
        Interruption { id, kind: Kind::SystemProxyOverwritten, since, until: Some(until), detail: "Wi-Fi".into(), log: None }
    }

    #[test]
    fn both_records_merge_newest_end_first_and_disconnects_keep_the_last() {
        let mut events = Events::default();
        let items = proto::Interruptions {
            items: vec![
                remote(1, proto::InterruptionKind::HelperExited, 5_000, 5_000),
                remote(0, proto::InterruptionKind::CoreExited, 1_000, 3_000),
                remote(2, proto::InterruptionKind::Unspecified, 0, 9_000),
            ],
        };
        events.set_helper(Some(&items));
        events.set_local(&[local(0, 2_000, 4_000)]);
        events.set_helper(None);
        let list = events.list();
        let shown: Vec<_> = list.iter().map(|e| (e.title(), e.logs, e.lasted())).collect();
        assert_eq!(
            shown,
            [("Helper 意外退出", Logs::Helper, None), ("系统代理被其他程序修改", Logs::App, Some(2_000)), ("核心意外退出", Logs::Helper, Some(2_000))]
        );
        assert_eq!(list[0].interruption.log, None);
        assert_eq!(events.newest(), Some(5_000));
        assert_eq!((events.unread(0), events.unread(3_000), events.unread(5_000)), (3, 2, 0));
    }

    #[test]
    fn a_span_shows_how_long_it_lasted_and_a_point_only_its_time() {
        use chrono::{Local, TimeZone};
        let now = Local.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap().timestamp_millis();
        let span = Event { interruption: local(0, now - 180_000, now - 60_000), logs: Logs::App };
        assert_eq!(span.when(now), format!("{} – {} · 2m 00s", format::clock(now - 180_000), format::clock(now - 60_000)));
        let mut point = span.clone();
        point.interruption.since = now - 60_000;
        assert_eq!(point.when(now), format::clock(now - 60_000));
        let day = 86_400_000;
        assert_eq!(point.when(now + 2 * day), format::date_time(now - 60_000));
        // Across midnight, the earlier end has its date.
        let midnight = Local.with_ymd_and_hms(2026, 6, 16, 0, 1, 0).unwrap().timestamp_millis();
        let across = Event { interruption: local(0, midnight - 180_000, midnight - 60_000), logs: Logs::App };
        assert_eq!(across.when(midnight), format!("{} – {} · 2m 00s", format::date_time(midnight - 180_000), format::clock(midnight - 60_000)));
    }
}
