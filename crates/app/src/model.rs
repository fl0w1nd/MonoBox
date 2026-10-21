//! The app's state as a GPUI entity: app-state's profiles and helper connection, mirrored into
//! fields the window and the tray render, and the actions both trigger.

use std::future::Future;

use app_state::core::{Connections, Core, Logs, Snapshot};
use app_state::helper::{Connection, Helper};
use app_state::installer::{self, Bundled, Outdated};
use app_state::profiles::{Profile, Profiles, Settings};
use gpui_kit::{Context, PathPromptOptions, SharedString};
use helper_api::proto::{CoreState, SystemProxyState};
use tokio::sync::watch;

pub struct Model {
    helper: Helper,
    core: Core,
    profiles: Profiles,
    pub settings: Settings,
    pub list: Vec<Profile>,
    pub connection: Connection,
    /// `None` while the switch is off.
    pub proxy: Option<SystemProxyState>,
    /// Traffic, groups and mode of the running core; empty while none runs.
    pub runtime: Snapshot,
    /// The core's connection table and log, borrowed when rendering (too large to copy on every
    /// change). The log does not notify the model: it changes many times a second, and only the
    /// log page, which watches it itself, needs to redraw.
    pub connections: watch::Receiver<Connections>,
    pub logs: watch::Receiver<Logs>,
    /// A command is running; buttons are disabled.
    pub busy: bool,
    /// Result of the last action, shown as a toast.
    pub message: Option<Message>,
    /// The helper, sing-box and the install script inside the app bundle.
    pub bundled: Option<Bundled>,
    /// The bundled sing-box's version, once known.
    pub bundled_core: Option<String>,
    /// Which installed binaries differ from the bundled ones.
    pub outdated: Outdated,
    /// The administrator dialog or the install script is running.
    pub installing: bool,
}

#[derive(Clone)]
pub struct Message {
    pub text: SharedString,
    pub error: bool,
    /// Tells a message from an earlier one with the same text, so the toast enters again.
    pub id: u64,
}

impl Message {
    fn new(text: SharedString, error: bool) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self { text, error, id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }
}

impl Model {
    pub fn new(helper: Helper, core: Core, profiles: Profiles, cx: &mut Context<Self>) -> Self {
        mirror(helper.connection(), cx, |m, c, cx| {
            let reconnected = matches!(c, Connection::Connected { .. }) && !m.connected();
            m.connection = c;
            if reconnected {
                m.check_outdated(cx);
            }
        });
        mirror(helper.system_proxy(), cx, |m, p, _| m.proxy = p);
        mirror(core.snapshot(), cx, |m, s, _| m.runtime = s);
        watch_changes(core.connections(), cx);
        let settings = profiles.settings();
        let mut model = Self {
            connection: helper.connection().borrow().clone(),
            proxy: None,
            runtime: Snapshot::default(),
            connections: core.connections(),
            logs: core.logs(),
            helper,
            core,
            profiles,
            settings,
            list: Vec::new(),
            busy: false,
            message: None,
            bundled: Bundled::locate(),
            bundled_core: None,
            outdated: Outdated::default(),
            installing: false,
        };
        model.reload();
        model.check_outdated(cx);
        model.read_bundled_core(cx);
        model
    }

    pub fn core_state(&self) -> Option<CoreState> {
        match &self.connection {
            Connection::Connected { status, .. } => Some(status.state()),
            _ => None,
        }
    }

    /// The installed sing-box's version: what the helper reports once it has run a core, else
    /// the bundled one when the installed binary is the same file.
    pub fn core_version(&self) -> Option<String> {
        match &self.connection {
            Connection::Connected { status, .. } if !status.core_version.is_empty() => Some(status.core_version.clone()),
            Connection::Connected { .. } if !self.outdated.core => self.bundled_core.clone(),
            _ => None,
        }
    }

    pub fn connected(&self) -> bool {
        matches!(self.connection, Connection::Connected { .. })
    }

    /// The core is up or on its way.
    pub fn running(&self) -> bool {
        matches!(
            self.core_state(),
            Some(CoreState::Started | CoreState::Starting | CoreState::Checking | CoreState::Replacing | CoreState::Backoff)
        )
    }

    fn reload(&mut self) {
        match self.profiles.list() {
            Ok(list) => self.list = list,
            Err(error) => self.fail(error.to_string()),
        }
        let selected_exists = self.settings.selected.as_ref().is_some_and(|s| self.list.iter().any(|p| &p.name == s));
        if !selected_exists {
            self.settings.selected = self.list.first().map(|p| p.name.clone());
            self.save_settings();
        }
    }

    fn save_settings(&mut self) {
        if let Err(error) = self.profiles.save_settings(&self.settings) {
            self.fail(error.to_string());
        }
    }

