//! Interruptions of what the switches ask for that the user did not cause: from when a condition
//! began to when it ended, kept in a file across restarts, newest first.
//!
//! Sources report whether a condition holds ([`Record::set`]); the record opens an entry when one
//! begins, updates its detail while it holds and closes it when it ends. An entry still open when
//! the record closes, or when the next process opens the file, ends then. A record opened over a
//! file whose process did not close it can add an entry for that exit.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::state_file::JsonFile;
use crate::supervisor::{CoreState, Status};
use crate::system_setting::SettingState;

/// Entries kept; the oldest ended ones are dropped.
pub const KEPT: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The core exited on its own; until the failure was acknowledged or a start was tried.
    CoreExited,
    /// The previous helperd process ended without closing its record; a point in time.
    HelperExited,
    /// Another program changed the system proxy on services ours was on.
    SystemProxyOverwritten,
    /// Applying, keeping or restoring the system proxy failed.
    SystemProxyFailed,
}

impl Kind {
    /// Entries that end sooner are dropped: the condition cleared up on its own before anything
    /// depended on it.
    pub fn grace(self) -> Duration {
        match self {
            Self::SystemProxyFailed | Self::SystemProxyOverwritten => Duration::from_secs(10),
            Self::CoreExited | Self::HelperExited => Duration::ZERO,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interruption {
    pub id: u64,
    pub kind: Kind,
    /// Unix ms.
    pub since: i64,
    /// Unix ms; `None` while the condition holds.
    pub until: Option<i64>,
    /// How it ended (core), the services (overwritten), the error (failed).
    pub detail: String,
    /// The core's stderr tail.
    pub log: Option<String>,
}

/// A condition that holds, as a source reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub detail: String,
    pub log: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    /// A process has the record open.
    open: bool,
    entries: Vec<Interruption>,
}

/// Shared by every source; clones write the same file.
#[derive(Clone)]
pub struct Record {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    file: JsonFile<Saved>,
    saved: Saved,
    entries: watch::Sender<Vec<Interruption>>,
}

impl Record {
    /// Opens the record at `path`, ending entries a previous process left open; if that process
    /// did not close the record, adds an `unclean_exit` entry. An unreadable file is logged and
    /// replaced.
    pub fn open(path: impl Into<PathBuf>, unclean_exit: Option<Kind>) -> Self {
        Self::open_at(path, unclean_exit, now())
    }

    fn open_at(path: impl Into<PathBuf>, unclean_exit: Option<Kind>, now: i64) -> Self {
        let file = JsonFile::new(path);
        let mut saved: Saved = file
            .load()
            .unwrap_or_else(|error| {
                tracing::error!(%error, "reading the interruption record failed");
                None
            })
            .unwrap_or_default();
        for entry in saved.entries.iter_mut().filter(|entry| entry.until.is_none()) {
            entry.until = Some(now);
        }
        let unclosed = saved.open;
        saved.open = true;
        let (entries, _) = watch::channel(Vec::new());
        let mut inner = Inner { file, saved, entries };
        if let Some(kind) = unclean_exit.filter(|_| unclosed) {
            tracing::warn!(?kind, "the previous process did not close the interruption record");
            inner.push(kind, now, Some(now), Condition { detail: String::new(), log: None });
        }
        inner.save();
        Self { inner: Arc::new(Mutex::new(inner)) }
    }

    /// Reports whether `kind`'s condition holds now.
    pub fn set(&self, kind: Kind, condition: Option<Condition>) {
        self.set_at(kind, condition, now());
    }

    fn set_at(&self, kind: Kind, condition: Option<Condition>, now: i64) {
        let mut inner = self.inner.lock().unwrap();
        let open = inner.saved.entries.iter().position(|entry| entry.kind == kind && entry.until.is_none());
        match (open, condition) {
            (None, None) => return,
            (None, Some(condition)) => {
                tracing::warn!(?kind, detail = condition.detail, "interruption began");
                inner.push(kind, now, None, condition);
            }
            (Some(index), Some(condition)) => {
                let entry = &mut inner.saved.entries[index];
                if entry.detail == condition.detail && entry.log == condition.log {
                    return;
                }
                entry.detail = condition.detail;
                entry.log = condition.log;
            }
            (Some(index), None) => {
                let entry = &mut inner.saved.entries[index];
                let lasted = Duration::from_millis(now.saturating_sub(entry.since).max(0) as u64);
                tracing::info!(?kind, ?lasted, "interruption ended");
                if lasted < kind.grace() {
                    inner.saved.entries.remove(index);
                } else {
                    entry.until = Some(now);
                }
            }
        }
        inner.save();
    }

    /// Ends every open entry and marks the record closed, for a clean exit.
    pub fn close(&self) {
        let now = now();
        let mut inner = self.inner.lock().unwrap();
        for entry in inner.saved.entries.iter_mut().filter(|entry| entry.until.is_none()) {
            entry.until = Some(now);
        }
        inner.saved.open = false;
        inner.save();
    }

    /// Ended entries, newest first, then every change.
    pub fn subscribe(&self) -> watch::Receiver<Vec<Interruption>> {
        self.inner.lock().unwrap().entries.subscribe()
    }
}

impl Inner {
    fn push(&mut self, kind: Kind, since: i64, until: Option<i64>, condition: Condition) {
        let id = self.saved.entries.iter().map(|entry| entry.id + 1).max().unwrap_or(0);
        self.saved.entries.insert(0, Interruption { id, kind, since, until, detail: condition.detail, log: condition.log });
        // Open entries stay whatever their age; the ones that ended first go.
        while self.saved.entries.len() > KEPT {
            let first_ended = self.saved.entries.iter().enumerate().filter_map(|(index, entry)| Some((entry.until?, index))).min();
            let Some((_, index)) = first_ended else { break };
            self.saved.entries.remove(index);
        }
    }

    fn save(&mut self) {
        if let Err(error) = self.file.save(&self.saved) {
            tracing::error!(%error, "writing the interruption record failed");
        }
        let ended: Vec<Interruption> = self.saved.entries.iter().filter(|entry| entry.until.is_some()).cloned().collect();
        self.entries.send_if_modified(|current| {
            let changed = *current != ended;
            *current = ended;
            changed
        });
    }
}

/// The core's exit while it is unacknowledged.
pub fn core_exited(status: &Status) -> Option<Condition> {
    (status.state == CoreState::Fatal && status.crashed).then(|| Condition {
        detail: status.last_error.clone().unwrap_or_default(),
        log: status.last_exit.as_ref().map(|exit| exit.stderr_tail.clone()).filter(|tail| !tail.is_empty()),
    })
}

/// Services whose system proxy another program changed.
pub fn system_proxy_overwritten(state: &SettingState) -> Option<Condition> {
    (!state.overwritten.is_empty()).then(|| Condition { detail: state.overwritten.join(", "), log: None })
}

/// The latest system proxy failure, while it stands.
pub fn system_proxy_failed(state: &SettingState) -> Option<Condition> {
    state.error.clone().map(|detail| Condition { detail, log: None })
}

/// Records the core's exit condition in `status`; also for the final status before closing.
pub fn record_core(record: &Record, status: &Status) {
    record.set(Kind::CoreExited, core_exited(status));
}

/// Records the system proxy conditions in `state`; also for the state after the final restore.
pub fn record_system_proxy(record: &Record, state: &SettingState) {
    record.set(Kind::SystemProxyOverwritten, system_proxy_overwritten(state));
    record.set(Kind::SystemProxyFailed, system_proxy_failed(state));
}

/// Records the core's exits until `status` closes.
pub fn follow_core(record: Record, mut status: watch::Receiver<Status>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            record_core(&record, &status.borrow_and_update());
            if status.changed().await.is_err() {
                return;
            }
        }
    })
}

