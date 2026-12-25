use helper_api::proto;
use serde_json::json as value;
use tokio::sync::{RwLockReadGuard, mpsc};

use super::runtime::{api, started, unavailable};
use super::*;
use crate::check::Checker;
use crate::core::Live;
use crate::diagnostics::Diagnosis;
use crate::installer::{Bundled, CORE, FILES};
use crate::profiles::{Checked, DEFAULT_CONFIG, DEFAULT_ID, Edit, Fetched, Profile, ProfileId, Profiles, Remote, Settings, Source};
use crate::remote::Updates;
use crate::subscription::SubscriptionInfo;

type State = (Vec<(Vec<u8>, std::path::PathBuf)>, Vec<Profile>, Settings);

pub(super) struct Gui {
    pub(super) dir: tempfile::TempDir,
    pub(super) profiles: Profiles,
    list: Vec<Profile>,
    pub(super) settings: Settings,
    pub(super) running: Option<ProfileId>,
    pub(super) gate: Arc<tokio::sync::Mutex<()>>,
    pub(super) updates: Updates,
    pub(super) outcome: Option<Result<Updated, Error>>,
    pub(super) asked: Vec<(ProfileId, Edit)>,
    pub(super) controlled: Vec<Option<Switches>>,
    pub(super) action: CoreAction,
    pub(super) diagnosis: Option<Live<Diagnosis>>,
}

impl Default for Gui {
    fn default() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(dir.path()).unwrap();
        Self { list: profiles.list(), dir, profiles, settings: Settings::default(), running: None, gate: Arc::default(), updates: Updates::default(), outcome: None, asked: Vec::new(), controlled: Vec::new(), action: CoreAction::None, diagnosis: None }
    }
}

impl Gui {
    pub(super) fn serve(gui: &Arc<Mutex<Self>>, checker: Checker) -> mpsc::UnboundedSender<Request> {
        let (requests, mut received) = mpsc::unbounded_channel::<Request>();
        let gui = Arc::clone(gui);
        tokio::spawn(async move {
            while let Some(request) = received.recv().await {
                match request {
                    Request::Read(read) => {
                        let gui = gui.lock().unwrap();
                        let listed = |profile: &_| Listed::new(profile, &gui.updates);
                        read(Library { list: &gui.list, listed: &listed, profiles: &gui.profiles, settings: &gui.settings });
                    }
                    Request::Save { id, content, reply } => {
                        let saved = match checker.clone().content(content).await {
                            Ok(content) => gui.lock().unwrap().save(id, &content),
                            Err(error) => Err(error),
                        };
                        let _ = reply.send(saved);
                    }
                    change => {
                        let gate = Arc::clone(&gui.lock().unwrap().gate);
                        let _open = gate.lock().await;
                        gui.lock().unwrap().answer(change);
                    }
                }
            }
        });
        requests
    }

    fn save(&mut self, id: ProfileId, content: &Checked) -> Result<Applied, Error> {
        let changed = self.change(|profiles| profiles.write(id, content))?;
        Ok(Applied { changed, restart_requested: changed && self.running == Some(id) })
    }

