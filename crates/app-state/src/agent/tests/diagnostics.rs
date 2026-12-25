use core_client::proto as wire;
use helper_api::proto::CoreState;
use serde_json::json as value;
use tokio::sync::oneshot;
use tonic::Code;

use super::changes::{call, refusal};
use super::control::{MODES, Stage};
use super::runtime::api;
use super::*;
use crate::core::Live;
use crate::diagnostics::{Check, Diagnosis, MonoBox, Outcome, Reading, System, Uplink};
use crate::helper::Connection;

const DNS: &str = "/diagnostics/dns";
const NETWORK: &str = "/diagnostics/network";
const HISTORY: &str = "/dns/queries";

fn question(domain: &str) -> Option<Value> {
    Some(value!({ "domain": domain }))
}

fn persistent() -> wire::DnsQueryLogStatus {
    wire::DnsQueryLogStatus { enabled: true, persistent: true, ..Default::default() }
}

fn checked(outcomes: [Outcome; 4], system: System) -> Diagnosis {
    let mut diagnosis = Diagnosis { reading: Some(Reading { at: 1, monobox: MonoBox::default(), system }), ..Default::default() };
    for (check, outcome) in Check::ALL.into_iter().zip(outcomes) {
        diagnosis.checks.set(check, outcome);
    }
    diagnosis
}

fn finishing(before: Diagnosis, after: Diagnosis, delay: Duration) -> Live<Diagnosis> {
    Live::spawn(&tokio::runtime::Handle::current(), Diagnosis { checking: true, ..before }, move |state| async move {
        tokio::time::sleep(delay).await;
        state.send_modify(|d| *d = Diagnosis { checking: true, ..after });
        Ok(())
    })
}

fn system() -> System {
    System {
        dns: vec!["172.19.0.2".parse().unwrap()],
        uplink: Some(Uplink {
            index: 1,
            name: "en0".into(),
            label: "Wi-Fi (en0)".into(),
            link: None,
            ipv4: Some(Ipv4Addr::new(192, 168, 1, 23)),
            ipv6: None,
            gateway: "192.168.1.1".parse().unwrap(),
            dns: vec!["192.168.1.1".parse().unwrap()],
        }),
        ..Default::default()
    }
}

async fn diagnose(fixture: &Fixture, port: u16, diagnosis: Live<Diagnosis>) -> (u16, Value) {
    fixture.feeds.gui.lock().unwrap().diagnosis = Some(diagnosis);
    call(Method::POST, port, NETWORK, None).await
}

#[tokio::test]
async fn diagnostics_and_speed_tests_need_only_the_key() {
    let stage = Stage::new(&MODES).await;
    *stage.mock.log.lock().unwrap() = persistent();
    let expected = [
        (Method::POST, NETWORK, 200), (Method::POST, DNS, 200), (Method::GET, HISTORY, 200),
        (Method::POST, "/outbounds/a/test", 202), (Method::POST, "/groups/actions/test", 202), (Method::POST, "/providers/%E7%A9%BA/test", 202),
    ];
    let ready = || finishing(Diagnosis::default(), checked([Outcome::NoNetwork; 4], System::default()), Duration::ZERO);
    stage.fixture.feeds.gui.lock().unwrap().diagnosis = Some(ready());
    for (method, path, _) in expected.clone() {
        for key in [None, Some("second")] {
            assert_eq!(send(method.clone(), stage.port, &format!("/api/v1{path}"), key).await.status(), StatusCode::UNAUTHORIZED, "{path}");
        }
    }
    assert!(stage.mock.take().is_empty() && stage.fixture.feeds.gui.lock().unwrap().diagnosis.is_some());
    for access in [Access::ReadOnly, Access::Full] {
        stage.allow(access);
        stage.fixture.feeds.gui.lock().unwrap().diagnosis = Some(ready());
        for (method, path, status) in expected.clone() {
            let body = if path == DNS { question("a.test") } else { None };
            assert_eq!(call(method, stage.port, path, body).await.0, status, "{access:?} {path}");
        }
    }
}

