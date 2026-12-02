//! The supervisor and runtime config against a real sing-box. `SING_BOX_BIN` overrides the
//! platform binary in `.cache/bin/`; skipped when it is missing.

use std::net::TcpListener;
#[cfg(target_os = "macos")]
use std::net::TcpStream;
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::sync::{Arc, Mutex};
#[cfg(target_os = "macos")]
use std::time::Duration;

use helperd::core::SingBox;
use lifecycle::supervisor::{ApiOverrides, Overrides};
#[cfg(target_os = "macos")]
use lifecycle::events::NotRestored;
#[cfg(target_os = "macos")]
use lifecycle::supervisor::{ApplyRequest, CoreState, DownReason, Hooks, Policy, Run, Status, Supervisor, Switches};
use serde_json::json;

fn binary() -> Option<PathBuf> {
    let path = std::env::var_os("SING_BOX_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if cfg!(windows) {
                // `<repository>\target\<triple>\<profile>\deps\<test>.exe`
                let exe = std::env::current_exe().unwrap();
                let triple = exe.ancestors().nth(3).and_then(|p| p.file_name()).expect("target triple directory");
                exe.ancestors().nth(5).expect("repository above target").join(".cache/bin").join(triple).join("sing-box.exe")
            } else {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box")
            }
        });
    path.exists().then_some(path)
}

/// `sing-box version 1.15.0-alpha.8-6b67ed2f4\n…` -> `1.15.0-alpha.8-6b67ed2f4`.
#[cfg(target_os = "macos")]
fn version_of(binary: &std::path::Path) -> String {
    let output = std::process::Command::new(binary).arg("version").output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    text.lines().next().and_then(|l| l.strip_prefix("sing-box version ")).unwrap().to_owned()
}

#[cfg(target_os = "macos")]
#[derive(Clone, Default)]
struct Downs(Arc<Mutex<Vec<DownReason>>>);

