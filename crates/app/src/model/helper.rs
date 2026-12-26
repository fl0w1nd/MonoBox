use app_state::ErrorKind;
use app_state::columns::Columns;
use app_state::core::SessionId;
use app_state::helper::CoreAction;
use app_state::installer;
use app_state::profiles::{Appearance, Applied, MenuBarRate, Overrides, TrayGroups};
use gpui_kit::{Context, Task};
use helper_api::proto::CoreState;

use super::{HelperAction, Model, blocking};

pub(super) type FailedOperation = (&'static str, app_state::Error);

pub(super) const SAVE_SETTINGS: &str = "保存设置";

pub struct RunningPatch {
    pub profile_id: String,
    pub patch: String,
}

impl Model {
    pub fn refresh_work_dir(&mut self, cx: &mut Context<Self>) {
        if !self.connected() {
            return;
        }
        let call = self.helper.working_directory();
        self.work_dir_request = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |m, cx| {
                m.work_dir = Some(result);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn running_config_patch(&self) -> impl Future<Output = Result<RunningPatch, app_state::Error>> + 'static {
        let call = self.helper.running_config();
        async move {
            let running = call.await?;
            let profile_id = running.profile_id.clone();
            let patch = blocking(move || app_state::runtime_config::patch(&running.config_json, &running.runtime_json)).await?;
            Ok(RunningPatch { profile_id, patch })
        }
    }

    pub fn clear_working_directory_contents(&mut self, cx: &mut Context<Self>) {
        self.update_settings(|s| (s.system_proxy, s.tun) = (false, false), cx);
        let clean = self.helper.clear_working_directory_contents();
        cx.spawn(async move |this, cx| {
            let result = clean.await;
            this.update(cx, |m, cx| match result {
                // A pending size response can arrive after this directory has been emptied.
                Ok(dir) if m.connected() => {
                    m.work_dir = Some(Ok(dir));
                    m.work_dir_request = None;
                    cx.notify();
                }
                Ok(_) => {}
                Err(error) => {
                    m.fail("清空工作目录", error);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn quit_asks(&self) -> bool {
        !self.quitting && self.is_starting_or_running()
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.update_settings(|s| s.appearance = appearance, cx);
    }

    pub fn set_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.update_settings(|s| s.sidebar_collapsed = collapsed, cx);
    }

    pub fn set_columns(&mut self, columns: Columns, cx: &mut Context<Self>) {
        self.update_settings(|s| s.columns = columns, cx);
    }

    pub fn set_menu_bar_rate(&mut self, rate: MenuBarRate, cx: &mut Context<Self>) {
        self.update_settings(|s| s.menu_bar_rate = rate, cx);
    }

    pub fn set_tray_groups(&mut self, groups: TrayGroups, cx: &mut Context<Self>) {
        self.update_settings(|s| s.tray_groups = groups, cx);
    }

    pub fn refresh_launch_at_login(&mut self, cx: &mut Context<Self>) {
        let state = read_launch_at_login();
        if state != self.launch_at_login {
            self.launch_at_login = state;
            cx.notify();
        }
    }

    pub fn set_launch_at_login(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Err(error) = app_state::launch_at_login::set(on) {
            tracing::warn!(on, %error, "changing launch at login failed");
        }
        self.refresh_launch_at_login(cx);
    }

    pub fn quit(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        if !self.connected() {
            tracing::info!("quitting while not connected to the helper");
            let leave = self.helper.leave_system_proxy();
            cx.spawn(async move |_, cx| {
                if let Err(error) = leave.await {
                    tracing::error!(%error, "ending the system proxy task before quit failed");
                }
                cx.update(crate::quit_app);
            })
            .detach();
            return;
        }
        self.message = None;
        cx.notify();
        let call = self.helper.stop_core();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |m, cx| match result {
                Ok(_) => crate::quit_app(cx),
                Err(error) => {
                    m.quitting = false;
                    m.fail("退出", error);
                    cx.notify();
                    let model = cx.entity();
                    cx.defer(move |cx| crate::show_window(model, cx));
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn stop_for_quit(&self) -> std::pin::Pin<Box<dyn Future<Output = Result<(), app_state::Error>>>> {
        if self.connected() { Box::pin(self.helper.stop_core()) } else { Box::pin(self.helper.leave_system_proxy()) }
    }

    pub(super) fn stop_if_connected(&self) -> std::pin::Pin<Box<dyn Future<Output = Result<(), app_state::Error>>>> {
        if self.connected() { Box::pin(self.helper.stop()) } else { Box::pin(std::future::ready(Ok(()))) }
    }

    fn switch(&mut self, system_proxy: Option<bool>, tun: Option<bool>, operation: &'static str, cx: &mut Context<Self>) {
        let was = (self.settings.system_proxy, self.settings.tun);
        let now = (system_proxy.unwrap_or(was.0), tun.unwrap_or(was.1));
        if self.quitting || now == was {
            return;
        }
        self.message = None;
        cx.notify();
        match self.apply_switches(now, operation, cx) {
            Ok((_, applied)) => cx
                .spawn(async move |this, cx| {
                    let Err((operation, error)) = applied.await else { return };
                    this.update(cx, |m, cx| m.show_error(operation, error, cx)).ok();
                })
                .detach(),
            Err((operation, error)) => self.show_error(operation, error, cx),
        }
    }

    pub(super) fn apply_switches(
        &mut self,
        now: (bool, bool),
        operation: &'static str,
        cx: &mut Context<Self>,
    ) -> Result<(CoreAction, Task<Result<(), FailedOperation>>), FailedOperation> {
        let was = (self.settings.system_proxy, self.settings.tun);
        let action = switch_action(was, now, self.core_state() == Some(CoreState::Stopped));
        let run = match action {
            CoreAction::Start | CoreAction::Restart => Some(self.profiles.run_config(&self.settings).map_err(|error| ("读取配置", error.into()))?),
            CoreAction::SystemProxy | CoreAction::Stop | CoreAction::None => None,
        };
        self.change_settings(|s| (s.system_proxy, s.tun) = now, cx).map_err(|error| (SAVE_SETTINGS, error))?;
        let turns_on = (now.0 && !was.0) || (now.1 && !was.1);
        if !self.connected() && !turns_on {
            return Ok((action, Task::ready(Ok(()))));
        }
        let call: std::pin::Pin<Box<dyn Future<Output = Result<(), app_state::Error>>>> = match (action, run) {
            (_, Some(run)) => Box::pin(self.helper.start(run, now.1, now.0)),
            (CoreAction::SystemProxy, _) => Box::pin(self.helper.set_system_proxy(now.0)),
            (CoreAction::Stop, _) => Box::pin(self.helper.stop()),
            _ => return Ok((action, Task::ready(Ok(())))),
        };
        let before_request = ((now.0 != was.0).then_some(was.0), (now.1 != was.1).then_some(was.1));
        let applied = cx.spawn(async move |this, cx| {
            let Err(error) = call.await else { return Ok(()) };
            let put_back = this.update(cx, |m, cx| m.put_switches_back(before_request, &error, cx));
            match put_back {
                Ok(Err(not_saved)) => {
                    tracing::warn!(operation, %error, "action failed");
                    Err((SAVE_SETTINGS, not_saved))
                }
                Ok(Ok(_)) | Err(_) => Err((operation, error)),
            }
        });
        Ok((action, applied))
    }

    fn put_switches_back(&mut self, before_request: (Option<bool>, Option<bool>), error: &app_state::Error, cx: &mut Context<Self>) -> Result<Applied, app_state::Error> {
        let stopped = matches!(error.kind(), ErrorKind::SystemProxyCleanupFailed | ErrorKind::SystemDnsCleanupFailed | ErrorKind::CoreNotRunning);
        let core = if stopped {
            CoreAfterFailure::Stopped
        } else if self.is_starting_or_running() {
            CoreAfterFailure::Running
        } else {
            CoreAfterFailure::NotRunning
        };
        self.change_settings(|s| (s.system_proxy, s.tun) = (put_back(s.system_proxy, before_request.0, core), put_back(s.tun, before_request.1, core)), cx)
    }

    pub(super) fn request_start(&self) -> Result<impl Future<Output = Result<(), app_state::Error>> + 'static, app_state::Error> {
        let run = self.profiles.run_config(&self.settings)?;
        Ok(self.helper.start(run, self.settings.tun, self.settings.system_proxy))
    }

    pub(super) fn start_core(&mut self, operation: &'static str, cx: &mut Context<Self>) -> bool {
        match self.request_start() {
            Ok(call) => {
                self.report(operation, call, cx);
                true
            }
            Err(error) => {
                self.fail("读取配置", error);
                false
            }
        }
    }

    pub(super) fn restart_core(&mut self, cx: &mut Context<Self>) -> bool {
        self.connected() && self.switched_on() && !self.quitting && !self.auto_run_pending && self.start_core("应用配置", cx)
    }

    pub(super) fn follow_connection(&mut self, follow: super::Follow, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        if let Some(ended) = follow.ended {
            if ended == super::Ended::Failed {
                self.failed_switches = failed_switches(self.failed_switches, (self.settings.system_proxy, self.settings.tun));
            }
            self.update_settings(|s| (s.system_proxy, s.tun) = (false, false), cx);
        }
        if follow.connected && std::mem::take(&mut self.auto_run_pending) && !(self.settings.auto_run && self.switched_on() && self.start_core("自动运行", cx)) {
            self.update_settings(|s| (s.system_proxy, s.tun) = (false, false), cx);
        }
    }

    pub fn set_system_proxy(&mut self, on: bool, cx: &mut Context<Self>) {
        self.switch(Some(on), None, if on { "开启系统代理" } else { "关闭系统代理" }, cx);
    }

    pub fn set_tun(&mut self, on: bool, cx: &mut Context<Self>) {
        self.switch(None, Some(on), if on { "开启虚拟网卡" } else { "关闭虚拟网卡" }, cx);
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        self.message = None;
        self.update_settings(|s| (s.system_proxy, s.tun) = (false, false), cx);
        let call = self.helper.stop();
        self.report("停止", call, cx);
    }

    pub fn set_auto_run(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|s| s.auto_run = on, cx);
    }

    pub fn use_suggested_ports(&mut self, cx: &mut Context<Self>) {
        let Some(status) = self.status() else { return };
        let ports = status.unavailable_ports.clone();
        let (system_proxy, tun) = self.failed_switches;
        if (system_proxy, tun) == (false, false) || ports.iter().all(|p| p.suggested.is_none()) {
            return;
        }
        let mut overrides = self.settings.overrides.clone();
        for port in &ports {
            let Some(suggested) = port.suggested else { continue };
            match port.kind() {
                helper_api::proto::PortKind::Proxy => overrides.proxy_port = suggested as u16,
                helper_api::proto::PortKind::Api => overrides.api.port = suggested as u16,
                helper_api::proto::PortKind::Unspecified => {}
            }
        }
        if overrides != self.settings.overrides && !self.set_overrides(|o| *o = overrides, cx) {
            return;
        }
        self.switch(Some(system_proxy), Some(tun), "改用端口", cx);
    }

    pub fn set_allow_lan(&mut self, on: bool, cx: &mut Context<Self>) {
        self.set_overrides(|o| o.allow_lan = on, cx);
    }

    pub fn set_overrides(&mut self, change: impl FnOnce(&mut Overrides), cx: &mut Context<Self>) -> bool {
        self.update_settings(|s| change(&mut s.overrides), cx)
    }

    pub fn select_outbound(&mut self, session: Option<SessionId>, group: &str, item: &str, cx: &mut Context<Self>) {
        let (group, item) = (group.to_owned(), item.to_owned());
        let call = self.core.select(session, group.clone(), item.clone());
        self.picks.pick_node(&group, &item);
        let selected = self.reported(format!("选择 {group} {item}"), call, cx);
        self.unless(selected, move |m| m.picks.drop_node(&group, &item), cx);
    }

    pub fn url_test(&mut self, session: Option<SessionId>, tag: &str, cx: &mut Context<Self>) {
        let call = self.core.url_test(session, tag.to_owned());
        self.report(format!("测速 {tag}"), call, cx);
    }

    pub fn test_nodes(&mut self, session: Option<SessionId>, key: &str, label: &str, tags: Vec<String>, cx: &mut Context<Self>) {
        let call = self.core.test_nodes(session, key.to_owned(), tags);
        self.report(format!("测速 {label}"), call, cx);
    }

    pub fn update_provider(&mut self, session: Option<SessionId>, tag: &str, cx: &mut Context<Self>) {
        let call = self.core.update_provider(session, tag.to_owned());
        self.report(format!("更新 {tag}"), call, cx);
    }

    pub fn url_test_all_groups(&mut self, session: Option<SessionId>, cx: &mut Context<Self>) {
        let call = self.core.url_test_all(session);
        self.report("全部测速", call, cx);
    }

    pub fn set_mode(&mut self, session: Option<SessionId>, mode: &str, cx: &mut Context<Self>) {
        let mode = mode.to_owned();
        let call = self.core.set_mode(session, mode.clone());
        self.picks.pick_mode(&mode);
        let switched = self.reported("切换模式", call, cx);
        self.unless(switched, move |m| m.picks.drop_mode(&mode), cx);
    }

    fn unless(&mut self, done: Task<bool>, revert: impl FnOnce(&mut Self) + 'static, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if !done.await {
                this.update(cx, |m, cx| {
                    revert(m);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    pub fn close_connection(&mut self, session: Option<SessionId>, id: &str, cx: &mut Context<Self>) {
        let call = self.core.close_connection(session, id.to_owned());
        log_failure("closing a connection", call, cx);
    }

    pub fn close_all_connections(&mut self, session: Option<SessionId>, cx: &mut Context<Self>) {
        let call = self.core.close_all_connections(session);
        log_failure("closing all connections", call, cx);
    }

    pub fn dismiss_leftover_proxy_error(&mut self, cx: &mut Context<Self>) {
        let call = self.helper.dismiss_leftover_proxy_error();
        self.report("关闭提示", call, cx);
    }

    pub fn clear_logs(&mut self, session: Option<SessionId>, cx: &mut Context<Self>) {
        let call = self.core.clear_logs(session);
        self.report("清空日志", call, cx);
    }

    pub(super) fn read_bundled_core(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = self.bundled.clone() else { return };
        let version = blocking(move || bundled.core_version());
        cx.spawn(async move |this, cx| match version.await {
            Ok(version) => this
                .update(cx, |m, cx| {
                    m.agent.set_core_version(version.clone());
                    m.bundled_core_version = Some(version);
                    cx.notify();
                })
                .ok(),
            Err(error) => {
                tracing::warn!(%error, "reading the bundled sing-box's version");
                None
            }
        })
        .detach();
    }

    pub fn install_helper(&mut self, cx: &mut Context<Self>) {
        let kind = super::InstallKind::of(&self.connection);
        let operation = kind.operation();
        let Some(bundled) = &self.bundled else {
            self.fail(operation, app_state::ErrorKind::NotShipped);
            cx.notify();
            return;
        };
        let bundled = bundled.clone();
        self.admin(HelperAction::Install, move || bundled.install(operation), operation, kind.done(), cx);
    }

    pub fn uninstall_helper(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = &self.bundled else {
            self.fail("卸载 MonoBox Helper", app_state::ErrorKind::NotShipped);
            cx.notify();
            return;
        };
        let bundled = bundled.clone();
        let uninstall = move || bundled.uninstall("卸载 MonoBox Helper");
        self.admin(HelperAction::Uninstall, uninstall, "卸载 MonoBox Helper", "MonoBox Helper 已卸载", cx);
    }

    pub fn restart_helper(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = &self.bundled else {
            self.fail("重启 MonoBox Helper", app_state::ErrorKind::NotShipped);
            cx.notify();
            return;
        };
        let bundled = bundled.clone();
        self.admin(HelperAction::Restart, move || bundled.restart("重启 MonoBox Helper"), "重启 MonoBox Helper", "MonoBox Helper 已重启", cx);
    }

    fn admin(
        &mut self,
        action: HelperAction,
        run: impl FnOnce() -> Result<String, installer::Error> + Send + 'static,
        operation: &'static str,
        done: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.helper_action.is_some() {
            return;
        }
        self.helper_action = Some(action);
        self.message = None;
        cx.notify();
        let result = blocking(run);
        cx.spawn(async move |this, cx| {
            let result = result.await;
            this.update(cx, |m, cx| {
                m.helper_action = None;
                match result {
                    Ok(output) => {
                        tracing::info!(output, "{done}");
                        m.say(done, cx);
                    }
                    Err(installer::Error::Cancelled) => {}
                    Err(error) => m.fail(operation, error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn log_failure(operation: &'static str, call: impl Future<Output = Result<(), app_state::Error>> + 'static, cx: &Context<Model>) {
    cx.spawn(async move |_, _| {
        if let Err(error) = call.await {
            tracing::warn!(operation, %error, "action failed");
        }
    })
    .detach();
}

pub(super) fn read_launch_at_login() -> Option<bool> {
    app_state::launch_at_login::enabled().inspect_err(|error| tracing::warn!(%error, "reading launch at login failed")).ok()
}

fn switch_action(was: (bool, bool), now: (bool, bool), stopped: bool) -> CoreAction {
    match (was, now) {
        ((false, false), (false, false)) if !stopped => CoreAction::Stop,
        _ if now == was => CoreAction::None,
        (_, (false, false)) => CoreAction::Stop,
        ((false, false), _) => CoreAction::Start,
        _ if now.1 == was.1 => CoreAction::SystemProxy,
        _ => CoreAction::Restart,
    }
}

fn failed_switches(recorded: (bool, bool), current: (bool, bool)) -> (bool, bool) {
    if current == (false, false) { recorded } else { current }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoreAfterFailure {
    Running,
    NotRunning,
    Stopped,
}

fn put_back(current: bool, before_request: Option<bool>, core: CoreAfterFailure) -> bool {
    match (before_request, core) {
        (Some(false), CoreAfterFailure::Running | CoreAfterFailure::NotRunning) => false,
        (Some(true), CoreAfterFailure::Running) => true,
        _ => current,
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::{CoreAction as A, CoreAfterFailure as Core, failed_switches, put_back, switch_action};
    use crate::view::test_ui::Fixture;

    #[gpui_kit::test]
    async fn connections_that_cannot_be_closed_show_no_message(cx: &mut TestAppContext) {
        let fixture = Fixture::new(cx);
        let settle = |cx: &mut TestAppContext| (0..20).for_each(|_| fixture.poll(cx));
        fixture.model.update(cx, |m, cx| {
            m.close_connection(None, "1", cx);
            m.close_all_connections(None, cx);
        });
        settle(cx);
        assert!(fixture.model.read_with(cx, |m, _| m.message.is_none()));
        fixture.model.update(cx, |m, cx| m.clear_logs(None, cx));
        settle(cx);
        assert!(fixture.model.read_with(cx, |m, _| m.message.is_some()));
    }

    #[test]
    fn the_switches_at_a_failure_are_kept_until_a_failure_with_switches_on() {
        assert_eq!(failed_switches((false, false), (true, false)), (true, false));
        assert_eq!(failed_switches((true, false), (false, false)), (true, false));
        assert_eq!(failed_switches((true, false), (false, true)), (false, true));
    }

    #[test]
    fn a_switch_turned_on_goes_back_off_unless_the_core_stopped() {
        assert!(!put_back(true, Some(false), Core::Running));
        assert!(!put_back(true, Some(false), Core::NotRunning));
        assert!(put_back(true, Some(false), Core::Stopped));
    }

    #[test]
    fn a_switch_turned_off_goes_back_on_only_while_the_core_runs() {
        assert!(put_back(false, Some(true), Core::Running));
        assert!(!put_back(false, Some(true), Core::NotRunning));
        assert!(!put_back(false, Some(true), Core::Stopped));
    }

    #[test]
    fn a_switch_the_request_left_alone_stays_as_it_is() {
        for core in [Core::Running, Core::NotRunning, Core::Stopped] {
            assert!(put_back(true, None, core));
            assert!(!put_back(false, None, core));
        }
    }

    #[test]
    fn each_pair_of_switches_leads_to_one_action() {
        let all = [(false, false), (true, false), (false, true), (true, true)];
        let expected = [
            [A::None, A::Start, A::Start, A::Start],
            [A::Stop, A::None, A::Restart, A::Restart],
            [A::Stop, A::Restart, A::None, A::SystemProxy],
            [A::Stop, A::Restart, A::SystemProxy, A::None],
        ];
        for (was, row) in all.into_iter().zip(expected) {
            assert_eq!(all.map(|now| switch_action(was, now, was == (false, false))), row, "{was:?}");
        }
        assert_eq!(all.map(|now| switch_action((false, false), now, false)), [A::Stop, A::Start, A::Start, A::Start]);
    }
}
