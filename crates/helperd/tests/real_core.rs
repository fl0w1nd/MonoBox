mod common;

#[cfg(target_os = "macos")]
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::sync::{Arc, Mutex};
#[cfg(target_os = "macos")]
use std::time::Duration;

use helperd::core::SingBox;
use lifecycle::supervisor::{ApiOverrides, Overrides};
#[cfg(target_os = "macos")]
use lifecycle::supervisor::{CoreState, DownReason, Hooks, Policy, Run, StartRequest, Status, Supervisor};
#[cfg(target_os = "macos")]
use lifecycle::system_setting::CleanupFailure;
use serde_json::json;

use common::free_port;

fn binary() -> Option<PathBuf> {
    let path = std::env::var_os("SING_BOX_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box"));
    path.exists().then_some(path)
}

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
    fn core_going_down(&mut self, reason: DownReason, _invocation_id: u64) -> Vec<CleanupFailure> {
        self.0.lock().unwrap().push(reason);
        Vec::new()
    }
}

#[cfg(target_os = "macos")]
fn prefer(proxy: u16, api: u16) -> Overrides {
    Overrides { proxy_port: proxy, api: ApiOverrides { port: api, ..Default::default() }, ..Default::default() }
}

#[cfg(target_os = "macos")]
fn on(config_json: String, overrides: Overrides) -> StartRequest {
    StartRequest { run: Run { config_json, overrides, profile_id: String::new() }, tun: false, system_proxy: true }
}