    fn answer(&mut self, request: Request) {
        let found = |gui: &Self, id| Listed::new(&gui.profiles.get(id).unwrap(), &gui.updates);
        let failure = self.outcome.clone().and_then(Result::err);
        match request {
            Request::Create { reply, .. } if failure.is_some() => drop(reply.send(Err(failure.unwrap()))),
            Request::Edit { reply, .. } if failure.is_some() => drop(reply.send(Err(failure.unwrap()))),
            Request::Create { name, remote, reply } => {
                let name = if name.is_empty() { "新配置" } else { &name };
                let source = remote.map_or(Source::Local, |remote| Source::Remote(Remote::new(remote.url, remote.auto_update, remote.interval_minutes, 1)));
                let created = self.change(|profiles| profiles.create(name, source, &checked(DEFAULT_CONFIG)));
                let _ = reply.send(created.map(|id| found(self, id)).map_err(Error::from));
            }
            Request::Edit { id, edit, reply } => {
                let fetched = Fetched { content: checked("{}"), subscription: None, at: 2 };
                let edited = self.change(|profiles| profiles.edit(id, &edit, Some(&fetched)));
                self.asked.push((id, edit));
                let applied = |changed| Applied { changed, restart_requested: changed && self.running == Some(id) };
                let _ = reply.send(edited.map(|changed| (found(self, id), applied(changed))).map_err(Error::from));
            }
            Request::Update { reply, .. } => drop(reply.send(self.outcome.clone().unwrap())),
            Request::Duplicate { id, reply } => {
                let copy = self.change(|profiles| profiles.duplicate(id));
                let _ = reply.send(copy.map(|id| found(self, id)).map_err(Error::from));
            }
            Request::Select { id, reply } => {
                let result = match self.profiles.get(id) {
                    Some(_) => {
                        let changed = self.settings.selected_profile_id.replace(id) != Some(id);
                        Ok(Applied { changed, restart_requested: changed && self.running.is_some() })
                    }
                    None => Err(ErrorKind::ProfileNotFound.into()),
                };
                let _ = reply.send(result);
            }
            Request::Remove { id, reply } => {
                let result = if self.running == Some(id) { Err(ErrorKind::ProfileInUse.into()) } else { self.change(|profiles| profiles.remove(id)).map_err(Error::from) };
                let _ = reply.send(result);
            }
            Request::EditSettings { edit, reply } => {
                let edited = match failure {
                    Some(error) => Err(error),
                    None => self.profiles.update_settings(&self.settings, |settings| edit.apply(settings)).map_err(Error::from),
                };
                let _ = reply.send(edited.map(|edited| {
                    let changed = edited.is_some();
                    self.settings = edited.unwrap_or_else(|| self.settings.clone());
                    Applied { changed, restart_requested: false }
                }));
            }
            Request::BackUp { contents, reply } => {
                let _ = reply.send(self.profiles.back_up_into(self.dir.path(), contents, "0", None));
            }
            Request::Switch { switches, reply } => self.control(Some(switches), failure, reply),
            Request::Restart { reply } => self.control(None, failure, reply),
            Request::Diagnose { reply } => drop(self.diagnosis.take().map(|diagnosis| reply.send(diagnosis))),
            Request::Read(_) | Request::Save { .. } => unreachable!(),
        }
    }

    fn control(&mut self, switches: Option<Switches>, failure: Option<Error>, reply: Reply<CoreAction>) {
        self.controlled.push(switches);
        let _ = reply.send(failure.map_or(Ok(self.action), Err));
    }

    pub(super) fn state(&self) -> State {
        let paths = [self.dir.path().to_owned(), self.dir.path().join("profiles")].into_iter().flat_map(|dir| std::fs::read_dir(dir).unwrap()).map(|entry| entry.unwrap().path());
        let mut files: Vec<_> = paths.filter(|path| path.is_file()).map(|path| (std::fs::read(&path).unwrap(), path)).collect();
        files.sort();
        (files, self.profiles.list(), self.settings.clone())
    }

    fn change<T>(&mut self, change: impl FnOnce(&mut Profiles) -> T) -> T {
        let result = change(&mut self.profiles);
        self.list = self.profiles.list();
        result
    }

    pub(super) fn create(&mut self, name: &str, source: Source, content: &str) -> ProfileId {
        self.change(|profiles| profiles.create(name, source, &checked(content)).unwrap())
    }
}

fn checked(content: &str) -> Checked {
    Checked::new(content.into()).unwrap()
}

pub(super) fn shipped(core: impl FnOnce(&std::path::Path)) -> (tempfile::TempDir, Bundled) {
    let dir = tempfile::tempdir().unwrap();
    for file in FILES {
        std::fs::write(dir.path().join(file), "").unwrap();
    }
    core(&dir.path().join(CORE));
    let bundled = Bundled::at(dir.path().to_owned()).unwrap();
    (dir, bundled)
}

