use serde_json::json as value;

use super::config::{COMMENTED, shipped, with_checks};
use super::runtime::api;
use super::*;
use crate::profiles::backup::Backup;
use crate::profiles::{DEFAULT_CONFIG, DEFAULT_ID, Edit, ProfileId, Remote, Source};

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
    let absent = ProfileId::random();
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
            (Method::DELETE, format!("/profiles/{absent}"), None),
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
    assert!(gui.lock().unwrap().controlled.is_empty());
    assert_eq!(api(port, &format!("/profiles/{id}")).await.0, 200);
    refusal(503, "unavailable", call(Method::POST, port, "/config/check", Some(value!({}))).await);

    fixture.agent.apply(&full(port));
    let statuses: Vec<_> = changes().await.into_iter().map(|(status, _)| status).collect();
    assert_eq!(statuses, [201, 400, 200, 503, 201, 200, 503, 204, 404, 201, 200, 400, 200, 400, 200]);
    let after = gui.lock().unwrap().state();
    assert_ne!(after, before);

    fixture.agent.apply(&preferences(port));
    for answer in changes().await {
        refusal(403, "forbidden", answer);
    }
    assert_eq!(gui.lock().unwrap().state(), after);
}

#[tokio::test]
async fn one_open_connection_follows_each_change_of_access_and_key() {
    let (fixture, port) = writable().await;
    let mut stream = connect(port).await;
    let mut create = async |key: &str| {
        let created = exchange(&mut stream, "POST /api/v1/profiles", key, "{}").await.0;
        let read = exchange(&mut stream, "GET /api/v1/profiles", key, "").await;
        (created, read.0, read.1["profiles"].as_array().map(Vec::len))
    };
    assert_eq!(create("first").await, (201, 200, Some(2)));
    fixture.agent.apply(&preferences(port));
    assert_eq!(create("first").await, (403, 200, Some(2)));
    fixture.agent.apply(&full(port));
    assert_eq!(create("first").await, (201, 200, Some(3)));
    fixture.agent.apply(&Preferences { key: Key("second".into()), ..full(port) });
    assert_eq!(create("first").await, (401, 401, None));
    assert_eq!(create("second").await, (201, 200, Some(4)));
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
    assert_eq!(fixture.feeds.gui.lock().unwrap().profiles.list().len(), 2);
}

#[tokio::test]
async fn profiles_are_created_renamed_copied_and_removed() {
    let (_fixture, port) = writable().await;
    let shown = async |profile: &Value| api(port, &format!("/profiles/{}", profile["id"].as_str().unwrap())).await;
    let create = async |body| {
        let (status, created) = call(Method::POST, port, "/profiles", body).await;
        assert_eq!((status, shown(&created).await), (201, (200, created.clone())));
        created
    };
    let first = create(None).await;
    assert_eq!((&first["name"], &first["type"], &first["size_bytes"]), (&value!("新配置"), &value!("local"), &value!(DEFAULT_CONFIG.len())));
    assert_eq!(create(Some(value!({}))).await["name"], "新配置 2");
    let named = create(Some(value!({ "name": " 新配置 " }))).await;
    assert_eq!(named["name"], "新配置 3");

    let path = format!("/profiles/{}", named["id"].as_str().unwrap());
    let (status, renamed) = call(Method::PATCH, port, &path, Some(value!({ "name": "新配置" }))).await;
    assert_eq!((status, &renamed["name"], &renamed["id"]), (200, &value!("新配置 3"), &named["id"]));
    let (status, copy) = call(Method::POST, port, &format!("{path}/duplicate"), None).await;
    assert_eq!((status, &copy["name"], &copy["type"]), (201, &value!("新配置 3 副本"), &value!("local")));
    assert_eq!(call(Method::DELETE, port, &path, None).await, (204, Value::Null));
    refusal(404, "not_found", shown(&named).await);
    refusal(404, "not_found", call(Method::DELETE, port, &path, None).await);
}