#[tokio::test]
async fn the_network_is_diagnosed_without_a_core_or_a_helper() {
    let (fixture, port) = running().await;
    let mixed = [Outcome::Delay(Duration::from_micros(643)), Outcome::Timeout, Outcome::SignInRequired, Outcome::CoreStopped];
    for delay in [Duration::ZERO, Duration::from_millis(50)] {
        let answer = diagnose(&fixture, port, finishing(Diagnosis::default(), checked(mixed, system()), delay)).await;
        assert_eq!(answer, (200, value!({
            "uplink": { "interface": "Wi-Fi (en0)", "ipv4": "192.168.1.23", "ipv6": null, "gateway": "192.168.1.1", "dns": ["192.168.1.1"] },
            "system_dns": ["172.19.0.2"],
            "checks": {
                "gateway": { "status": "ok", "delay_ms": 0.643 },
                "dns": { "status": "timeout", "delay_ms": null },
                "direct": { "status": "sign_in_required", "delay_ms": null },
                "proxy": { "status": "core_not_running", "delay_ms": null },
            },
        })));
    }
    let offline = [Outcome::NoNetwork, Outcome::Failed, Outcome::NotApplicable, Outcome::Unavailable];
    let (status, body) = diagnose(&fixture, port, finishing(Diagnosis::default(), checked(offline, System::default()), Duration::ZERO)).await;
    let checks = ["gateway", "dns", "direct", "proxy"].map(|check| body["checks"][check]["status"].as_str().unwrap().to_owned());
    assert_eq!((status, &body["uplink"], checks), (200, &Value::Null, ["no_network", "failed", "not_applicable", "unavailable"].map(str::to_owned)));
}

#[tokio::test]
async fn a_diagnosis_that_did_not_finish_is_not_a_result() {
    let (fixture, port) = running().await;
    let whole = checked([Outcome::NoNetwork; 4], System::default());
    let unread = Diagnosis { reading: None, ..whole.clone() };
    let mut partial = Diagnosis { reading: whole.reading.clone(), ..Default::default() };
    partial.checks.set(Check::Gateway, Outcome::NoNetwork);
    for unfinished in [Diagnosis::default(), unread, partial] {
        refusal(500, "internal", diagnose(&fixture, port, finishing(Diagnosis::default(), unfinished, Duration::ZERO)).await);
    }
    refusal(503, "unavailable", call(Method::POST, port, NETWORK, None).await);
}

#[tokio::test]
async fn a_client_that_leaves_ends_its_diagnosis() {
    let (fixture, port) = running().await;
    let (started, (alive, ended)) = (Arc::new(tokio::sync::Notify::new()), oneshot::channel::<()>());
    let waiting = started.clone();
    fixture.feeds.gui.lock().unwrap().diagnosis = Some(Live::spawn(&tokio::runtime::Handle::current(), Diagnosis { checking: true, ..Default::default() }, move |_| async move {
        let _alive = alive;
        waiting.notify_one();
        std::future::pending().await
    }));
    let request = tokio::spawn(async move { call(Method::POST, port, NETWORK, None).await });
    started.notified().await;
    while fixture.feeds.gui.lock().unwrap().diagnosis.is_some() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    request.abort();
    assert!(tokio::time::timeout(Duration::from_secs(5), ended).await.expect("the diagnosis is cancelled").is_err());
}

