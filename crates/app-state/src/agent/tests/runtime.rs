use core_client::proto as core;
use helper_api::proto::{self, CoreState, FailureReason, PortKind};
use lifecycle::events::{Event, EventKind, Operation};
use serde_json::json as value;

use super::config::Gui;
use super::*;
use crate::check::Checker;
use crate::core::connections::Connections;
use crate::core::{Core, Group, Item, Logs, Metrics, Modes, Provider, Received, SessionId, Snapshot, Traffic};
use crate::helper::Connection;
use crate::installer::Bundled;
use crate::startup::StartupLog;
use crate::subscription::SubscriptionInfo;

const RUNTIME: [&str; 11] = [
    "/traffic", "/outbounds", "/groups", "/groups/a", "/mode", "/providers", "/providers/a", "/connections", "/connections/a", "/logs", "/logs/startup",
];
const RECEIVED: Received = Received { groups: true, outbounds: true, providers: true, modes: true };

pub(super) struct Feeds {
    connection: watch::Sender<Connection>,
    startup: watch::Sender<StartupLog>,
    system_proxy: watch::Sender<Option<proto::SystemProxyState>>,
    events: watch::Sender<Option<proto::Events>>,
    local_events: watch::Sender<Vec<Event>>,
    snapshot: watch::Sender<Snapshot>,
    metrics: watch::Sender<Metrics>,
    connections: watch::Sender<Connections>,
    logs: watch::Sender<Logs>,
    pub(super) running_config: Arc<Mutex<Option<proto::RunningConfig>>>,
    pub(super) gui: Arc<Mutex<Gui>>,
    core: Option<Bundled>,
    running: Option<Core>,
}

impl Default for Feeds {
    fn default() -> Self {
        Self {
            connection: watch::Sender::new(Connection::Connecting),
            startup: Default::default(),
            system_proxy: Default::default(),
            events: Default::default(),
            local_events: Default::default(),
            snapshot: Default::default(),
            metrics: Default::default(),
            connections: Default::default(),
            logs: Default::default(),
            running_config: Default::default(),
            gui: Default::default(),
            core: None,
            running: None,
        }
    }
}

impl Feeds {
    pub(super) fn shipped_with(core: Bundled) -> Self {
        Self { core: Some(core), ..Default::default() }
    }

    pub(super) fn follow_core(&mut self) -> Core {
        let core = Core::spawn(&tokio::runtime::Handle::current(), self.connection.subscribe());
        self.running = Some(core.clone());
        core
    }

    pub(super) fn sources(&self) -> Sources {
        let running_config = self.running_config.clone();
        let idle = || Core::spawn(&tokio::runtime::Handle::current(), watch::Sender::new(Connection::Connecting).subscribe());
        Sources {
            connection: self.connection.subscribe(),
            startup: self.startup.subscribe(),
            system_proxy: self.system_proxy.subscribe(),
            events: self.events.subscribe(),
            local_events: self.local_events.subscribe(),
            snapshot: self.running.as_ref().map_or_else(|| self.snapshot.subscribe(), Core::snapshot),
            core: self.running.clone().unwrap_or_else(idle),
            metrics: self.metrics.subscribe(),
            connections: self.connections.subscribe(),
            logs: self.logs.subscribe(),
            running_config: Box::new(move || {
                let running = running_config.lock().unwrap().clone();
                Box::pin(async { running.ok_or_else(|| ErrorKind::CoreNotRunning.into()) })
            }),
            requests: Gui::serve(&self.gui, Checker::new(self.core.clone())),
            checker: Checker::new(self.core.clone()),
        }
    }

    pub(super) fn connection(&self, connection: Connection) {
        self.connection.send_replace(connection);
    }

    pub(super) fn status(&self, status: proto::Status) {
        self.connection.send_replace(Connection::Connected { status: Box::new(status) });
    }

    fn session(&self, invocation_id: u64) {
        let session = Some(SessionId::new(1, invocation_id));
        self.snapshot.send_modify(|s| s.session = session);
        self.metrics.send_modify(|m| m.session = session);
        self.connections.send_modify(|c| c.session = session);
        self.logs.send_modify(|l| {
            l.session = session;
            l.spawn_time_ms = Some(1_000);
        });
    }

