use std::net::Ipv4Addr;

use app_state::agent::{self, Key, Library, Listed, MissingKey, Preferences, Request, SettingsEdit, Switches};
use app_state::diagnostics::Diagnosis;
use app_state::helper::CoreAction;
use app_state::paths::InterfaceAddress;
use app_state::profiles::{Applied, Overrides, ProfileId};
use app_state::{Error, ErrorKind};
use gpui_kit::{Context, Task};
use helper_api::proto::CoreState;
use tokio::sync::mpsc::UnboundedReceiver;

use super::helper::FailedOperation;
use super::{Model, NewKind, NewProfile};

impl Model {
    pub fn agent_on(&self) -> bool {
        self.agent.is_on()
    }

    pub fn set_agent_on(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on {
            self.agent.stop();
        } else {
            self.message = None;
            self.fill_empty_secrets(cx);
            if let (Err(MissingKey), Some(error)) = (self.agent.start(self.settings.agent.clone()), self.settings_error.clone()) {
                self.fail(START_AGENT, error);
            }
        }
        cx.notify();
    }

    pub fn set_agent_preferences(&mut self, change: impl FnOnce(&mut Preferences), cx: &mut Context<Self>) -> bool {
        self.update_settings(|s| change(&mut s.agent), cx)
    }

    pub fn reset_agent_key(&mut self, cx: &mut Context<Self>) {
        self.set_agent_preferences(|agent| agent.key = Key::random(), cx);
    }

    pub fn agent_addresses(&self) -> Vec<InterfaceAddress> {
        let mut addresses = vec![InterfaceAddress { name: "本机".into(), ip: Ipv4Addr::LOCALHOST }];
        if self.settings.agent.allow_lan {
            addresses.extend(self.lan_addresses());
        }
        addresses
    }

    pub fn agent_url(&self, address: &InterfaceAddress) -> String {
        agent::url(address.ip, self.settings.agent.port)
    }

    fn listed_for_agent(&self, id: ProfileId) -> Result<Listed, Error> {
        self.listed(id).map(|profile| Listed::new(profile, &self.updates))
    }

    fn edit_settings(&mut self, edit: &SettingsEdit, cx: &mut Context<Self>) -> Result<Applied, Error> {
        let mut edited = self.settings.clone();
        edit.apply(&mut edited);
        if self.is_starting_or_running() {
            let saved = &self.settings.overrides;
            let allow_lan = if self.core_state() == Some(CoreState::Running) { edited.overrides.allow_lan } else { saved.allow_lan };
            if edited.overrides != (Overrides { allow_lan, ..saved.clone() }) {
                return Err(ErrorKind::CoreRunning.into());
            }
        }
        self.save_settings(edited, cx)
    }

    fn ensure_controllable(&self) -> Result<(), Error> {
        if self.profiles.is_restoring() {
            return Err(ErrorKind::Restoring.into());
        }
        if self.connected() { Ok(()) } else { Err(ErrorKind::HelperNotConnected.into()) }
    }

    fn switch_core(&mut self, Switches { system_proxy, tun }: Switches, cx: &mut Context<Self>) -> Result<(CoreAction, Task<Result<(), FailedOperation>>), Error> {
        self.ensure_controllable()?;
        self.apply_switches((system_proxy, tun), "切换开关", cx).map_err(|(_, error)| error)
    }

