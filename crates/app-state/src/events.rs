//! The event records of helperd and, on Windows, the GUI's own (the system proxy it manages):
//! ended entries are what the event capsule at the top of the window lists, newest first by
//! their end; open ones are the problems the switches show.

use helper_api::proto;
use lifecycle::events::{EventKind, Operation};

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
            EventKind::SystemProxyFailed(_) => "系统代理设置失败",
            EventKind::SystemDnsFailed(_) => "系统 DNS 设置失败",
        }
    }

    /// What a row shows under the title: the services another program changed, else the error
    /// or how the core ended.
    pub fn detail(&self) -> String {
        match self.event.kind {
            EventKind::SystemProxyOverwritten => self.event.services.join("、"),
            _ => self.event.detail.clone(),
        }
    }

    /// The switch whose problem it is while open.
    fn switch(&self) -> Option<Switch> {
        match self.event.kind {
            EventKind::SystemProxyOverwritten | EventKind::SystemProxyFailed(_) => Some(Switch::SystemProxy),
            EventKind::SystemDnsFailed(_) => Some(Switch::Tun),
            EventKind::CoreExitedUnexpectedly | EventKind::HelperExitedUnexpectedly => None,
        }
    }

    fn failed(&self) -> bool {
        matches!(self.event.kind, EventKind::SystemProxyFailed(_) | EventKind::SystemDnsFailed(_))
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    SystemProxy,
    Tun,
}

/// A switch's open entries: what holds now on the system settings it keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Problems(Vec<Event>);

impl Problems {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// A setting failed, not only changed by another program.
    pub fn failed(&self) -> bool {
        self.0.iter().any(Event::failed)
    }

    /// The problems in a few words, for the tray row and the switch's name.
    pub fn note(&self) -> Option<&'static str> {
        let overwritten = self.0.iter().any(|event| !event.failed());
        match (overwritten, self.failed()) {
            (true, true) => Some("被修改、出错"),
            (true, false) => Some("被修改"),
            (false, true) => Some("出错"),
            (false, false) => None,
        }
    }

    /// The problems in full, one fact per line: the services another program changed, then each
    /// failure's title and error.
    pub fn detail(&self) -> Option<String> {
        let overwritten = self.0.iter().filter(|event| !event.failed()).map(|event| format!("{} 被其他程序修改", event.detail()));
        let failed = self.0.iter().filter(|event| event.failed()).flat_map(|event| [event.title().to_owned(), event.detail()]);
        let lines: Vec<String> = overwritten.chain(failed).collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

/// Both records as last received.
#[derive(Debug, Default)]
pub struct Events {
    helper: Vec<lifecycle::events::Event>,
    local: Vec<lifecycle::events::Event>,
}

impl Events {
    /// helperd's record; `None` (not connected) keeps the ended entries last received and drops
    /// the open ones, which only a connected helperd keeps current.
    pub fn set_helper(&mut self, items: Option<&proto::Events>) {
        match items {
            Some(items) => self.helper = items.items.iter().filter_map(from_proto).collect(),
            None => self.helper.retain(|event| event.end_time_ms.is_some()),
        }
    }

    pub fn set_local(&mut self, items: &[lifecycle::events::Event]) {
        self.local = items.to_vec();
    }

    /// Both records' entries.
    fn all(&self) -> impl Iterator<Item = Event> + '_ {
        let helper = self.helper.iter().map(|i| Event { event: i.clone(), log_source: LogSource::Helper });
        let local = self.local.iter().map(|i| Event { event: i.clone(), log_source: LogSource::App });
        helper.chain(local)
    }

    /// The ended entries, newest end first.
    pub fn list(&self) -> Vec<Event> {
        let mut events: Vec<Event> = self.all().filter(|event| event.event.end_time_ms.is_some()).collect();
        events.sort_by_key(|event| std::cmp::Reverse(event.end_time_ms()));
        events
    }

    /// The open entries of `switch`, oldest first.
    pub fn problems(&self, switch: Switch) -> Problems {
        let mut events: Vec<Event> = self.all().filter(|event| event.event.end_time_ms.is_none() && event.switch() == Some(switch)).collect();
        events.sort_by_key(|event| event.event.start_time_ms);
        Problems(events)
    }

    /// Entries that ended after `seen` (unix ms).
    pub fn unread(&self, seen: i64) -> usize {
        self.list().iter().filter(|event| event.end_time_ms() > seen).count()
    }

    /// When the newest entry ended; `seen` once the list has been opened.
    pub fn latest_end_time_ms(&self) -> Option<i64> {
        self.list().first().map(Event::end_time_ms)
    }
}

