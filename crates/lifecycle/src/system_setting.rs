//! Reconciles network settings against core status and the system proxy switch.
//!
//! Ownership is compared per whole service; services another program changed are reported while
//! the settings are in place. Replace preserves settings; terminal states and switching off
//! restore every service.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::events::{Condition, EventKind, EventLog, NotRestored, Operation, SystemSetting};
use crate::service_settings::{Controller, EnableError, Error, JournalStore, RestoreReport, Setting, SettingsStore};
use crate::supervisor::{CoreState, DownReason, Hooks, Overrides, Status};

/// How often services that appeared while the setting is in place get covered, and a failed
/// enable is tried again.
pub const RECONCILE_INTERVAL: Duration = Duration::from_secs(5);

/// Enable attempts per (invocation ID, Apply).
pub const ENABLE_FAILURE_THRESHOLD: u32 = 3;

/// What reconciling reads from the core's status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreStatus {
    pub state: CoreState,
    pub invocation_id: u64,
    pub switch_request_count: u64,
    /// The system proxy switch.
    pub system_proxy: bool,
    /// The running core's overrides, ports as bound.
    pub overrides: Option<Overrides>,
}

impl CoreStatus {
    pub fn of(status: &Status) -> Self {
        Self {
            state: status.state.clone(),
            invocation_id: status.invocation_id,
            switch_request_count: status.switch_request_count,
            system_proxy: status.desired_switches.enable_system_proxy,
            overrides: status.running.as_ref().map(|r| r.overrides.clone()),
        }
    }
}

/// What the switch shows of the setting; its problems are in the [`EventLog`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingState {
    /// Services our settings are on.
    pub applied: Vec<String>,
    /// The setting is in place for the running core, on `applied` (which may be none).
    pub settled: bool,
}

struct Inner<T: Setting, S, J> {
    controller: Controller<T, S, J>,
    /// Highest invocation ID of a process that went down; never applied again.
    dead: Option<u64>,
    /// Enabling failed for this (invocation ID, [`CoreStatus::switch_request_count`]) this many
    /// times; after [`ENABLE_FAILURE_THRESHOLD`] not retried until either changes.
    failed: Option<((u64, u64), u32)>,
    apply_error: Option<String>,
    keep_error: Option<String>,
    restore_error: Option<String>,
    overwritten: Vec<String>,
    state: watch::Sender<SettingState>,
    record: EventLog,
}

impl<T: Setting, S: SettingsStore, J: JournalStore<T::Spec>> Inner<T, S, J> {
    /// Restores; what was failing while ours was meant to be in place no longer applies. Returns
    /// the error when restoring failed.
    fn restore(&mut self) -> Option<String> {
        let error = restore_problem::<T>(&self.controller.restore());
        self.state.send_modify(|state| {
            state.applied.clear();
            state.settled = false;
        });
        self.apply_error = None;
        self.keep_error = None;
        self.overwritten.clear();
        self.restore_error = error.clone();
        self.sync();
        error
    }

    fn sync(&self) {
        let mut conditions = [
            (EventKind::SystemProxyFailed(Operation::Apply), self.apply_error.clone().map(Condition::error)),
            (EventKind::SystemProxyFailed(Operation::Keep), self.keep_error.clone().map(Condition::error)),
            (EventKind::SystemProxyFailed(Operation::Restore), self.restore_error.clone().map(Condition::error)),
            (EventKind::SystemProxyOverwritten, (!self.overwritten.is_empty()).then(|| Condition::services(self.overwritten.clone()))),
        ];
        // Restore ends the overwritten condition before reporting its result. A successful
        // enable clears the restore error before reporting changed services.
        if !self.state.borrow().settled {
            conditions.swap(2, 3);
        }
        for (kind, condition) in conditions {
            self.record.set(kind, condition);
        }
    }
}

fn restore_problem<T: Setting>(result: &Result<RestoreReport, Error>) -> Option<String> {
    match result {
        Ok(report) => {
            if !report.restored.is_empty() {
                tracing::info!(setting = T::ENTITY, services = ?report.restored, missing_services = ?report.missing_services, "restored");
            }
            None
        }
        Err(error) => {
            let error = crate::error::chain(error);
            tracing::error!(setting = T::ENTITY, error, "restoring failed");
            Some(error)
        }
    }
}

/// The system proxy, kept in place for the core; its problems go to the record.
pub struct SystemSettingsController<T: Setting, S, J> {
    inner: Arc<Mutex<Inner<T, S, J>>>,
}

