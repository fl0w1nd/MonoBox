use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::time::Duration;

use app_state::core::dns::{self, Entry, Filter, History, Method, Older, Outcome, Period, QueryLog, Reading, Status, Storage};
use app_state::core::{Core, Metrics, SessionId, Snapshot};
use app_state::{Error, ErrorKind};
use app_state::helper::Connection;
use helper_api::proto::{self, ApiEndpoint, CoreState};
use serde_json::json;
use tokio::sync::watch;
use tonic::Code;

fn binary() -> Option<PathBuf> {
    let path = std::env::var_os("SING_BOX_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box"));
    if path.exists() {
        Some(path)
    } else {
        eprintln!("skipped: no sing-box binary at {}", path.display());
        None
    }
}

fn free_port() -> u16 {
    // Below the ephemeral ranges, from which the system hands a released port to another test.
    static NEXT: AtomicU16 = AtomicU16::new(20_000);
    std::iter::repeat_with(|| NEXT.fetch_add(1, Ordering::Relaxed)).find(|&port| TcpListener::bind(("127.0.0.1", port)).is_ok()).unwrap()
}

fn http_204(port: u16) {
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0; 1024];
            let _ = stream.read(&mut buf);
            std::thread::sleep(Duration::from_millis(20));
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
        }
    });
}

fn stun_server() -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut buf = [0; 1500];
        while let Ok((n, from)) = socket.recv_from(&mut buf) {
            let std::net::SocketAddr::V4(from) = from else { continue };
            if n < 20 || buf[..2] != [0x00, 0x01] {
                continue;
            }
            let mut reply = vec![0x01, 0x01, 0x00, 0x0c];
            reply.extend_from_slice(&buf[4..20]);
            reply.extend_from_slice(&[0x00, 0x20, 0x00, 0x08, 0x00, 0x01]);
            reply.extend_from_slice(&(from.port() ^ 0x2112).to_be_bytes());
            reply.extend_from_slice(&(u32::from(*from.ip()) ^ 0x2112_a442).to_be_bytes());
            let _ = socket.send_to(&reply, from);
        }
    });
    port
}

struct Running {
    child: Child,
    _dir: tempfile::TempDir,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_core(binary: &PathBuf, api_port: u16, mixed_port: u16, test_port: u16) -> Running {
    run_core(binary, json!({
        "log": {"level": "info"},
        "inbounds": [{"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": mixed_port}],
        "outbounds": [
            {"type": "selector", "tag": "proxy", "outbounds": ["a", "b", "auto"], "default": "a"},
            {"type": "urltest", "tag": "auto", "outbounds": ["a", "b"],
             "url": format!("http://127.0.0.1:{test_port}/"), "interval": "10m"},
            {"type": "direct", "tag": "a"},
            {"type": "direct", "tag": "b"}
        ],
        "route": {
            "rules": [{"clash_mode": "Direct", "outbound": "a"}, {"clash_mode": "Global", "outbound": "proxy"}],
            "final": "proxy"
        },
        "services": [{"type": "api", "tag": "api", "listen": "127.0.0.1", "listen_port": api_port, "secret": "s3cret"}]
    }))
}

fn run_core(binary: &PathBuf, config: serde_json::Value) -> Running {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, config.to_string()).unwrap();
    let child = Command::new(binary)
        .args(["run", "-c"])
        .arg(&path)
        .current_dir(dir.path())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    Running { child, _dir: dir }
}

fn connected(state: CoreState, invocation_id: u64, api: Option<(u16, &str)>) -> Connection {
    let mut status = proto::Status {
        invocation_id,
        api: api.map(|(port, secret)| ApiEndpoint { port: port.into(), secret: secret.into(), web_dashboard: false }),
        ..Default::default()
    };
    status.set_state(state);
    Connection::Connected { status: Box::new(status) }
}

async fn wait(rx: &mut watch::Receiver<Snapshot>, what: &str, want: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let found = tokio::time::timeout(Duration::from_secs(15), rx.wait_for(|s| want(s))).await.map(|s| s.unwrap().clone());
    found.unwrap_or_else(|_| panic!("timed out waiting for {what}; last snapshot: {:#?}", *rx.borrow()))
}

