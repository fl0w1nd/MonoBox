//! The user-session system proxy, following helperd's core status.

use helper_api::proto;
use lifecycle::events::{self, Event, EventLog};
use lifecycle::service_settings::{JournalStore, SettingsStore};
use lifecycle::supervisor::CoreState;
use lifecycle::system_setting::{CoreStatus, RECONCILE_INTERVAL, SystemSettingsController};
use lifecycle::wininet::{ProxySpec, WinInet};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};

use crate::Error;
use crate::helper::Connection;

#[cfg(windows)]
mod windows;

/// How often the restore of what a previous run left is tried again until it succeeds.
const RESTORE_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

pub(crate) struct LocalProxy {
    /// The end asked for: with the final restore (`true`) or without.
    shutdown: watch::Sender<Option<bool>>,
    finished: watch::Receiver<Option<Result<(), Error>>>,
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

    /// One task owns every write to the system proxy, in order: the restore of what a previous run
    /// left, tried every second until it succeeds or helperd is first seen connected; reconciling
    /// with each status helperd publishes, and every [`RECONCILE_INTERVAL`] to cover new services,
    /// nothing while not connected; and the final restore, only on [`LocalProxy::restore`]. On
    /// [`LocalProxy::leave`], once dropped, or once the connection ends, nothing more is written
    /// and the system proxy stays as it is. Either way `setting`'s problems are recorded in
    /// `record` until the end, then it is closed.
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
        let (shutdown, mut stopping) = watch::channel(None);
        let (finished_tx, finished) = watch::channel(None);
        let recorded = record.clone();
        runtime.spawn(async move {
            let recording = events::follow_system_proxy(recorded.clone(), setting.state());
            let states = setting.state();
            let publish = || {
                let current = Some(proxy_state(&states.borrow()));
                state.send_if_modified(|published| {
                    let changed = *published != current;
                    *published = current;
                    changed
                });
            };
            let requested = 'run: {
                if let Some(requested) = ended(&stopping, &connection) {
                    break 'run requested;
                }
                let mut restore_pending = setting.restore().is_some();
                let mut retry = tokio::time::interval_at(Instant::now() + RESTORE_RETRY, RESTORE_RETRY);
                retry.set_missed_tick_behavior(MissedTickBehavior::Delay);
                let mut cover = tokio::time::interval_at(Instant::now() + RECONCILE_INTERVAL, RECONCILE_INTERVAL);
                cover.set_missed_tick_behavior(MissedTickBehavior::Delay);
                let (mut seen_connected, mut retry_due) = (false, false);
                loop {
                    if let Some(requested) = ended(&stopping, &connection) {
                        break 'run requested;
                    }
                    let (connected, status) = {
                        let current = connection.borrow_and_update();
                        (matches!(*current, Connection::Connected { .. }), core_status(&current))
                    };
                    seen_connected |= connected;
                    if let Some(status) = status {
                        setting.reconcile(&status);
                    }
                    if retry_due {
                        retry_due = false;
                        if restore_pending && !seen_connected {
                            restore_pending = setting.restore().is_some();
                        }
                    }
                    publish();
                    // Each branch only wakes the loop; its top acts on the latest connection, after
                    // checking that the task has not ended.
                    tokio::select! {
                        biased;
                        _ = stopping.changed() => {}
                        _ = retry.tick(), if restore_pending && !seen_connected => retry_due = true,
                        _ = connection.changed() => {}
                        _ = cover.tick() => {}
                    }
                }
            };
            recording.abort();
            let _ = recording.await;
            let result = if requested { setting.restore().map_or(Ok(()), |error| Err(Error::other(error))) } else { Ok(()) };
            // A failure of the final restore outlives this process.
            events::record_system_proxy(&recorded, &setting.state().borrow());
            recorded.close();
            publish();
            // Answers `restore` and `leave`; with neither asked, no one waits.
            if stopping.borrow().is_some() {
                finished_tx.send_replace(Some(result));
            }
        });
        Self { shutdown, finished, record }
    }

    /// The ended events of the system proxy this process manages.
    pub(crate) fn events(&self) -> watch::Receiver<Vec<Event>> {
        self.record.subscribe()
    }

    /// Stops reconciliation before restoring, so a queued status cannot apply the proxy again.
    pub(crate) fn restore(&self) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.end(true)
    }

    /// Stops reconciliation and leaves the system proxy as it is; resolves once the events are
    /// recorded.
    pub(crate) fn leave(&self) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.end(false)
    }

    fn end(&self, restore: bool) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        let shutdown = self.shutdown.clone();
        let mut finished = self.finished.clone();
        async move {
            // The first end asked for is the one taken.
            shutdown.send_if_modified(|end| end.is_none() && end.insert(restore) == &restore);
            finished.wait_for(|result| result.is_some()).await.map_err(|_| Error::other("the system proxy task has ended"))?.as_ref().unwrap().clone()
        }
    }
}