    /// Shows a success message for a few seconds.
    pub fn say(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let message = Message::new(text.into(), false);
        let id = message.id;
        self.message = Some(message);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
            this.update(cx, |m, cx| {
                if m.message.as_ref().is_some_and(|msg| msg.id == id) {
                    m.message = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn fail(&mut self, text: impl Into<SharedString>) {
        let text = text.into();
        tracing::warn!(%text, "action failed");
        self.message = Some(Message::new(text, true));
    }

    /// Shows an error until it is closed.
    pub fn show_error(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.fail(text);
        cx.notify();
    }

    /// Closes the toast.
    pub fn dismiss_message(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        cx.notify();
    }

    pub fn select(&mut self, name: &str, cx: &mut Context<Self>) {
        self.settings.selected = Some(name.to_owned());
        self.save_settings();
        cx.notify();
    }

    pub fn copied(&mut self, text: &str, cx: &mut Context<Self>) {
        self.say(format!("已复制 {text}"), cx);
        cx.notify();
    }

    /// Picks the profile Start uses; a running core switches to it at once.
    pub fn pick_profile(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.settings.selected.as_deref() == Some(name) {
            return;
        }
        self.select(name, cx);
        if self.running() {
            self.start(cx);
        }
    }

    pub fn import(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("导入".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            this.update(cx, |m, cx| {
                let mut imported = Vec::new();
                for path in paths {
                    match m.profiles.import(&path) {
                        Ok(name) => imported.push(name),
                        Err(error) => m.fail(format!("{} 导入失败：{error}", path.display())),
                    }
                }
                if let Some(first) = imported.first() {
                    m.settings.selected = Some(first.clone());
                    m.save_settings();
                    m.say(format!("已导入 {}", imported.join("、")), cx);
                }
                m.reload();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn remove(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.profiles.remove(name) {
            Ok(()) => {
                self.settings.pinned_groups.remove(name);
                self.save_settings();
                self.say(format!("已删除 {name}"), cx)
            }
            Err(error) => self.fail(error.to_string()),
        }
        self.reload();
        cx.notify();
    }

    /// Starts (or replaces with) the selected profile.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.settings.selected.clone() else {
            self.fail("先导入一个配置");
            cx.notify();
            return;
        };
        match self.profiles.read(&name) {
            Ok(profile) => {
                let call = self.helper.start(profile);
                self.run(call, format!("已启动 {name}"), cx);
            }
            Err(error) => {
                self.fail(error.to_string());
                cx.notify();
            }
        }
    }

    /// The group the overview shows: the one pinned for this profile, else the first the user
    /// can switch, else the first.
    pub fn pinned_group(&self) -> Option<&app_state::core::Group> {
        let groups = &self.runtime.groups;
        let pinned = self.settings.selected.as_ref().and_then(|p| self.settings.pinned_groups.get(p));
        pinned
            .and_then(|tag| groups.iter().find(|g| &g.tag == tag))
            .or_else(|| groups.iter().find(|g| g.selectable))
            .or_else(|| groups.first())
    }

    pub fn pin_group(&mut self, group: &str, cx: &mut Context<Self>) {
        let Some(profile) = self.settings.selected.clone() else { return };
        self.settings.pinned_groups.insert(profile, group.to_owned());
        self.save_settings();
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let call = self.helper.stop();
        self.run(call, "已停止", cx);
    }

    pub fn set_system_proxy(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.system_proxy = on;
        self.save_settings();
        self.helper.set_system_proxy(on);
        cx.notify();
    }

    pub fn select_outbound(&mut self, group: &str, item: &str, cx: &mut Context<Self>) {
        let call = self.core.select(group.to_owned(), item.to_owned());
        self.report(call, cx);
    }

    pub fn url_test(&mut self, tag: &str, cx: &mut Context<Self>) {
        let call = self.core.url_test(tag.to_owned());
        self.report(call, cx);
    }

    pub fn toggle_group(&mut self, group: &str, cx: &mut Context<Self>) {
        let expanded = self.runtime.groups.iter().any(|g| g.tag == group && g.expanded);
        let call = self.core.set_expanded(group.to_owned(), !expanded);
        self.report(call, cx);
    }

    pub fn set_all_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        let tags: Vec<_> = self.runtime.groups.iter().filter(|g| g.expanded != expanded).map(|g| g.tag.clone()).collect();
        for tag in tags {
            let call = self.core.set_expanded(tag, expanded);
            self.report(call, cx);
        }
    }

    pub fn set_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        let call = self.core.set_mode(mode.to_owned());
        self.report(call, cx);
    }

    pub fn close_connection(&mut self, id: &str, cx: &mut Context<Self>) {
        let call = self.core.close_connection(id.to_owned());
        self.report(call, cx);
    }

    pub fn close_all_connections(&mut self, cx: &mut Context<Self>) {
        let call = self.core.close_all_connections();
        self.report(call, cx);
    }

    pub fn clear_logs(&mut self, cx: &mut Context<Self>) {
        let call = self.core.clear_logs();
        self.report(call, cx);
    }

    /// Runs a quick core command; only a failure is worth a message.
    fn report(&mut self, call: impl Future<Output = Result<(), String>> + 'static, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Err(error) = call.await {
                this.update(cx, |m, cx| {
                    m.fail(error);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn check_outdated(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = self.bundled.clone() else { return };
        let compared = blocking(move || bundled.compare(installer::INSTALLED_BIN.as_ref()));
        cx.spawn(async move |this, cx| {
            let outdated = compared.await.unwrap_or_else(|error| {
                tracing::warn!(%error, "comparing the installed helper");
                Outdated::default()
            });
            this.update(cx, |m, cx| {
                m.outdated = outdated;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn read_bundled_core(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = self.bundled.clone() else { return };
        let version = blocking(move || bundled.core_version());
        cx.spawn(async move |this, cx| match version.await {
            Ok(version) => this
                .update(cx, |m, cx| {
                    m.bundled_core = Some(version);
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
    pub fn install_helper(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = &self.bundled else {
            self.fail("要从 gpui-box.app 运行才能安装 Helper（scripts/macos/bundle.sh）");
            cx.notify();
            return;
        };
        let command = bundled.install_command(installer::current_uid());
        let done = if self.connected() { "GPUI-Box Helper 已更新" } else { "GPUI-Box Helper 已安装" };
        self.admin(command, "gpui-box 要安装 GPUI-Box Helper，用来启停 sing-box 和设置系统代理。", done, cx);
    }

    pub fn uninstall_helper(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = &self.bundled else {
            self.fail("要从 gpui-box.app 运行才能卸载 Helper");
            cx.notify();
            return;
        };
        let command = bundled.uninstall_command(false);
        self.admin(command, "gpui-box 要卸载 GPUI-Box Helper，核心会停止，系统代理会还原。", "GPUI-Box Helper 已卸载", cx);
    }

    /// Shows a log directory in Finder.
    pub fn reveal(&mut self, dir: std::path::PathBuf, cx: &mut Context<Self>) {
        match std::process::Command::new("/usr/bin/open").arg(&dir).spawn() {
            // Reaped off the UI thread; `open` returns once Finder has the request.
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => {
                self.fail(format!("打不开 {}：{error}", dir.display()));
                cx.notify();
            }
        }
    }

    fn admin(&mut self, command: String, prompt: &'static str, done: &'static str, cx: &mut Context<Self>) {
        if self.installing {
            return;
        }
        self.installing = true;
        self.message = None;
        cx.notify();
        let result = blocking(move || installer::run_as_admin(&command, prompt));
        cx.spawn(async move |this, cx| {
            let result = result.await;
            this.update(cx, |m, cx| {
                m.installing = false;
                match result {
                    Ok(output) => {
                        tracing::info!(output, "{done}");
                        m.say(done, cx);
                    }
                    Err(installer::Error::Cancelled) => {}
                    Err(error) => m.fail(error.to_string()),
                }
                m.check_outdated(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn run<T: 'static>(
        &mut self,
        call: impl Future<Output = Result<T, String>> + 'static,
        done: impl Into<SharedString> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |m, cx| {
                m.busy = false;
                match result {
                    Ok(_) => m.say(done, cx),
                    Err(error) => m.fail(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Runs `f` on its own thread (it may wait on a dialog for minutes); the result is awaitable
/// from any executor.
fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> impl Future<Output = T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    async move { rx.await.expect("blocking task panicked") }
}

/// Copies every value of `rx` into the model and re-renders.
fn mirror<T: Clone + Send + Sync + 'static>(
    mut rx: watch::Receiver<T>,
    cx: &mut Context<Model>,
    set: impl Fn(&mut Model, T, &mut Context<Model>) + 'static,
) {
    cx.spawn(async move |this, cx| {
        loop {
            let value = rx.borrow_and_update().clone();
            let alive = this.update(cx, |m, cx| {
                set(m, value, cx);
                cx.notify();
            });
            if alive.is_err() || rx.changed().await.is_err() {
                return;
            }
        }
    })
    .detach();
}

/// Re-renders whenever `rx` changes; the view borrows the value itself.
fn watch_changes<T: Send + Sync + 'static>(mut rx: watch::Receiver<T>, cx: &mut Context<Model>) {
    cx.spawn(async move |this, cx| {
        while rx.changed().await.is_ok() {
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                return;
            }
        }
    })
    .detach();
}