    fn restart_running_core(&self) -> Result<impl Future<Output = Result<(), Error>> + 'static, Error> {
        self.ensure_controllable()?;
        if self.core_state() != Some(CoreState::Running) || !self.switched_on() {
            return Err(ErrorKind::CoreNotRunning.into());
        }
        self.request_start()
    }

    pub(crate) fn answer_agent(&mut self, request: Request, cx: &mut Context<Self>) {
        match request {
            Request::Diagnose { reply } => drop(reply.send(self.check_network(Diagnosis::default()))),
            Request::Read(read) => {
                let listed = |profile: &_| Listed::new(profile, &self.updates);
                read(Library { list: &self.list, listed: &listed, profiles: &self.profiles, settings: &self.settings });
            }
            Request::Create { name, remote, reply } => {
                let created = self.create(NewProfile { name, kind: remote.map_or(NewKind::Default, NewKind::Remote) }, cx);
                cx.spawn(async move |this, cx| {
                    let created = created.await;
                    this.update(cx, |m, _| drop(reply.send(created.and_then(|id| m.listed_for_agent(id))))).ok();
                })
                .detach();
            }
            Request::Edit { id, edit, reply } => {
                if self.replaced_url(id, &edit).is_some() && !self.checker.has_core() {
                    let _ = reply.send(Err(Error::new(ErrorKind::CoreUnavailable, "the bundled core is not available")));
                    return;
                }
                let edited = self.edit(id, edit, cx);
                cx.spawn(async move |this, cx| {
                    let edited = edited.await;
                    this.update(cx, |m, _| drop(reply.send(edited.and_then(|applied| Ok((m.listed_for_agent(id)?, applied)))))).ok();
                })
                .detach();
            }
            Request::Update { id, reply } => match self.start_update(id, cx) {
                Ok(updated) => cx
                    .spawn(async move |_, _| {
                        let cancelled = || Error::new(ErrorKind::ProfileChanged, "the update was cancelled because the profile was changed or removed, or a backup is being restored");
                        drop(reply.send(updated.await.unwrap_or_else(|_| Err(cancelled()))));
                    })
                    .detach(),
                Err(error) => drop(reply.send(Err(error))),
            },
            Request::Save { id, content, reply } => {
                let saved = self.save_content(id, content, cx);
                cx.spawn(async move |_, _| drop(reply.send(saved.await))).detach();
            }
            Request::Duplicate { id, reply } => drop(reply.send(self.duplicate(id, cx).and_then(|copy| self.listed_for_agent(copy)))),
            Request::Select { id, reply } => drop(reply.send(self.select_profile(id, cx))),
            Request::Remove { id, reply } => drop(reply.send(self.remove(id, cx))),
            Request::EditSettings { edit, reply } => drop(reply.send(self.edit_settings(&edit, cx))),
            Request::BackUp { contents, reply } => {
                let saved = self.back_up_to_downloads(contents, cx);
                cx.spawn(async move |_, _| drop(reply.send(saved.await))).detach();
            }
            Request::Switch { .. } | Request::Restart { .. } if self.quitting && !self.profiles.is_restoring() => {}
            Request::Switch { switches, reply } => match self.switch_core(switches, cx) {
                Ok((action, applied)) => cx.spawn(async move |_, _| drop(reply.send(applied.await.map(|()| action).map_err(|(_, error)| error)))).detach(),
                Err(error) => drop(reply.send(Err(error))),
            },
            Request::Restart { reply } => match self.restart_running_core() {
                Ok(call) => cx.spawn(async move |_, _| drop(reply.send(call.await.map(|()| CoreAction::Restart)))).detach(),
                Err(error) => drop(reply.send(Err(error))),
            },
        }
    }
}

pub(super) fn serve(mut requests: UnboundedReceiver<Request>, cx: &mut Context<Model>) {
    cx.spawn(async move |this, cx| {
        while let Some(request) = requests.recv().await {
            if this.update(cx, |m, cx| m.answer_agent(request, cx)).is_err() {
                return;
            }
        }
    })
    .detach();
}

pub(super) const START_AGENT: &str = "开启 Agent 服务";

#[cfg(test)]
mod core_control;
#[cfg(test)]
mod tests {
    use std::time::Duration;

    use app_state::ErrorKind;
    use app_state::agent::Reply;
    use app_state::core::Snapshot;
    use app_state::helper::Connection;
    use app_state::profiles::{Checked, DEFAULT_CONFIG, DEFAULT_ID, Edit, Profile, ProfileId, Remote, Source};
    use gpui_kit::TestAppContext;
    use serde_json::json;
    use tokio::sync::oneshot;

    use super::*;
    use crate::view::test_ui::Ui;

    const COMMENTED: &str = "// 中文注释\r\n{\r\n\t\"log\": {} /* kept */\r\n}\r\n";
    const CHANGED_ONLY: Applied = Applied { changed: true, restart_requested: false };
    const RESTARTED: Applied = Applied { changed: true, restart_requested: true };

    fn send<T>(ui: &Ui, request: impl FnOnce(Reply<T>) -> Request, cx: &mut TestAppContext) -> oneshot::Receiver<Result<T, app_state::Error>> {
        let (reply, answer) = oneshot::channel();
        ui.fixture.model.update(cx, |m, cx| m.answer_agent(request(reply), cx));
        answer
    }