pub(super) struct Checking {
    pub(super) fixture: Fixture,
    pub(super) port: u16,
    _core: tempfile::TempDir,
    _starts_core: RwLockReadGuard<'static, ()>,
}

pub(super) async fn with_checks() -> Option<Checking> {
    let path = std::env::var_os("SING_BOX_BIN")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box"));
    if !path.exists() {
        eprintln!("skipped: no sing-box binary at {}", path.display());
        return None;
    }
    let (core, bundled) = shipped(|to| {
        std::fs::copy(path, to).unwrap();
    });
    let (fixture, port) = running_with(Feeds::shipped_with(bundled)).await;
    {
        let overrides = &mut fixture.feeds.gui.lock().unwrap().settings.overrides;
        (overrides.proxy_port, overrides.api.port) = (free_port(), free_port());
    }
    Some(Checking { fixture, port, _core: core, _starts_core: CORE_STARTS.read().await })
}

async fn post(port: u16, query: &str, body: impl Into<reqwest::Body>) -> (u16, Value) {
    let response = client().post(format!("http://127.0.0.1:{port}/api/v1/config/check{query}")).bearer_auth("first").body(body).send().await.unwrap();
    (response.status().as_u16(), super::body(response).await)
}

impl Checking {
    async fn check(&self, query: &str, content: &str) -> Value {
        let (status, body) = post(self.port, query, content.to_owned()).await;
        assert_eq!(status, 200, "{body}");
        body
    }
}

pub(super) const COMMENTED: &str = "// 中文注释\n{\n\t\"outbounds\": [ { \"type\": \"direct\" } ] /* trailing */\r\n}\n\n";

#[tokio::test]
async fn profiles_follow_what_the_user_does_in_the_app() {
    let (fixture, port) = running().await;
    let gui = &fixture.feeds.gui;
    let listed = async || api(port, "/profiles").await.1;
    let builtin = value!({ "id": DEFAULT_ID, "name": "默认配置", "type": "builtin", "size_bytes": DEFAULT_CONFIG.len(), "modified_at_ms": null, "remote": null });
    assert_eq!(listed().await, value!({ "selected": DEFAULT_ID, "running": null, "profiles": [builtin] }));

    let local = gui.lock().unwrap().create("local", Source::Local, "{}");
    let mut subscription = Remote::new("https://user:pass@example.com/sub?token=secret", true, 0, 5);
    subscription.subscription = Some(SubscriptionInfo { upload: 1, download: 2, quota_bytes: 3, expire_time_ms: Some(4) });
    let remote = gui.lock().unwrap().create("remote", Source::Remote(subscription), "{}");
    gui.lock().unwrap().settings.selected_profile_id = Some(remote);
    fixture.feeds.status(proto::Status { profile_id: local.to_string(), ..started(7) });

    let body = listed().await;
    assert_eq!((&body["selected"], &body["running"]), (&value!(remote), &value!(local)));
    assert_eq!(body["profiles"].as_array().unwrap().iter().map(|p| p["type"].as_str().unwrap()).collect::<Vec<_>>(), ["builtin", "local", "remote"]);
    let (_, one) = api(port, &format!("/profiles/{remote}")).await;
    assert_eq!(one, body["profiles"][2]);
    assert_eq!((&one["name"], &one["size_bytes"]), (&value!("remote"), &value!(2)));
    assert!(one["modified_at_ms"].as_i64().is_some_and(|ms| ms > 0));
    assert_eq!(
        one["remote"],
        value!({
            "url": "https://user:pass@example.com/sub?token=secret", "auto_update": true, "interval_minutes": 60, "updated_at_ms": 5,
            "subscription": { "upload_bytes": 1, "download_bytes": 2, "quota_bytes": 3, "expires_at_ms": 4 },
            "updating": false, "error": null, "failed_at_ms": null,
        })
    );

    gui.lock().unwrap().change(|profiles| profiles.write(local, &checked("{ }")).unwrap());
    assert_eq!(listed().await["profiles"][1]["size_bytes"], 3);
    gui.lock().unwrap().change(|profiles| profiles.remove(remote).unwrap());
    let body = listed().await;
    assert_eq!((&body["selected"], body["profiles"].as_array().unwrap().len()), (&value!(DEFAULT_ID), 2));
}

