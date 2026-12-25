use core_client::proto as wire;
use core_client::proto::extended_service_server::{ExtendedService, ExtendedServiceServer};
use core_client::proto::started_service_server::{StartedService, StartedServiceServer};
use helper_api::proto::CoreState;
use serde_json::json as value;
use tokio::sync::Notify;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::{TcpListenerStream, WatchStream};
use tonic::codegen::BoxStream;
use tonic::{Code, Request as Call, Response, Status};

use super::changes::{call, refusal};
use super::runtime::{api, started};
use super::*;
use crate::core::groups::ALL_GROUPS_TEST;
use crate::core::{Core, Snapshot};
use crate::dashboard::source_test_key;
use crate::helper::Connection;

type Answer<T> = Result<Response<T>, Status>;

pub(super) struct Mock {
    asked: Mutex<Vec<String>>,
    pub(super) refuses: Mutex<Option<Code>>,
    pub(super) holds: Mutex<bool>,
    release: Notify,
    left: Notify,
    pub(super) answer: Mutex<wire::DnsQueryLogEntry>,
    pub(super) log: Mutex<wire::DnsQueryLogStatus>,
    pub(super) page: Mutex<wire::DnsQueryLogPage>,
    groups: watch::Sender<wire::Groups>,
    providers: Vec<wire::OutboundProviderStatus>,
    modes: Vec<&'static str>,
}

impl Mock {
    fn new(modes: &[&'static str]) -> Self {
        let node = |tag: &str, kind: &str| wire::GroupItem { tag: tag.into(), r#type: kind.into(), url_test_delay: 42, url_test_time: 1 };
        let group = |tag: &str, kind: &str, items: Vec<wire::GroupItem>| wire::Group {
            tag: tag.into(),
            r#type: kind.into(),
            selectable: kind == "selector",
            selected: items[0].tag.clone(),
            items,
            ..Default::default()
        };
        let groups = wire::Groups {
            group: vec![
                group("代理/主 A", "selector", vec![node("香港 01/a", "trojan"), node("自动", "urltest"), node("直连", "direct")]),
                group("自动", "urltest", vec![node("香港 02", "trojan")]),
                group("test", "selector", vec![node("香港 01/a", "trojan")]),
            ],
        };
        let provider = |tag: &str, nodes: &[&str]| wire::OutboundProviderStatus {
            tag: tag.into(),
            items: nodes.iter().map(|tag| wire::OutboundProviderItem { tag: (*tag).into(), r#type: "trojan".into(), url_test_delay: 42, url_test_time: 1 }).collect(),
            ..Default::default()
        };
        Self {
            asked: Default::default(),
            refuses: Default::default(),
            holds: Default::default(),
            release: Notify::new(),
            left: Notify::new(),
            answer: Default::default(),
            log: Default::default(),
            page: Default::default(),
            groups: watch::Sender::new(groups),
            providers: vec![provider("机场/一 号", &["香港 01/a", "日本 01"]), provider("空", &[])],
            modes: modes.to_vec(),
        }
    }

    async fn command(&self, asked: String) -> Answer<()> {
        self.asked.lock().unwrap().push(asked);
        if *self.holds.lock().unwrap() {
            let waiting = Waiting(self);
            self.release.notified().await;
            std::mem::forget(waiting);
        }
        match *self.refuses.lock().unwrap() {
            Some(code) => Err(Status::new(code, "refused by the core")),
            None => Ok(Response::new(())),
        }
    }

    pub(super) async fn abandoned(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.left.notified()).await.expect("the call is cancelled");
    }

    pub(super) fn take(&self) -> Vec<String> {
        let mut asked = std::mem::take(&mut *self.asked.lock().unwrap());
        asked.sort();
        asked
    }
}

struct Waiting<'a>(&'a Mock);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.left.notify_one();
    }
}

fn hold<T: Send + 'static>(item: T) -> Answer<BoxStream<T>> {
    Ok(Response::new(Box::pin(tokio_stream::once(Ok(item)).chain(tokio_stream::pending()))))
}

struct Server(Arc<Mock>);

#[tonic::async_trait]
impl StartedService for Server {
    async fn subscribe_groups(&self, _: Call<()>) -> Answer<BoxStream<wire::Groups>> {
        Ok(Response::new(Box::pin(WatchStream::new(self.0.groups.subscribe()).map(Ok))))
    }