#[tokio::test]
async fn requests_that_do_not_say_what_to_change_are_refused() {
    let (fixture, port) = writable().await;
    let id = fixture.feeds.gui.lock().unwrap().create("local", Source::Local, "{}");
    let before = fixture.feeds.gui.lock().unwrap().state();
    for body in [value!({ "name": 1 }), value!({ "url": "https://example.com" })] {
        refusal(400, "invalid_request", call(Method::POST, port, "/profiles", Some(body)).await);
    }
    for body in [None, Some(value!({})), Some(value!({ "name": null })), Some(value!({ "name": " " })), Some(value!({ "name": "\u{7}" })), Some(value!({ "name": "a", "url": "b" }))] {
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
    assert_eq!(fixture.feeds.gui.lock().unwrap().state(), before);
}

#[tokio::test]
async fn only_a_json_object_is_accepted_as_a_body() {
    let (fixture, port) = writable().await;
    let id = fixture.feeds.gui.lock().unwrap().create("local", Source::Local, "{}");
    let before = fixture.feeds.gui.lock().unwrap().state();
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
    assert_eq!(fixture.feeds.gui.lock().unwrap().state(), before);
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
    assert_eq!(fixture.feeds.gui.lock().unwrap().profiles.list().len(), 5);
}

#[tokio::test]
async fn each_kind_of_profile_allows_only_its_own_changes() {
    let Some(checking) = with_checks().await else { return };
    let (gui, port) = (&checking.fixture.feeds.gui, checking.port);
    checking.fixture.agent.apply(&full(port));
    let subscribed = gui.lock().unwrap().create("remote", remote(), "{}");
    let name = || Some(value!({ "name": "renamed" }));

    refusal(409, "conflict", call(Method::PATCH, port, &format!("/profiles/{DEFAULT_ID}"), name()).await);
    refusal(409, "conflict", call(Method::DELETE, port, &format!("/profiles/{DEFAULT_ID}"), None).await);
    refusal(409, "conflict", put(port, DEFAULT_ID, "{}").await);
    refusal(409, "conflict", put(port, subscribed, "{}").await);
    let (status, renamed) = call(Method::PATCH, port, &format!("/profiles/{subscribed}"), name()).await;
    assert_eq!((status, &renamed["name"], &renamed["remote"]["url"]), (200, &value!("renamed"), &value!("https://example.com/sub")));
    for id in [DEFAULT_ID, subscribed] {
        let (status, copy) = call(Method::POST, port, &format!("/profiles/{id}/duplicate"), None).await;
        assert_eq!((status, &copy["type"], &copy["remote"]), (201, &value!("local"), &Value::Null));
    }

    gui.lock().unwrap().running = Some(subscribed);
    refusal(409, "conflict", call(Method::DELETE, port, &format!("/profiles/{subscribed}"), None).await);

    for id in [ProfileId::random().to_string(), "nothing".into(), "..%2Fsettings".into()] {
        for (method, path, body) in [
            (Method::PATCH, format!("/profiles/{id}"), name()),
            (Method::PUT, format!("/profiles/{id}/content"), Some(value!({}))),
            (Method::POST, format!("/profiles/{id}/duplicate"), None),
            (Method::POST, format!("/profiles/{id}/select"), None),
            (Method::DELETE, format!("/profiles/{id}"), None),
        ] {
            refusal(404, "not_found", call(method, port, &path, body).await);
        }
    }
}

#[tokio::test]
async fn nothing_changes_while_a_backup_is_restored() {
    let (fixture, port) = writable().await;
    let id = fixture.feeds.gui.lock().unwrap().create("local", Source::Local, "{}");
    let before = fixture.feeds.gui.lock().unwrap().state();
    fixture.feeds.gui.lock().unwrap().profiles.begin_restore();
    for (method, path, body) in [
        (Method::POST, "/profiles".to_owned(), None),
        (Method::PATCH, format!("/profiles/{id}"), Some(value!({ "name": "new" }))),
        (Method::POST, format!("/profiles/{id}/duplicate"), None),
        (Method::DELETE, format!("/profiles/{id}"), None),
        (Method::POST, "/backups".to_owned(), Some(value!({ "settings": true, "profiles": true }))),
    ] {
        refusal(409, "conflict", call(method, port, &path, body).await);
    }
    assert_eq!(fixture.feeds.gui.lock().unwrap().state(), before);
}

#[tokio::test]
async fn content_is_saved_byte_for_byte_and_only_when_it_changes() {
    let Some(checking) = with_checks().await else { return };
    let (gui, port) = (&checking.fixture.feeds.gui, checking.port);
    checking.fixture.agent.apply(&full(port));
    let id = gui.lock().unwrap().create("local", Source::Local, "{}");
    let path = gui.lock().unwrap().profiles.content_path(id);
    assert_eq!(put(port, id, COMMENTED).await, (200, value!({ "changed": true, "restart_requested": false })));
    assert_eq!(std::fs::read(&path).unwrap(), COMMENTED.as_bytes());
    gui.lock().unwrap().running = Some(id);
    let written = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(put(port, id, COMMENTED).await, (200, value!({ "changed": false, "restart_requested": false })));
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), written);

    for invalid in ["", "[]", "{", r#"{"outbounds": [{"type": "nothing"}]}"#] {
        refusal(422, "invalid_config", put(port, id, invalid).await);
    }
    refusal(400, "invalid_request", put(port, id, &b"\xff"[..]).await);
    refusal(413, "too_large", put(port, id, format!("{{}}{}", " ".repeat(helper_api::MAX_CONFIG_BYTES - 1))).await);
    assert_eq!(std::fs::read(&path).unwrap(), COMMENTED.as_bytes());

    let largest = format!("{{}}{}", " ".repeat(helper_api::MAX_CONFIG_BYTES - 2));
    assert_eq!(put(port, id, largest).await, (200, value!({ "changed": true, "restart_requested": true })));
}

