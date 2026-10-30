//! The helperd connection against a mock helperd that can die and come back.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_state::helper::{Connection, Helper};
use app_state::profiles::Overrides;
use helper_api::proto::helper_server::{Helper as HelperRpc, HelperServer};
use helper_api::proto::{self, Empty};
use tokio::sync::watch;
use tokio_stream::{Stream, StreamExt};
use tokio_stream::wrappers::WatchStream;
use tonic::{Request, Response, Status};

#[derive(Clone)]
struct Seen {
    /// Profiles and preferred proxy ports applied with a switch on and a profile.
    started: Arc<Mutex<Vec<(String, u32)>>>,
    /// The status with the switches helperd keeps.
    status: Arc<watch::Sender<proto::Status>>,
    /// What it did with the system proxy.
    proxy: Arc<watch::Sender<proto::SystemProxyState>>,
    /// Sessions open.
    sessions: Arc<AtomicUsize>,
}

/// Counts a session while its stream lives.
struct Open(Arc<AtomicUsize>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Seen {
    fn new(switches: proto::Switches) -> Self {
        let status = proto::Status { generation: 7, switches: Some(switches), ..Default::default() };
        Self {
            started: Default::default(),
            status: Arc::new(watch::channel(status).0),
            proxy: Arc::new(watch::channel(Default::default()).0),
            sessions: Default::default(),
        }
    }
}

struct Mock {
    seen: Seen,
    version: String,
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl HelperRpc for Mock {
    async fn get_info(&self, _: Request<Empty>) -> Result<Response<proto::Info>, Status> {
        Ok(Response::new(proto::Info { version: self.version.clone(), pid: 1 }))
    }
    type SessionStream = Stream_<Empty>;
    async fn session(&self, _: Request<Empty>) -> Result<Response<Self::SessionStream>, Status> {
        self.seen.sessions.fetch_add(1, Ordering::SeqCst);
        let open = Open(Arc::clone(&self.seen.sessions));
        Ok(Response::new(Box::pin(tokio_stream::pending().map(move |item| {
            let _ = &open;
            item
        }))))
    }
    async fn suspend(&self, _: Request<Empty>) -> Result<Response<proto::Status>, Status> {
        self.seen.status.send_modify(|status| status.state = proto::CoreState::Stopped.into());
        self.seen.proxy.send_replace(proto::SystemProxyState::default());
        Ok(Response::new(self.seen.status.borrow().clone()))
    }
    type WatchStatusStream = Stream_<proto::Status>;
    async fn watch_status(&self, _: Request<Empty>) -> Result<Response<Self::WatchStatusStream>, Status> {
        Ok(Response::new(Box::pin(WatchStream::new(self.seen.status.subscribe()).map(Ok))))
    }
    async fn apply(&self, request: Request<proto::ApplyRequest>) -> Result<Response<proto::Status>, Status> {
        let request = request.into_inner();
        let switches = request.switches.unwrap_or_default();
        let on = switches.system_proxy || switches.tun;
        match request.profile {
            Some(profile) if profile == "bad" => return Err(Status::invalid_argument("配置校验失败：nope")),
            Some(profile) if on => self.seen.started.lock().unwrap().push((profile, request.overrides.unwrap_or_default().proxy_port)),
            None if on && self.seen.status.borrow().state() != proto::CoreState::Started => {
                return Err(Status::failed_precondition("无可用配置"));
            }
            _ => {}
        }
        let state = if on { proto::CoreState::Started } else { proto::CoreState::Stopped };
        self.seen.status.send_modify(|status| {
            status.state = state.into();
            status.switches = Some(switches);
        });
        let applied = if switches.system_proxy { vec!["Wi-Fi".into()] } else { Vec::new() };
        self.seen.proxy.send_replace(proto::SystemProxyState { settled: switches.system_proxy, applied, ..Default::default() });
        Ok(Response::new(self.seen.status.borrow().clone()))
    }
    async fn clear_error(&self, _: Request<Empty>) -> Result<Response<proto::Status>, Status> {
        Err(Status::unimplemented("mock"))
    }
    async fn get_working_directory(&self, _: Request<Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        Ok(Response::new(proto::WorkingDirectory { path: "/work".into(), size: 4096 }))
    }
    async fn clean_working_directory(&self, _: Request<Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        Err(Status::failed_precondition("核心仍在运行"))
    }
    type WatchSystemProxyStream = Stream_<proto::SystemProxyState>;
    async fn watch_system_proxy(&self, _: Request<Empty>) -> Result<Response<Self::WatchSystemProxyStream>, Status> {
        Ok(Response::new(Box::pin(WatchStream::new(self.seen.proxy.subscribe()).map(Ok))))
    }
    type WatchSystemDnsStream = Stream_<proto::SystemDnsState>;
    async fn watch_system_dns(&self, _: Request<Empty>) -> Result<Response<Self::WatchSystemDnsStream>, Status> {
        let state = proto::SystemDnsState { applied: vec!["Wi-Fi".into()], ..Default::default() };
        let stream = tokio_stream::once(Ok(state)).chain(tokio_stream::pending::<Result<proto::SystemDnsState, Status>>());
        Ok(Response::new(Box::pin(stream)))
    }
}

/// A helperd on its own runtime; `kill` drops every task and socket (or pipe) at once, like a
/// dead process.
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
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mock = Mock { seen: seen.clone(), version: version.into() };
        let incoming = {
            let _runtime = runtime.enter();
            transport::listen(socket)
        };
        runtime.spawn(tonic::transport::Server::builder().add_service(HelperServer::new(mock)).serve_with_incoming(incoming));
        Self { runtime: Some(runtime) }
    }

    fn kill(self, socket: &Path) {
        drop(self);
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

    /// A pipe name of its own per test directory.
    pub fn endpoint(dir: &Path) -> PathBuf {
        let name = dir.file_name().unwrap().to_string_lossy();
        format!(r"\\.\pipe\gpui-box-test-{name}").into()
    }

    /// Accepted pipe instances; a new instance waits for the next client after each.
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

fn switches(helper: &Helper) -> Option<proto::Switches> {
    match &*helper.connection().borrow() {
        Connection::Connected { status, .. } => status.switches,
        _ => None,
    }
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
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone());

    until("not installed", || *helper.connection().borrow() == Connection::NotInstalled).await;
    assert!(helper.apply(Some("{}".into()), &Overrides::default(), PROXY).await.unwrap_err().contains("Helper 未连接"));
    let idle_proxy = if cfg!(windows) { Some(0) } else { None };
    until("proxy initialized", || proxy_applied(&helper) == idle_proxy).await;

    let helperd = MockHelperd::start(&socket, &seen, "1");
    until("connected", || connected_version(&helper).as_deref() == Some("1")).await;
    assert_eq!(switches(&helper), Some(OFF));
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1, "a session is held while connected");

    // Commands go through; helperd's errors come back as their message.
    assert_eq!(helper.apply(None, &Overrides::default(), PROXY).await.unwrap_err(), "无可用配置");
    let status = helper.apply(Some("profile text".into()), &Overrides { proxy_port: 2080, ..Default::default() }, PROXY).await.unwrap();
    assert_eq!(status.state(), proto::CoreState::Started);
    assert_eq!(*seen.started.lock().unwrap(), [("profile text".to_owned(), 2080)]);
    assert_eq!(helper.apply(Some("bad".into()), &Overrides::default(), PROXY).await.unwrap_err(), "配置校验失败：nope");
    // Without a profile, the running one.
    helper.apply(None, &Overrides::default(), PROXY).await.unwrap();
    assert_eq!(seen.started.lock().unwrap().len(), 1);
    assert_eq!(helper.working_directory().await.unwrap().size, 4096);
    assert_eq!(helper.clean_working_directory().await.unwrap_err(), "核心仍在运行");
    // A call the installed helper predates.
    assert_eq!(helper.clear_error().await.unwrap_err(), "Helper 版本过旧");

    // The switches are helperd's; the status and the proxy state follow them.
    // The mock has no bound overrides; Windows keeps its local proxy inactive.
    let applied_proxy = if cfg!(windows) { Some(0) } else { Some(1) };
    until("switched on", || switches(&helper) == Some(PROXY) && proxy_applied(&helper) == applied_proxy).await;
    // Windows does not subscribe to the system DNS.
    let dns_applied = |helper: &Helper| helper.system_dns().borrow().as_ref().map(|d| d.applied.clone());
    let wifi = if cfg!(windows) { None } else { Some(vec!["Wi-Fi".to_owned()]) };
    until("dns state", || dns_applied(&helper) == wifi).await;

    // helperd dies and comes back (launchd KeepAlive) with the switches it saved.
    helperd.kill(&socket);
    until("noticed", || connected_version(&helper).is_none() && proxy_applied(&helper) == idle_proxy && helper.system_dns().borrow().is_none()).await;
    let after = Seen::new(PROXY);
    let _helperd = MockHelperd::start(&socket, &after, "2");
    until("reconnected", || connected_version(&helper).as_deref() == Some("2")).await;
    until("switches read again", || switches(&helper) == Some(PROXY)).await;
    until("session opened again", || after.sessions.load(Ordering::SeqCst) == 1).await;

    // Quitting: the core stops, the switches stay.
    let suspended = helper.suspend().await.unwrap();
    assert_eq!((suspended.state(), suspended.switches), (proto::CoreState::Stopped, Some(PROXY)));
}
