//! `Core` against a real sing-box with its API service. Needs `.cache/bin/sing-box` (or
//! `SING_BOX_BIN`); skipped when it is missing. URL tests hit a local HTTP server, so no network.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use app_state::core::{Core, Metrics, Snapshot};
use app_state::ErrorKind;
use app_state::helper::Connection;
use helper_api::proto::{self, ApiEndpoint, CoreState};
use serde_json::json;
use tokio::sync::watch;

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
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Answers every request with 204, like the usual generate_204 test URL. Waits a little first:
/// the core reports delays in whole milliseconds and 0 means "no result".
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

/// Answers STUN binding requests with the sender's address and nothing else, so a client can
/// learn its address but not how the NAT behaves.
fn stun_server() -> u16 {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut buf = [0; 1500];
        while let Ok((n, from)) = socket.recv_from(&mut buf) {
            let std::net::SocketAddr::V4(from) = from else { continue };
            if n < 20 || buf[..2] != [0x00, 0x01] {
                continue;
            }
            // Binding success, 12 bytes of attributes, the request's cookie and transaction.
            let mut reply = vec![0x01, 0x01, 0x00, 0x0c];
            reply.extend_from_slice(&buf[4..20]);
            // XOR-MAPPED-ADDRESS, IPv4.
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
    let dir = tempfile::tempdir().unwrap();
    let config = json!({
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
    });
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
        api: api.map(|(port, secret)| ApiEndpoint { port: port.into(), secret: secret.into() }),
        ..Default::default()
    };
    status.set_state(state);
    Connection::Connected { version: "test".into(), status: Box::new(status) }
}

async fn wait(rx: &mut watch::Receiver<Snapshot>, what: &str, want: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let found = tokio::time::timeout(Duration::from_secs(15), rx.wait_for(|s| want(s))).await.map(|s| s.unwrap().clone());
    found.unwrap_or_else(|_| panic!("timed out waiting for {what}; last snapshot: {:#?}", *rx.borrow()))
}

