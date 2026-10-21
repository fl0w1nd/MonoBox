//! The GUI control plane end to end: a client on the Unix socket, helperd's service, a real
//! sing-box (skipped when `.cache/bin/sing-box` is missing), and an in-memory proxy store.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use helper_api::proto::{self, CoreState};
use helperd::core::SingBox;
use helperd::service::{HelperServer, HelperService, incoming, listen};
use lifecycle::proxy::{NetworkService, ProxyController, ProxyDict, ProxyStore, StoreError};
use lifecycle::state_file::JsonFile;
use lifecycle::supervisor::{Policy, Supervisor};
use lifecycle::system_proxy::SystemProxy;
use serde_json::json;
use tokio_stream::StreamExt;

const HOLD_SOCKET_ENV: &str = "HELPERD_TEST_HOLD_SOCKET";

fn binary() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box");
    path.exists().then_some(path)
}

#[derive(Clone, Default)]
struct Store(Arc<Mutex<BTreeMap<String, ProxyDict>>>);

impl Store {
    fn http_port(&self) -> Option<u64> {
        let services = self.0.lock().unwrap();
        let dict = &services["wifi"];
        (dict.get("HTTPEnable") == Some(&json!(1))).then(|| dict["HTTPPort"].as_u64().unwrap())
    }
}

impl ProxyStore for Store {
    fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
        Ok(self.0.lock().unwrap().keys().map(|id| NetworkService { id: id.clone(), name: id.clone() }).collect())
    }
    fn read(&self, id: &str) -> Result<Option<ProxyDict>, StoreError> {
        Ok(self.0.lock().unwrap().get(id).cloned())
    }
    fn write(&mut self, changes: &[(String, ProxyDict)]) -> Result<(), StoreError> {
        let mut services = self.0.lock().unwrap();
        for (id, dict) in changes {
            services.insert(id.clone(), dict.clone());
        }
        Ok(())
    }
}

fn uid() -> u32 {
    unsafe { libc::getuid() }
}

/// Serves helperd's control plane on `socket` for `owner`.
fn serve(dir: &Path, socket: &Path, owner: u32, binary: PathBuf) -> Store {
    let store = Store::default();
    store.0.lock().unwrap().insert("wifi".into(), ProxyDict::new());
    let journal = JsonFile::new(dir.join("proxy-journal.json"));
    let proxy = SystemProxy::new(ProxyController::new(store.clone(), journal));
    let core = Supervisor::spawn(
        SingBox { binary, work_dir: dir.to_owned() },
        proxy.hooks(),
        Policy::default(),
        dir,
        dir.join("core"),
    );
    proxy.spawn(core.status());
    let listener = listen(socket, owner).unwrap();
    let service = HelperServer::new(HelperService { core, proxy });
    tokio::spawn(tonic::transport::Server::builder().add_service(service).serve_with_incoming(incoming(listener, owner)));
    store
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

fn profile(port: u16) -> String {
    json!({
        "inbounds": [{"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": port, "set_system_proxy": true}],
        "outbounds": [{"type": "direct"}]
    })
    .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn gui_drives_the_core_and_the_proxy_follows_its_lease() {
    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helperd.sock");
    let store = serve(dir.path(), &socket, uid(), binary);
    let mode = std::fs::metadata(&socket).map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777).unwrap();
    assert_eq!(mode, 0o600);

    let mut client = helper_api::connect(&socket).await.unwrap();
    let info = client.get_info(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(info.pid, std::process::id());

    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(statuses.next().await.unwrap().unwrap().state(), CoreState::Stopped);

    // Start: the endpoint in the status reaches the core's API.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let status = client.start(proto::StartRequest { profile: profile(port) }).await.unwrap().into_inner();
    assert_eq!(status.state(), CoreState::Started);
    assert!(status.system_proxy_available);
    assert!(status.rewrites.iter().any(|r| r.contains("set_system_proxy")), "{:?}", status.rewrites);
    let api = status.api.clone().unwrap();
    let version = core_client::version(api.port as u16, &api.secret, Duration::from_secs(1)).await.unwrap();
    assert_eq!(version.version, status.core_version);

    // A rejected profile comes back as InvalidArgument and the core keeps running.
    let error = client.start(proto::StartRequest { profile: "{".into() }).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::InvalidArgument);

    // Lease held by this process: closing the call restores the proxy.
    let mut hold = client.hold_system_proxy(proto::Empty {}).await.unwrap().into_inner();
    let mut state = hold.next().await.unwrap().unwrap();
    while state.applied.is_empty() {
        state = hold.next().await.unwrap().unwrap();
    }
    assert!(state.requested && state.error.is_empty(), "{state:?}");
    assert_eq!(store.http_port(), Some(port.into()));
    drop(hold);
    eventually("restore after the call closed", || store.http_port().is_none()).await;

    // Lease held by another process that gets SIGKILLed: the kernel closes its socket.
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["lease_holder_child", "--exact", "--nocapture"])
        .env(HOLD_SOCKET_ENV, &socket)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    eventually("the child's lease", || store.http_port() == Some(port.into())).await;
    child.start_kill().unwrap();
    child.wait().await.unwrap();
    eventually("restore after the GUI died", || store.http_port().is_none()).await;

    // Stopping the core restores the proxy even while a lease is held.
    let mut hold = client.hold_system_proxy(proto::Empty {}).await.unwrap().into_inner();
    eventually("lease applied", || store.http_port().is_some()).await;
    let stopped = client.stop(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(stopped.state(), CoreState::Stopped);
    assert_eq!(store.http_port(), None, "restored before the core went away");
    // The stream starts with the state at subscribe time, which may predate this lease.
    let state = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = hold.next().await.unwrap().unwrap();
            if state.requested && state.applied.is_empty() {
                break state;
            }
        }
    })
    .await;
    assert!(state.is_ok(), "the lease outlived the core: still requested, nothing applied");
}

/// Run by the test above as a separate process; does nothing on its own.
#[tokio::test(flavor = "multi_thread")]
async fn lease_holder_child() {
    let Some(socket) = std::env::var_os(HOLD_SOCKET_ENV) else { return };
    let mut client = helper_api::connect(PathBuf::from(socket)).await.unwrap();
    let mut hold = client.hold_system_proxy(proto::Empty {}).await.unwrap().into_inner();
    while hold.next().await.is_some() {}
}

#[tokio::test(flavor = "multi_thread")]
async fn other_users_are_turned_away() {
    let Some(binary) = binary() else { return };
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helperd.sock");
    // Pretend the helper belongs to someone else; this process's UID is then a stranger.
    serve(dir.path(), &socket, uid() + 1, binary);
    let result = async { helper_api::connect(&socket).await?.get_info(proto::Empty {}).await.map_err(Into::into) };
    let result: Result<_, Box<dyn std::error::Error>> = tokio::time::timeout(Duration::from_secs(5), result).await.unwrap();
    assert!(result.is_err());
}
