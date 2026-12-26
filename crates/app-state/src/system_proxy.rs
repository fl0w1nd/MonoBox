use helper_api::proto;
use lifecycle::service_settings::SettingsStore;
use lifecycle::supervisor::CoreState;
use lifecycle::system_setting::{CoreStatus, SystemSettingsController};
use lifecycle::wininet::WinInet;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};

use crate::helper::Connection;
use crate::{Error, ErrorKind};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::WinInetStore;

#[derive(Clone)]
pub(crate) struct LocalProxy {
    requests: mpsc::UnboundedSender<(Request, oneshot::Sender<Result<(), Error>>)>,
    wanted: std::sync::Arc<watch::Sender<Wanted>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Wanted {
    on: bool,
    request: u64,
}

enum Request {
    Clear { invocation_id: u64, end: bool },
    DismissLeftoverError,
    Leave,
}

impl LocalProxy {
    #[cfg(windows)]
    pub(crate) fn spawn(runtime: &Handle, connection: watch::Receiver<Connection>, state: watch::Sender<Option<proto::SystemProxyState>>) -> Self {
        use lifecycle::service_settings::{Dict, MemoryStore};
        use lifecycle::state_file::JsonFile;
        use lifecycle::system_setting::PORT_RECORD;
        use lifecycle::wininet::{BYPASS, DIRECT, FLAGS, SERVER};

        let dir = crate::paths::data_dir();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            tracing::error!(%error, "creating the data directory failed");
        }
        let port_record = JsonFile::new(dir.join(PORT_RECORD));
        if crate::paths::sandboxed() {
            let initial = Dict::from_iter([(FLAGS.into(), DIRECT.into()), (SERVER.into(), "".into()), (BYPASS.into(), "".into())]);
            let setting = SystemSettingsController::new(MemoryStore::new("", "局域网", initial), port_record);
            Self::start(runtime, setting, connection, state)
        } else {
            let setting = SystemSettingsController::new(windows::WinInetStore, port_record);
            Self::start(runtime, setting, connection, state)
        }
    }

    fn start<S>(
        runtime: &Handle,
        setting: SystemSettingsController<WinInet, S>,
        mut connection: watch::Receiver<Connection>,
        state: watch::Sender<Option<proto::SystemProxyState>>,
    ) -> Self
    where
        S: SettingsStore + Send + 'static,
    {
        let (requests, mut requested) = mpsc::unbounded_channel();
        let (wanted, mut wanted_rx) = watch::channel(Wanted::default());
        runtime.spawn(async move {
            setting.clean_leftover();
            let states = setting.state();
            let publish = || {
                let current = Some(proxy_state(&states.borrow()));
                state.send_if_modified(|published| {
                    let changed = *published != current;
                    *published = current;
                    changed
                });
            };
            let reply: Option<oneshot::Sender<Result<(), Error>>> = 'run: {
                if connection.has_changed().is_err() {
                    break 'run None;
                }
                let mut stopped: Option<u64> = None;
                loop {
                    if connection.has_changed().is_err() {
                        break 'run None;
                    }
                    let wanted = *wanted_rx.borrow_and_update();
                    let (connected, status) = {
                        let current = connection.borrow_and_update();
                        (matches!(*current, Connection::Connected { .. }), core_status(&current, wanted))
                    };
                    if !connected {
                        stopped = None;
                    }
                    if let Some(mut status) = status {
                        if stopped.is_some_and(|stopped| status.invocation_id <= stopped) {
                            status.state = CoreState::Stopped;
                        }
                        setting.reconcile(&status);
                    }
                    publish();
                    tokio::select! {
                        biased;
                        request = requested.recv() => match request {
                            None => break 'run None,
                            Some((Request::Leave, reply)) => break 'run Some(reply),
                            Some((Request::DismissLeftoverError, reply)) => {
                                setting.dismiss_leftover_error();
                                publish();
                                let _ = reply.send(Ok(()));
                            }
                            Some((Request::Clear { invocation_id, end }, reply)) => {
                                stopped = Some(invocation_id);
                                let error = setting.clear();
                                publish();
                                match error {
                                    None if end => break 'run Some(reply),
                                    None => {
                                        let _ = reply.send(Ok(()));
                                    }
                                    Some(error) => {
                                        let _ = reply.send(Err(Error::new(ErrorKind::SystemProxyCleanupFailed, error)));
                                    }
                                }
                            }
                        },
                        _ = connection.changed() => {}
                        Ok(()) = wanted_rx.changed() => {}
                    }
                }
            };
            publish();
            if let Some(reply) = reply {
                let _ = reply.send(Ok(()));
            }
        });
        Self { requests, wanted: std::sync::Arc::new(wanted) }
    }

    pub(crate) fn set(&self, on: bool) {
        self.wanted.send_if_modified(|wanted| {
            let changed = wanted.on != on;
            if changed {
                wanted.on = on;
                wanted.request += 1;
            }
            changed
        });
    }

    pub(crate) fn clear(&self, invocation_id: u64) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.request(Request::Clear { invocation_id, end: true })
    }

    pub(crate) fn clear_and_follow(&self, invocation_id: u64) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.request(Request::Clear { invocation_id, end: false })
    }

    pub(crate) fn dismiss_leftover_error(&self) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.request(Request::DismissLeftoverError)
    }

    pub(crate) fn leave(&self) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.request(Request::Leave)
    }

    fn request(&self, request: Request) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        let (reply, result) = oneshot::channel();
        let sent = self.requests.send((request, reply)).is_ok();
        async move {
            let ended = || Error::other("the system proxy task has ended");
            if !sent {
                return Err(ended());
            }
            result.await.unwrap_or_else(|_| Err(ended()))
        }
    }
}

