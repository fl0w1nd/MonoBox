//! Events of what the switches ask for that the user did not cause: from when a condition
//! began to when it ended, kept in a file across restarts, newest first.
//!
//! Sources report whether a condition holds ([`EventLog::set`]) as it changes; the record opens an
//! entry when one begins, updates its detail while it holds and closes it when it ends. Open
//! entries are the problems that hold now, ended ones the history; subscribers get both. An entry
//! still open when the record closes, or when the next process opens the file, ends then. A record
//! opened over a file whose process did not close it while serving adds an entry for that exit.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::state_file::JsonFile;
use crate::supervisor::{CoreState, DownReason, Hooks, Status};

/// Entries kept; the oldest ended ones are dropped.
pub const MAX_ENTRIES: usize = 100;

/// What was done to a system setting when it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    /// Putting ours in place for the running core.
    Apply,
    /// Checking ours stays in place while the core runs.
    Keep,
    /// Putting back what was there before ours.
    Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// The core exited on its own; until the failure was acknowledged or a start was tried.
    CoreExitedUnexpectedly,
    /// The previous helperd process ended while serving without closing its record; a point in
    /// time.
    HelperExitedUnexpectedly,
    /// Another program changed the system proxy on services ours was on.
    SystemProxyOverwritten,
    /// The system proxy operation failed, until it succeeds or no longer applies.
    SystemProxyFailed(Operation),
    /// Setting (`Apply`) or removing (`Restore`) the default resolver failed (macOS), until it
    /// succeeds or no longer applies.
    SystemDnsFailed(Operation),
}

impl EventKind {
    /// Entries that end sooner are dropped: what another program changed was put right, or
    /// checking went through again, before anything depended on it. Failures to apply or restore
    /// are kept however short.
    pub fn grace(self) -> Duration {
        match self {
            Self::SystemProxyOverwritten | Self::SystemProxyFailed(Operation::Keep) | Self::SystemDnsFailed(Operation::Keep) => Duration::from_secs(10),
            Self::CoreExitedUnexpectedly | Self::HelperExitedUnexpectedly | Self::SystemProxyFailed(_) | Self::SystemDnsFailed(_) => Duration::ZERO,
        }
    }
}

/// A system setting helperd or the GUI keeps in place for the switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSetting {
    SystemProxy,
    SystemDns,
}

/// A setting a stop failed to put back, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotRestored {
    pub setting: SystemSetting,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub id: u64,
    pub kind: EventKind,
    /// Unix ms.
    pub start_time_ms: i64,
    /// Unix ms; `None` while the condition holds.
    pub end_time_ms: Option<i64>,
    /// How it ended (core), the error (failed).
    pub detail: String,
    /// The services another program changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<String>,
    /// An excerpt of the core's stdout and stderr.
    pub process_output_excerpt: Option<String>,
}

/// A condition that holds, as a source reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Condition {
    pub detail: String,
    pub services: Vec<String>,
    pub process_output_excerpt: Option<String>,
}

impl Condition {
    pub fn error(error: impl Into<String>) -> Self {
        Self { detail: error.into(), ..Default::default() }
    }

