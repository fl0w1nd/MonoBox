//! The user-session system proxy, following helperd's core status.

use helper_api::proto;
use lifecycle::events::{self, Event, EventLog};
use lifecycle::service_settings::{JournalStore, SettingsStore};
use lifecycle::supervisor::{CoreState, Status, Switches};
use lifecycle::system_setting::SystemSettingsController;
use lifecycle::wininet::{ProxySpec, WinInet};
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::helper::Connection;

#[cfg(windows)]
mod windows;

pub(crate) struct LocalProxy {
    shutdown: watch::Sender<bool>,
    finished: watch::Receiver<Option<Result<(), String>>>,
    /// Problems of the system proxy this process manages.
    record: EventLog,
}

impl LocalProxy {
    #[cfg(windows)]
    pub(crate) fn spawn(runtime: &Handle, connection: watch::Receiver<Connection>, state: watch::Sender<Option<proto::SystemProxyState>>) -> Self {
        use lifecycle::service_settings::Controller;
        use lifecycle::state_file::JsonFile;

        let dir = crate::paths::data_dir();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            tracing::error!(%error, "creating system proxy journal directory failed");
        }
        let setting = SystemSettingsController::new(Controller::new(windows::WinInetStore, JsonFile::new(dir.join("proxy-journal.json"))));
        Self::start(runtime, setting, EventLog::open(dir.join("events.json"), None), connection, state)
    }

    /// Records `setting`'s problems in `record` until the final restore, then closes it.
    fn start<S, J>(
        runtime: &Handle,
        setting: SystemSettingsController<WinInet, S, J>,
        record: EventLog,
        mut connection: watch::Receiver<Connection>,
        state: watch::Sender<Option<proto::SystemProxyState>>,
    ) -> Self
    where
        S: SettingsStore + Send + 'static,
        J: JournalStore<ProxySpec> + Send + 'static,
    {
        let (shutdown, mut stopping) = watch::channel(false);
        let (finished_tx, finished) = watch::channel(None);
        let recorded = record.clone();
        runtime.spawn(async move {
            let recording = events::follow_system_proxy(recorded.clone(), setting.state());
            let mut restore_failed = setting.restore().is_some();
            let mut states = setting.state();
            state.send_replace(Some(proxy_state(&states.borrow_and_update())));
            let initial = loop {
                if let Some(current) = reconcile_status(&connection.borrow_and_update()) {
                    break Some(current);
                }
                tokio::select! {
                    biased;
                    _ = stopping.wait_for(|stop| *stop) => break None,
                    changed = connection.changed() => {
                        if changed.is_err() { break None; }
                    },
                    _ = tokio::time::sleep(std::time::Duration::from_secs(1)), if restore_failed => {
                        restore_failed = setting.restore().is_some();
                        state.send_replace(Some(proxy_state(&states.borrow_and_update())));
                    },
                }
            };
            if let Some(initial) = initial {
                let (status_tx, status) = watch::channel(initial);
                let reconcile = setting.spawn(status);
                loop {
                    state.send_replace(Some(proxy_state(&states.borrow_and_update())));
                    tokio::select! {
                        biased;
                        _ = stopping.wait_for(|stop| *stop) => break,
                        changed = connection.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            update_status(&status_tx, &connection.borrow_and_update());
                        }
                        changed = states.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        },
                    }
                }
                reconcile.abort();
                let _ = reconcile.await;
            }
            recording.abort();
            let _ = recording.await;
            let result = setting.restore().map_or(Ok(()), Err);
            // A failure of the final restore outlives this process.
            events::record_system_proxy(&recorded, &setting.state().borrow());
            recorded.close();
            state.send_replace(Some(proxy_state(&setting.state().borrow())));
            finished_tx.send_replace(Some(result));
        });
        Self { shutdown, finished, record }
    }

    /// The ended events of the system proxy this process manages.
    pub(crate) fn events(&self) -> watch::Receiver<Vec<Event>> {
        self.record.subscribe()
    }

    /// Stops reconciliation before restoring, so a queued status cannot apply the proxy again.
    pub(crate) fn restore(&self) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let shutdown = self.shutdown.clone();
        let mut finished = self.finished.clone();
        async move {
            shutdown.send_replace(true);
            finished.wait_for(|result| result.is_some()).await.map_err(|_| "系统代理恢复任务已结束".to_owned())?.as_ref().unwrap().clone()
        }
    }
}

