use app_state::proxy_switch::ProxyAction;
use app_state::installer;
use app_state::profiles::{MenuBarRate, Overrides, QuitAction};
use gpui_kit::Context;

use super::{HelperAction, Model, blocking};

impl Model {
    /// Asks the helper how big the core's working directory is.
    pub fn refresh_work_dir(&mut self, cx: &mut Context<Self>) {
        if !self.connected() {
            self.work_dir = None;
            return;
        }
        let call = self.helper.working_directory();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |m, cx| {
                m.work_dir = Some(result);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Empties the core's working directory (cache file, downloaded rule sets…), turning both
    /// switches off first when `stop`.
    pub fn clear_working_directory_contents(&mut self, stop: bool, cx: &mut Context<Self>) {
        let clean = self.helper.clear_working_directory_contents(stop);
        self.busy += 1;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = clean.await;
            this.update(cx, |m, cx| {
                m.busy -= 1;
                match result {
                    Ok(dir) => m.work_dir = Some(Ok(dir)),
                    Err(error) => m.fail("清空工作目录", error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What quitting does now: stop the core (`Some(true)`), keep it running (`Some(false)`), or
    /// ask (`None`). With no core running there is nothing to keep.
    pub fn quit_choice(&self) -> Option<bool> {
        app_state::profiles::quit_choice(self.quitting, self.is_starting_or_running(), self.settings.quit)
    }

    pub fn set_quit_action(&mut self, action: QuitAction, cx: &mut Context<Self>) {
        self.update_settings(|s| s.quit = action, cx);
    }

    pub fn set_menu_bar_rate(&mut self, rate: MenuBarRate, cx: &mut Context<Self>) {
        self.update_settings(|s| s.menu_bar_rate = rate, cx);
    }

    pub fn set_tray_selection(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|s| s.tray_selection = on, cx);
    }

    /// With `stop`, quits once the core has stopped and the system settings are restored; the
    /// switches stay with helperd for the next launch. A failed stop keeps the app open with the
    /// error. Without `stop`, quits at once and
    /// leaves the core and the system proxy as they are.
    pub fn quit(&mut self, stop: bool, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        if !stop {
            tracing::info!("quitting, the core keeps running");
            cx.quit();
            return;
        }
        self.quitting = true;
        self.busy += 1;
        self.message = None;
        cx.notify();
        let call = self.helper.stop_core();
        let restore = self.helper.restore_system_proxy();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            if result.is_ok()
                && let Err(error) = restore.await
            {
                tracing::error!(%error, "restoring system proxy before quit failed");
            }
            this.update(cx, |m, cx| match result {
                Ok(_) => cx.quit(),
                Err(error) => {
                    m.quitting = false;
                    m.busy -= 1;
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

    /// Sends the switches given; helperd starts, replaces or stops the core, and keeps them.
    fn switch(&mut self, system_proxy: Option<bool>, tun: Option<bool>, operation: String, proxy_action: Option<ProxyAction>, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let proxy_switch = proxy_action.is_some();
        if proxy_switch {
            self.proxy_action = proxy_action;
        }
        let call = self.helper.switch(system_proxy, tun);
        self.run(call, operation, cx, move |m, succeeded, _| {
            // A refused request leaves nothing to wait for.
            if proxy_switch && !succeeded {
                m.proxy_action = None;
            }
        });
    }

    /// The system proxy switch; the core runs while it or the tun switch is on.
    pub fn set_system_proxy(&mut self, on: bool, cx: &mut Context<Self>) {
        let action = ProxyAction::new(on, self.proxy.as_ref());
        self.switch(Some(on), None, action.operation().into(), Some(action), cx);
    }

    /// The tun switch; a running core is replaced.
    pub fn set_tun(&mut self, on: bool, cx: &mut Context<Self>) {
        self.switch(None, Some(on), if on { "开启虚拟网卡" } else { "关闭虚拟网卡" }.into(), None, cx);
    }

    /// Whether the system proxy's inbound listens on the LAN.
    pub fn set_allow_lan(&mut self, on: bool, cx: &mut Context<Self>) {
        self.set_overrides(|o| o.allow_lan = on, cx);
    }

    /// A running core is replaced with them. Whether they changed and were saved.
    pub fn set_overrides(&mut self, change: impl FnOnce(&mut Overrides), cx: &mut Context<Self>) -> bool {
        self.update_settings(|s| change(&mut s.overrides), cx)
    }

    pub fn select_outbound(&mut self, group: &str, item: &str, cx: &mut Context<Self>) {
        let call = self.core.select(group.to_owned(), item.to_owned());
        self.report(format!("选择 {group} {item}"), call, cx);
    }

    pub fn url_test(&mut self, tag: &str, cx: &mut Context<Self>) {
        let call = self.core.url_test(tag.to_owned());
        self.report(format!("测速 {tag}"), call, cx);
    }

    /// Tests `tags` as one batch, shown as testing under `key`.
    pub fn test_nodes(&mut self, key: &str, label: &str, tags: Vec<String>, cx: &mut Context<Self>) {
        let call = self.core.test_nodes(key.to_owned(), tags);
        self.report(format!("测速 {label}"), call, cx);
    }

    pub fn update_provider(&mut self, tag: &str, cx: &mut Context<Self>) {
        let call = self.core.update_provider(tag.to_owned());
        self.report(format!("更新 {tag}"), call, cx);
    }

    pub fn url_test_all_groups(&mut self, cx: &mut Context<Self>) {
        let call = self.core.url_test_all();
        self.report("全部测速", call, cx);
    }

    pub fn set_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        let call = self.core.set_mode(mode.to_owned());
        self.report("切换模式", call, cx);
    }

    pub fn close_connection(&mut self, id: &str, cx: &mut Context<Self>) {
        let call = self.core.close_connection(id.to_owned());
        self.report("断开", call, cx);
    }

    pub fn close_all_connections(&mut self, cx: &mut Context<Self>) {
        let call = self.core.close_all_connections();
        self.report("全部断开", call, cx);
    }

    pub fn clear_logs(&mut self, cx: &mut Context<Self>) {
        let call = self.core.clear_logs();
        self.report("清空日志", call, cx);
    }

    pub(super) fn check_core_outdated(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = self.bundled.clone() else { return };
        let compared = blocking(move || bundled.core_outdated(&installer::installed_bin()));
        cx.spawn(async move |this, cx| {
            let outdated = compared.await.unwrap_or_else(|error| {
                tracing::warn!(%error, "comparing the installed core");
                false
            });
            this.update(cx, |m, cx| {
                m.core_outdated = outdated;
                cx.notify();
            })
            .ok();
        })
        .detach();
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

    /// Installs or updates the helper (and the core with it) from the bundle (administrator
    /// dialog).
    pub fn install_helper(&mut self, operation: &'static str, cx: &mut Context<Self>) {
        let Some(bundled) = &self.bundled else {
            self.fail(operation, installer::NOT_SHIPPED);
            cx.notify();
            return;
        };
        let bundled = bundled.clone();
        let updating = self.connected() || matches!(self.connection, app_state::helper::Connection::ExecutableHashMismatch { .. });
        let done = if updating { "GPUI-Box Helper 已更新" } else { "GPUI-Box Helper 已安装" };
        self.admin(HelperAction::Install, move || bundled.install(operation), operation, done, cx);
    }

    pub fn uninstall_helper(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = &self.bundled else {
            self.fail("卸载 GPUI-Box Helper", installer::NOT_SHIPPED);
            cx.notify();
            return;
        };
        let bundled = bundled.clone();
        self.admin(HelperAction::Uninstall, move || bundled.uninstall("卸载 GPUI-Box Helper"), "卸载 GPUI-Box Helper", "GPUI-Box Helper 已卸载", cx);
    }

    pub fn restart_helper(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = &self.bundled else {
            self.fail("重启 GPUI-Box Helper", installer::NOT_SHIPPED);
            cx.notify();
            return;
        };
        let bundled = bundled.clone();
        self.admin(HelperAction::Restart, move || bundled.restart("重启 GPUI-Box Helper"), "重启 GPUI-Box Helper", "GPUI-Box Helper 已重启", cx);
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
                m.check_core_outdated(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