#[tokio::test]
async fn content_is_not_saved_by_a_core_that_is_absent_or_cannot_run() {
    let _starts_core = CORE_STARTS.read().await;
    let (_dir, broken) = shipped(|core| std::fs::write(core, "not an executable").unwrap());
    for (feeds, status, code) in [(Feeds::default(), 503, "unavailable"), (Feeds::shipped_with(broken), 500, "internal")] {
        let (fixture, port) = running_with(feeds).await;
        fixture.agent.apply(&full(port));
        let id = fixture.feeds.gui.lock().unwrap().create("local", Source::Local, COMMENTED);
        let before = fixture.feeds.gui.lock().unwrap().state();
        refusal(status, code, put(port, id, "{}").await);
        assert_eq!(fixture.feeds.gui.lock().unwrap().state(), before);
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
    let created = async |remote: Value| call(Method::POST, port, "/profiles", Some(value!({ "name": "sub", "remote": remote }))).await;
    let (status, one) = created(value!({ "url": "https://example.com/a" })).await;
    let shown = value!({
        "url": "https://example.com/a", "auto_update": true, "interval_minutes": 60, "updated_at_ms": 1,
        "subscription": null, "updating": false, "error": null, "failed_at_ms": null,
    });
    assert_eq!((status, &one["type"], &one["remote"]), (201, &value!("remote"), &shown));
    let (_, two) = created(value!({ "url": "https://example.com/a", "auto_update": false, "interval_minutes": 1 })).await;
    assert_eq!((&two["name"], &two["remote"]["auto_update"], &two["remote"]["interval_minutes"]), (&value!("sub 2"), &value!(false), &value!(15)));

    let id: ProfileId = one["id"].as_str().unwrap().parse().unwrap();
    let path = format!("/profiles/{id}");
    let edit = async |body: Value| {
        let (status, body) = call(Method::PATCH, port, &path, Some(body)).await;
        assert_eq!(status, 200, "{body}");
        body
    };
    let renamed = edit(value!({ "name": "new" })).await;
    assert_eq!((&renamed["name"], &renamed["content_changed"], &renamed["restart_requested"], &renamed["remote"]), (&value!("new"), &value!(false), &value!(false), &shown));
    assert_eq!(edit(value!({ "remote": { "auto_update": false } })).await["remote"]["auto_update"], false);
    assert_eq!(edit(value!({ "remote": { "interval_minutes": 0 } })).await["remote"]["interval_minutes"], 60);
    gui.lock().unwrap().running = Some(id);
    let moved = edit(value!({ "remote": { "url": " https://example.com/b " } })).await;
    assert_eq!((&moved["name"], &moved["remote"]["url"], &moved["content_changed"], &moved["restart_requested"]), (&value!("new"), &value!("https://example.com/b"), &value!(true), &value!(true)));
    let none = Edit::default();
    let expected = [
        Edit { name: Some("new".into()), ..none.clone() },
        Edit { auto_update: Some(false), ..none.clone() },
        Edit { interval_minutes: Some(0), ..none.clone() },
        Edit { url: Some("https://example.com/b".into()), ..none },
    ];
    assert_eq!(gui.lock().unwrap().asked, expected.map(|edit| (id, edit)));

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
    let (local, subscribed) = {
        let mut gui = gui.lock().unwrap();
        (gui.create("local", Source::Local, "{}"), gui.create("remote", remote(), "{}"))
    };
    let before = gui.lock().unwrap().state();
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
        refusal(400, "invalid_request", call(Method::PATCH, port, &format!("/profiles/{subscribed}"), body()).await);
    }
    refusal(400, "invalid_request", call(Method::POST, port, "/profiles", Some(value!({ "remote": { "auto_update": true } }))).await);
    refusal(400, "invalid_request", call(Method::POST, port, "/profiles", Some(value!({ "url": url }))).await);
    for id in [local, DEFAULT_ID] {
        refusal(409, "conflict", call(Method::PATCH, port, &format!("/profiles/{id}"), Some(value!({ "name": "a", "remote": { "auto_update": true } }))).await);
    }
    for id in [local, subscribed, DEFAULT_ID] {
        refusal(400, "invalid_request", call(Method::PATCH, port, &format!("/profiles/{id}"), Some(value!({ "name": "renamed", "remote": {} }))).await);
    }
    assert_eq!(gui.lock().unwrap().state(), before);
}

