//! The system proxy follows the GUI's lease (docs/research/macos-lifecycle.md §4).
//!
//! It is on while at least one GUI holds a [`Lease`] and the core is `Started` with a proxy
//! inbound, and restored as soon as either goes away: the lease is dropped when the GUI's
//! connection closes, so a GUI that crashes or quits releases it immediately. The supervisor
//! hook restores before the core is stopped, and the generation it reports keeps the reconcile
//! loop from pointing the proxy back at a core that is on its way down.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::proxy::{Error, JournalStore, ProxyController, ProxyStore, RestoreReport};
use crate::supervisor::{CoreState, DownReason, Hooks, Status};

/// How often services that appeared while the proxy is on get covered.
pub const COVER_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyState {
    /// Some GUI holds a lease.
    pub requested: bool,
    /// Services our settings are on.
    pub applied: Vec<String>,
    /// Why the requested proxy is not on, or what restoring left alone.
    pub error: Option<String>,
}

struct Inner<S, J> {
    controller: ProxyController<S, J>,
    /// Core generation the settings were applied for.
    applied: Option<u64>,
    /// Highest generation that went down; never applied again.
    dead: Option<u64>,
    /// Enabling failed for this (generation, lease epoch); not retried until either changes.
    failed: Option<(u64, u64)>,
    state: watch::Sender<ProxyState>,
}

impl<S: ProxyStore, J: JournalStore> Inner<S, J> {
    fn restore(&mut self) {
        self.applied = None;
        let result = self.controller.restore();
        self.state.send_modify(|state| {
            state.applied.clear();
            state.error = restore_problem(&result);
        });
    }
}

fn restore_problem(result: &Result<RestoreReport, Error>) -> Option<String> {
    match result {
        Ok(report) if report.conflicts.is_empty() => {
            if !report.restored.is_empty() {
                tracing::info!(services = ?report.restored, gone = ?report.gone, "system proxy restored");
            }
            None
        }
        Ok(report) => {
            let services: Vec<_> = report.conflicts.iter().map(|(name, _)| name.as_str()).collect();
            tracing::warn!(conflicts = ?report.conflicts, "proxy settings changed by another program were left alone");
            Some(format!("left proxy settings another program changed on {}", services.join(", ")))
        }
        Err(error) => {
            tracing::error!(%error, "restoring the system proxy failed");
            Some(error.to_string())
        }
    }
}

pub struct SystemProxy<S, J> {
    inner: Arc<Mutex<Inner<S, J>>>,
    /// Number of leases held and an epoch that changes with every hold and release.
    leases: Arc<watch::Sender<(usize, u64)>>,
}

impl<S, J> Clone for SystemProxy<S, J> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone(), leases: self.leases.clone() }
    }
}

impl<S: ProxyStore + Send + 'static, J: JournalStore + Send + 'static> SystemProxy<S, J> {
    pub fn new(controller: ProxyController<S, J>) -> Self {
        let (state, _) = watch::channel(ProxyState::default());
        let inner = Inner { controller, applied: None, dead: None, failed: None, state };
        Self { inner: Arc::new(Mutex::new(inner)), leases: Arc::new(watch::channel((0, 0)).0) }
    }

    /// Restores whatever an earlier helperd left in place (crash recovery, shutdown).
    pub fn restore(&self) -> Option<String> {
        let mut inner = self.inner.lock().unwrap();
        inner.restore();
        inner.state.borrow().error.clone()
    }

    /// The supervisor hook.
    pub fn hooks(&self) -> ProxyHooks<S, J> {
        ProxyHooks { inner: self.inner.clone() }
    }

    pub fn state(&self) -> watch::Receiver<ProxyState> {
        self.inner.lock().unwrap().state.subscribe()
    }

    /// Asks for the proxy to be on until the lease is dropped.
    pub fn hold(&self) -> Lease {
        self.leases.send_modify(|(count, epoch)| {
            *count += 1;
            *epoch += 1;
        });
        Lease { leases: self.leases.clone() }
    }

    /// Reconciles on every status or lease change, and periodically to cover new services.
    pub fn spawn(&self, mut status: watch::Receiver<Status>) -> JoinHandle<()> {
        let this = self.clone();
        let mut leases = self.leases.subscribe();
        tokio::spawn(async move {
            let mut cover = tokio::time::interval(COVER_INTERVAL);
            loop {
                let current = status.borrow_and_update().clone();
                let held = *leases.borrow_and_update();
                this.reconcile(&current, held);
                tokio::select! {
                    changed = status.changed() => if changed.is_err() { return },
                    _ = leases.changed() => {}
                    _ = cover.tick() => {}
                }
            }
        })
    }

