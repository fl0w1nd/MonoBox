use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_state::helper::{Connection, Helper, HelperMatch, Mismatch, Requirement, RunConfig};
use app_state::installer::{BundleCheck, CORE, HELPER, HELPER_VERSION};
use app_state::{Error, ErrorKind};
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
    running_config: Arc<Mutex<Option<proto::RunningConfig>>>,
    sessions: Arc<AtomicUsize>,
    infos: Arc<AtomicUsize>,
}

#[derive(Debug, Clone, PartialEq)]
enum Write {
    Apply(Option<bool>, Option<bool>, Option<String>),
    ResetFailed,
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
    fn new(desired_switches: proto::Switches) -> Self {
        let status = proto::Status { invocation_id: 7, desired_switches: Some(desired_switches), ..Default::default() };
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
            running_config: Default::default(),
        }
    }
}

struct Mock {
    seen: Seen,
    version: String,
    executable_sha256: String,
    core_sha256: String,
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl HelperRpc for Mock {
    async fn get_info(&self, _: Request<Empty>) -> Result<Response<proto::Info>, Status> {
        self.seen.infos.fetch_add(1, Ordering::SeqCst);
        Ok(Response::new(proto::Info {
            version: self.version.clone(),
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
    async fn stop_core(&self, _: Request<Empty>) -> Result<Response<proto::StopCoreReply>, Status> {
        self.seen.writes.lock().unwrap().push(Write::StopCore);
        if let Some(error) = self.seen.stop_core_error.lock().unwrap().clone() {
            return Err(Status::internal(error));
        }
        self.seen.status.send_modify(|status| {
            status.state = proto::CoreState::Stopped.into();
            status.desired_switches = Some(proto::Switches::default());
        });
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
    async fn apply(&self, request: Request<proto::ApplyRequest>) -> Result<Response<Empty>, Status> {
        let request = request.into_inner();
        let config = request.config_json.clone();
        self.seen.writes.lock().unwrap().push(Write::Apply(request.enable_system_proxy, request.enable_tun_mode, config.clone()));
        self.seen.profile_ids.lock().unwrap().push(request.profile_id.clone());
        let _ = self.seen.gate.subscribe().wait_for(|open| *open).await;
        if config.as_deref() == Some("bad") {
            return Err(Status::invalid_argument("config_json and overrides must be set together"));
        }
        self.seen.status.send_modify(|status| {
            let desired_switches = status.desired_switches.get_or_insert_default();
            desired_switches.system_proxy = request.enable_system_proxy.unwrap_or(desired_switches.system_proxy);
            desired_switches.tun = request.enable_tun_mode.unwrap_or(desired_switches.tun);
        });
        Ok(Response::new(Empty {}))
    }
    async fn reset_failed(&self, _: Request<Empty>) -> Result<Response<proto::Status>, Status> {
        self.seen.writes.lock().unwrap().push(Write::ResetFailed);
        Ok(Response::new(self.seen.status.borrow().clone()))
    }
    async fn get_working_directory(&self, _: Request<Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        Ok(Response::new(proto::WorkingDirectory { path: "/work".into(), size_bytes: 4096 }))
    }
    async fn clear_working_directory_contents(&self, _: Request<Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        self.seen.writes.lock().unwrap().push(Write::Clean);
        self.seen.status.send_modify(|status| {
            status.desired_switches = Some(OFF);
            status.state = proto::CoreState::Stopped.into();
        });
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
    fn start(socket: &Path, seen: &Seen, version: &str) -> Self {
        Self::of_build(socket, seen, version, "", "")
    }

    fn of_build(socket: &Path, seen: &Seen, version: &str, executable_sha256: &str, core_sha256: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mock = Mock { seen: seen.clone(), version: version.into(), executable_sha256: executable_sha256.into(), core_sha256: core_sha256.into() };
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

fn connected_version(helper: &Helper) -> Option<String> {
    match &*helper.connection().borrow() {
        Connection::Connected { version, .. } => Some(version.clone()),
        _ => None,
    }
}

fn desired_switches(helper: &Helper) -> Option<proto::Switches> {
    match &*helper.connection().borrow() {
        Connection::Connected { status, .. } => status.desired_switches,
        _ => None,
    }
}

fn events(helper: &Helper) -> Option<usize> {
    helper.events().borrow().as_ref().map(|i| i.items.len())
}

fn proxy_applied(helper: &Helper) -> Option<usize> {
    helper.system_proxy().borrow().as_ref().map(|s| s.applied.len())
}

const OFF: proto::Switches = proto::Switches { system_proxy: false, tun: false };
const PROXY: proto::Switches = proto::Switches { system_proxy: true, tun: false };

#[tokio::test(flavor = "multi_thread")]
async fn reconnects_and_follows_the_switches_helperd_keeps() {
    let dir = tempfile::tempdir().unwrap();
    let socket: PathBuf = transport::endpoint(dir.path());
    let seen = Seen::new(OFF);
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone(), None);

    until("not installed", || *helper.connection().borrow() == Connection::EndpointMissing).await;
    assert_eq!(helper.switch_on(Some(true), None, config("a")).await.unwrap_err().kind(), &ErrorKind::HelperNotConnected);
    let idle_proxy = if cfg!(windows) { Some(0) } else { None };
    until("proxy initialized", || proxy_applied(&helper) == idle_proxy).await;

    let helperd = MockHelperd::start(&socket, &seen, "1");
    until("connected", || connected_version(&helper).as_deref() == Some("1")).await;
    assert_eq!(desired_switches(&helper), Some(OFF));
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1, "a session is held while connected");

    helper.switch_on(Some(true), None, config("a")).await.unwrap();
    seen.status.send_modify(|status| status.state = proto::CoreState::Running.into());
    seen.proxy.send_replace(proto::SystemProxyState { settled: true, applied: vec!["Wi-Fi".into()] });
    assert_eq!(helper.working_directory().await.unwrap().size_bytes, 4096);

    // The switches are helperd's; the status and the proxy state follow them.
    // The mock has no bound overrides; Windows keeps its local proxy inactive.
    let applied_proxy = if cfg!(windows) { Some(0) } else { Some(1) };
    until("switched on", || desired_switches(&helper) == Some(PROXY) && proxy_applied(&helper) == applied_proxy).await;
    until("record read", || events(&helper) == Some(0)).await;
    let crash = proto::Event { kind: proto::EventKind::CoreExitedUnexpectedly.into(), start_time_ms: 1, end_time_ms: Some(2), ..Default::default() };
    seen.events.send_replace(proto::Events { items: vec![crash] });
    until("record update", || events(&helper) == Some(1)).await;
    // helperd dies and comes back (launchd KeepAlive) with the switches it saved.
    helperd.kill(&socket).await;
    until("noticed", || connected_version(&helper).is_none() && proxy_applied(&helper) == idle_proxy && events(&helper).is_none()).await;
    let after = Seen::new(PROXY);
    let _helperd = MockHelperd::start(&socket, &after, "2");
    until("reconnected", || connected_version(&helper).as_deref() == Some("2")).await;
    until("switches read again", || desired_switches(&helper) == Some(PROXY)).await;
    until("session opened again", || after.sessions.load(Ordering::SeqCst) == 1).await;

    helper.stop_core().await.unwrap();
    until("quit", || core_state(&helper) == Some(proto::CoreState::Stopped) && desired_switches(&helper) == Some(OFF)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_a_running_config_past_the_default_message_limit() {
    let seen = Seen::new(PROXY);
    let (_dir, _helperd, helper) = connected(&seen).await;
    let error = helper.running_config().await.unwrap_err();
    assert_eq!((error.kind(), error.detail()), (&ErrorKind::CoreNotRunning, None));

    let large = format!("{{\"outbounds\": [{}]}}", vec![r#"{"type": "direct"}"#; 300_000].join(","));
    assert!(large.len() > 4 << 20);
    let running = proto::RunningConfig { profile_id: "1".into(), config_json: large.clone(), runtime_json: large };
    *seen.running_config.lock().unwrap() = Some(running.clone());
    assert_eq!(helper.running_config().await.unwrap(), running);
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

fn apply(system_proxy: Option<bool>, tun: Option<bool>, config: Option<&str>) -> Write {
    Write::Apply(system_proxy, tun, config.map(str::to_owned))
}

fn writes(seen: &Seen) -> Vec<Write> {
    seen.writes.lock().unwrap().clone()
}

async fn connected(seen: &Seen) -> (tempfile::TempDir, MockHelperd, Helper) {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let helperd = MockHelperd::start(&socket, seen, "1");
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket, None);
    until("connected", || connected_version(&helper).is_some()).await;
    (dir, helperd, helper)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_config_goes_alone_on_each_connection_and_each_change_latest_only() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new(OFF);
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone(), None);
    helper.publish_config(config("a"));
    helper.publish_config(config("b"));
    let helperd = MockHelperd::start(&socket, &seen, "1");
    until("sent", || writes(&seen) == [apply(None, None, Some("b"))]).await;

    helper.publish_config(config("b"));
    helper.publish_config(config("c"));
    until("change sent", || writes(&seen).len() == 2).await;
    assert_eq!(writes(&seen)[1], apply(None, None, Some("c")));

    helperd.kill(&socket).await;
    let next = Seen::new(OFF);
    let _helperd = MockHelperd::start(&socket, &next, "2");
    until("sent again", || writes(&next) == [apply(None, None, Some("c"))]).await;

    helper.publish_config(config("bad"));
    until("reported", || helper.config_failure().borrow().is_some()).await;
    assert_eq!(helper.config_failure().borrow().as_ref().and_then(Error::detail), Some("config_json and overrides must be set together"));
    helper.publish_config(config("d"));
    until("cleared", || helper.config_failure().borrow().is_none()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_connection_gets_only_the_latest_config() {
    let seen = Seen::new(OFF);
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.publish_config(config("a"));
    until("sent", || writes(&seen).len() == 1).await;
    // The writer is held on a request while the connection is replaced and another config is published.
    seen.gate.send_replace(false);
    let on = helper.switch_on(Some(true), None, config("a"));
    until("in flight", || writes(&seen).len() == 2).await;
    seen.status_end.send_replace(());
    until("reconnected", || seen.status_opens.load(Ordering::SeqCst) == 2 && connected_version(&helper).is_some()).await;
    helper.publish_config(config("b"));
    seen.gate.send_replace(true);
    on.await.unwrap();
    until("latest sent", || writes(&seen).len() == 3).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(writes(&seen), [apply(None, None, Some("a")), apply(Some(true), None, Some("a")), apply(None, None, Some("b"))]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_connection_does_not_put_the_config_ahead_of_a_queued_request() {
    let seen = Seen::new(OFF);
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.publish_config(config("a"));
    until("sent", || writes(&seen).len() == 1).await;
    seen.gate.send_replace(false);
    let on = helper.switch_on(Some(true), None, config("a"));
    until("in flight", || writes(&seen).len() == 2).await;
    seen.status_end.send_replace(());
    until("reconnected", || seen.status_opens.load(Ordering::SeqCst) == 2 && connected_version(&helper).is_some()).await;
    let stop_core = helper.stop_core();
    seen.gate.send_replace(true);
    on.await.unwrap();
    stop_core.await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(writes(&seen), [apply(None, None, Some("a")), apply(Some(true), None, Some("a")), Write::StopCore]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switch_turned_on_carries_its_own_config_and_one_turned_off_none() {
    let seen = Seen::new(OFF);
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.switch_on(Some(true), None, config("a")).await.unwrap();
    // The config it carried is the published one: the same again sends nothing.
    helper.publish_config(config("a"));
    helper.publish_config(config("b"));
    until("config sent", || writes(&seen).len() == 2).await;
    // The config read for the switch goes, not the one published before it.
    helper.switch_on(None, Some(true), config("c")).await.unwrap();
    helper.switch_off(Some(false), None).await.unwrap();
    // Clearing with a switch on is one request; helperd turns the switches off.
    seen.status.send_modify(|status| status.state = proto::CoreState::Running.into());
    helper.clear_working_directory_contents().await.unwrap();
    until("switched off", || desired_switches(&helper) == Some(OFF)).await;
    assert_eq!(
        writes(&seen),
        [
            apply(Some(true), None, Some("a")),
            apply(None, None, Some("b")),
            apply(None, Some(true), Some("c")),
            apply(Some(false), None, None),
            Write::Clean,
        ]
    );
    let id = DEFAULT_ID.to_string();
    assert_eq!(*seen.profile_ids.lock().unwrap(), [id.clone(), id.clone(), id, String::new()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switch_turned_on_runs_the_profile_as_it_is_on_disk() {
    let data = tempfile::tempdir().unwrap();
    let mut profiles = Profiles::open(data.path()).unwrap();
    let id = profiles.create("a", Source::Local, &Checked::new("{}".into()).unwrap()).unwrap();
    let settings = Settings { selected_profile_id: Some(id), ..Settings::default() };
    let seen = Seen::new(OFF);
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.publish_config(profiles.run_config(&settings).unwrap());
    until("published", || writes(&seen).len() == 1).await;
    // Edited by another program, then a switch turned on.
    std::fs::write(profiles.content_path(id), r#"{"log": {}}"#).unwrap();
    helper.switch_on(Some(true), None, profiles.run_config(&settings).unwrap()).await.unwrap();
    assert_eq!(writes(&seen), [apply(None, None, Some("{}")), apply(Some(true), None, Some(r#"{"log": {}}"#))]);
    assert_eq!(*seen.profile_ids.lock().unwrap(), [id.to_string(), id.to_string()]);
    std::fs::remove_file(profiles.content_path(id)).unwrap();
    assert!(profiles.run_config(&settings).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_and_configs_go_in_the_order_they_were_made() {
    let seen = Seen::new(OFF);
    let (_dir, _helperd, helper) = connected(&seen).await;
    // Hold the writer on a request in flight while the next ones queue.
    seen.gate.send_replace(false);
    let first = helper.switch_on(Some(true), None, config("a"));
    until("in flight", || writes(&seen).len() == 1).await;
    let off = helper.switch_off(Some(false), None);
    helper.publish_config(config("b"));
    helper.publish_config(config("c"));
    let on = helper.switch_on(None, Some(true), config("d"));
    let clear = helper.reset_failed();
    helper.publish_config(config("e"));
    seen.gate.send_replace(true);
    let results = tokio::join!(clear, on, off, first);
    assert_eq!(results, (Ok(()), Ok(()), Ok(()), Ok(())));
    until("last config sent", || writes(&seen).len() == 5).await;
    assert_eq!(
        writes(&seen),
        [
            apply(Some(true), None, Some("a")),
            apply(Some(false), None, None),
            // The configs published before the switch are replaced by the one it carries.
            apply(None, Some(true), Some("d")),
            Write::ResetFailed,
            apply(None, None, Some("e")),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_config_before_a_request_without_one_goes_first() {
    let seen = Seen::new(OFF);
    let (_dir, _helperd, helper) = connected(&seen).await;
    seen.gate.send_replace(false);
    let first = helper.switch_on(Some(true), None, config("a"));
    until("in flight", || writes(&seen).len() == 1).await;
    helper.publish_config(config("b"));
    let clear = helper.reset_failed();
    let off = helper.switch_off(Some(false), None);
    seen.gate.send_replace(true);
    let results = tokio::join!(first, clear, off);
    assert_eq!(results, (Ok(()), Ok(()), Ok(())));
    assert_eq!(writes(&seen), [apply(Some(true), None, Some("a")), apply(None, None, Some("b")), Write::ResetFailed, apply(Some(false), None, None)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_sent_after_a_stop_core_succeeds() {
    let seen = Seen::new(PROXY);
    let (_dir, _helperd, helper) = connected(&seen).await;
    *seen.stop_core_error.lock().unwrap() = Some("busy".into());
    assert_eq!(helper.stop_core().await.unwrap_err().detail(), Some("busy"));
    // A failed one leaves the writer going.
    helper.switch_on(Some(true), None, config("a")).await.unwrap();
    *seen.stop_core_error.lock().unwrap() = None;
    helper.stop_core().await.unwrap();
    // The writer has ended: these are refused without reaching helperd.
    helper.publish_config(config("b"));
    assert_eq!(helper.switch_off(Some(false), None).await.unwrap_err().detail(), Some("the request queue is closed"));
    assert_eq!(writes(&seen), [Write::StopCore, apply(Some(true), None, Some("a")), Write::StopCore]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_leaves_the_system_proxy_or_dns_fails_and_can_be_tried_again() {
    let seen = Seen::new(PROXY);
    let (_dir, _helperd, helper) = connected(&seen).await;
    let not_restored = |setting: proto::SystemSetting, error: &str| proto::NotRestored { setting: setting.into(), error: error.into() };
    *seen.not_restored.lock().unwrap() = vec![
        not_restored(proto::SystemSetting::SystemProxy, "SCPreferencesCommitChanges failed"),
        not_restored(proto::SystemSetting::SystemDns, "SCDynamicStoreRemoveValue failed"),
    ];
    let error = helper.stop_core().await.unwrap_err();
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
    assert!(helper.stop_core().await.is_err());
}

#[cfg(not(windows))]
async fn proxy_resubscribes(end: Result<(), Status>) {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new(OFF);
    *seen.proxy_end.lock().unwrap() = Some(end);
    let _helperd = MockHelperd::start(&socket, &seen, "1");
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket, None);
    until("proxy resubscribed", || seen.proxy_opens.load(Ordering::SeqCst) == 2 && proxy_applied(&helper) == Some(0)).await;
    assert_eq!(connected_version(&helper).as_deref(), Some("1"));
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

fn info(version: &str, executable_sha256: &str, core_sha256: &str) -> proto::Info {
    proto::Info { version: version.into(), pid: 1, executable_sha256: executable_sha256.into(), core_sha256: core_sha256.into() }
}

#[test]
fn a_release_matches_the_helper_by_version_and_the_core_by_hash() {
    let requirement = Requirement { helper: HelperMatch::Version("1.2.0".into()), core_sha256: "core".into() };
    assert_eq!(requirement.check(&info("1.2.0", "any build", "core")), Ok(()));
    assert_eq!(requirement.check(&info("1.2.0", "another build", "core")), Ok(()));
    assert_eq!(requirement.check(&info("1.1.0", "any build", "core")), Err(Mismatch::HelperVersion));
    assert_eq!(requirement.check(&info("1.2.0", "any build", "older core")), Err(Mismatch::Core));
    assert_eq!(requirement.check(&info("1.2.0", "any build", "")), Err(Mismatch::Core), "a helperd that predates core_sha256");
}

#[test]
fn a_debug_build_matches_the_helper_executable_and_the_core() {
    let requirement = Requirement { helper: HelperMatch::Executable { sha256: "build".into() }, core_sha256: "core".into() };
    assert_eq!(requirement.check(&info("1.2.0", "build", "core")), Ok(()));
    assert_eq!(requirement.check(&info("9.9.9", "build", "core")), Ok(()));
    assert_eq!(requirement.check(&info("1.2.0", "another build", "core")), Err(Mismatch::HelperExecutable));
    assert_eq!(requirement.check(&info("1.2.0", "build", "older core")), Err(Mismatch::Core));
    assert_eq!(requirement.check(&info("1.2.0", "build", "")), Err(Mismatch::Core));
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
    assert_eq!(
        BundleCheck::release(shipped.clone()).read(),
        Ok(Requirement { helper: HelperMatch::Version(HELPER_VERSION.into()), core_sha256: core.clone() })
    );
    assert_eq!(BundleCheck::debug(shipped.clone()).read(), Ok(Requirement { helper: HelperMatch::Executable { sha256: helper }, core_sha256: core }));

    std::fs::remove_file(shipped.join(HELPER)).unwrap();
    assert!(BundleCheck::release(shipped.clone()).read().unwrap_err().contains(HELPER), "a release reads no helper hash but needs the file");
    std::fs::create_dir(shipped.join(HELPER)).unwrap();
    assert!(BundleCheck::release(shipped.clone()).read().is_err());
    std::fs::remove_dir(shipped.join(HELPER)).unwrap();
    std::fs::write(shipped.join(HELPER), "bundled helper").unwrap();
    std::fs::remove_file(shipped.join(CORE)).unwrap();
    assert!(BundleCheck::release(shipped.clone()).read().unwrap_err().contains(CORE));
    assert!(BundleCheck::debug(shipped).read().unwrap_err().contains(CORE));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helperd_of_another_build_gets_no_session_until_the_bundled_one_runs() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let (shipped, helper_sha256, core_sha256) = bundle(dir.path());
    let seen = Seen::new(PROXY);
    let old = MockHelperd::of_build(&socket, &seen, "1", "old", &core_sha256);
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone(), Some(BundleCheck::debug(shipped)));
    until("outdated", || *helper.connection().borrow() == Connection::Mismatch { version: "1".into() }).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0, "the saved switches are not resumed");
    assert_eq!(helper.switch_off(Some(false), Some(false)).await.unwrap_err(), ErrorKind::HelperNotConnected.into());

    old.kill(&socket).await;
    let _helperd = MockHelperd::of_build(&socket, &seen, "2", &helper_sha256, &core_sha256);
    until("connected", || connected_version(&helper).as_deref() == Some("2")).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_connects_to_a_helperd_of_its_version_and_core_whatever_its_build() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let (shipped, _, core_sha256) = bundle(dir.path());
    let seen = Seen::new(OFF);
    let check = || Some(BundleCheck::release(shipped.clone()));

    // An older helperd: no core reported.
    let old = MockHelperd::of_build(&socket, &seen, HELPER_VERSION, "old", "");
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone(), check());
    until("no core", || *helper.connection().borrow() == Connection::Mismatch { version: HELPER_VERSION.into() }).await;
    old.kill(&socket).await;

    let checked = seen.infos.load(Ordering::SeqCst);
    let other_core = MockHelperd::of_build(&socket, &seen, HELPER_VERSION, "old", "another core");
    until("the other core checked", || seen.infos.load(Ordering::SeqCst) > checked).await;
    until("the other core checked again", || seen.infos.load(Ordering::SeqCst) > checked + 1).await;
    assert!(matches!(*helper.connection().borrow(), Connection::Mismatch { .. }));
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0);
    other_core.kill(&socket).await;

    let other_version = MockHelperd::of_build(&socket, &seen, "0.0.0-other", "old", &core_sha256);
    until("another version", || *helper.connection().borrow() == Connection::Mismatch { version: "0.0.0-other".into() }).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0);
    other_version.kill(&socket).await;

    // Same version and core, another helper executable: an app-only update.
    let _helperd = MockHelperd::of_build(&socket, &seen, HELPER_VERSION, "old", &core_sha256);
    until("connected", || connected_version(&helper).as_deref() == Some(HELPER_VERSION)).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_bundle_opens_no_session() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new(OFF);
    let _helperd = MockHelperd::start(&socket, &seen, "1");
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone(), Some(BundleCheck::release(dir.path().join("missing"))));
    until("unreachable", || matches!(&*helper.connection().borrow(), Connection::Unreachable(e) if e.starts_with("reading the bundled helper"))).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_never_reaches_the_next_helperd_on_the_same_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new(OFF);
    let first = MockHelperd::start(&socket, &seen, "1");
    let mut client = helper_api::connect(&socket).await.unwrap();
    assert_eq!(client.get_info(Empty {}).await.unwrap().into_inner().version, "1");
    first.kill(&socket).await;
    let next = Seen::new(OFF);
    let _next = MockHelperd::start(&socket, &next, "2");
    for _ in 0..3 {
        assert!(client.get_info(Empty {}).await.is_err());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(client.open_gui_session(Empty {}).await.is_err());
    assert_eq!(next.sessions.load(Ordering::SeqCst), 0);
}
