use serde_json::json as value;

use super::config::{Asked, COMMENTED, shipped, with_checks};
use super::runtime::api;
use super::*;
use crate::profiles::backup::Backup;
use crate::profiles::{Applied, Edit, ProfileId, Remote, RemoteSettings, Source};

pub(super) async fn call(method: Method, port: u16, path: &str, body: Option<Value>) -> (u16, Value) {
    let request = client().request(method, format!("http://127.0.0.1:{port}/api/v1{path}")).bearer_auth("first");
    answer(match body {
        Some(body) => request.header("Content-Type", "application/json").body(body.to_string()),
        None => request,
    })
    .await
}

async fn send_as(content_type: Option<&str>, method: Method, port: u16, path: &str, body: &str) -> (u16, Value) {
    let mut request = client().request(method, format!("http://127.0.0.1:{port}/api/v1{path}")).bearer_auth("first").body(body.to_owned());
    if let Some(content_type) = content_type {
        request = request.header("Content-Type", content_type);
    }
    answer(request).await
}

async fn put(port: u16, id: ProfileId, content: impl Into<reqwest::Body>) -> (u16, Value) {
    answer(client().put(format!("http://127.0.0.1:{port}/api/v1/profiles/{id}/content")).bearer_auth("first").body(content)).await
}

async fn answer(request: reqwest::RequestBuilder) -> (u16, Value) {
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let body = response.bytes().await.unwrap();
    (status, if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() })
}

fn full(port: u16) -> Preferences {
    Preferences { access: Access::Full, ..preferences(port) }
}

pub(super) async fn writable() -> (Fixture, u16) {
    let (fixture, port) = running().await;
    fixture.agent.apply(&full(port));
    (fixture, port)
}

fn remote() -> Source {
    Source::Remote(Remote::new("https://example.com/sub", true, 60, 1))
}

pub(super) fn refusal(expected: u16, code: &str, (status, body): (u16, Value)) {
    assert_eq!((status, &body["error"]["code"]), (expected, &value!(code)), "{body}");
    assert!(body["error"]["message"].as_str().is_some_and(|message| !message.is_empty()), "{body}");
}

async fn exchange(stream: &mut TcpStream, request: &str, key: &str, body: &str) -> (u16, Value) {
    let text = format!("{request} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    stream.write_all(text.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    let head = String::from_utf8(head).unwrap().to_lowercase();
    let length = head.lines().find_map(|line| line.strip_prefix("content-length: ")).map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_slice(&body).unwrap_or_default())
}

#[tokio::test]
async fn every_change_needs_full_access_and_is_refused_without_a_trace() {
    let (fixture, port) = running().await;
    let gui = &fixture.feeds.gui;
    let id = gui.lock().unwrap().create("local", Source::Local, "{}");
    let before = gui.lock().unwrap().state();
    let changes = async || {
        let mut answers = Vec::new();
        for (method, path, body) in [
            (Method::POST, "/profiles".to_owned(), Some(value!({ "name": "new" }))),
            (Method::POST, "/profiles".to_owned(), Some(value!("malformed"))),
            (Method::PATCH, format!("/profiles/{id}"), Some(value!({ "name": "new" }))),
            (Method::PUT, format!("/profiles/{id}/content"), Some(value!({ "log": {} }))),
            (Method::POST, format!("/profiles/{id}/duplicate"), None),
            (Method::POST, format!("/profiles/{id}/select"), None),
            (Method::POST, format!("/profiles/{id}/update"), None),
            (Method::DELETE, format!("/profiles/{id}"), None),
            (Method::POST, "/backups".to_owned(), Some(value!({ "settings": true, "profiles": true }))),
            (Method::PATCH, "/settings".to_owned(), Some(value!({ "auto_run": true }))),
            (Method::PATCH, "/settings".to_owned(), Some(value!({}))),
            (Method::PUT, "/core/switches".to_owned(), Some(value!({ "system_proxy": true, "tun": false }))),
            (Method::PUT, "/core/switches".to_owned(), None),
            (Method::POST, "/core/restart".to_owned(), None),
        ] {
            answers.push(call(method, port, &path, body).await);
        }
        answers
    };
    for answer in changes().await {
        refusal(403, "forbidden", answer);
    }
    assert_eq!(gui.lock().unwrap().state(), before);
    assert!(gui.lock().unwrap().asked.is_empty());
    assert_eq!(api(port, &format!("/profiles/{id}")).await.0, 200);
    refusal(503, "unavailable", call(Method::POST, port, "/config/check", Some(value!({}))).await);

    fixture.agent.apply(&full(port));
    let statuses: Vec<_> = changes().await.into_iter().map(|(status, _)| status).collect();
    assert_eq!(statuses, [201, 400, 200, 503, 201, 200, 503, 204, 201, 200, 400, 200, 400, 200]);
    let after = gui.lock().unwrap().state();
    assert_ne!(after, before);
    assert_eq!(gui.lock().unwrap().asked.len(), 9);

    fixture.agent.apply(&preferences(port));
    for answer in changes().await {
        refusal(403, "forbidden", answer);
    }
    assert_eq!(gui.lock().unwrap().state(), after);
    assert_eq!(gui.lock().unwrap().asked.len(), 9);
}