/// Whether the task ends, and with the final restore: as [`LocalProxy::restore`] or
/// [`LocalProxy::leave`] asked; without it once [`LocalProxy`] is dropped or the connection ends.
fn ended(stopping: &watch::Receiver<Option<bool>>, connection: &watch::Receiver<Connection>) -> Option<bool> {
    if let Some(restore) = *stopping.borrow() {
        return Some(restore);
    }
    (stopping.has_changed().is_err() || connection.has_changed().is_err()).then_some(false)
}

fn proxy_state(state: &lifecycle::system_setting::SettingState) -> proto::SystemProxyState {
    proto::SystemProxyState { applied: state.applied.clone(), error: state.error.clone().unwrap_or_default(), overwritten: state.overwritten.clone(), settled: state.settled }
}

/// What reconciling reads from helperd's status; `None` while it is unknown: not connected, or
/// with overrides that are not valid.
fn core_status(connection: &Connection) -> Option<CoreStatus> {
    let Connection::Connected { status, .. } = connection else {
        return None;
    };
    let overrides = match status.overrides.clone().map(TryInto::try_into).transpose() {
        Ok(overrides) => overrides,
        Err(error) => {
            tracing::warn!(%error, "invalid overrides in the helper status");
            return None;
        }
    };
    let state = match status.state() {
        proto::CoreState::Stopped => CoreState::Stopped,
        proto::CoreState::CheckingConfig => CoreState::CheckingConfig,
        proto::CoreState::Starting => CoreState::Starting,
        proto::CoreState::Running => CoreState::Running,
        proto::CoreState::Replacing => CoreState::Replacing,
        proto::CoreState::Stopping => CoreState::Stopping,
        proto::CoreState::Failed => CoreState::Failed,
    };
    Some(CoreStatus {
        state,
        invocation_id: status.invocation_id,
        switch_request_count: status.switch_request_count,
        system_proxy: status.desired_switches.unwrap_or_default().system_proxy,
        overrides,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use lifecycle::service_settings::{Controller, Dict, NetworkService, StoreError};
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
    fn copies_what_reconciling_reads_in_each_core_state() {
        for (source, expected) in [
            (proto::CoreState::Stopped, CoreState::Stopped),
            (proto::CoreState::CheckingConfig, CoreState::CheckingConfig),
            (proto::CoreState::Starting, CoreState::Starting),
            (proto::CoreState::Running, CoreState::Running),
            (proto::CoreState::Replacing, CoreState::Replacing),
            (proto::CoreState::Stopping, CoreState::Stopping),
            (proto::CoreState::Failed, CoreState::Failed),
        ] {
            let status = core_status(&connected(source, 7)).unwrap();
            assert_eq!((status.state, status.invocation_id, status.switch_request_count, status.system_proxy), (expected, 7, 9, true));
            assert_eq!(status.overrides.map(|o| o.proxy_port), Some(2080));
        }
    }

    #[test]
    fn unknown_while_not_connected_or_with_invalid_overrides() {
        for connection in [Connection::Connecting, Connection::EndpointMissing, Connection::Unreachable("断开".into())] {
            assert_eq!(core_status(&connection), None);
        }
        for invalid in 0..2 {
            let Connection::Connected { mut status, version } = connected(proto::CoreState::Running, 8) else { unreachable!() };
            let overrides = status.overrides.as_mut().unwrap();
            match invalid {
                0 => overrides.proxy_port = 65_536,
                _ => overrides.tun.as_mut().unwrap().address = vec!["invalid".into()],
            }
            assert_eq!(core_status(&Connection::Connected { status, version }), None);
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

    /// Fails writes while `failing`; counts reads.
    #[derive(Clone)]
    struct FailingStore {
        store: Store,
        failing: Arc<std::sync::atomic::AtomicBool>,
        reads: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl FailingStore {
        fn new(store: &Store) -> Self {
            Self { store: store.clone(), failing: Arc::new(true.into()), reads: Default::default() }
        }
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
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 1, "server": "", "bypass": "intranet"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)).enable(&ProxySpec { port: 2080 }).unwrap();
        let failing_store = FailingStore::new(&store);
        let (failing, reads) = (failing_store.failing.clone(), failing_store.reads.clone());
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(failing_store, JsonFile::new(&path)));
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

    #[tokio::test(start_paused = true)]
    async fn startup_restore_ends_once_helperd_is_seen_connected() {
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let store = Store(Arc::new(Mutex::new(json!({"flags": 1}).as_object().unwrap().clone())));
        Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)).enable(&ProxySpec { port: 2080 }).unwrap();
        let failing = FailingStore::new(&store);
        let reads = failing.reads.clone();
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(failing, JsonFile::new(&path)));
        let (connection_tx, connection) = watch::channel(Connection::Unreachable("断开".into()));
        let (state_tx, mut state) = watch::channel(None);
        let _local = LocalProxy::start(&Handle::current(), setting, EventLog::open(dir.path().join("events.json"), None), connection, state_tx);
        state.wait_for(|s| s.as_ref().is_some_and(|s| !s.error.is_empty())).await.unwrap();
        let first = reads.load(Ordering::SeqCst);
        // Statuses arriving faster than the retry do not hold it off.
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            connection_tx.send_replace(Connection::Unreachable("断开".into()));
        }
        assert!(reads.load(Ordering::SeqCst) > first, "retried while helperd is unknown");
        connection_tx.send_replace(connected(proto::CoreState::Stopped, 1));
        tokio::time::sleep(Duration::from_millis(100)).await;
        connection_tx.send_replace(Connection::Unreachable("断开".into()));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let after = reads.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(reads.load(Ordering::SeqCst), after, "the status decides once helperd was connected");
        assert!(path.exists());
    }

    /// Ends without writing on `leave`, once `LocalProxy` is dropped, or once the connection is
    /// dropped, even with a status still unread; the events are closed each time.
    #[tokio::test]
    async fn ended_without_restore_leaves_the_proxy() {
        for end in ["leave", "drop", "disconnect"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("proxy-journal.json");
            let store = Store(Arc::new(Mutex::new(Dict::new())));
            let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)));
            let (connection_tx, connection) = watch::channel(connected(proto::CoreState::Running, 1));
            let (state_tx, mut state) = watch::channel(None);
            let events = dir.path().join("events.json");
            let local = LocalProxy::start(&Handle::current(), setting, EventLog::open(events.clone(), None), connection, state_tx);
            settled(&mut state, true).await;
            let Connection::Connected { mut status, version } = connected(proto::CoreState::Running, 2) else { unreachable!() };
            status.overrides.as_mut().unwrap().proxy_port = 3080;
            connection_tx.send_replace(Connection::Connected { status, version });
            match end {
                "leave" => local.leave().await.unwrap(),
                "drop" => {
                    drop(local);
                    tokio::time::timeout(Duration::from_secs(2), connection_tx.closed()).await.unwrap();
                }
                _ => {
                    drop(connection_tx);
                    tokio::time::timeout(Duration::from_secs(2), async { while state.changed().await.is_ok() {} }).await.unwrap();
                    assert!(local.restore().await.is_err(), "no final restore once the task ended");
                }
            }
            assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080", "{end}");
            assert!(path.exists(), "{end}");
            let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&events).unwrap()).unwrap();
            assert_eq!(saved["clean_shutdown"], true, "{end}");
        }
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
    async fn startup_and_a_disconnect_keep_foreign_marks_until_a_known_switch_off() {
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
        // Not connected: the status is unknown and nothing is written or restored.
        connection_tx.send_replace(Connection::Unreachable("断开".into()));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(state.borrow().as_ref().unwrap().overwritten, ["局域网"]);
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
    async fn local_proxy_recovers_startup_stop_and_shutdown_and_waits_out_a_disconnect() {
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

        for stopped in [connected(proto::CoreState::Failed, 1), connected(proto::CoreState::Stopped, 1)] {
            connection_tx.send_replace(connected(proto::CoreState::Running, 1));
            settled(&mut state, true).await;
            assert_eq!(state.borrow().as_ref().unwrap().applied, ["局域网"]);
            assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");
            connection_tx.send_replace(stopped);
            settled(&mut state, false).await;
            assert_eq!(*store.0.lock().unwrap(), original);
            assert!(!path.exists());
        }

        // A disconnect leaves the proxy in place; the status after it decides.
        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        settled(&mut state, true).await;
        connection_tx.send_replace(Connection::Unreachable("断开".into()));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");
        assert!(state.borrow().as_ref().unwrap().settled);
        connection_tx.send_replace(connected(proto::CoreState::Stopped, 1));
        settled(&mut state, false).await;
        assert_eq!(*store.0.lock().unwrap(), original);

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