    async fn ask<T>(ui: &Ui, request: impl FnOnce(Reply<T>) -> Request, cx: &mut TestAppContext) -> Result<T, app_state::Error> {
        send(ui, request, cx).await.unwrap()
    }

    async fn create(ui: &Ui, name: &str, cx: &mut TestAppContext) -> Profile {
        ask(ui, |reply| Request::Create { name: name.into(), remote: None, reply }, cx).await.unwrap().profile
    }

    async fn rename(ui: &Ui, id: ProfileId, name: &str, cx: &mut TestAppContext) -> Profile {
        let edit = Edit { name: Some(name.into()), ..Edit::default() };
        let (listed, applied) = ask(ui, |reply| Request::Edit { id, edit, reply }, cx).await.unwrap();
        assert_eq!(applied, Applied::default());
        listed.profile
    }

    async fn select(ui: &Ui, id: ProfileId, cx: &mut TestAppContext) -> Result<Applied, app_state::Error> {
        ask(ui, |reply| Request::Select { id, reply }, cx).await
    }

    async fn save(ui: &Ui, id: ProfileId, content: &str, cx: &mut TestAppContext) -> Result<Applied, app_state::Error> {
        ask(ui, |reply| Request::Save { id, content: content.into(), reply }, cx).await
    }

    fn run(ui: &Ui, cx: &mut TestAppContext) {
        ui.run_core(Snapshot::default(), cx);
        ui.fixture.model.update(cx, |m, cx| assert!(m.update_settings(|s| s.system_proxy = true, cx)));
    }

    fn quiet(ui: &Ui, cx: &TestAppContext) -> bool {
        ui.fixture.model.read_with(cx, |m, _| m.message.is_none())
    }

    #[gpui_kit::test]
    async fn a_diagnosis_starts_afresh_and_checks_the_proxy_only_of_a_settled_core(cx: &mut TestAppContext) {
        use helper_api::proto::{CoreState, Overrides, Status};
        let ui = Ui::open(cx).await;
        let old_core_serves = |state: CoreState| Connection::Connected {
            status: Box::new(Status { state: state.into(), overrides: Some(Overrides { proxy_port: 7890, ..Default::default() }), ..Default::default() }),
        };
        for (connection, state, port) in [
            (old_core_serves(CoreState::Running), Some(CoreState::Running), Some(7890)),
            (old_core_serves(CoreState::CheckingConfig), Some(CoreState::CheckingConfig), None),
            (Connection::Unreachable("gone".into()), None, None),
        ] {
            let (reply, mut started) = oneshot::channel();
            ui.fixture.model.update(cx, |m, cx| {
                m.connection = connection;
                m.answer_agent(Request::Diagnose { reply }, cx);
                let diagnosed = m.diagnosed_state();
                assert_eq!((diagnosed.core.map(|core| core.state), diagnosed.proxy_port), (state, port));
            });
            assert!(started.try_recv().unwrap().get().checking);
        }
        assert!(quiet(&ui, cx));
    }

    #[gpui_kit::test]
    async fn the_app_lists_what_the_agent_changes(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let created = create(&ui, "", cx).await;
        assert_eq!((created.name.as_str(), ui.fixture.library().read(created.id).unwrap().as_str()), ("新配置", DEFAULT_CONFIG));
        let copy = ask(&ui, |reply| Request::Duplicate { id: created.id, reply }, cx).await.unwrap().profile;
        let renamed = rename(&ui, copy.id, "新配置", cx).await;
        assert_eq!((copy.name.as_str(), renamed.name.as_str()), ("新配置 副本", "新配置 2"));
        ask(&ui, |reply| Request::Remove { id: created.id, reply }, cx).await.unwrap();
        ui.fixture.model.read_with(cx, |m, _| {
            assert_eq!(m.list.iter().map(|profile| profile.name.as_str()).collect::<Vec<_>>(), ["默认配置", "配置", "新配置 2"]);
            assert_eq!(m.list, ui.fixture.library().list());
            assert_eq!(m.selected_profile_id(), DEFAULT_ID);
        });
        assert!(quiet(&ui, cx));
    }

