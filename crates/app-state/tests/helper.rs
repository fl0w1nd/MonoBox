use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_state::helper::{Connection, Helper, Mismatch, Requirement, RunConfig};
use app_state::installer::{BundleCheck, CORE, HELPER};
use app_state::ErrorKind;
use app_state::profiles::{Checked, DEFAULT_ID, Overrides, Profiles, Settings, Source};
use helper_api::proto::helper_server::{Helper as HelperRpc, HelperServer};
use helper_api::proto::{self, Empty};
use tokio::sync::watch;
use tokio_stream::{Stream, StreamExt};
use tokio_stream::wrappers::WatchStream;
use tonic::{Request, Response, Status};

#[derive(Clone)]
struct Seen {
    writes: Arc<Mutex<Vec<Write>>>,
    profile_ids: Arc<Mutex<Vec<String>>>,
    stop_core_error: Arc<Mutex<Option<String>>>,
    not_restored: Arc<Mutex<Vec<proto::NotRestored>>>,
    gate: Arc<watch::Sender<bool>>,
    status: Arc<watch::Sender<proto::Status>>,
    status_opens: Arc<AtomicUsize>,
    status_end: Arc<watch::Sender<()>>,
    proxy: Arc<watch::Sender<proto::SystemProxyState>>,
    proxy_opens: Arc<AtomicUsize>,
    proxy_end: Arc<Mutex<Option<Result<(), Status>>>>,
    events: Arc<watch::Sender<proto::Events>>,
    /// Every message sent on `WatchStartupOutput`, in order.
    startup: Arc<watch::Sender<Vec<proto::StartupOutput>>>,
    running_config: Arc<Mutex<Option<proto::RunningConfig>>>,
    sessions: Arc<AtomicUsize>,
    infos: Arc<AtomicUsize>,
}

#[derive(Debug, Clone, PartialEq)]
enum Write {
    Start { tun: bool, system_proxy: bool, config: String },
    SystemProxy(bool),
    Clean,
    StopCore,
}

