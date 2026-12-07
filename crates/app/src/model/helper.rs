use app_state::core::SessionId;
use app_state::installer;
use app_state::profiles::{MenuBarRate, Overrides};
use gpui_kit::Context;

use super::{HelperAction, Model, blocking};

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
        let clean = self.helper.clear_working_directory_contents();
        cx.spawn(async move |this, cx| {
            let result = clean.await;
            this.update(cx, |m, cx| match result {
                // A size request still on the way may have been read before the directory was
                // emptied, so it is dropped.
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

    pub fn set_menu_bar_rate(&mut self, rate: MenuBarRate, cx: &mut Context<Self>) {
        self.update_settings(|s| s.menu_bar_rate = rate, cx);
    }

    pub fn set_tray_selection(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|s| s.tray_selection = on, cx);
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
            self.show_error(if on { "开启登录时启动" } else { "关闭登录时启动" }, error, cx);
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

    /// What quitting does before the app exits: stops the core while connected, else ends the
    /// GUI's system proxy. Requested when called; unlike quitting, a failure to end it is reported.
    /// Boxed: the two futures differ in type, and their types name the borrow of `self` though
    /// they outlive it, which keeps them from leaving the closure that borrows the model.
    #[cfg(windows)]
    pub(super) fn stop_for_quit(&self) -> std::pin::Pin<Box<dyn Future<Output = Result<(), app_state::Error>>>> {
        if self.connected() { Box::pin(self.helper.stop_core()) } else { Box::pin(self.helper.leave_system_proxy()) }
    }

    fn switch(&mut self, system_proxy: Option<bool>, tun: Option<bool>, operation: &'static str, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        self.message = None;
        cx.notify();
        if system_proxy != Some(true) && tun != Some(true) {
            let call = self.helper.switch_off(system_proxy, tun);
            self.report(operation, call, cx);
            return;
        }
        match self.profiles.run_config(&self.settings) {
            Ok(run) => {
                let call = self.helper.switch_on(system_proxy, tun, run);
                self.report(operation, call, cx);
            }
            Err(error) => self.fail("读取配置", error),
        }
    }

    pub fn set_system_proxy(&mut self, on: bool, cx: &mut Context<Self>) {
        self.switch(Some(on), None, if on { "开启系统代理" } else { "关闭系统代理" }, cx);
    }

    pub fn set_tun(&mut self, on: bool, cx: &mut Context<Self>) {
        self.switch(None, Some(on), if on { "开启虚拟网卡" } else { "关闭虚拟网卡" }, cx);
    }

    /// Turns off both switches, which stops the core.
    pub fn stop_launch(&mut self, cx: &mut Context<Self>) {
        self.switch(Some(false), Some(false), "停止", cx);
    }

    pub fn set_allow_lan(&mut self, on: bool, cx: &mut Context<Self>) {
        self.set_overrides(|o| o.allow_lan = on, cx);
    }

    pub fn set_overrides(&mut self, change: impl FnOnce(&mut Overrides), cx: &mut Context<Self>) -> bool {
        self.update_settings(|s| change(&mut s.overrides), cx)
    }

    pub fn select_outbound(&mut self, session: Option<SessionId>, group: &str, item: &str, cx: &mut Context<Self>) {
        let call = self.core.select(session, group.to_owned(), item.to_owned());
        self.report(format!("选择 {group} {item}"), call, cx);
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
        let call = self.core.set_mode(session, mode.to_owned());
        self.report("切换模式", call, cx);
    }

    pub fn close_connection(&mut self, session: Option<SessionId>, id: &str, cx: &mut Context<Self>) {
        let call = self.core.close_connection(session, id.to_owned());
        self.report("断开", call, cx);
    }

    pub fn close_all_connections(&mut self, session: Option<SessionId>, cx: &mut Context<Self>) {
        let call = self.core.close_all_connections(session);
        self.report("全部断开", call, cx);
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
        #[cfg(windows)]
        {
            if self.helper_action.is_some() {
                return;
            }
            self.helper_action = Some(HelperAction::Uninstall);
            self.message = None;
            cx.notify();
            let restored = self.helper.restore_system_proxy(self.connected() && self.is_starting_or_running());
            cx.spawn(async move |this, cx| {
                let result = restored.await;
                this.update(cx, |m, cx| {
                    m.helper_action = None;
                    match result {
                        Ok(()) => m.admin(HelperAction::Uninstall, uninstall, "卸载 MonoBox Helper", "MonoBox Helper 已卸载", cx),
                        Err(error) => {
                            m.fail("卸载 MonoBox Helper", error);
                            cx.notify();
                        }
                    }
                })
                .ok();
            })
            .detach();
        }
        #[cfg(not(windows))]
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

pub(super) fn read_launch_at_login() -> Option<bool> {
    app_state::launch_at_login::enabled().inspect_err(|error| tracing::warn!(%error, "reading launch at login failed")).ok()
}
