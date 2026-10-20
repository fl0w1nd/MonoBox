//! The app's state as a GPUI entity: app-state's profiles and helperd connection, mirrored into
//! fields the window and the tray render, and the actions both trigger.

use std::future::Future;

use app_state::helper::{Connection, Helper};
use app_state::profiles::{Profile, Profiles, Settings};
use gpui_kit::{Context, PathPromptOptions, SharedString};
use helper_api::proto::{CoreState, SystemProxyState};
use tokio::sync::watch;

pub struct Model {
    helper: Helper,
    profiles: Profiles,
    pub settings: Settings,
    pub list: Vec<Profile>,
    pub connection: Connection,
    /// `None` while the switch is off.
    pub proxy: Option<SystemProxyState>,
    /// A command is running; buttons are disabled.
    pub busy: bool,
    /// Result of the last action, shown under the controls.
    pub message: Option<Message>,
}

#[derive(Clone)]
pub struct Message {
    pub text: SharedString,
    pub error: bool,
}

impl Model {
    pub fn new(helper: Helper, profiles: Profiles, cx: &mut Context<Self>) -> Self {
        mirror(helper.connection(), cx, |m, c| m.connection = c);
        mirror(helper.system_proxy(), cx, |m, p| m.proxy = p);
        let settings = profiles.settings();
        let mut model = Self {
            connection: helper.connection().borrow().clone(),
            proxy: None,
            helper,
            profiles,
            settings,
            list: Vec::new(),
            busy: false,
            message: None,
        };
        model.reload();
        model
    }

    pub fn core_state(&self) -> Option<CoreState> {
        match &self.connection {
            Connection::Connected { status, .. } => Some(status.state()),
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

    fn say(&mut self, text: impl Into<SharedString>) {
        self.message = Some(Message { text: text.into(), error: false });
    }

    fn fail(&mut self, text: impl Into<SharedString>) {
        let text = text.into();
        tracing::warn!(%text, "action failed");
        self.message = Some(Message { text, error: true });
    }

    pub fn select(&mut self, name: &str, cx: &mut Context<Self>) {
        self.settings.selected = Some(name.to_owned());
        self.save_settings();
        cx.notify();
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
                    m.say(format!("已导入 {}", imported.join("、")));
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
            Ok(()) => self.say(format!("已删除 {name}")),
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

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        let call = self.helper.restart();
        self.run(call, "已重启", cx);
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
                    Ok(_) => m.say(done),
                    Err(error) => m.fail(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Copies every value of `rx` into the model and re-renders.
fn mirror<T: Clone + Send + Sync + 'static>(
    mut rx: watch::Receiver<T>,
    cx: &mut Context<Model>,
    set: impl Fn(&mut Model, T) + 'static,
) {
    cx.spawn(async move |this, cx| {
        loop {
            let value = rx.borrow_and_update().clone();
            let alive = this.update(cx, |m, cx| {
                set(m, value);
                cx.notify();
            });
            if alive.is_err() || rx.changed().await.is_err() {
                return;
            }
        }
    })
    .detach();
}