    #[gpui_kit::test]
    async fn only_another_selection_restarts_a_running_core(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let id = ui.fixture.profile;
        assert_eq!(select(&ui, DEFAULT_ID, cx).await.unwrap(), Applied::default());
        assert_eq!(select(&ui, id, cx).await.unwrap(), CHANGED_ONLY);
        run(&ui, cx);
        assert_eq!(select(&ui, id, cx).await.unwrap(), Applied::default());
        assert_eq!(select(&ui, DEFAULT_ID, cx).await.unwrap(), RESTARTED);
        assert_eq!(select(&ui, DEFAULT_ID, cx).await.unwrap(), Applied::default());
        assert_eq!(ui.fixture.stored().selected_profile_id, Some(DEFAULT_ID));
        assert_eq!(select(&ui, ProfileId::random(), cx).await.unwrap_err().kind(), &ErrorKind::ProfileNotFound);

        ui.fixture.model.update(cx, |m, _| m.connection = Connection::Unreachable("gone".into()));
        assert_eq!(select(&ui, id, cx).await.unwrap(), CHANGED_ONLY);
        assert!(quiet(&ui, cx));
    }

    #[gpui_kit::test]
    async fn only_changed_content_of_the_selected_profile_restarts_a_running_core(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let (selected, other) = (ui.fixture.profile, create(&ui, "另一个", cx).await.id);
        select(&ui, selected, cx).await.unwrap();
        assert_eq!(save(&ui, selected, "{}", cx).await.unwrap(), CHANGED_ONLY);
        run(&ui, cx);
        assert_eq!(save(&ui, other, COMMENTED, cx).await.unwrap(), CHANGED_ONLY);
        assert_eq!(save(&ui, selected, COMMENTED, cx).await.unwrap(), RESTARTED);
        assert_eq!(save(&ui, selected, COMMENTED, cx).await.unwrap(), Applied::default());
        assert_eq!(save(&ui, selected, "{", cx).await.unwrap_err().kind(), &ErrorKind::InvalidProfile);
        assert_eq!(ui.fixture.library().read(selected).unwrap(), COMMENTED);
        assert!(quiet(&ui, cx));
    }

    #[gpui_kit::test]
    async fn content_that_cannot_be_changed_is_refused_before_it_is_checked(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let remote = ui.fixture.model.update(cx, |m, cx| {
            let source = Source::Remote(Remote::new("https://example.com/sub", false, 60, 1));
            let id = m.profiles.create("订阅", source, &Checked::new("{}".into()).unwrap()).unwrap();
            m.reload(cx);
            id
        });
        for (id, kind) in [(remote, ErrorKind::RemoteProfile), (DEFAULT_ID, ErrorKind::BuiltInProfile), (ProfileId::random(), ErrorKind::ProfileNotFound)] {
            assert_eq!(save(&ui, id, "{", cx).await.unwrap_err().kind(), &kind);
        }
        let renamed = rename(&ui, remote, "改名", cx).await;
        assert_eq!((renamed.name.as_str(), renamed.remote().unwrap().url.as_str()), ("改名", "https://example.com/sub"));
    }