async fn wait_for<T, R>(rx: &mut watch::Receiver<T>, what: &str, find: impl Fn(&T) -> Option<R>) -> R {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(found) = find(&rx.borrow_and_update()) {
            return found;
        }
        match tokio::time::timeout_at(deadline, rx.changed()).await {
            Err(_) => panic!("timed out waiting for {what}"),
            Ok(Err(_)) => panic!("closed while waiting for {what}"),
            Ok(Ok(())) => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn follows_a_real_core() {
    let Some(binary) = binary() else {
        return;
    };
    let (api_port, mixed_port, test_port) = (free_port(), free_port(), free_port());
    let _core = start_core(&binary, api_port, mixed_port, test_port);

    let (connection_tx, connection) = watch::channel(Connection::Connecting);
    let core = Core::spawn(&tokio::runtime::Handle::current(), connection);
    let mut snapshot = core.snapshot();

    assert_eq!(*snapshot.borrow(), Snapshot::default());
    assert_eq!(core.set_mode(None, "Global".into()).await, Err(ErrorKind::CoreNotRunning.into()));

    connection_tx.send_replace(connected(CoreState::Running, 1, Some((free_port(), "s3cret"))));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(snapshot.borrow().session, None);

    connection_tx.send_replace(connected(CoreState::Running, 1, Some((api_port, "s3cret"))));
    let s = wait(&mut snapshot, "groups", |s| s.groups.len() == 2).await;
    let session = s.session;
    assert!(session.is_some());
    let proxy = s.groups.iter().find(|g| g.tag == "proxy").unwrap();
    assert!(proxy.selectable);
    assert_eq!(proxy.selected, "a");
    assert_eq!(proxy.items.iter().map(|i| i.tag.as_str()).collect::<Vec<_>>(), ["a", "b", "auto"]);
    let auto = s.groups.iter().find(|g| g.tag == "auto").unwrap();
    assert!(!auto.selectable);
    assert_eq!(auto.kind, "urltest");
    assert!(auto.items.iter().all(|i| i.delay.is_none()), "{auto:#?}");

    let s = wait(&mut snapshot, "modes and traffic", |s| s.modes.is_some() && s.sampled).await;
    let mut metrics = core.metrics();
    let sample = wait_for(&mut metrics, "a traffic sample", |m| m.traffic.map(|t| (m.session, t))).await;
    assert_eq!(sample.0, session);
    let mut quiet = false;
    for _ in 0..5 {
        snapshot.borrow_and_update();
        for _ in 0..2 {
            metrics.borrow_and_update();
            tokio::time::timeout(Duration::from_secs(5), metrics.changed()).await.unwrap().unwrap();
        }
        if !snapshot.has_changed().unwrap() {
            quiet = true;
            break;
        }
    }
    assert!(quiet, "the snapshot changed with every sample");
    assert!(s.received.modes);
    let modes = s.modes.unwrap();
    assert_eq!(modes.list, ["Rule", "Global", "Direct"]);
    assert_eq!(modes.current, "Rule");

    core.select(session, "proxy".into(), "b".into()).await.unwrap();
    wait(&mut snapshot, "selection", |s| s.groups.iter().any(|g| g.tag == "proxy" && g.selected == "b")).await;
    assert!(core.select(session, "proxy".into(), "nope".into()).await.is_err());

    core.set_mode(session, "Direct".into()).await.unwrap();
    wait(&mut snapshot, "mode", |s| s.modes.as_ref().is_some_and(|m| m.current == "Direct")).await;

    http_204(test_port);
    core.url_test_all(session).await.unwrap();
    let s = wait(&mut snapshot, "delays", |s| {
        s.groups.iter().any(|g| g.tag == "auto" && g.items.iter().all(|i| i.delay.is_some()))
    })
    .await;
    assert!(s.testing.is_empty());

    let s = wait(&mut snapshot, "an empty provider list", |s| s.received.providers).await;
    assert!(s.received.groups && s.received.outbounds && s.providers.is_empty());
    let mut connections = core.connections();
    assert_eq!(connections.borrow().session, session);
    assert_eq!(session.unwrap().invocation_id(), 1);
    let mut stream = TcpStream::connect(("127.0.0.1", mixed_port)).unwrap();
    write!(stream, "GET http://127.0.0.1:{test_port}/ HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 204"), "{response}");
    let destination = format!("127.0.0.1:{test_port}");
    let id = wait_for(&mut connections, "closed connection", |t| {
        t.iter().find(|c| c.destination == destination && !c.is_active()).map(|c| c.id.clone())
    })
    .await;
    let c = connections.borrow().get(&id).cloned().unwrap();
    assert_eq!((c.network.as_str(), c.inbound.as_str(), c.outbound.as_str()), ("tcp", "mixed-in", "a"), "{c:#?}");
    assert!(c.down_total > 0 && c.created_at > 0, "{c:#?}");

    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let held_port = held.local_addr().unwrap().port();
    let mut tunnel = TcpStream::connect(("127.0.0.1", mixed_port)).unwrap();
    write!(tunnel, "CONNECT 127.0.0.1:{held_port} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let _server_side = held.accept().unwrap();
    let held_destination = format!("127.0.0.1:{held_port}");
    wait_for(&mut connections, "open tunnel", |t| t.iter().find(|c| c.destination == held_destination && c.is_active()).map(drop)).await;
    core.close_all_connections(session).await.unwrap();
    wait_for(&mut connections, "tunnel closed", |t| t.iter().find(|c| c.destination == held_destination && !c.is_active()).map(drop)).await;

    let mut logs = core.logs();
    assert_eq!(logs.borrow().session, session);
    let line = wait_for(&mut logs, "log lines", |l| l.lines().iter().find(|l| l.text.contains("inbound connection")).cloned()).await;
    assert!(line.elapsed.is_some() && line.conn.is_some(), "{line:#?}");
    assert_eq!(&line.text[line.tag.clone().unwrap()], "inbound/mixed[mixed-in]", "{line:#?}");
    assert_eq!(logs.borrow().configured_level, Some(app_state::core::logs::Level::Info));
    core.clear_logs(session).await.unwrap();
    wait_for(&mut logs, "cleared log", |l| l.lines().is_empty().then_some(())).await;

    assert!(!metrics.borrow().history.is_empty());

    connection_tx.send_replace(connected(CoreState::CheckingConfig, 1, Some((api_port, "s3cret"))));
    core.select(session, "proxy".into(), "a".into()).await.unwrap();
    connection_tx.send_replace(connected(CoreState::Replacing, 1, None));
    wait(&mut snapshot, "cleared while replacing", |s| *s == Snapshot::default()).await;
    wait_for(&mut metrics, "no samples", |m| (*m == Metrics::default()).then_some(())).await;
    wait_for(&mut connections, "no connections", |t| (t.session.is_none() && t.is_empty()).then_some(())).await;
    wait_for(&mut logs, "no lines", |l| (l.session.is_none() && l.lines().is_empty() && l.configured_level.is_none()).then_some(())).await;
    connection_tx.send_replace(connected(CoreState::Starting, 2, None));
    connection_tx.send_replace(connected(CoreState::Running, 2, Some((api_port, "s3cret"))));
    let new = wait(&mut snapshot, "the new session", |s| s.session.is_some()).await.session;
    assert_ne!(new, session);
    assert_eq!(new.unwrap().invocation_id(), 2);
    wait_for(&mut metrics, "the new session's samples", |m| (m.session == new && m.traffic.is_some()).then_some(())).await;
    wait(&mut snapshot, "the new session's first sample", |s| s.session == new && s.sampled).await;
    assert_eq!(core.select(session, "proxy".into(), "b".into()).await, Err(ErrorKind::Superseded.into()));
    core.select(new, "proxy".into(), "b".into()).await.unwrap();
    wait(&mut snapshot, "the new session's groups", |s| s.groups.iter().any(|g| g.tag == "proxy" && g.selected == "b")).await;

    connection_tx.send_replace(connected(CoreState::Stopped, 1, None));
    wait(&mut snapshot, "cleared", |s| *s == Snapshot::default()).await;
    wait_for(&mut metrics, "no samples", |m| (*m == Metrics::default()).then_some(())).await;
    wait_for(&mut connections, "no connections", |t| t.is_empty().then_some(())).await;
    assert_eq!(core.url_test(new, "auto".into()).await, Err(ErrorKind::Superseded.into()));
}

#[test]
fn the_built_in_profile_with_tun_on_passes_check() {
    use singbox_config::rewrite::{self, Context};
    use singbox_config::{Config, Overrides};

    let Some(binary) = binary() else {
        return;
    };
    let mut overrides = Overrides { proxy_port: free_port(), ..Default::default() };
    overrides.api.port = free_port();
    overrides.api.secret = "s".into();
    let dir = tempfile::tempdir().unwrap();
    let config = Config::parse(app_state::profiles::DEFAULT_CONFIG).unwrap();
    let output = rewrite::apply(config, &Context { overrides: &overrides, tun: true });
    let path = dir.path().join("config.json");
    std::fs::write(&path, output.config.to_json()).unwrap();
    let check = Command::new(binary).arg("check").arg("-c").arg(&path).current_dir(dir.path()).output().unwrap();
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
    assert!(check.stderr.is_empty(), "no warnings: {}", String::from_utf8_lossy(&check.stderr));
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_tests_and_force_relay_through_a_real_core() {
    let Some(binary) = binary() else {
        return;
    };
    let (api_port, mixed_port, test_port) = (free_port(), free_port(), free_port());
    let _core = start_core(&binary, api_port, mixed_port, test_port);
    http_204(test_port);
    let (connection_tx, connection) = watch::channel(Connection::Connecting);
    let core = Core::spawn(&tokio::runtime::Handle::current(), connection);

    let live = core.stun(None, "127.0.0.1:1".into(), String::new());
    let mut stun = live.subscribe();
    let ended = wait_for(&mut stun, "no core", |t| (!t.running).then(|| t.clone())).await;
    assert_eq!(ended.error, Some(ErrorKind::CoreNotRunning.into()));

    connection_tx.send_replace(connected(CoreState::Running, 1, Some((api_port, "s3cret"))));
    let mut tailscale = core.tailscale();
    let reported = wait_for(&mut tailscale, "status", |t| t.session).await;
    assert!(!wait_for(&mut tailscale, "force relay", |t| t.force_relay).await);
    assert!(tailscale.borrow().endpoints.is_empty());
    core.set_force_relay(Some(reported), true).await.unwrap();
    wait_for(&mut tailscale, "force relay on", |t| (t.force_relay == Some(true)).then_some(())).await;
    core.set_force_relay(Some(reported), false).await.unwrap();
    wait_for(&mut tailscale, "force relay off", |t| (t.force_relay == Some(false)).then_some(())).await;

    let session = core.snapshot().borrow().session;
    assert_eq!(session, Some(reported));
    let live = core.stun(session, format!("localhost:{}", stun_server()), "a".into());
    let mut stun = live.subscribe();
    let done = wait_for(&mut stun, "STUN result", |t| (!t.running).then(|| t.clone())).await;
    assert_eq!(done.error, None, "{done:#?}");
    assert!(done.address.starts_with("127.0.0.1:"), "{done:#?}");
    assert_eq!((done.nat_detectable, done.mapping, done.filtering), (Some(false), None, None));

    let live = core.network_quality(session, format!("http://127.0.0.1:{test_port}/"), String::new(), 20, false, false);
    let mut quality = live.subscribe();
    let failed = wait_for(&mut quality, "network quality failure", |t| (!t.running).then(|| t.clone())).await;
    assert!(failed.error.is_some() && failed.accuracy.is_none(), "{failed:#?}");

    let live = core.stun(session, "192.0.2.1:3478".into(), String::new());
    live.stop();
    let stopped = live.get().clone();
    assert!(!stopped.running && stopped.error.is_none(), "{stopped:#?}");

    connection_tx.send_replace(connected(CoreState::Stopped, 1, None));
    wait_for(&mut tailscale, "cleared", |t| (*t == app_state::core::Tailscale::default()).then_some(())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_core_tells_its_refusals_apart_and_updates_a_provider_before_answering() {
    let Some(binary) = binary() else {
        return;
    };
    let (api_port, subscription_port) = (free_port(), free_port());
    let (replies, pending) = std::sync::mpsc::channel::<(&str, String)>();
    let listener = TcpListener::bind(("127.0.0.1", subscription_port)).unwrap();
    let (requested, mut requests) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 1024]);
            let _ = requested.send(());
            let Ok((status, body)) = pending.recv() else { return };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let nodes = |tags: &[&str]| {
        let nodes: Vec<_> = tags.iter().map(|tag| json!({"type": "http", "tag": tag, "server": "127.0.0.1", "server_port": 9})).collect();
        json!({ "outbounds": nodes }).to_string()
    };
    replies.send(("200 OK", nodes(&["一/A 01"]))).unwrap();
    let _core = run_core(&binary, json!({
        "log": {"level": "info"},
        "http_clients": [{"tag": "direct"}],
        "providers": [{"type": "remote", "tag": "机场/一 号", "url": format!("http://127.0.0.1:{subscription_port}/"), "http_client": "direct", "tag_prefix": ""}],
        "outbounds": [
            {"type": "selector", "tag": "代理/主 A", "outbounds": ["直连"], "providers": ["机场/一 号"]},
            {"type": "urltest", "tag": "自动", "outbounds": ["直连"], "url": "http://127.0.0.1:9/", "interval": "10m"},
            {"type": "direct", "tag": "直连"}
        ],
        "services": [{"type": "api", "tag": "api", "listen": "127.0.0.1", "listen_port": api_port, "secret": "s3cret"}]
    }));
    let (_connection, connection) = watch::channel(connected(CoreState::Running, 1, Some((api_port, "s3cret"))));
    let core = Core::spawn(&tokio::runtime::Handle::current(), connection);
    let mut snapshot = core.snapshot();
    let holds = |s: &Snapshot, tag: &str| s.providers.iter().any(|p| !p.updating && p.items.iter().any(|i| i.tag == tag));
    let session = wait(&mut snapshot, "the first content", |s| holds(s, "一/A 01") && s.received.groups).await.session;
    requests.recv().await.unwrap();
    let refused = |result: Result<(), app_state::Error>| result.unwrap_err().kind().clone();

    for _repeated in 0..2 {
        core.select(session, "代理/主 A".into(), "一/A 01".into()).await.unwrap();
    }
    wait(&mut snapshot, "a node of the provider", |s| s.groups.iter().any(|g| g.tag == "代理/主 A" && g.selected == "一/A 01")).await;
    assert_eq!(refused(core.select(session, "无".into(), "直连".into()).await), ErrorKind::CoreStatus(Code::NotFound));
    assert_eq!(refused(core.select(session, "代理/主 A".into(), "无".into()).await), ErrorKind::CoreStatus(Code::NotFound));
    assert_eq!(refused(core.select(session, "自动".into(), "直连".into()).await), ErrorKind::CoreStatus(Code::InvalidArgument));
    assert_eq!(refused(core.url_test(session, "无".into()).await), ErrorKind::CoreStatus(Code::NotFound));
    core.url_test(session, "一/A 01".into()).await.unwrap();
    assert_eq!(refused(core.update_provider(session, "无".into()).await), ErrorKind::CoreStatus(Code::NotFound));

    let provider = || "机场/一 号".to_owned();
    let update = tokio::spawn(core.update_provider(session, provider()));
    requests.recv().await.unwrap();
    assert_eq!(refused(core.update_provider(session, provider()).await), ErrorKind::CoreStatus(Code::Aborted));
    assert!(!update.is_finished());
    replies.send(("200 OK", nodes(&["二/B 02"]))).unwrap();
    update.await.unwrap().unwrap();
    wait(&mut snapshot, "the new content", |s| holds(s, "二/B 02") && !holds(s, "一/A 01")).await;

    for (status, body) in [("500 Internal Server Error", String::new()), ("200 OK", "not a subscription".into())] {
        replies.send((status, body)).unwrap();
        assert_eq!(refused(core.update_provider(session, provider()).await), ErrorKind::CoreStatus(Code::FailedPrecondition), "{status}");
        wait(&mut snapshot, "the failure", |s| s.providers.iter().any(|p| p.error.is_some() && !p.updating) && holds(s, "二/B 02")).await;
    }
    replies.send(("200 OK", json!({ "outbounds": [
        {"type": "http", "tag": "三/C 03", "server": "127.0.0.1", "server_port": 9}, {"type": "http", "tag": "坏", "server_port": "x"}
    ] }).to_string())).unwrap();
    assert_eq!(refused(core.update_provider(session, provider()).await), ErrorKind::CoreStatus(Code::FailedPrecondition));
    wait(&mut snapshot, "the part that could be applied", |s| holds(s, "三/C 03")).await;
}

fn echo_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || std::io::copy(&mut &stream, &mut &stream));
        }
    });
    port
}