    async fn get_clash_mode_status(&self, _: Call<()>) -> Answer<wire::ClashModeStatus> {
        let Some(current) = self.0.modes.first() else { return Err(Status::not_found("clash mode not available")) };
        Ok(Response::new(wire::ClashModeStatus { mode_list: self.0.modes.iter().map(|mode| (*mode).into()).collect(), current_mode: (*current).into() }))
    }

    async fn subscribe_clash_mode(&self, _: Call<()>) -> Answer<BoxStream<wire::ClashMode>> {
        hold(wire::ClashMode::default())
    }

    async fn select_outbound(&self, request: Call<wire::SelectOutboundRequest>) -> Answer<()> {
        let request = request.into_inner();
        self.0.command(format!("select {}: {}", request.group_tag, request.outbound_tag)).await
    }

    async fn set_clash_mode(&self, request: Call<wire::ClashMode>) -> Answer<()> {
        self.0.command(format!("mode {}", request.into_inner().mode)).await
    }

    async fn url_test(&self, request: Call<wire::UrlTestRequest>) -> Answer<()> {
        self.0.command(format!("test {}", request.into_inner().outbound_tag)).await
    }

    async fn close_connection(&self, request: Call<wire::CloseConnectionRequest>) -> Answer<()> {
        self.0.command(format!("close {}", request.into_inner().id)).await
    }

    async fn close_all_connections(&self, _: Call<()>) -> Answer<()> {
        self.0.command("close all".into()).await
    }

    async fn clear_logs(&self, _: Call<()>) -> Answer<()> {
        self.0.command("clear logs".into()).await
    }
}

#[tonic::async_trait]
impl ExtendedService for Server {
    async fn subscribe_outbound_providers(&self, _: Call<()>) -> Answer<BoxStream<wire::OutboundProviderStatusUpdate>> {
        hold(wire::OutboundProviderStatusUpdate { providers: self.0.providers.clone() })
    }

    async fn update_outbound_provider(&self, request: Call<wire::OutboundProviderRequest>) -> Answer<()> {
        let tag = request.into_inner().tag;
        let answer = self.0.command(format!("update {tag}")).await;
        self.0.asked.lock().unwrap().push(format!("updated {tag}"));
        answer
    }

    async fn clear_dns_cache(&self, _: Call<()>) -> Answer<()> {
        self.0.command("clear dns cache".into()).await
    }

    async fn query_dns(&self, request: Call<wire::DnsQueryRequest>) -> Answer<wire::DnsQueryLogEntry> {
        let request = request.into_inner();
        self.0.command(format!("query {} {}", request.domain, request.query_type)).await?;
        Ok(Response::new(self.0.answer.lock().unwrap().clone()))
    }

    async fn get_dns_query_log_status(&self, _: Call<()>) -> Answer<wire::DnsQueryLogStatus> {
        self.0.asked.lock().unwrap().push("log status".into());
        Ok(Response::new(self.0.log.lock().unwrap().clone()))
    }

    async fn query_dns_query_log(&self, request: Call<wire::DnsQueryLogRequest>) -> Answer<wire::DnsQueryLogPage> {
        self.0.command(format!("read {:?}", request.into_inner())).await?;
        Ok(Response::new(self.0.page.lock().unwrap().clone()))
    }
}

pub(super) struct Stage {
    pub(super) fixture: Fixture,
    pub(super) port: u16,
    pub(super) mock: Arc<Mock>,
    core: Core,
    api_port: u16,
}