struct Open(Arc<AtomicUsize>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Seen {
    fn new() -> Self {
        let status = proto::Status { invocation_id: 7, ..Default::default() };
        Self {
            writes: Default::default(),
            profile_ids: Default::default(),
            stop_core_error: Default::default(),
            not_restored: Default::default(),
            gate: Arc::new(watch::channel(true).0),
            status: Arc::new(watch::channel(status).0),
            status_opens: Default::default(),
            status_end: Arc::new(watch::channel(()).0),
            proxy: Arc::new(watch::channel(Default::default()).0),
            sessions: Default::default(),
            infos: Default::default(),
            proxy_opens: Default::default(),
            proxy_end: Default::default(),
            events: Arc::new(watch::channel(Default::default()).0),
            startup: Arc::new(watch::channel(Vec::new()).0),
            running_config: Default::default(),
        }
    }
}

struct Mock {
    seen: Seen,
    executable_sha256: String,
    core_sha256: String,
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl HelperRpc for Mock {
    async fn get_info(&self, _: Request<Empty>) -> Result<Response<proto::Info>, Status> {
        self.seen.infos.fetch_add(1, Ordering::SeqCst);
        Ok(Response::new(proto::Info {
            pid: 1,
            executable_sha256: self.executable_sha256.clone(),
            core_sha256: self.core_sha256.clone(),
        }))
    }
    type OpenGuiSessionStream = Stream_<Empty>;
    async fn open_gui_session(&self, _: Request<Empty>) -> Result<Response<Self::OpenGuiSessionStream>, Status> {
        self.seen.sessions.fetch_add(1, Ordering::SeqCst);
        let open = Open(Arc::clone(&self.seen.sessions));
        Ok(Response::new(Box::pin(tokio_stream::pending().map(move |item| {
            let _ = &open;
            item
        }))))
    }
    async fn start_core(&self, request: Request<proto::StartRequest>) -> Result<Response<Empty>, Status> {
        let request = request.into_inner();
        self.seen.writes.lock().unwrap().push(Write::Start { tun: request.tun, system_proxy: request.system_proxy, config: request.config_json.clone() });
        self.seen.profile_ids.lock().unwrap().push(request.profile_id);
        let _ = self.seen.gate.subscribe().wait_for(|open| *open).await;
        if request.config_json.starts_with("refused") {
            return Err(Status::failed_precondition("no GUI session is open"));
        }
        self.seen.status.send_modify(|status| status.state = proto::CoreState::CheckingConfig.into());
        Ok(Response::new(Empty {}))
    }
    async fn set_system_proxy(&self, request: Request<proto::SetSystemProxyRequest>) -> Result<Response<Empty>, Status> {
        self.seen.writes.lock().unwrap().push(Write::SystemProxy(request.into_inner().on));
        if matches!(self.seen.status.borrow().state(), proto::CoreState::Stopped | proto::CoreState::Failed) {
            return Err(Status::failed_precondition("no core is running or starting"));
        }
        Ok(Response::new(Empty {}))
    }
    async fn stop_core(&self, _: Request<Empty>) -> Result<Response<proto::StopCoreReply>, Status> {
        self.seen.writes.lock().unwrap().push(Write::StopCore);
        if let Some(error) = self.seen.stop_core_error.lock().unwrap().clone() {
            return Err(Status::internal(error));
        }
        self.seen.status.send_modify(|status| status.state = proto::CoreState::Stopped.into());
        self.seen.proxy.send_replace(proto::SystemProxyState::default());
        let not_restored = self.seen.not_restored.lock().unwrap().clone();
        Ok(Response::new(proto::StopCoreReply { status: Some(self.seen.status.borrow().clone()), not_restored }))
    }
    type WatchStatusStream = Stream_<proto::Status>;
    async fn watch_status(&self, _: Request<Empty>) -> Result<Response<Self::WatchStatusStream>, Status> {
        self.seen.status_opens.fetch_add(1, Ordering::SeqCst);
        let end = WatchStream::from_changes(self.seen.status_end.subscribe()).map(|()| None);
        Ok(Response::new(Box::pin(WatchStream::new(self.seen.status.subscribe()).map(Some).merge(end).map_while(|status| status.map(Ok)))))
    }
    async fn get_working_directory(&self, _: Request<Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        Ok(Response::new(proto::WorkingDirectory { path: "/work".into(), size_bytes: 4096 }))
    }
    async fn clear_working_directory_contents(&self, _: Request<Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        self.seen.writes.lock().unwrap().push(Write::Clean);
        self.seen.status.send_modify(|status| status.state = proto::CoreState::Stopped.into());
        Ok(Response::new(proto::WorkingDirectory { path: "/work".into(), size_bytes: 0 }))
    }
    type WatchSystemProxyStream = Stream_<proto::SystemProxyState>;
    async fn watch_system_proxy(&self, _: Request<Empty>) -> Result<Response<Self::WatchSystemProxyStream>, Status> {
        self.seen.proxy_opens.fetch_add(1, Ordering::SeqCst);
        if let Some(end) = self.seen.proxy_end.lock().unwrap().take() {
            let mut items = vec![Ok(self.seen.proxy.borrow().clone())];
            if let Err(error) = end { items.push(Err(error)); }
            return Ok(Response::new(Box::pin(tokio_stream::iter(items))));
        }
        Ok(Response::new(Box::pin(WatchStream::new(self.seen.proxy.subscribe()).map(Ok))))
    }

    type WatchEventsStream = Stream_<proto::Events>;
    async fn watch_events(&self, _: Request<Empty>) -> Result<Response<Self::WatchEventsStream>, Status> {
        Ok(Response::new(Box::pin(WatchStream::new(self.seen.events.subscribe()).map(Ok))))
    }

    type WatchStartupOutputStream = Stream_<proto::StartupOutput>;
    async fn watch_startup_output(&self, _: Request<Empty>) -> Result<Response<Self::WatchStartupOutputStream>, Status> {
        // Messages sent between two polls go as one, as helperd's watch would merge them.
        let mut sent = 0;
        let stream = WatchStream::new(self.seen.startup.subscribe()).filter_map(move |all| {
            let fresh = &all[sent.min(all.len())..];
            sent = all.len();
            let from = fresh.iter().rposition(|m| m.reset).unwrap_or(0);
            let last = fresh.last()?;
            Some(Ok(proto::StartupOutput {
                invocation_id: last.invocation_id,
                reset: fresh[from].reset,
                lines: fresh[from..].iter().flat_map(|m| m.lines.clone()).collect(),
            }))
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn get_running_config(&self, _: Request<Empty>) -> Result<Response<proto::RunningConfig>, Status> {
        let running = self.seen.running_config.lock().unwrap().clone();
        running.map(Response::new).ok_or_else(|| Status::failed_precondition("no core is running"))
    }
}

struct MockHelperd {
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for MockHelperd {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl MockHelperd {
    fn start(socket: &Path, seen: &Seen) -> Self {
        Self::of_build(socket, seen, "", "")
    }

    fn of_build(socket: &Path, seen: &Seen, executable_sha256: &str, core_sha256: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mock = Mock { seen: seen.clone(), executable_sha256: executable_sha256.into(), core_sha256: core_sha256.into() };
        let incoming = {
            let _runtime = runtime.enter();
            transport::listen(socket)
        };
        runtime.spawn(tonic::transport::Server::builder().add_service(HelperServer::new(mock)).serve_with_incoming(incoming));
        Self { runtime: Some(runtime) }
    }

    async fn kill(mut self, socket: &Path) {
        let runtime = self.runtime.take().unwrap();
        tokio::task::spawn_blocking(move || runtime.shutdown_timeout(Duration::from_secs(5))).await.unwrap();
        let _ = std::fs::remove_file(socket);
    }
}

#[cfg(unix)]
mod transport {
    use std::path::{Path, PathBuf};

    use tokio_stream::wrappers::UnixListenerStream;

    pub fn endpoint(dir: &Path) -> PathBuf {
        dir.join("helperd.sock")
    }

    pub fn listen(socket: &Path) -> UnixListenerStream {
        let _ = std::fs::remove_file(socket);
        UnixListenerStream::new(tokio::net::UnixListener::bind(socket).unwrap())
    }
}

#[cfg(windows)]
mod transport {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use tokio_stream::wrappers::ReceiverStream;

    pub fn endpoint(dir: &Path) -> PathBuf {
        let name = dir.file_name().unwrap().to_string_lossy();
        format!(r"\\.\pipe\monobox-test-{name}").into()
    }

    pub fn listen(name: &Path) -> ReceiverStream<io::Result<Pipe>> {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let mut server = ServerOptions::new().first_pipe_instance(true).create(name).unwrap();
        let name = name.to_owned();
        tokio::spawn(async move {
            loop {
                let result = server.connect().await;
                let next = ServerOptions::new().create(&name).unwrap();
                let connected = std::mem::replace(&mut server, next);
                if tx.send(result.map(|()| Pipe(connected))).await.is_err() {
                    return;
                }
            }
        });
        ReceiverStream::new(rx)
    }

    pub struct Pipe(NamedPipeServer);

    impl tonic::transport::server::Connected for Pipe {
        type ConnectInfo = ();
        fn connect_info(&self) {}
    }

    impl AsyncRead for Pipe {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Pipe {
        fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.0).poll_write(cx, buf)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_flush(cx)
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_shutdown(cx)
        }
    }
}

async fn until(what: &str, check: impl Fn() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn is_connected(helper: &Helper) -> bool {
    matches!(*helper.connection().borrow(), Connection::Connected { .. })
}

fn events(helper: &Helper) -> Option<usize> {
    helper.events().borrow().as_ref().map(|i| i.items.len())
}

fn proxy_applied(helper: &Helper) -> Option<usize> {
    helper.system_proxy().borrow().as_ref().map(|s| s.applied.len())
}

fn core_state(helper: &Helper) -> Option<proto::CoreState> {
    match &*helper.connection().borrow() {
        Connection::Connected { status, .. } => Some(status.state()),
        _ => None,
    }
}

fn config(text: &str) -> RunConfig {
    RunConfig { config_json: text.into(), overrides: Overrides { proxy_port: 2080, ..Default::default() }, profile_id: DEFAULT_ID }
}

fn start(tun: bool, system_proxy: bool, config: &str) -> Write {
    Write::Start { tun, system_proxy, config: config.to_owned() }
}

fn writes(seen: &Seen) -> Vec<Write> {
    seen.writes.lock().unwrap().clone()
}

async fn connected(seen: &Seen) -> (tempfile::TempDir, MockHelperd, Helper) {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let helperd = MockHelperd::start(&socket, seen);
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket, None);
    until("connected", || is_connected(&helper)).await;
    (dir, helperd, helper)
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnects_and_sends_nothing_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let socket: PathBuf = transport::endpoint(dir.path());
    let seen = Seen::new();
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone(), None);

    until("not installed", || *helper.connection().borrow() == Connection::EndpointMissing).await;
    assert_eq!(helper.start(config("a"), false, true).await.unwrap_err().kind(), &ErrorKind::HelperNotConnected);
    let idle_proxy = if cfg!(windows) { Some(0) } else { None };
    until("proxy initialized", || proxy_applied(&helper) == idle_proxy).await;

    let helperd = MockHelperd::start(&socket, &seen);
    until("connected", || is_connected(&helper)).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1, "a session is held while connected");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(writes(&seen), [], "the start refused while not connected is not sent later");

    helper.start(config("a"), false, true).await.unwrap();
    seen.status.send_modify(|status| status.state = proto::CoreState::Running.into());
    seen.proxy.send_replace(proto::SystemProxyState { settled: true, applied: vec!["Wi-Fi".into()] });
    assert_eq!(helper.working_directory().await.unwrap().size_bytes, 4096);

    // The mock has no bound overrides; Windows keeps its local proxy inactive.
    let applied_proxy = if cfg!(windows) { Some(0) } else { Some(1) };
    until("running", || core_state(&helper) == Some(proto::CoreState::Running) && proxy_applied(&helper) == applied_proxy).await;
    until("record read", || events(&helper) == Some(0)).await;
    let crash = proto::Event { kind: proto::EventKind::CoreExitedUnexpectedly.into(), start_time_ms: 1, end_time_ms: Some(2), ..Default::default() };
    seen.events.send_replace(proto::Events { items: vec![crash] });
    until("record update", || events(&helper) == Some(1)).await;
    // The startup output accumulates across messages.
    let output = |reset, lines: &[&str]| proto::StartupOutput { invocation_id: 7, reset, lines: lines.iter().map(|l| (*l).to_owned()).collect() };
    seen.startup.send_modify(|all| all.push(output(true, &["INFO[0000] a"])));
    seen.startup.send_modify(|all| all.push(output(false, &["INFO[0001] b"])));
    until("startup output", || helper.startup_output().borrow().lines().len() == 2).await;
    helperd.kill(&socket).await;
    until("noticed", || !is_connected(&helper) && proxy_applied(&helper) == idle_proxy && events(&helper).is_none()).await;
    until("startup output forgotten", || helper.startup_output().borrow().invocation_id == 0).await;
    let after = Seen::new();
    let _helperd = MockHelperd::start(&socket, &after);
    until("reconnected", || is_connected(&helper)).await;
    until("session opened again", || after.sessions.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(writes(&after), [], "nothing is replayed on a new connection");
    assert_eq!(core_state(&helper), Some(proto::CoreState::Stopped));
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_a_running_config_past_the_default_message_limit() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    let error = helper.running_config().await.unwrap_err();
    assert_eq!((error.kind(), error.detail()), (&ErrorKind::CoreNotRunning, None));

    let large = format!("{{\"outbounds\": [{}]}}", vec![r#"{"type": "direct"}"#; 300_000].join(","));
    assert!(large.len() > 4 << 20);
    let running = proto::RunningConfig { profile_id: "1".into(), config_json: large.clone(), runtime_json: large };
    *seen.running_config.lock().unwrap() = Some(running.clone());
    assert_eq!(helper.running_config().await.unwrap(), running);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_carries_its_config_switches_and_profile() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.start(config("a"), false, true).await.unwrap();
    helper.start(config("b"), true, false).await.unwrap();
    helper.stop().await.unwrap();
    helper.clear_working_directory_contents().await.unwrap();
    assert_eq!(writes(&seen), [start(false, true, "a"), start(true, false, "b"), Write::StopCore, Write::Clean]);
    let id = DEFAULT_ID.to_string();
    assert_eq!(*seen.profile_ids.lock().unwrap(), [id.clone(), id]);
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn the_system_proxy_switch_goes_to_helperd_alone() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    let error = helper.set_system_proxy(true).await.unwrap_err();
    assert_eq!((error.kind(), error.detail()), (&ErrorKind::CoreNotRunning, None));
    helper.start(config("a"), true, false).await.unwrap();
    helper.set_system_proxy(true).await.unwrap();
    helper.set_system_proxy(false).await.unwrap();
    assert_eq!(writes(&seen), [Write::SystemProxy(true), start(true, false, "a"), Write::SystemProxy(true), Write::SystemProxy(false)]);
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn the_system_proxy_switch_while_not_connected_fails() {
    let dir = tempfile::tempdir().unwrap();
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), transport::endpoint(dir.path()), None);
    until("not installed", || *helper.connection().borrow() == Connection::EndpointMissing).await;
    assert_eq!(helper.set_system_proxy(true).await.unwrap_err().kind(), &ErrorKind::HelperNotConnected);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_start_returns_helperds_error() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    let error = helper.start(config("refused"), false, true).await.unwrap_err();
    assert_eq!(error.detail(), Some("no GUI session is open"));
    helper.start(config("a"), false, true).await.unwrap();
    assert_eq!(writes(&seen), [start(false, true, "refused"), start(false, true, "a")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_runs_the_profile_as_it_is_on_disk() {
    let data = tempfile::tempdir().unwrap();
    let mut profiles = Profiles::open(data.path()).unwrap();
    let id = profiles.create("a", Source::Local, &Checked::new("{}".into()).unwrap()).unwrap();
    let settings = Settings { selected_profile_id: Some(id), ..Settings::default() };
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.start(profiles.run_config(&settings).unwrap(), false, true).await.unwrap();
    std::fs::write(profiles.content_path(id), r#"{"log": {}}"#).unwrap();
    helper.start(profiles.run_config(&settings).unwrap(), false, true).await.unwrap();
    assert_eq!(writes(&seen), [start(false, true, "{}"), start(false, true, r#"{"log": {}}"#)]);
    assert_eq!(*seen.profile_ids.lock().unwrap(), [id.to_string(), id.to_string()]);
    std::fs::remove_file(profiles.content_path(id)).unwrap();
    assert!(profiles.run_config(&settings).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_go_in_the_order_they_were_made() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    // Hold the writer on a request in flight while the next ones queue.
    seen.gate.send_replace(false);
    let first = helper.start(config("a"), false, true);
    until("in flight", || writes(&seen).len() == 1).await;
    let stop = helper.stop();
    let second = helper.start(config("b"), true, false);
    let clean = helper.clear_working_directory_contents();
    let third = helper.start(config("c"), false, true);
    seen.gate.send_replace(true);
    let (third, clean, second, stop, first) = tokio::join!(third, clean, second, stop, first);
    assert_eq!((first, stop, second, third), (Ok(()), Ok(()), Ok(()), Ok(())));
    assert!(clean.is_ok());
    assert_eq!(writes(&seen), [start(false, true, "a"), Write::StopCore, start(true, false, "b"), Write::Clean, start(false, true, "c")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_in_flight_across_a_reconnect_is_not_sent_again() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    seen.gate.send_replace(false);
    let first = helper.start(config("a"), false, true);
    until("in flight", || writes(&seen).len() == 1).await;
    seen.status_end.send_replace(());
    until("reconnected", || seen.status_opens.load(Ordering::SeqCst) == 2 && is_connected(&helper)).await;
    let stop = helper.stop();
    seen.gate.send_replace(true);
    first.await.unwrap();
    stop.await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(writes(&seen), [start(false, true, "a"), Write::StopCore]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_leaves_the_writer_going_and_a_stop_core_ends_it() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.stop().await.unwrap();
    helper.start(config("a"), false, true).await.unwrap();
    *seen.stop_core_error.lock().unwrap() = Some("busy".into());
    assert_eq!(helper.stop_core().await.unwrap_err().detail(), Some("busy"));
    // A failed one leaves the writer going.
    helper.start(config("b"), false, true).await.unwrap();
    *seen.stop_core_error.lock().unwrap() = None;
    helper.stop_core().await.unwrap();
    // The writer has ended: these are refused without reaching helperd.
    assert_eq!(helper.start(config("c"), false, true).await.unwrap_err().detail(), Some("the request queue is closed"));
    assert_eq!(helper.stop().await.unwrap_err().detail(), Some("the request queue is closed"));
    assert_eq!(
        writes(&seen),
        [Write::StopCore, start(false, true, "a"), Write::StopCore, start(false, true, "b"), Write::StopCore]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_leaves_the_system_proxy_or_dns_fails_and_can_be_tried_again() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    let not_restored = |setting: proto::SystemSetting, error: &str| proto::NotRestored { setting: setting.into(), error: error.into() };
    *seen.not_restored.lock().unwrap() = vec![
        not_restored(proto::SystemSetting::SystemProxy, "SCPreferencesCommitChanges failed"),
        not_restored(proto::SystemSetting::SystemDns, "SCDynamicStoreRemoveValue failed"),
    ];
    let error = helper.stop().await.unwrap_err();
    assert_eq!((error.kind(), error.detail()), (&ErrorKind::SystemProxyNotRestored, Some("SCPreferencesCommitChanges failed")));
    seen.not_restored.lock().unwrap().remove(0);
    let error = helper.stop_core().await.unwrap_err();
    assert_eq!((error.kind(), error.detail()), (&ErrorKind::SystemDnsNotRestored, Some("SCDynamicStoreRemoveValue failed")));
    seen.not_restored.lock().unwrap().clear();
    helper.stop_core().await.unwrap();
    assert_eq!(writes(&seen), [Write::StopCore, Write::StopCore, Write::StopCore]);
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_core_while_not_connected_fails() {
    let dir = tempfile::tempdir().unwrap();
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), transport::endpoint(dir.path()), None);
    until("not installed", || *helper.connection().borrow() == Connection::EndpointMissing).await;
    assert!(helper.stop().await.is_err());
    assert!(helper.stop_core().await.is_err());
}

#[cfg(not(windows))]
async fn proxy_resubscribes(end: Result<(), Status>) {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new();
    *seen.proxy_end.lock().unwrap() = Some(end);
    let _helperd = MockHelperd::start(&socket, &seen);
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket, None);
    until("proxy resubscribed", || seen.proxy_opens.load(Ordering::SeqCst) == 2 && proxy_applied(&helper) == Some(0)).await;
    assert!(is_connected(&helper));
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1);
    seen.proxy.send_replace(proto::SystemProxyState { applied: vec!["Wi-Fi".into()], settled: true });
    until("proxy update", || proxy_applied(&helper) == Some(1)).await;
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn system_proxy_stream_resubscribes_after_a_clean_end() {
    proxy_resubscribes(Ok(())).await;
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn system_proxy_stream_resubscribes_after_an_error() {
    proxy_resubscribes(Err(Status::unavailable("stream ended"))).await;
}

fn info(executable_sha256: &str, core_sha256: &str) -> proto::Info {
    proto::Info { pid: 1, executable_sha256: executable_sha256.into(), core_sha256: core_sha256.into() }
}

#[test]
fn helperd_must_run_the_shipped_helper_and_core() {
    let requirement = Requirement { helper_sha256: "build".into(), core_sha256: "core".into() };
    assert_eq!(requirement.check(&info("build", "core")), Ok(()));
    assert_eq!(requirement.check(&info("another build", "core")), Err(Mismatch::Helper));
    assert_eq!(requirement.check(&info("", "core")), Err(Mismatch::Helper), "a helper hash helperd could not read");
    assert_eq!(requirement.check(&info("build", "older core")), Err(Mismatch::Core));
    assert_eq!(requirement.check(&info("build", "")), Err(Mismatch::Core));
}

/// A shipped directory with a helper and a core, and their hashes.
fn bundle(dir: &Path) -> (PathBuf, String, String) {
    let shipped = dir.join("shipped");
    std::fs::create_dir_all(&shipped).unwrap();
    std::fs::write(shipped.join(HELPER), "bundled helper").unwrap();
    std::fs::write(shipped.join(CORE), "bundled core").unwrap();
    let hash = |name| helper_api::executable_sha256(&shipped.join(name)).unwrap();
    let (helper, core) = (hash(HELPER), hash(CORE));
    (shipped, helper, core)
}

#[test]
fn bundle_checks_read_what_the_bundle_ships() {
    let dir = tempfile::tempdir().unwrap();
    let (shipped, helper, core) = bundle(dir.path());
    let check = BundleCheck::new(shipped.clone());
    assert_eq!(check.read(), Ok(Requirement { helper_sha256: helper, core_sha256: core }));

    std::fs::remove_file(shipped.join(HELPER)).unwrap();
    assert!(check.read().unwrap_err().contains(HELPER));
    std::fs::create_dir(shipped.join(HELPER)).unwrap();
    assert!(check.read().is_err());
    std::fs::remove_dir(shipped.join(HELPER)).unwrap();
    std::fs::write(shipped.join(HELPER), "bundled helper").unwrap();
    std::fs::remove_file(shipped.join(CORE)).unwrap();
    assert!(check.read().unwrap_err().contains(CORE));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helperd_of_another_build_or_core_gets_no_session_until_the_bundled_one_runs() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let (shipped, helper_sha256, core_sha256) = bundle(dir.path());
    let seen = Seen::new();
    let old = MockHelperd::of_build(&socket, &seen, "old", &core_sha256);
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone(), Some(BundleCheck::new(shipped)));
    until("outdated", || *helper.connection().borrow() == Connection::Mismatch).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0);
    assert_eq!(helper.stop().await.unwrap_err(), ErrorKind::HelperNotConnected.into());
    old.kill(&socket).await;

    let checked = seen.infos.load(Ordering::SeqCst);
    let other_core = MockHelperd::of_build(&socket, &seen, &helper_sha256, "another core");
    until("the other core checked twice", || seen.infos.load(Ordering::SeqCst) > checked + 1).await;
    assert_eq!(*helper.connection().borrow(), Connection::Mismatch);
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0);
    other_core.kill(&socket).await;

    let _helperd = MockHelperd::of_build(&socket, &seen, &helper_sha256, &core_sha256);
    until("connected", || is_connected(&helper)).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_bundle_opens_no_session() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new();
    let _helperd = MockHelperd::start(&socket, &seen);
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone(), Some(BundleCheck::new(dir.path().join("missing"))));
    until("unreachable", || matches!(&*helper.connection().borrow(), Connection::Unreachable(e) if e.starts_with("reading the bundled helper"))).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_never_reaches_the_next_helperd_on_the_same_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new();
    let first = MockHelperd::start(&socket, &seen);
    let mut client = helper_api::connect(&socket).await.unwrap();
    client.get_info(Empty {}).await.unwrap();
    first.kill(&socket).await;
    let next = Seen::new();
    let _next = MockHelperd::start(&socket, &next);
    for _ in 0..3 {
        assert!(client.get_info(Empty {}).await.is_err());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(client.open_gui_session(Empty {}).await.is_err());
    assert_eq!(next.sessions.load(Ordering::SeqCst), 0);
}