fn dns_server() -> (u16, Arc<AtomicUsize>) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    let queries = Arc::new(AtomicUsize::new(0));
    let counted = queries.clone();
    std::thread::spawn(move || {
        let mut buf = [0; 512];
        while let Ok((_, from)) = socket.recv_from(&mut buf) {
            counted.fetch_add(1, Ordering::SeqCst);
            let name = 12 + buf[12..].iter().position(|b| *b == 0).unwrap() + 1;
            let (rcode, answers) = match &buf[13..13 + buf[12] as usize] {
                b"silent" => continue,
                b"missing" => (3, 0),
                b"empty" => (0, 0),
                b"alias" => (3, 1),
                _ => (0, 1),
            };
            let mut reply = [&buf[..2], &[0x81, 0x80 | rcode, 0, 1, 0, answers, 0, 0, 0, 0], &buf[12..name + 4]].concat();
            if rcode == 3 && answers > 0 {
                reply.extend_from_slice(b"\xc0\x0c\0\x05\0\x01\0\0\0\x3c\0\x0e\x07missing\x04test\0");
            } else if answers > 0 {
                reply.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0x0e, 0x10, 0, 4, 127, 0, 0, 1]);
            }
            let _ = socket.send_to(&reply, from);
        }
    });
    (port, queries)
}

