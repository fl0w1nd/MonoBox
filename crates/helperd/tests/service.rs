//! The GUI control plane end to end: a client on the Unix socket, helperd's service, a real
//! sing-box (skipped when `.cache/bin/sing-box` is missing), and an in-memory settings store.

#![cfg(target_os = "macos")]

mod common;

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use helper_api::proto::{self, CoreState};
use helperd::core::SingBox;
use helperd::service::HelperService;
use helperd::uds::{incoming, listen};
use lifecycle::events::{EventKind, EventLog};
use lifecycle::proxy::Proxies;
use lifecycle::service_settings::{Controller, Dict, NetworkService, SettingsStore, StoreError};
use lifecycle::state_file::JsonFile;
use lifecycle::supervisor::{Handle, Policy, Supervisor};
use lifecycle::system_setting::SystemSettingsController;
use serde_json::json;
use tokio_stream::StreamExt;

use common::{Client, eventually, settled};

fn binary() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box");
    path.exists().then_some(path)
}

#[derive(Clone, Default)]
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

fn serve(dir: &Path, socket: &Path, owner: u32, binary: PathBuf) -> (Store, Handle) {
    let store = Store::default();
    store.0.lock().unwrap().insert("wifi".into(), Dict::new());
    let record = EventLog::open(dir.join("events.json"), Some(EventKind::HelperExitedUnexpectedly));
    let proxy = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store.clone(), JsonFile::new(dir.join("proxy-journal.json"))), record.clone());
    let core = Supervisor::spawn(
        SingBox { binary, work_dir: dir.to_owned() },
        (proxy.hooks(), record.clone()),
        Policy::default(),
        dir.join("core"),
    );
    proxy.spawn(core.status());
    record.serving();
    let listener = listen(socket, owner).unwrap();
    let service = HelperService {
        core: core.clone(),
        proxy: Some(proxy.state()),
        executable_sha256: "build".into(),
        core_sha256: "core".into(),
        events: record.subscribe(),
    }
    .into_server();
    tokio::spawn(tonic::transport::Server::builder().add_service(service).serve_with_incoming(incoming(listener, owner)));
    (store, core)
}

fn profile(port: u16) -> String {
    json!({
        "inbounds": [{"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": port, "set_system_proxy": true}],
        "outbounds": [{"type": "direct"}]
    })
    .to_string()
}

const PROFILE_ID: &str = "profile-1";

fn proxy_on(profile: String, overrides: proto::Overrides) -> proto::StartRequest {
    proto::StartRequest { config_json: profile, overrides: Some(overrides), profile_id: PROFILE_ID.into(), tun: false, system_proxy: true }
}

async fn start(client: &mut Client, request: proto::StartRequest) -> proto::Status {
    client.start_core(request).await.unwrap();
    settled(client).await
}

fn free_ports<const N: usize>() -> [u16; N] {
    let held: [TcpListener; N] = std::array::from_fn(|_| TcpListener::bind("127.0.0.1:0").unwrap());
    held.each_ref().map(|listener| listener.local_addr().unwrap().port())
}