    fn everything_empty(&self) {
        self.snapshot.send_modify(|s| s.received = RECEIVED);
        self.metrics.send_modify(|m| m.traffic = Some(Traffic::default()));
        self.connections.send_modify(|c| c.apply(core::ConnectionEvents { reset: true, ..Default::default() }));
        self.logs.send_modify(|l| l.apply(core::Log { reset: true, messages: Vec::new() }));
    }

    fn log(&self, messages: &[(core::LogLevel, &str)]) {
        let messages = messages.iter().map(|(level, text)| core::log::Message { level: (*level).into(), message: (*text).into() }).collect();
        self.logs.send_modify(|l| l.apply(core::Log { reset: false, messages }));
    }

    fn startup(&self, invocation_id: u64, lines: &[&str]) {
        let lines = lines.iter().map(|line| (*line).to_owned()).collect();
        self.startup.send_modify(|log| {
            let first_seq = if log.invocation_id == invocation_id { log.written() } else { 0 };
            log.apply(proto::StartupOutput { invocation_id, first_seq, lines });
        });
    }
}

pub(super) fn started(invocation_id: u64) -> proto::Status {
    proto::Status {
        state: CoreState::Running.into(),
        invocation_id,
        api: Some(proto::ApiEndpoint { port: 9090, secret: "api-secret".into(), web_dashboard: true }),
        core_version: "1.15.0".into(),
        pid: 70,
        overrides: Some(proto::Overrides { proxy_port: 7890, allow_lan: true, api_secret: "override-secret".into(), ..Default::default() }),
        tun: Some(proto::TunStatus { address: vec!["172.19.0.1/30".into()], dns_mode: proto::DnsMode::Hijack.into(), dns_address: vec!["172.19.0.2".into()] }),
        profile_id: "profile".into(),
        spawn_time_ms: 1_000,
        ..Default::default()
    }
}

pub(super) async fn api(port: u16, path: &str) -> (u16, Value) {
    let (status, body) = json(port, &format!("/api/v1{path}")).await;
    (status.as_u16(), body)
}

pub(super) async fn unavailable(port: u16, path: &str, reason: &str) {
    let (status, body) = api(port, path).await;
    assert_eq!((status, &body["error"]["code"]), (503, &value!("unavailable")), "{path}: {body}");
    assert!(body["error"]["message"].as_str().unwrap().contains(reason), "{path}: {body}");
}

async fn with_core() -> (Fixture, u16) {
    let (fixture, port) = running().await;
    fixture.feeds.status(started(7));
    fixture.feeds.session(7);
    fixture.feeds.everything_empty();
    (fixture, port)
}

#[tokio::test]
async fn without_a_helper_the_core_is_unknown_and_not_stopped() {
    let (fixture, port) = running().await;
    for (connection, state, error) in [
        (Connection::Connecting, "connecting", Value::Null),
        (Connection::EndpointMissing, "not_installed", Value::Null),
        (Connection::Unreachable("refused".into()), "unreachable", value!("refused")),
        (Connection::Mismatch, "version_mismatch", Value::Null),
    ] {
        fixture.feeds.connection.send_replace(connection);
        assert_eq!(api(port, "/status").await, (200, value!({ "helper": { "state": state, "error": error }, "core": null })));
        let (status, snapshot) = api(port, "/snapshot").await;
        assert_eq!((status, &snapshot["helper"]["state"], &snapshot["core"]), (200, &value!(state), &Value::Null));
        for path in RUNTIME {
            unavailable(port, path, state).await;
        }
    }
}