#[cfg(target_os = "macos")]
impl Hooks for Downs {
    fn core_going_down(&mut self, reason: DownReason, _invocation_id: u64) -> Vec<NotRestored> {
        self.0.lock().unwrap().push(reason);
        Vec::new()
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The proxy inbound on `proxy`; the API on helperd's default port or the next free one, with a
/// secret helperd makes up.
#[cfg(target_os = "macos")]
fn prefer(proxy: u16) -> Overrides {
    Overrides { proxy_port: proxy, ..Default::default() }
}

/// The system proxy switch on with `config`; nothing here writes the system settings.
#[cfg(target_os = "macos")]
fn on(config_json: String, overrides: Overrides) -> ApplyRequest {
    ApplyRequest { enable_system_proxy: Some(true), enable_tun_mode: None, config: Some(Run { config_json, overrides, profile_id: String::new() }) }
}

#[cfg(target_os = "macos")]
fn off() -> ApplyRequest {
    ApplyRequest { enable_system_proxy: Some(false), enable_tun_mode: Some(false), config: None }
}

/// Applies `request` and waits until the core settles.
#[cfg(target_os = "macos")]
async fn apply(handle: &lifecycle::supervisor::Handle, request: ApplyRequest) -> Status {
    handle.apply(request).await.unwrap();
    // Taken once the actor reconciled or is starting.
    handle.work_dir_size().await.unwrap();
    wait(handle, |s| matches!(s.state, CoreState::Running | CoreState::Stopped | CoreState::Failed)).await
}

#[cfg(target_os = "macos")]
fn profile(mixed_port: u16, outbound_type: &str) -> String {
    json!({
        "log": {"level": "info", "output": "box.log"},
        "inbounds": [{"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": mixed_port}],
        "outbounds": [{"type": outbound_type, "tag": "out"}]
    })
    .to_string()
}

#[cfg(target_os = "macos")]
fn serving(port: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok()
}

#[cfg(target_os = "macos")]
fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[cfg(target_os = "macos")]
async fn wait(handle: &lifecycle::supervisor::Handle, want: impl Fn(&Status) -> bool) -> Status {
    let mut rx = handle.status();
    tokio::time::timeout(Duration::from_secs(30), rx.wait_for(|s| want(s))).await.expect("state reached").unwrap().clone()
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn lifecycle_against_real_sing_box() {
    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary in .cache/bin/ or SING_BOX_BIN");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let downs = Downs::default();
    let policy = Policy::default();
    let expected = version_of(&binary);
    let handle = Supervisor::spawn(
        SingBox { binary, work_dir: dir.path().to_owned() },
        downs.clone(),
        policy,
        dir.path(),
        dir.path().join("core"),
    );
    let _session = handle.open_gui_session();

    // Start: API answers with the injected secret only, the profile's inbound is served.
    let (port, proxy) = (free_port(), free_port());
    let status = apply(&handle, on(profile(port, "direct"), prefer(proxy))).await;
    assert_eq!(status.state, CoreState::Running);
    assert_eq!(status.running.as_ref().unwrap().core_version, expected);
    let endpoint = status.running.as_ref().unwrap().endpoint.clone();
    let version = core_client::version(endpoint.port, &endpoint.secret, Duration::from_secs(1)).await.unwrap();
    assert_eq!(version.version, expected);
    let wrong = core_client::version(endpoint.port, "wrong", Duration::from_secs(1)).await.unwrap_err();
    assert!(matches!(&wrong, core_client::Error::Status(s) if s.code() == tonic::Code::Unauthenticated), "{wrong}");
    assert!(serving(port));
    assert_eq!(status.running.as_ref().map(|r| r.overrides.proxy_port), Some(proxy));
    assert!(serving(proxy), "the injected proxy inbound is served");
    assert!(!dir.path().join("box.log").exists(), "log.output was dropped");

    // A config sing-box rejects: the running core stops, both switches off.
    let rejected = apply(&handle, on(profile(port, "no-such-type"), prefer(proxy))).await;
    assert_eq!((rejected.state.clone(), rejected.desired_switches), (CoreState::Failed, Switches::OFF));
    assert!(rejected.last_error.as_deref().unwrap().contains("no-such-type"), "{rejected:?}");
    assert!(!pid_alive(status.running.as_ref().unwrap().pid), "old core is gone");
    assert!(!serving(port));

    // Passes check but cannot bind: a failed start.
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken_port = taken.local_addr().unwrap().port();
    let failed = apply(&handle, on(profile(taken_port, "direct"), prefer(proxy))).await;
    assert_eq!((failed.state.clone(), failed.invocation_id), (CoreState::Failed, 2));
    assert!(failed.last_error.as_deref().unwrap().contains("address already in use"), "{failed:?}");
    drop(taken);

    // Crash: SIGKILL the core; it stays down and both switches are off.
    let running = apply(&handle, on(profile(port, "direct"), prefer(proxy))).await;
    assert_eq!(running.state, CoreState::Running);
    unsafe { libc::kill(running.running.as_ref().unwrap().pid as libc::pid_t, libc::SIGKILL) };
    let crashed = wait(&handle, |s| s.state == CoreState::Failed).await;
    assert_eq!(crashed.last_exit.as_ref().unwrap().signal, Some(9));
    assert!(crashed.running.is_none());
    assert!(!serving(port));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join("helper-settings.json")).unwrap()).unwrap();
    assert_eq!(saved, json!({"enable_system_proxy": false, "enable_tun_mode": false}));

    // A switch on brings the config back; no secret was set, so it gets a new one.
    let restarted = apply(&handle, on(profile(port, "direct"), prefer(proxy))).await;
    assert_eq!(restarted.state, CoreState::Running);
    assert_ne!(restarted.running.as_ref().unwrap().endpoint, running.running.as_ref().unwrap().endpoint);
    assert!(serving(port));

    // Both off: SIGTERM, reaped, port released.
    let stopped = apply(&handle, off()).await;
    assert_eq!(stopped.state, CoreState::Stopped);
    assert!(!pid_alive(restarted.running.as_ref().unwrap().pid));
    assert!(!serving(port));
    assert_eq!(stopped.last_exit.as_ref().unwrap().code, Some(0));

    assert_eq!(
        *downs.0.lock().unwrap(),
        [DownReason::Stop, DownReason::Exited, DownReason::Exited, DownReason::Stop]
    );
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn api_settings_go_over_the_profiles_api_service() {
    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary in .cache/bin/ or SING_BOX_BIN");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let handle = Supervisor::spawn(
        SingBox { binary, work_dir: dir.path().to_owned() },
        Downs::default(),
        Policy::default(),
        dir.path(),
        dir.path().join("core"),
    );
    let _session = handle.open_gui_session();
    let (own, api) = (free_port(), free_port());
    let profile = json!({
        "services": [{"type": "api", "tag": "remote", "listen": "127.0.0.1", "listen_port": own, "secret": "mine"}],
        "outbounds": [{"type": "direct", "tag": "out"}]
    });
    let overrides = Overrides {
        proxy_port: free_port(),
        api: ApiOverrides { port: api, secret: "s3cret".into(), ..Default::default() },
        ..Default::default()
    };
    let status = apply(&handle, on(profile.to_string(), overrides)).await;
    let endpoint = status.running.as_ref().unwrap().endpoint.clone();
    assert_eq!((endpoint.port, endpoint.secret.as_str()), (api, "s3cret"));
    core_client::version(api, "s3cret", Duration::from_secs(1)).await.unwrap();
    assert!(!serving(own), "the profile's own port is replaced");
    apply(&handle, off()).await;
}

/// The runtime config of a profile with several tun inbounds, the tun switch on and every tun
/// setting set, passes `sing-box check`.
#[tokio::test]
async fn tun_runtime_config_passes_check() {
    use lifecycle::supervisor::CoreLauncher;
    use singbox_config::rewrite::{self, Context};
    use singbox_config::{Config, DnsMode};

    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary in .cache/bin/ or SING_BOX_BIN");
        return;
    };
    let profile = json!({
        "inbounds": [
            {"type": "tun", "tag": "tun-a", "interface_name": "tun0", "auto_route": false, "dns_address": ["172.18.0.2"], "platform": {"http_proxy": {"enabled": true, "server": "127.0.0.1", "server_port": 1}}},
            {"type": "tun", "tag": "tun-b", "address": "172.20.0.1/30"}
        ],
        "outbounds": [{"type": "direct", "tag": "direct"}],
        "route": {"rules": [{"inbound": ["tun-a", "tun-b"], "action": "sniff"}], "default_interface": "", "auto_detect_interface": false}
    });
    let mut overrides = Overrides { proxy_port: free_port(), api: ApiOverrides { port: free_port(), secret: "s".into(), ..Default::default() }, ..Default::default() };
    overrides.tun.route_exclude_address = vec!["192.168.0.0/16".into()];
    overrides.tun.exclude_apns = true;
    overrides.tun.dns_mode = Some(DnsMode::Native);
    let dir = tempfile::tempdir().unwrap();
    let output = rewrite::apply(Config::parse(&profile.to_string()).unwrap(), &Context { overrides: &overrides, tun: true, cache_file: &dir.path().join("cache.db") });
    let core = SingBox { binary, work_dir: dir.path().to_owned() };
    assert_eq!(output.config.inbounds.iter().find(|i| i.kind == "tun").unwrap().rest["strict_route"], true);
    let (_stop, stopped) = tokio::sync::oneshot::channel();
    core.check(&output.config.to_json(), stopped).await.unwrap();
}