#[tokio::test]
async fn content_is_returned_byte_for_byte() {
    let (fixture, port) = running().await;
    let id = {
        let mut gui = fixture.feeds.gui.lock().unwrap();
        let id = gui.create("local", Source::Local, "{}");
        std::fs::write(gui.profiles.content_path(id), COMMENTED).unwrap();
        id
    };
    for (id, expected) in [(id, COMMENTED), (DEFAULT_ID, DEFAULT_CONFIG)] {
        let response = send(Method::GET, port, &format!("/api/v1/profiles/{id}/content"), Some("first")).await;
        assert_eq!((response.status(), &response.headers()["content-type"]), (StatusCode::OK, &"text/plain; charset=utf-8".parse().unwrap()));
        assert_eq!(response.bytes().await.unwrap(), expected.as_bytes());
    }
}

#[tokio::test]
async fn an_absent_profile_is_not_found() {
    let (fixture, port) = running().await;
    for id in [ProfileId::random().to_string(), "nothing".into(), "..%2F..%2Fsettings".into()] {
        for path in [format!("/profiles/{id}"), format!("/profiles/{id}/content")] {
            let (status, body) = api(port, &path).await;
            assert_eq!((status, &body["error"]["code"]), (404, &value!("not_found")), "{path}");
        }
    }
    let gui = fixture.feeds.gui.lock().unwrap().dir.path().join("profiles");
    let id = fixture.feeds.gui.lock().unwrap().create("lost", Source::Local, "{}");
    std::fs::remove_file(gui.join(format!("{id}.json"))).unwrap();
    assert_eq!(api(port, &format!("/profiles/{id}/content")).await.0, 500);
}

fn run(profile_id: ProfileId, config_json: &str, runtime: Value) -> proto::RunningConfig {
    proto::RunningConfig { profile_id: profile_id.to_string(), config_json: config_json.into(), runtime_json: runtime.to_string(), invocation_id: 7 }
}

#[tokio::test]
async fn the_running_configuration_is_apart_from_the_file() {
    let (fixture, port) = running().await;
    for path in ["/config/source", "/config/runtime"] {
        unavailable(port, path, "the core is not running").await;
    }
    let id = fixture.feeds.gui.lock().unwrap().create("local", Source::Local, "{ }");
    *fixture.feeds.running_config.lock().unwrap() = Some(run(id, COMMENTED, value!({ "outbounds": [{ "type": "direct" }] })));

    let (_, source) = api(port, "/config/source").await;
    assert_eq!(source, value!({ "invocation_id": 7, "profile_id": id, "content": COMMENTED }));
    let (_, runtime) = api(port, "/config/runtime").await;
    assert_eq!(runtime, value!({ "invocation_id": 7, "profile_id": id, "config": { "outbounds": [{ "type": "direct" }] } }));
}

#[tokio::test]
async fn only_the_secret_of_the_overridden_api_service_is_left_out() {
    let (fixture, port) = running().await;
    let own = r#"{"services": [{"type": "ssm-api", "secret": "s0"}, {"type": "api", "tag": "a", "secret": "own"}, {"type": "api", "tag": "b", "secret": "s2"}]}"#;
    let runtime = value!({
        "inbounds": [{ "type": "trojan", "users": [{ "password": "p" }] }],
        "services": [
            { "type": "ssm-api", "secret": "s0" },
            { "type": "api", "tag": "a", "secret": "injected", "listen": "127.0.0.1" },
            { "type": "api", "tag": "b", "secret": "s2" },
        ],
        "experimental": { "clash_api": { "secret": "s3" } },
    });
    *fixture.feeds.running_config.lock().unwrap() = Some(run(DEFAULT_ID, own, runtime.clone()));
    let mut expected = runtime;
    expected["services"][1].as_object_mut().unwrap().remove("secret");
    assert_eq!(api(port, "/config/runtime").await.1["config"], expected);
    assert_eq!(api(port, "/config/source").await.1["content"], own);
}