#[tokio::test]
async fn an_update_answers_with_its_outcome() {
    let (fixture, port, _core) = remote_profiles().await;
    let gui = &fixture.feeds.gui;
    let id = gui.lock().unwrap().create("remote", remote(), "{}");
    let update = format!("/profiles/{id}/update");
    for (applied, warning, expected) in [
        (Applied::default(), None, value!({ "changed": false, "restart_requested": false })),
        (Applied { changed: true, restart_requested: true }, None, value!({ "changed": true, "restart_requested": true })),
        (Applied { changed: true, restart_requested: false }, Some("not saved".to_owned()), value!({ "changed": true, "restart_requested": false, "warning": "not saved" })),
    ] {
        gui.lock().unwrap().outcome = Some(Ok(Updated { applied, warning }));
        assert_eq!(call(Method::POST, port, &update, None).await, (200, expected));
    }
    for (kind, status, code) in [
        (ErrorKind::InvalidUrl, 400, "invalid_request"),
        (ErrorKind::ProfileNotFound, 404, "not_found"),
        (ErrorKind::ProfileUpdating, 409, "conflict"),
        (ErrorKind::ProfileChanged, 409, "conflict"),
        (ErrorKind::LocalProfile, 409, "conflict"),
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
        gui.lock().unwrap().outcome = Some(Err(kind.into()));
        refusal(status, code, call(Method::POST, port, &update, None).await);
        refusal(status, code, call(Method::PATCH, port, &format!("/profiles/{id}"), Some(value!({ "remote": { "url": "https://example.com/b" } }))).await);
        refusal(status, code, call(Method::POST, port, "/profiles", Some(value!({ "remote": { "url": "https://example.com/b" } }))).await);
    }
}

#[tokio::test]
async fn downloads_need_the_bundled_core() {
    let (fixture, port) = writable().await;
    let id = fixture.feeds.gui.lock().unwrap().create("remote", remote(), "{}");
    let before = fixture.feeds.gui.lock().unwrap().state();
    refusal(503, "unavailable", call(Method::POST, port, "/profiles", Some(value!({ "remote": { "url": "https://example.com/a" } }))).await);
    refusal(503, "unavailable", call(Method::POST, port, &format!("/profiles/{id}/update"), None).await);
    assert_eq!(fixture.feeds.gui.lock().unwrap().state(), before);
    assert_eq!(call(Method::PATCH, port, &format!("/profiles/{id}"), Some(value!({ "remote": { "auto_update": false } }))).await.0, 200);
}
