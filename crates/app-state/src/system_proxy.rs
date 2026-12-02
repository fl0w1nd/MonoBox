//! The user-session system proxy, following helperd's core status.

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

/// How often the restore of what a previous run left is tried again until it succeeds.
const RESTORE_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Clone)]
pub(crate) struct LocalProxy {
    requests: mpsc::UnboundedSender<(Request, oneshot::Sender<Result<(), Error>>)>,
    /// Problems of the system proxy this process manages.
    record: EventLog,
}

enum Request {
    /// Restore now, the core of this invocation, if any, being down; and end once restored when
    /// `end`.
    Restore { invocation_id: Option<u64>, end: bool },
    /// End, leaving the system proxy as it is.
    Leave,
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
        let record = EventLog::open(dir.join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::new(windows::WinInetStore, JsonFile::new(dir.join("proxy-journal.json"))), record.clone());
        Self::start(runtime, setting, record, connection, state)
    }

    /// One task owns every write to the system proxy, in order: the restore of what a previous run
    /// left, tried every second until it succeeds or helperd is first seen connected; and
    /// reconciling with each status helperd publishes, and every [`RECONCILE_INTERVAL`] to cover
    /// new services, nothing while not connected. [`LocalProxy::restore`] restores at once and
    /// ends the task once that succeeds; a failure is answered and the task goes on, taking the
    /// core of that invocation and earlier ones as stopped until the connection ends.
    /// [`LocalProxy::restore_and_follow`] does the same without ending the task. On
    /// [`LocalProxy::leave`], once every handle is dropped, or once the connection ends, nothing
    /// more is written and the system proxy stays as it is. Either way `record`, which `setting`
    /// reports its problems to, is closed at the end.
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
                let mut restore_pending = setting.restore().is_some();
                let mut retry = tokio::time::interval_at(Instant::now() + RESTORE_RETRY, RESTORE_RETRY);
                retry.set_missed_tick_behavior(MissedTickBehavior::Delay);
                let mut cover = tokio::time::interval_at(Instant::now() + RECONCILE_INTERVAL, RECONCILE_INTERVAL);
                cover.set_missed_tick_behavior(MissedTickBehavior::Delay);
                let (mut seen_connected, mut retry_due) = (false, false);
                // The last invocation a restore was asked for, on this connection.
                let mut stopped: Option<u64> = None;
                loop {
                    if connection.has_changed().is_err() {
                        break 'run None;
                    }
                    let (connected, status) = {
                        let current = connection.borrow_and_update();
                        (matches!(*current, Connection::Connected { .. }), core_status(&current))
                    };
                    seen_connected |= connected;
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
                    if retry_due {
                        retry_due = false;
                        if restore_pending && !seen_connected {
                            restore_pending = setting.restore().is_some();
                        }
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
                                if invocation_id.is_some() {
                                    stopped = invocation_id;
                                }
                                let error = setting.restore();
                                publish();
                                match error {
                                    None if end => break 'run Some(reply),
                                    None => {
                                        restore_pending = false;
                                        let _ = reply.send(Ok(()));
                                    }
                                    Some(error) => {
                                        let _ = reply.send(Err(Error::new(ErrorKind::SystemProxyNotRestored, error)));
                                    }
                                }
                            }
                        },
                        _ = retry.tick(), if restore_pending && !seen_connected => retry_due = true,
                        _ = connection.changed() => {}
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
        Self { requests, record }
    }

    /// The events of the system proxy this process manages, open and ended.
    pub(crate) fn events(&self) -> watch::Receiver<Vec<Event>> {
        self.record.subscribe()
    }

    /// Restores for the core of `invocation_id` on the current connection, which is down, ahead of
    /// any status still queued. Nothing more is written once it succeeds.
    pub(crate) fn restore(&self, invocation_id: u64) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.request(Request::Restore { invocation_id: Some(invocation_id), end: true })
    }

    /// Restores now, taking the core of `invocation_id` on the current connection, if given, as
    /// down, ahead of any status still queued; reconciling goes on after it either way.
    pub(crate) fn restore_and_follow(&self, invocation_id: Option<u64>) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        self.request(Request::Restore { invocation_id, end: false })
    }

    /// Stops reconciliation and leaves the system proxy as it is; resolves once the events are
    /// recorded.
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

    use lifecycle::events::{EventKind, Operation};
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
        let record = EventLog::open(dir.path().join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(failing_store, JsonFile::new(&path)), record.clone());
        let (_connection_tx, connection) = watch::channel(Connection::Unreachable("断开".into()));
        let (state_tx, state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
        let mut events = local.events();
        tokio::time::timeout(Duration::from_secs(2), events.wait_for(|e| failing_in(e) == [Operation::Restore])).await.unwrap().unwrap();
        assert!(path.exists());
        failing.store(false, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(3), events.wait_for(|e| failing_in(e).is_empty())).await.unwrap().unwrap();
        assert!(!state.borrow().as_ref().unwrap().settled);
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        let restored_reads = reads.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(reads.load(Ordering::SeqCst), restored_reads);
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
        let Connection::Connected { mut status, version } = connected(proto::CoreState::Running, 2) else { unreachable!() };
        status.overrides.as_mut().unwrap().proxy_port = 3080;
        connection_tx.send_replace(Connection::Connected { status, version });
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
        connection_tx.send_replace(Connection::Unreachable("the status stream ended".into()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        settled(&mut state, true).await;
        local.restore(1).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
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
        let record = EventLog::open(dir.path().join("events.json"), None);
        let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(failing, JsonFile::new(&path)), record.clone());
        let (connection_tx, connection) = watch::channel(Connection::Unreachable("断开".into()));
        let (state_tx, _state) = watch::channel(None);
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
        local.events().wait_for(|e| !failing_in(e).is_empty()).await.unwrap();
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
            let events = dir.path().join("events.json");
            let record = EventLog::open(events.clone(), None);
            let setting = SystemSettingsController::new(Controller::<WinInet, _, _>::new(store.clone(), JsonFile::new(&path)), record.clone());
            let (connection_tx, connection) = watch::channel(connected(proto::CoreState::Running, 1));
            let (state_tx, mut state) = watch::channel(None);
            let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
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
        let local = LocalProxy::start(&Handle::current(), setting, record, connection, state_tx);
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
        let switched_off = || {
            let Connection::Connected { mut status, version } = connected(proto::CoreState::Running, 1) else { unreachable!() };
            status.desired_switches.as_mut().unwrap().system_proxy = false;
            Connection::Connected { status, version }
        };
        for end in [switched_off(), connected(proto::CoreState::Failed, 1), connected(proto::CoreState::Stopped, 1)] {
            connection_tx.send_replace(running(1));
            settled(&mut state, true).await;
            changed_by_another_program();
            connection_tx.send_replace(running(1));
            tokio::time::timeout(Duration::from_secs(2), local.events().wait_for(|e| overwritten_in(e) == ["局域网"])).await.unwrap().unwrap();
            // Not connected: the status is unknown and nothing is written or restored.
            connection_tx.send_replace(Connection::Unreachable("断开".into()));
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(overwritten_in(&local.events().borrow()), ["局域网"]);
            assert_eq!(store.0.lock().unwrap()["server"], "other:80");
            assert!(path.exists());
            connection_tx.send_replace(end);
            settled(&mut state, false).await;
            assert_eq!(*store.0.lock().unwrap(), original);
            assert!(overwritten_in(&local.events().borrow()).is_empty());
            assert!(!path.exists());
        }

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
        settled(&mut state, true).await;

        // Connected: the core of invocation 1 is down, and a status of it still queued restores.
        local.restore_and_follow(Some(1)).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        assert!(!state.borrow().as_ref().unwrap().settled);
        connection_tx.send_replace(connected(proto::CoreState::Running, 1));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(*store.0.lock().unwrap(), original);
        connection_tx.send_replace(connected(proto::CoreState::Running, 2));
        settled(&mut state, true).await;
        assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");

        // Not connected: the proxy left in place is restored; a failure is answered and kept.
        connection_tx.send_replace(Connection::Unreachable("断开".into()));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");
        failing.store(true, Ordering::SeqCst);
        assert_eq!(local.restore_and_follow(None).await.unwrap_err().kind(), &ErrorKind::SystemProxyNotRestored);
        assert!(path.exists());
        failing.store(false, Ordering::SeqCst);
        local.restore_and_follow(None).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());

        // Connected again to a running core: taken over, and the final restore still ends the task.
        connection_tx.send_replace(connected(proto::CoreState::Running, 2));
        settled(&mut state, true).await;
        assert_eq!(store.0.lock().unwrap()["server"], "127.0.0.1:2080");
        local.restore(2).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(local.restore_and_follow(None).await.is_err(), "nothing more once ended");
    }

    #[tokio::test]
    async fn local_proxy_recovers_startup_stop_and_shutdown_and_waits_out_a_disconnect() {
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
        local.restore(1).await.unwrap();
        assert_eq!(*store.0.lock().unwrap(), original);
        assert!(!path.exists());
        assert!(!state.borrow().as_ref().unwrap().settled);
        assert!(connection_tx.send(connected(proto::CoreState::Running, 3)).is_err());
        assert!(local.restore(1).await.is_err(), "nothing more once restored");
    }
}
