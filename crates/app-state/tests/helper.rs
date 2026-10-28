//! The helperd connection against a mock helperd that can die and come back.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_state::helper::{Connection, Helper};
use app_state::profiles::Overrides;
use helper_api::proto::helper_server::{Helper as HelperRpc, HelperServer};
use helper_api::proto::{self, Empty};
use tokio::sync::watch;
use tokio_stream::{Stream, StreamExt};
use tokio_stream::wrappers::{UnixListenerStream, WatchStream};
use tonic::{Request, Response, Status};

#[derive(Clone)]
struct Seen {
    /// Profiles and preferred proxy ports.
    started: Arc<Mutex<Vec<(String, u32)>>>,
    /// The switch helperd keeps, and what it did.
    proxy: Arc<watch::Sender<proto::SystemProxyState>>,
}

impl Seen {
    fn new(on: bool) -> Self {
        let state = proto::SystemProxyState { requested: on, ..Default::default() };
        Self { started: Default::default(), proxy: Arc::new(watch::channel(state).0) }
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
    type WatchStatusStream = Stream_<proto::Status>;
    async fn watch_status(&self, _: Request<Empty>) -> Result<Response<Self::WatchStatusStream>, Status> {
        let status = proto::Status { generation: 7, ..Default::default() };
        let stream = tokio_stream::once(Ok(status)).chain(tokio_stream::pending::<Result<proto::Status, Status>>());
        Ok(Response::new(Box::pin(stream)))
    }
    async fn start(&self, request: Request<proto::StartRequest>) -> Result<Response<proto::Status>, Status> {
        let request = request.into_inner();
        if request.profile == "bad" {
            return Err(Status::invalid_argument("配置校验失败：nope"));
        }
        self.seen.started.lock().unwrap().push((request.profile, request.overrides.unwrap_or_default().proxy_port));
        Ok(Response::new(proto::Status { state: proto::CoreState::Started.into(), ..Default::default() }))
    }
    async fn restart(&self, _: Request<Empty>) -> Result<Response<proto::Status>, Status> {
        Err(Status::unimplemented("mock"))
    }
    async fn stop(&self, _: Request<Empty>) -> Result<Response<proto::Status>, Status> {
        Ok(Response::new(proto::Status::default()))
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
    async fn set_system_proxy(&self, request: Request<proto::SetSystemProxyRequest>) -> Result<Response<proto::SystemProxyState>, Status> {
        let requested = request.into_inner().enabled;
        let applied = if requested { vec!["Wi-Fi".into()] } else { Vec::new() };
        let state = proto::SystemProxyState { requested, applied, error: String::new() };
        self.seen.proxy.send_replace(state.clone());
        Ok(Response::new(state))
    }
    type WatchSystemProxyStream = Stream_<proto::SystemProxyState>;
    async fn watch_system_proxy(&self, _: Request<Empty>) -> Result<Response<Self::WatchSystemProxyStream>, Status> {
        Ok(Response::new(Box::pin(WatchStream::new(self.seen.proxy.subscribe()).map(Ok))))
    }
    type WatchSystemDnsStream = Stream_<proto::SystemDnsState>;
    async fn watch_system_dns(&self, _: Request<Empty>) -> Result<Response<Self::WatchSystemDnsStream>, Status> {
        let state = proto::SystemDnsState { applied: vec!["Wi-Fi".into()], error: String::new() };
        let stream = tokio_stream::once(Ok(state)).chain(tokio_stream::pending::<Result<proto::SystemDnsState, Status>>());
        Ok(Response::new(Box::pin(stream)))
    }
}

/// A helperd on its own runtime; `kill` drops every task and socket at once, like a dead process.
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
        let _ = std::fs::remove_file(socket);
        let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mock = Mock { seen: seen.clone(), version: version.into() };
        runtime.spawn(async move {
            let listener = tokio::net::UnixListener::from_std(listener).unwrap();
            tonic::transport::Server::builder()
                .add_service(HelperServer::new(mock))
                .serve_with_incoming(UnixListenerStream::new(listener))
                .await
        });
        Self { runtime: Some(runtime) }
    }

    fn kill(self, socket: &Path) {
        drop(self);
        let _ = std::fs::remove_file(socket);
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

fn proxy_state(helper: &Helper) -> Option<(bool, usize)> {
    helper.system_proxy().borrow().as_ref().map(|s| (s.requested, s.applied.len()))
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnects_and_follows_the_switch_helperd_keeps() {
    let dir = tempfile::tempdir().unwrap();
    let socket: PathBuf = dir.path().join("helperd.sock");
    let seen = Seen::new(false);
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone());

    until("not installed", || *helper.connection().borrow() == Connection::NotInstalled).await;
    assert!(helper.start("{}".into(), &Overrides::default()).await.unwrap_err().contains("Helper 未连接"));
    assert_eq!(proxy_state(&helper), None);

    let helperd = MockHelperd::start(&socket, &seen, "1");
    until("connected", || connected_version(&helper).as_deref() == Some("1")).await;

    // Commands go through; helperd's errors come back as their message.
    let status = helper.start("profile text".into(), &Overrides { proxy_port: 2080, ..Default::default() }).await.unwrap();
    assert_eq!(status.state(), proto::CoreState::Started);
    assert_eq!(*seen.started.lock().unwrap(), [("profile text".to_owned(), 2080)]);
    assert_eq!(helper.start("bad".into(), &Overrides::default()).await.unwrap_err(), "配置校验失败：nope");
    assert_eq!(helper.working_directory().await.unwrap().size, 4096);
    assert_eq!(helper.clean_working_directory().await.unwrap_err(), "核心仍在运行");
    // A call the installed helper predates.
    assert_eq!(helper.restart().await.unwrap_err(), "Helper 版本过旧");
    assert_eq!(helper.clear_error().await.unwrap_err(), "Helper 版本过旧");

    // The switch is helperd's; the state follows it.
    until("proxy state", || proxy_state(&helper) == Some((false, 0))).await;
    let state = helper.set_system_proxy(true).await.unwrap();
    assert!(state.requested);
    until("switched on", || proxy_state(&helper) == Some((true, 1))).await;
    until("dns state", || helper.system_dns().borrow().as_ref().is_some_and(|d| d.applied == ["Wi-Fi"])).await;

    // helperd dies and comes back (launchd KeepAlive) with the switch it saved.
    helperd.kill(&socket);
    until("noticed", || connected_version(&helper).is_none() && proxy_state(&helper).is_none() && helper.system_dns().borrow().is_none()).await;
    let after = Seen::new(true);
    let _helperd = MockHelperd::start(&socket, &after, "2");
    until("reconnected", || connected_version(&helper).as_deref() == Some("2")).await;
    until("switch read again", || proxy_state(&helper) == Some((true, 0))).await;
}