    fn reconcile(&self, status: &Status, (leases, epoch): (usize, u64)) {
        let mut inner = self.inner.lock().unwrap();
        let generation = status.generation;
        let alive = status.state == CoreState::Started && inner.dead.is_none_or(|dead| generation > dead);
        inner.state.send_if_modified(|state| std::mem::replace(&mut state.requested, leases > 0) != (leases > 0));

        if leases == 0 || !alive {
            if inner.applied.is_some() {
                inner.restore();
            }
            if leases == 0 {
                inner.state.send_if_modified(|state| state.error.take().is_some());
            }
            return;
        }
        let Some(spec) = status.system_proxy.clone() else {
            if inner.applied.is_some() {
                inner.restore();
            }
            let error = Some("the profile has no mixed, http or socks inbound to point the system proxy at".to_owned());
            inner.state.send_if_modified(|state| std::mem::replace(&mut state.error, error.clone()) != error);
            return;
        };

        if inner.applied == Some(generation) {
            match inner.controller.cover_new_services() {
                Ok(added) if added.is_empty() => {}
                Ok(added) => {
                    tracing::info!(services = ?added, "system proxy extended to new services");
                    inner.state.send_modify(|state| state.applied.extend(added));
                }
                Err(error) => tracing::warn!(%error, "covering new network services failed"),
            }
            return;
        }
        if inner.failed == Some((generation, epoch)) {
            return;
        }
        if inner.applied.is_some() {
            inner.restore();
        }
        let result = match inner.controller.enable(&spec) {
            Err(Error::RecoveryPending) => {
                // An earlier change was never restored (crash): put it back, then apply.
                inner.restore();
                inner.controller.enable(&spec)
            }
            result => result,
        };
        match result {
            Ok(services) => {
                tracing::info!(?services, ?spec, "system proxy on");
                inner.applied = Some(generation);
                inner.failed = None;
                inner.state.send_modify(|state| {
                    state.applied = services;
                    state.error = None;
                });
            }
            Err(error) => {
                tracing::error!(%error, "turning the system proxy on failed");
                inner.failed = Some((generation, epoch));
                inner.state.send_modify(|state| {
                    state.applied.clear();
                    state.error = Some(error.to_string());
                });
            }
        }
    }
}

pub struct ProxyHooks<S, J> {
    inner: Arc<Mutex<Inner<S, J>>>,
}

impl<S: ProxyStore + Send + 'static, J: JournalStore + Send + 'static> Hooks for ProxyHooks<S, J> {
    fn core_going_down(&mut self, reason: DownReason, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.dead = inner.dead.max(Some(generation));
        if inner.applied.is_some() {
            tracing::info!(?reason, generation, "core going down, restoring the system proxy");
            inner.restore();
        }
    }
}