#[tokio::test]
async fn one_open_connection_follows_each_change_of_access_and_key() {
    let (fixture, port) = writable().await;
    let mut stream = connect(port).await;
    let mut create = async |key: &str| {
        let created = exchange(&mut stream, "POST /api/v1/profiles", key, "{}").await.0;
        let read = exchange(&mut stream, "GET /api/v1/profiles", key, "").await;
        (created, read.0, fixture.feeds.gui.lock().unwrap().asked.len())
    };
    assert_eq!(create("first").await, (201, 200, 1));
    fixture.agent.apply(&preferences(port));
    assert_eq!(create("first").await, (403, 200, 1));
    fixture.agent.apply(&full(port));
    assert_eq!(create("first").await, (201, 200, 2));
    fixture.agent.apply(&Preferences { key: Key("second".into()), ..full(port) });
    assert_eq!(create("first").await, (401, 401, 2));
    assert_eq!(create("second").await, (201, 200, 3));
}

#[tokio::test]
async fn a_change_already_allowed_completes_after_access_is_lowered() {
    let (fixture, port) = writable().await;
    let gate = Arc::clone(&fixture.feeds.gui.lock().unwrap().gate);
    let closed = gate.lock().await;
    let accepted = tokio::spawn(call(Method::POST, port, "/profiles", None));
    tokio::time::sleep(Duration::from_millis(200)).await;
    fixture.agent.apply(&preferences(port));
    refusal(403, "forbidden", call(Method::POST, port, "/profiles", None).await);
    assert!(!accepted.is_finished());
    drop(closed);
    assert_eq!(accepted.await.unwrap().0, 201);
    assert_eq!(fixture.feeds.gui.lock().unwrap().asked, [Asked::Create(String::new(), None)]);
}