#[cfg(target_os = "macos")]
async fn start(handle: &lifecycle::supervisor::Handle, request: StartRequest) -> Status {
    handle.start_core(request).await.unwrap();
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
        SingBox { binary, work_dir: dir.path().to_owned(), log: None },
        downs.clone(),
        policy,
        dir.path().join("core"),
    );
    let _session = handle.open_gui_session();

    let (port, proxy, api) = (free_port(), free_port(), free_port());
    let status = start(&handle, on(profile(port, "direct"), prefer(proxy, api))).await;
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

    let rejected = start(&handle, on(profile(port, "no-such-type"), prefer(proxy, api))).await;
    assert_eq!(rejected.state, CoreState::Failed);
    assert!(rejected.last_error.as_deref().unwrap().contains("no-such-type"), "{rejected:?}");
    assert!(!pid_alive(status.running.as_ref().unwrap().pid), "old core is gone");
    assert!(!serving(port));

    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken_port = taken.local_addr().unwrap().port();
    let failed = start(&handle, on(profile(taken_port, "direct"), prefer(proxy, api))).await;
    assert_eq!((failed.state.clone(), failed.invocation_id), (CoreState::Failed, 2));
    assert!(failed.last_error.as_deref().unwrap().contains("address already in use"), "{failed:?}");
    drop(taken);

    let running = start(&handle, on(profile(port, "direct"), prefer(proxy, api))).await;
    assert_eq!(running.state, CoreState::Running);
    unsafe { libc::kill(running.running.as_ref().unwrap().pid as libc::pid_t, libc::SIGKILL) };
    let crashed = wait(&handle, |s| s.state == CoreState::Failed).await;
    assert_eq!(crashed.last_exit.as_ref().unwrap().signal, Some(9));
    assert!(crashed.running.is_none());
    assert!(!serving(port));

    let restarted = start(&handle, on(profile(port, "direct"), prefer(proxy, api))).await;
    assert_eq!(restarted.state, CoreState::Running);
    assert_ne!(restarted.running.as_ref().unwrap().endpoint, running.running.as_ref().unwrap().endpoint);
    assert!(serving(port));

    let stopped = handle.stop_core().await.unwrap().status;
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
        SingBox { binary, work_dir: dir.path().to_owned(), log: None },
        Downs::default(),
        Policy::default(),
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
    let status = start(&handle, on(profile.to_string(), overrides)).await;
    let endpoint = status.running.as_ref().unwrap().endpoint.clone();
    assert_eq!((endpoint.port, endpoint.secret.as_str()), (api, "s3cret"));
    core_client::version(api, "s3cret", Duration::from_secs(1)).await.unwrap();
    assert!(!serving(own), "the profile's own port is replaced");
    handle.stop_core().await.unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn the_dns_query_log_follows_the_overrides_and_not_the_profile() {
    use core_client::proto::{DnsQueryRequest, DnsQueryLogRequest};
    use singbox_config::DnsQueryLogOverrides;

    const MIB: i64 = 1024 * 1024;
    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary in .cache/bin/ or SING_BOX_BIN");
        return;
    };
    let (dir, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let work_dir = dir.path().to_owned();
    let handle = Supervisor::spawn(SingBox { binary, work_dir: work_dir.clone(), log: None }, Downs::default(), Policy::default(), dir.path().join("core"));
    let _session = handle.open_gui_session();
    let profile = |dns_query_log: &serde_json::Value| {
        json!({
            "dns": {"servers": [{"type": "hosts", "tag": "hosts", "predefined": {"monobox.test": "192.0.2.1"}}]},
            "outbounds": [{"type": "direct", "tag": "out"}],
            "experimental": {"dns_query_log": dns_query_log}
        })
        .to_string()
    };
    let (absent, present) = (elsewhere.path().join("absent"), elsewhere.path().join("present"));
    std::fs::create_dir(&present).unwrap();
    std::fs::write(present.join("1.jsonl"), "kept").unwrap();
    let persisting = |path: &std::path::Path| json!({"enabled": true, "path": path, "retention": "1h", "max_size": "1MB", "flush_interval": "1s"});
    let on_disk = DnsQueryLogOverrides { memory_only: false, retention_hours: 48, max_size_mib: 128, flush_interval_seconds: 1, ..Default::default() };
    let off = DnsQueryLogOverrides { enabled: false, ..on_disk.clone() };
    let cases = [
        (persisting(&absent), off.clone()),
        (persisting(&absent), DnsQueryLogOverrides::default()),
        (persisting(&absent), on_disk.clone()),
        (persisting(&present), on_disk.clone()),
        (persisting("elsewhere".as_ref()), on_disk.clone()),
        (json!({"enabled": false, "path": absent}), on_disk.clone()),
        (json!({"enabled": true, "memory_only": true, "memory_size": 7}), on_disk),
        (json!({"enabled": true}), off),
        (persisting(&present), DnsQueryLogOverrides::default()),
    ];
    let folder = work_dir.join("dns_query_log");
    let records = || -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let Ok(files) = std::fs::read_dir(&folder) else { return Default::default() };
        files.map(|file| file.unwrap().path()).map(|path| (path.clone(), std::fs::read(path).unwrap())).collect()
    };
    let size = || records().values().map(Vec::len).sum::<usize>();
    for (original, dns_query_log) in cases {
        let persistent = dns_query_log.enabled && !dns_query_log.memory_only;
        let before = (records(), size());
        let overrides = Overrides { dns_query_log: dns_query_log.clone(), ..prefer(free_port(), free_port()) };
        let status = start(&handle, on(profile(&original), overrides)).await;
        assert_eq!(status.state, CoreState::Running, "{original} {status:?}");
        let endpoint = status.running.as_ref().unwrap().endpoint.clone();
        let (_, mut client) = core_client::connect_services(endpoint.port, &endpoint.secret, Duration::from_secs(1)).await.unwrap();
        let log = client.get_dns_query_log_status(()).await.unwrap().into_inner();
        assert_eq!((log.enabled, log.persistent), (dns_query_log.enabled, persistent), "{original} {log:?}");

        let answer = client.query_dns(DnsQueryRequest { domain: "monobox.test".into(), query_type: "A".into() }).await.unwrap().into_inner();
        assert!(answer.answers.iter().any(|a| a.contains("192.0.2.1")), "{answer:?}");
        if dns_query_log.enabled {
            let page = client.query_dns_query_log(DnsQueryLogRequest { search: "monobox.test".into(), ..Default::default() }).await.unwrap().into_inner();
            assert!(!page.entries.is_empty(), "{original}");
        }
        handle.stop_core().await.unwrap();
        if persistent {
            assert_eq!(work_dir.join(&log.path), folder);
            assert_eq!((log.retention, log.max_size), (48 * 3600, 128 * MIB));
            assert!(size() > before.1, "{original}");
        } else {
            assert_eq!(records(), before.0, "{original}");
        }
    }
    assert!(!absent.exists() && !work_dir.join("elsewhere").exists());
    assert_eq!(std::fs::read_dir(&present).unwrap().count(), 1);
    assert_eq!(std::fs::read(present.join("1.jsonl")).unwrap(), b"kept");
}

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
    let output = rewrite::apply(Config::parse(&profile.to_string()).unwrap(), &Context { overrides: &overrides, tun: true });
    let core = SingBox { binary, work_dir: dir.path().to_owned(), log: None };
    assert_eq!(output.config.inbounds.iter().find(|i| i.kind == "tun").unwrap().rest["strict_route"], true);
    let (_stop, stopped) = tokio::sync::oneshot::channel();
    core.check(&output.config.to_json(), stopped).await.unwrap();
}