#[tokio::test]
async fn a_stopped_core_has_a_state_and_nothing_else() {
    let (fixture, port) = running().await;
    fixture.feeds.startup(6, &["ERROR[0000] an earlier run"]);
    fixture.feeds.status(proto::Status { invocation_id: 6, ..Default::default() });
    let core = api(port, "/status").await.1["core"].clone();
    assert_eq!((&core["state"], &core["version"], &core["pid"], &core["listen"], &core["tun"], &core["failure"]), (&value!("stopped"), &Value::Null, &Value::Null, &Value::Null, &Value::Null, &Value::Null));
    let (_, snapshot) = api(port, "/snapshot").await;
    for section in ["traffic", "mode", "groups", "providers", "system_proxy"] {
        assert_eq!(snapshot[section], Value::Null, "{section}");
    }
    assert_eq!((&snapshot["recent_errors"], &snapshot["problems"]), (&value!([]), &value!([])));
    for path in RUNTIME {
        unavailable(port, path, "stopped").await;
    }
}

#[tokio::test]
async fn a_failed_start_is_explained_by_the_status_and_the_startup_output() {
    let (fixture, port) = running().await;
    let mut failed = proto::Status {
        state: CoreState::Failed.into(),
        invocation_id: 8,
        last_error: "x".repeat(600),
        last_exit: Some(proto::ExitInfo { code: Some(1), signal: None, process_output_excerpt: "FATAL[0000] boom".into() }),
        failure_reason: FailureReason::ExitedUnexpectedly.into(),
        ..Default::default()
    };
    fixture.feeds.startup(8, &["INFO[0000] starting", "FATAL[0002] boom"]);
    fixture.feeds.status(failed.clone());
    let core = api(port, "/status").await.1["core"].clone();
    assert_eq!(core["failure"], value!({ "reason": "exited_unexpectedly", "message": "x".repeat(600), "unavailable_ports": [] }));
    assert_eq!(core["last_exit"], value!({ "code": 1, "signal": null, "output": "FATAL[0000] boom" }));
    let (_, snapshot) = api(port, "/snapshot").await;
    assert_eq!(snapshot["core"]["last_exit"], value!({ "code": 1, "signal": null }));
    assert_eq!(snapshot["core"]["failure"]["message"].as_str().unwrap().chars().count(), 501);
    assert_eq!(snapshot["recent_errors"], value!([{ "seq": 1, "time_ms": null, "elapsed_seconds": 2, "level": "fatal", "text": "boom" }]));
    let (_, log) = api(port, "/logs/startup").await;
    assert_eq!((&log["invocation_id"], &log["total"], &log["next_after"]), (&value!(8), &value!(2), &value!(1)));
    unavailable(port, "/logs", "failed").await;

    failed.set_failure_reason(FailureReason::PortUnavailable);
    failed.unavailable_ports = vec![proto::PortUnavailable { kind: PortKind::Proxy.into(), port: 7890, suggested: Some(7891) }];
    fixture.feeds.status(failed);
    assert_eq!(api(port, "/status").await.1["core"]["failure"]["unavailable_ports"], value!([{ "kind": "proxy", "port": 7890, "suggested_port": 7891 }]));
    assert_eq!(api(port, "/snapshot").await.1["recent_errors"], value!([]));
    unavailable(port, "/logs/startup", "failed").await;
}

#[tokio::test]
async fn a_running_core_is_described_without_its_secrets() {
    let (fixture, port) = with_core().await;
    let at = crate::format::now_ms() - 5_000;
    fixture.feeds.snapshot.send_modify(|s| s.started_at = Some(at));
    let core = api(port, "/status").await.1["core"].clone();
    assert_eq!((&core["state"], &core["version"], &core["pid"], &core["invocation_id"], &core["profile_id"], &core["started_at_ms"]), (&value!("running"), &value!("1.15.0"), &value!(70), &value!(7), &value!("profile"), &value!(at)));
    assert!((5_000..15_000).contains(&core["uptime_ms"].as_i64().unwrap()));
    assert_eq!(core["listen"], value!({ "proxy": { "port": 7890, "allow_lan": true }, "api": { "port": 9090, "allow_lan": false } }));
    assert_eq!(core["tun"], value!({ "address": ["172.19.0.1/30"], "dns_mode": "hijack", "dns_address": ["172.19.0.2"] }));
    for path in ["/status", "/snapshot", "/capabilities"] {
        let text = api(port, path).await.1.to_string();
        assert!(!text.contains("secret") && !text.contains("first"), "{path}: {text}");
    }
}