fn proxy_state(state: &lifecycle::system_setting::SettingState) -> proto::SystemProxyState {
    proto::SystemProxyState {
        applied: state.applied.clone(),
        apply_error: state.apply_error.clone().unwrap_or_default(),
        clear_error: state.clear_error.clone().unwrap_or_default(),
        leftover_cleanup_error: state.leftover_cleanup_error.clone().unwrap_or_default(),
    }
}

fn core_status(connection: &Connection, wanted: Wanted) -> Option<CoreStatus> {
    let Connection::Connected { status, .. } = connection else {
        return Some(CoreStatus { state: CoreState::Stopped, invocation_id: 0, proxy_request: wanted.request, system_proxy: wanted.on, overrides: None });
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
        proxy_request: wanted.request,
        system_proxy: wanted.on,
        overrides,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use lifecycle::service_settings::{Dict, NetworkService, StoreError};
    use lifecycle::state_file::JsonFile;
    use lifecycle::system_setting::{PORT_RECORD, PortRecord};
    use lifecycle::wininet::{DIRECT, FLAGS, PROXY, SERVER};
    use serde_json::json;

    use super::*;

    fn connected(state: proto::CoreState, invocation_id: u64) -> Connection {
        Connection::Connected {
            status: Box::new(proto::Status {
                state: state.into(),
                invocation_id,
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
            let status = core_status(&connected(source, 7), ON).unwrap();
            assert_eq!((status.state, status.invocation_id, status.proxy_request, status.system_proxy), (expected, 7, 9, true));
            assert_eq!(status.overrides.map(|o| o.proxy_port), Some(2080));
        }
    }

    const ON: Wanted = Wanted { on: true, request: 9 };

    #[test]
    fn stopped_while_not_connected_and_unknown_with_invalid_overrides() {
        for connection in [Connection::Connecting, Connection::EndpointMissing, Connection::Unreachable("断开".into())] {
            let status = core_status(&connection, ON).unwrap();
            assert_eq!((status.state, status.proxy_request, status.system_proxy, status.overrides), (CoreState::Stopped, 9, true, None));
        }
        for invalid in 0..2 {
            let Connection::Connected { mut status } = connected(proto::CoreState::Running, 8) else { unreachable!() };
            let overrides = status.overrides.as_mut().unwrap();
            match invalid {
                0 => overrides.proxy_port = 65_536,
                _ => overrides.tun.as_mut().unwrap().address = vec!["invalid".into()],
            }
            assert_eq!(core_status(&Connection::Connected { status }, ON), None);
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

    #[derive(Clone)]
    struct FailingStore {
        store: Store,
        failing: Arc<AtomicBool>,
        write_attempts: Arc<AtomicUsize>,
    }

    impl FailingStore {
        fn new(store: &Store) -> Self {
            Self { store: store.clone(), failing: Arc::new(false.into()), write_attempts: Default::default() }
        }
    }

    impl SettingsStore for FailingStore {
        fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
            self.store.services()
        }
        fn read(&self, entity: &str, id: &str) -> Result<Option<Dict>, StoreError> {
            self.store.read(entity, id)
        }
        fn write(&mut self, entity: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
            self.write_attempts.fetch_add(1, Ordering::SeqCst);
            if self.failing.load(Ordering::SeqCst) {
                return Err(WRITE_FAILED.into());
            }
            self.store.write(entity, changes)
        }
    }

    fn original() -> Dict {
        json!({"flags": 9, "server": "old:80", "bypass": "intranet", "autoconfig_url": "https://proxy/pac"}).as_object().unwrap().clone()
    }

    fn points_at(store: &Store, port: u16) -> bool {
        let dict = store.0.lock().unwrap();
        dict[FLAGS].as_u64().unwrap() & u64::from(PROXY) != 0 && dict[SERVER] == format!("127.0.0.1:{port}")
    }

    fn direct(store: &Store) -> bool {
        store.0.lock().unwrap()[FLAGS] == DIRECT
    }

    fn record(path: &Path) -> Option<PortRecord> {
        JsonFile::<PortRecord>::new(path).load().unwrap()
    }

    struct Started {
        local: LocalProxy,
        connection: watch::Sender<Connection>,
        state: watch::Receiver<Option<proto::SystemProxyState>>,
    }

    fn start<S: SettingsStore + Send + 'static>(dir: &Path, store: S, connection: Connection) -> Started {
        let setting = SystemSettingsController::new(store, JsonFile::new(dir.join(PORT_RECORD)));
        let (connection_tx, connection) = watch::channel(connection);
        let (state_tx, state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, connection, state_tx);
        Started { local, connection: connection_tx, state }
    }

    fn port_record(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join(PORT_RECORD)
    }

    const WRITE_FAILED: &str = "temporary WinINet failure";

    async fn reaches(state: &mut watch::Receiver<Option<proto::SystemProxyState>>, expected: proto::SystemProxyState) {
        tokio::time::timeout(Duration::from_secs(2), state.wait_for(|s| s.as_ref() == Some(&expected))).await.unwrap().unwrap();
    }

    fn cleared() -> proto::SystemProxyState {
        proto::SystemProxyState::default()
    }

    fn applied() -> proto::SystemProxyState {
        proto::SystemProxyState { applied: vec!["局域网".into()], ..Default::default() }
    }

    fn clear_failed() -> proto::SystemProxyState {
        proto::SystemProxyState { clear_error: WRITE_FAILED.into(), ..Default::default() }
    }

    #[tokio::test]
    async fn startup_cleans_the_leftover_at_the_recorded_port_only() {
        for (server, cleaned) in [("127.0.0.1:2080", true), ("127.0.0.1:3080", false), ("other:80", false)] {
            let dir = tempfile::tempdir().unwrap();
            JsonFile::new(port_record(&dir)).save(&PortRecord { port: 2080 }).unwrap();
            let mut leftover = original();
            leftover.insert(FLAGS.into(), (DIRECT | PROXY).into());
            leftover.insert(SERVER.into(), server.into());
            let store = Store(Arc::new(Mutex::new(leftover.clone())));
            let mut started = start(dir.path(), store.clone(), Connection::Connecting);
            reaches(&mut started.state, cleared()).await;
            assert_eq!(direct(&store), cleaned, "{server}");
            assert_eq!(store.0.lock().unwrap()[SERVER], server);
            assert_eq!(record(&port_record(&dir)), None, "{server}");
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(port_record(&dir), b"{").unwrap();
        let store = Store(Arc::new(Mutex::new(original())));
        let mut started = start(dir.path(), store.clone(), Connection::Connecting);
        reaches(&mut started.state, cleared()).await;
        assert_eq!(*store.0.lock().unwrap(), original());
        assert!(port_record(&dir).exists());
    }

    #[tokio::test]
    async fn a_leftover_that_cannot_be_cleaned_is_reported_until_dismissed() {
        let dir = tempfile::tempdir().unwrap();
        JsonFile::new(port_record(&dir)).save(&PortRecord { port: 2080 }).unwrap();
        let store = Store(Arc::new(Mutex::new(Dict::from_iter([(FLAGS.into(), (DIRECT | PROXY).into()), (SERVER.into(), "127.0.0.1:2080".into())]))));
        let failing_store = FailingStore::new(&store);
        failing_store.failing.store(true, Ordering::SeqCst);
        let mut started = start(dir.path(), failing_store, Connection::Connecting);
        let reported = proto::SystemProxyState { leftover_cleanup_error: WRITE_FAILED.into(), ..Default::default() };
        reaches(&mut started.state, reported.clone()).await;
        for connection in [connected(proto::CoreState::Stopped, 0), connected(proto::CoreState::Running, 1), Connection::Unreachable("断开".into())] {
            started.connection.send_replace(connection);
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(*started.state.borrow(), Some(reported.clone()));
        }
        started.local.dismiss_leftover_error().await.unwrap();
        assert_eq!(*started.state.borrow(), Some(cleared()));
        assert_eq!(record(&port_record(&dir)), Some(PortRecord { port: 2080 }));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_clear_after_a_disconnect_is_reported_not_retried_and_cleaned_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(Arc::new(Mutex::new(original())));
        let failing_store = FailingStore::new(&store);
        let (failing, attempts) = (failing_store.failing.clone(), failing_store.write_attempts.clone());
        let mut started = start(dir.path(), failing_store, connected(proto::CoreState::Running, 1));
        started.local.set(true);
        reaches(&mut started.state, applied()).await;
        failing.store(true, Ordering::SeqCst);
        started.connection.send_replace(Connection::Unreachable("断开".into()));
        reaches(&mut started.state, clear_failed()).await;
        let tried = attempts.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(attempts.load(Ordering::SeqCst), tried, "not retried");
        assert!(points_at(&store, 2080));
        assert_eq!(record(&port_record(&dir)), Some(PortRecord { port: 2080 }));
        started.local.leave().await.unwrap();

        let mut next = start(dir.path(), store.clone(), Connection::Connecting);
        reaches(&mut next.state, cleared()).await;
        assert!(direct(&store));
        assert_eq!(record(&port_record(&dir)), None);
    }

    #[tokio::test]
    async fn a_clear_that_failed_while_stopping_fails_the_quit_and_the_next_quit_clears_whoever_set_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(Arc::new(Mutex::new(original())));
        let failing_store = FailingStore::new(&store);
        let (failing, attempts) = (failing_store.failing.clone(), failing_store.write_attempts.clone());
        let mut started = start(dir.path(), failing_store, connected(proto::CoreState::Running, 1));
        let local = &started.local;
        local.set(true);
        reaches(&mut started.state, applied()).await;
        store.0.lock().unwrap().insert(SERVER.into(), json!("corp:8080"));

        failing.store(true, Ordering::SeqCst);
        started.connection.send_replace(connected(proto::CoreState::Stopping, 1));
        reaches(&mut started.state, clear_failed()).await;
        let tried = attempts.load(Ordering::SeqCst);
        started.connection.send_replace(connected(proto::CoreState::Stopped, 1));
        assert_eq!(local.clear(1).await.unwrap_err().kind(), &ErrorKind::SystemProxyCleanupFailed);
        assert_eq!(attempts.load(Ordering::SeqCst), tried + 1, "retried only by the request");
        assert!(!direct(&store));

        failing.store(false, Ordering::SeqCst);
        local.clear(1).await.unwrap();
        assert!(direct(&store));
        assert_eq!(store.0.lock().unwrap()[SERVER], "corp:8080");
        assert_eq!(record(&port_record(&dir)), None);
        assert_eq!(*started.state.borrow(), Some(cleared()));
        assert!(local.clear(1).await.is_err(), "nothing more once ended");
    }

    #[tokio::test]
    async fn a_disconnect_clears_at_once_and_a_running_core_after_it_is_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(Arc::new(Mutex::new(original())));
        let mut started = start(dir.path(), store.clone(), connected(proto::CoreState::Running, 1));
        started.local.set(true);
        reaches(&mut started.state, applied()).await;
        started.connection.send_replace(Connection::Unreachable("断开".into()));
        reaches(&mut started.state, cleared()).await;
        assert!(direct(&store));
        assert_eq!(record(&port_record(&dir)), None);
        started.connection.send_replace(connected(proto::CoreState::Running, 1));
        reaches(&mut started.state, applied()).await;
        assert!(points_at(&store, 2080));
        assert_eq!(record(&port_record(&dir)), Some(PortRecord { port: 2080 }));
        started.local.clear(1).await.unwrap();
        assert!(direct(&store));
    }

    #[tokio::test]
    async fn ended_without_clearing_leaves_the_proxy_and_the_port_record() {
        for end in ["leave", "drop", "disconnect"] {
            let dir = tempfile::tempdir().unwrap();
            let store = Store(Arc::new(Mutex::new(Dict::new())));
            let Started { local, connection, mut state } = start(dir.path(), store.clone(), connected(proto::CoreState::Running, 1));
            local.set(true);
            reaches(&mut state, applied()).await;
            match end {
                "leave" => local.leave().await.unwrap(),
                "drop" => {
                    drop(local);
                    tokio::time::timeout(Duration::from_secs(2), connection.closed()).await.unwrap();
                }
                _ => {
                    drop(connection);
                    tokio::time::timeout(Duration::from_secs(2), async { while state.changed().await.is_ok() {} }).await.unwrap();
                    assert!(local.clear(1).await.is_err(), "no final clear once the task ended");
                }
            }
            assert!(points_at(&store, 2080), "{end}");
            assert_eq!(record(&port_record(&dir)), Some(PortRecord { port: 2080 }), "{end}");
        }
    }

    #[tokio::test]
    async fn initial_invalid_overrides_wait_for_a_valid_status() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(Arc::new(Mutex::new(Dict::new())));
        let Connection::Connected { mut status } = connected(proto::CoreState::Running, 1) else { unreachable!() };
        status.overrides.as_mut().unwrap().proxy_port = 65_536;
        let mut started = start(dir.path(), store.clone(), Connection::Connected { status });
        started.local.set(true);
        reaches(&mut started.state, cleared()).await;
        assert!(store.0.lock().unwrap().is_empty());
        started.connection.send_replace(connected(proto::CoreState::Running, 2));
        reaches(&mut started.state, applied()).await;
        assert!(points_at(&store, 2080));
        started.local.clear(1).await.unwrap();
    }

    #[tokio::test]
    async fn a_proxy_another_program_changed_is_left_while_running_and_cleared_at_each_end() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(Arc::new(Mutex::new(original())));
        let changed_by_another_program = || {
            store.0.lock().unwrap().insert(SERVER.into(), json!("other:80"));
        };
        let Started { local, connection, mut state } = start(dir.path(), store.clone(), Connection::Connecting);
        reaches(&mut state, cleared()).await;

        for (invocation_id, end) in ["switched off", "failed", "stopped", "disconnected"].into_iter().enumerate() {
            let invocation_id = invocation_id as u64 + 1;
            local.set(true);
            connection.send_replace(connected(proto::CoreState::Running, invocation_id));
            reaches(&mut state, applied()).await;
            assert!(points_at(&store, 2080), "{end}");
            changed_by_another_program();
            connection.send_replace(connected(proto::CoreState::Running, invocation_id));
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(store.0.lock().unwrap()[SERVER], "other:80", "{end}: not written back");
            match end {
                "switched off" => local.set(false),
                "failed" => drop(connection.send_replace(connected(proto::CoreState::Failed, invocation_id))),
                "stopped" => drop(connection.send_replace(connected(proto::CoreState::Stopped, invocation_id))),
                _ => drop(connection.send_replace(Connection::Unreachable("断开".into()))),
            }
            reaches(&mut state, cleared()).await;
            assert!(direct(&store), "{end}: cleared whoever set it");
            assert_eq!(record(&port_record(&dir)), None, "{end}");
        }
    }

    #[tokio::test]
    async fn a_clear_that_follows_on_keeps_the_task_and_writes_for_the_next_core_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(Arc::new(Mutex::new(original())));
        let Started { local, connection, mut state } = start(dir.path(), store.clone(), connected(proto::CoreState::Running, 1));
        local.set(true);
        reaches(&mut state, applied()).await;

        local.clear_and_follow(1).await.unwrap();
        assert!(direct(&store));
        assert_eq!(record(&port_record(&dir)), None);
        assert_eq!(*state.borrow(), Some(cleared()));
        connection.send_replace(connected(proto::CoreState::Running, 1));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(direct(&store), "a stopped core is not written");

        let Connection::Connected { mut status } = connected(proto::CoreState::Running, 2) else { unreachable!() };
        status.overrides.as_mut().unwrap().proxy_port = 3080;
        connection.send_replace(Connection::Connected { status });
        reaches(&mut state, applied()).await;
        assert!(points_at(&store, 3080));
        assert_eq!(record(&port_record(&dir)), Some(PortRecord { port: 3080 }));
        local.clear(2).await.unwrap();
        assert!(direct(&store));
        assert!(local.clear_and_follow(2).await.is_err(), "nothing more once ended");
    }
}