impl<T: Setting, S, J> Clone for SystemSettingsController<T, S, J> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

impl<T: Setting, S: SettingsStore + Send + 'static, J: JournalStore<T::Spec> + Send + 'static> SystemSettingsController<T, S, J> {
    pub fn new(controller: Controller<T, S, J>, record: EventLog) -> Self {
        let (state, _) = watch::channel(SettingState::default());
        let inner = Inner { controller, dead: None, failed: None, apply_error: None, keep_error: None, restore_error: None, overwritten: Vec::new(), state, record };
        Self { inner: Arc::new(Mutex::new(inner)) }
    }

    /// Restores whatever an earlier process left in place (crash recovery, shutdown); the error
    /// when that failed.
    pub fn restore(&self) -> Option<String> {
        self.inner.lock().unwrap().restore()
    }

    /// The supervisor hook.
    pub fn hooks(&self) -> SettingHooks<T, S, J> {
        SettingHooks { inner: self.inner.clone() }
    }

    pub fn state(&self) -> watch::Receiver<SettingState> {
        self.inner.lock().unwrap().state.subscribe()
    }

    /// Reconciles on every status change, and every [`RECONCILE_INTERVAL`] to cover new services.
    pub fn spawn(&self, mut status: watch::Receiver<Status>) -> JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            let mut cover = tokio::time::interval(RECONCILE_INTERVAL);
            loop {
                let current = CoreStatus::of(&status.borrow_and_update());
                this.reconcile(&current);
                tokio::select! {
                    changed = status.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    },
                    _ = cover.tick() => {}
                }
            }
        })
    }

    /// Brings the setting to what `status` asks for.
    pub fn reconcile(&self, status: &CoreStatus) {
        let mut inner = self.inner.lock().unwrap();
        inner.reconcile(status);
        inner.sync();
    }
}

impl<T: Setting, S: SettingsStore, J: JournalStore<T::Spec>> Inner<T, S, J> {
    fn reconcile(&mut self, status: &CoreStatus) {
        let invocation_id = status.invocation_id;
        match (status.system_proxy, &status.state) {
            (false, _) | (true, CoreState::Stopping | CoreState::Stopped | CoreState::Failed) => {
                if self.failed.take().is_some() {
                    self.apply_error = None;
                    self.sync();
                }
                if self.controller.owning() {
                    self.restore();
                }
                return;
            }
            (true, CoreState::Replacing | CoreState::CheckingConfig | CoreState::Starting) => return,
            (true, CoreState::Running) => {}
        }
        if self.dead.is_some_and(|dead| invocation_id <= dead) {
            return;
        }
        let Some(spec) = status.overrides.as_ref().map(T::desired_settings) else {
            return;
        };
        if self.state.borrow().settled {
            // Published only when it changed: this runs every few seconds while nothing does.
            match self.controller.reconcile(&spec) {
                Ok((applied, overwritten)) => {
                    self.state.send_if_modified(|state| {
                        let changed = state.applied != applied;
                        state.applied = applied;
                        changed
                    });
                    self.keep_error = None;
                    self.overwritten = overwritten;
                }
                Err(error) => {
                    let error = crate::error::chain(&error);
                    tracing::warn!(setting = T::ENTITY, error, "reconciling settings failed");
                    self.keep_error = Some(error);
                }
            }
            return;
        }
        let at = (invocation_id, status.switch_request_count);
        let attempts = match self.failed {
            Some((failed_at, attempts)) if failed_at == at => attempts,
            _ => 0,
        };
        if attempts >= ENABLE_FAILURE_THRESHOLD {
            return;
        }
        let result = match self.controller.enable(&spec) {
            Ok(_) => self.controller.reconcile(&spec).map_err(|error| (error, None)),
            Err(EnableError { error, rollback }) => Err((error, rollback)),
        };
        match result {
            Ok((services, overwritten)) => {
                tracing::info!(setting = T::ENTITY, ?services, ?spec, "applied");
                self.failed = None;
                self.state.send_modify(|state| {
                    state.applied = services;
                    state.settled = true;
                });
                self.apply_error = None;
                self.keep_error = None;
                self.restore_error = None;
                self.overwritten = overwritten;
            }
            Err((error, rollback)) => {
                let error = crate::error::chain(&error);
                tracing::error!(setting = T::ENTITY, error, attempt = attempts + 1, "applying failed");
                self.failed = Some((at, attempts + 1));
                self.state.send_modify(|state| state.applied.clear());
                self.apply_error = Some(error);
                // Only a rollback that ran says anything about what an earlier restore left.
                if let Some(rollback) = rollback {
                    self.restore_error = restore_problem::<T>(&rollback);
                }
            }
        }
    }
}

