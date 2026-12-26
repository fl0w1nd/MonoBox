use std::io::{Read, Write};
use std::sync::mpsc;

use app_state::agent::{Listed, Reply, Request};
use app_state::core::Snapshot;
use gpui_kit::TestAppContext;
use gpui_kit::component::WindowExt;
use gpui_kit::test::TestWindowExt;

use super::*;
use crate::view::profile_dialogs;
use crate::view::test_ui::Ui;

const OLD: &str = r#"{"outbounds":[]}"#;
const NEW: &str = r#"{"log":{}}"#;
const NOTHING: Applied = Applied { changed: false, restart_requested: false };
const REPLACED: Applied = Applied { changed: true, restart_requested: false };
const RESTARTED: Applied = Applied { changed: true, restart_requested: true };

struct Asked {
    path: String,
    stream: std::net::TcpStream,
}

impl Asked {
    fn answer(mut self, status: &str, headers: &str, body: &str) {
        let length = if headers.contains("content-length") { String::new() } else { format!("content-length: {}\r\n", body.len()) };
        let response = format!("HTTP/1.1 {status}\r\n{headers}{length}connection: close\r\n\r\n{body}");
        let _ = self.stream.write_all(response.as_bytes());
    }
}

struct Subscriptions {
    ui: Ui,
    address: String,
    asked: mpsc::Receiver<Asked>,
    _downloads: tokio::runtime::Runtime,
}

