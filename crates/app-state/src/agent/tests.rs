mod changes;
mod config;
mod control;
mod core;
mod diagnostics;
mod runtime;
mod settings;

use std::net::TcpListener as StdListener;
use std::sync::Mutex;
use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::RwLock;

use super::*;
use runtime::Feeds;

const TUN: &str = "sing-box/configuration/inbound/tun.md";
const TUN_ZH: &str = "sing-box/configuration/inbound/tun.zh.md";

// On macOS a process being started holds this one's sockets until its exec, so a closed port is not free at once.
static CORE_STARTS: RwLock<()> = RwLock::const_new(());

struct Fixture {
    agent: Agent,
    feeds: Feeds,
    docs: tempfile::TempDir,
}

fn fixture() -> Fixture {
    fixture_with(Feeds::default())
}

fn fixture_with(feeds: Feeds) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    for (path, content) in [
        (TUN, format!("# Tun\n\n{}[route](../shared/route/)\n", "auto_route\n".repeat(60))),
        (TUN_ZH, "# Tun 入站\n\nauto_route\n".into()),
        ("sing-box/configuration/shared/route.md", "# Route\n".into()),
        ("monobox/agent.md", "# MonoBox Agent\n".into()),
    ] {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    let agent = Agent::spawn(&tokio::runtime::Handle::current(), Some(Docs::new(dir.path().to_owned())), feeds.sources());
    Fixture { agent, feeds, docs: dir }
}