    #[gpui_kit::test]
    async fn a_save_is_finished_without_its_client_but_not_into_a_removed_profile(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let id = ui.fixture.profile;
        drop(send(&ui, |reply| Request::Save { id, content: COMMENTED.into(), reply }, cx));
        for _ in 0..500 {
            cx.run_until_parked();
            if ui.fixture.library().read(id).unwrap() == COMMENTED {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(ui.fixture.library().read(id).unwrap(), COMMENTED);

        let saving = send(&ui, |reply| Request::Save { id, content: "{}".into(), reply }, cx);
        ui.fixture.model.update(cx, |m, cx| m.remove(id, cx)).unwrap();
        assert_eq!(saving.await.unwrap().unwrap_err().kind(), &ErrorKind::ProfileNotFound);
        assert!(!ui.fixture.library().content_path(id).exists());
    }

    #[gpui_kit::test]
    async fn a_profile_in_use_is_not_removed(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let id = ui.fixture.profile;
        select(&ui, id, cx).await.unwrap();
        run(&ui, cx);
        assert_eq!(ask(&ui, |reply| Request::Remove { id, reply }, cx).await.unwrap_err().kind(), &ErrorKind::ProfileInUse);
        assert!(ui.fixture.library().get(id).is_some() && quiet(&ui, cx));

        ui.fixture.model.update(cx, |m, _| m.connection = Connection::Unreachable("gone".into()));
        ask(&ui, |reply| Request::Remove { id, reply }, cx).await.unwrap();
        ui.fixture.model.read_with(cx, |m, _| assert_eq!(m.selected_profile_id(), DEFAULT_ID));
    }

    #[gpui_kit::test]
    async fn settings_that_cannot_be_saved_keep_the_selection(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let id = ui.fixture.profile;
        let blocked = ui.fixture.library().settings_path().with_extension("json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        assert!(select(&ui, id, cx).await.is_err());
        std::fs::remove_dir(&blocked).unwrap();
        ui.fixture.model.update(cx, |m, _| m.settings_error = Some(ErrorKind::MalformedSettings.into()));
        assert_eq!(select(&ui, id, cx).await.unwrap_err().kind(), &ErrorKind::MalformedSettings);
        ui.fixture.model.read_with(cx, |m, _| assert_eq!(m.selected_profile_id(), DEFAULT_ID));
        assert!(quiet(&ui, cx));

        ui.fixture.model.update(cx, |m, cx| m.switch_profile(id, cx));
        assert!(!quiet(&ui, cx));
    }

    fn edit(value: serde_json::Value) -> SettingsEdit {
        serde_json::from_value(value).unwrap()
    }

    async fn edit_settings(ui: &Ui, value: serde_json::Value, cx: &mut TestAppContext) -> Result<Applied, app_state::Error> {
        ask(ui, |reply| Request::EditSettings { edit: edit(value), reply }, cx).await
    }

    fn at(ui: &Ui, state: CoreState, cx: &mut TestAppContext) {
        let status = Box::new(helper_api::proto::Status { state: state.into(), ..Default::default() });
        ui.fixture.model.update(cx, |m, _| {
            m.connection = Connection::Connected { status };
            (m.settings.system_proxy, m.settings.tun) = (true, false);
        });
    }

    fn network() -> Vec<serde_json::Value> {
        vec![
            json!({ "proxy_port": 1080 }),
            json!({ "api": { "port": 1090 } }),
            json!({ "api": { "allow_lan": true } }),
            json!({ "api": { "allow_origin": ["*"] } }),
            json!({ "api": { "allow_private_network": true } }),
            json!({ "api": { "web_dashboard": true } }),
            json!({ "api": { "web_dashboard_url": "https://example.com/ui.zip" } }),
            json!({ "tun": { "address": ["10.0.0.1/30"] } }),
            json!({ "tun": { "route_exclude_address": ["10.0.0.0/8"] } }),
            json!({ "tun": { "exclude_apns": true } }),
            json!({ "tun": { "strict_route": false } }),
            json!({ "tun": { "dns_mode": "native" } }),
            json!({ "dns_query_log": { "enabled": false } }),
            json!({ "dns_query_log": { "memory_size": 500 } }),
        ]
    }

    #[gpui_kit::test]
    async fn a_starting_or_running_core_locks_the_network_settings(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let before = ui.fixture.stored();
        let mut locked: Vec<_> = [CoreState::CheckingConfig, CoreState::Starting, CoreState::Replacing].map(|state| (state, json!({ "allow_lan": true }))).into();
        for state in [CoreState::CheckingConfig, CoreState::Starting, CoreState::Running, CoreState::Replacing] {
            locked.extend(network().into_iter().map(|overrides| (state, overrides)));
        }
        for (state, overrides) in locked {
            at(&ui, state, cx);
            for body in [json!({ "overrides": overrides }), json!({ "auto_run": true, "overrides": overrides })] {
                assert_eq!(edit_settings(&ui, body, cx).await.unwrap_err().kind(), &ErrorKind::CoreRunning, "{state:?} {overrides}");
            }
        }
        assert_eq!(ui.fixture.stored(), before);
        assert!(quiet(&ui, cx));
    }

    #[gpui_kit::test]
    async fn an_unchanged_network_setting_is_not_refused(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let same = json!({ "proxy_port": 7890, "allow_lan": false, "api": { "port": 9090, "allow_origin": [] }, "tun": { "strict_route": true, "dns_mode": null } });
        let mut on = false;
        for state in [CoreState::CheckingConfig, CoreState::Starting, CoreState::Running, CoreState::Replacing] {
            at(&ui, state, cx);
            assert_eq!(edit_settings(&ui, json!({ "overrides": same }), cx).await.unwrap(), Applied::default());
            on = !on;
            assert_eq!(edit_settings(&ui, json!({ "auto_run": on, "overrides": same }), cx).await.unwrap(), CHANGED_ONLY);
            assert_eq!((ui.fixture.stored().auto_run, ui.fixture.stored().overrides.proxy_port), (on, 0));
        }
    }

    #[gpui_kit::test]
    async fn a_running_core_takes_the_lan_access_of_the_proxy(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        at(&ui, CoreState::Running, cx);
        let mut mixed = json!({ "allow_lan": true, "proxy_port": 1080 });
        assert_eq!(edit_settings(&ui, json!({ "overrides": mixed }), cx).await.unwrap_err().kind(), &ErrorKind::CoreRunning);
        assert!(!ui.fixture.stored().overrides.allow_lan);
        mixed["proxy_port"] = json!(7890);
        assert_eq!(edit_settings(&ui, json!({ "auto_run": true, "overrides": mixed }), cx).await.unwrap(), RESTARTED);
        let stored = ui.fixture.stored();
        assert_eq!((stored.auto_run, stored.overrides.allow_lan, stored.overrides.proxy_port), (true, true, 0));
        assert_eq!(edit_settings(&ui, json!({ "auto_run": true, "overrides": mixed }), cx).await.unwrap(), Applied::default());
        assert_eq!(edit_settings(&ui, json!({ "auto_run": false }), cx).await.unwrap(), CHANGED_ONLY);
    }

    #[gpui_kit::test]
    async fn network_settings_are_saved_while_no_core_runs(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        for (state, port) in [(CoreState::Stopped, 1081), (CoreState::Stopping, 1082), (CoreState::Failed, 1083)] {
            at(&ui, state, cx);
            ui.fixture.model.update(cx, |m, _| m.settings.system_proxy = false);
            assert_eq!(edit_settings(&ui, json!({ "overrides": { "proxy_port": port } }), cx).await.unwrap(), CHANGED_ONLY);
            assert_eq!(ui.fixture.stored().overrides.proxy_port, port);
        }
        ui.fixture.model.update(cx, |m, _| {
            m.connection = Connection::Unreachable("gone".into());
            m.settings.system_proxy = true;
        });
        for overrides in network() {
            assert_eq!(edit_settings(&ui, json!({ "overrides": overrides }), cx).await.unwrap(), CHANGED_ONLY, "{overrides}");
        }
        ui.fixture.model.read_with(cx, |m, _| assert_eq!(m.settings, ui.fixture.stored()));
    }

    #[gpui_kit::test]
    async fn an_unchanged_setting_is_not_saved(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let path = ui.fixture.library().settings_path();
        std::fs::remove_file(&path).unwrap();
        let same = json!({ "auto_run": false, "overrides": { "allow_lan": false } });
        assert_eq!(edit_settings(&ui, same, cx).await.unwrap(), Applied::default());
        ui.fixture.model.update(cx, |m, cx| assert!(!m.update_settings(|s| s.auto_run = false, cx)));
        assert!(!path.exists());
    }

    #[gpui_kit::test]
    async fn settings_that_cannot_be_saved_stay_as_they_were(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let before = ui.fixture.stored();
        let blocked = ui.fixture.library().settings_path().with_extension("json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        let body = json!({ "auto_run": true, "overrides": { "proxy_port": 1080 } });
        assert!(edit_settings(&ui, body.clone(), cx).await.is_err());
        std::fs::remove_dir(&blocked).unwrap();
        ui.fixture.model.read_with(cx, |m, _| assert_eq!(m.settings, before));
        assert_eq!(ui.fixture.stored(), before);
        assert!(quiet(&ui, cx));
        ui.fixture.model.update(cx, |m, _| m.profiles.begin_restore());
        assert_eq!(edit_settings(&ui, body, cx).await.unwrap_err().kind(), &ErrorKind::Restoring);
    }
}