#[tokio::test]
async fn each_change_of_a_profile_reaches_the_app_and_answers_with_the_result() {
    let (fixture, port) = writable().await;
    let gui = &fixture.feeds.gui;
    let id = gui.lock().unwrap().create("local", Source::Local, "{}");
    let path = format!("/profiles/{id}");
    let shown = api(port, &path).await.1;
    for body in [None, Some(value!({})), Some(value!({ "name": " new " }))] {
        assert_eq!(call(Method::POST, port, "/profiles", body).await, (201, shown.clone()));
    }
    assert_eq!(call(Method::POST, port, &format!("{path}/duplicate"), None).await, (201, shown.clone()));
    assert_eq!(call(Method::DELETE, port, &path, None).await, (204, Value::Null));
    for (changed, restart_requested) in [(false, false), (true, false), (true, true)] {
        gui.lock().unwrap().applied = Applied { changed, restart_requested };
        assert_eq!(call(Method::POST, port, &format!("{path}/select"), None).await, (200, value!({ "changed": changed, "restart_requested": restart_requested })));
        let mut edited = shown.clone();
        (edited["content_changed"], edited["restart_requested"]) = (value!(changed), value!(restart_requested));
        assert_eq!(call(Method::PATCH, port, &path, Some(value!({ "name": "new" }))).await, (200, edited));
    }
    let edit = || Asked::Edit(id, Edit { name: Some("new".into()), ..Edit::default() });
    let create = |name: &str| Asked::Create(name.into(), None);
    assert_eq!(
        gui.lock().unwrap().asked,
        [create(""), create(""), create(" new "), Asked::Duplicate(id), Asked::Remove(id), Asked::Select(id), edit(), Asked::Select(id), edit(), Asked::Select(id), edit()]
    );
}

#[tokio::test]
async fn requests_that_do_not_say_what_to_change_are_refused() {
    let (fixture, port) = writable().await;
    let id = fixture.feeds.gui.lock().unwrap().create("local", Source::Local, "{}");
    for body in [value!({ "name": 1 }), value!({ "url": "https://example.com" })] {
        refusal(400, "invalid_request", call(Method::POST, port, "/profiles", Some(body)).await);
    }
    for body in [None, Some(value!({})), Some(value!({ "name": null })), Some(value!({ "name": "a", "url": "b" }))] {
        refusal(400, "invalid_request", call(Method::PATCH, port, &format!("/profiles/{id}"), body).await);
    }
    for body in [
        None,
        Some(value!({})),
        Some(value!({ "settings": true })),
        Some(value!({ "profiles": true })),
        Some(value!({ "settings": false, "profiles": false })),
        Some(value!({ "settings": true, "profiles": null })),
        Some(value!({ "settings": true, "profiles": true, "path": "/tmp/a.zip" })),
    ] {
        refusal(400, "invalid_request", call(Method::POST, port, "/backups", body).await);
    }
    assert!(fixture.feeds.gui.lock().unwrap().asked.is_empty());
}