#[tokio::test]
async fn data_of_another_run_is_never_returned() {
    let (fixture, port) = with_core().await;
    fixture.feeds.startup(7, &["ERROR[0000] the old run"]);
    fixture.feeds.log(&[(core::LogLevel::Error, "the old run")]);
    fixture.feeds.snapshot.send_modify(|s| s.started_at = Some(1));
    assert_eq!(api(port, "/logs").await.1["total"], 1);

    fixture.feeds.status(started(8));
    for path in RUNTIME {
        unavailable(port, path, "yet").await;
    }
    let (_, snapshot) = api(port, "/snapshot").await;
    assert_eq!((&snapshot["core"]["invocation_id"], &snapshot["core"]["started_at_ms"], &snapshot["traffic"], &snapshot["groups"], &snapshot["recent_errors"]), (&value!(8), &Value::Null, &Value::Null, &Value::Null, &value!([])));

    fixture.feeds.status(proto::Status { state: CoreState::Replacing.into(), invocation_id: 7, ..Default::default() });
    for path in RUNTIME {
        unavailable(port, path, "replacing").await;
    }
    fixture.feeds.status(proto::Status { state: CoreState::CheckingConfig.into(), ..started(7) });
    assert_eq!(api(port, "/logs").await.0, 200);
    assert_eq!(api(port, "/logs/startup").await.0, 200);
}

#[tokio::test]
async fn nothing_received_differs_from_an_empty_result() {
    let (fixture, port) = running().await;
    fixture.feeds.status(started(7));
    for path in ["/traffic", "/groups", "/logs"] {
        unavailable(port, path, "not connected").await;
    }
    fixture.feeds.session(7);
    for path in RUNTIME.into_iter().filter(|path| *path != "/logs/startup") {
        unavailable(port, path, "not reported").await;
    }
    fixture.feeds.everything_empty();
    for (path, expected) in [
        ("/outbounds", value!({ "outbounds": [] })),
        ("/groups", value!({ "groups": [] })),
        ("/mode", value!({ "current": null, "available": [] })),
        ("/providers", value!({ "providers": [] })),
        ("/connections", value!({ "total": 0, "connections": [] })),
    ] {
        assert_eq!(api(port, path).await, (200, expected), "{path}");
    }
    let (status, logs) = api(port, "/logs").await;
    assert_eq!((status, &logs["total"], &logs["lines"]), (200, &value!(0), &value!([])));
    for path in ["/groups/a", "/providers/a", "/connections/a"] {
        assert_eq!(api(port, path).await.0, 404, "{path}");
    }
}

fn item(tag: &str, kind: &str, delay: Option<u32>) -> Item {
    Item { tag: tag.into(), kind: kind.into(), delay }
}

fn group(tag: &str, kind: &str, selected: &str, items: Vec<Item>) -> Group {
    Group { tag: tag.into(), kind: kind.into(), selectable: kind == "selector", selected: selected.into(), items }
}

