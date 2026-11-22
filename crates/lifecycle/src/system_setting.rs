//! Reconciles network settings against core status and the system proxy switch.
//!
//! Ownership is compared per whole service; external changes have a persisted journal mark.
//! Replace preserves settings and terminal states restore. Switching off releases the journal;
//! subsequent restores keep external changes unmarked for the next takeover.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::service_settings::{Controller, Error, JournalStore, RestoreReport, Setting, SettingsStore};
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingState {
    /// Services our settings are on.
    pub applied: Vec<String>,
    /// Services whose settings were externally changed while taken over.
    pub overwritten: Vec<String>,
    /// The setting is in place for the running core, on `applied` (which may be none).
    pub settled: bool,
    /// The latest setting operation failure.
    pub error: Option<String>,
}

struct Inner<T: Setting, S, J> {
    controller: Controller<T, S, J>,
    /// Highest invocation ID of a process that went down; never applied again.
    dead: Option<u64>,
    /// Enabling failed for this (invocation ID, [`CoreStatus::switch_request_count`]) this many times; after
    /// [`ENABLE_FAILURE_THRESHOLD`] not retried until either changes.
    failed: Option<((u64, u64), u32)>,
    state: watch::Sender<SettingState>,
}

impl<T: Setting, S: SettingsStore, J: JournalStore<T::Spec>> Inner<T, S, J> {
    fn restore(&mut self) {
        let result = self.controller.restore();
        self.restored(result);
    }

    fn release(&mut self) {
        let result = self.controller.release();
        self.restored(result);
    }

    fn restored(&mut self, result: Result<RestoreReport, Error>) {
        self.state.send_modify(|state| {
            state.applied.clear();
            state.overwritten.clear();
            state.settled = false;
            state.error = restore_problem::<T>(&result);
        });
    }
}

fn restore_problem<T: Setting>(result: &Result<RestoreReport, Error>) -> Option<String> {
    match result {
        Ok(report) if report.conflicts.is_empty() => {
            if !report.restored.is_empty() {
                tracing::info!(setting = T::ENTITY, services = ?report.restored, missing_services = ?report.missing_services, "restored");
            }
            None
        }
        Ok(report) => {
            tracing::warn!(setting = T::ENTITY, conflicts = ?report.conflicts, "settings changed by another program were left alone");
            None
        }
        Err(error) => {
            tracing::error!(setting = T::ENTITY, %error, "restoring failed");
            Some(error.to_string())
        }
    }
}

pub struct SystemSettingsController<T: Setting, S, J> {
    inner: Arc<Mutex<Inner<T, S, J>>>,
}

impl<T: Setting, S, J> Clone for SystemSettingsController<T, S, J> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

impl<T: Setting, S: SettingsStore + Send + 'static, J: JournalStore<T::Spec> + Send + 'static> SystemSettingsController<T, S, J> {
    pub fn new(controller: Controller<T, S, J>) -> Self {
        let (state, _) = watch::channel(SettingState::default());
        let inner = Inner { controller, dead: None, failed: None, state };
        Self { inner: Arc::new(Mutex::new(inner)) }
    }

    /// Restores whatever an earlier process left in place (crash recovery, shutdown).
    pub fn restore(&self) -> Option<String> {
        let mut inner = self.inner.lock().unwrap();
        inner.restore();
        inner.state.borrow().error.clone()
    }

    /// The supervisor hook.
    pub fn hooks(&self) -> SettingHooks<T, S, J> {
        SettingHooks { inner: self.inner.clone() }
    }

    pub fn state(&self) -> watch::Receiver<SettingState> {
        self.inner.lock().unwrap().state.subscribe()
    }