    pub fn services(services: Vec<String>) -> Self {
        Self { services, ..Default::default() }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Saved {
    /// Whether the previous process, once serving, closed the event log cleanly.
    clean_shutdown: bool,
    entries: Vec<Event>,
}

/// Shared by every source; clones write the same file.
#[derive(Clone)]
pub struct EventLog {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    file: JsonFile<Saved>,
    saved: Saved,
    entries: watch::Sender<Vec<Event>>,
}

impl EventLog {
    /// Opens the record at `path`, ending entries a previous process left open; if that process
    /// did not close the record while serving, adds an `unclean_exit` entry. An unreadable file
    /// is logged and replaced. Until [`serving`](Self::serving), ending without closing does not
    /// count as unclean.
    pub fn open(path: impl Into<PathBuf>, unclean_exit: Option<EventKind>) -> Self {
        Self::open_at(path, unclean_exit, now())
    }

    fn open_at(path: impl Into<PathBuf>, unclean_exit: Option<EventKind>, now: i64) -> Self {
        let file = JsonFile::new(path);
        let mut saved: Saved = file
            .load()
            .unwrap_or_else(|error| {
                tracing::error!(%error, "reading the event log failed");
                None
            })
            .unwrap_or_else(|| Saved { clean_shutdown: true, entries: Vec::new() });
        for entry in saved.entries.iter_mut().filter(|entry| entry.end_time_ms.is_none()) {
            entry.end_time_ms = Some(now);
        }
        let unclosed = !saved.clean_shutdown;
        saved.clean_shutdown = true;
        let (entries, _) = watch::channel(Vec::new());
        let mut inner = Inner { file, saved, entries };
        if let Some(kind) = unclean_exit.filter(|_| unclosed) {
            tracing::warn!(?kind, "the previous process did not close the event log");
            inner.push(kind, now, Some(now), Condition::default());
        }
        inner.save();
        Self { inner: Arc::new(Mutex::new(inner)) }
    }

    /// Marks the record open for serving: from here on, ending without [`close`](Self::close)
    /// is an unclean exit.
    pub fn serving(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.saved.clean_shutdown = false;
        inner.save();
    }

    /// Reports whether `kind`'s condition holds now.
    pub fn set(&self, kind: EventKind, condition: Option<Condition>) {
        self.set_at(kind, condition, now());
    }

    fn set_at(&self, kind: EventKind, condition: Option<Condition>, now: i64) {
        let mut inner = self.inner.lock().unwrap();
        let open = inner.saved.entries.iter().position(|entry| entry.kind == kind && entry.end_time_ms.is_none());
        match (open, condition) {
            (None, None) => return,
            (None, Some(condition)) => {
                tracing::warn!(?kind, detail = condition.detail, services = ?condition.services, "event began");
                inner.push(kind, now, None, condition);
            }
            (Some(index), Some(condition)) => {
                let entry = &mut inner.saved.entries[index];
                if entry.detail == condition.detail && entry.services == condition.services && entry.process_output_excerpt == condition.process_output_excerpt {
                    return;
                }
                tracing::warn!(?kind, detail = condition.detail, services = ?condition.services, "event changed");
                entry.detail = condition.detail;
                entry.services = condition.services;
                entry.process_output_excerpt = condition.process_output_excerpt;
            }
            (Some(index), None) => {
                let entry = &mut inner.saved.entries[index];
                let lasted = Duration::from_millis(now.saturating_sub(entry.start_time_ms).max(0) as u64);
                tracing::info!(?kind, ?lasted, "event ended");
                if lasted < kind.grace() {
                    inner.saved.entries.remove(index);
                } else {
                    entry.end_time_ms = Some(now);
                }
            }
        }
        inner.save();
    }

    /// Ends every open entry and marks the record closed, for a clean exit.
    pub fn close(&self) {
        let now = now();
        let mut inner = self.inner.lock().unwrap();
        for entry in inner.saved.entries.iter_mut().filter(|entry| entry.end_time_ms.is_none()) {
            entry.end_time_ms = Some(now);
        }
        inner.saved.clean_shutdown = true;
        inner.save();
    }

    /// Every entry, open and ended, newest first, then every change.
    pub fn subscribe(&self) -> watch::Receiver<Vec<Event>> {
        self.inner.lock().unwrap().entries.subscribe()
    }
}

impl Inner {
    fn push(&mut self, kind: EventKind, start_time_ms: i64, end_time_ms: Option<i64>, condition: Condition) {
        let id = self.saved.entries.iter().map(|entry| entry.id + 1).max().unwrap_or(0);
        let Condition { detail, services, process_output_excerpt } = condition;
        self.saved.entries.insert(0, Event { id, kind, start_time_ms, end_time_ms, detail, services, process_output_excerpt });
        // Open entries stay whatever their age; the ones that ended first go.
        while self.saved.entries.len() > MAX_ENTRIES {
            let first_ended = self.saved.entries.iter().enumerate().filter_map(|(index, entry)| Some((entry.end_time_ms?, index))).min();
            let Some((_, index)) = first_ended else { break };
            self.saved.entries.remove(index);
        }
    }

    fn save(&mut self) {
        if let Err(error) = self.file.save(&self.saved) {
            tracing::error!(%error, "writing the event log failed");
        }
        let entries = &self.saved.entries;
        self.entries.send_if_modified(|current| {
            let changed = current != entries;
            if changed {
                current.clone_from(entries);
            }
            changed
        });
    }
}

/// The core's exit while it is unacknowledged.
pub fn core_exited_unexpectedly(status: &Status) -> Option<Condition> {
    (status.state == CoreState::Failed && status.failure_reason == Some(crate::supervisor::FailureReason::ExitedUnexpectedly)).then(|| Condition {
        detail: status.last_error.clone().unwrap_or_default(),
        services: Vec::new(),
        process_output_excerpt: status.last_exit.as_ref().map(|exit| exit.process_output_excerpt.clone()).filter(|tail| !tail.is_empty()),
    })
}

/// Records the core's exits from every status the supervisor publishes, in order, so one
/// acknowledged right away is not missed.
impl Hooks for EventLog {
    fn core_going_down(&mut self, _: DownReason, _: u64) -> Vec<NotRestored> {
        Vec::new()
    }

    fn published(&self, status: &Status) {
        self.set(EventKind::CoreExitedUnexpectedly, core_exited_unexpectedly(status));
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::ExitInfo;
    use crate::supervisor::testing::status;

    const FAILED: EventKind = EventKind::SystemProxyFailed(Operation::Apply);

    fn condition(detail: &str) -> Option<Condition> {
        Some(Condition::error(detail))
    }

    fn ended(record: &EventLog) -> Vec<(EventKind, i64, Option<i64>, String)> {
        record.subscribe().borrow().iter().filter(|e| e.end_time_ms.is_some()).map(|e| (e.kind, e.start_time_ms, e.end_time_ms, e.detail.clone())).collect()
    }

    fn open(record: &EventLog) -> Vec<(EventKind, String)> {
        record.subscribe().borrow().iter().filter(|e| e.end_time_ms.is_none()).map(|e| (e.kind, e.detail.clone())).collect()
    }

    #[test]
    fn an_entry_is_open_while_its_condition_holds_and_ends_with_the_last_detail() {
        let dir = tempfile::tempdir().unwrap();
        let record = EventLog::open_at(dir.path().join("events.json"), None, 0);
        record.set_at(EventKind::SystemProxyOverwritten, Some(Condition::services(vec!["Wi-Fi".into()])), 1_000);
        record.set_at(EventKind::SystemProxyOverwritten, Some(Condition::services(vec!["Wi-Fi".into(), "Ethernet".into()])), 2_000);
        assert!(ended(&record).is_empty());
        assert_eq!(record.subscribe().borrow()[0].services, ["Wi-Fi", "Ethernet"]);
        record.set_at(EventKind::SystemProxyOverwritten, None, 60_000);
        record.set_at(EventKind::SystemProxyOverwritten, None, 70_000);
        assert!(open(&record).is_empty());
        assert_eq!(ended(&record), [(EventKind::SystemProxyOverwritten, 1_000, Some(60_000), String::new())]);
    }

    #[test]
    fn only_what_another_program_changed_and_keeping_get_a_grace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.json");
        let record = EventLog::open_at(&path, Some(EventKind::HelperExitedUnexpectedly), 0);
        record.set_at(EventKind::SystemProxyFailed(Operation::Keep), condition("SCPreferencesCommitChanges failed"), 1_000);
        record.set_at(EventKind::SystemProxyFailed(Operation::Keep), None, 6_000);
        record.set_at(EventKind::SystemProxyOverwritten, Some(Condition::services(vec!["Wi-Fi".into()])), 1_000);
        record.set_at(EventKind::SystemProxyOverwritten, None, 10_999);
        record.set_at(FAILED, condition("denied"), 7_000);
        record.set_at(FAILED, None, 7_001);
        record.set_at(EventKind::SystemDnsFailed(Operation::Restore), condition("SCDynamicStoreRemoveValue failed"), 7_500);
        record.set_at(EventKind::SystemDnsFailed(Operation::Restore), None, 7_600);
        assert_eq!(
            ended(&record),
            [(EventKind::SystemDnsFailed(Operation::Restore), 7_500, Some(7_600), "SCDynamicStoreRemoveValue failed".into()), (FAILED, 7_000, Some(7_001), "denied".into())]
        );
        record.close();
        let saved = JsonFile::<Saved>::new(&path).load().unwrap().unwrap();
        assert_eq!(saved.entries.len(), 2);
    }

    #[test]
    fn kinds_are_independent_and_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let record = EventLog::open_at(dir.path().join("events.json"), None, 0);
        record.set_at(FAILED, condition("a"), 1_000);
        record.set_at(EventKind::SystemProxyFailed(Operation::Restore), condition("b"), 1_500);
        record.set_at(EventKind::CoreExitedUnexpectedly, condition("c"), 2_000);
        assert_eq!(open(&record).len(), 3);
        record.set_at(FAILED, None, 30_000);
        record.set_at(EventKind::CoreExitedUnexpectedly, None, 40_000);
        assert_eq!(open(&record), [(EventKind::SystemProxyFailed(Operation::Restore), "b".into())]);
        let ids: Vec<u64> = record.subscribe().borrow().iter().map(|e| e.id).collect();
        assert_eq!(ended(&record).iter().map(|e| e.0).collect::<Vec<_>>(), [EventKind::CoreExitedUnexpectedly, FAILED]);
        assert_eq!(ids, [2, 1, 0]);
    }

    #[test]
    fn a_record_left_open_while_serving_ends_its_entries_and_adds_the_unclean_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.json");
        let record = EventLog::open_at(&path, Some(EventKind::HelperExitedUnexpectedly), 0);
        record.set_at(FAILED, condition("denied"), 500);
        drop(record);
        let not_serving = EventLog::open_at(&path, Some(EventKind::HelperExitedUnexpectedly), 700);
        assert_eq!(ended(&not_serving), [(FAILED, 500, Some(700), "denied".into())], "ending before serving is not an unclean exit");
        not_serving.serving();
        not_serving.set_at(EventKind::CoreExitedUnexpectedly, condition("signal 9"), 1_000);
        drop(not_serving);
        let reopened = EventLog::open_at(&path, Some(EventKind::HelperExitedUnexpectedly), 50_000);
        assert_eq!(
            ended(&reopened)[..2],
            [(EventKind::HelperExitedUnexpectedly, 50_000, Some(50_000), String::new()), (EventKind::CoreExitedUnexpectedly, 1_000, Some(50_000), "signal 9".into())]
        );
        drop(reopened);
        let again = EventLog::open_at(&path, Some(EventKind::HelperExitedUnexpectedly), 90_000);
        assert_eq!(ended(&again).len(), 3, "the unclean exit is added once");
        let unmarked = EventLog::open_at(dir.path().join("other.json"), None, 0);
        unmarked.serving();
        drop(unmarked);
        assert!(ended(&EventLog::open_at(dir.path().join("other.json"), None, 1_000)).is_empty());
    }

