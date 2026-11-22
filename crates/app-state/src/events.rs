//! What the event capsule at the top of the window lists: events that ended, from helperd's
//! record and, on Windows, the GUI's own (the system proxy it manages), newest first by their end.

use helper_api::proto;
use lifecycle::events::EventKind;

use crate::format;

/// Whose log directory has more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    /// The helper's and the core's.
    Helper,
    App,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub event: lifecycle::events::Event,
    /// Where the process that recorded it logs.
    pub log_source: LogSource,
}

impl Event {
    pub fn title(&self) -> &'static str {
        match self.event.kind {
            EventKind::CoreExitedUnexpectedly => "核心意外退出",
            EventKind::HelperExitedUnexpectedly => "Helper 意外退出",
            EventKind::SystemProxyOverwritten => "系统代理被其他程序修改",
            EventKind::SystemProxyFailed => "系统代理出错",
        }
    }

    /// Unix ms.
    pub fn end_time_ms(&self) -> i64 {
        self.event.end_time_ms.unwrap_or(self.event.start_time_ms)
    }

    /// How long it lasted, in ms; `None` for a point in time.
    pub fn duration_ms(&self) -> Option<i64> {
        Some(self.end_time_ms() - self.event.start_time_ms).filter(|ms| *ms > 0)
    }

    /// When, as a row shows it, in minutes: the time, or the span and how long it lasted. A time
    /// of another day than `now` (unix ms) has its date, of another year also the year; the end
    /// of a span has its date only on another day than its start.
    pub fn when(&self, now: i64) -> String {
        let start_time_ms = self.event.start_time_ms;
        match self.duration_ms() {
            None => stamp(self.end_time_ms(), now),
            Some(duration_ms) => format!("{} – {} · {}", stamp(start_time_ms, now), stamp(self.end_time_ms(), start_time_ms), format::duration(duration_ms)),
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
    helper: Vec<lifecycle::events::Event>,
    local: Vec<lifecycle::events::Event>,
}

impl Events {
    /// helperd's record; `None` (not connected) keeps the last one received.
    pub fn set_helper(&mut self, items: Option<&proto::Events>) {
        if let Some(items) = items {
            self.helper = items.items.iter().filter_map(from_proto).collect();
        }
    }

    pub fn set_local(&mut self, items: &[lifecycle::events::Event]) {
        self.local = items.to_vec();
    }

    pub fn list(&self) -> Vec<Event> {
        let helper = self.helper.iter().map(|i| Event { event: i.clone(), log_source: LogSource::Helper });
        let local = self.local.iter().map(|i| Event { event: i.clone(), log_source: LogSource::App });
        let mut events: Vec<Event> = helper.chain(local).collect();
        events.sort_by_key(|event| std::cmp::Reverse(event.end_time_ms()));
        events
    }

    /// Events that ended after `seen` (unix ms).
    pub fn unread(&self, seen: i64) -> usize {
        self.list().iter().filter(|event| event.end_time_ms() > seen).count()
    }

    /// When the newest event ended; `seen` once the list has been opened.
    pub fn latest_end_time_ms(&self) -> Option<i64> {
        self.list().first().map(Event::end_time_ms)
    }
}

fn from_proto(item: &proto::Event) -> Option<lifecycle::events::Event> {
    use proto::EventKind as P;
    let kind = match item.kind() {
        P::CoreExitedUnexpectedly => EventKind::CoreExitedUnexpectedly,
        P::HelperExitedUnexpectedly => EventKind::HelperExitedUnexpectedly,
        P::SystemProxyOverwritten => EventKind::SystemProxyOverwritten,
        P::SystemProxyFailed => EventKind::SystemProxyFailed,
        P::Unspecified => return None,
    };
    Some(lifecycle::events::Event {
        id: item.id,
        kind,
        start_time_ms: item.start_time_ms,
        end_time_ms: Some(item.end_time_ms),
        detail: item.detail.clone(),
        process_output_excerpt: Some(item.process_output_excerpt.clone()).filter(|log| !log.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(id: u64, kind: proto::EventKind, start_time_ms: i64, end_time_ms: i64) -> proto::Event {
        proto::Event { id, kind: kind.into(), start_time_ms, end_time_ms, detail: "d".into(), process_output_excerpt: String::new() }
    }

    fn local(id: u64, start_time_ms: i64, end_time_ms: i64) -> lifecycle::events::Event {
        lifecycle::events::Event { id, kind: EventKind::SystemProxyOverwritten, start_time_ms, end_time_ms: Some(end_time_ms), detail: "Wi-Fi".into(), process_output_excerpt: None }
    }

    #[test]
    fn both_records_merge_newest_end_first_and_disconnects_keep_the_last() {
        let mut events = Events::default();
        let items = proto::Events {
            items: vec![
                remote(1, proto::EventKind::HelperExitedUnexpectedly, 5_000, 5_000),
                remote(0, proto::EventKind::CoreExitedUnexpectedly, 1_000, 3_000),
                remote(2, proto::EventKind::Unspecified, 0, 9_000),
            ],
        };
        events.set_helper(Some(&items));
        events.set_local(&[local(0, 2_000, 4_000)]);
        events.set_helper(None);
        let list = events.list();
        let shown: Vec<_> = list.iter().map(|e| (e.title(), e.log_source, e.duration_ms())).collect();
        assert_eq!(
            shown,
            [("Helper 意外退出", LogSource::Helper, None), ("系统代理被其他程序修改", LogSource::App, Some(2_000)), ("核心意外退出", LogSource::Helper, Some(2_000))]
        );
        assert_eq!(list[0].event.process_output_excerpt, None);
        assert_eq!(events.latest_end_time_ms(), Some(5_000));
        assert_eq!((events.unread(0), events.unread(3_000), events.unread(5_000)), (3, 2, 0));
    }

    #[test]
    fn times_are_in_minutes_with_the_date_only_where_it_differs() {
        use chrono::{Local, TimeZone};
        let at = |y, mo, d, h, mi| Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap().timestamp_millis();
        let event = |start_time_ms, end_time_ms| Event { event: local(0, start_time_ms, end_time_ms), log_source: LogSource::App };
        let now = at(2026, 6, 15, 12, 0);
        assert_eq!(event(at(2026, 6, 15, 11, 57), at(2026, 6, 15, 11, 59)).when(now), "11:57 – 11:59 · 2m 00s");
        assert_eq!(event(at(2026, 6, 15, 11, 59), at(2026, 6, 15, 11, 59)).when(now), "11:59");
        assert_eq!(event(at(2026, 6, 14, 10, 0), at(2026, 6, 14, 11, 7)).when(now), "06-14 10:00 – 11:07 · 1h 07m");
        assert_eq!(event(at(2026, 6, 14, 23, 58), at(2026, 6, 15, 0, 3)).when(now), "06-14 23:58 – 06-15 00:03 · 5m 00s");
        assert_eq!(event(at(2025, 12, 31, 23, 0), at(2025, 12, 31, 23, 1)).when(now), "2025-12-31 23:00 – 23:01 · 1m 00s");
    }
}
