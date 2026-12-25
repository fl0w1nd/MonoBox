use serde_json::json as value;

use super::changes::{call, refusal, writable};
use super::config::Asked;
use super::*;
use crate::helper::CoreAction;

async fn switch(port: u16, body: Value) -> (u16, Value) {
    call(Method::PUT, port, "/core/switches", Some(body)).await
}

#[tokio::test]
async fn both_switches_go_to_the_app_as_one_request() {
    let (fixture, port) = writable().await;
    let gui = &fixture.feeds.gui;
    let mut asked = Vec::new();
    for (system_proxy, tun, action, name) in [
        (true, false, CoreAction::Start, "start"),
        (true, true, CoreAction::Restart, "restart"),
        (false, true, CoreAction::SystemProxy, "system_proxy"),
        (false, true, CoreAction::None, "none"),
        (false, false, CoreAction::Stop, "stop"),
    ] {
        gui.lock().unwrap().action = action;
        assert_eq!(switch(port, value!({ "system_proxy": system_proxy, "tun": tun })).await, (200, value!({ "action": name })));
        asked.push(Asked::Switch(Switches { system_proxy, tun }));
        assert_eq!(gui.lock().unwrap().asked, asked);
    }
    gui.lock().unwrap().action = CoreAction::Restart;
    assert_eq!(call(Method::POST, port, "/core/restart", None).await, (200, value!({ "action": "restart" })));
    asked.push(Asked::Restart);
    assert_eq!(gui.lock().unwrap().asked, asked);
}

#[tokio::test]
async fn a_malformed_switch_request_does_nothing() {
    let (fixture, port) = writable().await;
    for body in [
        value!({}), value!(null), value!([]), value!([true, false]), value!("x"), value!({ "system_proxy": true }), value!({ "tun": true }),
        value!({ "system_proxy": null, "tun": false }), value!({ "system_proxy": false, "tun": null }), value!({ "system_proxy": 1, "tun": false }),
        value!({ "system_proxy": "true", "tun": false }), value!({ "system_proxy": true, "tun": [] }), value!({ "system_proxy": true, "tun": false, "auto_run": true }),
    ] {
        refusal(400, "invalid_request", switch(port, body).await);
    }
    refusal(400, "invalid_request", call(Method::PUT, port, "/core/switches", None).await);
    for (method, path) in [(Method::GET, "/core/switches"), (Method::POST, "/core/switches"), (Method::GET, "/core/restart"), (Method::PUT, "/core/restart")] {
        refusal(405, "method_not_allowed", call(method, port, path, None).await);
    }
    assert!(fixture.feeds.gui.lock().unwrap().asked.is_empty());
}

#[tokio::test]
async fn a_failed_control_names_why() {
    let (fixture, port) = writable().await;
    for (kind, status, code) in [
        (ErrorKind::HelperNotConnected, 503, "unavailable"),
        (ErrorKind::CoreNotRunning, 409, "conflict"),
        (ErrorKind::Restoring, 409, "conflict"),
        (ErrorKind::SystemProxyCleanupFailed, 500, "internal"),
        (ErrorKind::PermissionDenied, 500, "internal"),
        (ErrorKind::Other, 500, "internal"),
    ] {
        fixture.feeds.gui.lock().unwrap().failure = Some(kind.into());
        refusal(status, code, switch(port, value!({ "system_proxy": true, "tun": false })).await);
        refusal(status, code, call(Method::POST, port, "/core/restart", None).await);
    }
}
