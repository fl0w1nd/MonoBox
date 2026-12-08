use helper_api::proto;
use lifecycle::events::{Event, EventLog};
use lifecycle::service_settings::{JournalStore, SettingsStore};
use lifecycle::supervisor::CoreState;
use lifecycle::system_setting::{CoreStatus, RECONCILE_INTERVAL, SystemSettingsController};
use lifecycle::wininet::{ProxySpec, WinInet};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior};

use crate::helper::Connection;
use crate::{Error, ErrorKind};

#[cfg(windows)]
mod windows;

#[derive(Clone)]
pub(crate) struct LocalProxy {
    requests: mpsc::UnboundedSender<(Request, oneshot::Sender<Result<(), Error>>)>,
    wanted: std::sync::Arc<watch::Sender<Wanted>>,
    record: EventLog,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Wanted {
    on: bool,
    request: u64,
}

enum Request {
    Restore { invocation_id: u64, end: bool },
    Leave,
}

impl LocalProxy {
    #[cfg(windows)]
    pub(crate) fn spawn(runtime: &Handle, connection: watch::Receiver<Connection>, state: watch::Sender<Option<proto::SystemProxyState>>) -> Self {
        use lifecycle::service_settings::{Controller, Dict, MemoryStore};
        use lifecycle::state_file::JsonFile;
        use lifecycle::wininet::{BYPASS, DIRECT, FLAGS, SERVER};

        let dir = crate::paths::data_dir();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            tracing::error!(%error, "creating system proxy journal directory failed");
        }
        let record = EventLog::open(dir.join("events.json"), None);
        let journal = JsonFile::new(dir.join("proxy-journal.json"));
        if crate::paths::sandboxed() {
            let initial = Dict::from_iter([(FLAGS.into(), DIRECT.into()), (SERVER.into(), "".into()), (BYPASS.into(), "".into())]);
            let setting = SystemSettingsController::new(Controller::new(MemoryStore::new("", "局域网", initial), journal), record.clone());
            Self::start(runtime, setting, record, connection, state)
        } else {
            let setting = SystemSettingsController::new(Controller::new(windows::WinInetStore, journal), record.clone());
            Self::start(runtime, setting, record, connection, state)
        }
    }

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
        let (requests, mut requested) = mpsc::unbounded_channel();
        let (wanted, mut wanted_rx) = watch::channel(Wanted::default());
        let recorded = record.clone();
        runtime.spawn(async move {
            let states = setting.state();
            let publish = || {
                let current = Some(proxy_state(&states.borrow()));
                state.send_if_modified(|published| {
                    let changed = *published != current;
                    *published = current;
                    changed
                });
            };
            // Who asked for the end, if anyone.
            let reply: Option<oneshot::Sender<Result<(), Error>>> = 'run: {
                if connection.has_changed().is_err() {
                    break 'run None;
                }
                let mut cover = tokio::time::interval_at(Instant::now() + RECONCILE_INTERVAL, RECONCILE_INTERVAL);
                cover.set_missed_tick_behavior(MissedTickBehavior::Delay);
                // The last invocation a restore was asked for, on this connection.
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
                        // Invocation IDs grow within one helperd run, which outlasts the connection.
                        if stopped.is_some_and(|stopped| status.invocation_id <= stopped) {
                            status.state = CoreState::Stopped;
                        }
                        setting.reconcile(&status);
                    }
                    publish();
                    // Each branch other than a request only wakes the loop; its top acts on the
                    // latest connection, after checking that it has not ended.
                    tokio::select! {
                        biased;
                        request = requested.recv() => match request {
                            None => break 'run None,
                            Some((Request::Leave, reply)) => break 'run Some(reply),
                            Some((Request::Restore { invocation_id, end }, reply)) => {
                                stopped = Some(invocation_id);
                                let error = setting.restore();
                                publish();
                                match error {
                                    None if end => break 'run Some(reply),
                                    None => {
                                        let _ = reply.send(Ok(()));
                                    }
                                    Some(error) => {
                                        let _ = reply.send(Err(Error::new(ErrorKind::SystemProxyNotRestored, error)));
                                    }
                                }
                            }
                        },
                        _ = connection.changed() => {}
                        Ok(()) = wanted_rx.changed() => {}
                        _ = cover.tick() => {}
                    }
                }
            };
            recorded.close();
            publish();
            if let Some(reply) = reply {
                let _ = reply.send(Ok(()));
            }
        });
        Self { requests, wanted: std::sync::Arc::new(wanted), record }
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

    pub(crate) fn events(&self) -> watch::Receiver<Vec<Event>> {
        self.record.subscribe()
    }

    pub(crate) fn restore(&self, invocation_id: u64) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.request(Request::Restore { invocation_id, end: true })
    }

    pub(crate) fn restore_and_follow(&self, invocation_id: u64) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.request(Request::Restore { invocation_id, end: false })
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
    proto::SystemProxyState { applied: state.applied.clone(), settled: state.settled }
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

    use lifecycle::events::{EventKind, Operation};
    use lifecycle::service_settings::{Controller, Dict, NetworkService, StoreError};
    use lifecycle::state_file::JsonFile;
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

    #[tokio::test(start_paused = true)]
    async fn restoring_while_not_connected_is_retried_until_it_succeeds() {
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 1, "server": "", "bypass": "intranet"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)).enable(&ProxySpec { port: 2080 }).unwrap();
        let failing_store = FailingStore::new(&store);
        let (failing, reads) = (failing_store.failing.clone(), failing_store.reads.clone());
        let record = EventLog::open(dir.path().join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(failing_store, JsonFile::new(&path)), record.clone());
        let (_connection_tx, connection) = watch::channel(Connection::Unreachable("断开".into()));
        let (state_tx, state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
        let mut events = local.events();
        tokio::time::timeout(Duration::from_secs(2), events.wait_for(|e| failing_in(e) == [Operation::Restore])).await.unwrap().unwrap();
        assert!(path.exists());
        let first = reads.load(Ordering::SeqCst);
        tokio::time::sleep(RECONCILE_INTERVAL + Duration::from_millis(100)).await;
        assert!(reads.load(Ordering::SeqCst) > first, "tried again");
        failing.store(false, Ordering::SeqCst);
        tokio::time::timeout(RECONCILE_INTERVAL * 2, events.wait_for(|e| failing_in(e).is_empty())).await.unwrap().unwrap();
        assert!(!state.borrow().as_ref().unwrap().settled);
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        let restored_reads = reads.load(Ordering::SeqCst);
        tokio::time::sleep(RECONCILE_INTERVAL * 3).await;
        assert_eq!(reads.load(Ordering::SeqCst), restored_reads, "nothing left to restore");
        local.restore(1).await.unwrap();
        let kinds: Vec<EventKind> = local.events().borrow().iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [EventKind::SystemProxyFailed(Operation::Restore)], "a failed restore is kept however short");
    }

    #[tokio::test]
    async fn a_failed_restore_is_answered_and_the_proxy_still_follows_the_core() {
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 1, "server": "", "bypass": "intranet"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        let failing_store = FailingStore::new(&store);
        let failing = failing_store.failing.clone();
        failing.store(false, Ordering::SeqCst);
        let record = EventLog::open(dir.path().join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(failing_store, JsonFile::new(&path)), record.clone());
        let (connection_tx, connection) = watch::channel(connected(proto::CoreState::Running, 1));
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
        local.set(true);
        settled(&mut state, true).await;
        failing.store(true, Ordering::SeqCst);
        assert_eq!(local.restore(1).await.unwrap_err().kind(), &ErrorKind::SystemProxyNotRestored);
        failing.store(false, Ordering::SeqCst);

        // A status of the stopped core still queued restores instead of applying.
        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        tokio::time::timeout(Duration::from_secs(2), async {
            while path.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(*store.0.lock().unwrap(), original);

        // Still following the core: a new one is applied, and its stop restored.
        let Connection::Connected { mut status } = connected(proto::CoreState::Running, 2) else { unreachable!() };
        status.overrides.as_mut().unwrap().proxy_port = 3080;
        connection_tx.send_replace(Connection::Connected { status });
        tokio::time::timeout(Duration::from_secs(2), async {
            while store.0.lock().unwrap()["server"] != "127.0.0.1:3080" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        connection_tx.send_replace(connected(proto::CoreState::Stopped, 2));
        settled(&mut state, false).await;
        assert_eq!(*store.0.lock().unwrap(), original);

        // Another helperd run counts invocations from 1 again.
        connection_tx.send_replace(connected(proto::CoreState::Running, 2));
        settled(&mut state, true).await;
        connection_tx.send_replace(Connection::Unreachable("the status stream ended".into()));
        settled(&mut state, false).await;
        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        settled(&mut state, true).await;
        local.restore(1).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn a_disconnect_restores_at_once_and_a_running_core_after_it_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 1, "server": "", "bypass": "intranet"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        let record = EventLog::open(dir.path().join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)), record.clone());
        let (connection_tx, connection) = watch::channel(connected(proto::CoreState::Running, 1));
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
        local.set(true);
        settled(&mut state, true).await;
        connection_tx.send_replace(Connection::Unreachable("断开".into()));
        settled(&mut state, false).await;
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        settled(&mut state, true).await;
        local.restore(1).await.unwrap();
    }

    /// Ends without writing on `leave`, once `LocalProxy` is dropped, or once the connection is
    /// dropped, even with a status still unread; the events are closed each time.
    #[tokio::test]
    async fn ended_without_restore_leaves_the_proxy() {
        for end in ["leave", "drop", "disconnect"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("proxy-journal.json");
            let store = Store(Arc::new(Mutex::new(Dict::new())));
            let events = dir.path().join("events.json");
            let record = EventLog::open(events.clone(), None);
            let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)), record.clone());
            let (connection_tx, connection) = watch::channel(connected(proto::CoreState::Running, 1));
            let (state_tx, mut state) = watch::channel(None);
            let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
            local.set(true);
            settled(&mut state, true).await;
            let Connection::Connected { mut status } = connected(proto::CoreState::Running, 2) else { unreachable!() };
            status.overrides.as_mut().unwrap().proxy_port = 3080;
            connection_tx.send_replace(Connection::Connected { status });
            match end {
                "leave" => local.leave().await.unwrap(),
                "drop" => {
                    drop(local);
                    tokio::time::timeout(Duration::from_secs(2), connection_tx.closed()).await.unwrap();
                }
                _ => {
                    drop(connection_tx);
                    tokio::time::timeout(Duration::from_secs(2), async { while state.changed().await.is_ok() {} }).await.unwrap();
                    assert!(local.restore(1).await.is_err(), "no final restore once the task ended");
                }
            }
            assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080", "{end}");
            assert!(path.exists(), "{end}");
            let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&events).unwrap()).unwrap();
            assert_eq!(saved["clean_shutdown"], true, "{end}");
        }
    }

    /// The system proxy operations failing now.
    fn failing_in(entries: &[Event]) -> Vec<Operation> {
        entries
            .iter()
            .filter(|e| e.end_time_ms.is_none())
            .filter_map(|e| match e.kind {
                EventKind::SystemProxyFailed(operation) => Some(operation),
                _ => None,
            })
            .collect()
    }

    fn overwritten_in(entries: &[Event]) -> Vec<String> {
        entries.iter().find(|e| e.end_time_ms.is_none() && e.kind == EventKind::SystemProxyOverwritten).map(|e| e.services.clone()).unwrap_or_default()
    }

    async fn settled(state: &mut watch::Receiver<Option<proto::SystemProxyState>>, expected: bool) {
        tokio::time::timeout(Duration::from_secs(2), state.wait_for(|s| s.as_ref().is_some_and(|s| s.settled == expected))).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn initial_invalid_overrides_wait_for_a_valid_status() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(Arc::new(Mutex::new(Dict::new())));
        let record = EventLog::open(dir.path().join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(
            store.clone(),
            JsonFile::new(dir.path().join("proxy-journal.json")),
        ), record.clone());
        let Connection::Connected { mut status } = connected(proto::CoreState::Running, 1)
        else {
            unreachable!()
        };
        status.overrides.as_mut().unwrap().proxy_port = 65_536;
        let (connection_tx, connection) = watch::channel(Connection::Connected { status });
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
        local.set(true);
        settled(&mut state, false).await;
        assert!(store.0.lock().unwrap().is_empty());
        connection_tx.send_replace(connected(proto::CoreState::Running, 2));
        settled(&mut state, true).await;
        assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");
        local.restore(1).await.unwrap();
    }

    #[tokio::test]
    async fn a_proxy_another_program_changed_is_reported_while_running_and_restored_at_each_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 1, "server": "", "bypass": "intranet"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        let changed_by_another_program = || {
            store.0.lock().unwrap().insert("server".into(), json!("other:80"));
        };
        // What a previous run left, changed since by another program.
        Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)).enable(&ProxySpec { port: 2080 }).unwrap();
        changed_by_another_program();
        let record = EventLog::open(dir.path().join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)), record.clone());
        let (connection_tx, connection) = watch::channel(Connection::Connecting);
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
        settled(&mut state, false).await;
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());

        let running = |invocation_id| connected(proto::CoreState::Running, invocation_id);
        for end in ["switched off", "failed", "stopped", "disconnected"] {
            local.set(true);
            connection_tx.send_replace(running(1));
            settled(&mut state, true).await;
            changed_by_another_program();
            connection_tx.send_replace(running(1));
            tokio::time::timeout(Duration::from_secs(2), local.events().wait_for(|e| overwritten_in(e) == ["局域网"])).await.unwrap().unwrap();
            match end {
                "switched off" => local.set(false),
                "failed" => drop(connection_tx.send_replace(connected(proto::CoreState::Failed, 1))),
                "stopped" => drop(connection_tx.send_replace(connected(proto::CoreState::Stopped, 1))),
                _ => drop(connection_tx.send_replace(Connection::Unreachable("断开".into()))),
            }
            settled(&mut state, false).await;
            assert_eq!(*store.0.lock().unwrap(), original);
            assert!(overwritten_in(&local.events().borrow()).is_empty());
            assert!(!path.exists());
        }

        local.set(true);
        connection_tx.send_replace(running(2));
        settled(&mut state, true).await;
        changed_by_another_program();
        local.restore(2).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
    }

    /// The restore before the Helper is uninstalled, connected or not: the task goes on, and a
    /// later core is taken over.
    #[tokio::test]
    async fn a_restore_that_follows_on_keeps_the_task_and_takes_over_the_next_core() {
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 1, "server": "", "bypass": "intranet"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        let failing_store = FailingStore::new(&store);
        let failing = failing_store.failing.clone();
        failing.store(false, Ordering::SeqCst);
        let record = EventLog::open(dir.path().join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(failing_store, JsonFile::new(&path)), record.clone());
        let (connection_tx, connection) = watch::channel(connected(proto::CoreState::Running, 1));
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
        local.set(true);
        settled(&mut state, true).await;

        // Connected: the core of invocation 1 is down, and a status of it still queued restores.
        local.restore_and_follow(1).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        assert!(!state.borrow().as_ref().unwrap().settled);
        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(*store.0.lock().unwrap(), original);
        connection_tx.send_replace(connected(proto::CoreState::Running, 2));
        settled(&mut state, true).await;
        assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");

        failing.store(true, Ordering::SeqCst);
        connection_tx.send_replace(Connection::Unreachable("断开".into()));
        tokio::time::timeout(Duration::from_secs(2), local.events().wait_for(|e| failing_in(e) == [Operation::Restore])).await.unwrap().unwrap();
        assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");
        assert_eq!(local.restore_and_follow(1).await.unwrap_err().kind(), &ErrorKind::SystemProxyNotRestored);
        assert!(path.exists());
        failing.store(false, Ordering::SeqCst);
        local.restore_and_follow(1).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());

        // Connected again to a running core: taken over, and the final restore still ends the task.
        connection_tx.send_replace(connected(proto::CoreState::Running, 2));
        settled(&mut state, true).await;
        assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");
        local.restore(2).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(local.restore_and_follow(2).await.is_err(), "nothing more once ended");
    }

    #[tokio::test]
    async fn local_proxy_recovers_startup_stop_switch_off_and_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy-journal.json");
        let original = json!({"flags": 9, "server": "old:80", "bypass": "intranet", "autoconfig_url": "https://proxy/pac"}).as_object().unwrap().clone();
        let store = Store(Arc::new(Mutex::new(original.clone())));
        let mut stale = Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path));
        stale.enable(&ProxySpec { port: 1111 }).unwrap();
        let record = EventLog::open(dir.path().join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)), record.clone());
        let (connection_tx, connection) = watch::channel(Connection::Connecting);
        let (state_tx, mut state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
        settled(&mut state, false).await;
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        local.set(true);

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

        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        settled(&mut state, true).await;
        local.set(false);
        settled(&mut state, false).await;
        assert_eq!(*store.0.lock().unwrap(), original);

        local.set(true);
        connection_tx.send_replace(connected(proto::CoreState::Running, 2));
        settled(&mut state, true).await;
        local.restore(1).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        assert!(!state.borrow().as_ref().unwrap().settled);
        assert!(connection_tx.send(connected(proto::CoreState::Running, 3)).is_err());
        assert!(local.restore(1).await.is_err(), "nothing more once restored");
    }
}