pub struct SettingHooks<T: Setting, S, J> {
    inner: Arc<Mutex<Inner<T, S, J>>>,
}

impl<T: Setting, S: SettingsStore + Send + 'static, J: JournalStore<T::Spec> + Send + 'static> Hooks for SettingHooks<T, S, J> {
    fn core_going_down(&mut self, reason: DownReason, invocation_id: u64) -> Vec<NotRestored> {
        let mut inner = self.inner.lock().unwrap();
        inner.dead = inner.dead.max(Some(invocation_id));
        // Without a journal the restore only clears the state, so after a stop it is the restore's.
        if reason == DownReason::Replace {
            return Vec::new();
        }
        tracing::info!(setting = T::ENTITY, ?reason, invocation_id, "core going down, restoring");
        inner.restore().map(|error| NotRestored { setting: SystemSetting::SystemProxy, error }).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU32, Ordering};

    use serde_json::{Value, json};

    use super::*;
    use crate::events::Event;
    use crate::proxy::{Proxies, ProxySpec};
    use crate::service_settings::{Dict as ProxyDict, Journal, NetworkService, StoreError};
    use crate::supervisor::testing::status;

    /// Services by id, how many of the next writes fail, and the write count.
    #[derive(Clone, Default)]
    struct Store(Arc<Mutex<BTreeMap<String, ProxyDict>>>, Arc<AtomicU32>, Arc<AtomicU32>);

    impl Store {
        fn http_port(&self, id: &str) -> Option<Value> {
            let services = self.0.lock().unwrap();
            let dict = &services[id];
            (dict.get("HTTPEnable") == Some(&json!(1))).then(|| dict["HTTPPort"].clone())
        }
    }