#[tokio::test]
async fn groups_and_providers_carry_the_delays_shown_in_the_app() {
    const ERROR: &str = "Get \"https://sub.example/get?token=abc\": EOF";
    let (fixture, port) = with_core().await;
    fixture.feeds.snapshot.send_modify(|s| {
        s.outbounds = vec![item("🇭🇰 A/B", "vless", Some(19)), item("auto", "urltest", None), item("direct", "direct", None)];
        s.groups = vec![
            group("Proxy/主", "selector", "auto", vec![item("auto", "urltest", None), item("direct", "direct", None)]),
            group("auto", "urltest", "🇭🇰 A/B", vec![item("🇭🇰 A/B", "vless", Some(19))]),
            group("empty", "urltest", "", vec![item("new", "vless", None)]),
        ];
        s.modes = Some(Modes { list: vec!["Rule".into(), "Global".into()], current: "Rule".into() });
        s.providers = vec![Provider {
            tag: "a/b".into(),
            updated_at: Some(5),
            updating: true,
            error: Some(ERROR.into()),
            subscription: Some(SubscriptionInfo { upload: 1, download: 2, quota_bytes: 3, expire_time_ms: Some(4) }),
            items: vec![item("🇭🇰 A/B", "vless", Some(19))],
        }];
    });
    let node = value!({ "tag": "🇭🇰 A/B", "type": "vless", "delay_ms": 19 });
    let auto = value!({ "tag": "auto", "type": "urltest", "delay_ms": 19 });
    let direct = value!({ "tag": "direct", "type": "direct", "delay_ms": null });
    assert_eq!(api(port, "/outbounds").await.1, value!({ "outbounds": [node, auto, direct] }));
    let (_, groups) = api(port, "/groups").await;
    let proxy = value!({ "tag": "Proxy/主", "type": "selector", "selectable": true, "selected": "auto", "delay_ms": 19, "members": [auto, direct] });
    assert_eq!(groups["groups"][0], proxy);
    assert_eq!((&groups["groups"][2]["selected"], &groups["groups"][2]["delay_ms"]), (&Value::Null, &Value::Null));
    assert_eq!(api(port, "/groups/Proxy%2F%E4%B8%BB").await, (200, proxy));
    assert_eq!(api(port, "/mode").await.1, value!({ "current": "Rule", "available": ["Rule", "Global"] }));

    let mut provider = value!({
        "tag": "a/b", "updated_at_ms": 5, "updating": true, "error": ERROR, "node_count": 1,
        "subscription": { "upload_bytes": 1, "download_bytes": 2, "quota_bytes": 3, "expires_at_ms": 4 },
    });
    assert_eq!(api(port, "/providers").await.1, value!({ "providers": [provider] }));
    provider["nodes"] = value!([node]);
    assert_eq!(api(port, "/providers/a%2Fb").await, (200, provider));

    let (_, snapshot) = api(port, "/snapshot").await;
    assert_eq!(snapshot["groups"][0], value!({ "tag": "Proxy/主", "type": "selector", "selected": "auto", "delay_ms": 19 }));
    assert_eq!(snapshot["providers"], value!([{ "tag": "a/b", "updated_at_ms": 5, "updating": true, "error": ERROR, "node_count": 1 }]));
}

#[tokio::test]
async fn the_snapshot_names_ongoing_problems_and_the_last_errors() {
    let (fixture, port) = with_core().await;
    let event = |kind, end_time_ms| Event { kind, start_time_ms: 10, end_time_ms, detail: "denied".into(), services: vec!["Wi-Fi".into()], process_output_excerpt: None };
    fixture.feeds.local_events.send_replace(vec![event(EventKind::SystemProxyFailed(Operation::Clear), None), event(EventKind::SystemProxyOverwritten, Some(20))]);
    fixture.feeds.events.send_replace(Some(proto::Events {
        items: vec![proto::Event { kind: proto::EventKind::SystemProxyOverwritten.into(), start_time_ms: 5, services: vec!["LAN".into()], ..Default::default() }],
    }));
    fixture.feeds.system_proxy.send_replace(Some(proto::SystemProxyState { applied: vec!["Wi-Fi".into()], settled: true }));
    let long = format!("ERROR[0009] {}", "错".repeat(600));
    let mut lines: Vec<(core::LogLevel, &str)> = ["ERROR[0001] 1", "ERROR[0002] 2", "ERROR[0003] 3", "ERROR[0004] 4", "ERROR[0005] 5"].map(|text| (core::LogLevel::Error, text)).to_vec();
    lines.push((core::LogLevel::Warn, "WARN[0006] 6"));
    lines.push((core::LogLevel::Error, &long));
    fixture.feeds.log(&lines);

    let (_, snapshot) = api(port, "/snapshot").await;
    assert_eq!(snapshot["system_proxy"], value!({ "applied": ["Wi-Fi"] }));
    assert_eq!(snapshot["problems"], value!([
        { "kind": "system_proxy_overwritten", "operation": null, "since_ms": 5, "services": ["LAN"], "detail": "" },
        { "kind": "system_proxy_failed", "operation": "clear", "since_ms": 10, "services": ["Wi-Fi"], "detail": "denied" },
    ]));
    let errors = snapshot["recent_errors"].as_array().unwrap();
    assert_eq!(errors[..4].iter().map(|line| line["text"].as_str().unwrap()).collect::<Vec<_>>(), ["2", "3", "4", "5"]);
    assert_eq!((errors.len(), errors[4]["text"].as_str().unwrap().chars().count(), &errors[4]["time_ms"]), (5, 501, &value!(10_000)));
}