fn tunnel(mixed_port: u16, target: &str) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", mixed_port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(stream, "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").unwrap();
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        reply.push(byte[0]);
    }
    assert!(reply.starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&reply));
    assert!(echoes(&mut stream));
    stream
}

fn echoes(stream: &mut TcpStream) -> bool {
    let mut back = [0; 4];
    stream.write_all(b"ping").and_then(|()| stream.read_exact(&mut back)).is_ok() && back == *b"ping"
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_core_closes_connections_and_clears_its_logs_and_dns_cache() {
    let Some(binary) = binary() else {
        return;
    };
    let (api_port, mixed_port, echo_port) = (free_port(), free_port(), echo_server());
    let (dns_port, queries) = dns_server();
    let _core = run_core(&binary, json!({
        "log": {"level": "info"},
        "dns": {"servers": [{"type": "udp", "tag": "dns", "server": "127.0.0.1", "server_port": dns_port}], "strategy": "ipv4_only"},
        "inbounds": [{"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": mixed_port}],
        "outbounds": [{"type": "direct", "tag": "direct"}],
        "route": {"default_domain_resolver": "dns"},
        "services": [{"type": "api", "tag": "api", "listen": "127.0.0.1", "listen_port": api_port, "secret": "s3cret"}]
    }));
    let (_connection, connection) = watch::channel(connected(CoreState::Running, 1, Some((api_port, "s3cret"))));
    let core = Core::spawn(&tokio::runtime::Handle::current(), connection);
    let session = wait(&mut core.snapshot(), "the session", |s| s.session.is_some()).await.session;
    let (mut connections, mut logs) = (core.connections(), core.logs());

    let target = format!("echo.test:{echo_port}");
    let mut tunnels: Vec<_> = (0..3).map(|_| tunnel(mixed_port, &target)).collect();
    assert_eq!(queries.load(Ordering::SeqCst), 1);
    let mut ids = Vec::new();
    for tunnel in &tunnels {
        let source = tunnel.local_addr().unwrap().to_string();
        ids.push(wait_for(&mut connections, "an open tunnel", |t| t.iter().find(|c| c.source == source && c.is_active()).map(|c| c.id.clone())).await);
    }

    for id in [&ids[0], &ids[0], "00000000-0000-4000-8000-000000000000", "3141592", ""] {
        core.close_connection(session, id.into()).await.unwrap();
    }
    wait_for(&mut connections, "the closed tunnel", |t| t.get(&ids[0]).filter(|c| !c.is_active()).map(drop)).await;
    assert_eq!(tunnels.iter_mut().map(echoes).collect::<Vec<_>>(), [false, true, true]);
    assert!(ids[1..].iter().all(|id| connections.borrow().get(id).unwrap().is_active()));

    for _repeated in 0..2 {
        core.close_all_connections(session).await.unwrap();
    }
    wait_for(&mut connections, "no open tunnel", |t| (!t.is_empty() && t.iter().all(|c| !c.is_active())).then_some(())).await;
    assert_eq!(tunnels.iter_mut().map(echoes).collect::<Vec<_>>(), [false; 3]);

    let last = wait_for(&mut logs, "log lines", |l| l.lines().back().map(|line| line.seq)).await;
    core.clear_logs(session).await.unwrap();
    wait_for(&mut logs, "an empty log", |l| l.lines().front().is_none_or(|line| line.seq > last).then_some(())).await;
    tunnel(mixed_port, &target);
    wait_for(&mut logs, "lines after clearing", |l| l.lines().iter().find(|line| line.seq > last && line.text.contains("inbound connection")).map(drop)).await;

    assert_eq!(queries.load(Ordering::SeqCst), 1);
    for expected in 2..4 {
        core.clear_dns_cache(session).await.unwrap();
        for _cached in 0..2 {
            tunnel(mixed_port, &target);
            assert_eq!(queries.load(Ordering::SeqCst), expected);
        }
    }
}

const EVER: Period = Period::Past { since: 0, until: 0 };

struct Resolver {
    core: Core,
    session: Option<SessionId>,
    connection: watch::Sender<Connection>,
    mixed_port: u16,
    _running: Running,
}

impl Resolver {
    async fn start(binary: &PathBuf, dns_port: u16, log: serde_json::Value) -> Self {
        let (api_port, mixed_port) = (free_port(), free_port());
        let running = run_core(binary, json!({
            "log": {"level": "info"},
            "experimental": {"dns_query_log": log},
            "dns": {
                "servers": [
                    {"type": "udp", "tag": "main", "server": "127.0.0.1", "server_port": dns_port},
                    {"type": "udp", "tag": "other", "server": "127.0.0.1", "server_port": dns_port},
                    {"type": "fakeip", "tag": "fake", "inet4_range": "198.18.0.0/15"}
                ],
                "rules": [
                    {"domain": "blocked.test", "action": "reject"},
                    {"domain": "dropped.test", "action": "reject", "method": "drop"},
                    {"domain": "fake.test", "query_type": "A", "action": "route", "server": "fake"},
                    {"domain": "other.test", "action": "route", "server": "other"},
                    {"domain_suffix": "many.test", "action": "predefined", "rcode": "NXDOMAIN"}
                ],
                "final": "main"
            },
            "inbounds": [{"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": mixed_port}],
            "outbounds": [{"type": "direct", "tag": "direct"}],
            "route": {"default_domain_resolver": "main"},
            "services": [{"type": "api", "tag": "api", "listen": "127.0.0.1", "listen_port": api_port, "secret": "s3cret"}]
        }));
        let (connection, receiver) = watch::channel(connected(CoreState::Running, 1, Some((api_port, "s3cret"))));
        let core = Core::spawn(&tokio::runtime::Handle::current(), receiver);
        let session = wait(&mut core.snapshot(), "the DNS query capability", |s| s.supports(dns::QUERY)).await.session;
        Self { core, session, connection, mixed_port, _running: running }
    }

    fn read(&self, filter: Filter, period: Period) -> Reading {
        self.core.dns_query_log(self.session, filter, period)
    }

    async fn history(&self, filter: Filter, period: Period, before: Option<u64>, limit: usize) -> History {
        self.core.dns_query_history(self.session, filter, period, before, limit).await.unwrap()
    }

    async fn pages(&self, filter: Filter, limit: usize) -> Vec<History> {
        let mut pages = vec![self.history(filter.clone(), EVER, None, limit).await];
        while let Some(before) = pages.last().unwrap().next_before {
            pages.push(self.history(filter.clone(), EVER, Some(before), limit).await);
        }
        pages
    }

    async fn ask(&self, domain: &str, query_type: &str) -> Option<Result<Entry, Error>> {
        let live = self.core.query_dns(self.session, domain.into(), query_type.into());
        wait_for(&mut live.subscribe(), domain, |q| (!q.running).then(|| q.answer.clone())).await
    }

    async fn answer(&self, domain: &str) -> Entry {
        self.ask(domain, "A").await.unwrap().unwrap()
    }
}

async fn log_where(reading: &Reading, what: &str, reached: impl Fn(&QueryLog) -> bool) -> QueryLog {
    wait_for(&mut reading.subscribe(), what, |log| reached(log).then(|| log.clone())).await
}

fn domains(log: &QueryLog) -> Vec<&str> {
    log.entries.iter().map(|e| e.domain.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_core_answers_dns_queries_with_its_query_log_off() {
    let Some(binary) = binary() else {
        return;
    };
    let resolver = Resolver::start(&binary, dns_server().0, json!({"enabled": false})).await;
    let entry = resolver.answer("a.test").await;
    assert_eq!((entry.outcome(), entry.answers[0].value.as_str(), entry.ttl), (Outcome::Answered, "127.0.0.1", Some(3600)));
    let reading = resolver.read(Filter::default(), Period::Live);
    let log = log_where(&reading, "the state of the log", |log| log.storage.is_some()).await;
    assert_eq!((log.storage, log.loaded, log.error), (Some(Storage::Disabled), false, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_core_reports_each_kind_of_dns_answer_once() {
    let Some(binary) = binary() else {
        return;
    };
    let resolver = Resolver::start(&binary, dns_server().0, json!({"enabled": true, "memory_only": true})).await;
    let reading = resolver.read(Filter::default(), Period::Live);
    let log = log_where(&reading, "an empty log", |log| log.loaded).await;
    assert_eq!((log.storage, log.entries.len(), log.older), (Some(Storage::Memory), 0, Older::End));

    let before = app_state::format::now_ms();
    let first = resolver.answer("a.test").await;
    assert_eq!((first.status, first.servers(), first.method, first.query_type.as_str()), (Some(Status::Upstream), vec!["main"], Some(Method::Exchange), "A"));
    assert!((before..=app_state::format::now_ms()).contains(&first.time), "{first:#?}");
    assert!(first.duration > Duration::ZERO && first.duration < Duration::from_secs(5), "{first:#?}");
    let cached = resolver.answer("a.test").await;
    assert_eq!((cached.cached(), cached.upstreams.len(), &cached.answers), (true, 0, &first.answers));
    let missing = resolver.answer("missing.test").await;
    assert_eq!((missing.outcome(), missing.status), (Outcome::Rcode("NXDOMAIN".into()), Some(Status::Upstream)));
    let dangling = resolver.answer("alias.test").await;
    assert_eq!((dangling.outcome(), dangling.answers[0].value.as_str(), dangling.upstreams[0].rcode.as_str()), (Outcome::Rcode("NXDOMAIN".into()), "missing.test.", "NXDOMAIN"));
    assert_eq!(resolver.answer("empty.test").await.outcome(), Outcome::NoRecords);
    let blocked = resolver.answer("blocked.test").await;
    assert_eq!((blocked.outcome(), blocked.rules.len(), blocked.upstreams.len()), (Outcome::Rejected, 1, 0));
    assert_eq!(resolver.answer("dropped.test").await.outcome(), Outcome::Rejected);
    let fake = resolver.answer("fake.test").await;
    assert_eq!((fake.status, fake.servers()), (Some(Status::FakeIp), vec!["fake"]));
    assert_eq!(resolver.answer("other.test").await.servers(), ["other"]);
    let silent = resolver.answer("silent.test").await;
    assert_eq!((silent.outcome(), silent.status, silent.rcode.as_str()), (Outcome::TimedOut, Some(Status::Error), ""));

    let (a, aaaa, both) = tokio::join!(resolver.ask("a.test", "A"), resolver.ask("a.test", "AAAA"), resolver.ask("a.test", "A,AAAA"));
    assert_eq!((a.unwrap().unwrap().query_type.as_str(), aaaa.unwrap().unwrap().query_type.as_str()), ("A", "AAAA"));
    assert_eq!(both.unwrap().unwrap_err().kind(), &ErrorKind::CoreStatus(Code::InvalidArgument));

    tunnel(resolver.mixed_port, &format!("echo.test:{}", echo_server()));
    let log = log_where(&reading, "every query", |log| log.entries.len() >= 13).await;
    let mut ids: Vec<u64> = log.entries.iter().map(|e| e.id).collect();
    assert!(ids.is_sorted_by(|a, b| a > b), "{ids:?}");
    ids.retain(|id| [&first, &cached, &silent].iter().any(|e| e.id == *id));
    assert_eq!(ids, [silent.id, cached.id, first.id]);
    let lookup = log.entries.iter().find(|e| e.method == Some(Method::Lookup)).unwrap();
    assert_eq!((lookup.domain.as_str(), lookup.answers[0].value.as_str(), lookup.answers[0].kind.as_deref(), lookup.ttl), ("echo.test", "127.0.0.1", None, None));
    assert!(lookup.query_types().iter().all(|t| matches!(t.as_str(), "A" | "AAAA")), "{lookup:#?}");

    let filter = Filter { search: "TEST".into(), status: Some(Status::Upstream), server: "other".into(), ..Default::default() };
    let filtered = resolver.read(filter, Period::Past { since: before, until: app_state::format::now_ms() });
    assert_eq!(domains(&log_where(&filtered, "one server", |log| log.loaded).await), ["other.test"]);
    let future = resolver.read(Filter::default(), Period::Past { since: before + 3_600_000, until: before + 7_200_000 });
    assert!(log_where(&future, "a later period", |log| log.loaded).await.entries.is_empty());

    resolver.connection.send_replace(connected(CoreState::Stopped, 1, None));
    wait(&mut resolver.core.snapshot(), "the end", |s| s.session.is_none()).await;
    assert_eq!(reading.get().error, None);
    assert_eq!(resolver.ask("a.test", "A").await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_core_pages_past_the_entries_kept_while_following_and_keeps_history_over_a_restart() {
    let Some(binary) = binary() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (dns_port, _) = dns_server();
    let log_dir = dir.path().join("dns-log");
    let persistent = json!({"enabled": true, "path": log_dir, "flush_interval": "1s"});
    let resolver = Resolver::start(&binary, dns_port, persistent.clone()).await;
    resolver.answer("first.test").await;
    let reading = resolver.read(Filter::default(), Period::Live);
    let log = log_where(&reading, "the first entry", |log| log.loaded && !log.entries.is_empty()).await;
    assert_eq!((log.storage, log.older), (Some(Storage::Persistent), Older::End));

    for n in 0..1100 {
        resolver.answer(&format!("n{n}.many.test")).await;
    }
    let last = resolver.answer("last.test").await;
    let log = log_where(&reading, "the last entry", |log| log.entries.first().is_some_and(|e| e.id == last.id)).await;
    assert_eq!((log.entries.len(), &log.older), (1000, &Older::More));
    reading.hold();
    let after = resolver.answer("after.test").await;
    reading.load_older();
    let whole = log_where(&reading, "everything older", |log| log.older == Older::End).await;
    let ids: Vec<u64> = whole.entries.iter().map(|e| e.id).filter(|id| *id <= last.id).collect();
    assert_eq!(ids, (1..=last.id).rev().collect::<Vec<_>>());
    assert_eq!((last.id, whole.entries.last().unwrap().domain.as_str()), (1102, "first.test"));

    let written = || std::fs::read_dir(&log_dir).unwrap().flatten().any(|file| std::fs::read(file.path()).unwrap().windows(10).any(|text| text == b"after.test"));
    tokio::time::timeout(Duration::from_secs(15), async {
        while !written() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    drop(resolver);
    let resolver = Resolver::start(&binary, dns_port, persistent).await;
    let reading = resolver.read(Filter { search: "after".into(), ..Default::default() }, Period::Live);
    let log = log_where(&reading, "the history of the earlier process", |log| log.loaded).await;
    assert_eq!((domains(&log), log.entries[0].id), (vec!["after.test"], after.id));

    resolver.core.clear_dns_query_log(resolver.session).await.unwrap();
    let reading = resolver.read(Filter::default(), Period::Live);
    let log = log_where(&reading, "a cleared log", |log| log.loaded).await;
    assert_eq!((log.entries.len(), log.older), (0, Older::End));
    let next = resolver.answer("next.test").await;
    let log = log_where(&reading, "an entry after clearing", |log| !log.entries.is_empty()).await;
    assert_eq!(domains(&log), ["next.test"]);
    assert!(next.id > after.id);
}

fn ids(pages: &[History]) -> Vec<u64> {
    pages.iter().flat_map(|page| &page.entries).map(|e| e.id).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_core_keeps_only_the_recent_history_in_memory() {
    let Some(binary) = binary() else {
        return;
    };
    let dns_port = dns_server().0;
    let log = json!({"enabled": true, "memory_only": true, "memory_size": 5});
    let resolver = Resolver::start(&binary, dns_port, log.clone()).await;
    let mut asked = Vec::new();
    for domain in ["a.test", "a.test", "other.test", "b.test", "fake.test", "blocked.test", "c.test", "other.test"] {
        asked.push(resolver.answer(domain).await);
    }
    let kept: Vec<u64> = asked.iter().rev().take(5).map(|e| e.id).collect();
    let pages = resolver.pages(Filter::default(), 2).await;
    assert_eq!((ids(&pages), pages.len(), pages[0].storage), (kept, 3, Storage::Memory));
    assert_eq!(pages[0].entries[0], asked[7]);
    assert!(asked[7].cached && !asked[7].optimistic && asked[5].rules[0].action_type == "reject", "{asked:#?}");
    assert_eq!(resolver.history(Filter::default(), EVER, Some(asked[1].id), 2).await.entries, []);
    assert_eq!(resolver.history(Filter { search: "absent".into(), ..Default::default() }, EVER, None, 2).await, History { storage: Storage::Memory, entries: Vec::new(), next_before: None });
    drop(resolver);

    let resolver = Resolver::start(&binary, dns_port, log).await;
    assert!(resolver.history(Filter::default(), EVER, None, 50).await.entries.is_empty());
    assert_eq!(resolver.answer("a.test").await.id, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_core_pages_its_filtered_history_over_restarts_until_it_is_no_longer_kept_on_disk() {
    let Some(binary) = binary() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dns-log");
    let dns_port = dns_server().0;
    let log = |enabled: bool, memory_only: bool| json!({"enabled": enabled, "memory_only": memory_only, "path": path, "flush_interval": "1s"});

    let resolver = Resolver::start(&binary, dns_port, log(false, false)).await;
    let unrecorded = resolver.answer("alias.test").await;
    assert_eq!((unrecorded.id, unrecorded.outcome()), (0, Outcome::Rcode("NXDOMAIN".into())));
    assert_eq!(resolver.history(Filter::default(), EVER, None, 50).await, History { storage: Storage::Disabled, entries: Vec::new(), next_before: None });
    assert!(!path.exists());
    drop(resolver);

    let mut missing = Vec::new();
    let mut every = Vec::new();
    for _run in 0..2 {
        let resolver = Resolver::start(&binary, dns_port, log(true, false)).await;
        for _asked in 0..2 {
            every.push(resolver.answer("a.test").await.id);
        }
        for n in 0..5 {
            every.push(resolver.answer(&format!("n{n}.many.test")).await.id);
            let alias = resolver.answer("missing.test").await;
            every.push(alias.id);
            missing.push(alias);
        }
        let pages = resolver.pages(Filter::default(), 3).await;
        assert_eq!((ids(&pages), pages[0].storage), (every.iter().rev().copied().collect(), Storage::Persistent));
        let filter = Filter { search: "MISSING".into(), query_type: Some("a".into()), method: Some(Method::Exchange), ..Default::default() };
        assert_eq!(ids(&resolver.pages(filter, 2).await), missing.iter().rev().map(|e| e.id).collect::<Vec<_>>());
        let at = missing.last().unwrap().time;
        let within = resolver.history(Filter::default(), Period::Past { since: at, until: at }, None, 50).await;
        assert!(within.entries.iter().any(|e| e.id == missing.last().unwrap().id) && within.entries.iter().all(|e| e.time == at));
        let cached = resolver.history(Filter { status: Some(Status::Cached), ..Default::default() }, EVER, None, 50).await;
        assert!(!cached.entries.is_empty() && cached.entries.iter().all(|e| e.status == Some(Status::Cached) && e.cached));
        assert!(resolver.history(Filter { server: "MAIN".into(), ..Default::default() }, EVER, None, 50).await.entries.is_empty());
        let main = resolver.history(Filter { server: "main".into(), ..Default::default() }, EVER, None, 50).await;
        assert!(!main.entries.is_empty() && main.entries.iter().all(|e| e.servers() == ["main"]));
        wait_until_written(&path, every.last().unwrap()).await;
    }

    for (enabled, memory_only, storage) in [(true, true, Storage::Memory), (false, false, Storage::Disabled)] {
        let resolver = Resolver::start(&binary, dns_port, log(enabled, memory_only)).await;
        assert_eq!(resolver.history(Filter::default(), EVER, None, 50).await, History { storage, entries: Vec::new(), next_before: None });
        assert!(std::fs::read_dir(&path).unwrap().count() > 0);
    }
}

async fn wait_until_written(dir: &std::path::Path, id: &u64) {
    let line = format!("{{\"id\":{id},");
    tokio::time::timeout(Duration::from_secs(15), async {
        while !std::fs::read_dir(dir).unwrap().flatten().any(|file| std::fs::read_to_string(file.path()).unwrap().contains(&line)) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
}