fn free_port() -> u16 {
    StdListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn preferences(port: u16) -> Preferences {
    Preferences { port, key: Key("first".into()), ..Default::default() }
}

async fn connect(port: u16) -> TcpStream {
    for _ in 0..200 {
        if let Ok(stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await {
            return stream;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("nothing listens on {port}");
}

async fn until_released(port: u16) {
    for _ in 0..200 {
        if StdListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{port} is still in use");
}

async fn unfinished(port: u16) -> TcpStream {
    let mut stream = connect(port).await;
    stream.write_all(b"GET /api/v1/info HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer first\r\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    stream
}

async fn rest(stream: &mut TcpStream) -> String {
    let mut text = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut text)).await.expect("the connection is closed");
    text
}

async fn refused(mut unfinished: TcpStream) {
    let _ = unfinished.write_all(b"\r\n").await;
    let answer = rest(&mut unfinished).await;
    assert!(answer.is_empty() || answer.starts_with("HTTP/1.1 401"), "{answer}");
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().tls_built_in_root_certs(false).build().unwrap()
}

async fn send(method: Method, port: u16, path: &str, key: Option<&str>) -> reqwest::Response {
    let request = client().request(method, format!("http://127.0.0.1:{port}{path}"));
    match key {
        Some(key) => request.bearer_auth(key),
        None => request,
    }
    .send()
    .await
    .unwrap()
}

async fn status(port: u16, key: &str) -> StatusCode {
    send(Method::GET, port, "/api/v1/info", Some(key)).await.status()
}

async fn body(response: reqwest::Response) -> Value {
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

async fn json(port: u16, path: &str) -> (StatusCode, Value) {
    let response = send(Method::GET, port, path, Some("first")).await;
    (response.status(), body(response).await)
}

async fn running() -> (Fixture, u16) {
    running_with(Feeds::default()).await
}

async fn running_with(feeds: Feeds) -> (Fixture, u16) {
    let fixture = fixture_with(feeds);
    for _ in 0..20 {
        let port = free_port();
        fixture.agent.start(preferences(port)).unwrap();
        if answers(port).await && fixture.agent.is_on() {
            return (fixture, port);
        }
        fixture.agent.stop();
    }
    panic!("the service does not start");
}

async fn answers(port: u16) -> bool {
    let request = client().get(format!("http://127.0.0.1:{port}/api/v1/info")).bearer_auth("first");
    for _ in 0..50 {
        if request.try_clone().unwrap().send().await.is_ok_and(|response| response.status() == StatusCode::OK) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

async fn next_failure(failure: &mut watch::Receiver<Option<Error>>) -> Error {
    tokio::time::timeout(Duration::from_secs(5), failure.changed()).await.unwrap().unwrap();
    failure.borrow_and_update().clone().unwrap()
}

#[tokio::test]
async fn every_path_and_method_needs_the_key() {
    let (_fixture, port) = running().await;
    for (method, path) in [(Method::GET, "/api/v1/info"), (Method::GET, "/api/v1/agent.md"), (Method::GET, "/api/v1/nothing"), (Method::GET, "/"), (Method::POST, "/api/v1/info"), (Method::OPTIONS, "/api/v1/info")] {
        for key in [None, Some(""), Some("firs"), Some("first2")] {
            let response = send(method.clone(), port, path, key).await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{method} {path} {key:?}");
            assert_eq!(response.headers()["www-authenticate"], "Bearer");
            assert_eq!(body(response).await["error"]["code"], "unauthorized");
        }
    }
    let basic = client().get(format!("http://127.0.0.1:{port}/api/v1/info")).header("Authorization", "Basic first").send().await.unwrap();
    assert_eq!(basic.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(status(port, "first").await, StatusCode::OK);
}

#[tokio::test]
async fn every_schema_the_openapi_document_refers_to_is_defined() {
    let (_fixture, port) = running().await;
    let (status, document) = json(port, "/api/v1/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    let text = document.to_string();
    let references: std::collections::BTreeSet<&str> = text.split("\"#/components/schemas/").skip(1).filter_map(|rest| rest.split('"').next()).collect();
    assert!(!references.is_empty());
    for name in references {
        assert!(document["components"]["schemas"][name].is_object(), "{name}");
    }
}

#[tokio::test]
async fn errors_are_structured() {
    let (_fixture, port) = running().await;
    for (method, path, expected, code) in [
        (Method::GET, "/api/v1/nothing", 404, "not_found"),
        (Method::GET, "/info", 404, "not_found"),
        (Method::GET, "/api/v1/docs/sing-box/absent.md", 404, "not_found"),
        (Method::GET, "/api/v1/docs/..%2F..%2Fetc%2Fpasswd", 404, "not_found"),
        (Method::GET, "/api/v1/docs/%FF", 400, "invalid_request"),
        (Method::POST, "/api/v1/info", 405, "method_not_allowed"),
        (Method::GET, "/api/v1/docs/search", 400, "invalid_request"),
        (Method::GET, "/api/v1/docs/search?q=%20", 400, "invalid_request"),
        (Method::GET, "/api/v1/docs/search?q=tun&lang=fr", 400, "invalid_request"),
        (Method::GET, "/api/v1/docs/search?q=tun&limit=-1", 400, "invalid_request"),
        (Method::GET, "/api/v1/docs/search?q=tun&language=zh", 400, "invalid_request"),
        (Method::GET, "/api/v1/docs/sing-box/configuration/inbound/tun.md?form=x", 400, "invalid_request"),
        (Method::GET, "/api/v1/schema.json", 503, "unavailable"),
    ] {
        let response = send(method, port, path, Some("first")).await;
        assert_eq!(response.status().as_u16(), expected, "{path}");
        let error = body(response).await;
        assert_eq!(error["error"]["code"], code, "{path}");
        assert!(error["error"]["message"].as_str().is_some_and(|message| !message.is_empty()), "{path}");
    }
}

#[tokio::test]
async fn the_bundled_core_is_described_once_it_is_read() {
    let (fixture, port) = running().await;
    assert_eq!(json(port, "/api/v1/info").await.1["bundled_core_version"], Value::Null);
    fixture.agent.set_core_version("1.2.3".into());
    fixture.agent.set_schema(Arc::new(Schema::parse(r#"{"type":"object","properties":{}}"#).unwrap()));
    let (_, info) = json(port, "/api/v1/info").await;
    assert_eq!(info["bundled_core_version"], "1.2.3");
    assert_eq!(info["monobox_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!((info["os"].as_str(), info["arch"].as_str()), (Some(std::env::consts::OS), Some(std::env::consts::ARCH)));
    assert_eq!(json(port, "/api/v1/schema.json").await, (StatusCode::OK, serde_json::json!({"type":"object","properties":{}})));
}

#[tokio::test]
async fn docs_are_listed_searched_and_read() {
    let (_fixture, port) = running().await;
    let (_, listed) = json(port, "/api/v1/docs").await;
    assert_eq!(listed["documents"].as_array().unwrap().len(), 4);
    assert_eq!(listed["documents"][0], serde_json::json!({"path":"monobox/agent.md","language":null,"title":"MonoBox Agent"}));

    let search = async |query: &str| {
        let (_, found) = json(port, &format!("/api/v1/docs/search?{query}")).await;
        (found["total"].as_u64().unwrap(), found["results"].as_array().unwrap().len())
    };
    assert_eq!(search("q=AUTO_route").await, (61, 50));
    assert_eq!(search("q=auto_route&limit=3").await, (61, 3));
    assert_eq!(search("q=auto_route&limit=100").await, (61, 61));
    assert_eq!(search("q=auto_route&lang=zh").await, (1, 1));
    assert_eq!(search("q=absent").await, (0, 0));

    for (path, read) in [
        ("sing-box/configuration/inbound/tun.md", TUN),
        ("/configuration/inbound/tun/", TUN),
        ("/zh/configuration/inbound/tun/", TUN_ZH),
        ("..%2Fshared%2Froute%2F?from=sing-box/configuration/inbound/tun.md", "sing-box/configuration/shared/route.md"),
    ] {
        let response = send(Method::GET, port, &format!("/api/v1/docs/{path}"), Some("first")).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()["content-location"], format!("/api/v1/docs/{read}"));
        assert_eq!(response.headers()["content-type"], "text/markdown; charset=utf-8");
    }
    let guide = send(Method::GET, port, "/api/v1/agent.md", Some("first")).await;
    assert_eq!(guide.text().await.unwrap(), "# MonoBox Agent\n");
}

#[tokio::test]
async fn an_unreadable_document_is_not_reported_as_missing() {
    let (fixture, port) = running().await;
    std::fs::write(fixture.docs.path().join(TUN), b"\xff").unwrap();
    let (status, error) = json(port, &format!("/api/v1/docs/{TUN}")).await;
    assert_eq!((status, &error["error"]["code"]), (StatusCode::INTERNAL_SERVER_ERROR, &Value::from("internal")));
}

#[tokio::test]
async fn a_saved_key_or_access_is_used_by_the_connections_already_open() {
    let (fixture, port) = running().await;
    let client = client();
    let get = async |key: &str| client.get(format!("http://127.0.0.1:{port}/api/v1/capabilities")).bearer_auth(key).send().await.unwrap();
    assert_eq!(body(get("first").await).await["access"], "read_only");
    fixture.agent.apply(&Preferences { key: Key("second".into()), access: Access::Full, ..preferences(port) });
    assert_eq!(get("first").await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(body(get("second").await).await["access"], "full");
}

#[tokio::test]
async fn stopping_releases_the_port_and_ends_what_was_open() {
    let (fixture, port) = running().await;
    let (mut idle, unfinished) = (connect(port).await, unfinished(port).await);
    fixture.agent.stop();
    until_released(port).await;
    assert_eq!(rest(&mut idle).await, "");
    refused(unfinished).await;
}

#[tokio::test]
async fn an_unfinished_request_is_refused_after_a_change_of_port_or_a_restart() {
    let (fixture, port) = running().await;
    let before_change = unfinished(port).await;
    let next = free_port();
    fixture.agent.apply(&preferences(next));
    connect(next).await;
    refused(before_change).await;

    let before_restart = unfinished(next).await;
    fixture.agent.stop();
    until_released(next).await;
    fixture.agent.start(preferences(next)).unwrap();
    connect(next).await;
    refused(before_restart).await;
    assert_eq!(status(next, "first").await, StatusCode::OK);
}

#[tokio::test]
async fn dropping_the_agent_ends_the_service() {
    let (Fixture { agent, docs: _docs, .. }, port) = running().await;
    let unfinished = unfinished(port).await;
    drop(agent);
    until_released(port).await;
    refused(unfinished).await;
}

#[tokio::test]
async fn a_new_port_is_listened_on_in_place_of_the_old_one() {
    let (fixture, port) = running().await;
    let next = free_port();
    fixture.agent.apply(&preferences(next));
    connect(next).await;
    until_released(port).await;
    assert_eq!(status(next, "first").await, StatusCode::OK);
}

#[tokio::test]
async fn the_lan_setting_changes_the_address_listened_on() {
    let _no_core_starts = CORE_STARTS.write().await;
    let (fixture, port) = running().await;
    let lan = lifecycle::ports::interface_addresses().unwrap().into_iter().find(|ip| !ip.is_loopback());
    let Some(lan) = lan else { return };
    let reachable = async || matches!(tokio::time::timeout(Duration::from_secs(1), TcpStream::connect((lan, port))).await, Ok(Ok(_)));
    assert!(!reachable().await);
    fixture.agent.apply(&Preferences { allow_lan: true, ..preferences(port) });
    let mut opened = false;
    for _ in 0..100 {
        opened = reachable().await;
        if opened {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(opened);
    fixture.agent.apply(&preferences(port));
    for _ in 0..100 {
        if !reachable().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!reachable().await);
    connect(port).await;
    assert_eq!(status(port, "first").await, StatusCode::OK);
}

#[tokio::test]
async fn a_port_in_use_on_any_address_turns_the_service_off() {
    let fixture = fixture();
    let mut failure = fixture.agent.failure();
    for held in [Ipv4Addr::LOCALHOST, Ipv4Addr::UNSPECIFIED] {
        for allow_lan in [false, true] {
            let other = StdListener::bind((held, 0)).unwrap();
            let port = other.local_addr().unwrap().port();
            fixture.agent.start(Preferences { allow_lan, ..preferences(port) }).unwrap();
            assert_eq!(next_failure(&mut failure).await.kind(), &ErrorKind::PortInUse(port), "{held} {allow_lan}");
            assert!(!fixture.agent.is_on());
        }
    }
    let port = free_port();
    fixture.agent.start(preferences(port)).unwrap();
    connect(port).await;
}

#[tokio::test]
async fn a_change_to_a_port_in_use_stops_the_service() {
    let (fixture, port) = running().await;
    let mut failure = fixture.agent.failure();
    let other = StdListener::bind("127.0.0.1:0").unwrap();
    fixture.agent.apply(&preferences(other.local_addr().unwrap().port()));
    next_failure(&mut failure).await;
    assert!(!fixture.agent.is_on());
    until_released(port).await;
}

#[tokio::test]
async fn quick_switching_ends_in_the_last_state() {
    let _no_core_starts = CORE_STARTS.write().await;
    let fixture = fixture();
    let port = free_port();
    for _ in 0..20 {
        fixture.agent.start(preferences(port)).unwrap();
        tokio::task::yield_now().await;
        fixture.agent.stop();
        tokio::task::yield_now().await;
    }
    fixture.agent.start(preferences(port)).unwrap();
    connect(port).await;
    assert_eq!(status(port, "first").await, StatusCode::OK);
    assert_eq!(*fixture.agent.failure().borrow(), None);
    fixture.agent.stop();
    until_released(port).await;
}

#[tokio::test]
async fn no_key_no_service() {
    let fixture = fixture();
    assert_eq!(fixture.agent.start(Preferences { port: free_port(), ..Default::default() }), Err(MissingKey));
    assert!(!fixture.agent.is_on());
}

#[tokio::test]
async fn saving_preferences_does_not_start_the_service() {
    let fixture = fixture();
    fixture.agent.apply(&preferences(free_port()));
    assert!(!fixture.agent.is_on());
}

#[test]
fn the_key_is_absent_from_debug_output() {
    let preferences = Preferences { key: Key("secret-value".into()), ..Default::default() };
    assert!(!format!("{preferences:?}").contains("secret-value"));
}

#[test]
fn instructions_name_the_address_and_the_key() {
    let text = instructions(&url(Ipv4Addr::new(192, 168, 1, 2), 18421), &Key("k".into()));
    assert!(text.contains("Base URL: http://192.168.1.2:18421/api/v1\nAuthorization: Bearer k\n"), "{text}");
}
