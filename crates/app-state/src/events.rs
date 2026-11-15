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

    /// When, as a row shows it, in minutes: the time, or the span and how long it lasted. A time
    /// of another day than `now` (unix ms) has its date, of another year also the year; the end
    /// of a span has its date only on another day than its start.
    pub fn when(&self, now: i64) -> String {
        let since = self.interruption.since;
        match self.lasted() {
            None => stamp(self.until(), now),
            Some(lasted) => format!("{} – {} · {}", stamp(since, now), stamp(self.until(), since), format::duration(lasted)),
        }
    }
}

/// `unix_ms` in local time: `18:19`, `11-14 18:19` on another day than `reference`, `2025-11-14
/// 18:19` in another year.
fn stamp(unix_ms: i64, reference: i64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    let local = |ms: i64| Local.timestamp_millis_opt(ms).earliest();
    let (Some(at), Some(reference)) = (local(unix_ms), local(reference)) else { return "—".into() };
    let pattern = if at.date_naive() == reference.date_naive() {
        "%H:%M"
    } else if at.year() == reference.year() {
        "%m-%d %H:%M"
    } else {
        "%Y-%m-%d %H:%M"
    };
    at.format(pattern).to_string()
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
    fn times_are_in_minutes_with_the_date_only_where_it_differs() {
        use chrono::{Local, TimeZone};
        let at = |y, mo, d, h, mi| Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap().timestamp_millis();
        let event = |since, until| Event { interruption: local(0, since, until), logs: Logs::App };
        let now = at(2026, 6, 15, 12, 0);
        assert_eq!(event(at(2026, 6, 15, 11, 57), at(2026, 6, 15, 11, 59)).when(now), "11:57 – 11:59 · 2m 00s");
        assert_eq!(event(at(2026, 6, 15, 11, 59), at(2026, 6, 15, 11, 59)).when(now), "11:59");
        assert_eq!(event(at(2026, 6, 14, 10, 0), at(2026, 6, 14, 11, 7)).when(now), "06-14 10:00 – 11:07 · 1h 07m");
        assert_eq!(event(at(2026, 6, 14, 23, 58), at(2026, 6, 15, 0, 3)).when(now), "06-14 23:58 – 06-15 00:03 · 5m 00s");
        assert_eq!(event(at(2025, 12, 31, 23, 0), at(2025, 12, 31, 23, 1)).when(now), "2025-12-31 23:00 – 23:01 · 1m 00s");
    }
}