#[tokio::test]
async fn a_query_is_answered_with_the_record_of_the_core() {
    let stage = Stage::new(&MODES).await;
    stage.allow(Access::ReadOnly);
    let entry = wire::DnsQueryLogEntry {
        id: 4201, time: 1_766_500_000_000, duration: 12_482, method: "exchange".into(), domain: "a.test".into(), query_type: "A".into(),
        rules: vec![wire::DnsQueryLogRule { index: 3, rule: "domain=a.test".into(), action: "route(b)".into(), action_type: "route".into() }],
        upstreams: vec![
            wire::DnsQueryLogUpstream { server: "a".into(), r#type: "udp".into(), query_type: "A".into(), duration: 40, rcode: "NOERROR".into(), answers: vec!["A 192.0.2.1".into()], rejected: true, ..Default::default() },
            wire::DnsQueryLogUpstream { server: "b".into(), r#type: "https".into(), address: "https://b/dns-query".into(), detour: "out".into(), query_type: "A".into(), duration: 11_902, rcode: "NXDOMAIN".into(), answers: vec!["CNAME gone.test.".into()], ..Default::default() },
        ],
        cached: true, optimistic: true, rejected: true, status: "upstream".into(), rcode: "NXDOMAIN".into(), answers: vec!["CNAME gone.test.".into()],
        ..Default::default()
    };
    *stage.mock.answer.lock().unwrap() = entry.clone();
    let cname = value!([{ "type": "CNAME", "value": "gone.test." }]);
    assert_eq!(call(Method::POST, stage.port, DNS, question("https://A.test/path")).await, (200, value!({
        "id": 4201, "time_ms": 1_766_500_000_000_u64, "duration_ms": 12.482, "method": "exchange", "domain": "a.test", "query_type": "A",
        "status": "upstream", "cached": true, "optimistic": true, "rejected": true, "rcode": "NXDOMAIN", "answers": cname, "ttl_seconds": 0, "error": null,
        "rules": [{ "index": 3, "rule": "domain=a.test", "action": "route(b)", "action_type": "route" }],
        "upstreams": [
            { "server": "a", "type": "udp", "address": null, "detour": null, "query_type": "A", "duration_ms": 0.04, "rcode": "NOERROR", "answers": [{ "type": "A", "value": "192.0.2.1" }], "error": null, "rejected": true },
            { "server": "b", "type": "https", "address": "https://b/dns-query", "detour": "out", "query_type": "A", "duration_ms": 11.902, "rcode": "NXDOMAIN", "answers": cname, "error": null, "rejected": false },
        ],
        "process": null, "source": null, "user": null, "inbound": null, "inbound_type": null, "outbound": null, "destination": null,
    })));
    assert_eq!(stage.mock.take(), ["query a.test A"]);

    for (change, id, ttl) in [
        (wire::DnsQueryLogEntry { id: 0, ttl: 60, ..entry.clone() }, Value::Null, value!(60)),
        (wire::DnsQueryLogEntry { answers: vec!["192.0.2.1".into()], ..entry.clone() }, value!(4201), Value::Null),
        (wire::DnsQueryLogEntry { answers: Vec::new(), status: "error".into(), error: "context deadline exceeded".into(), ..entry }, value!(4201), Value::Null),
    ] {
        *stage.mock.answer.lock().unwrap() = change;
        let (status, body) = call(Method::POST, stage.port, DNS, Some(value!({ "domain": "a.test", "query_type": "aaaa" }))).await;
        assert_eq!((status, &body["id"], &body["ttl_seconds"]), (200, &id, &ttl), "{body}");
        assert_eq!(stage.mock.take(), ["query a.test aaaa"]);
    }
}

#[tokio::test]
async fn a_malformed_question_never_reaches_the_core() {
    let stage = Stage::new(&MODES).await;
    let bodies = [
        value!({}), value!(null), value!([]), value!(["a.test"]), value!("a.test"), value!({ "domain": null }), value!({ "domain": 1 }),
        value!({ "domain": "" }), value!({ "domain": "a b" }), value!({ "domain": "1.1.1.1" }), value!({ "domain": "::1" }),
        value!({ "domain": "a.test", "query_type": "" }), value!({ "domain": "a.test", "query_type": null }), value!({ "domain": "a.test", "query_type": ["A"] }),
        value!({ "domain": "a.test", "server": "1.1.1.1" }), value!({ "domain": "a.test", "outbound": "direct" }),
    ];
    for body in bodies {
        refusal(400, "invalid_request", call(Method::POST, stage.port, DNS, Some(body)).await);
    }
    refusal(400, "invalid_request", call(Method::POST, stage.port, DNS, None).await);
    refusal(405, "method_not_allowed", call(Method::GET, stage.port, DNS, None).await);
    assert!(stage.mock.take().is_empty());
}

#[tokio::test]
async fn what_the_core_refuses_is_not_a_record() {
    let stage = Stage::new(&MODES).await;
    *stage.mock.log.lock().unwrap() = persistent();
    for (code, asked, read) in [
        (Code::InvalidArgument, (400, "invalid_request"), (409, "conflict")),
        (Code::Unavailable, (503, "unavailable"), (503, "unavailable")),
        (Code::Unimplemented, (503, "unavailable"), (503, "unavailable")),
        (Code::Internal, (500, "internal"), (500, "internal")),
    ] {
        *stage.mock.refuses.lock().unwrap() = Some(code);
        for ((status, name), answer) in [(asked, call(Method::POST, stage.port, DNS, question("a.test")).await), (read, api(stage.port, HISTORY).await)] {
            assert_eq!(answer.1["error"]["message"], "refused by the core");
            refusal(status, name, answer);
        }
    }
}

#[tokio::test]
async fn a_read_of_the_history_asks_for_one_page_with_the_given_conditions() {
    let stage = Stage::new(&MODES).await;
    stage.allow(Access::ReadOnly);
    *stage.mock.log.lock().unwrap() = persistent();
    let read = |change: fn(&mut wire::DnsQueryLogRequest)| {
        let mut request = wire::DnsQueryLogRequest { limit: 50, ..Default::default() };
        change(&mut request);
        format!("read {request:?}")
    };
    let cases: [(&str, String); 7] = [
        ("", read(|_| ())),
        ("?search=%E6%90%9C%20A&query_type=AAAA&server=DoH&inbound=tun-in&limit=200", read(|r| {
            (r.search, r.query_type, r.server, r.inbound, r.limit) = ("搜 A".into(), "AAAA".into(), "DoH".into(), "tun-in".into(), 200);
        })),
        ("?status=fakeip&method=background&since_ms=5&until_ms=5", read(|r| (r.status, r.method, r.since, r.until) = ("fakeip".into(), "background".into(), 5, 5))),
        ("?since_ms=7", read(|r| r.since = 7)),
        ("?until_ms=7", read(|r| r.until = 7)),
        ("?before=9007199254740993&limit=1", read(|r| (r.before, r.limit) = (9_007_199_254_740_993, 1))),
        ("?before=18446744073709551615", read(|r| r.before = u64::MAX)),
    ];
    for (query, asked) in cases {
        assert_eq!(api(stage.port, &format!("{HISTORY}{query}")).await, (200, value!({ "invocation_id": 1, "storage": "persistent", "entries": [], "next_before": null })), "{query}");
        assert_eq!(stage.mock.take(), ["log status".to_owned(), asked], "{query}");
    }
    for name in ["A", "aaaa", "HTTPS", "NSAP-PTR", "TYPE65280"] {
        assert_eq!(api(stage.port, &format!("{HISTORY}?query_type={name}")).await.0, 200);
        assert!(stage.mock.take()[1].contains(&format!("query_type: {name:?}")), "{name}");
    }
    let names = crate::core::dns::Status::ALL.iter().map(|status| value!(status)).map(|status| ("status", status)).chain(crate::core::dns::Method::ALL.iter().map(|method| ("method", value!(method))));
    for (parameter, name) in names {
        let name = name.as_str().unwrap();
        assert_eq!(api(stage.port, &format!("{HISTORY}?{parameter}={name}")).await.0, 200);
        assert!(stage.mock.take()[1].contains(&format!("{parameter}: {name:?}")), "{name}");
    }
}

#[tokio::test]
async fn a_condition_the_core_would_ignore_is_refused() {
    let stage = Stage::new(&MODES).await;
    for query in [
        "status=", "status=ok", "status=Cached", "method=query", "limit=0", "limit=201", "limit=-1", "limit=a", "limit=70000", "before=0", "before=-1", "before=a", "before=18446744073709551616",
        "query_type=", "query_type=%20", "query_type=%09", "query_type=%E3%80%80", "query_type=%20A", "query_type=A%20", "query_type=A,AAAA", "query_type=A%2CAAAA", "query_type=A+AAAA",
        "query_type=A%7CAAAA", "query_type=A;AAAA", "query_type=,", "query_type=A&query_type=AAAA",
        "since_ms=0", "since_ms=-5", "until_ms=0", "since_ms=9223372036854775808", "since_ms=6&until_ms=5", "limit=1&limit=2", "domain=example.com",
    ] {
        refusal(400, "invalid_request", api(stage.port, &format!("{HISTORY}?{query}")).await);
    }
    assert!(stage.mock.take().is_empty());
}

#[tokio::test]
async fn the_history_names_the_storage_the_core_runs_with() {
    let stage = Stage::new(&MODES).await;
    *stage.mock.page.lock().unwrap() = wire::DnsQueryLogPage {
        entries: [9_007_199_254_740_995, 9_007_199_254_740_993].map(|id| wire::DnsQueryLogEntry { id, domain: "a.test".into(), process: "/bin/a".into(), inbound: "tun-in".into(), ..Default::default() }).into(),
        next: 9_007_199_254_740_993,
    };
    assert_eq!(api(stage.port, HISTORY).await, (200, value!({ "invocation_id": 1, "storage": "disabled", "entries": [], "next_before": null })));
    assert_eq!(stage.mock.take(), ["log status"]);
    for (storage, log) in [("memory", wire::DnsQueryLogStatus { enabled: true, ..Default::default() }), ("persistent", persistent())] {
        *stage.mock.log.lock().unwrap() = log;
        let (status, body) = api(stage.port, HISTORY).await;
        assert_eq!((status, &body["storage"], &body["next_before"]), (200, &value!(storage), &value!(9_007_199_254_740_993_u64)));
        assert_eq!((&body["entries"][0]["id"], &body["entries"][1]["process"], &body["entries"][1]["inbound"]), (&value!(9_007_199_254_740_995_u64), &value!("/bin/a"), &value!("tun-in")));
    }
}

#[tokio::test]
async fn only_a_running_core_is_asked() {
    let stage = Stage::new(&MODES).await;
    for (state, asked, read) in [
        (CoreState::CheckingConfig, 409, 200),
        (CoreState::Starting, 409, 503),
        (CoreState::Replacing, 409, 503),
        (CoreState::Stopping, 409, 503),
        (CoreState::Stopped, 503, 503),
        (CoreState::Failed, 503, 503),
    ] {
        stage.state(state, 1);
        assert_eq!(call(Method::POST, stage.port, DNS, question("a.test")).await.0, asked, "{state:?}");
        assert_eq!(api(stage.port, HISTORY).await.0, read, "{state:?}");
    }
    stage.mock.take();
    for connection in [Connection::Connecting, Connection::EndpointMissing, Connection::Mismatch, Connection::Unreachable("gone".into())] {
        stage.fixture.feeds.connection(connection);
        refusal(503, "unavailable", call(Method::POST, stage.port, DNS, question("a.test")).await);
        refusal(503, "unavailable", api(stage.port, HISTORY).await);
    }
    assert!(stage.mock.take().is_empty());
}

#[tokio::test]
async fn an_answer_does_not_come_from_the_next_run_of_the_core() {
    let stage = Stage::new(&MODES).await;
    *stage.mock.log.lock().unwrap() = persistent();
    *stage.mock.holds.lock().unwrap() = true;
    for (run, (method, path, sent)) in (2..).zip([(Method::POST, DNS, 1), (Method::GET, HISTORY, 2)]) {
        let port = stage.port;
        let body = (path == DNS).then(|| value!({ "domain": "a.test" }));
        let request = tokio::spawn(async move { call(method, port, path, body).await });
        stage.asked(sent).await;
        stage.run(CoreState::Running, run).await;
        refusal(409, "conflict", request.await.unwrap());
        assert_eq!(stage.mock.take().len(), sent);
    }
}

#[tokio::test]
async fn a_client_that_leaves_ends_its_query_and_its_read() {
    let stage = Stage::new(&MODES).await;
    *stage.mock.log.lock().unwrap() = persistent();
    *stage.mock.holds.lock().unwrap() = true;
    for (method, path, sent) in [(Method::POST, DNS, 1), (Method::GET, HISTORY, 2)] {
        let port = stage.port;
        let body = (path == DNS).then(|| value!({ "domain": "a.test" }));
        let request = tokio::spawn(async move { call(method, port, path, body).await });
        stage.asked(sent).await;
        request.abort();
        stage.mock.abandoned().await;
        stage.mock.take();
    }
}