    impl SettingsStore for Store {
        fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
            Ok(self.0.lock().unwrap().keys().map(|id| NetworkService { id: id.clone(), name: id.clone() }).collect())
        }
        fn read(&self, _: &str, id: &str) -> Result<Option<ProxyDict>, StoreError> {
            Ok(self.0.lock().unwrap().get(id).cloned())
        }
        fn write(&mut self, _: &str, changes: &[(String, ProxyDict)]) -> Result<(), StoreError> {
            if self.1.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                return Err("SCPreferencesCommitChanges failed".into());
            }
            self.2.fetch_add(1, Ordering::SeqCst);
            let mut services = self.0.lock().unwrap();
            for (id, dict) in changes {
                if let Some(current) = services.get_mut(id) {
                    *current = dict.clone();
                }
            }
            Ok(())
        }
    }

    #[derive(Clone)]
    struct MemJournal<Spec>(Arc<Mutex<Option<Journal<Spec>>>>, Arc<AtomicU32>);

    impl<Spec> Default for MemJournal<Spec> {
        fn default() -> Self {
            Self(Arc::default(), Arc::default())
        }
    }

    impl<Spec: Clone> JournalStore<Spec> for MemJournal<Spec> {
        fn load(&self) -> Result<Option<Journal<Spec>>, StoreError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn save(&mut self, journal: &Journal<Spec>) -> Result<(), StoreError> {
            self.1.fetch_add(1, Ordering::SeqCst);
            *self.0.lock().unwrap() = Some(journal.clone());
            Ok(())
        }
        fn clear(&mut self) -> Result<(), StoreError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        store: Store,
        journal: MemJournal<ProxySpec>,
        proxy: SystemSettingsController<Proxies, Store, MemJournal<ProxySpec>>,
        status: watch::Sender<Status>,
        state: watch::Receiver<SettingState>,
        events: watch::Receiver<Vec<Event>>,
    }

    type Proxy<J> = SystemSettingsController<Proxies, Store, J>;

    fn new_proxy<J: JournalStore<ProxySpec> + Send + 'static>(store: &Store, journal: J) -> (tempfile::TempDir, Proxy<J>) {
        let dir = tempfile::tempdir().unwrap();
        let record = EventLog::open(dir.path().join("events.json"), None);
        (dir, SystemSettingsController::new(Controller::new(store.clone(), journal), record))
    }

    fn open(entries: &[Event]) -> impl Iterator<Item = &Event> {
        entries.iter().filter(|e| e.end_time_ms.is_none())
    }

    /// The operations failing now.
    fn failing_in(entries: &[Event]) -> Vec<Operation> {
        open(entries)
            .filter_map(|e| match e.kind {
                EventKind::SystemProxyFailed(operation) => Some(operation),
                _ => None,
            })
            .collect()
    }

    fn failing<J: JournalStore<ProxySpec> + Send + 'static>(proxy: &Proxy<J>) -> Vec<Operation> {
        let events = proxy.inner.lock().unwrap().record.subscribe();
        failing_in(&events.borrow())
    }

    fn overwritten_in(entries: &[Event]) -> Vec<String> {
        open(entries).find(|e| e.kind == EventKind::SystemProxyOverwritten).map(|e| e.services.clone()).unwrap_or_default()
    }

    fn overwritten<J: JournalStore<ProxySpec> + Send + 'static>(proxy: &Proxy<J>) -> Vec<String> {
        let events = proxy.inner.lock().unwrap().record.subscribe();
        overwritten_in(&events.borrow())
    }

    fn fixture() -> Fixture {
        let store = Store::default();
        store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        let journal = MemJournal::default();
        let (dir, proxy) = new_proxy(&store, journal.clone());
        let (status, rx) = watch::channel(status(CoreState::Stopped, 0, None));
        proxy.spawn(rx);
        let state = proxy.state();
        let events = proxy.inner.lock().unwrap().record.subscribe();
        Fixture { _dir: dir, store, journal, proxy, status, state, events }
    }

    /// With the system proxy switch on.
    fn on(mut status: Status) -> Status {
        status.desired_switches.enable_system_proxy = true;
        status
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn on_while_switched_on_and_started_off_when_switched_off() {
        let mut f = fixture();
        f.status.send_replace(status(CoreState::Running, 1, Some(7890)));
        settle().await;
        assert_eq!(f.store.http_port("wifi"), None, "switched off, no proxy");

        f.status.send_modify(|s| s.desired_switches.enable_system_proxy = true);
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7890)));

        f.status.send_modify(|s| s.desired_switches.enable_system_proxy = false);
        f.state.wait_for(|s| s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), None);
        assert!(f.journal.0.lock().unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn going_down_restores_and_only_a_newer_core_brings_it_back() {
        let mut f = fixture();
        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();

        // The hook runs before the supervisor publishes the state change.
        f.proxy.hooks().core_going_down(DownReason::Stop, 1);
        assert_eq!(f.store.http_port("wifi"), None);
        f.status.send_modify(|s| s.switch_request_count += 1); // any change wakes the loop
        settle().await;
        assert_eq!(f.store.http_port("wifi"), None, "not re-applied to the dying core");

        f.status.send_replace(on(status(CoreState::Running, 2, Some(7891))));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7891)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_crashed_core_is_restored_and_a_new_start_reapplied() {
        let mut f = fixture();
        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();

        f.proxy.hooks().core_going_down(DownReason::Exited, 1);
        f.status.send_replace(status(CoreState::Failed, 1, Some(7890)));
        settle().await;
        assert_eq!(f.store.http_port("wifi"), None);

        f.status.send_replace(on(status(CoreState::Running, 2, Some(7890))));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7890)));
    }

    #[tokio::test(start_paused = true)]
    async fn applies_once_the_core_starts() {
        let store = Store::default();
        store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        let (_proxy_dir, proxy) = new_proxy(&store, MemJournal::default());
        let (status_tx, rx) = watch::channel(on(status(CoreState::Starting, 1, Some(7890))));
        proxy.spawn(rx);
        let mut state = proxy.state();
        settle().await;
        assert_eq!(store.http_port("wifi"), None, "not before the core is up");

        status_tx.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        // Both the HTTP and SOCKS settings point at the mixed inbound.
        let dict = store.0.lock().unwrap()["wifi"].clone();
        assert_eq!((dict["SOCKSEnable"].clone(), dict["SOCKSPort"].clone()), (json!(1), json!(7890)));
    }

    #[tokio::test(start_paused = true)]
    async fn leftover_journal_preserves_original_when_enabling() {
        let mut f = fixture();
        // A previous helperd died with the proxy on at port 1111.
        let mut stale = Controller::<Proxies, _, _>::new(f.store.clone(), f.journal.clone());
        stale.enable(&ProxySpec::mixed(1111)).unwrap();

        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7890)));
        // The journaled original is the real one, not the stale 1111.
        let journal = f.journal.0.lock().unwrap().clone().unwrap();
        assert_eq!(journal.entries[0].original, ProxyDict::new());
    }

    #[tokio::test(start_paused = true)]
    async fn new_services_get_covered() {
        let mut f = fixture();
        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();

        f.store.0.lock().unwrap().insert("ethernet".into(), ProxyDict::new());
        tokio::time::sleep(RECONCILE_INTERVAL).await;
        f.state.wait_for(|s| s.applied.len() == 2).await.unwrap();
        assert_eq!(f.store.http_port("ethernet"), Some(json!(7890)));
    }

    #[tokio::test(start_paused = true)]
    async fn reconciling_publishes_only_changes() {
        let mut f = fixture();
        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| s.settled).await.unwrap();
        let ticks = || async {
            tokio::time::sleep(RECONCILE_INTERVAL).await;
            settle().await;
        };

        f.state.borrow_and_update();
        for _ in 0..3 {
            ticks().await;
        }
        assert!(!f.state.has_changed().unwrap(), "nothing changed, nothing published");

        // A new service whose takeover fails twice: the same failure is recorded once.
        f.store.0.lock().unwrap().insert("ethernet".into(), ProxyDict::new());
        f.store.1.store(2, Ordering::SeqCst);
        f.events.borrow_and_update();
        ticks().await;
        assert_eq!(failing_in(&f.events.borrow_and_update()), [Operation::Keep]);
        ticks().await;
        assert!(!f.events.has_changed().unwrap(), "the same failure again");
        ticks().await;
        assert_eq!(f.state.borrow_and_update().applied.len(), 2);
        assert!(failing_in(&f.events.borrow_and_update()).is_empty());

        // Another program changes a service.
        f.store.0.lock().unwrap().get_mut("wifi").unwrap().insert("HTTPPort".into(), json!(1234));
        ticks().await;
        assert!(f.events.has_changed().unwrap());
        assert_eq!(overwritten_in(&f.events.borrow_and_update()), ["wifi"]);
        f.state.borrow_and_update();
        ticks().await;
        assert!(!f.events.has_changed().unwrap());
        assert!(!f.state.has_changed().unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn checking_a_profile_leaves_the_running_cores_settings_alone() {
        let mut f = fixture();
        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        let journal = f.journal.0.lock().unwrap().clone();

        f.status.send_modify(|s| s.state = CoreState::CheckingConfig);
        settle().await;
        assert_eq!(f.store.http_port("wifi"), Some(json!(7890)));
        // A failed check puts `Running` back: nothing is written again.
        f.status.send_modify(|s| s.state = CoreState::Running);
        settle().await;
        assert_eq!(*f.journal.0.lock().unwrap(), journal);
        assert!(f.state.borrow().settled);
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_check_applies_nothing() {
        let f = fixture();
        f.status.send_replace(on(status(CoreState::CheckingConfig, 0, Some(7890))));
        settle().await;
        assert_eq!(f.store.http_port("wifi"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_enable_is_tried_again_a_few_times() {
        let mut f = fixture();
        f.store.1.store(1, Ordering::SeqCst);
        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| s.settled).await.unwrap();
        assert_eq!(f.store.1.load(Ordering::SeqCst), 0, "the first write failed");
        assert_eq!(f.store.http_port("wifi"), Some(json!(7890)));
        assert!(failing(&f.proxy).is_empty());

        // Failing every time: tried a few times, then left until the core changes or another Apply.
        f.proxy.hooks().core_going_down(DownReason::Stop, 1);
        f.store.1.store(u32::MAX, Ordering::SeqCst);
        f.status.send_replace(on(status(CoreState::Running, 2, Some(7891))));
        let failed_writes = || u32::MAX - f.store.1.load(Ordering::SeqCst);
        for _ in 0..ENABLE_FAILURE_THRESHOLD + 1 {
            tokio::time::sleep(RECONCILE_INTERVAL).await;
            settle().await;
        }
        let latched = failed_writes();
        assert!(latched > 0);
        for _ in 0..5 {
            tokio::time::sleep(RECONCILE_INTERVAL).await;
            settle().await;
        }
        assert_eq!(failed_writes(), latched);
        assert_eq!(failing(&f.proxy), [Operation::Apply]);

        f.store.1.store(0, Ordering::SeqCst);
        f.status.send_modify(|s| s.switch_request_count += 1);
        f.state.wait_for(|s| s.settled).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7891)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_enable_ends_when_the_core_stops_with_the_switch_on() {
        for state in [CoreState::Stopping, CoreState::Stopped, CoreState::Failed] {
            let f = fixture();
            f.store.1.store(1, Ordering::SeqCst);
            let mut status = CoreStatus::of(&on(status(CoreState::Running, 1, Some(7890))));
            f.proxy.reconcile(&status);
            assert_eq!(failing(&f.proxy), [Operation::Apply]);
            assert!(f.journal.0.lock().unwrap().is_none(), "the rollback restored the proxy");

            status.state = state;
            f.proxy.reconcile(&status);
            assert!(failing_in(&f.events.borrow()).is_empty(), "{:?}", status.state);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn settled_on_no_services() {
        let mut f = fixture();
        f.store.0.lock().unwrap().clear();
        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| s.settled).await.unwrap();
        assert!(f.state.borrow().applied.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn services_that_appear_after_an_enable_on_none_are_covered() {
        let mut f = fixture();
        f.store.0.lock().unwrap().clear();
        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| s.settled).await.unwrap();

        f.store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        tokio::time::sleep(RECONCILE_INTERVAL).await;
        f.state.wait_for(|s| s.applied.len() == 1).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7890)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_left_journal_is_restored_once_not_wanted_and_its_error_kept_until_then() {
        let mut f = fixture();
        // A previous helperd died with the proxy on at port 1111; writes fail for now.
        let mut stale = Controller::<Proxies, _, _>::new(f.store.clone(), f.journal.clone());
        stale.enable(&ProxySpec::mixed(1111)).unwrap();
        f.store.1.store(u32::MAX, Ordering::SeqCst);
        f.status.send_replace(on(status(CoreState::Running, 1, Some(1111))));
        f.events.wait_for(|e| !failing_in(e).is_empty()).await.unwrap();
        let mut failed = failing(&f.proxy);
        failed.sort_by_key(|o| *o as u8);
        assert_eq!(failed, [Operation::Apply, Operation::Restore], "the rollback of the failed takeover failed too");

        f.status.send_modify(|s| s.desired_switches.enable_system_proxy = false);
        settle().await;
        assert_eq!(failing(&f.proxy), [Operation::Restore], "the restore still failing is reported");
        assert!(f.journal.0.lock().unwrap().is_some());
        assert_eq!(f.store.http_port("wifi"), Some(json!(1111)));

        f.store.1.store(0, Ordering::SeqCst);
        tokio::time::sleep(RECONCILE_INTERVAL).await;
        f.events.wait_for(|e| failing_in(e).is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), None);
        assert!(f.journal.0.lock().unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn returning_to_original_is_reported_without_periodic_retake() {
        let mut f = fixture();
        f.status.send_replace(on(status(CoreState::Running, 1, Some(7890))));
        f.state.wait_for(|s| s.settled).await.unwrap();
        f.store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        tokio::time::sleep(RECONCILE_INTERVAL).await;
        f.events.wait_for(|e| !overwritten_in(e).is_empty()).await.unwrap();
        assert_eq!(overwritten(&f.proxy), ["wifi"]);
        tokio::time::sleep(RECONCILE_INTERVAL).await;
        settle().await;
        assert_eq!(f.store.http_port("wifi"), None);
        // Already back at its original: nothing left to write.
        let writes = f.store.2.load(Ordering::SeqCst);
        f.proxy.restore();
        assert_eq!(f.store.2.load(Ordering::SeqCst), writes);
        assert!(f.journal.0.lock().unwrap().is_none());
    }

    #[test]
    fn external_changes_are_left_while_running_and_replacing() {
        let store = Store::default();
        store.0.lock().unwrap().insert("Wi-Fi".into(), ProxyDict::new());
        store.0.lock().unwrap().insert("Ethernet".into(), ProxyDict::new());
        let journal = MemJournal::default();
        let (_proxy_dir, proxy) = new_proxy(&store, journal.clone());
        let mut status = on(status(CoreState::Running, 1, Some(7890)));
        proxy.reconcile(&CoreStatus::of(&status));
        let applied = store.0.lock().unwrap()["Wi-Fi"].clone();
        // Restoring the original while running is an external change too.
        store.0.lock().unwrap().insert("Wi-Fi".into(), ProxyDict::new());
        let writes = store.2.load(Ordering::SeqCst);
        for _ in 0..3 {
            proxy.reconcile(&CoreStatus::of(&status));
        }
        assert_eq!(overwritten(&proxy), ["Wi-Fi"]);
        assert_eq!(store.2.load(Ordering::SeqCst), writes);
        assert!(failing(&proxy).is_empty());
        let before = journal.0.lock().unwrap().clone();
        proxy.hooks().core_going_down(DownReason::Replace, 1);
        status.state = CoreState::Replacing;
        proxy.reconcile(&CoreStatus::of(&status));
        assert_eq!(*journal.0.lock().unwrap(), before);
        status.state = CoreState::Running;
        status.invocation_id = 2;
        proxy.reconcile(&CoreStatus::of(&status));
        assert_eq!(*journal.0.lock().unwrap(), before);
        status.running.as_mut().unwrap().overrides.proxy_port = 7891;
        proxy.reconcile(&CoreStatus::of(&status));
        assert_eq!(store.http_port("Ethernet"), Some(json!(7891)));
        assert_eq!(store.http_port("Wi-Fi"), None);
        // Holding ours again, it follows the core again.
        store.0.lock().unwrap().insert("Wi-Fi".into(), applied);
        proxy.reconcile(&CoreStatus::of(&status));
        assert!(overwritten(&proxy).is_empty());
        assert_eq!(store.http_port("Wi-Fi"), Some(json!(7891)));
    }

    #[test]
    fn every_restore_puts_back_a_service_another_program_changed() {
        for (way, restore) in [
            "switching off",
            "stop hook",
            "crash hook",
            "stopped core",
            "failed core",
            "process start or exit",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, way)| (way, i))
        {
            let store = Store::default();
            let original = json!({"HTTPEnable": 1, "HTTPProxy": "proxy.corp", "HTTPPort": 3128}).as_object().unwrap().clone();
            store.0.lock().unwrap().insert("wifi".into(), original.clone());
            let journal = MemJournal::default();
            let (_proxy_dir, proxy) = new_proxy(&store, journal.clone());
            let mut status = on(status(CoreState::Running, 1, Some(7890)));
            proxy.reconcile(&CoreStatus::of(&status));
            store.0.lock().unwrap().get_mut("wifi").unwrap().insert("HTTPPort".into(), json!(9999));
            proxy.reconcile(&CoreStatus::of(&status));
            assert_eq!(overwritten(&proxy), ["wifi"], "{way}");
            let writes = store.2.load(Ordering::SeqCst);
            match restore {
                0 => status.desired_switches.enable_system_proxy = false,
                1 => assert_eq!(proxy.hooks().core_going_down(DownReason::Stop, 1), []),
                2 => assert_eq!(proxy.hooks().core_going_down(DownReason::Exited, 1), []),
                3 => status.state = CoreState::Stopped,
                4 => status.state = CoreState::Failed,
                _ => assert_eq!(proxy.restore(), None),
            }
            if restore < 5 {
                for _ in 0..3 {
                    proxy.reconcile(&CoreStatus::of(&status));
                }
            }
            assert_eq!(store.0.lock().unwrap()["wifi"], original, "{way}");
            assert_eq!(store.2.load(Ordering::SeqCst), writes + 1, "{way}: written once");
            assert!(journal.0.lock().unwrap().is_none(), "{way}");
            assert!(overwritten(&proxy).is_empty(), "{way}");
        }
    }

    #[test]
    fn terminal_states_restore_while_transitional_states_keep_settings() {
        for next in [CoreState::Stopping, CoreState::Stopped, CoreState::Failed, CoreState::Replacing, CoreState::CheckingConfig, CoreState::Starting] {
            let store = Store::default();
            store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
            let journal = MemJournal::default();
            let (_proxy_dir, proxy) = new_proxy(&store, journal.clone());
            let mut status = on(status(CoreState::Running, 1, Some(7890)));
            proxy.reconcile(&CoreStatus::of(&status));
            status.state = next.clone();
            proxy.reconcile(&CoreStatus::of(&status));
            let restored = matches!(next, CoreState::Stopping | CoreState::Stopped | CoreState::Failed);
            assert_eq!(store.http_port("wifi"), if restored { None } else { Some(json!(7890)) });
            assert_eq!(journal.0.lock().unwrap().is_none(), restored);
        }
    }

    #[test]
    fn switching_off_restores_and_the_next_takeover_starts_from_the_settings_then() {
        let store = Store::default();
        store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        let journal = MemJournal::default();
        let (_proxy_dir, proxy) = new_proxy(&store, journal.clone());
        let mut status = on(status(CoreState::Running, 1, Some(7890)));
        proxy.reconcile(&CoreStatus::of(&status));
        assert!(proxy.state().borrow().settled);
        status.desired_switches.enable_system_proxy = false;
        proxy.reconcile(&CoreStatus::of(&status));
        drop(proxy);
        assert!(journal.0.lock().unwrap().is_none());
        assert_eq!(store.http_port("wifi"), None);
        // The user sets a proxy of their own while the switch is off.
        store.0.lock().unwrap().get_mut("wifi").unwrap().extend([("HTTPEnable".into(), json!(1)), ("HTTPPort".into(), json!(9999))]);
        let writes = store.2.load(Ordering::SeqCst);
        let (_restarted_dir, restarted) = new_proxy(&store, journal.clone());
        assert_eq!(restarted.restore(), None);
        assert_eq!(store.2.load(Ordering::SeqCst), writes);
        status.desired_switches.enable_system_proxy = true;
        restarted.reconcile(&CoreStatus::of(&status));
        assert_eq!(store.http_port("wifi"), Some(json!(7890)));
        assert!(restarted.state().borrow().settled);
        assert!(overwritten(&restarted).is_empty());
        let original = journal.0.lock().unwrap().as_ref().unwrap().entries[0].original.clone();
        assert_eq!(original.get("HTTPPort"), Some(&json!(9999)));
        status.desired_switches.enable_system_proxy = false;
        restarted.reconcile(&CoreStatus::of(&status));
        assert_eq!(store.http_port("wifi"), Some(json!(9999)));
    }

    #[test]
    fn after_switching_off_terminal_restores_and_stop_hooks_write_nothing() {
        for terminal in [CoreState::Stopped, CoreState::Failed] {
            let store = Store::default();
            store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
            let journal = MemJournal::default();
            let (_proxy_dir, proxy) = new_proxy(&store, journal.clone());
            let mut status = on(status(CoreState::Running, 1, Some(7890)));
            proxy.reconcile(&CoreStatus::of(&status));
            store.0.lock().unwrap().get_mut("wifi").unwrap().insert("HTTPPort".into(), json!(9999));
            status.desired_switches.enable_system_proxy = false;
            proxy.reconcile(&CoreStatus::of(&status));
            assert!(journal.0.lock().unwrap().is_none());
            let saves = journal.1.load(Ordering::SeqCst);
            let writes = store.2.load(Ordering::SeqCst);
            status.desired_switches.enable_system_proxy = true;
            status.state = terminal;
            for _ in 0..5 {
                proxy.reconcile(&CoreStatus::of(&status));
            }
            proxy.hooks().core_going_down(DownReason::Stop, 1);
            assert_eq!(journal.1.load(Ordering::SeqCst), saves);
            assert_eq!(store.2.load(Ordering::SeqCst), writes);
            assert!(journal.0.lock().unwrap().is_none());
            assert_eq!(store.http_port("wifi"), None);
        }
    }

    #[test]
    fn switching_off_while_stopping_lets_the_next_start_take_over() {
        for hook_first in [false, true] {
            let store = Store::default();
            store.0.lock().unwrap().insert("Wi-Fi".into(), ProxyDict::new());
            let journal = MemJournal::default();
            let (_proxy_dir, proxy) = new_proxy(&store, journal.clone());
            let mut status = on(status(CoreState::Running, 1, Some(7890)));
            proxy.reconcile(&CoreStatus::of(&status));

            // Another program changes the proxy; the switch goes off and the core stops, the hook
            // running before or after the status with the switch off is reconciled.
            store.0.lock().unwrap().get_mut("Wi-Fi").unwrap().insert("HTTPPort".into(), json!(9999));
            status.desired_switches.enable_system_proxy = false;
            if hook_first {
                proxy.hooks().core_going_down(DownReason::Stop, 1);
            }
            proxy.reconcile(&CoreStatus::of(&status));
            if !hook_first {
                proxy.hooks().core_going_down(DownReason::Stop, 1);
            }
            status.state = CoreState::Stopped;
            proxy.reconcile(&CoreStatus::of(&status));
            assert_eq!(store.http_port("Wi-Fi"), None);
            assert!(journal.0.lock().unwrap().is_none());

            // The switch on again is published while the core is still stopped.
            status.desired_switches.enable_system_proxy = true;
            proxy.reconcile(&CoreStatus::of(&status));
            assert!(journal.0.lock().unwrap().is_none());
            status.state = CoreState::Running;
            status.invocation_id = 2;
            proxy.reconcile(&CoreStatus::of(&status));
            assert_eq!(store.http_port("Wi-Fi"), Some(json!(7890)));
            assert!(overwritten(&proxy).is_empty());
        }
    }
}
