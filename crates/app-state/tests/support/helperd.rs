use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use helper_api::proto::helper_server::{Helper as HelperRpc, HelperServer};
use helper_api::proto::{self, Empty};
use tokio::sync::watch;
use tokio_stream::wrappers::WatchStream;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

#[derive(Clone)]
pub struct Seen {
    pub writes: Arc<Mutex<Vec<Write>>>,
    pub profile_ids: Arc<Mutex<Vec<String>>>,
    pub stop_core_error: Arc<Mutex<Option<String>>>,
    pub cleanup_failures: Arc<Mutex<Vec<proto::CleanupFailure>>>,
    pub gate: Arc<watch::Sender<bool>>,
    pub status: Arc<watch::Sender<proto::Status>>,
    pub status_opens: Arc<AtomicUsize>,
    pub status_end: Arc<watch::Sender<()>>,
    pub proxy: Arc<watch::Sender<proto::SystemProxyState>>,
    pub proxy_opens: Arc<AtomicUsize>,
    pub proxy_end: Arc<Mutex<Option<Result<(), Status>>>>,
    pub dns: Arc<watch::Sender<proto::SystemDnsState>>,
    pub startup: Arc<watch::Sender<Vec<proto::StartupOutput>>>,
    pub running_config: Arc<Mutex<Option<proto::RunningConfig>>>,
    pub sessions: Arc<AtomicUsize>,
    pub infos: Arc<AtomicUsize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Write {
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
    pub fn new() -> Self {
        let status = proto::Status { invocation_id: 7, ..Default::default() };
        Self {
            writes: Default::default(),
            profile_ids: Default::default(),
            stop_core_error: Default::default(),
            cleanup_failures: Default::default(),
            gate: Arc::new(watch::channel(true).0),
            status: Arc::new(watch::channel(status).0),
            status_opens: Default::default(),
            status_end: Arc::new(watch::channel(()).0),
            proxy: Arc::new(watch::channel(Default::default()).0),
            sessions: Default::default(),
            infos: Default::default(),
            proxy_opens: Default::default(),
            proxy_end: Default::default(),
            dns: Arc::new(watch::channel(Default::default()).0),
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
        let cleanup_failures = self.seen.cleanup_failures.lock().unwrap().clone();
        Ok(Response::new(proto::StopCoreReply { status: Some(self.seen.status.borrow().clone()), cleanup_failures }))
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

    async fn dismiss_leftover_proxy_error(&self, _: Request<Empty>) -> Result<Response<Empty>, Status> {
        self.seen.proxy.send_modify(|state| state.leftover_cleanup_error.clear());
        Ok(Response::new(Empty {}))
    }

    type WatchSystemDnsStream = Stream_<proto::SystemDnsState>;
    async fn watch_system_dns(&self, _: Request<Empty>) -> Result<Response<Self::WatchSystemDnsStream>, Status> {
        Ok(Response::new(Box::pin(WatchStream::new(self.seen.dns.subscribe()).map(Ok))))
    }

    type WatchStartupOutputStream = Stream_<proto::StartupOutput>;
    async fn watch_startup_output(&self, _: Request<Empty>) -> Result<Response<Self::WatchStartupOutputStream>, Status> {
        let mut sent = 0;
        let stream = WatchStream::new(self.seen.startup.subscribe()).filter_map(move |all| {
            let fresh = &all[sent.min(all.len())..];
            sent = all.len();
            let from = fresh.iter().rposition(|m| m.first_seq == 0).unwrap_or(0);
            let last = fresh.last()?;
            Some(Ok(proto::StartupOutput {
                invocation_id: last.invocation_id,
                first_seq: fresh[from].first_seq,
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

pub struct MockHelperd {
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
    pub fn start(socket: &Path, seen: &Seen) -> Self {
        Self::of_build(socket, seen, "", "")
    }

    pub fn of_build(socket: &Path, seen: &Seen, executable_sha256: &str, core_sha256: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mock = Mock { seen: seen.clone(), executable_sha256: executable_sha256.into(), core_sha256: core_sha256.into() };
        let incoming = {
            let _runtime = runtime.enter();
            transport::listen(socket)
        };
        runtime.spawn(tonic::transport::Server::builder().add_service(HelperServer::new(mock)).serve_with_incoming(incoming));
        Self { runtime: Some(runtime) }
    }

    pub async fn kill(mut self, socket: &Path) {
        let runtime = self.runtime.take().unwrap();
        tokio::task::spawn_blocking(move || runtime.shutdown_timeout(Duration::from_secs(5))).await.unwrap();
        let _ = std::fs::remove_file(socket);
    }
}

#[cfg(unix)]
pub mod transport {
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
pub mod transport {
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
