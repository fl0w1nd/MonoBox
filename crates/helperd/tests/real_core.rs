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
use lifecycle::supervisor::{CoreState, DownReason, Error, Hooks, Policy, Status, Supervisor, Switches};
use serde_json::json;

fn binary() -> Option<PathBuf> {
    let path = std::env::var_os("SING_BOX_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if cfg!(windows) {
                let exe = std::env::current_exe().unwrap();
                exe.ancestors().nth(5).expect("repository above target").join(".cache/bin/aarch64-pc-windows-msvc/sing-box.exe")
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
    fn core_going_down(&mut self, reason: DownReason, _generation: u64) {
        self.0.lock().unwrap().push(reason);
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

/// The system proxy switch on; nothing here writes the system settings.
#[cfg(target_os = "macos")]
const ON: Switches = Switches { system_proxy: true, tun: false };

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
    let _session = handle.attach().await.unwrap();

    // Start: API answers with the injected secret only, the profile's inbound is served.
    let (port, proxy) = (free_port(), free_port());
    let status = handle.apply(Some(profile(port, "direct")), prefer(proxy), ON).await.unwrap();
    assert_eq!(status.state, CoreState::Started);
    assert_eq!(status.core_version.as_deref(), Some(expected.as_str()));
    assert!(status.rewrites.iter().any(|r| matches!(r, singbox_config::Rewrite::RemovedLogOutput)));
    let endpoint = status.endpoint.clone().unwrap();
    let version = core_client::version(endpoint.port, &endpoint.secret, Duration::from_secs(1)).await.unwrap();
    assert_eq!(version.version, expected);
    let wrong = core_client::version(endpoint.port, "wrong", Duration::from_secs(1)).await.unwrap_err();
    assert!(matches!(&wrong, core_client::Error::Status(s) if s.code() == tonic::Code::Unauthenticated), "{wrong}");
    assert!(serving(port));
    assert_eq!(status.overrides.as_ref().map(|o| o.proxy_port), Some(proxy));
    assert!(serving(proxy), "the injected proxy inbound is served");
    assert!(!dir.path().join("box.log").exists(), "log.output was dropped");

    // A config sing-box rejects: the running core is untouched.
    let error = handle.apply(Some(profile(port, "no-such-type")), prefer(proxy), ON).await.unwrap_err();
    assert!(matches!(&error, Error::Check(m) if m.contains("no-such-type")), "{error}");
    assert_eq!(handle.status().borrow().pid, status.pid);

    // Passes check but cannot bind: rollback to the last good config.
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken_port = taken.local_addr().unwrap().port();
    let error = handle.apply(Some(profile(taken_port, "direct")), prefer(proxy), ON).await.unwrap_err();
    assert!(matches!(&error, Error::Start(m) if m.contains("address already in use")), "{error}");
    let rolled_back = handle.status().borrow().clone();
    assert_eq!(rolled_back.state, CoreState::Started);
    assert_eq!(rolled_back.generation, 3);
    assert!(!pid_alive(status.pid.unwrap()), "old core is gone");
    assert!(serving(port), "last good config is served again");
    drop(taken);

    // Crash: SIGKILL the core; it stays down and both switches are off.
    let pid = rolled_back.pid.unwrap();
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    let crashed = wait(&handle, |s| s.state == CoreState::Fatal).await;
    assert_eq!(crashed.last_exit.as_ref().unwrap().signal, Some(9));
    assert!(crashed.endpoint.is_none());
    assert!(!serving(port));
    let intent: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join("intent.json")).unwrap()).unwrap();
    assert_eq!(intent["switches"], json!({"system_proxy": false, "tun": false}));

    // A switch on brings the config back; no secret was set, so it gets a new one.
    let restarted = handle.apply(Some(profile(port, "direct")), prefer(proxy), ON).await.unwrap();
    assert_eq!(restarted.state, CoreState::Started);
    assert_ne!(restarted.endpoint, rolled_back.endpoint);
    assert!(serving(port));

    // Both off: SIGTERM, reaped, port released.
    handle.apply(None, Overrides::default(), Switches::OFF).await.unwrap();
    assert_eq!(handle.status().borrow().state, CoreState::Stopped);
    assert!(!pid_alive(restarted.pid.unwrap()));
    assert!(!serving(port));
    assert_eq!(handle.status().borrow().last_exit.as_ref().unwrap().code, Some(0));

    assert_eq!(
        *downs.0.lock().unwrap(),
        [DownReason::Replace, DownReason::Exited, DownReason::Exited, DownReason::Stop]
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
    let _session = handle.attach().await.unwrap();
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
    let status = handle.apply(Some(profile.to_string()), overrides, ON).await.unwrap();
    let endpoint = status.endpoint.clone().unwrap();
    assert_eq!((endpoint.port, endpoint.secret.as_str()), (api, "s3cret"));
    core_client::version(api, "s3cret", Duration::from_secs(1)).await.unwrap();
    assert!(!serving(own), "the profile's own port is replaced");
    handle.apply(None, Overrides::default(), Switches::OFF).await.unwrap();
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
    overrides.tun.exclude_address = vec!["192.168.0.0/16".into()];
    overrides.tun.exclude_apns = true;
    overrides.tun.dns_mode = Some(DnsMode::Native);
    let dir = tempfile::tempdir().unwrap();
    let output = rewrite::apply(Config::parse(&profile.to_string()).unwrap(), &Context { overrides: &overrides, tun: true, cache_file: &dir.path().join("cache.db") });
    let core = SingBox { binary, work_dir: dir.path().to_owned() };
    assert_eq!(output.config.inbounds.iter().find(|i| i.kind == "tun").unwrap().rest["strict_route"], true);
    core.check(&output.config.to_json()).await.unwrap();
}
