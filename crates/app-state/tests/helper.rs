//! The helperd connection against a mock helperd that can die and come back.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_state::helper::{Connection, Helper};
use helper_api::proto::helper_server::{Helper as HelperRpc, HelperServer};
use helper_api::proto::{self, Empty};
use tokio::sync::mpsc;
use tokio_stream::{Stream, StreamExt};
use tokio_stream::wrappers::{ReceiverStream, UnixListenerStream};
use tonic::{Request, Response, Status};

#[derive(Clone, Default)]
struct Seen {
    started: Arc<Mutex<Vec<String>>>,
    /// Open HoldSystemProxy calls.
    leases: Arc<AtomicUsize>,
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
        let profile = request.into_inner().profile;
        if profile == "bad" {
            return Err(Status::invalid_argument("config check failed: nope"));
        }
        self.seen.started.lock().unwrap().push(profile);
        Ok(Response::new(proto::Status { state: proto::CoreState::Started.into(), ..Default::default() }))
    }
    async fn restart(&self, _: Request<Empty>) -> Result<Response<proto::Status>, Status> {
        Err(Status::unimplemented("mock"))
    }
    async fn stop(&self, _: Request<Empty>) -> Result<Response<proto::Status>, Status> {
        Ok(Response::new(proto::Status::default()))
    }
    async fn get_working_directory(&self, _: Request<Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        Ok(Response::new(proto::WorkingDirectory { path: "/work".into(), size: 4096 }))
    }
    async fn clean_working_directory(&self, _: Request<Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        Err(Status::failed_precondition("stop the core first"))
    }
    type HoldSystemProxyStream = Stream_<proto::SystemProxyState>;
    async fn hold_system_proxy(&self, _: Request<Empty>) -> Result<Response<Self::HoldSystemProxyStream>, Status> {
        let leases = self.seen.leases.clone();
        leases.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let state = proto::SystemProxyState { requested: true, applied: vec!["Wi-Fi".into()], error: String::new() };
            let _ = tx.send(Ok(state)).await;
            tx.closed().await;
            leases.fetch_sub(1, Ordering::SeqCst);
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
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

#[tokio::test(flavor = "multi_thread")]
async fn reconnects_and_keeps_the_lease_while_the_switch_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let socket: PathBuf = dir.path().join("helperd.sock");
    let seen = Seen::default();
    let helper = Helper::spawn(&tokio::runtime::Handle::current(), socket.clone(), false);

    until("not installed", || *helper.connection().borrow() == Connection::NotInstalled).await;
    assert!(helper.start("{}".into()).await.unwrap_err().contains("not connected"));

    let helperd = MockHelperd::start(&socket, &seen, "1");
    until("connected", || connected_version(&helper).as_deref() == Some("1")).await;

    // Commands go through; helperd's errors come back as their message.
    let status = helper.start("profile text".into()).await.unwrap();
    assert_eq!(status.state(), proto::CoreState::Started);
    assert_eq!(*seen.started.lock().unwrap(), ["profile text"]);
    assert_eq!(helper.start("bad".into()).await.unwrap_err(), "config check failed: nope");
    assert_eq!(helper.working_directory().await.unwrap().size, 4096);
    assert_eq!(helper.clean_working_directory().await.unwrap_err(), "stop the core first");
    // A call the installed helper predates.
    assert_eq!(helper.restart().await.unwrap_err(), "Helper 版本较旧，更新后才能用");

    // The switch takes and releases the lease.
    assert_eq!(seen.leases.load(Ordering::SeqCst), 0);
    helper.set_system_proxy(true);
    until("lease held", || seen.leases.load(Ordering::SeqCst) == 1).await;
    until("proxy state", || helper.system_proxy().borrow().as_ref().is_some_and(|s| s.applied == ["Wi-Fi"])).await;
    helper.set_system_proxy(false);
    until("lease released", || seen.leases.load(Ordering::SeqCst) == 0).await;
    assert_eq!(*helper.system_proxy().borrow(), None);

    // helperd dies and comes back (launchd KeepAlive): reconnect and take the lease again.
    helper.set_system_proxy(true);
    until("lease held", || seen.leases.load(Ordering::SeqCst) == 1).await;
    helperd.kill(&socket);
    until("noticed", || connected_version(&helper).is_none()).await;
    let after = Seen::default();
    let _helperd = MockHelperd::start(&socket, &after, "2");
    until("reconnected", || connected_version(&helper).as_deref() == Some("2")).await;
    until("lease taken again", || after.leases.load(Ordering::SeqCst) == 1).await;
}