#[tokio::test]
async fn settings_are_the_effective_ones_without_credentials() {
    let (fixture, port) = running().await;
    {
        let settings = &mut fixture.feeds.gui.lock().unwrap().settings;
        settings.tun = true;
        settings.overrides.api.secret = "api-secret".into();
        settings.overrides.api.port = 9191;
        settings.agent.key = Key("agent-key".into());
        settings.github_token = serde_json::from_value(value!("github-token")).unwrap();
    }
    let (_, settings) = api(port, "/settings").await;
    assert_eq!(
        settings,
        value!({
            "system_proxy": false, "tun": true, "auto_run": false,
            "overrides": {
                "proxy_port": 7890, "allow_lan": false,
                "api": { "port": 9191, "allow_lan": false, "allow_origin": [], "allow_private_network": false, "web_dashboard": false, "web_dashboard_url": "" },
                "tun": { "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"], "route_exclude_address": [], "exclude_apns": false, "strict_route": true, "dns_mode": null },
                "dns_query_log": {
                    "enabled": true, "memory_only": true, "memory_size": 1000, "retention_hours": 24, "max_size_mib": 64, "flush_interval_seconds": 30,
                },
            },
        })
    );
}

#[tokio::test]
async fn both_levels_of_access_read_the_same() {
    let (fixture, port) = running().await;
    let id = fixture.feeds.gui.lock().unwrap().create("local", Source::Local, COMMENTED);
    *fixture.feeds.running_config.lock().unwrap() = Some(run(id, "{}", value!({ "services": [{ "type": "api", "secret": "injected" }] })));
    let read = async || {
        let mut read = Vec::new();
        for path in ["/profiles".into(), format!("/profiles/{id}"), format!("/profiles/{id}/content"), "/config/source".into(), "/config/runtime".into(), "/settings".into(), "/system-proxy".into()] {
            let response = send(Method::GET, port, &format!("/api/v1{path}"), Some("first")).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            read.push(response.bytes().await.unwrap());
        }
        read
    };
    let read_only = read().await;
    fixture.agent.apply(&Preferences { access: Access::Full, ..preferences(port) });
    assert_eq!(body(send(Method::GET, port, "/api/v1/capabilities", Some("first")).await).await["access"], "full");
    assert_eq!(read().await, read_only);
}

#[tokio::test]
async fn the_source_can_fail_where_the_runtime_configuration_passes_and_the_reverse() {
    let Some(checking) = with_checks().await else { return };
    let bad_listen = r#"{"services": [{"type": "api", "listen": "nowhere", "listen_port": 9090}, {"type": "api", "tag": "second", "listen_port": 9091}]}"#;
    let body = checking.check("", bad_listen).await;
    assert_eq!((&body["source"]["valid"], &body["runtime"]), (&value!(false), &value!({ "valid": true, "error": null })), "{body}");
    assert!(body["source"]["error"].as_str().unwrap().contains("nowhere"), "{body}");

    let proxy_port = checking.fixture.feeds.gui.lock().unwrap().settings.overrides.proxy_port;
    let conflict = value!({ "inbounds": [{ "type": "socks", "listen_port": proxy_port }] }).to_string();
    let body = checking.check("", &conflict).await;
    let error = format!("the proxy port {proxy_port} is already used in the configuration");
    assert_eq!(body, value!({ "tun": false, "source": { "valid": true, "error": null }, "runtime": { "valid": false, "error": error } }));

    let second_api = r#"{"services": [{"type": "api"}, {"type": "api", "tag": "second", "listen": "nowhere"}]}"#;
    let body = checking.check("", second_api).await;
    assert_eq!((&body["source"]["valid"], &body["runtime"]["valid"]), (&value!(false), &value!(false)), "{body}");
}

