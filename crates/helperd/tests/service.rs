//! The GUI control plane end to end: a client on the Unix socket, helperd's service, a real
//! sing-box (skipped when `.cache/bin/sing-box` is missing), and an in-memory settings store.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use helper_api::proto::{self, CoreState};
use helperd::core::SingBox;
use helperd::service::{HelperServer, HelperService};
use helperd::uds::{incoming, listen};
use lifecycle::dns::Dns;
use lifecycle::proxy::Proxies;
use lifecycle::service_settings::{Controller, Dict, NetworkService, SettingsStore, StoreError};
use lifecycle::state_file::JsonFile;
use lifecycle::supervisor::{Handle, Policy, Supervisor};
use lifecycle::system_setting::SystemSetting;
use serde_json::json;
use tokio_stream::StreamExt;

fn binary() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box");
    path.exists().then_some(path)
}

#[derive(Clone, Default)]
/// `Proxies` only: the profiles here have no tun inbound, so DNS is never written.
struct Store(Arc<Mutex<BTreeMap<String, Dict>>>);

impl Store {
    fn http_port(&self) -> Option<u64> {
        let services = self.0.lock().unwrap();
        let dict = &services["wifi"];
        (dict.get("HTTPEnable") == Some(&json!(1))).then(|| dict["HTTPPort"].as_u64().unwrap())
    }
}