    /// Reconciles on every change of `status` as `observe` reads it, and periodically to cover new
    /// services; nothing is written while `observe` gives `None` (the status is unknown).
    pub fn spawn<O: Send + Sync + 'static>(&self, mut status: watch::Receiver<O>, observe: fn(&O) -> Option<CoreStatus>) -> JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            let mut cover = tokio::time::interval(RECONCILE_INTERVAL);
            loop {
                let current = observe(&status.borrow_and_update());
                if let Some(current) = current {
                    this.reconcile(&current);
                }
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

    fn reconcile(&self, status: &CoreStatus) {
        let mut inner = self.inner.lock().unwrap();
        let invocation_id = status.invocation_id;
        if !status.system_proxy {
            if inner.failed.take().is_some() {
                inner.state.send_modify(|state| state.error = None);
            }
            if inner.controller.owning() {
                inner.release();
            }
            return;
        }
        match status.state {
            CoreState::Stopping | CoreState::Stopped | CoreState::Failed => {
                if inner.controller.owning() {
                    inner.restore();
                }
                return;
            }
            CoreState::Replacing | CoreState::CheckingConfig | CoreState::Starting => return,
            CoreState::Running => {}
        }
        if inner.dead.is_some_and(|dead| invocation_id <= dead) {
            return;
        }
        let Some(spec) = status.overrides.as_ref().map(T::desired_settings) else {
            return;
        };
        if inner.state.borrow().settled {
            let result = inner.controller.reconcile(&spec);
            match result {
                Ok((applied, overwritten)) => inner.state.send_modify(|state| {
                    state.applied = applied;
                    state.overwritten = overwritten;
                    state.error = None;
                }),
                Err(error) => {
                    tracing::warn!(setting = T::ENTITY, %error, "reconciling settings failed");
                    inner.state.send_modify(|state| state.error = Some(error.to_string()));
                }
            }
            return;
        }
        let at = (invocation_id, status.switch_request_count);
        let attempts = match inner.failed {
            Some((failed_at, attempts)) if failed_at == at => attempts,
            _ => 0,
        };
        if attempts >= ENABLE_FAILURE_THRESHOLD {
            return;
        }
        let result = inner.controller.enable(&spec).and_then(|_| inner.controller.reconcile(&spec));
        match result {
            Ok((services, overwritten)) => {
                tracing::info!(setting = T::ENTITY, ?services, ?spec, "applied");
                inner.failed = None;
                inner.state.send_modify(|state| {
                    state.applied = services;
                    state.overwritten = overwritten;
                    state.settled = true;
                    state.error = None;
                });
            }
            Err(error) => {
                tracing::error!(setting = T::ENTITY, %error, attempt = attempts + 1, "applying failed");
                inner.failed = Some((at, attempts + 1));
                inner.state.send_modify(|state| {
                    state.applied.clear();
                    state.error = Some(error.to_string());
                });
            }
        }
    }
}

pub struct SettingHooks<T: Setting, S, J> {
    inner: Arc<Mutex<Inner<T, S, J>>>,
}

impl<T: Setting, S: SettingsStore + Send + 'static, J: JournalStore<T::Spec> + Send + 'static> Hooks for SettingHooks<T, S, J> {
    fn core_going_down(&mut self, reason: DownReason, invocation_id: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.dead = inner.dead.max(Some(invocation_id));
        if reason != DownReason::Replace && inner.controller.owning() {
            tracing::info!(setting = T::ENTITY, ?reason, invocation_id, "core going down, restoring");
            inner.restore();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU32, Ordering};

    use serde_json::{Value, json};

    use super::*;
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
        store: Store,
        journal: MemJournal<ProxySpec>,
        proxy: SystemSettingsController<Proxies, Store, MemJournal<ProxySpec>>,
        status: watch::Sender<Status>,
        state: watch::Receiver<SettingState>,
    }