#[tokio::test]
async fn every_override_passes_check_over_a_profile_with_the_opposite_options() {
    use lifecycle::supervisor::CoreLauncher;
    use singbox_config::rewrite::{self, Context};
    use singbox_config::{CacheFileOverrides, ClashApiOverrides, Config, DnsCacheMode, DnsCacheOverrides, NatBehavior};

    let Some(binary) = binary() else {
        eprintln!("skipped: no sing-box binary in .cache/bin/ or SING_BOX_BIN");
        return;
    };
    let rule_set = |tag: &str| json!({"type": "inline", "tag": tag, "rules": [{"ip_cidr": ["10.0.0.0/8"]}]});
    let profile = |dns: serde_json::Value| {
        json!({
            "dns": dns,
            "inbounds": [{"type": "tun", "mtu": 9000, "udp_mapping": "address_dependent", "route_exclude_address": ["172.16.0.0/12"]}],
            "outbounds": [{"type": "direct", "tag": "direct"}],
            "route": {"rule_set": [rule_set("in"), rule_set("out")]},
            "http_clients": [{"tag": "client"}],
            "experimental": {
                "cache_file": {"enabled": false, "store_dns": false},
                "clash_api": {"external_controller": "127.0.0.1:1", "secret": "own"},
                "unified_delay": {"enabled": false}
            }
        })
        .to_string()
    };
    let dir = tempfile::tempdir().unwrap();
    let core = SingBox { binary, work_dir: dir.path().to_owned(), log: None };
    for smallest in [true, false] {
        let number = |min: u32, max: u32| Some(if smallest { min } else { max });
        let behavior = if smallest { NatBehavior::EndpointIndependent } else { NatBehavior::AddressAndPortDependent };
        let mut overrides = Overrides { proxy_port: free_port(), ..Default::default() };
        overrides.api = ApiOverrides {
            port: free_port(),
            secret: "s".into(),
            allow_origin: vec!["*".into()],
            allow_private_network: Some(smallest),
            web_dashboard: Some(true),
            web_dashboard_url: "https://example.com/ui.zip".into(),
            web_dashboard_update_hours: number(1, 8760),
            web_dashboard_http_client: "client".into(),
            ..Default::default()
        };
        overrides.tun.route_address = vec!["0.0.0.0/1".into(), "::/1".into()];
        overrides.tun.route_exclude_address = vec!["10.0.0.0/8".into(), "172.16.0.0/12".into(), "fc00::/7".into()];
        overrides.tun.route_address_set = vec!["in".into()];
        overrides.tun.route_exclude_address_set = vec!["out".into()];
        overrides.tun.mtu = number(1280, 65535);
        overrides.tun.udp_timeout_seconds = number(1, 86400);
        overrides.tun.udp_mapping = Some(behavior);
        overrides.tun.udp_filtering = Some(behavior);
        overrides.tun.udp_nat_max = number(1, 1_000_000);
        overrides.cache_file = CacheFileOverrides {
            path: "own.db".into(),
            store_dns: Some(true),
            store_fakeip: Some(true),
            buffer_size_mib: number(1, 1024),
            flush_interval_seconds: number(1, 86400),
        };
        overrides.unified_delay = Some(smallest);
        overrides.clash_api = ClashApiOverrides {
            external_controller: "127.0.0.1:9091".into(),
            secret: "clash".into(),
            default_mode: "Rule".into(),
            allow_origin: vec!["*".into()],
            allow_private_network: Some(smallest),
            external_ui: "ui".into(),
            external_ui_download_url: "https://example.com/ui.zip".into(),
            external_ui_download_detour: "direct".into(),
        };
        for mode in DnsCacheMode::ALL {
            overrides.dns_cache =
                DnsCacheOverrides { mode: Some(*mode), optimistic_timeout_hours: number(1, 8760).unwrap(), capacity: number(1024, 1_000_000) };
            for dns in [json!({"disable_cache": true}), json!({"disable_expire": true}), json!({"optimistic": true})] {
                let output = rewrite::apply(Config::parse(&profile(dns.clone())).unwrap(), &Context { overrides: &overrides, tun: true });
                let (_stop, stopped) = tokio::sync::oneshot::channel();
                let checked = core.check(&output.config.to_json(), stopped).await;
                assert!(checked.is_ok(), "{mode:?} {dns} {:?}", checked.err());
            }
        }
    }
}