#[tokio::test(flavor = "multi_thread")]
async fn gui_drives_the_core_and_the_proxy_follows_the_core() {
    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let dashboard = dir.path().join("dashboard");
    std::fs::create_dir(&dashboard).unwrap();
    std::fs::write(dashboard.join("index.html"), "Web dashboard").unwrap();
    let socket = dir.path().join("helperd.sock");
    let (store, _core) = serve(dir.path(), &socket, uid(), binary);
    let mode = std::fs::metadata(&socket).map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777).unwrap();
    assert_eq!(mode, 0o600);

    let mut client = helper_api::connect(&socket).await.unwrap();
    let info = client.get_info(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(info.pid, std::process::id());
    assert_eq!(info.executable_sha256, "build");
    assert_eq!(info.core_sha256, "core");

    let [own, preferred, api_port] = free_ports();
    let overrides = proto::Overrides {
        proxy_port: preferred.into(),
        api_port: api_port.into(),
        api_secret: "secret-asked-for".into(),
        api_web_dashboard: true,
        api_web_dashboard_url: "https://dashboard.example/download.zip".into(),
        ..Default::default()
    };
    let error = client.start_core(proxy_on(profile(own), overrides.clone())).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);

    let session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(statuses.next().await.unwrap().unwrap().state(), CoreState::Stopped);

    let status = start(&mut client, proxy_on(profile(own), overrides.clone())).await;
    assert_eq!(status.state(), CoreState::Running);
    assert_eq!(status.profile_id, PROFILE_ID);
    assert_eq!(status.overrides.as_ref().unwrap().proxy_port, u32::from(preferred));
    assert!(TcpListener::bind(("127.0.0.1", preferred)).is_err(), "the core listens on the proxy port");
    let api = status.api.clone().unwrap();
    assert_eq!((api.port, api.secret.as_str()), (u32::from(api_port), "secret-asked-for"));
    assert!(api.web_dashboard);
    let running = status.overrides.as_ref().unwrap();
    assert_eq!((running.api_port, running.api_secret.as_str()), (0, ""));
    assert!(running.api_web_dashboard);
    assert_eq!(running.api_web_dashboard_url, overrides.api_web_dashboard_url);
    let version = core_client::version(api.port as u16, &api.secret, Duration::from_secs(1)).await.unwrap();
    assert_eq!(version.version, status.core_version);

    // What the core wrote while it started, for this process.
    let mut output = client.watch_startup_output(proto::Empty {}).await.unwrap().into_inner();
    let first = output.next().await.unwrap().unwrap();
    assert_eq!((first.invocation_id, first.reset), (status.invocation_id, true));
    assert!(first.lines.iter().any(|line| line.contains("sing-box started")), "{:?}", first.lines);

    // The running config: the profile as sent, and what the core runs with the bound overrides.
    let config = client.get_running_config(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!((config.profile_id.as_str(), config.config_json), (PROFILE_ID, profile(own)));
    let runtime: serde_json::Value = serde_json::from_str(&config.runtime_json).unwrap();
    assert!(runtime["inbounds"].as_array().unwrap().iter().any(|i| i["type"] == "mixed" && i["listen_port"] == preferred), "{runtime}");
    assert!(runtime["services"].as_array().unwrap().iter().any(|s| s["type"] == "api" && s["secret"] == "secret-asked-for"), "{runtime}");

    let mut states = client.watch_system_proxy(proto::Empty {}).await.unwrap().into_inner();
    let applied = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = states.message().await.unwrap().unwrap();
            if state.settled {
                break state.applied;
            }
        }
    }).await.expect("proxy settings settled");
    assert_eq!(applied, ["wifi"]);
    assert_eq!(store.http_port(), Some(preferred.into()));

    let error = client.start_core(proto::StartRequest { config_json: profile(own), ..Default::default() }).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::InvalidArgument);
    assert_eq!(settled(&mut client).await.invocation_id, status.invocation_id);
    assert_eq!(store.http_port(), Some(preferred.into()));

    client.set_system_proxy(proto::SetSystemProxyRequest { on: false }).await.unwrap();
    eventually("proxy restored", || store.http_port().is_none()).await;
    client.set_system_proxy(proto::SetSystemProxyRequest { on: true }).await.unwrap();
    eventually("proxy applied again", || store.http_port() == Some(preferred.into())).await;
    let same = settled(&mut client).await;
    assert_eq!((same.invocation_id, same.pid), (status.invocation_id, status.pid));

    let reply = client.stop_core(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(reply.not_restored, [], "restored without error");
    let stopped = reply.status.unwrap();
    assert_eq!(stopped.state(), CoreState::Stopped);
    assert!(stopped.api.is_none());
    assert_eq!(stopped.profile_id, "", "no process, no profile");
    assert_eq!(store.http_port(), None, "restored before StopCore returned");
    let error = client.get_running_config(proto::Empty {}).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);
    let error = client.set_system_proxy(proto::SetSystemProxyRequest { on: true }).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::FailedPrecondition, "no core to set the system proxy for");
    assert_eq!(store.http_port(), None);
    let mut states = client.watch_system_proxy(proto::Empty {}).await.unwrap().into_inner();
    let state = states.next().await.unwrap().unwrap();
    assert!(!state.settled && state.applied.is_empty(), "{state:?}");

    let running = start(&mut client, proxy_on(profile(own), overrides.clone())).await;
    eventually("proxy applied once more", || store.http_port() == Some(preferred.into())).await;
    drop((client, session, statuses, states, output));
    eventually("proxy restored after the GUI left", || store.http_port().is_none()).await;
    let mut client = helper_api::connect(&socket).await.unwrap();
    let session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    let left = settled(&mut client).await;
    assert_eq!((left.state(), left.invocation_id, left.pid), (CoreState::Stopped, running.invocation_id, 0));
    assert!(TcpListener::bind(("127.0.0.1", preferred)).is_ok(), "the core is gone");

    let mut recorded = client.watch_events(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(recorded.next().await.unwrap().unwrap().items, []);

    // A config that cannot be parsed fails the start, with the proxy restored.
    start(&mut client, proxy_on(profile(own), overrides.clone())).await;
    eventually("proxy applied for the last start", || store.http_port() == Some(preferred.into())).await;
    let failed = start(&mut client, proxy_on("{".into(), overrides.clone())).await;
    assert_eq!(failed.state(), CoreState::Failed);
    assert_eq!(store.http_port(), None);

    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let failed = start(&mut client, proxy_on(profile(own), proto::Overrides { proxy_port: port.into(), ..overrides })).await;
    assert_eq!((failed.state(), failed.failure_reason()), (CoreState::Failed, proto::FailureReason::PortUnavailable));
    let [unavailable] = &failed.unavailable_ports[..] else { panic!("{:?}", failed.unavailable_ports) };
    assert_eq!((unavailable.kind(), unavailable.port), (proto::PortKind::Proxy, u32::from(port)));
    assert!(unavailable.suggested.is_some_and(|suggested| suggested > u32::from(port)));
    drop(session);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_exit_is_recorded_once_acknowledged() {
    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helperd.sock");
    let _core = serve(dir.path(), &socket, uid(), binary);
    let mut client = helper_api::connect(&socket).await.unwrap();
    let _session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    let mut recorded = client.watch_events(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(recorded.next().await.unwrap().unwrap().items, []);
    let [proxy_port, api_port, own] = free_ports();
    let overrides = proto::Overrides { proxy_port: proxy_port.into(), api_port: api_port.into(), ..Default::default() };
    let started = start(&mut client, proxy_on(profile(own), overrides)).await;

    // SAFETY: plain kill(2) on the core this test started.
    unsafe { libc::kill(started.pid as i32, libc::SIGKILL) };
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    while statuses.next().await.unwrap().unwrap().failure_reason() != proto::FailureReason::ExitedUnexpectedly {}
    client.stop_core(proto::Empty {}).await.unwrap();

    let items = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let items = recorded.next().await.unwrap().unwrap().items;
            if items.iter().all(|item| item.end_time_ms.is_some()) {
                return items;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind(), proto::EventKind::CoreExitedUnexpectedly);
    assert!(items[0].end_time_ms.is_some_and(|end| items[0].start_time_ms <= end) && !items[0].detail.is_empty(), "{:?}", items[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_is_cleared_by_stop_core_or_the_gui_leaving() {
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

    for gui_leaves in [false, true] {
        let mut client = helper_api::connect(&socket).await.unwrap();
        let session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
        let [proxy_port, api_port] = free_ports();
        let overrides = proto::Overrides { proxy_port: proxy_port.into(), api_port: api_port.into(), ..Default::default() };
        let failed = start(&mut client, proxy_on(profile.clone(), overrides)).await;
        assert_eq!(failed.state(), CoreState::Failed);
        assert!(!failed.last_error.is_empty());

        if gui_leaves {
            drop((client, session));
            client = helper_api::connect(&socket).await.unwrap();
        } else {
            client.stop_core(proto::Empty {}).await.unwrap();
        }
        let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
        let cleared = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let status = statuses.next().await.unwrap().unwrap();
                if status.state() != CoreState::Failed {
                    return status;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(cleared.state(), CoreState::Stopped, "gui leaves: {gui_leaves}");
        assert!(cleared.last_error.is_empty() && cleared.last_exit.is_none() && cleared.failure_reason() == proto::FailureReason::Unspecified);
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