fn from_proto(item: &proto::Event) -> Option<lifecycle::events::Event> {
    use proto::EventKind as P;
    let operation = || match item.operation() {
        proto::Operation::Apply => Some(Operation::Apply),
        proto::Operation::Keep => Some(Operation::Keep),
        proto::Operation::Restore => Some(Operation::Restore),
        proto::Operation::Unspecified => None,
    };
    let kind = match item.kind() {
        P::CoreExitedUnexpectedly => EventKind::CoreExitedUnexpectedly,
        P::HelperExitedUnexpectedly => EventKind::HelperExitedUnexpectedly,
        P::SystemProxyOverwritten => EventKind::SystemProxyOverwritten,
        P::SystemProxyFailed => EventKind::SystemProxyFailed(operation()?),
        P::SystemDnsFailed => EventKind::SystemDnsFailed(operation()?),
        P::Unspecified => return None,
    };
    Some(lifecycle::events::Event {
        id: item.id,
        kind,
        start_time_ms: item.start_time_ms,
        end_time_ms: item.end_time_ms,
        detail: item.detail.clone(),
        services: item.services.clone(),
        process_output_excerpt: Some(item.process_output_excerpt.clone()).filter(|log| !log.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(id: u64, kind: proto::EventKind, start_time_ms: i64, end_time_ms: Option<i64>) -> proto::Event {
        proto::Event { id, kind: kind.into(), start_time_ms, end_time_ms, detail: "d".into(), ..Default::default() }
    }

    fn with_operation(mut event: proto::Event, operation: proto::Operation) -> proto::Event {
        event.set_operation(operation);
        event
    }

    fn local(id: u64, kind: EventKind, start_time_ms: i64, end_time_ms: Option<i64>) -> lifecycle::events::Event {
        let (detail, services) = match kind {
            EventKind::SystemProxyOverwritten => (String::new(), vec!["Wi-Fi".to_owned(), "以太网".to_owned()]),
            _ => ("denied".to_owned(), Vec::new()),
        };
        lifecycle::events::Event { id, kind, start_time_ms, end_time_ms, detail, services, process_output_excerpt: None }
    }

    #[test]
    fn ended_entries_merge_newest_end_first_and_disconnects_keep_them() {
        let mut events = Events::default();
        let items = proto::Events {
            items: vec![
                with_operation(remote(3, proto::EventKind::SystemDnsFailed, 6_000, None), proto::Operation::Apply),
                remote(1, proto::EventKind::HelperExitedUnexpectedly, 5_000, Some(5_000)),
                remote(0, proto::EventKind::CoreExitedUnexpectedly, 1_000, Some(3_000)),
                remote(2, proto::EventKind::Unspecified, 0, Some(9_000)),
                remote(4, proto::EventKind::SystemProxyFailed, 0, Some(9_000)),
            ],
        };
        events.set_helper(Some(&items));
        events.set_local(&[local(0, EventKind::SystemProxyOverwritten, 2_000, Some(4_000))]);
        assert!(!events.problems(Switch::Tun).is_empty());
        events.set_helper(None);
        assert!(events.problems(Switch::Tun).is_empty());
        let list = events.list();
        let shown: Vec<_> = list.iter().map(|e| (e.title(), e.detail(), e.log_source, e.duration_ms())).collect();
        assert_eq!(
            shown,
            [
                ("Helper 意外退出", "d".to_owned(), LogSource::Helper, None),
                ("系统代理被其他程序修改", "Wi-Fi、以太网".to_owned(), LogSource::App, Some(2_000)),
                ("核心意外退出", "d".to_owned(), LogSource::Helper, Some(2_000)),
            ]
        );
        assert_eq!(list[0].event.process_output_excerpt, None);
        assert_eq!(events.latest_end_time_ms(), Some(5_000));
        assert_eq!((events.unread(0), events.unread(3_000), events.unread(5_000)), (3, 2, 0));
    }

    #[test]
    fn each_switch_shows_its_open_entries_from_both_records() {
        let mut events = Events::default();
        let items = proto::Events {
            items: vec![
                with_operation(remote(2, proto::EventKind::SystemDnsFailed, 3_000, None), proto::Operation::Restore),
                with_operation(remote(1, proto::EventKind::SystemDnsFailed, 2_000, None), proto::Operation::Apply),
                remote(0, proto::EventKind::CoreExitedUnexpectedly, 1_000, None),
            ],
        };
        events.set_helper(Some(&items));
        let tun = events.problems(Switch::Tun);
        assert_eq!((tun.note(), tun.detail().as_deref(), tun.failed()), (Some("出错"), Some("系统 DNS 设置失败\nd\n系统 DNS 设置失败\nd"), true));
        assert!(events.problems(Switch::SystemProxy).is_empty() && events.list().is_empty());

        events.set_local(&[local(0, EventKind::SystemProxyOverwritten, 1_000, None)]);
        let proxy = events.problems(Switch::SystemProxy);
        assert_eq!((proxy.note(), proxy.detail().as_deref(), proxy.failed()), (Some("被修改"), Some("Wi-Fi、以太网 被其他程序修改"), false));

        events.set_local(&[local(1, EventKind::SystemProxyFailed(Operation::Keep), 2_000, None), local(0, EventKind::SystemProxyOverwritten, 1_000, None)]);
        let proxy = events.problems(Switch::SystemProxy);
        assert_eq!((proxy.note(), proxy.detail().as_deref(), proxy.failed()), (Some("被修改、出错"), Some("Wi-Fi、以太网 被其他程序修改\n系统代理设置失败\ndenied"), true));

        let none = Problems::default();
        assert_eq!((none.note(), none.detail(), none.failed()), (None, None, false));
    }

    #[test]
    fn times_are_in_minutes_with_the_date_only_where_it_differs() {
        use chrono::{Local, TimeZone};
        let at = |y, mo, d, h, mi| Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap().timestamp_millis();
        let event = |start_time_ms, end_time_ms| Event { event: local(0, EventKind::SystemProxyOverwritten, start_time_ms, Some(end_time_ms)), log_source: LogSource::App };
        let now = at(2026, 6, 15, 12, 0);
        assert_eq!(event(at(2026, 6, 15, 11, 57), at(2026, 6, 15, 11, 59)).when(now), "11:57 – 11:59 · 2m 00s");
        assert_eq!(event(at(2026, 6, 15, 11, 59), at(2026, 6, 15, 11, 59)).when(now), "11:59");
        assert_eq!(event(at(2026, 6, 14, 10, 0), at(2026, 6, 14, 11, 7)).when(now), "06-14 10:00 – 11:07 · 1h 07m");
        assert_eq!(event(at(2026, 6, 14, 23, 58), at(2026, 6, 15, 0, 3)).when(now), "06-14 23:58 – 06-15 00:03 · 5m 00s");
        assert_eq!(event(at(2025, 12, 31, 23, 0), at(2025, 12, 31, 23, 1)).when(now), "2025-12-31 23:00 – 23:01 · 1m 00s");
    }
}
