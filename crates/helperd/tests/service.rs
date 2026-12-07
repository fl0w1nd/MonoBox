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
        dir,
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

fn proxy_on(profile: String, overrides: proto::Overrides) -> proto::ApplyRequest {
    proto::ApplyRequest {
        enable_system_proxy: Some(true),
        enable_tun_mode: None,
        config_json: Some(profile),
        overrides: Some(overrides),
        profile_id: PROFILE_ID.into(),
    }
}

const PROFILE_ID: &str = "profile-1";

fn both_off() -> proto::ApplyRequest {
    proto::ApplyRequest { enable_system_proxy: Some(false), enable_tun_mode: Some(false), ..Default::default() }
}

async fn apply(client: &mut Client, request: proto::ApplyRequest) -> proto::Status {
    client.apply(request).await.unwrap();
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
    let (store, core) = serve(dir.path(), &socket, uid(), binary);
    let mode = std::fs::metadata(&socket).map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777).unwrap();
    assert_eq!(mode, 0o600);

    let mut client = helper_api::connect(&socket).await.unwrap();
    let info = client.get_info(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(info.pid, std::process::id());
    assert_eq!(info.executable_sha256, "build");
    assert_eq!(info.core_sha256, "core");

    let session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(statuses.next().await.unwrap().unwrap().state(), CoreState::Stopped);

    // The system proxy switch starts the core: the endpoint in the status reaches its API, and
    // the proxy inbound helperd added listens on the preferred port, next to the profile's own.
    // The API port and secret asked for are the endpoint's, and not repeated in the overrides.
    let [own, preferred, api_port] = free_ports();
    let overrides = proto::Overrides {
        proxy_port: preferred.into(),
        api_port: api_port.into(),
        api_secret: "secret-asked-for".into(),
        api_web_dashboard: true,
        api_web_dashboard_url: "https://dashboard.example/download.zip".into(),
        ..Default::default()
    };
    let status = apply(&mut client, proxy_on(profile(own), overrides.clone())).await;
    assert_eq!(status.state(), CoreState::Running);
    assert_eq!(status.desired_switches, Some(proto::Switches { system_proxy: true, tun: false }));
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

    // The switch points the proxy at the injected inbound.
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

    // A config without its overrides comes back as InvalidArgument and changes nothing.
    let error = client.apply(proto::ApplyRequest { config_json: Some(profile(own)), ..Default::default() }).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::InvalidArgument);
    // So does a profile ID without a config.
    let error = client.apply(proto::ApplyRequest { profile_id: "other".into(), ..Default::default() }).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::InvalidArgument);
    assert_eq!(settled(&mut client).await.invocation_id, status.invocation_id);
    assert_eq!(store.http_port(), Some(preferred.into()));

    // The GUI going away leaves the core running and the proxy on it; the next GUI finds both.
    drop((client, session, statuses, states));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(store.http_port(), Some(preferred.into()));
    let mut client = helper_api::connect(&socket).await.unwrap();
    let _session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    let left = statuses.next().await.unwrap().unwrap();
    assert_eq!((left.state(), left.invocation_id, left.pid), (CoreState::Running, status.invocation_id, status.pid));
    assert!(status.spawn_time_ms > 0);
    assert_eq!(left.spawn_time_ms, status.spawn_time_ms);

    // The owner leaving stops the core, which restores the proxy first; the switches stay, and
    // their return with a session open starts the latest config.
    core.set_user_session_active(false).await.unwrap();
    eventually("proxy restored", || store.http_port().is_none()).await;
    let away = statuses.next().await.unwrap().unwrap();
    assert_eq!(away.desired_switches, Some(proto::Switches { system_proxy: true, tun: false }));
    core.set_user_session_active(true).await.unwrap();
    eventually("proxy applied again", || store.http_port() == Some(preferred.into())).await;

    // StopCore (the GUI quitting) stops it again and saves both switches off.
    let reply = client.stop_core(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(reply.not_restored, [], "restored without error");
    let quit = reply.status.unwrap();
    assert_eq!(quit.state(), CoreState::Stopped);
    assert_eq!(quit.desired_switches, Some(proto::Switches::default()));
    assert_eq!(store.http_port(), None, "restored before StopCore returned");
    assert_eq!(apply(&mut client, proxy_on(profile(own), overrides.clone())).await.state(), CoreState::Running);

    // Both switches off stop the core, which restores it first.
    let stopped = apply(&mut client, both_off()).await;
    assert_eq!(stopped.state(), CoreState::Stopped);
    assert!(stopped.api.is_none());
    assert_eq!(stopped.desired_switches, Some(proto::Switches::default()));
    assert_eq!(stopped.profile_id, "", "no process, no profile");
    let error = client.get_running_config(proto::Empty {}).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);
    assert_eq!(store.http_port(), None, "restored before the core went away");
    let mut states = client.watch_system_proxy(proto::Empty {}).await.unwrap().into_inner();
    let state = states.next().await.unwrap().unwrap();
    assert!(!state.settled && state.applied.is_empty(), "{state:?}");

    // The owner leaving, StopCore and the switches going off are not events.
    let mut recorded = client.watch_events(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(recorded.next().await.unwrap().unwrap().items, []);

    // A config that cannot be parsed fails the start, with the proxy restored.
    apply(&mut client, proxy_on(profile(own), overrides.clone())).await;
    eventually("proxy applied once more", || store.http_port() == Some(preferred.into())).await;
    let failed = apply(&mut client, proxy_on("{".into(), overrides)).await;
    assert_eq!(failed.state(), CoreState::Failed);
    assert_eq!(failed.desired_switches, Some(proto::Switches::default()));
    assert_eq!(store.http_port(), None);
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
    let started = apply(&mut client, proxy_on(profile(own), overrides)).await;

    // SAFETY: plain kill(2) on the core this test started.
    unsafe { libc::kill(started.pid as i32, libc::SIGKILL) };
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    while statuses.next().await.unwrap().unwrap().failure_reason() != proto::FailureReason::ExitedUnexpectedly {}
    client.reset_failed(proto::Empty {}).await.unwrap();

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
        let session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
        let [proxy_port, api_port] = free_ports();
        let overrides = proto::Overrides { proxy_port: proxy_port.into(), api_port: api_port.into(), ..Default::default() };
        let failed = apply(&mut client, proxy_on(profile.clone(), overrides)).await;
        let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
        assert_eq!(statuses.next().await.unwrap().unwrap(), failed);
        assert_eq!(failed.state(), CoreState::Failed);
        assert!(!failed.last_error.is_empty());

        let cleared = client.reset_failed(proto::Empty {}).await.unwrap().into_inner();
        assert_eq!(cleared.state(), CoreState::Stopped);
        assert!(cleared.last_error.is_empty() && cleared.last_exit.is_none() && cleared.failure_reason() == proto::FailureReason::Unspecified);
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