impl SettingsStore for Store {
    fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
        Ok(self.0.lock().unwrap().keys().map(|id| NetworkService { id: id.clone(), name: id.clone() }).collect())
    }
    fn read(&self, entity: &str, id: &str) -> Result<Option<Dict>, StoreError> {
        assert_eq!(entity, "Proxies");
        Ok(self.0.lock().unwrap().get(id).cloned())
    }
    fn write(&mut self, entity: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
        assert_eq!(entity, "Proxies");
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
fn serve(dir: &Path, socket: &Path, owner: u32, binary: PathBuf) -> (Store, Handle) {
    let store = Store::default();
    store.0.lock().unwrap().insert("wifi".into(), Dict::new());
    let proxy = SystemSetting::<Proxies, _, _>::new(Controller::new(store.clone(), JsonFile::new(dir.join("proxy-journal.json"))));
    let dns = SystemSetting::<Dns, _, _>::new(Controller::new(store.clone(), JsonFile::new(dir.join("dns-journal.json"))));
    let core = Supervisor::spawn(
        SingBox { binary, work_dir: dir.to_owned() },
        (proxy.hooks(), dns.hooks()),
        Policy::default(),
        dir,
        dir.join("core"),
    );
    proxy.spawn(core.status());
    dns.spawn(core.status());
    let listener = listen(socket, owner).unwrap();
    let service = HelperServer::new(HelperService { core: core.clone(), proxy: Some(proxy.state()), dns: Some(dns.state()) });
    tokio::spawn(tonic::transport::Server::builder().add_service(service).serve_with_incoming(incoming(listener, owner)));
    (store, core)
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

/// The system proxy switch on, the tun switch off.
fn proxy_on(profile: String, overrides: Option<proto::Overrides>) -> proto::ApplyRequest {
    proto::ApplyRequest { switches: Some(proto::Switches { system_proxy: true, tun: false }), profile: Some(profile), overrides }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[tokio::test(flavor = "multi_thread")]
async fn gui_drives_the_core_and_the_proxy_follows_the_core() {
    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helperd.sock");
    let (store, core) = serve(dir.path(), &socket, uid(), binary);
    let mode = std::fs::metadata(&socket).map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777).unwrap();
    assert_eq!(mode, 0o600);

    let mut client = helper_api::connect(&socket).await.unwrap();
    let info = client.get_info(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(info.pid, std::process::id());

    let session = client.session(proto::Empty {}).await.unwrap().into_inner();
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(statuses.next().await.unwrap().unwrap().state(), CoreState::Stopped);

    // The system proxy switch starts the core: the endpoint in the status reaches its API, and
    // the proxy inbound helperd added listens on the preferred port, next to the profile's own.
    let (own, preferred) = (free_port(), free_port());
    let overrides = proto::Overrides { proxy_port: preferred.into(), ..Default::default() };
    let status = client.apply(proxy_on(profile(own), Some(overrides))).await.unwrap().into_inner();
    assert_eq!(status.state(), CoreState::Started);
    assert_eq!(status.switches, Some(proto::Switches { system_proxy: true, tun: false }));
    assert_eq!(status.overrides.as_ref().unwrap().proxy_port, u32::from(preferred));
    assert!(TcpListener::bind(("127.0.0.1", preferred)).is_err(), "the core listens on the proxy port");
    assert!(status.rewrites.iter().any(|r| r.contains("set_system_proxy")), "{:?}", status.rewrites);
    let api = status.api.clone().unwrap();
    let version = core_client::version(api.port as u16, &api.secret, Duration::from_secs(1)).await.unwrap();
    assert_eq!(version.version, status.core_version);

    // The switch points the proxy at the injected inbound.
    eventually("proxy applied", || store.http_port() == Some(preferred.into())).await;
    let mut states = client.watch_system_proxy(proto::Empty {}).await.unwrap().into_inner();
    let state = states.next().await.unwrap().unwrap();
    assert!(state.settled && !state.applied.is_empty() && state.error.is_empty(), "{state:?}");

    // A rejected profile comes back as InvalidArgument and the core keeps running.
    let error = client.apply(proxy_on("{".into(), None)).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::InvalidArgument);
    assert_eq!(store.http_port(), Some(preferred.into()));

    // The GUI going away leaves the core running and the proxy on it; the next GUI finds both.
    drop((client, session, statuses, states));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(store.http_port(), Some(preferred.into()));
    let mut client = helper_api::connect(&socket).await.unwrap();
    let _session = client.session(proto::Empty {}).await.unwrap().into_inner();
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    let left = statuses.next().await.unwrap().unwrap();
    assert_eq!((left.state(), left.generation, left.pid), (CoreState::Started, status.generation, status.pid));

    // The owner leaving stops the core, which restores the proxy first; the switches stay, and
    // their return resumes them.
    core.set_present(false).await.unwrap();
    eventually("proxy restored", || store.http_port().is_none()).await;
    let away = statuses.next().await.unwrap().unwrap();
    assert_eq!(away.switches, Some(proto::Switches { system_proxy: true, tun: false }));
    core.set_present(true).await.unwrap();
    eventually("proxy applied again", || store.http_port() == Some(preferred.into())).await;

    // Suspend (the GUI quitting) stops it again and keeps the switches.
    let suspended = client.suspend(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(suspended.state(), CoreState::Stopped);
    assert_eq!(suspended.switches, Some(proto::Switches { system_proxy: true, tun: false }));
    assert_eq!(store.http_port(), None, "restored before Suspend returned");
    client.apply(proxy_on(profile(own), None)).await.unwrap();

    // Both switches off stop the core, which restores it first.
    let stopped = client.apply(proto::ApplyRequest::default()).await.unwrap().into_inner();
    assert_eq!(stopped.state(), CoreState::Stopped);
    assert_eq!(stopped.switches, Some(proto::Switches::default()));
    assert_eq!(store.http_port(), None, "restored before the core went away");
    let mut states = client.watch_system_proxy(proto::Empty {}).await.unwrap().into_inner();
    let state = states.next().await.unwrap().unwrap();
    assert!(!state.settled && state.applied.is_empty(), "{state:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn acknowledged_failure_stays_cleared_after_the_gui_reconnects() {
    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helperd.sock");
    let _core = serve(dir.path(), &socket, uid(), binary);
    // The profile passes check, but cannot bind its inbound at startup.
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let profile = profile(occupied.local_addr().unwrap().port());
    let mut client = helper_api::connect(&socket).await.unwrap();

    for _ in 0..2 {
        let session = client.session(proto::Empty {}).await.unwrap().into_inner();
        assert!(client.apply(proxy_on(profile.clone(), None)).await.is_err());
        let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
        let failed = statuses.next().await.unwrap().unwrap();
        assert_eq!(failed.state(), CoreState::Fatal);
        assert!(!failed.last_error.is_empty());

        let cleared = client.clear_error(proto::Empty {}).await.unwrap().into_inner();
        assert_eq!(cleared.state(), CoreState::Stopped);
        assert!(cleared.last_error.is_empty() && cleared.last_exit.is_none() && !cleared.crashed);
        let published = tokio::time::timeout(Duration::from_secs(5), statuses.next()).await.unwrap().unwrap().unwrap();
        assert_eq!(published, cleared, "the open GUI receives the cleared state");
        drop((client, session, statuses));

        // A fresh GUI connection has no local dismissal state to hide the failure.
        client = helper_api::connect(&socket).await.unwrap();
        let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
        assert_eq!(statuses.next().await.unwrap().unwrap(), cleared);
    }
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