impl Stage {
    pub(super) async fn new(modes: &[&'static str]) -> Self {
        let mock = Arc::new(Mock::new(modes));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_port = listener.local_addr().unwrap().port();
        let router = tonic::transport::Server::builder()
            .add_service(StartedServiceServer::new(Server(mock.clone())))
            .add_service(ExtendedServiceServer::new(Server(mock.clone())));
        tokio::spawn(router.serve_with_incoming(TcpListenerStream::new(listener)));
        let mut feeds = Feeds::default();
        let core = feeds.follow_core();
        let (fixture, port) = running_with(feeds).await;
        let stage = Self { fixture, port, mock, core, api_port };
        stage.allow(Access::Full);
        stage.run(CoreState::Running, 1).await;
        stage
    }

    pub(super) fn allow(&self, access: Access) {
        self.fixture.agent.apply(&Preferences { access, ..preferences(self.port) });
    }

    pub(super) fn state(&self, state: CoreState, invocation_id: u64) {
        let mut status = started(invocation_id);
        status.state = state.into();
        status.api.as_mut().unwrap().port = self.api_port.into();
        self.fixture.feeds.status(status);
    }

    pub(super) async fn run(&self, state: CoreState, invocation_id: u64) {
        self.state(state, invocation_id);
        self.until(|s| {
            let received = s.received;
            s.session.is_some_and(|session| session.invocation_id() == invocation_id) && received.groups && received.providers && received.modes
        })
        .await;
    }

    async fn until(&self, want: impl Fn(&Snapshot) -> bool) {
        tokio::time::timeout(Duration::from_secs(5), self.core.snapshot().wait_for(|s| want(s))).await.unwrap().unwrap();
    }

    pub(super) async fn asked(&self, count: usize) {
        for _ in 0..500 {
            if self.mock.asked.lock().unwrap().len() == count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("asked for {:?}", self.mock.asked.lock().unwrap());
    }

    async fn all(&self) -> Vec<(u16, Value)> {
        let mut answers = Vec::new();
        for (method, path, body) in all() {
            answers.push(call(method, self.port, path, body).await);
        }
        answers
    }
}

fn is_speed_test(path: &str) -> bool {
    path.ends_with("/test")
}

pub(super) const MODES: [&str; 2] = ["Rule", "Global"];

fn all() -> [(Method, &'static str, Option<Value>); 10] {
    [
        (Method::PUT, "/groups/%E4%BB%A3%E7%90%86%2F%E4%B8%BB%20A/selection", Some(value!({ "selected": "香港 01/a" }))),
        (Method::PUT, "/mode", Some(value!({ "current": "Global" }))),
        (Method::POST, "/outbounds/%E9%A6%99%E6%B8%AF%2001%2Fa/test", None),
        (Method::POST, "/groups/actions/test", None),
        (Method::POST, "/providers/%E6%9C%BA%E5%9C%BA%2F%E4%B8%80%20%E5%8F%B7/test", None),
        (Method::POST, "/providers/%E6%9C%BA%E5%9C%BA%2F%E4%B8%80%20%E5%8F%B7/update", None),
        (Method::DELETE, "/connections/f3a1", None),
        (Method::POST, "/connections/actions/close-all", None),
        (Method::POST, "/logs/actions/clear", None),
        (Method::DELETE, "/dns/cache", None),
    ]
}

#[tokio::test]
async fn each_endpoint_asks_the_core_for_what_it_names() {
    let stage = Stage::new(&MODES).await;
    let expected: [(u16, &[&str]); 10] = [
        (204, &["select 代理/主 A: 香港 01/a"]),
        (204, &["mode Global"]),
        (202, &["test 香港 01/a"]),
        (202, &["test 自动", "test 香港 01/a"]),
        (202, &["test 日本 01", "test 香港 01/a"]),
        (204, &["update 机场/一 号", "updated 机场/一 号"]),
        (204, &["close f3a1"]),
        (204, &["close all"]),
        (204, &["clear logs"]),
        (204, &["clear dns cache"]),
    ];
    for _repeated in 0..2 {
        for ((method, path, body), (status, asked)) in all().into_iter().zip(expected) {
            assert_eq!(call(method, stage.port, path, body).await, (status, Value::Null), "{path}");
            assert_eq!(stage.mock.take(), asked, "{path}");
        }
    }
    assert_eq!(call(Method::POST, stage.port, "/providers/%E7%A9%BA/test", None).await, (202, Value::Null));
    assert!(stage.mock.take().is_empty());
}

#[tokio::test]
async fn speed_tests_reach_the_same_nodes_with_either_access() {
    let stage = Stage::new(&MODES).await;
    for access in [Access::Full, Access::ReadOnly] {
        stage.allow(access);
        let mut asked = Vec::new();
        for (method, path, _) in all().into_iter().filter(|(_, path, _)| is_speed_test(path)) {
            assert_eq!(call(method, stage.port, path, None).await, (202, Value::Null), "{access:?} {path}");
            asked.push(stage.mock.take());
        }
        assert_eq!(asked, [&["test 香港 01/a"][..], &["test 自动", "test 香港 01/a"], &["test 日本 01", "test 香港 01/a"]], "{access:?}");
    }
}

#[tokio::test]
async fn groups_named_like_a_path_are_read_selected_and_tested() {
    let stage = Stage::new(&MODES).await;
    assert_eq!(api(stage.port, "/groups/test").await.1["tag"], "test");
    for group in ["test", "actions", "selection"] {
        let (path, body) = (format!("/groups/{group}/selection"), value!({ "selected": "a" }));
        assert_eq!(call(Method::PUT, stage.port, &path, Some(body)).await.0, 204);
        assert_eq!(call(Method::POST, stage.port, &format!("/outbounds/{group}/test"), None).await.0, 202);
        assert_eq!(stage.mock.take(), [format!("select {group}: a"), format!("test {group}")]);
    }
}

#[tokio::test]
async fn a_test_is_seen_by_the_app_and_clears_the_delays_it_measures() {
    let stage = Stage::new(&MODES).await;
    *stage.mock.holds.lock().unwrap() = true;
    for (path, key, nodes, left) in [
        ("/outbounds/%E8%87%AA%E5%8A%A8/test", "自动".to_owned(), 1, vec!["香港 01/a", "香港 01/a"]),
        ("/providers/%E6%9C%BA%E5%9C%BA%2F%E4%B8%80%20%E5%8F%B7/test", source_test_key(Some("机场/一 号")), 2, vec![]),
        ("/groups/actions/test", ALL_GROUPS_TEST.to_owned(), 2, vec![]),
    ] {
        let port = stage.port;
        let test = tokio::spawn(async move { call(Method::POST, port, path, None).await.0 });
        stage.asked(nodes).await;
        {
            let snapshot = stage.core.snapshot();
            let snapshot = snapshot.borrow();
            assert!(snapshot.testing.contains_key(&key), "{path}");
            let delays = snapshot.groups.iter().flat_map(|group| &group.items).filter(|item| item.delay.is_some() && item.kind == "trojan");
            assert_eq!(delays.map(|item| item.tag.as_str()).collect::<Vec<_>>(), left, "{path}");
        }
        stage.mock.release.notify_waiters();
        assert_eq!(test.await.unwrap(), 202);
        stage.until(|s| s.testing.is_empty()).await;
        stage.mock.take();
    }
}

#[tokio::test]
async fn what_the_core_refuses_is_told_by_its_code() {
    let stage = Stage::new(&MODES).await;
    for (code, status, name) in [
        (Code::NotFound, 404, "not_found"),
        (Code::InvalidArgument, 409, "conflict"),
        (Code::Aborted, 409, "conflict"),
        (Code::FailedPrecondition, 502, "download_failed"),
        (Code::Unavailable, 503, "unavailable"),
        (Code::Unknown, 500, "internal"),
    ] {
        *stage.mock.refuses.lock().unwrap() = Some(code);
        for answer in stage.all().await {
            assert_eq!(answer.1["error"]["message"], "refused by the core");
            refusal(status, name, answer);
        }
    }
}

#[tokio::test]
async fn a_malformed_request_never_reaches_the_core() {
    let stage = Stage::new(&MODES).await;
    for (path, field) in [("/groups/test/selection", "selected"), ("/mode", "current")] {
        for body in [
            value!({}), value!(null), value!([]), value!(["Rule"]), value!("Rule"), value!({ field: null }), value!({ field: 1 }), value!({ field: ["Rule"] }),
            value!({ field: "Rule", "extra": true }), value!({ "tag": "Rule" }),
        ] {
            refusal(400, "invalid_request", call(Method::PUT, stage.port, path, Some(body)).await);
        }
        refusal(400, "invalid_request", call(Method::PUT, stage.port, path, None).await);
    }
    for mode in ["global", "Direct", "", "Rule "] {
        refusal(400, "invalid_request", call(Method::PUT, stage.port, "/mode", Some(value!({ "current": mode }))).await);
    }
    for path in ["/groups/%FF/selection", "/outbounds/%FF/test", "/providers/%FF/test", "/providers/%FF/update"] {
        let method = if path.ends_with("selection") { Method::PUT } else { Method::POST };
        refusal(400, "invalid_request", call(method, stage.port, path, Some(value!({ "selected": "a" }))).await);
    }
    refusal(400, "invalid_request", call(Method::DELETE, stage.port, "/connections/%FF", None).await);
    for (method, path) in [
        (Method::DELETE, "/connections"), (Method::DELETE, "/logs"), (Method::GET, "/logs/actions/clear"), (Method::GET, "/dns/cache"),
        (Method::GET, "/groups/actions/test"), (Method::POST, "/groups/test"), (Method::POST, "/mode"), (Method::GET, "/providers/a/update"), (Method::PUT, "/outbounds/a/test"),
    ] {
        refusal(405, "method_not_allowed", call(method, stage.port, path, None).await);
    }
    refusal(404, "not_found", call(Method::POST, stage.port, "/providers/absent/test", None).await);
    assert!(stage.mock.take().is_empty());
}

#[tokio::test]
async fn a_configuration_without_modes_has_none_to_switch_to() {
    for modes in [&[][..], &["Rule"]] {
        let stage = Stage::new(modes).await;
        refusal(409, "conflict", call(Method::PUT, stage.port, "/mode", Some(value!({ "current": "Rule" }))).await);
        assert!(stage.mock.take().is_empty());
    }
}

#[tokio::test]
async fn nothing_is_controlled_with_read_only_access() {
    let stage = Stage::new(&MODES).await;
    stage.allow(Access::ReadOnly);
    let controls = || all().into_iter().filter(|(_, path, _)| !is_speed_test(path));
    assert_eq!(controls().count(), 7);
    for (method, path, body) in controls() {
        refusal(403, "forbidden", call(method, stage.port, path, body).await);
    }
    assert!(stage.mock.take().is_empty());
}

#[tokio::test]
async fn only_a_running_core_is_controlled() {
    let stage = Stage::new(&MODES).await;
    for (state, status, code) in [
        (CoreState::CheckingConfig, 409, "conflict"),
        (CoreState::Starting, 409, "conflict"),
        (CoreState::Replacing, 409, "conflict"),
        (CoreState::Stopping, 409, "conflict"),
        (CoreState::Stopped, 503, "unavailable"),
        (CoreState::Failed, 503, "unavailable"),
    ] {
        stage.state(state, 1);
        for answer in stage.all().await {
            refusal(status, code, answer);
        }
        let read = if state == CoreState::CheckingConfig { 200 } else { 503 };
        assert_eq!(api(stage.port, "/groups").await.0, read, "{state:?}");
    }
    for connection in [Connection::Connecting, Connection::EndpointMissing, Connection::Mismatch, Connection::Unreachable("gone".into())] {
        stage.fixture.feeds.connection(connection);
        for answer in stage.all().await {
            refusal(503, "unavailable", answer);
        }
    }
    assert!(stage.mock.take().is_empty());
}

#[tokio::test]
async fn a_request_does_not_pass_to_the_next_run_of_the_core() {
    let stage = Stage::new(&MODES).await;
    *stage.mock.holds.lock().unwrap() = true;
    for ((method, path, body), invocation_id) in all().into_iter().zip(2..) {
        let port = stage.port;
        let request = tokio::spawn(async move { call(method, port, path, body).await });
        let sent = if path.ends_with("actions/test") || path.contains("providers") && path.ends_with("/test") { 2 } else { 1 };
        stage.asked(sent).await;
        stage.run(CoreState::Running, invocation_id).await;
        refusal(409, "conflict", request.await.unwrap());
        assert_eq!(stage.mock.take().len(), sent);
    }
}

#[tokio::test]
async fn a_client_that_leaves_does_not_end_what_it_asked_for() {
    let stage = Stage::new(&MODES).await;
    *stage.mock.holds.lock().unwrap() = true;
    let port = stage.port;
    let request = tokio::spawn(async move { call(Method::POST, port, "/providers/a/update", None).await });
    stage.asked(1).await;
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    tokio::time::sleep(Duration::from_millis(100)).await;
    stage.mock.release.notify_waiters();
    stage.asked(2).await;
    assert_eq!(stage.mock.take(), ["update a", "updated a"]);
}