/// Keeps the system proxy requested while alive.
pub struct Lease {
    leases: Arc<watch::Sender<(usize, u64)>>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.leases.send_modify(|(count, epoch)| {
            *count -= 1;
            *epoch += 1;
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use super::*;
    use crate::proxy::{Endpoint, Journal, NetworkService, ProxyDict, ProxySpec, StoreError};

    #[derive(Clone, Default)]
    struct Store(Arc<Mutex<BTreeMap<String, ProxyDict>>>);

    impl Store {
        fn http_port(&self, id: &str) -> Option<Value> {
            let services = self.0.lock().unwrap();
            let dict = &services[id];
            (dict.get("HTTPEnable") == Some(&json!(1))).then(|| dict["HTTPPort"].clone())
        }
    }

    impl ProxyStore for Store {
        fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
            Ok(self.0.lock().unwrap().keys().map(|id| NetworkService { id: id.clone(), name: id.clone() }).collect())
        }
        fn read(&self, id: &str) -> Result<Option<ProxyDict>, StoreError> {
            Ok(self.0.lock().unwrap().get(id).cloned())
        }
        fn write(&mut self, changes: &[(String, ProxyDict)]) -> Result<(), StoreError> {
            let mut services = self.0.lock().unwrap();
            for (id, dict) in changes {
                if let Some(current) = services.get_mut(id) {
                    *current = dict.clone();
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct MemJournal(Arc<Mutex<Option<Journal>>>);

    impl JournalStore for MemJournal {
        fn load(&self) -> Result<Option<Journal>, StoreError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn save(&mut self, journal: &Journal) -> Result<(), StoreError> {
            *self.0.lock().unwrap() = Some(journal.clone());
            Ok(())
        }
        fn clear(&mut self) -> Result<(), StoreError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    fn spec(port: u16) -> ProxySpec {
        ProxySpec { http: Some(Endpoint { host: "127.0.0.1".into(), port }), socks: None, exceptions: None }
    }

    fn status(state: CoreState, generation: u64, port: Option<u16>) -> Status {
        Status {
            state,
            generation,
            endpoint: None,
            core_version: None,
            pid: None,
            rewrites: Vec::new(),
            system_proxy: port.map(spec),
            last_exit: None,
            last_error: None,
        }
    }

    struct Fixture {
        store: Store,
        journal: MemJournal,
        proxy: SystemProxy<Store, MemJournal>,
        status: watch::Sender<Status>,
        state: watch::Receiver<ProxyState>,
    }

    fn fixture() -> Fixture {
        let store = Store::default();
        store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
        let journal = MemJournal::default();
        let proxy = SystemProxy::new(ProxyController::new(store.clone(), journal.clone()));
        let (status, rx) = watch::channel(status(CoreState::Stopped, 0, None));
        proxy.spawn(rx);
        let state = proxy.state();
        Fixture { store, journal, proxy, status, state }
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn on_while_leased_and_started_off_when_the_lease_drops() {
        let mut f = fixture();
        f.status.send_replace(status(CoreState::Started, 1, Some(7890)));
        settle().await;
        assert_eq!(f.store.http_port("wifi"), None, "no lease, no proxy");

        let lease = f.proxy.hold();
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7890)));

        drop(lease);
        f.state.wait_for(|s| !s.requested && s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), None);
        assert!(f.journal.0.lock().unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn going_down_restores_and_only_a_newer_core_brings_it_back() {
        let mut f = fixture();
        let _lease = f.proxy.hold();
        f.status.send_replace(status(CoreState::Started, 1, Some(7890)));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();

        // The hook runs before the supervisor publishes the state change.
        f.proxy.hooks().core_going_down(DownReason::Replace, 1);
        assert_eq!(f.store.http_port("wifi"), None);
        f.status.send_modify(|s| s.pid = Some(42)); // any change wakes the loop
        settle().await;
        assert_eq!(f.store.http_port("wifi"), None, "not re-applied to the dying core");

        f.status.send_replace(status(CoreState::Started, 2, Some(7891)));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7891)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_crashed_core_is_restored_and_its_restart_reapplied() {
        let mut f = fixture();
        let _lease = f.proxy.hold();
        f.status.send_replace(status(CoreState::Started, 1, Some(7890)));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();

        f.proxy.hooks().core_going_down(DownReason::Exited, 1);
        f.status.send_replace(status(CoreState::Backoff { attempt: 1, retry_at: tokio::time::Instant::now() }, 1, Some(7890)));
        settle().await;
        assert_eq!(f.store.http_port("wifi"), None);

        f.status.send_replace(status(CoreState::Started, 2, Some(7890)));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7890)));
    }

    #[tokio::test(start_paused = true)]
    async fn profile_without_proxy_inbound_is_reported() {
        let mut f = fixture();
        let _lease = f.proxy.hold();
        f.status.send_replace(status(CoreState::Started, 1, None));
        let state = f.state.wait_for(|s| s.error.is_some()).await.unwrap().clone();
        assert!(state.requested && state.applied.is_empty());
        assert!(state.error.unwrap().contains("no mixed"));
    }

    #[tokio::test(start_paused = true)]
    async fn leftover_journal_is_restored_before_enabling() {
        let mut f = fixture();
        // A previous helperd died with the proxy on at port 1111.
        let mut stale = ProxyController::new(f.store.clone(), f.journal.clone());
        stale.enable(&spec(1111)).unwrap();

        let _lease = f.proxy.hold();
        f.status.send_replace(status(CoreState::Started, 1, Some(7890)));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();
        assert_eq!(f.store.http_port("wifi"), Some(json!(7890)));
        // The journaled original is the real one, not the stale 1111.
        let journal = f.journal.0.lock().unwrap().clone().unwrap();
        assert_eq!(journal.entries[0].original, ProxyDict::new());
    }

    #[tokio::test(start_paused = true)]
    async fn new_services_get_covered() {
        let mut f = fixture();
        let _lease = f.proxy.hold();
        f.status.send_replace(status(CoreState::Started, 1, Some(7890)));
        f.state.wait_for(|s| !s.applied.is_empty()).await.unwrap();

        f.store.0.lock().unwrap().insert("ethernet".into(), ProxyDict::new());
        tokio::time::sleep(COVER_INTERVAL).await;
        f.state.wait_for(|s| s.applied.len() == 2).await.unwrap();
        assert_eq!(f.store.http_port("ethernet"), Some(json!(7890)));
    }
}