    fn fixture() -> Fixture {
        let store = Store::default();
        store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        let journal = MemJournal::default();
        let proxy = SystemSettingsController::new(Controller::new(store.clone(), journal.clone()));
        let (status, rx) = watch::channel(status(CoreState::Stopped, 0, None));
        proxy.spawn(rx, |s| Some(CoreStatus::of(s)));
        let state = proxy.state();
        Fixture { store, journal, proxy, status, state }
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
        let proxy = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), MemJournal::default()));
        let (status_tx, rx) = watch::channel(on(status(CoreState::Starting, 1, Some(7890))));
        proxy.spawn(rx, |s| Some(CoreStatus::of(s)));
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
        assert_eq!(f.state.borrow().error, None);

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
        assert!(f.state.borrow().error.is_some());

        f.store.1.store(0, Ordering::SeqCst);
        f.status.send_modify(|s| s.switch_request_count += 1);
        f.state.wait_for(|s| s.settled).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7891)));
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
        f.state.wait_for(|s| s.error.is_some()).await.unwrap();

        f.status.send_modify(|s| s.desired_switches.enable_system_proxy = false);
        settle().await;
        assert!(f.state.borrow().error.is_some(), "the restore still failing is reported");
        assert!(f.journal.0.lock().unwrap().is_some());
        assert_eq!(f.store.http_port("wifi"), Some(json!(1111)));

        f.store.1.store(0, Ordering::SeqCst);
        tokio::time::sleep(RECONCILE_INTERVAL).await;
        f.state.wait_for(|s| s.error.is_none()).await.unwrap();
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
        f.state.wait_for(|s| !s.overwritten.is_empty()).await.unwrap();
        assert_eq!(f.state.borrow().overwritten, ["wifi"]);
        tokio::time::sleep(RECONCILE_INTERVAL).await;
        settle().await;
        assert_eq!(f.store.http_port("wifi"), None);
        f.proxy.restore();
        let journal = f.journal.0.lock().unwrap().clone().unwrap();
        assert!(journal.entries[0].overwritten);
        assert_eq!(journal.entries[0].original, ProxyDict::new());
    }

    #[test]
    fn external_changes_survive_replacement_restart_and_an_off_on_cycle() {
        let store = Store::default();
        store.0.lock().unwrap().insert("Wi-Fi".into(), ProxyDict::new());
        store.0.lock().unwrap().insert("Ethernet".into(), ProxyDict::new());
        let journal = MemJournal::default();
        let proxy = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), journal.clone()));
        let mut status = on(status(CoreState::Running, 1, Some(7890)));
        proxy.reconcile(&CoreStatus::of(&status));
        let applied = store.0.lock().unwrap()["Wi-Fi"].clone();
        // Restoring the original while running is an external change too.
        store.0.lock().unwrap().insert("Wi-Fi".into(), ProxyDict::new());
        proxy.reconcile(&CoreStatus::of(&status));
        assert_eq!(proxy.state().borrow().overwritten, ["Wi-Fi"]);
        for _ in 0..3 {
            proxy.reconcile(&CoreStatus::of(&status));
        }
        assert_eq!(store.http_port("Wi-Fi"), None);
        assert!(proxy.state().borrow().error.is_none());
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
        store.0.lock().unwrap().insert("Wi-Fi".into(), applied);
        proxy.reconcile(&CoreStatus::of(&status));
        assert!(proxy.state().borrow().overwritten.is_empty());
        assert_eq!(store.http_port("Wi-Fi"), Some(json!(7891)));
        store.0.lock().unwrap().insert("Wi-Fi".into(), ProxyDict::new());
        proxy.reconcile(&CoreStatus::of(&status));
        proxy.restore();
        assert!(journal.0.lock().unwrap().as_ref().unwrap().entries[0].overwritten);
        let restarted = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), journal.clone()));
        restarted.restore();
        restarted.reconcile(&CoreStatus::of(&status));
        assert_eq!(store.http_port("Wi-Fi"), None);
        assert_eq!(restarted.state().borrow().overwritten, ["Wi-Fi"]);
        status.desired_switches.enable_system_proxy = false;
        restarted.reconcile(&CoreStatus::of(&status));
        assert!(journal.0.lock().unwrap().as_ref().unwrap().entries.iter().all(|e| !e.overwritten));
        store.0.lock().unwrap().get_mut("Wi-Fi").unwrap().insert("HTTPPort".into(), json!(9999));
        status.desired_switches.enable_system_proxy = true;
        restarted.reconcile(&CoreStatus::of(&status));
        assert_eq!(store.http_port("Wi-Fi"), Some(json!(7891)));
        assert_eq!(journal.0.lock().unwrap().as_ref().unwrap().entries.iter().find(|e| e.service_id == "Wi-Fi").unwrap().original, ProxyDict::new());
        // A failed replacement with no running core publishes both switches off.
        restarted.hooks().core_going_down(DownReason::Replace, 2);
        status.state = CoreState::Failed;
        status.desired_switches = crate::supervisor::Switches::OFF;
        restarted.reconcile(&CoreStatus::of(&status));
        assert_eq!(store.http_port("Wi-Fi"), None);
        assert!(journal.0.lock().unwrap().is_none());
    }

    #[test]
    fn switching_off_releases_a_foreign_entry_once() {
        let store = Store::default();
        store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        let journal = MemJournal::default();
        let proxy = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), journal.clone()));
        let mut status = on(status(CoreState::Running, 1, Some(7890)));
        proxy.reconcile(&CoreStatus::of(&status));
        store.0.lock().unwrap().get_mut("wifi").unwrap().insert("HTTPPort".into(), json!(9999));
        proxy.reconcile(&CoreStatus::of(&status));
        assert_eq!(proxy.state().borrow().overwritten, ["wifi"]);
        let before = journal.1.load(Ordering::SeqCst);
        status.desired_switches.enable_system_proxy = false;
        for _ in 0..5 {
            proxy.reconcile(&CoreStatus::of(&status));
        }
        assert_eq!(journal.1.load(Ordering::SeqCst), before + 1);
        let journal = journal.0.lock().unwrap().clone().unwrap();
        assert_eq!(journal.entries[0].original, ProxyDict::new());
        assert!(!journal.entries[0].overwritten);
        assert_eq!(store.http_port("wifi"), Some(json!(9999)));
        assert!(proxy.state().borrow().overwritten.is_empty());
    }

    #[test]
    fn restoring_an_already_marked_service_does_not_write_or_report_it_again() {
        let store = Store::default();
        store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        let journal = MemJournal::default();
        let mut controller = Controller::<Proxies, _, _>::new(store.clone(), journal.clone());
        controller.enable(&ProxySpec::mixed(7890)).unwrap();
        store.0.lock().unwrap().get_mut("wifi").unwrap().insert("HTTPPort".into(), json!(9999));
        let before = journal.1.load(Ordering::SeqCst);
        assert_eq!(controller.restore().unwrap().conflicts.len(), 1);
        assert_eq!(journal.1.load(Ordering::SeqCst), before + 1);
        for _ in 0..5 {
            assert!(controller.restore().unwrap().conflicts.is_empty());
        }
        assert_eq!(journal.1.load(Ordering::SeqCst), before + 1);
        assert!(journal.0.lock().unwrap().as_ref().unwrap().entries[0].overwritten);
        assert_eq!(store.http_port("wifi"), Some(json!(9999)));
    }

    #[test]
    fn terminal_states_restore_while_transitional_states_keep_settings() {
        for next in [CoreState::Stopping, CoreState::Stopped, CoreState::Failed, CoreState::Replacing, CoreState::CheckingConfig, CoreState::Starting] {
            let store = Store::default();
            store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
            let journal = MemJournal::default();
            let proxy = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), journal.clone()));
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
    fn a_release_survives_process_restart_and_the_next_takeover() {
        let store = Store::default();
        store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        let journal = MemJournal::default();
        let proxy = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), journal.clone()));
        let mut status = on(status(CoreState::Running, 1, Some(7890)));
        proxy.reconcile(&CoreStatus::of(&status));
        assert!(proxy.state().borrow().settled);
        store.0.lock().unwrap().get_mut("wifi").unwrap().insert("HTTPPort".into(), json!(9999));
        status.desired_switches.enable_system_proxy = false;
        proxy.reconcile(&CoreStatus::of(&status));
        drop(proxy);
        let saves = journal.1.load(Ordering::SeqCst);
        let restarted = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), journal.clone()));
        assert_eq!(restarted.restore(), None);
        assert_eq!(journal.1.load(Ordering::SeqCst), saves);
        assert!(journal.0.lock().unwrap().as_ref().unwrap().released);
        assert!(!journal.0.lock().unwrap().as_ref().unwrap().entries[0].overwritten);
        status.desired_switches.enable_system_proxy = true;
        restarted.reconcile(&CoreStatus::of(&status));
        assert_eq!(store.http_port("wifi"), Some(json!(7890)));
        assert!(restarted.state().borrow().settled);
        assert!(restarted.state().borrow().overwritten.is_empty());
        let journal = journal.0.lock().unwrap();
        let journal = journal.as_ref().unwrap();
        assert!(!journal.released);
        assert_eq!(journal.entries[0].original, ProxyDict::new());
    }

    #[test]
    fn terminal_restores_and_stop_hooks_leave_released_services_unmarked() {
        for terminal in [CoreState::Stopped, CoreState::Failed] {
            let store = Store::default();
            store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
            let journal = MemJournal::default();
            let proxy = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), journal.clone()));
            let mut status = on(status(CoreState::Running, 1, Some(7890)));
            proxy.reconcile(&CoreStatus::of(&status));
            store.0.lock().unwrap().get_mut("wifi").unwrap().insert("HTTPPort".into(), json!(9999));
            status.desired_switches.enable_system_proxy = false;
            proxy.reconcile(&CoreStatus::of(&status));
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
            let journal = journal.0.lock().unwrap();
            let journal = journal.as_ref().unwrap();
            assert!(journal.released);
            assert!(journal.entries.iter().all(|e| !e.overwritten));
            assert_eq!(store.http_port("wifi"), Some(json!(9999)));
        }
    }

    #[test]
    fn a_release_survives_stopping_and_the_next_start() {
        for hook_first in [false, true] {
            let store = Store::default();
            store.0.lock().unwrap().insert("Wi-Fi".into(), ProxyDict::new());
            let journal = MemJournal::default();
            let proxy = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), journal.clone()));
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
            assert_eq!(store.http_port("Wi-Fi"), Some(json!(9999)));
            assert!(journal.0.lock().unwrap().as_ref().unwrap().entries.iter().all(|e| !e.overwritten));

            // The switch on again is published while the core is still stopped.
            status.desired_switches.enable_system_proxy = true;
            proxy.reconcile(&CoreStatus::of(&status));
            assert!(journal.0.lock().unwrap().as_ref().unwrap().entries.iter().all(|e| !e.overwritten));
            status.state = CoreState::Running;
            status.invocation_id = 2;
            proxy.reconcile(&CoreStatus::of(&status));
            assert_eq!(store.http_port("Wi-Fi"), Some(json!(7890)));
            assert!(proxy.state().borrow().overwritten.is_empty());
        }
    }

    #[test]
    fn conflicts_are_warnings() {
        let report = RestoreReport { conflicts: vec![("Wi-Fi".into(), vec![])], ..Default::default() };
        assert_eq!(restore_problem::<Proxies>(&Ok(report)), None);
    }
}