#[tokio::test]
async fn both_permissions_read_the_same_data() {
    let (fixture, port) = with_core().await;
    fixture.feeds.startup(7, &["INFO[0000] started"]);
    fixture.feeds.log(&[(core::LogLevel::Error, "Get \"https://user:pass@sub.example/get?token=abc\": EOF")]);
    let mut read = Vec::new();
    for access in [Access::ReadOnly, Access::Full] {
        fixture.agent.apply(&Preferences { access, ..preferences(port) });
        assert_eq!(api(port, "/capabilities").await.1["access"], value!(access));
        let mut bodies = Vec::new();
        for path in RUNTIME.into_iter().chain(["/status", "/snapshot"]) {
            bodies.push(api(port, path).await);
        }
        assert!(bodies.iter().any(|(_, body)| body.to_string().contains("user:pass@sub.example/get?token=abc")));
        read.push(bodies);
    }
    assert_eq!(read[0], read[1]);
}

fn connection(id: &str, created_at: i64, change: impl FnOnce(&mut core::Connection)) -> core::ConnectionEvent {
    let mut connection = core::Connection { created_at, network: "tcp".into(), ..Default::default() };
    change(&mut connection);
    core::ConnectionEvent { r#type: core::ConnectionEventType::ConnectionEventNew.into(), id: id.into(), connection: Some(connection), ..Default::default() }
}

#[tokio::test]
async fn connections_are_filtered_by_every_condition_given() {
    let (fixture, port) = with_core().await;
    let events = vec![
        connection("web", 3, |c| {
            c.domain = "www.Example.com".into();
            c.destination = "93.184.216.34:443".into();
            (c.inbound, c.inbound_type) = ("system-proxy".into(), "mixed".into());
            (c.outbound, c.outbound_type) = ("HK 01".into(), "vless".into());
            c.chain_list = vec!["HK 01".into(), "Proxy".into()];
            c.process_info = Some(core::ProcessInfo { process_id: 9, process_path: "/Applications/Safari.app/Contents/MacOS/Safari".into(), ..Default::default() });
        }),
        connection("dns", 2, |c| {
            c.network = "udp".into();
            c.destination = "dns.example.com:53".into();
            (c.inbound, c.inbound_type) = ("tun-in".into(), "tun".into());
            (c.outbound, c.outbound_type) = ("direct".into(), "direct".into());
        }),
        connection("gone", 1, |c| {
            c.domain = "example.com".into();
            c.destination = "93.184.216.34:80".into();
            c.outbound = "direct".into();
            c.closed_at = 9;
        }),
    ];
    fixture.feeds.connections.send_modify(|c| c.apply(core::ConnectionEvents { reset: true, events }));
    for (query, total, ids) in [
        ("", 2, vec!["web", "dns"]),
        ("?state=all", 3, vec!["web", "dns", "gone"]),
        ("?state=closed", 1, vec!["gone"]),
        ("?state=all&limit=1", 3, vec!["web"]),
        ("?limit=0", 2, vec![]),
        ("?domain=EXAMPLE.com", 2, vec!["web", "dns"]),
        ("?domain=example.com&network=UDP", 1, vec!["dns"]),
        ("?network=icmp", 0, vec![]),
        ("?process=safari", 1, vec!["web"]),
        ("?inbound=mixed", 1, vec!["web"]),
        ("?outbound=proxy", 1, vec!["web"]),
        ("?outbound=hk%2001&process=curl", 0, vec![]),
        ("?destination=93.184.216.34&state=all", 2, vec!["web", "gone"]),
        ("?destination=:53", 1, vec!["dns"]),
    ] {
        let (status, found) = api(port, &format!("/connections{query}")).await;
        let shown: Vec<&str> = found["connections"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!((status, found["total"].as_u64().unwrap(), shown), (200, total, ids), "{query}");
    }
    for query in ["?network=sctp", "?state=open", "?limit=-1", "?host=example.com"] {
        assert_eq!(api(port, &format!("/connections{query}")).await.0, 400, "{query}");
    }
    let (_, gone) = api(port, "/connections/gone").await;
    assert_eq!((&gone["created_at_ms"], &gone["closed_at_ms"], &gone["process"]), (&value!(1), &value!(9), &Value::Null));
    let (_, web) = api(port, "/connections/web").await;
    assert_eq!((&web["chain"], &web["process"]["pid"], &web["upload_bytes_per_second"]), (&value!(["Proxy", "HK 01"]), &value!(9), &value!(0)));
}

fn seqs(page: &Value) -> Vec<u64> {
    page["lines"].as_array().unwrap().iter().map(|line| line["seq"].as_u64().unwrap()).collect()
}

#[tokio::test]
async fn reading_on_from_the_last_page_neither_skips_nor_repeats() {
    use core::LogLevel::{Debug, Error, Info, Warn};
    let (fixture, port) = with_core().await;
    let first = crate::core::logs::LOG_FIRST_SEQ;
    assert_eq!(api(port, "/logs").await.1["next_after"], first - 1);
    fixture.feeds.log(&[(Info, "INFO[0001] dns: a"), (Warn, "WARN[0002] dns: b"), (Error, "ERROR[0003] tcp: c"), (Debug, "DEBUG[0004] dns: d")]);

    let (_, latest) = api(port, "/logs?limit=2").await;
    assert_eq!((seqs(&latest), &latest["total"], &latest["next_after"], &latest["missed"]), (vec![first + 2, first + 3], &value!(4), &value!(first + 3), &value!(false)));
    assert_eq!(latest["lines"][0], value!({ "seq": first + 2, "time_ms": 4_000, "elapsed_seconds": 3, "level": "error", "text": "tcp: c" }));
    assert_eq!(seqs(&api(port, "/logs?level=warn").await.1), [first + 1, first + 2]);
    assert_eq!(seqs(&api(port, "/logs?keyword=DNS%20b").await.1), [first + 1]);
    assert_eq!(seqs(&api(port, "/logs?level=info&keyword=dns").await.1), [first, first + 1]);

    let mut after = first - 1;
    let mut read = Vec::new();
    for _ in 0..3 {
        let (_, page) = api(port, &format!("/logs?keyword=dns&limit=1&after={after}")).await;
        assert_eq!(page["missed"], false);
        read.extend(seqs(&page));
        after = page["next_after"].as_u64().unwrap();
    }
    assert_eq!((read, after), (vec![first, first + 1, first + 3], first + 3));
    let (_, none) = api(port, &format!("/logs?after={after}")).await;
    assert_eq!((seqs(&none), &none["next_after"], &none["missed"]), (vec![], &value!(after), &value!(false)));
    assert_eq!(api(port, &format!("/logs?limit=0&after={first}")).await.1["next_after"], first);

    for query in [format!("?after={}", first + 4), format!("?after={}", u64::MAX), "?level=loud".into(), "?after=-1".into(), "?search=dns".into()] {
        assert_eq!(api(port, &format!("/logs{query}")).await.0, 400, "{query}");
    }

    fixture.feeds.logs.send_modify(|l| l.apply(core::Log { reset: true, messages: Vec::new() }));
    assert_eq!(api(port, &format!("/logs?after={after}")).await.1["missed"], false);
    assert_eq!(api(port, &format!("/logs?after={first}")).await.1["missed"], true);
    fixture.feeds.log(&[(Info, "INFO[0005] e")]);
    assert_eq!(seqs(&api(port, &format!("/logs?after={after}")).await.1), [first + 4]);
}

#[tokio::test]
async fn startup_output_is_numbered_from_zero_in_each_run() {
    let (fixture, port) = with_core().await;
    fixture.feeds.startup(7, &[]);
    fixture.feeds.startup(7, &[]);
    let (status, empty) = api(port, "/logs/startup").await;
    assert_eq!((status, &empty["lines"], &empty["next_after"]), (200, &value!([]), &Value::Null));
    fixture.feeds.startup(7, &["INFO[0000] a", "WARN[0001] b", "INFO[0002] c"]);
    assert_eq!(seqs(&api(port, "/logs/startup").await.1), [0, 1, 2]);
    let (_, rest) = api(port, "/logs/startup?after=0&limit=1").await;
    assert_eq!((seqs(&rest), &rest["next_after"], &rest["total"], &rest["lines"][0]["time_ms"]), (vec![1], &value!(1), &value!(2), &value!(2_000)));
    assert_eq!(seqs(&api(port, "/logs/startup?level=warn").await.1), [1]);
    for query in ["after=3", "search=a"] {
        assert_eq!(api(port, &format!("/logs/startup?{query}")).await.0, 400, "{query}");
    }
}

#[tokio::test]
async fn startup_output_that_outran_the_app_keeps_its_numbers() {
    use lifecycle::startup::{Delta, KEPT_LINES, StartupOutput};
    let (fixture, port) = with_core().await;
    let mut delta = Delta::default();
    let mut deliver = |written: u64| {
        let kept = written.min(KEPT_LINES as u64);
        let output = StartupOutput { invocation_id: 7, lines: (written - kept..written).map(|i| format!("INFO[0000] {i}")).collect(), lines_written: written };
        let (first_seq, lines) = delta.next(&output).unwrap();
        fixture.feeds.startup.send_modify(|log| log.apply(proto::StartupOutput { invocation_id: 7, first_seq, lines }));
    };
    deliver(10);
    assert_eq!(api(port, "/logs/startup").await.1["next_after"], 9);

    deliver(1011);
    let (_, rest) = api(port, "/logs/startup?after=9&limit=2").await;
    assert_eq!((seqs(&rest), &rest["lines"][0]["text"], &rest["total"], &rest["missed"]), (vec![11, 12], &value!("11"), &value!(1000), &value!(true)));

    deliver(1013);
    let (_, rest) = api(port, "/logs/startup?after=1010").await;
    assert_eq!((seqs(&rest), &rest["next_after"], &rest["missed"]), (vec![1011, 1012], &value!(1012), &value!(false)));
}

#[tokio::test]
async fn the_system_proxy_is_told_from_its_switch_and_its_state() {
    let (fixture, port) = running().await;
    let (_, body) = api(port, "/system-proxy").await;
    assert_eq!(body, value!({ "enabled": false, "state": "off", "applied": null, "problems": [] }));

    fixture.feeds.gui.lock().unwrap().settings.system_proxy = true;
    assert_eq!(api(port, "/system-proxy").await.1["state"], "waiting");
    fixture.feeds.system_proxy.send_replace(Some(proto::SystemProxyState { applied: vec!["Wi-Fi".into()], settled: true }));
    let detail = "x".repeat(600);
    let event = |kind| Event { kind, start_time_ms: 10, end_time_ms: None, detail: detail.clone(), services: Vec::new(), process_output_excerpt: None };
    fixture.feeds.local_events.send_replace(vec![event(EventKind::SystemProxyFailed(Operation::Apply)), event(EventKind::SystemDnsFailed(Operation::Apply))]);
    let (_, body) = api(port, "/system-proxy").await;
    assert_eq!((&body["enabled"], &body["state"], &body["applied"]), (&value!(true), &value!("applied"), &value!(["Wi-Fi"])));
    assert_eq!(body["problems"], value!([{ "kind": "system_proxy_failed", "operation": "apply", "since_ms": 10, "services": [], "detail": detail }]));
}
