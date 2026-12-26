use std::marker::PhantomData;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::service_settings::{NetworkService, Setting, SettingsStore, StoreError};
use crate::state_file::JsonFile;
use crate::supervisor::{CoreState, DownReason, Hooks, Overrides, Status};

pub const PORT_RECORD: &str = "proxy-port.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSetting {
    SystemProxy,
    SystemDns,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupFailure {
    pub setting: SystemSetting,
    pub error: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortRecord {
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreStatus {
    pub state: CoreState,
    pub invocation_id: u64,
    pub proxy_request: u64,
    pub system_proxy: bool,
    pub overrides: Option<Overrides>,
}

impl CoreStatus {
    pub fn of(status: &Status) -> Self {
        Self {
            state: status.state.clone(),
            invocation_id: status.invocation_id,
            proxy_request: status.proxy_request,
            system_proxy: status.system_proxy,
            overrides: status.running.as_ref().map(|r| r.overrides.clone()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingState {
    pub applied: Vec<String>,
    pub apply_error: Option<String>,
    pub clear_error: Option<String>,
    pub leftover_cleanup_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RoundId {
    invocation_id: u64,
    proxy_request: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum LeftoverError {
    #[error("reading the port record: {0}")]
    Record(String),
    #[error("{0}")]
    Setting(String),
}

fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    crate::error::chain(error)
}

fn remove_record(record: &JsonFile<PortRecord>) {
    if let Err(error) = record.remove() {
        tracing::warn!(error = chain(&error), "removing the port record failed");
    }
}

pub fn clean_leftover<T: Setting>(store: &mut impl SettingsStore, record: &JsonFile<PortRecord>) -> Result<(), LeftoverError> {
    let Some(PortRecord { port }) = record.load().map_err(|error| LeftoverError::Record(chain(&error)))? else {
        return Ok(());
    };
    let services = turn_off_leftover::<T>(store, port).map_err(|error| LeftoverError::Setting(chain(&*error)))?;
    tracing::info!(setting = T::ENTITY, port, ?services, "leftover cleaned");
    remove_record(record);
    Ok(())
}

fn turn_off_leftover<T: Setting>(store: &mut impl SettingsStore, port: u16) -> Result<Vec<String>, StoreError> {
    let mut changes = Vec::new();
    let mut cleaned = Vec::new();
    for service in store.services()? {
        let Some(current) = store.read(T::ENTITY, &service.id)? else { continue };
        let target = T::clear_leftover(&current, port);
        if target != current {
            changes.push((service.id, target));
            cleaned.push(service.name);
        }
    }
    if !changes.is_empty() {
        store.write(T::ENTITY, &changes)?;
    }
    Ok(cleaned)
}

struct Inner<T, S> {
    store: S,
    record: JsonFile<PortRecord>,
    round: Option<RoundId>,
    touched: Option<Vec<NetworkService>>,
    stopped_through: Option<u64>,
    state: watch::Sender<SettingState>,
    setting: PhantomData<T>,
}

impl<T: Setting, S: SettingsStore> Inner<T, S> {
    fn update(&self, change: impl FnOnce(&mut SettingState)) {
        self.state.send_if_modified(|state| {
            let before = state.clone();
            change(state);
            *state != before
        });
    }

    fn reconcile(&mut self, status: &CoreStatus) {
        match (status.system_proxy, &status.state) {
            (false, _) | (true, CoreState::Stopping | CoreState::Stopped | CoreState::Failed) => {
                self.clear_unless_failed();
                return;
            }
            (true, CoreState::Replacing | CoreState::CheckingConfig | CoreState::Starting) => return,
            (true, CoreState::Running) => {}
        }
        if self.stopped_through.is_some_and(|stopped| status.invocation_id <= stopped) {
            return;
        }
        let Some(spec) = status.overrides.as_ref().map(T::desired_settings) else {
            return;
        };
        let id = RoundId { invocation_id: status.invocation_id, proxy_request: status.proxy_request };
        if self.round.replace(id) != Some(id) {
            self.write(&spec);
        }
    }

    fn write(&mut self, spec: &T::Spec) {
        let port = T::port(spec);
        match self.write_services(spec) {
            Ok(applied) => {
                tracing::info!(setting = T::ENTITY, port, services = ?applied, "written");
                self.update(|state| *state = SettingState { applied, ..Default::default() });
            }
            Err(error) => {
                tracing::error!(setting = T::ENTITY, port, error, "writing failed");
                self.update(|state| {
                    state.applied.clear();
                    state.apply_error = Some(error);
                    state.clear_error = None;
                });
            }
        }
    }

    fn write_services(&mut self, spec: &T::Spec) -> Result<Vec<String>, String> {
        let mut changes = Vec::new();
        let mut services = Vec::new();
        for service in self.store.services().map_err(|error| chain(&*error))? {
            let Some(current) = self.store.read(T::ENTITY, &service.id).map_err(|error| chain(&*error))? else {
                continue;
            };
            changes.push((service.id.clone(), T::apply(&current, spec)));
            services.push(service);
        }
        self.record.save(&PortRecord { port: T::port(spec) }).map_err(|error| format!("saving the port record: {}", chain(&error)))?;
        let touched = self.touched.get_or_insert_with(Vec::new);
        touched.retain(|known| !services.iter().any(|service| service.id == known.id));
        touched.extend(services.iter().cloned());
        self.store.write(T::ENTITY, &changes).map_err(|error| chain(&*error))?;
        Ok(services.into_iter().map(|service| service.name).collect())
    }

    fn clear_unless_failed(&mut self) {
        if self.state.borrow().clear_error.is_none() {
            self.clear();
        } else {
            self.end_round();
        }
    }

    fn end_round(&mut self) {
        self.round = None;
        self.update(|state| {
            state.applied.clear();
            state.apply_error = None;
        });
    }

    fn clear(&mut self) -> Option<String> {
        self.end_round();
        let services = self.touched.clone()?;
        match self.clear_services(&services) {
            Ok(()) => {
                tracing::info!(setting = T::ENTITY, "cleared");
                self.touched = None;
                self.update(|state| *state = SettingState::default());
                remove_record(&self.record);
                None
            }
            Err(error) => {
                let error = chain(&*error);
                tracing::error!(setting = T::ENTITY, error, "clearing failed");
                self.update(|state| state.clear_error = Some(error.clone()));
                Some(error)
            }
        }
    }

    fn clear_services(&mut self, services: &[NetworkService]) -> Result<(), StoreError> {
        let mut changes = Vec::new();
        for service in services {
            if let Some(current) = self.store.read(T::ENTITY, &service.id)? {
                changes.push((service.id.clone(), T::clear(&current)));
            }
        }
        if !changes.is_empty() {
            self.store.write(T::ENTITY, &changes)?;
        }
        Ok(())
    }

    fn clean_leftover(&mut self) {
        let error = match clean_leftover::<T>(&mut self.store, &self.record) {
            Ok(()) => None,
            Err(error) => {
                tracing::error!(setting = T::ENTITY, %error, "cleaning the leftover failed");
                match error {
                    LeftoverError::Record(_) => None,
                    LeftoverError::Setting(error) => Some(error),
                }
            }
        };
        self.update(|state| state.leftover_cleanup_error = error);
    }
}

pub struct SystemSettingsController<T, S> {
    inner: Arc<Mutex<Inner<T, S>>>,
}

impl<T, S> Clone for SystemSettingsController<T, S> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

impl<T: Setting, S: SettingsStore + Send + 'static> SystemSettingsController<T, S> {
    pub fn new(store: S, record: JsonFile<PortRecord>) -> Self {
        let (state, _) = watch::channel(SettingState::default());
        let inner = Inner { store, record, round: None, touched: None, stopped_through: None, state, setting: PhantomData };
        Self { inner: Arc::new(Mutex::new(inner)) }
    }

    pub fn clean_leftover(&self) {
        self.inner.lock().unwrap().clean_leftover();
    }

    pub fn dismiss_leftover_error(&self) {
        self.inner.lock().unwrap().update(|state| state.leftover_cleanup_error = None);
    }

    pub fn clear(&self) -> Option<String> {
        self.inner.lock().unwrap().clear()
    }

    pub fn hooks(&self) -> SettingHooks<T, S> {
        SettingHooks { inner: self.inner.clone() }
    }

    pub fn state(&self) -> watch::Receiver<SettingState> {
        self.inner.lock().unwrap().state.subscribe()
    }

    pub fn spawn(&self, mut status: watch::Receiver<Status>) -> JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                let current = CoreStatus::of(&status.borrow_and_update());
                this.reconcile(&current);
                if status.changed().await.is_err() {
                    return;
                }
            }
        })
    }

    pub fn reconcile(&self, status: &CoreStatus) {
        self.inner.lock().unwrap().reconcile(status);
    }
}

pub struct SettingHooks<T, S> {
    inner: Arc<Mutex<Inner<T, S>>>,
}

impl<T: Setting, S: SettingsStore + Send + 'static> Hooks for SettingHooks<T, S> {
    fn core_going_down(&mut self, reason: DownReason, invocation_id: u64) -> Vec<CleanupFailure> {
        let mut inner = self.inner.lock().unwrap();
        inner.stopped_through = inner.stopped_through.max(Some(invocation_id));
        if reason == DownReason::Replace {
            return Vec::new();
        }
        tracing::info!(setting = T::ENTITY, ?reason, invocation_id, "core going down, clearing");
        inner.clear().map(|error| CleanupFailure { setting: SystemSetting::SystemProxy, error }).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use serde_json::{Value, json};

    use super::*;
    use crate::proxy::Proxies;
    use crate::service_settings::{Dict, StoreError};
    use crate::supervisor::testing::status;

    #[derive(Clone, Default)]
    struct Store {
        services: Arc<Mutex<BTreeMap<String, Dict>>>,
        writes_to_fail: Arc<AtomicU32>,
        writes_saved_then_failing: Arc<AtomicU32>,
        writes: Arc<AtomicU32>,
        reads: Arc<AtomicU32>,
        reads_to_fail: Arc<AtomicU32>,
        record_at_write: Arc<Mutex<Option<PathBuf>>>,
        records_seen: Arc<Mutex<Vec<Option<PortRecord>>>>,
    }

    impl Store {
        fn with(services: &[(&str, Value)]) -> Self {
            let store = Self::default();
            *store.services.lock().unwrap() = services.iter().map(|(id, dict)| (id.to_string(), dict.as_object().unwrap().clone())).collect();
            store
        }

        fn dict(&self, id: &str) -> Dict {
            self.services.lock().unwrap()[id].clone()
        }

        fn set(&self, id: &str, key: &str, value: Value) {
            self.services.lock().unwrap().get_mut(id).unwrap().insert(key.into(), value);
        }

        fn writes(&self) -> u32 {
            self.writes.load(Ordering::SeqCst)
        }

        fn reads(&self) -> u32 {
            self.reads.load(Ordering::SeqCst)
        }
    }

    impl SettingsStore for Store {
        fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
            Ok(self.services.lock().unwrap().keys().map(|id| NetworkService { id: id.clone(), name: id.clone() }).collect())
        }
        fn read(&self, _: &str, id: &str) -> Result<Option<Dict>, StoreError> {
            if self.reads_to_fail.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                return Err("SCPreferencesCreate failed".into());
            }
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(self.services.lock().unwrap().get(id).cloned())
        }
        fn write(&mut self, _: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
            if let Some(path) = self.record_at_write.lock().unwrap().as_ref() {
                self.records_seen.lock().unwrap().push(JsonFile::new(path).load().unwrap());
            }
            if self.writes_to_fail.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                return Err("SCPreferencesCommitChanges failed".into());
            }
            self.writes.fetch_add(1, Ordering::SeqCst);
            let mut services = self.services.lock().unwrap();
            for (id, dict) in changes {
                if let Some(current) = services.get_mut(id) {
                    *current = dict.clone();
                }
            }
            if self.writes_saved_then_failing.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                return Err("SCPreferencesApplyChanges failed".into());
            }
            Ok(())
        }
    }

    struct Fixture {
        store: Store,
        setting: SystemSettingsController<Proxies, Store>,
        record: PathBuf,
        _dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new(store: Store) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let record = dir.path().join(PORT_RECORD);
            let setting = SystemSettingsController::new(store.clone(), JsonFile::new(&record));
            Self { store, setting, record, _dir: dir }
        }

        fn reconcile(&self, state: CoreState, invocation_id: u64, port: u16, system_proxy: bool, proxy_request: u64) {
            let mut status = status(state, invocation_id, Some(port));
            status.system_proxy = system_proxy;
            status.proxy_request = proxy_request;
            self.setting.reconcile(&CoreStatus::of(&status));
        }

        fn running(&self, invocation_id: u64, port: u16) {
            self.reconcile(CoreState::Running, invocation_id, port, true, 1);
        }

        fn record(&self) -> Option<PortRecord> {
            JsonFile::new(&self.record).load().unwrap()
        }

        fn restarted(&self) -> SystemSettingsController<Proxies, Store> {
            SystemSettingsController::new(self.store.clone(), JsonFile::new(&self.record))
        }

        fn state(&self) -> SettingState {
            self.setting.state().borrow().clone()
        }
    }

    fn holds(dict: &Dict, port: u16) -> bool {
        ["HTTP", "HTTPS", "SOCKS"].iter().all(|protocol| dict[&format!("{protocol}Enable")] == json!(1) && dict[&format!("{protocol}Port")] == json!(port))
    }

    fn applied(services: &[&str]) -> SettingState {
        SettingState { applied: services.iter().map(|name| (*name).to_owned()).collect(), ..Default::default() }
    }

    fn apply_failed(error: &str) -> SettingState {
        SettingState { apply_error: Some(error.into()), ..Default::default() }
    }

    fn clear_failed(error: &str) -> SettingState {
        SettingState { clear_error: Some(error.into()), ..Default::default() }
    }

    const NOT_COMMITTED: &str = "SCPreferencesCommitChanges failed";
    const NOT_APPLIED: &str = "SCPreferencesApplyChanges failed";

    fn off(dict: &Dict) -> bool {
        ["HTTPEnable", "HTTPSEnable", "SOCKSEnable"].iter().all(|key| dict[*key] == json!(0))
    }

    fn two_services() -> Store {
        Store::with(&[("eth", json!({})), ("wifi", json!({"HTTPEnable": 1, "HTTPProxy": "corp", "HTTPPort": 8080}))])
    }

    #[test]
    fn a_round_records_the_port_before_writing_every_service_once() {
        let fixture = Fixture::new(two_services());
        *fixture.store.record_at_write.lock().unwrap() = Some(fixture.record.clone());
        fixture.running(1, 2080);
        fixture.running(1, 2080);
        assert_eq!(*fixture.store.records_seen.lock().unwrap(), [Some(PortRecord { port: 2080 })]);
        assert_eq!(fixture.store.writes(), 1);
        assert!(holds(&fixture.store.dict("eth"), 2080) && holds(&fixture.store.dict("wifi"), 2080));
        assert_eq!(fixture.state(), applied(&["eth", "wifi"]));
    }

    #[test]
    fn a_new_core_or_switching_on_again_writes_every_service_again() {
        let fixture = Fixture::new(two_services());
        fixture.running(1, 2080);
        fixture.store.set("wifi", "HTTPPort", json!(1080));
        let reads = fixture.store.reads();
        fixture.running(1, 2080);
        assert_eq!((fixture.store.reads(), fixture.store.writes()), (reads, 1), "neither read back nor written back within the round");
        assert_eq!(fixture.state(), applied(&["eth", "wifi"]));

        fixture.running(2, 2081);
        assert!(holds(&fixture.store.dict("wifi"), 2081) && holds(&fixture.store.dict("eth"), 2081));
        assert_eq!(fixture.record(), Some(PortRecord { port: 2081 }));
        fixture.store.set("wifi", "SOCKSPort", json!(1080));
        fixture.reconcile(CoreState::Running, 2, 2081, true, 2);
        assert!(holds(&fixture.store.dict("wifi"), 2081));
    }

    #[test]
    fn switching_off_or_the_core_stopping_clears_the_written_services_and_removes_the_record() {
        for stop in 0..4 {
            let fixture = Fixture::new(two_services());
            fixture.running(1, 2080);
            fixture.store.set("wifi", "HTTPPort", json!(1080));
            let mut hooks = fixture.setting.hooks();
            match stop {
                0 => fixture.reconcile(CoreState::Running, 1, 2080, false, 2),
                1 => fixture.reconcile(CoreState::Stopped, 1, 2080, true, 1),
                2 => assert!(hooks.core_going_down(DownReason::Stop, 1).is_empty()),
                _ => assert!(hooks.core_going_down(DownReason::Exited, 1).is_empty()),
            }
            assert!(off(&fixture.store.dict("eth")) && off(&fixture.store.dict("wifi")), "{stop}: cleared whoever changed it");
            assert_eq!(fixture.record(), None, "{stop}");
            assert_eq!(fixture.state(), SettingState::default(), "{stop}");
            let (reads, writes) = (fixture.store.reads(), fixture.store.writes());
            fixture.reconcile(CoreState::Stopped, 1, 2080, true, 1);
            assert!(hooks.core_going_down(DownReason::Stop, 1).is_empty());
            assert_eq!((fixture.store.reads(), fixture.store.writes()), (reads, writes), "{stop}: cleared once and never read back");
            fixture.running(1, 2080);
            assert_eq!(fixture.store.writes(), writes, "{stop}: a late Running of a stopped invocation is not written");
        }
    }

    #[test]
    fn replacing_the_core_keeps_the_proxy() {
        let fixture = Fixture::new(two_services());
        fixture.running(1, 2080);
        assert!(fixture.setting.hooks().core_going_down(DownReason::Replace, 1).is_empty());
        for state in [CoreState::Replacing, CoreState::CheckingConfig, CoreState::Starting] {
            fixture.reconcile(state, 2, 2080, true, 1);
        }
        assert!(holds(&fixture.store.dict("eth"), 2080));
        assert_eq!(fixture.record(), Some(PortRecord { port: 2080 }));
    }

    #[test]
    fn a_proxy_never_written_is_never_cleared() {
        let fixture = Fixture::new(two_services());
        let before = fixture.store.services.lock().unwrap().clone();
        fixture.reconcile(CoreState::Running, 1, 2080, false, 0);
        fixture.reconcile(CoreState::Stopped, 1, 2080, false, 0);
        fixture.reconcile(CoreState::Failed, 2, 2080, true, 1);
        assert!(fixture.setting.hooks().core_going_down(DownReason::Stop, 2).is_empty());
        assert_eq!(*fixture.store.services.lock().unwrap(), before);
        assert_eq!(fixture.store.writes(), 0);
    }

    #[test]
    fn a_failed_write_is_reported_once_not_retried_and_still_cleared() {
        let fixture = Fixture::new(two_services());
        fixture.store.writes_to_fail.store(2, Ordering::SeqCst);
        fixture.running(1, 2080);
        fixture.running(1, 2080);
        assert_eq!(fixture.store.writes_to_fail.load(Ordering::SeqCst), 1, "written once in the round");
        assert_eq!(fixture.state(), apply_failed(NOT_COMMITTED));
        fixture.store.writes_to_fail.store(0, Ordering::SeqCst);
        fixture.reconcile(CoreState::Stopped, 1, 2080, true, 1);
        assert!(off(&fixture.store.dict("eth")) && off(&fixture.store.dict("wifi")));
        assert_eq!(fixture.record(), None);
        assert_eq!(fixture.state(), SettingState::default(), "no longer needed");
    }

    #[test]
    fn a_failed_clear_is_not_retried_by_reconciling_and_is_retried_by_the_next_stop_or_startup() {
        for retry in ["stop", "startup"] {
            let fixture = Fixture::new(two_services());
            fixture.running(1, 2080);
            fixture.store.set("wifi", "HTTPProxy", json!("corp"));
            fixture.store.writes_to_fail.store(1, Ordering::SeqCst);
            let mut hooks = fixture.setting.hooks();
            let failures = hooks.core_going_down(DownReason::Stop, 1);
            assert_eq!(failures, [CleanupFailure { setting: SystemSetting::SystemProxy, error: NOT_COMMITTED.into() }]);
            fixture.reconcile(CoreState::Stopped, 1, 2080, true, 1);
            fixture.reconcile(CoreState::Stopped, 1, 2080, false, 2);
            assert_eq!(fixture.store.writes(), 1, "{retry}: not retried");
            assert_eq!(fixture.state(), clear_failed(NOT_COMMITTED));
            assert_eq!(fixture.record(), Some(PortRecord { port: 2080 }));

            let wifi = || fixture.store.dict("wifi");
            let state = match retry {
                "stop" => {
                    assert!(hooks.core_going_down(DownReason::Stop, 1).is_empty());
                    assert!(off(&wifi()), "cleared whoever changed it");
                    fixture.state()
                }
                _ => {
                    let restarted = fixture.restarted();
                    restarted.clean_leftover();
                    assert_eq!((&wifi()["HTTPEnable"], &wifi()["HTTPSEnable"]), (&json!(1), &json!(0)), "only what still points at the recorded port");
                    restarted.state().borrow().clone()
                }
            };
            assert!(off(&fixture.store.dict("eth")), "{retry}");
            assert_eq!(fixture.record(), None, "{retry}");
            assert_eq!(state, SettingState::default(), "{retry}");
        }
    }

    #[test]
    fn a_new_round_after_a_failed_clear_is_cleared_again_even_if_its_write_failed() {
        let fixture = Fixture::new(two_services());
        fixture.running(1, 2080);
        fixture.store.writes_to_fail.store(1, Ordering::SeqCst);
        fixture.reconcile(CoreState::Running, 1, 2080, false, 2);
        assert_eq!(fixture.state(), clear_failed(NOT_COMMITTED));
        fixture.store.writes_saved_then_failing.store(1, Ordering::SeqCst);
        fixture.reconcile(CoreState::Running, 1, 2080, true, 3);
        assert_eq!(fixture.state(), apply_failed(NOT_APPLIED), "the new round replaces the failed clear");
        fixture.reconcile(CoreState::Running, 1, 2080, false, 4);
        assert!(off(&fixture.store.dict("eth")) && off(&fixture.store.dict("wifi")));
        assert_eq!(fixture.record(), None);
        assert_eq!(fixture.state(), SettingState::default());
    }

    #[test]
    fn a_clear_saved_but_not_applied_is_written_again_by_the_next_stop() {
        let fixture = Fixture::new(two_services());
        fixture.running(1, 2080);
        fixture.store.writes_saved_then_failing.store(1, Ordering::SeqCst);
        let mut hooks = fixture.setting.hooks();
        assert_eq!(hooks.core_going_down(DownReason::Stop, 1).len(), 1);
        assert!(off(&fixture.store.dict("eth")) && off(&fixture.store.dict("wifi")));
        let writes = fixture.store.writes();
        assert!(hooks.core_going_down(DownReason::Stop, 1).is_empty());
        assert_eq!(fixture.store.writes(), writes + 1, "written although nothing differs");
        assert_eq!(fixture.record(), None);
        assert_eq!(fixture.state(), SettingState::default());
        assert!(hooks.core_going_down(DownReason::Stop, 1).is_empty());
        assert_eq!(fixture.store.writes(), writes + 1, "nothing left after a clear succeeds");
    }

    #[test]
    fn a_port_record_left_after_a_successful_clear_fails_nothing() {
        let fixture = Fixture::new(two_services());
        fixture.running(1, 2080);
        std::fs::remove_file(&fixture.record).unwrap();
        std::fs::create_dir(&fixture.record).unwrap();
        let mut hooks = fixture.setting.hooks();
        assert!(hooks.core_going_down(DownReason::Stop, 1).is_empty());
        assert!(fixture.record.exists());
        assert_eq!(fixture.state(), SettingState::default());
        let writes = fixture.store.writes();
        fixture.store.set("wifi", "HTTPEnable", json!(1));
        assert!(hooks.core_going_down(DownReason::Stop, 1).is_empty());
        assert_eq!(fixture.store.writes(), writes, "a proxy set later by another program is left alone");
    }

    #[test]
    fn an_unreadable_port_record_changes_neither_the_settings_nor_the_state() {
        let fixture = Fixture::new(two_services());
        fixture.setting.clean_leftover();
        assert_eq!(fixture.store.writes(), 0, "no record, nothing to clean");
        std::fs::write(&fixture.record, b"{").unwrap();
        fixture.setting.clean_leftover();
        assert_eq!(fixture.store.writes(), 0);
        assert!(fixture.record.exists());
        assert_eq!(fixture.state(), SettingState::default());
        let uninstall = clean_leftover::<Proxies>(&mut fixture.store.clone(), &JsonFile::new(&fixture.record));
        assert!(matches!(uninstall, Err(LeftoverError::Record(_))));
    }

    #[test]
    fn a_leftover_that_cannot_be_cleaned_is_reported_until_dismissed_or_overwritten() {
        let left = |fixture: &Fixture| {
            fixture.running(1, 2080);
            fixture.store.writes_to_fail.store(1, Ordering::SeqCst);
            let restarted = fixture.restarted();
            restarted.clean_leftover();
            assert_eq!(fixture.record(), Some(PortRecord { port: 2080 }));
            restarted
        };
        let status = |state, invocation_id, system_proxy| {
            let mut status = status(state, invocation_id, Some(2081));
            status.system_proxy = system_proxy;
            CoreStatus::of(&status)
        };
        let reported = SettingState { leftover_cleanup_error: Some(NOT_COMMITTED.into()), ..Default::default() };

        let fixture = Fixture::new(two_services());
        let restarted = left(&fixture);
        restarted.reconcile(&status(CoreState::Stopped, 0, false));
        restarted.reconcile(&status(CoreState::Running, 1, false));
        assert!(restarted.hooks().core_going_down(DownReason::Stop, 1).is_empty());
        assert_eq!(*restarted.state().borrow(), reported, "a stop with nothing written leaves it");
        restarted.dismiss_leftover_error();
        assert_eq!(*restarted.state().borrow(), SettingState::default());

        let fixture = Fixture::new(two_services());
        let restarted = left(&fixture);
        fixture.store.writes_to_fail.store(1, Ordering::SeqCst);
        restarted.reconcile(&status(CoreState::Running, 2, true));
        assert_eq!(*restarted.state().borrow(), SettingState { apply_error: Some(NOT_COMMITTED.into()), ..reported.clone() }, "a failed write leaves it");
        restarted.reconcile(&status(CoreState::Running, 3, true));
        assert_eq!(*restarted.state().borrow(), applied(&["eth", "wifi"]));
    }

    #[test]
    fn a_round_that_cannot_read_the_settings_keeps_the_leftover_record() {
        let fixture = Fixture::new(two_services());
        fixture.running(1, 2080);
        fixture.store.reads_to_fail.store(2, Ordering::SeqCst);
        let restarted = Fixture { setting: fixture.restarted(), ..fixture };
        restarted.setting.clean_leftover();
        restarted.running(1, 2081);
        assert!(restarted.state().apply_error.is_some() && restarted.state().leftover_cleanup_error.is_some());
        restarted.reconcile(CoreState::Stopped, 1, 2081, true, 1);
        assert_eq!(restarted.record(), Some(PortRecord { port: 2080 }));

        restarted.restarted().clean_leftover();
        assert!(off(&restarted.store.dict("eth")) && off(&restarted.store.dict("wifi")));
        assert_eq!(restarted.record(), None);
    }

    #[test]
    fn a_port_record_that_cannot_be_saved_fails_the_round_before_touching_the_settings() {
        let fixture = Fixture::new(two_services());
        std::fs::create_dir(&fixture.record).unwrap();
        let before = fixture.store.services.lock().unwrap().clone();
        fixture.running(1, 2080);
        assert!(fixture.state().apply_error.unwrap().starts_with("saving the port record"));
        fixture.reconcile(CoreState::Stopped, 1, 2080, true, 1);
        assert_eq!(*fixture.store.services.lock().unwrap(), before);
        assert_eq!(fixture.state(), SettingState::default());
    }
}