impl Subscriptions {
    async fn open(cx: &mut TestAppContext) -> Self {
        let ui = Ui::open(cx).await;
        let downloads = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        ui.fixture.model.update(cx, |m, _| m.downloader = remote::Downloader::new(downloads.handle()));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (tx, asked) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let path = String::from_utf8_lossy(&request[..read]).split(' ').nth(1).unwrap_or_default().to_owned();
                if tx.send(Asked { path, stream }).is_err() {
                    return;
                }
            }
        });
        Self { ui, address, asked, _downloads: downloads }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.address)
    }

    fn asked(&self, path: &str, cx: &mut TestAppContext) -> Asked {
        cx.run_until_parked();
        let asked = self.asked.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(asked.path, path);
        asked
    }

    fn nothing_asked(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        assert!(self.asked.recv_timeout(Duration::from_millis(100)).is_err());
    }

    fn add(&self, cx: &mut TestAppContext) -> ProfileId {
        self.ui.fixture.model.update(cx, |m, cx| {
            let source = Source::Remote(Remote::new(self.url("/a"), false, 60, 1));
            let id = m.profiles.create("订阅", source, &Checked::new(OLD.into()).unwrap()).unwrap();
            m.reload(cx);
            id
        })
    }

    fn run(&self, id: ProfileId, cx: &mut TestAppContext) {
        self.ui.run_core(Snapshot::default(), cx);
        self.ui.fixture.model.update(cx, |m, cx| {
            m.switch_profile(id, cx);
            assert!(m.update_settings(|s| s.system_proxy = true, cx));
        });
    }

    fn send<T>(&self, request: impl FnOnce(Reply<T>) -> Request, cx: &mut TestAppContext) -> oneshot::Receiver<Result<T, Error>> {
        let (reply, answer) = oneshot::channel();
        self.ui.fixture.model.update(cx, |m, cx| m.answer_agent(request(reply), cx));
        answer
    }

    fn update(&self, id: ProfileId, cx: &mut TestAppContext) -> oneshot::Receiver<Result<Updated, Error>> {
        self.send(|reply| Request::Update { id, reply }, cx)
    }

    fn edit(&self, id: ProfileId, edit: Edit, cx: &mut TestAppContext) -> Task<Result<Applied, Error>> {
        self.ui.fixture.model.update(cx, |m, cx| m.edit(id, edit, cx))
    }

    fn move_to(&self, id: ProfileId, path: &str, cx: &mut TestAppContext) -> Task<Result<Applied, Error>> {
        self.edit(id, Edit { url: Some(self.url(path)), ..Edit::default() }, cx)
    }

    fn open_editor(&self, id: ProfileId, cx: &mut TestAppContext) {
        let model = self.ui.fixture.model.clone();
        self.ui.act(cx, |window, cx| profile_dialogs::open_edit(model, id, window, cx));
        assert!(self.ui.has_dialog(cx));
    }

    fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        self.ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
    }

    fn retype(&self, text: &str, cx: &mut TestAppContext) {
        self.ui.press("secondary-a", cx);
        self.ui.input(text, cx);
    }

    fn editor_closes(&self, cx: &mut TestAppContext) {
        for _ in 0..500 {
            cx.run_until_parked();
            if !self.ui.act(cx, |window, cx| window.has_active_dialog(cx)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the editor stays open");
    }

    async fn edit_as_agent(&self, id: ProfileId, edit: Edit, cx: &mut TestAppContext) {
        self.send(|reply| Request::Edit { id, edit, reply }, cx).await.unwrap().unwrap();
    }

    fn fields(&self, id: ProfileId) -> (String, String, bool, u32) {
        let profile = self.stored(id).0;
        let remote = profile.remote().unwrap();
        (profile.name.clone(), remote.url.clone(), remote.auto_update, remote.interval())
    }

    fn listed(&self, id: ProfileId, cx: &TestAppContext) -> Listed {
        self.ui.fixture.model.read_with(cx, |m, _| Listed::new(m.profile(id).unwrap(), &m.updates))
    }

    fn remote(&self, id: ProfileId, cx: &TestAppContext) -> Remote {
        self.listed(id, cx).profile.remote().unwrap().clone()
    }

    fn stored(&self, id: ProfileId) -> (Profile, String) {
        let library = self.ui.fixture.library();
        (library.get(id).unwrap(), library.read(id).unwrap())
    }

    fn message(&self, cx: &TestAppContext) -> Option<String> {
        self.ui.fixture.model.read_with(cx, |m, _| m.message.as_ref().map(|message| message.text.to_string()))
    }
}

#[gpui_kit::test]
async fn an_update_restarts_the_core_only_for_new_content(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    subscriptions.run(id, cx);
    let used = "subscription-userinfo: upload=1; download=2; total=9\r\n";

    let updated = subscriptions.update(id, cx);
    assert!(subscriptions.listed(id, cx).updating);
    subscriptions.asked("/a", cx).answer("200 OK", used, OLD);
    assert_eq!(updated.await.unwrap().unwrap(), Updated { applied: NOTHING, warning: None });
    let remote = subscriptions.remote(id, cx);
    assert!(remote.last_updated > 1 && remote.subscription.is_some());
    assert_eq!(subscriptions.stored(id).0.remote(), Some(&remote));

    let updated = subscriptions.update(id, cx);
    subscriptions.asked("/a", cx).answer("200 OK", "", NEW);
    assert_eq!(updated.await.unwrap().unwrap(), Updated { applied: RESTARTED, warning: None });
    assert_eq!((subscriptions.stored(id).1.as_str(), subscriptions.remote(id, cx).subscription), (NEW, None));
    assert_eq!((subscriptions.listed(id, cx).updating, subscriptions.message(cx)), (false, None));
}

#[gpui_kit::test]
async fn a_failed_update_keeps_the_profile_and_is_recorded(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    let before = subscriptions.stored(id);
    for (status, headers, body, kind) in [
        ("404 Not Found", "", "", ErrorKind::ServerStatus(404)),
        ("200 OK", "", "{", ErrorKind::InvalidProfile),
        ("200 OK", "", "[]", ErrorKind::NotAProfile),
        ("200 OK", "content-length: 16777217\r\n", "", ErrorKind::TooLarge),
        ("302 Found", "location: ftp://127.0.0.1/\r\n", "", ErrorKind::DownloadFailed),
    ] {
        let updated = subscriptions.update(id, cx);
        subscriptions.asked("/a", cx).answer(status, headers, body);
        let error = updated.await.unwrap().unwrap_err();
        assert_eq!(error.kind(), &kind);
        let listed = subscriptions.listed(id, cx);
        assert_eq!((listed.updating, listed.failure.unwrap().error), (false, error));
    }
    assert_eq!((subscriptions.stored(id), subscriptions.message(cx)), (before, None));

    let scheduled = subscriptions.ui.fixture.model.update(cx, |m, cx| m.start_update(id, cx)).unwrap();
    subscriptions.asked("/a", cx).answer("500 Internal Server Error", "", "");
    assert!(scheduled.await.unwrap().is_err());
    assert_eq!(subscriptions.message(cx), None);
}

#[gpui_kit::test]
async fn a_profile_is_updated_once_at_a_time(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    let model = subscriptions.ui.fixture.model.clone();
    model.update(cx, |m, cx| m.update_remote(id, cx));
    assert_eq!(subscriptions.update(id, cx).await.unwrap().unwrap_err().kind(), &ErrorKind::ProfileUpdating);
    subscriptions.asked("/a", cx).answer("200 OK", "", OLD);

    while subscriptions.listed(id, cx).updating {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    let updated = subscriptions.update(id, cx);
    model.update(cx, |m, cx| {
        assert_eq!(m.start_update(id, cx).unwrap_err().kind(), &ErrorKind::ProfileUpdating);
        m.update_remote(id, cx);
        m.update_all(cx);
    });
    let asked = subscriptions.asked("/a", cx);
    subscriptions.nothing_asked(cx);
    asked.answer("200 OK", "", NEW);
    assert_eq!(updated.await.unwrap().unwrap().applied, REPLACED);

    let local = subscriptions.ui.fixture.profile;
    for (id, kind) in [(local, ErrorKind::LocalProfile), (DEFAULT_ID, ErrorKind::LocalProfile), (ProfileId::random(), ErrorKind::ProfileNotFound)] {
        assert_eq!(subscriptions.update(id, cx).await.unwrap().unwrap_err().kind(), &kind);
    }
    assert_eq!(subscriptions.message(cx), None);
}

#[gpui_kit::test]
async fn an_update_in_flight_never_reaches_a_moved_removed_or_restored_profile(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let model = subscriptions.ui.fixture.model.clone();
    let id = subscriptions.add(cx);
    let updated = subscriptions.update(id, cx);
    let late = subscriptions.asked("/a", cx);
    let moved = subscriptions.move_to(id, "/b", cx);
    subscriptions.asked("/b", cx).answer("200 OK", "", NEW);
    assert_eq!(moved.await.unwrap(), REPLACED);
    assert_eq!(updated.await.unwrap().unwrap_err().kind(), &ErrorKind::ProfileChanged);
    late.answer("200 OK", "", r#"{"dns":{}}"#);
    cx.run_until_parked();
    assert_eq!((subscriptions.stored(id).1.as_str(), subscriptions.remote(id, cx).url), (NEW, subscriptions.url("/b")));
    assert!(!subscriptions.listed(id, cx).updating);

    let updated = subscriptions.update(id, cx);
    let late = subscriptions.asked("/b", cx);
    model.update(cx, |m, cx| m.remove(id, cx)).unwrap();
    assert_eq!(updated.await.unwrap().unwrap_err().kind(), &ErrorKind::ProfileChanged);
    late.answer("200 OK", "", OLD);
    cx.run_until_parked();
    assert!(!subscriptions.ui.fixture.library().content_path(id).exists());

    let id = subscriptions.add(cx);
    let updated = subscriptions.update(id, cx);
    let late = subscriptions.asked("/a", cx);
    let before = subscriptions.stored(id);
    model.update(cx, |m, _| {
        m.updates = Default::default();
        m.profiles.begin_restore();
    });
    assert_eq!(updated.await.unwrap().unwrap_err().kind(), &ErrorKind::ProfileChanged);
    assert_eq!(subscriptions.update(id, cx).await.unwrap().unwrap_err().kind(), &ErrorKind::Restoring);
    late.answer("200 OK", "", NEW);
    subscriptions.nothing_asked(cx);
    assert_eq!(subscriptions.stored(id), before);
}

#[gpui_kit::test]
async fn a_change_of_url_keeps_what_was_edited_during_its_download(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    let moved = subscriptions.move_to(id, "/b", cx);
    let asked = subscriptions.asked("/b", cx);
    let named = Edit { name: Some("新名称".into()), interval_minutes: Some(5), ..Edit::default() };
    assert_eq!(subscriptions.edit(id, named, cx).await.unwrap(), NOTHING);
    asked.answer("200 OK", "", OLD);
    assert_eq!(moved.await.unwrap(), NOTHING);
    let (profile, content) = subscriptions.stored(id);
    let remote = profile.remote().unwrap();
    assert_eq!((profile.name.as_str(), remote.url.clone(), remote.interval(), remote.auto_update), ("新名称", subscriptions.url("/b"), 15, false));
    assert!(remote.last_updated > 1 && content == OLD);
}

#[gpui_kit::test]
async fn the_editor_keeps_what_the_agent_changed_during_its_download(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    subscriptions.open_editor(id, cx);
    subscriptions.ui.press("tab", cx);
    subscriptions.retype(&subscriptions.url("/b"), cx);
    subscriptions.click("profile-save", cx);
    let asked = subscriptions.asked("/b", cx);
    let edit = Edit { name: Some("新名称".into()), url: None, auto_update: Some(true), interval_minutes: Some(120) };
    subscriptions.edit_as_agent(id, edit, cx).await;
    asked.answer("200 OK", "", NEW);
    subscriptions.editor_closes(cx);
    assert_eq!(subscriptions.fields(id), ("新名称".into(), subscriptions.url("/b"), true, 120));
    assert_eq!(subscriptions.stored(id).1, NEW);
}

#[gpui_kit::test]
async fn the_editor_saves_only_what_was_changed_in_it(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    let (a, b) = (subscriptions.url("/a"), subscriptions.url("/b"));

    subscriptions.open_editor(id, cx);
    let moved = subscriptions.move_to(id, "/b", cx);
    subscriptions.asked("/b", cx).answer("200 OK", "", NEW);
    moved.await.unwrap();
    subscriptions.edit_as_agent(id, Edit { interval_minutes: Some(120), ..Edit::default() }, cx).await;
    subscriptions.retype("名称", cx);
    subscriptions.click("profile-save", cx);
    subscriptions.editor_closes(cx);
    assert_eq!(subscriptions.fields(id), ("名称".into(), b.clone(), false, 120));

    subscriptions.open_editor(id, cx);
    subscriptions.edit_as_agent(id, Edit { name: Some("新名称".into()), ..Edit::default() }, cx).await;
    subscriptions.click("auto-update", cx);
    subscriptions.click("profile-save", cx);
    subscriptions.editor_closes(cx);
    assert_eq!(subscriptions.fields(id), ("新名称".into(), b, true, 120));
    subscriptions.nothing_asked(cx);

    subscriptions.open_editor(id, cx);
    subscriptions.retype("两者", cx);
    subscriptions.ui.press("tab", cx);
    subscriptions.retype(&a, cx);
    subscriptions.click("profile-save", cx);
    let asked = subscriptions.asked("/a", cx);
    subscriptions.edit_as_agent(id, Edit { name: Some("覆盖".into()), auto_update: Some(false), ..Edit::default() }, cx).await;
    asked.answer("200 OK", "", OLD);
    subscriptions.editor_closes(cx);
    assert_eq!(subscriptions.fields(id), ("两者".into(), a, false, 120));
}

#[gpui_kit::test]
async fn the_first_of_two_changes_of_url_wins(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    let slow = subscriptions.edit(id, Edit { name: Some("慢".into()), url: Some(subscriptions.url("/slow")), ..Edit::default() }, cx);
    let late = subscriptions.asked("/slow", cx);
    let fast = subscriptions.move_to(id, "/fast", cx);
    subscriptions.asked("/fast", cx).answer("200 OK", "", NEW);
    assert_eq!(fast.await.unwrap(), REPLACED);
    late.answer("200 OK", "", r#"{"dns":{}}"#);
    assert_eq!(slow.await.unwrap_err().kind(), &ErrorKind::ProfileChanged);
    let (profile, content) = subscriptions.stored(id);
    assert_eq!((profile.name.as_str(), profile.remote().unwrap().url.clone(), content.as_str()), ("订阅", subscriptions.url("/fast"), NEW));

    let removed = subscriptions.move_to(id, "/gone", cx);
    let late = subscriptions.asked("/gone", cx);
    subscriptions.ui.fixture.model.update(cx, |m, cx| m.remove(id, cx)).unwrap();
    late.answer("200 OK", "", OLD);
    assert_eq!(removed.await.unwrap_err().kind(), &ErrorKind::ProfileNotFound);
}

#[gpui_kit::test]
async fn a_change_of_url_that_fails_changes_nothing(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    let before = (subscriptions.stored(id), subscriptions.listed(id, cx));
    let edit = |url: String| Edit { name: Some("新名称".into()), url: Some(url), auto_update: Some(true), interval_minutes: Some(30) };
    for (status, body) in [("404 Not Found", ""), ("200 OK", "<html>")] {
        let edited = subscriptions.edit(id, edit(subscriptions.url("/b")), cx);
        subscriptions.asked("/b", cx).answer(status, "", body);
        assert!(edited.await.is_err());
        assert_eq!((subscriptions.stored(id), subscriptions.listed(id, cx)), before);
    }
    assert_eq!(subscriptions.edit(id, edit("ftp://x".into()), cx).await.unwrap_err().kind(), &ErrorKind::InvalidUrl);

    let blocked = subscriptions.ui.fixture.library().settings_path().with_file_name("profiles.json.tmp");
    std::fs::create_dir(&blocked).unwrap();
    let edited = subscriptions.edit(id, edit(subscriptions.url("/b")), cx);
    subscriptions.asked("/b", cx).answer("200 OK", "", NEW);
    assert!(edited.await.is_err());
    std::fs::remove_dir(&blocked).unwrap();
    let ((profile, content), listed) = (subscriptions.stored(id), subscriptions.listed(id, cx));
    assert_eq!((content.as_str(), profile.source, listed.profile.name), (OLD, before.0.0.source, "订阅".into()));
}

#[gpui_kit::test]
async fn only_new_content_at_a_new_url_restarts_the_core(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    subscriptions.run(id, cx);
    let kept = Edit { name: Some("改名".into()), url: Some(subscriptions.url("/a")), auto_update: Some(true), interval_minutes: Some(30) };
    let (listed, applied) = subscriptions.send(|reply| Request::Edit { id, edit: kept, reply }, cx).await.unwrap().unwrap();
    assert_eq!((applied, listed.profile.name.as_str(), listed.profile.remote().unwrap().last_updated), (NOTHING, "改名", 1));
    subscriptions.nothing_asked(cx);
    let moved = Edit { url: Some(subscriptions.url("/b")), ..Edit::default() };
    let refused = subscriptions.send(|reply| Request::Edit { id, edit: moved, reply }, cx).await.unwrap().unwrap_err();
    assert_eq!(refused.kind(), &ErrorKind::CoreUnavailable);
    subscriptions.nothing_asked(cx);

    let written = std::fs::metadata(subscriptions.ui.fixture.library().content_path(id)).unwrap().modified().unwrap();
    let moved = subscriptions.move_to(id, "/b", cx);
    subscriptions.asked("/b", cx).answer("200 OK", "", OLD);
    assert_eq!(moved.await.unwrap(), NOTHING);
    assert_eq!(std::fs::metadata(subscriptions.ui.fixture.library().content_path(id)).unwrap().modified().unwrap(), written);
    let moved = subscriptions.move_to(id, "/c", cx);
    subscriptions.asked("/c", cx).answer("200 OK", "", NEW);
    assert_eq!(moved.await.unwrap(), RESTARTED);
}

#[gpui_kit::test]
async fn an_update_whose_time_cannot_be_saved_is_done_with_a_warning(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let id = subscriptions.add(cx);
    let blocked = subscriptions.ui.fixture.library().settings_path().with_file_name("profiles.json.tmp");
    std::fs::create_dir(&blocked).unwrap();
    let updated = subscriptions.update(id, cx);
    subscriptions.asked("/a", cx).answer("200 OK", "", NEW);
    let updated = updated.await.unwrap().unwrap();
    assert_eq!((updated.applied, updated.warning.is_some()), (REPLACED, true));
    assert_eq!(subscriptions.stored(id).1, NEW);
}

#[gpui_kit::test]
async fn a_remote_profile_is_created_after_its_download(cx: &mut TestAppContext) {
    let subscriptions = Subscriptions::open(cx).await;
    let count = |cx: &TestAppContext| subscriptions.ui.fixture.model.read_with(cx, |m, _| m.list.len());
    let create = |name: &str, cx: &mut TestAppContext| {
        let remote = Some(RemoteSettings { url: subscriptions.url("/a"), auto_update: true, interval_minutes: 0 });
        subscriptions.send(|reply| Request::Create { name: name.into(), remote, reply }, cx)
    };
    let before = count(cx);
    for (name, headers, expected) in [("", "profile-title: 机场\r\n", "机场"), ("", "", "127.0.0.1"), ("机场", "", "机场 2")] {
        let created = create(name, cx);
        subscriptions.asked("/a", cx).answer("200 OK", headers, NEW);
        let listed = created.await.unwrap().unwrap();
        assert_eq!((listed.profile.name.as_str(), listed.profile.remote().unwrap().interval(), listed.updating, listed.failure), (expected, 60, false, None));
        assert_eq!(subscriptions.stored(listed.profile.id).1, NEW);
    }
    assert_eq!(count(cx), before + 3);
    for (status, body) in [("503 Service Unavailable", ""), ("200 OK", "{")] {
        let created = create("失败", cx);
        subscriptions.asked("/a", cx).answer(status, "", body);
        assert!(created.await.unwrap().is_err());
    }
    assert_eq!((count(cx), subscriptions.message(cx)), (before + 3, None));
}

fn message_of(ui: &Ui, cx: &TestAppContext) -> Option<(String, Option<String>)> {
    ui.fixture.model.read_with(cx, |m, _| m.message.as_ref().map(|message| (message.text.to_string(), message.error.as_ref().and_then(|error| error.detail().map(str::to_owned)))))
}

#[gpui_kit::test]
async fn files_that_cannot_be_imported_are_all_named_in_one_message(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str, content: &str| {
        let path = folder.path().join(name);
        std::fs::write(&path, content).unwrap();
        path
    };
    let (good, broken, list) = (file("good.json", NEW), file("broken.json", "{"), file("list.json", "[]"));
    let missing = folder.path().join("missing.json");
    let import = |paths: Vec<PathBuf>, cx: &mut TestAppContext| {
        ui.fixture.model.update(cx, |m, cx| m.import_paths(paths, cx));
        (0..20).for_each(|_| ui.fixture.poll(cx));
    };
    let count = |cx: &mut TestAppContext| ui.fixture.model.read_with(cx, |m, _| m.list.len());
    let before = count(cx);

    import(vec![broken.clone()], cx);
    assert_eq!(message_of(&ui, cx).unwrap().0, "导入 broken.json 失败");

    import(vec![broken, good.clone(), list, missing], cx);
    let (title, detail) = message_of(&ui, cx).unwrap();
    assert_eq!((title.as_str(), detail.as_deref()), ("导入 3 个文件失败", Some("broken.json：无效的配置\nlist.json：无效的配置\nmissing.json：文件不存在")));
    assert_eq!(count(cx), before + 1);

    import(vec![good], cx);
    assert_eq!(message_of(&ui, cx), None);
}

#[gpui_kit::test]
async fn a_profile_whose_file_is_gone_is_reported_instead_of_exported(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    let id = ui.fixture.profile;
    let path = ui.fixture.library().content_path(id);
    let model = ui.fixture.model.clone();

    std::fs::remove_file(&path).unwrap();
    model.update(cx, |m, cx| m.export(id, cx));
    assert_eq!(message_of(&ui, cx).unwrap().0, "读取配置失败");
    assert!(!cx.did_prompt_for_new_path());
}

#[gpui_kit::test]
async fn a_failed_export_is_reported_until_it_is_tried_again(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    let folder = tempfile::tempdir().unwrap();
    let export = |to: PathBuf, cx: &mut TestAppContext| {
        ui.fixture.model.update(cx, |m, cx| m.export(ui.fixture.profile, cx));
        cx.simulate_new_path_selection(|_| Some(to));
        cx.run_until_parked();
    };
    export(folder.path().join("gone").join("saved.json"), cx);
    assert_eq!(message_of(&ui, cx).unwrap().0, "导出配置失败");
    let saved = folder.path().join("saved.json");
    export(saved.clone(), cx);
    assert_eq!((message_of(&ui, cx), saved.exists()), (None, true));
}