    #[test]
    fn closing_ends_open_entries_whatever_their_grace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.json");
        let record = EventLog::open_at(&path, Some(EventKind::HelperExitedUnexpectedly), 0);
        record.serving();
        record.set(EventKind::SystemProxyOverwritten, Some(Condition::services(vec!["Wi-Fi".into()])));
        record.close();
        let saved = JsonFile::<Saved>::new(&path).load().unwrap().unwrap();
        assert!(saved.clean_shutdown);
        assert!(saved.entries[0].end_time_ms.is_some());
    }

    #[test]
    fn an_unreadable_record_starts_empty_and_only_the_newest_entries_stay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.json");
        std::fs::write(&path, b"{").unwrap();
        let record = EventLog::open_at(&path, Some(EventKind::HelperExitedUnexpectedly), 0);
        assert!(ended(&record).is_empty());
        for i in 0..MAX_ENTRIES as i64 + 5 {
            record.set_at(EventKind::CoreExitedUnexpectedly, condition(&i.to_string()), i * 10);
            record.set_at(EventKind::CoreExitedUnexpectedly, None, i * 10 + 5);
        }
        let entries = record.subscribe().borrow().clone();
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(entries[0].detail, (MAX_ENTRIES + 4).to_string());
    }

    #[test]
    fn an_open_entry_outlives_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let record = EventLog::open_at(dir.path().join("events.json"), None, 0);
        record.set_at(EventKind::SystemProxyOverwritten, Some(Condition::services(vec!["Wi-Fi".into()])), 1);
        for i in 0..MAX_ENTRIES as i64 + 5 {
            record.set_at(EventKind::CoreExitedUnexpectedly, condition(&i.to_string()), 10 + i * 10);
            record.set_at(EventKind::CoreExitedUnexpectedly, None, 15 + i * 10);
        }
        record.set_at(EventKind::SystemProxyOverwritten, None, 60_000);
        // It ended last, so a newer entry pushes out an older ending instead.
        record.set_at(EventKind::CoreExitedUnexpectedly, condition("next"), 70_000);
        record.set_at(EventKind::CoreExitedUnexpectedly, None, 80_000);
        let entries = record.subscribe().borrow().clone();
        assert_eq!(entries.len(), MAX_ENTRIES);
        let overwritten = entries.iter().find(|e| e.kind == EventKind::SystemProxyOverwritten).unwrap();
        assert_eq!((overwritten.start_time_ms, overwritten.end_time_ms), (1, Some(60_000)));
    }

    #[test]
    fn only_a_crash_is_a_core_exit_condition() {
        let mut crashed = status(CoreState::Failed, 3, None);
        crashed.failure_reason = Some(crate::supervisor::FailureReason::ExitedUnexpectedly);
        crashed.last_error = Some("exit code 1".into());
        crashed.last_exit = Some(ExitInfo { code: Some(1), signal: None, process_output_excerpt: "FATAL".into() });
        assert_eq!(core_exited_unexpectedly(&crashed), Some(Condition { detail: "exit code 1".into(), services: Vec::new(), process_output_excerpt: Some("FATAL".into()) }));
        let mut failed_start = crashed.clone();
        failed_start.failure_reason = Some(crate::supervisor::FailureReason::StartFailed);
        assert_eq!(core_exited_unexpectedly(&failed_start), None);
        assert_eq!(core_exited_unexpectedly(&status(CoreState::Stopped, 3, None)), None);
    }

    #[test]
    fn a_crash_acknowledged_at_once_is_still_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let record = EventLog::open_at(dir.path().join("events.json"), None, 0);
        let mut crashed = status(CoreState::Failed, 3, None);
        crashed.failure_reason = Some(crate::supervisor::FailureReason::ExitedUnexpectedly);
        crashed.last_error = Some("exit code 1".into());
        record.published(&crashed);
        record.published(&status(CoreState::Stopped, 3, None));
        assert_eq!(ended(&record).iter().map(|e| (e.0, e.3.as_str())).collect::<Vec<_>>(), [(EventKind::CoreExitedUnexpectedly, "exit code 1")]);
    }
}