/// Records system proxy problems until `state` closes.
pub fn follow_system_proxy(record: Record, mut state: watch::Receiver<SettingState>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let current = state.borrow_and_update().clone();
            record_system_proxy(&record, &current);
            if state.changed().await.is_err() {
                return;
            }
        }
    })
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::ExitInfo;
    use crate::supervisor::testing::status;

    fn condition(detail: &str) -> Option<Condition> {
        Some(Condition { detail: detail.into(), log: None })
    }

    fn ended(record: &Record) -> Vec<(Kind, i64, Option<i64>, String)> {
        record.subscribe().borrow().iter().map(|e| (e.kind, e.since, e.until, e.detail.clone())).collect()
    }

    #[test]
    fn an_entry_lists_once_its_condition_ends_with_the_last_detail() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::open_at(dir.path().join("interruptions.json"), None, 0);
        record.set_at(Kind::SystemProxyOverwritten, condition("Wi-Fi"), 1_000);
        record.set_at(Kind::SystemProxyOverwritten, condition("Wi-Fi, Ethernet"), 2_000);
        assert!(ended(&record).is_empty());
        record.set_at(Kind::SystemProxyOverwritten, None, 60_000);
        record.set_at(Kind::SystemProxyOverwritten, None, 70_000);
        assert_eq!(ended(&record), [(Kind::SystemProxyOverwritten, 1_000, Some(60_000), "Wi-Fi, Ethernet".into())]);
    }

    #[test]
    fn a_condition_that_clears_within_its_grace_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interruptions.json");
        let record = Record::open_at(&path, Some(Kind::HelperExited), 0);
        record.set_at(Kind::SystemProxyFailed, condition("SCPreferencesCommitChanges failed"), 1_000);
        record.set_at(Kind::SystemProxyFailed, None, 6_000);
        record.set_at(Kind::CoreExited, condition("exit code 1"), 7_000);
        record.set_at(Kind::CoreExited, None, 8_000);
        assert_eq!(ended(&record), [(Kind::CoreExited, 7_000, Some(8_000), "exit code 1".into())]);
        record.close();
        let saved = JsonFile::<Saved>::new(&path).load().unwrap().unwrap();
        assert_eq!(saved.entries.len(), 1);
    }

    #[test]
    fn kinds_are_independent_and_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::open_at(dir.path().join("interruptions.json"), None, 0);
        record.set_at(Kind::SystemProxyFailed, condition("a"), 1_000);
        record.set_at(Kind::CoreExited, condition("b"), 2_000);
        record.set_at(Kind::SystemProxyFailed, None, 30_000);
        record.set_at(Kind::CoreExited, None, 40_000);
        let ids: Vec<u64> = record.subscribe().borrow().iter().map(|e| e.id).collect();
        assert_eq!(ended(&record).iter().map(|e| e.0).collect::<Vec<_>>(), [Kind::CoreExited, Kind::SystemProxyFailed]);
        assert_eq!(ids, [1, 0]);
    }

    #[test]
    fn a_record_left_open_ends_its_entries_and_adds_the_unclean_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interruptions.json");
        let record = Record::open_at(&path, Some(Kind::HelperExited), 0);
        record.set_at(Kind::CoreExited, condition("signal 9"), 1_000);
        drop(record);
        let reopened = Record::open_at(&path, Some(Kind::HelperExited), 50_000);
        assert_eq!(
            ended(&reopened),
            [(Kind::HelperExited, 50_000, Some(50_000), String::new()), (Kind::CoreExited, 1_000, Some(50_000), "signal 9".into())]
        );
        let unmarked = Record::open_at(dir.path().join("other.json"), None, 0);
        drop(unmarked);
        assert!(ended(&Record::open_at(dir.path().join("other.json"), None, 1_000)).is_empty());
        reopened.close();
        let again = Record::open_at(&path, Some(Kind::HelperExited), 90_000);
        assert_eq!(ended(&again).len(), 2);
    }

    #[test]
    fn closing_ends_open_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interruptions.json");
        let record = Record::open_at(&path, Some(Kind::HelperExited), 0);
        record.set_at(Kind::SystemProxyOverwritten, condition("Wi-Fi"), 1_000);
        record.close();
        let saved = JsonFile::<Saved>::new(&path).load().unwrap().unwrap();
        assert!(!saved.open);
        assert!(saved.entries[0].until.is_some());
    }

    #[test]
    fn an_unreadable_record_starts_empty_and_only_the_newest_entries_stay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interruptions.json");
        std::fs::write(&path, b"{").unwrap();
        let record = Record::open_at(&path, Some(Kind::HelperExited), 0);
        assert!(ended(&record).is_empty());
        for i in 0..KEPT as i64 + 5 {
            record.set_at(Kind::CoreExited, condition(&i.to_string()), i * 10);
            record.set_at(Kind::CoreExited, None, i * 10 + 5);
        }
        let entries = record.subscribe().borrow().clone();
        assert_eq!(entries.len(), KEPT);
        assert_eq!(entries[0].detail, (KEPT + 4).to_string());
    }

    #[test]
    fn a_failure_sampled_just_before_closing_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interruptions.json");
        let record = Record::open_at(&path, Some(Kind::HelperExited), 0);
        record_system_proxy(&record, &SettingState { error: Some("restore failed".into()), ..Default::default() });
        record.close();
        let kept = record.subscribe().borrow().clone();
        assert_eq!(kept.len(), 1);
        assert_eq!((kept[0].kind, kept[0].detail.as_str()), (Kind::SystemProxyFailed, "restore failed"));
    }

    #[test]
    fn an_open_entry_outlives_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::open_at(dir.path().join("interruptions.json"), None, 0);
        record.set_at(Kind::SystemProxyOverwritten, condition("Wi-Fi"), 1);
        for i in 0..KEPT as i64 + 5 {
            record.set_at(Kind::CoreExited, condition(&i.to_string()), 10 + i * 10);
            record.set_at(Kind::CoreExited, None, 15 + i * 10);
        }
        record.set_at(Kind::SystemProxyOverwritten, None, 60_000);
        // It ended last, so a newer entry pushes out an older ending instead.
        record.set_at(Kind::CoreExited, condition("next"), 70_000);
        record.set_at(Kind::CoreExited, None, 80_000);
        let entries = record.subscribe().borrow().clone();
        assert_eq!(entries.len(), KEPT);
        let overwritten = entries.iter().find(|e| e.kind == Kind::SystemProxyOverwritten).unwrap();
        assert_eq!((overwritten.since, overwritten.until), (1, Some(60_000)));
    }

    #[test]
    fn only_a_crash_is_a_core_exit_condition() {
        let mut crashed = status(CoreState::Fatal, 3, None);
        crashed.crashed = true;
        crashed.last_error = Some("exit code 1".into());
        crashed.last_exit = Some(ExitInfo { code: Some(1), signal: None, stderr_tail: "FATAL".into() });
        assert_eq!(core_exited(&crashed), Some(Condition { detail: "exit code 1".into(), log: Some("FATAL".into()) }));
        let mut failed_start = crashed.clone();
        failed_start.crashed = false;
        assert_eq!(core_exited(&failed_start), None);
        assert_eq!(core_exited(&status(CoreState::Stopped, 3, None)), None);
    }

    #[test]
    fn system_proxy_conditions_follow_the_setting_state() {
        let state = SettingState { overwritten: vec!["Wi-Fi".into(), "Ethernet".into()], error: Some("denied".into()), ..Default::default() };
        assert_eq!(system_proxy_overwritten(&state), condition("Wi-Fi, Ethernet"));
        assert_eq!(system_proxy_failed(&state), condition("denied"));
        assert_eq!(system_proxy_overwritten(&SettingState::default()), None);
        assert_eq!(system_proxy_failed(&SettingState::default()), None);
    }
}