fn proxy_state(state: &lifecycle::system_setting::SettingState) -> proto::SystemProxyState {
    proto::SystemProxyState { applied: state.applied.clone(), error: state.error.clone().unwrap_or_default(), overwritten: state.overwritten.clone(), settled: state.settled }
}

/// Updates connected status and preserves the last known intent across disconnects.
fn update_status(status: &watch::Sender<Status>, connection: &Connection) {
    match reconcile_status(connection) {
        Some(current) => { status.send_replace(current); }
        None => status.send_modify(|current| current.state = CoreState::Stopped),
    }
}

/// Copies connected status; a disconnect leaves the last known intent in the status watch.
fn reconcile_status(connection: &Connection) -> Option<Status> {
    let mut status = Status {
        state: CoreState::Stopped,
        desired_switches: Switches::OFF,
        invocation_id: 0,
        switch_request_count: 0,
        overrides: None,
        endpoint: None,
        core_version: None,
        pid: None,
        tun: None,
        last_exit: None,
        last_error: None,
        exited_unexpectedly: false,
    };
    let Connection::Connected { status: source, .. } = connection else {
        return None;
    };
    status.state = match source.state() {
        proto::CoreState::Stopped => CoreState::Stopped,
        proto::CoreState::CheckingConfig => CoreState::CheckingConfig,
        proto::CoreState::Starting => CoreState::Starting,
        proto::CoreState::Running => CoreState::Running,
        proto::CoreState::Replacing => CoreState::Replacing,
        proto::CoreState::Stopping => CoreState::Stopping,
        proto::CoreState::Failed => CoreState::Failed,
    };
    status.invocation_id = source.invocation_id;
    status.switch_request_count = source.switch_request_count;
    let desired_switches = source.desired_switches.unwrap_or_default();
    status.desired_switches = Switches { enable_system_proxy: desired_switches.system_proxy, enable_tun_mode: desired_switches.tun };
    status.overrides = match source.overrides.clone().map(TryInto::try_into).transpose() {
        Ok(overrides) => overrides,
        Err(error) => {
            tracing::warn!(%error, "invalid helper overrides; preserving the last known proxy intent");
            return None;
        }
    };

    Some(status)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use lifecycle::service_settings::{Controller, Dict, NetworkService, Setting, StoreError};
    use lifecycle::state_file::JsonFile;
    use serde_json::json;

    use super::*;

    fn connected(state: proto::CoreState, invocation_id: u64) -> Connection {
        Connection::Connected {
            version: "1".into(),
            status: Box::new(proto::Status {
                state: state.into(),
                invocation_id,
                switch_request_count: 9,
                desired_switches: Some(proto::Switches { system_proxy: true, tun: true }),
                overrides: Some(proto::Overrides::from(&singbox_config::Overrides { proxy_port: 2080, ..Default::default() })),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn status_copies_reconciliation_fields_and_preserves_each_core_state() {
        for (source, expected) in [
            (proto::CoreState::Stopped, CoreState::Stopped),
            (proto::CoreState::CheckingConfig, CoreState::CheckingConfig),
            (proto::CoreState::Starting, CoreState::Starting),
            (proto::CoreState::Running, CoreState::Running),
            (proto::CoreState::Replacing, CoreState::Replacing),
            (proto::CoreState::Stopping, CoreState::Stopping),
            (proto::CoreState::Failed, CoreState::Failed),
        ] {
            let status = reconcile_status(&connected(source, 7)).unwrap();
            assert_eq!(status.state, expected);
            assert_eq!((status.invocation_id, status.switch_request_count), (7, 9));
            assert_eq!(status.desired_switches, Switches { enable_system_proxy: true, enable_tun_mode: true });
            assert_eq!(WinInet::desired_settings(&status), Some(ProxySpec { port: 2080 }));
        }
        for connection in [Connection::Connecting, Connection::EndpointMissing, Connection::Unreachable("断开".into())] {
            assert!(reconcile_status(&connection).is_none());
        }
        let Connection::Connected { mut status, version } = connected(proto::CoreState::Running, 1) else { unreachable!() };
        status.desired_switches = None;
        status.overrides = None;
        assert_eq!(WinInet::desired_settings(&reconcile_status(&Connection::Connected { status, version }).unwrap()), None);
    }

    #[test]
    fn disconnect_keeps_last_known_switches_overrides_and_invocation_id() {
        let previous = reconcile_status(&connected(proto::CoreState::Running, 7)).unwrap();
        let (status, current) = watch::channel(previous.clone());
        update_status(&status, &Connection::Unreachable("断开".into()));
        let current = current.borrow();
        assert_eq!(current.state, CoreState::Stopped);
        assert_eq!(current.desired_switches, previous.desired_switches);
        assert_eq!(current.overrides, previous.overrides);
        assert_eq!(current.invocation_id, previous.invocation_id);
    }

    #[test]
    fn invalid_overrides_preserve_the_last_known_intent_as_stopped() {
        let previous = reconcile_status(&connected(proto::CoreState::Running, 7)).unwrap();
        for invalid in 0..3 {
            let Connection::Connected {
                mut status,
                version,
            } = connected(proto::CoreState::Running, 8)
            else {
                unreachable!()
            };
            let overrides = status.overrides.as_mut().unwrap();
            match invalid {
                0 => overrides.proxy_port = 65_536,
                1 => overrides.api_port = 65_536,
                _ => overrides.tun.as_mut().unwrap().address = vec!["invalid".into()],
            }
            let connection = Connection::Connected { status, version };
            assert!(reconcile_status(&connection).is_none());
            let (status, current) = watch::channel(previous.clone());
            update_status(&status, &connection);
            let mut expected = previous.clone();
            expected.state = CoreState::Stopped;
            assert_eq!(*current.borrow(), expected);
        }
    }

    #[derive(Clone)]
    struct Store(Arc<Mutex<Dict>>);

    impl SettingsStore for Store {
        fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
            Ok(vec![NetworkService { id: String::new(), name: "局域网".into() }])
        }
        fn read(&self, _: &str, _: &str) -> Result<Option<Dict>, StoreError> {
            Ok(Some(self.0.lock().unwrap().clone()))
        }
        fn write(&mut self, _: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
            for (_, dict) in changes {
                *self.0.lock().unwrap() = dict.clone();
            }
            Ok(())
        }
    }

    struct FailingStore {
        store: Store,
        failing: Arc<std::sync::atomic::AtomicBool>,
        reads: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl SettingsStore for FailingStore {
        fn services(&self) -> Result<Vec<NetworkService>, StoreError> { self.store.services() }
        fn read(&self, id: &str, key: &str) -> Result<Option<Dict>, StoreError> {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.store.read(id, key)
        }
        fn write(&mut self, id: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
            if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("temporary WinINet failure".into());
            }
            self.store.write(id, changes)
        }
    }

    #[tokio::test]
    async fn startup_restore_retries_without_a_helper_connection_and_stops_after_success() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 1, "server": "", "bypass": "intranet"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)).enable(&ProxySpec { port: 2080 }).unwrap();
        let failing = Arc::new(AtomicBool::new(true));
        let reads = Arc::new(AtomicUsize::new(0));
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(FailingStore { store: store.clone(), failing: failing.clone(), reads: reads.clone() }, JsonFile::new(&path)));
        let (_connection_tx, connection) = watch::channel(Connection::Unreachable("断开".into()));
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, EventLog::open(dir.path().join("events.json"), None), connection, state_tx);
        tokio::time::timeout(Duration::from_secs(2), state.wait_for(|s| s.as_ref().is_some_and(|s| !s.error.is_empty()))).await.unwrap().unwrap();
        assert!(path.exists());
        failing.store(false, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(3), state.wait_for(|s| s.as_ref().is_some_and(|s| !s.settled && s.error.is_empty()))).await.unwrap().unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        let restored_reads = reads.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(reads.load(Ordering::SeqCst), restored_reads);
        local.restore().await.unwrap();
        assert!(local.events().borrow().is_empty(), "a failure that cleared within its grace");
    }

    async fn settled(state: &mut watch::Receiver<Option<proto::SystemProxyState>>, expected: bool) {
        let current = tokio::time::timeout(Duration::from_secs(2), state.wait_for(|s| s.as_ref().is_some_and(|s| s.settled == expected))).await.unwrap().unwrap();
        assert!(current.as_ref().unwrap().error.is_empty());
    }

    #[tokio::test]
    async fn initial_invalid_overrides_wait_for_a_valid_status() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(Arc::new(Mutex::new(Dict::new())));
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(
            store.clone(),
            JsonFile::new(dir.path().join("proxy-journal.json")),
        ));
        let Connection::Connected {
            mut status,
            version,
        } = connected(proto::CoreState::Running, 1)
        else {
            unreachable!()
        };
        status.overrides.as_mut().unwrap().proxy_port = 65_536;
        let (connection_tx, connection) = watch::channel(Connection::Connected { status, version });
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, EventLog::open(dir.path().join("events.json"), None), connection, state_tx);
        settled(&mut state, false).await;
        assert!(store.0.lock().unwrap().is_empty());
        connection_tx.send_replace(connected(proto::CoreState::Running, 2));
        settled(&mut state, true).await;
        assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");
        local.restore().await.unwrap();
    }

    #[tokio::test]
    async fn startup_and_disconnect_keep_foreign_marks_until_a_known_switch_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 1, "server": "", "bypass": "intranet"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        let mut controller = Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path));
        controller.enable(&ProxySpec { port: 2080 }).unwrap();
        store.0.lock().unwrap().insert("server".into(), json!("other:80"));
        controller.reconcile(&ProxySpec { port: 2080 }).unwrap();
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)));
        let (connection_tx, connection) = watch::channel(Connection::Connecting);
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, EventLog::open(dir.path().join("events.json"), None), connection, state_tx);
        settled(&mut state, false).await;
        let journal = JsonFile::<lifecycle::service_settings::Journal<ProxySpec>>::new(&path);
        assert!(journal.load().unwrap().unwrap().entries[0].overwritten);
        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        settled(&mut state, true).await;
        assert_eq!(state.borrow().as_ref().unwrap().overwritten, ["局域网"]);
        connection_tx.send_replace(Connection::Unreachable("断开".into()));
        settled(&mut state, false).await;
        assert!(state.borrow().as_ref().unwrap().overwritten.is_empty());
        assert!(journal.load().unwrap().unwrap().entries[0].overwritten);
        assert_eq!(store.0.lock().unwrap()["server"], "other:80");
        let Connection::Connected { mut status, version } = connected(proto::CoreState::Failed, 1) else {
            unreachable!()
        };
        status.desired_switches.as_mut().unwrap().system_proxy = false;
        connection_tx.send_replace(Connection::Connected { status, version });
        tokio::time::timeout(Duration::from_secs(2), state.wait_for(|_| {
            !journal.load().unwrap().unwrap().entries[0].overwritten
        })).await.unwrap().unwrap();
        assert!(!journal.load().unwrap().unwrap().entries[0].overwritten);
        assert_eq!(journal.load().unwrap().unwrap().entries[0].original, original);
        local.restore().await.unwrap();
    }

    #[tokio::test]
    async fn local_proxy_recovers_startup_disconnect_stop_and_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 9, "server": "old:80", "bypass": "intranet", "autoconfig_url": "https://proxy/pac"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        let mut stale = Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path));
        stale.enable(&ProxySpec { port: 1111 }).unwrap();
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)));
        let (connection_tx, connection) = watch::channel(Connection::Connecting);
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, EventLog::open(dir.path().join("events.json"), None), connection, state_tx);
        settled(&mut state, false).await;
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());

        for stopped in [
            connected(proto::CoreState::Failed, 1),
            connected(proto::CoreState::Stopped, 1),
            Connection::Unreachable("断开".into()),
        ] {
            connection_tx.send_replace(connected(proto::CoreState::Running, 1));
            settled(&mut state, true).await;
            assert_eq!(state.borrow().as_ref().unwrap().applied, ["局域网"]);
            assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");
            connection_tx.send_replace(stopped);
            settled(&mut state, false).await;
            assert_eq!(*store.0.lock().unwrap(), original);
            assert!(!path.exists());
        }

        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        settled(&mut state, true).await;
        let Connection::Connected { mut status, version } = connected(proto::CoreState::Running, 1) else { unreachable!() };
        status.desired_switches.as_mut().unwrap().system_proxy = false;
        connection_tx.send_replace(Connection::Connected { status, version });
        settled(&mut state, false).await;
        assert_eq!(*store.0.lock().unwrap(), original);

        connection_tx.send_replace(connected(proto::CoreState::Running, 2));
        settled(&mut state, true).await;
        local.restore().await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        assert!(!state.borrow().as_ref().unwrap().settled);
        assert!(connection_tx.send(connected(proto::CoreState::Running, 3)).is_err());
        local.restore().await.unwrap();
    }
}