#[tokio::test]
async fn only_a_json_object_is_accepted_as_a_body() {
    let (fixture, port) = writable().await;
    let id = fixture.feeds.gui.lock().unwrap().create("local", Source::Local, "{}");
    let rename = format!("/profiles/{id}");
    for (method, path, object, array) in [
        (Method::POST, "/profiles", r#"{"name":"new"}"#, r#"["new"]"#),
        (Method::PATCH, rename.as_str(), r#"{"name":"new"}"#, r#"["new"]"#),
        (Method::POST, "/backups", r#"{"settings":true,"profiles":true}"#, "[true,false]"),
    ] {
        for body in [array, "[]", "null", "true", "1", "\"new\"", "{", " ", &format!("{object}{object}"), &format!("[{object}]")] {
            refusal(400, "invalid_request", send_as(Some("application/json"), method.clone(), port, path, body).await);
        }
        for content_type in [None, Some("text/plain"), Some("application/x-www-form-urlencoded")] {
            for body in [object, r#"{"url":"https://example.com"}"#, "{}", " "] {
                refusal(400, "invalid_request", send_as(content_type, method.clone(), port, path, body).await);
            }
        }
    }
    for (method, path) in [(Method::PATCH, rename.as_str()), (Method::POST, "/backups")] {
        for content_type in [None, Some("application/json")] {
            refusal(400, "invalid_request", send_as(content_type, method.clone(), port, path, "").await);
        }
    }
    assert!(fixture.feeds.gui.lock().unwrap().asked.is_empty());
}

#[tokio::test]
async fn a_profile_is_created_without_a_body_whatever_its_headers_say() {
    let (fixture, port) = writable().await;
    for content_type in [None, Some("application/json"), Some("text/plain")] {
        assert_eq!(send_as(content_type, Method::POST, port, "/profiles", "").await.0, 201);
    }
    let mut stream = connect(port).await;
    let chunked = "POST /api/v1/profiles HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer first\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n\r\n";
    stream.write_all(chunked.as_bytes()).await.unwrap();
    assert!(rest(&mut stream).await.starts_with("HTTP/1.1 201"));
    assert_eq!(fixture.feeds.gui.lock().unwrap().asked, [(); 4].map(|()| Asked::Create(String::new(), None)));
}

#[tokio::test]
async fn what_is_not_a_profile_id_is_not_found() {
    let (fixture, port, _core) = remote_profiles().await;
    for id in ["nothing", "..%2Fsettings"] {
        for (method, path, body) in [
            (Method::PATCH, format!("/profiles/{id}"), Some(value!({ "name": "new" }))),
            (Method::PUT, format!("/profiles/{id}/content"), Some(value!({}))),
            (Method::POST, format!("/profiles/{id}/duplicate"), None),
            (Method::POST, format!("/profiles/{id}/select"), None),
            (Method::POST, format!("/profiles/{id}/update"), None),
            (Method::DELETE, format!("/profiles/{id}"), None),
        ] {
            refusal(404, "not_found", call(method, port, &path, body).await);
        }
    }
    assert!(fixture.feeds.gui.lock().unwrap().asked.is_empty());
}

#[tokio::test]
async fn content_reaches_the_app_byte_for_byte_once_it_is_checked() {
    let Some(checking) = with_checks().await else { return };
    let (gui, port, id) = (&checking.fixture.feeds.gui, checking.port, ProfileId::random());
    checking.fixture.agent.apply(&full(port));
    for (changed, restart_requested) in [(false, false), (true, true)] {
        gui.lock().unwrap().applied = Applied { changed, restart_requested };
        assert_eq!(put(port, id, COMMENTED).await, (200, value!({ "changed": changed, "restart_requested": restart_requested })));
    }
    let largest = format!("{{}}{}", " ".repeat(helper_api::MAX_CONFIG_BYTES - 2));
    assert_eq!(put(port, id, largest.clone()).await.0, 200);

    for invalid in ["", "[]", "{", r#"{"outbounds": [{"type": "nothing"}]}"#] {
        refusal(422, "invalid_config", put(port, id, invalid).await);
    }
    refusal(400, "invalid_request", put(port, id, &b"\xff"[..]).await);
    refusal(413, "too_large", put(port, id, largest.clone() + " ").await);
    let saved = [COMMENTED, COMMENTED, &largest].map(|content| Asked::Save(id, content.into()));
    assert!(gui.lock().unwrap().asked == saved);
}

#[tokio::test]
async fn content_is_not_saved_by_a_core_that_is_absent_or_cannot_run() {
    let _starts_core = CORE_STARTS.read().await;
    let (_dir, broken) = shipped(|core| std::fs::write(core, "not an executable").unwrap());
    for (feeds, status, code) in [(Feeds::default(), 503, "unavailable"), (Feeds::shipped_with(broken), 500, "internal")] {
        let (fixture, port) = running_with(feeds).await;
        fixture.agent.apply(&full(port));
        let id = ProfileId::random();
        refusal(status, code, put(port, id, "{}").await);
        assert!(fixture.feeds.gui.lock().unwrap().asked.is_empty());
    }
}

#[tokio::test]
async fn a_backup_names_its_file_and_opens_again() {
    let (fixture, port) = writable().await;
    let gui = &fixture.feeds.gui;
    gui.lock().unwrap().create("local", Source::Local, COMMENTED);
    let mut paths = std::collections::HashSet::new();
    for (settings, profiles) in [(true, true), (true, false), (false, true)] {
        let (status, body) = call(Method::POST, port, "/backups", Some(value!({ "settings": settings, "profiles": profiles }))).await;
        let path = std::path::PathBuf::from(body["path"].as_str().unwrap());
        let size = std::fs::metadata(&path).unwrap().len();
        assert_eq!((status, &body), (201, &value!({ "path": path, "size_bytes": size, "settings": settings, "profiles": profiles })));
        let contents = Backup::open(&path, &gui.lock().unwrap().profiles).unwrap().contents();
        assert_eq!((contents.settings, contents.profiles), (settings, profiles));
        assert!(paths.insert(path));
    }
}

async fn remote_profiles() -> (Fixture, u16, tempfile::TempDir) {
    let (dir, bundled) = shipped(|_| ());
    let (fixture, port) = running_with(Feeds::shipped_with(bundled)).await;
    fixture.agent.apply(&full(port));
    (fixture, port, dir)
}

#[tokio::test]
async fn a_remote_profile_is_created_from_its_url_and_edited_field_by_field() {
    let (fixture, port, _core) = remote_profiles().await;
    let gui = &fixture.feeds.gui;
    let id = gui.lock().unwrap().create("sub", remote(), "{}");
    let path = format!("/profiles/{id}");
    let url = "https://example.com/a";
    for (sent, auto_update, interval_minutes) in [(value!({ "url": url }), true, 60), (value!({ "url": url, "auto_update": false, "interval_minutes": 1 }), false, 1)] {
        assert_eq!(call(Method::POST, port, "/profiles", Some(value!({ "name": "sub", "remote": sent }))).await, (201, api(port, &path).await.1));
        assert_eq!(gui.lock().unwrap().asked.pop(), Some(Asked::Create("sub".into(), Some(RemoteSettings { url: url.into(), auto_update, interval_minutes }))));
    }
    let none = Edit::default();
    for (body, edit) in [
        (value!({ "name": "new" }), Edit { name: Some("new".into()), ..none.clone() }),
        (value!({ "remote": { "auto_update": false } }), Edit { auto_update: Some(false), ..none.clone() }),
        (value!({ "remote": { "interval_minutes": 0 } }), Edit { interval_minutes: Some(0), ..none.clone() }),
        (value!({ "remote": { "url": " https://example.com/b " } }), Edit { url: Some("https://example.com/b".into()), ..none }),
    ] {
        assert_eq!(call(Method::PATCH, port, &path, Some(body)).await.0, 200);
        assert_eq!(gui.lock().unwrap().asked.pop(), Some(Asked::Edit(id, edit)));
    }

    gui.lock().unwrap().updates.finish(id, Some(&Error::new(ErrorKind::ServerStatus(404), "404 Not Found")), 7);
    gui.lock().unwrap().updates.start(id, ());
    let listed = api(port, &path).await.1;
    assert_eq!((&listed["remote"]["updating"], &listed["remote"]["error"], &listed["remote"]["failed_at_ms"]), (&value!(true), &value!("404 Not Found"), &value!(7)));
    assert_eq!(api(port, "/profiles").await.1["profiles"][1], listed);
}

#[tokio::test]
async fn malformed_remote_settings_are_refused_without_a_trace() {
    let (fixture, port, _core) = remote_profiles().await;
    let gui = &fixture.feeds.gui;
    let id = ProfileId::random();
    let url = "https://example.com/a";
    for remote in [
        value!(null),
        value!(url),
        value!([url]),
        value!([url, true, 60]),
        value!({ "url": null }),
        value!({ "url": 1 }),
        value!({ "url": url, "auto_update": null }),
        value!({ "url": url, "auto_update": "yes" }),
        value!({ "url": url, "interval_minutes": -1 }),
        value!({ "url": url, "interval_minutes": 1.5 }),
        value!({ "url": url, "interval_minutes": null }),
        value!({ "url": url, "user_agent": "x" }),
        value!({}),
    ] {
        let body = || Some(value!({ "remote": remote }));
        refusal(400, "invalid_request", call(Method::POST, port, "/profiles", body()).await);
        refusal(400, "invalid_request", call(Method::PATCH, port, &format!("/profiles/{id}"), body()).await);
    }
    refusal(400, "invalid_request", call(Method::POST, port, "/profiles", Some(value!({ "remote": { "auto_update": true } }))).await);
    refusal(400, "invalid_request", call(Method::POST, port, "/profiles", Some(value!({ "url": url }))).await);
    refusal(400, "invalid_request", call(Method::PATCH, port, &format!("/profiles/{id}"), Some(value!({ "name": "renamed", "remote": {} }))).await);
    assert!(gui.lock().unwrap().asked.is_empty());
}

#[tokio::test]
async fn an_update_answers_with_its_outcome() {
    let (fixture, port, _core) = remote_profiles().await;
    let (gui, id) = (&fixture.feeds.gui, ProfileId::random());
    for (applied, warning, expected) in [
        (Applied::default(), None, value!({ "changed": false, "restart_requested": false })),
        (Applied { changed: true, restart_requested: true }, None, value!({ "changed": true, "restart_requested": true })),
        (Applied { changed: true, restart_requested: false }, Some("not saved".to_owned()), value!({ "changed": true, "restart_requested": false, "warning": "not saved" })),
    ] {
        {
            let mut gui = gui.lock().unwrap();
            (gui.applied, gui.warning) = (applied, warning);
        }
        assert_eq!(call(Method::POST, port, &format!("/profiles/{id}/update"), None).await, (200, expected));
        assert_eq!(gui.lock().unwrap().asked.pop(), Some(Asked::Update(id)));
    }
}

#[tokio::test]
async fn a_refused_change_of_a_profile_names_why() {
    let (fixture, port, _core) = remote_profiles().await;
    let path = format!("/profiles/{}/update", ProfileId::random());
    for (kind, status, code) in [
        (ErrorKind::EmptyName, 400, "invalid_request"),
        (ErrorKind::InvalidUrl, 400, "invalid_request"),
        (ErrorKind::ProfileNotFound, 404, "not_found"),
        (ErrorKind::BuiltInProfile, 409, "conflict"),
        (ErrorKind::RemoteProfile, 409, "conflict"),
        (ErrorKind::LocalProfile, 409, "conflict"),
        (ErrorKind::ProfileInUse, 409, "conflict"),
        (ErrorKind::ProfileUpdating, 409, "conflict"),
        (ErrorKind::ProfileChanged, 409, "conflict"),
        (ErrorKind::Restoring, 409, "conflict"),
        (ErrorKind::TooLarge, 413, "too_large"),
        (ErrorKind::CheckFailed, 422, "invalid_config"),
        (ErrorKind::InvalidProfile, 422, "invalid_config"),
        (ErrorKind::DownloadFailed, 502, "download_failed"),
        (ErrorKind::DownloadTimeout, 502, "download_failed"),
        (ErrorKind::ServerStatus(404), 502, "download_failed"),
        (ErrorKind::CannotConnect { host: "example.com".into() }, 502, "download_failed"),
        (ErrorKind::CoreUnavailable, 503, "unavailable"),
        (ErrorKind::PermissionDenied, 500, "internal"),
    ] {
        fixture.feeds.gui.lock().unwrap().failure = Some(kind.into());
        refusal(status, code, call(Method::POST, port, &path, None).await);
    }
}

#[tokio::test]
async fn downloads_need_the_bundled_core() {
    let (fixture, port) = writable().await;
    let id = ProfileId::random();
    refusal(503, "unavailable", call(Method::POST, port, "/profiles", Some(value!({ "remote": { "url": "https://example.com/a" } }))).await);
    refusal(503, "unavailable", call(Method::POST, port, &format!("/profiles/{id}/update"), None).await);
    assert!(fixture.feeds.gui.lock().unwrap().asked.is_empty());
    assert_eq!(call(Method::PATCH, port, &format!("/profiles/{id}"), Some(value!({ "remote": { "auto_update": false } }))).await.0, 200);
}