/// Waits until `find` returns something; for the channels too large to print.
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
    // The test URL refuses connections until later, so the urltest group's check at startup
    // fails and every delay that shows up comes from a test this client asked for.
    let (api_port, mixed_port, test_port) = (free_port(), free_port(), free_port());
    let _core = start_core(&binary, api_port, mixed_port, test_port);

    let (connection_tx, connection) = watch::channel(Connection::Connecting);
    let core = Core::spawn(&tokio::runtime::Handle::current(), connection);
    let mut snapshot = core.snapshot();

    // Not started yet: nothing, and commands say so.
    assert_eq!(*snapshot.borrow(), Snapshot::default());
    assert_eq!(core.set_mode(None, "Global".into()).await, Err(ErrorKind::CoreNotRunning.into()));

    // Running, by helperd's status, but with no API answering on its port: no session.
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
    // The samples have a channel of their own, of the same session.
    let mut metrics = core.metrics();
    let sample = wait_for(&mut metrics, "a traffic sample", |m| m.traffic.map(|t| (m.session, t))).await;
    assert_eq!(sample.0, session);
    // Samples leave the snapshot as it is: once the session's first answers are in, two samples
    // pass without a change to it.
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
    let modes = s.modes.unwrap();
    // The core adds "Rule", the default, to the modes the rules name.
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

    // A request through the core shows up as a connection, then closes.
    let mut connections = core.connections();
    assert_eq!(connections.borrow().session, session);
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

    // A tunnel that stays open, closed from here.
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let held_port = held.local_addr().unwrap().port();
    let mut tunnel = TcpStream::connect(("127.0.0.1", mixed_port)).unwrap();
    write!(tunnel, "CONNECT 127.0.0.1:{held_port} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let _server_side = held.accept().unwrap();
    let held_destination = format!("127.0.0.1:{held_port}");
    wait_for(&mut connections, "open tunnel", |t| t.iter().find(|c| c.destination == held_destination && c.is_active()).map(drop)).await;
    core.close_all_connections(session).await.unwrap();
    wait_for(&mut connections, "tunnel closed", |t| t.iter().find(|c| c.destination == held_destination && !c.is_active()).map(drop)).await;

    // The log has the core's lines; clearing empties it in the core, and so here.
    let mut logs = core.logs();
    assert_eq!(logs.borrow().session, session);
    let line = wait_for(&mut logs, "log lines", |l| l.lines().iter().find(|l| l.text.contains("inbound connection")).cloned()).await;
    assert!(line.elapsed.is_some() && line.conn.is_some(), "{line:#?}");
    assert_eq!(&line.text[line.tag.clone().unwrap()], "inbound/mixed[mixed-in]", "{line:#?}");
    // Every level comes through the API; the profile's level is what to show by default.
    assert_eq!(logs.borrow().configured_level, Some(app_state::core::logs::Level::Info));
    core.clear_logs(session).await.unwrap();
    wait_for(&mut logs, "cleared log", |l| l.lines().is_empty().then_some(())).await;

    assert!(!metrics.borrow().history.is_empty());

    // Checking a new profile leaves the running core connected.
    connection_tx.send_replace(connected(CoreState::CheckingConfig, 1, Some((api_port, "s3cret"))));
    core.select(session, "proxy".into(), "a".into()).await.unwrap();
    // Replacing it: what the old core showed goes, at once.
    connection_tx.send_replace(connected(CoreState::Replacing, 1, None));
    wait(&mut snapshot, "cleared while replacing", |s| *s == Snapshot::default()).await;
    wait_for(&mut metrics, "no samples", |m| (*m == Metrics::default()).then_some(())).await;
    wait_for(&mut connections, "no connections", |t| (t.session.is_none() && t.is_empty()).then_some(())).await;
    wait_for(&mut logs, "no lines", |l| (l.session.is_none() && l.lines().is_empty() && l.configured_level.is_none()).then_some(())).await;
    // The new core takes over in a session of its own; what was for the old one does not run.
    connection_tx.send_replace(connected(CoreState::Starting, 2, None));
    connection_tx.send_replace(connected(CoreState::Running, 2, Some((api_port, "s3cret"))));
    let new = wait(&mut snapshot, "the new session", |s| s.session.is_some()).await.session;
    assert_ne!(new, session);
    wait_for(&mut metrics, "the new session's samples", |m| (m.session == new && m.traffic.is_some()).then_some(())).await;
    wait(&mut snapshot, "the new session's first sample", |s| s.session == new && s.sampled).await;
    assert_eq!(core.select(session, "proxy".into(), "b".into()).await, Err(ErrorKind::Superseded.into()));
    core.select(new, "proxy".into(), "b".into()).await.unwrap();
    wait(&mut snapshot, "the new session's groups", |s| s.groups.iter().any(|g| g.tag == "proxy" && g.selected == "b")).await;

    // The core goes away: everything clears.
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
    let output = rewrite::apply(config, &Context { overrides: &overrides, tun: true, cache_file: &dir.path().join("cache.db") });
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

    // Without a core a test ends at once, saying so.
    let live = core.stun(None, "127.0.0.1:1".into(), String::new());
    let mut stun = live.subscribe();
    let ended = wait_for(&mut stun, "no core", |t| (!t.running).then(|| t.clone())).await;
    assert_eq!(ended.error, Some(ErrorKind::CoreNotRunning.into()));

    connection_tx.send_replace(connected(CoreState::Running, 1, Some((api_port, "s3cret"))));
    let mut tailscale = core.tailscale();
    // The profile has no endpoint; the core offers force relay, off.
    let reported = wait_for(&mut tailscale, "status", |t| t.session).await;
    assert!(!wait_for(&mut tailscale, "force relay", |t| t.force_relay).await);
    assert!(tailscale.borrow().endpoints.is_empty());
    core.set_force_relay(Some(reported), true).await.unwrap();
    wait_for(&mut tailscale, "force relay on", |t| (t.force_relay == Some(true)).then_some(())).await;
    core.set_force_relay(Some(reported), false).await.unwrap();
    wait_for(&mut tailscale, "force relay off", |t| (t.force_relay == Some(false)).then_some(())).await;

    // A STUN server that tells the address but not the NAT's behavior. Named by host: the core
    // fails to send to a server given by IP address on macOS.
    let session = core.snapshot().borrow().session;
    assert_eq!(session, Some(reported));
    let live = core.stun(session, format!("localhost:{}", stun_server()), "a".into());
    let mut stun = live.subscribe();
    let done = wait_for(&mut stun, "STUN result", |t| (!t.running).then(|| t.clone())).await;
    assert_eq!(done.error, None, "{done:#?}");
    assert!(done.address.starts_with("127.0.0.1:"), "{done:#?}");
    assert_eq!((done.nat_detectable, done.mapping, done.filtering), (Some(false), None, None));

    // A configuration URL that answers with nothing fails the network quality test.
    let live = core.network_quality(session, format!("http://127.0.0.1:{test_port}/"), String::new(), 20, false, false);
    let mut quality = live.subscribe();
    let failed = wait_for(&mut quality, "network quality failure", |t| (!t.running).then(|| t.clone())).await;
    assert!(failed.error.is_some() && failed.accuracy.is_none(), "{failed:#?}");

    // Stopping a test ends it and keeps what it showed.
    let live = core.stun(session, "192.0.2.1:3478".into(), String::new());
    live.stop();
    let stopped = live.get().clone();
    assert!(!stopped.running && stopped.error.is_none(), "{stopped:#?}");

    // The core goes away: Tailscale clears.
    connection_tx.send_replace(connected(CoreState::Stopped, 1, None));
    wait_for(&mut tailscale, "cleared", |t| (*t == app_state::core::Tailscale::default()).then_some(())).await;
}