#[tokio::test]
async fn only_the_asked_for_target_is_checked() {
    let Some(checking) = with_checks().await else { return };
    let valid = value!({ "valid": true, "error": null });
    assert_eq!(checking.check("?target=source", COMMENTED).await, value!({ "tun": false, "source": valid }));
    assert_eq!(checking.check("?target=runtime", COMMENTED).await, value!({ "tun": false, "runtime": valid }));
    assert_eq!(checking.check("?target=both", COMMENTED).await, value!({ "tun": false, "source": valid, "runtime": valid }));
    for content in ["", "[]", "{"] {
        let body = checking.check("", content).await;
        assert_eq!((&body["source"]["valid"], &body["runtime"]["valid"]), (&value!(false), &value!(false)), "{content}");
    }
}

#[tokio::test]
async fn tun_is_checked_as_switched_unless_asked_otherwise() {
    let Some(checking) = with_checks().await else { return };
    let gui = &checking.fixture.feeds.gui;
    gui.lock().unwrap().settings.overrides.tun.address = vec!["172.19.0.1/32".into()];
    let runtime = async |query: &str| {
        let body = checking.check(query, "{}").await;
        (body["tun"].as_bool().unwrap(), body["runtime"]["valid"].as_bool().unwrap())
    };
    assert_eq!(runtime("").await, (false, true));
    assert_eq!(runtime("?tun=true").await, (true, false));
    gui.lock().unwrap().settings.tun = true;
    assert_eq!(runtime("").await, (true, false));
    assert_eq!(runtime("?tun=false").await, (false, true));
}

#[tokio::test]
async fn ports_in_use_on_the_machine_do_not_matter() {
    let Some(checking) = with_checks().await else { return };
    let (proxy, api) = {
        let settings = &checking.fixture.feeds.gui.lock().unwrap().settings;
        (settings.overrides.proxy_port, settings.overrides.api.port)
    };
    let _held = [StdListener::bind((Ipv4Addr::LOCALHOST, proxy)).unwrap(), StdListener::bind((Ipv4Addr::LOCALHOST, api)).unwrap()];
    assert_eq!(checking.check("?target=runtime", "{}").await["runtime"]["valid"], true);
}

#[tokio::test]
async fn a_check_changes_neither_the_profiles_nor_the_settings() {
    let Some(checking) = with_checks().await else { return };
    let gui = &checking.fixture.feeds.gui;
    gui.lock().unwrap().create("local", Source::Local, "{}");
    let before = gui.lock().unwrap().state();
    checking.check("?tun=true", "{}").await;
    assert_eq!(gui.lock().unwrap().state(), before);
}

#[tokio::test]
async fn a_core_that_cannot_run_is_never_a_pass() {
    let (_fixture, port) = running().await;
    let (status, body) = post(port, "", "{}").await;
    assert_eq!((status, &body["error"]["code"]), (503, &value!("unavailable")));

    let _starts_core = CORE_STARTS.read().await;
    let (_dir, broken) = shipped(|core| std::fs::write(core, "not an executable").unwrap());
    let (_fixture, port) = running_with(Feeds::shipped_with(broken)).await;
    for target in ["source", "runtime", "both"] {
        let (status, body) = post(port, &format!("?target={target}"), "{}").await;
        assert_eq!((status, &body["error"]["code"]), (500, &value!("internal")), "{target}: {body}");
    }
}

#[tokio::test]
async fn a_malformed_check_is_refused() {
    let (_fixture, port) = running().await;
    for query in ["?target=all", "?tun=maybe"] {
        assert_eq!(post(port, query, "{}").await.0, 400, "{query}");
    }
    assert_eq!(post(port, "", &b"\xff"[..]).await.0, 400);
    assert_eq!(api(port, "/config/check").await.0, 405);
}

#[tokio::test]
async fn content_up_to_the_limit_is_checked_and_beyond_it_refused() {
    let Some(checking) = with_checks().await else { return };
    let largest = format!("{{}}{}", " ".repeat(helper_api::MAX_CONFIG_BYTES - 2));
    assert_eq!(checking.check("", &largest).await["runtime"]["valid"], true);

    let (status, body) = post(checking.port, "", largest + " ").await;
    assert_eq!((status, &body["error"]["code"]), (413, &value!("too_large")));
}
