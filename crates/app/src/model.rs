//! The app's state as a GPUI entity: app-state's profiles and helper connection, mirrored into
//! fields the window and the tray render, and the actions both trigger.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use app_state::core::{Connections, Core, Logs, Snapshot};
use app_state::events::{self, Event, Report};
use app_state::helper::{Connection, Helper};
use app_state::installer::{self, Bundled, Outdated};
use app_state::paths;
use app_state::outline::{Outline, Schema, Summary};
use app_state::format;
use app_state::profiles::{self as profiles, DEFAULT_API_PORT, DEFAULT_ID, DEFAULT_PROXY_PORT, Overrides, Place, Profile, ProfileId, Profiles, QuitAction, Remote, Settings, Source};
use app_state::remote::{self, Downloader};
use gpui_kit::{ClipboardItem, Context, PathPromptOptions, SharedString, Task};
use helper_api::proto::{CoreState, Switches, SystemProxyState, WorkingDirectory};
use tokio::sync::watch;

pub struct Model {
    helper: Helper,
    core: Core,
    profiles: Profiles,
    downloader: Downloader,
    pub settings: Settings,
    pub list: Vec<Profile>,
    pub connection: Connection,
    /// `None` while no system proxy state is available.
    pub proxy: Option<SystemProxyState>,
    proxy_action: Option<events::ProxyAction>,
    /// Where helperd put the tun inbound's DNS servers; `None` until connected.
    /// Traffic, groups and mode of the running core; empty while none runs.
    pub runtime: Snapshot,
    /// The core's connection table and log, borrowed when rendering (too large to copy on every
    /// change). The log does not notify the model: it changes many times a second, and only the
    /// log page, which watches it itself, needs to redraw.
    pub connections: watch::Receiver<Connections>,
    pub logs: watch::Receiver<Logs>,
    /// A command is running; buttons are disabled.
    pub busy: bool,
    /// Quitting waits for the core to stop.
    quitting: bool,
    /// Alive while the quit dialog is open (the dialog holds the other end).
    pub quit_dialog: std::rc::Weak<()>,
    /// Result of the last action, shown as a toast.
    pub message: Option<Message>,
    /// The helper, sing-box and the install script inside the app bundle.
    pub bundled: Option<Bundled>,
    /// The bundled sing-box's version, once known.
    pub bundled_core: Option<String>,
    /// Which installed binaries differ from the bundled ones.
    pub outdated: Outdated,
    /// The administrator dialog or an elevated helper operation is running.
    pub helper_action: Option<HelperAction>,
    /// Remote profiles being downloaded.
    pub updating: HashSet<ProfileId>,
    /// Why a remote profile's last update failed, and when; cleared by a successful one.
    pub update_errors: HashMap<ProfileId, UpdateError>,
    /// The core's working directory, once asked (core page).
    pub work_dir: Option<Result<WorkingDirectory, String>>,
    /// The bundled core's configuration schema, once generated.
    schema: Option<Arc<Schema>>,
    /// The selected profile laid out by that schema, and whether the core accepts it.
    pub preview: Option<Preview>,
    /// What each profile holds, by that schema.
    pub digests: HashMap<ProfileId, Digest>,
    /// The last `sing-box check` of each profile, by content hash.
    checks: HashMap<ProfileId, (u64, Result<(), String>)>,
    /// What went wrong, newest first (the event capsule).
    pub events: Vec<Event>,
    next_event: u64,
    /// Details of the tun warnings shown in this run; each is shown once.
    tun_warnings: HashSet<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HelperAction {
    Install,
    Uninstall,
    Restart,
}

pub struct Preview {
    pub id: ProfileId,
    content: String,
    pub outline: Result<Arc<Outline>, String>,
    /// `None` while `sing-box check` runs.
    pub check: Option<Result<(), String>>,
}

pub struct Digest {
    /// Of the content it was made from.
    hash: u64,
    pub summary: Result<Summary, String>,
}

#[derive(Clone)]
pub struct UpdateError {
    pub at: i64,
    pub text: SharedString,
}

/// What the new-profile dialog asks for.
pub struct NewProfile {
    /// Empty: named after the file or the URL's host.
    pub name: String,
    pub kind: NewKind,
}

pub enum NewKind {
    /// Local, starting from the built-in profile.
    Blank,
    File(PathBuf),
    Remote(RemoteSettings),
}

/// A remote profile's settings, as the dialogs edit them.
pub struct RemoteSettings {
    pub url: String,
    pub auto_update: bool,
    pub interval_minutes: u32,
}

#[derive(Clone)]
pub struct Message {
    pub text: SharedString,
    pub error: Option<SharedString>,
    /// Tells a message from an earlier one with the same text, so the toast enters again.
    pub id: u64,
}

impl Message {
    fn new(text: SharedString, error: Option<SharedString>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self { text, error, id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }
}

impl Model {
    /// `last_panic`: what the panic hook left from the last run.
    pub fn new(helper: Helper, core: Core, profiles: Profiles, downloader: Downloader, last_panic: Option<&str>, cx: &mut Context<Self>) -> Self {
        mirror(helper.connection(), cx, |m, c, cx| {
            if let Some(report) = events::crash(&m.connection, &c, m.helper_action.is_some()) {
                m.record(format::now_ms(), report);
            }
            if let Some(report) = events::redundant_tun(&m.connection, &c)
                && m.tun_warnings.insert(format!("{}{}", report.title, report.detail))
            {
                m.record(format::now_ms(), report);
            }
            let reconnected = matches!(c, Connection::Connected { .. }) && !m.connected();
            m.connection = c;
            if reconnected {
                m.check_outdated(cx);
                m.refresh_work_dir(cx);
            }
        });
        mirror(helper.system_proxy(), cx, |m, p, _| {
            if let Some(after) = &p {
                let update = events::system_proxy(m.proxy.as_ref().unwrap_or(&SystemProxyState::default()), after, m.proxy_action.take());
                m.proxy_action = update.pending;
                for report in update.reports {
                    m.record(format::now_ms(), report);
                }
                if let Some((operation, error)) = update.failure {
                    m.fail(operation, error);
                }
            }
            m.proxy = p;
        });
        mirror(core.snapshot(), cx, |m, s, _| m.runtime = s);
        watch_changes(core.connections(), cx);
        let mut settings = profiles.settings();
        // Kept from the first launch on, so a dashboard keeps working across starts.
        let new_secret = settings.overrides.api.secret.is_empty();
        if new_secret {
            settings.overrides.api.secret = profiles::new_secret();
        }
        let mut model = Self {
            connection: helper.connection().borrow().clone(),
            proxy: None,
            proxy_action: None,
            runtime: Snapshot::default(),
            connections: core.connections(),
            logs: core.logs(),
            helper,
            core,
            profiles,
            downloader,
            settings,
            list: Vec::new(),
            busy: false,
            quitting: false,
            quit_dialog: std::rc::Weak::new(),
            message: None,
            bundled: Bundled::locate(),
            bundled_core: None,
            outdated: Outdated::default(),
            helper_action: None,
            updating: HashSet::new(),
            update_errors: HashMap::new(),
            work_dir: None,
            schema: None,
            preview: None,
            digests: HashMap::new(),
            checks: HashMap::new(),
            events: Vec::new(),
            next_event: 0,
            tun_warnings: HashSet::new(),
        };
        if let Some((at, report)) = last_panic.and_then(events::last_panic) {
            model.record(at, report);
        }
        if new_secret {
            model.save_settings();
        }
        model.reload(cx);
        model.check_outdated(cx);
        model.read_bundled_core(cx);
        model.load_schema(cx);
        model.schedule_updates(cx);
        model
    }

    fn record(&mut self, at: i64, report: Report) {
        tracing::warn!(title = report.title, detail = report.detail, "event");
        let Report { level, title, tooltip, detail, log, logs } = report;
        self.events.insert(0, Event { id: self.next_event, at, level, title: title.to_owned(), tooltip, detail, log, logs });
        self.next_event += 1;
    }

    pub fn dismiss_event(&mut self, id: u64, cx: &mut Context<Self>) {
        self.events.retain(|e| e.id != id);
        cx.notify();
    }

    pub fn clear_events(&mut self, cx: &mut Context<Self>) {
        self.events.clear();
        cx.notify();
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
    pub fn clean_work_dir(&mut self, stop: bool, cx: &mut Context<Self>) {
        let stopping = stop.then(|| self.helper.apply(None, &self.settings.overrides, Switches::default()));
        let clean = self.helper.clean_working_directory();
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = async {
                if let Some(stopping) = stopping {
                    stopping.await?;
                }
                clean.await
            }
            .await;
            this.update(cx, |m, cx| {
                m.busy = false;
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
        if !self.running() {
            return Some(true);
        }
        match self.settings.quit {
            QuitAction::Ask => None,
            QuitAction::Stop => Some(true),
            QuitAction::Keep => Some(false),
        }
    }

    pub fn set_quit_action(&mut self, action: QuitAction, cx: &mut Context<Self>) {
        if self.settings.quit != action {
            self.settings.quit = action;
            self.save_settings();
            cx.notify();
        }
    }

    /// With `stop`, quits once the core has stopped and the system settings are restored; the
    /// switches stay with helperd for the next launch. Without a connection there is nothing to
    /// stop. A failed stop keeps the app open with the error. Without `stop`, quits at once and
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
        #[cfg(not(windows))]
        if !self.connected() {
            cx.quit();
            return;
        }
        self.quitting = true;
        self.busy = true;
        self.message = None;
        cx.notify();
        let call = self.connected().then(|| self.helper.suspend());
        let restore = self.helper.restore_system_proxy();
        cx.spawn(async move |this, cx| {
            let result = match call {
                Some(call) => call.await.map(|_| ()),
                None => Ok(()),
            };
            if result.is_ok()
                && let Err(error) = restore.await
            {
                tracing::error!(%error, "restoring system proxy before quit failed");
            }
            this.update(cx, |m, cx| match result {
                Ok(_) => cx.quit(),
                Err(error) => {
                    m.quitting = false;
                    m.busy = false;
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

    pub fn connected(&self) -> bool {
        matches!(self.connection, Connection::Connected { .. })
    }

    /// The target switches helperd keeps; both off while not connected.
    pub fn switches(&self) -> Switches {
        match &self.connection {
            Connection::Connected { status, .. } => status.switches.unwrap_or_default(),
            _ => Switches::default(),
        }
    }

    pub fn system_proxy_on(&self) -> bool {
        self.switches().system_proxy
    }

    pub fn tun_on(&self) -> bool {
        self.switches().tun
    }

    /// What the next start sets, ports as preferred.
    pub fn overrides(&self) -> &Overrides {
        &self.settings.overrides
    }

    /// The port the next start asks for.
    pub fn preferred_proxy_port(&self) -> u16 {
        or(self.settings.overrides.proxy_port, DEFAULT_PROXY_PORT)
    }

    pub fn preferred_api_port(&self) -> u16 {
        or(self.settings.overrides.api.port, DEFAULT_API_PORT)
    }

    /// What the running core was started with, ports as bound.
    pub fn running_overrides(&self) -> Option<&helper_api::proto::Overrides> {
        match &self.connection {
            Connection::Connected { status, .. } if self.running() => status.overrides.as_ref(),
            _ => None,
        }
    }

    /// Where the local proxy listens: the running core's port, else the preferred one.
    pub fn proxy_port(&self) -> u16 {
        self.running_overrides().map_or_else(|| self.preferred_proxy_port(), |o| o.proxy_port as u16)
    }

    /// The core is up or on its way.
    pub fn running(&self) -> bool {
        matches!(
            self.core_state(),
            Some(CoreState::Started | CoreState::Starting | CoreState::Checking | CoreState::Replacing)
        )
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.list = self.profiles.list();
        let selected_exists = self.settings.selected.is_some_and(|id| self.list.iter().any(|p| p.id == id));
        if !selected_exists {
            self.settings.selected = self.list.first().map(|p| p.id);
            self.save_settings();
        }
        self.updating.retain(|id| self.list.iter().any(|p| p.id == *id));
        self.update_errors.retain(|id, _| self.list.iter().any(|p| p.id == *id));
        self.checks.retain(|id, _| self.list.iter().any(|p| p.id == *id));
        self.digests.retain(|id, _| self.list.iter().any(|p| p.id == *id));
        self.refresh_preview(cx);
    }

    /// Lays out the selected profile again if it or its content changed, has the bundled core
    /// check it, then summarizes the other profiles that changed.
    fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        self.lay_out_selected(cx);
        self.refresh_digests(cx);
    }

    fn lay_out_selected(&mut self, cx: &mut Context<Self>) {
        let (Some(schema), Some(id)) = (self.schema.clone(), self.settings.selected) else {
            self.preview = None;
            return;
        };
        let content = match self.profiles.read(id) {
            Ok(content) => content,
            Err(error) => {
                self.preview = Some(Preview { id, content: String::new(), outline: Err(error.to_string()), check: None });
                return;
            }
        };
        if self.preview.as_ref().is_some_and(|p| p.id == id && p.content == content) {
            return;
        }
        let outline = schema.outline(&content).map(Arc::new).map_err(|e| e.to_string());
        let parsed = outline.is_ok();
        let hash = hash(&content);
        let checked = self.checks.get(&id).filter(|(h, _)| *h == hash).map(|(_, result)| result.clone());
        let cached = checked.is_some();
        self.preview = Some(Preview { id, content: content.clone(), outline, check: checked });
        if !parsed || cached {
            return;
        }
        let check = self.checker();
        cx.spawn(async move |this, cx| {
            let checked = content.clone();
            let result = blocking(move || check(&checked)).await;
            this.update(cx, |m, cx| {
                m.checks.insert(id, (hash, result.clone()));
                if let Some(preview) = m.preview.as_mut().filter(|p| p.id == id && p.content == content) {
                    preview.check = Some(result);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Summarizes the profiles whose content changed: the selected one from its preview, the
    /// others on a background thread.
    fn refresh_digests(&mut self, cx: &mut Context<Self>) {
        let Some(schema) = self.schema.clone() else { return };
        let mut stale = Vec::new();
        for profile in &self.list {
            let id = profile.id;
            let content = match self.profiles.read(id) {
                Ok(content) => content,
                Err(error) => {
                    self.digests.insert(id, Digest { hash: 0, summary: Err(error.to_string()) });
                    continue;
                }
            };
            let hash = hash(&content);
            if self.digests.get(&id).is_some_and(|d| d.hash == hash) {
                continue;
            }
            match self.preview.as_ref().filter(|p| p.id == id && p.content == content) {
                Some(preview) => {
                    let summary = preview.outline.as_ref().map(|o| o.summary()).map_err(Clone::clone);
                    self.digests.insert(id, Digest { hash, summary });
                }
                None => stale.push((id, hash, content)),
            }
        }
        if stale.is_empty() {
            return;
        }
        let summarized = blocking(move || {
            stale
                .into_iter()
                .map(|(id, hash, content)| (id, Digest { hash, summary: schema.outline(&content).map(|o| o.summary()).map_err(|e| e.to_string()) }))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let digests = summarized.await;
            this.update(cx, |m, cx| {
                for (id, digest) in digests {
                    if m.list.iter().any(|p| p.id == id) {
                        m.digests.insert(id, digest);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn profile(&self, id: ProfileId) -> Option<&Profile> {
        self.list.iter().find(|p| p.id == id)
    }

    /// The profile a switch starts the core with.
    pub fn selected_profile(&self) -> Option<&Profile> {
        self.settings.selected.and_then(|id| self.profile(id))
    }

    fn save_settings(&mut self) {
        if let Err(error) = self.profiles.save_settings(&self.settings) {
            self.fail("保存设置", error);
        }
    }

    /// Shows a success message for a few seconds.
    fn say(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let message = Message::new(text.into(), None);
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

    fn fail(&mut self, operation: impl Into<SharedString>, error: impl ToString) {
        let operation = operation.into();
        let error = error.to_string();
        tracing::warn!(%operation, %error, "action failed");
        self.message = Some(Message::new(format::spaced(&operation, "失败").into(), Some(error.into())));
    }

    /// Shows an error until it is closed.
    pub fn show_error(&mut self, operation: impl Into<SharedString>, error: impl ToString, cx: &mut Context<Self>) {
        self.fail(operation, error);
        cx.notify();
    }

    /// Closes the toast.
    pub fn dismiss_message(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        cx.notify();
    }

    pub fn dismiss_failure(&mut self, cx: &mut Context<Self>) {
        let call = self.helper.clear_error();
        self.report("关闭", async move { call.await.map(drop) }, cx);
    }

    pub fn select(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        self.settings.selected = Some(id);
        self.save_settings();
        self.refresh_preview(cx);
        cx.notify();
    }

    /// Picks the profile a switch runs; a running core switches to it at once.
    pub fn pick_profile(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        if self.settings.selected == Some(id) {
            return;
        }
        self.select(id, cx);
        if self.running() {
            let name = self.selected_profile().map(|p| p.name.clone()).unwrap_or_default();
            self.apply(self.switches(), true, format!("切换配置 {name}"), None, cx);
        }
    }

    /// Asks for JSON files and imports each as a local profile.
    pub fn import(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("导入".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            this.update(cx, |m, cx| m.import_paths(paths, cx)).ok();
        })
        .detach();
    }

    /// Imports files (picked, or dropped on the window) as local profiles; the first becomes the
    /// selected one.
    pub fn import_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let mut imported = Vec::new();
        for path in paths {
            match self.profiles.import(&path, None) {
                Ok(id) => imported.push(id),
                Err(error) => self.fail(format!("导入 {}", path.display()), error),
            }
        }
        self.reload(cx);
        if let Some(&first) = imported.first() {
            self.settings.selected = Some(first);
            self.save_settings();
        }
        cx.notify();
    }

    /// Creates a profile; a remote one is downloaded first and not created if that fails. The new
    /// profile becomes the selected one (switched to if the core runs, like picking it). Resolves
    /// with what went wrong, for the dialog to show.
    pub fn create(&mut self, request: NewProfile, cx: &mut Context<Self>) -> Task<Result<ProfileId, String>> {
        let name = request.name.trim().to_owned();
        let check = self.checker();
        let content = match request.kind {
            NewKind::Blank => {
                let name = if name.is_empty() { "新配置".to_owned() } else { name };
                let result = self.profiles.create(&name, Source::Local, app_state::profiles::DEFAULT_CONFIG).map_err(|e| e.to_string());
                return Task::ready(self.created(result, cx));
            }
            NewKind::File(path) => {
                let result = self.profiles.import(&path, Some(&name)).map_err(|e| e.to_string());
                return Task::ready(self.created(result, cx));
            }
            NewKind::Remote(settings) => {
                if let Err(error) = remote::check_url(&settings.url) {
                    return Task::ready(Err(error));
                }
                let url = settings.url.trim().to_owned();
                let name = if name.is_empty() { remote::name_from_url(&url).unwrap_or_else(|| "远程配置".into()) } else { name };
                let fetch = self.downloader.fetch(url.clone(), self.download_proxy(), self.core_version());
                (name, RemoteSettings { url, ..settings }, fetch)
            }
        };
        let (name, settings, fetch) = content;
        cx.spawn(async move |this, cx| {
            let text = fetch.await?;
            let text = blocking(move || check(&text).map(|()| text)).await?;
            this.update(cx, |m, cx| {
                let source = Source::Remote(Remote::new(settings.url, settings.auto_update, settings.interval_minutes, format::now_ms()));
                let result = m.profiles.create(&name, source, &text);
                m.created(result.map_err(|e| e.to_string()), cx)
            })
            .map_err(|e| e.to_string())?
        })
    }

    fn created(&mut self, result: Result<ProfileId, String>, cx: &mut Context<Self>) -> Result<ProfileId, String> {
        let id = result?;
        self.reload(cx);
        self.pick_profile(id, cx);
        cx.notify();
        Ok(id)
    }

    /// Renames a profile and changes its remote settings. A new URL is downloaded first and
    /// nothing changes if that fails. Resolves with what went wrong, for the dialog to show.
    pub fn edit(&mut self, id: ProfileId, name: String, remote: Option<RemoteSettings>, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let old = self.profile(id).and_then(Profile::remote).cloned();
        let (Some(old), Some(settings)) = (old, remote) else {
            return Task::ready(self.edited(id, &name, Source::Local, None, cx));
        };
        if let Err(error) = remote::check_url(&settings.url) {
            return Task::ready(Err(error));
        }
        let url = settings.url.trim().to_owned();
        let changed = url != old.url;
        let fetch = changed.then(|| self.downloader.fetch(url.clone(), self.download_proxy(), self.core_version()));
        let source = move |last_updated| Source::Remote(Remote::new(url.clone(), settings.auto_update, settings.interval_minutes, last_updated));
        let Some(fetch) = fetch else {
            return Task::ready(self.edited(id, &name, source(old.last_updated), None, cx));
        };
        let check = self.checker();
        cx.spawn(async move |this, cx| {
            let text = fetch.await?;
            let text = blocking(move || check(&text).map(|()| text)).await?;
            this.update(cx, |m, cx| {
                m.update_errors.remove(&id);
                m.edited(id, &name, source(format::now_ms()), Some(&text), cx)?;
                m.reload_if_running(id, "保存".into(), cx);
                Ok(())
            })
            .map_err(|e| e.to_string())?
        })
    }

    fn edited(&mut self, id: ProfileId, name: &str, source: Source, download: Option<&str>, cx: &mut Context<Self>) -> Result<(), String> {
        self.profiles.edit(id, name, source, download).map_err(|e| e.to_string())?;
        self.reload(cx);
        cx.notify();
        Ok(())
    }

    pub fn read_profile(&self, id: ProfileId) -> Result<String, String> {
        self.profiles.read(id).map_err(|e| e.to_string())
    }

    /// Checks and saves a local profile's content; the running core reloads if it is the
    /// selected one.
    pub fn save_content(&mut self, id: ProfileId, content: String, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let check = self.checker();
        cx.spawn(async move |this, cx| {
            let content = blocking(move || check(&content).map(|()| content)).await?;
            this.update(cx, |m, cx| {
                m.profiles.write(id, &content).map_err(|e| e.to_string())?;
                m.reload(cx);
                m.reload_if_running(id, "保存".into(), cx);
                cx.notify();
                Ok(())
            })
            .map_err(|e| e.to_string())?
        })
    }

    /// Checks a profile's content the way a start would: it parses, and the bundled sing-box (when
    /// there is one) accepts it.
    fn checker(&self) -> impl FnOnce(&str) -> Result<(), String> + Send + 'static {
        let bundled = self.bundled.clone();
        move |content| {
            if !content.trim_start().starts_with('{') {
                return Err("不是 sing-box 配置".into());
            }
            app_state::profiles::validate(content).map_err(|e| e.to_string())?;
            match bundled {
                Some(bundled) => bundled.check_config(content),
                None => Ok(()),
            }
        }
    }

    /// The running core's own proxy, for downloads while it runs; otherwise the downloader
    /// connects directly.
    fn download_proxy(&self) -> Option<String> {
        if self.core_state() != Some(CoreState::Started) {
            return None;
        }
        Some(format!("http://127.0.0.1:{}", self.proxy_port()))
    }

    /// Downloads a remote profile again. `manual` reports a failure as a toast; an automatic
    /// update only records a failure, shown on its row.
    pub fn update_remote(&mut self, id: ProfileId, manual: bool, cx: &mut Context<Self>) {
        let Some(remote) = self.profile(id).and_then(Profile::remote).cloned() else { return };
        if !self.updating.insert(id) {
            return;
        }
        cx.notify();
        let fetch = self.downloader.fetch(remote.url, self.download_proxy(), self.core_version());
        let check = self.checker();
        cx.spawn(async move |this, cx| {
            let result = async {
                let text = fetch.await?;
                blocking(move || check(&text).map(|()| text)).await
            }
            .await;
            this.update(cx, |m, cx| {
                m.updating.remove(&id);
                let result = result.and_then(|text| m.profiles.store_download(id, &text, format::now_ms()).map_err(|e| e.to_string()));
                m.reload(cx);
                let name = m.profile(id).map(|p| p.name.clone()).unwrap_or_default();
                match result {
                    Ok(changed) => {
                        m.update_errors.remove(&id);
                        tracing::info!(name, changed, "updated remote profile");
                        if changed {
                            m.reload_if_running(id, format!("更新 {name}"), cx);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(name, %error, "updating remote profile");
                        m.update_errors.insert(id, UpdateError { at: format::now_ms(), text: error.clone().into() });
                        if manual {
                            m.fail(format!("更新 {name}"), error);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Updates every remote profile.
    pub fn update_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.list.iter().filter(|p| p.remote().is_some()).map(|p| p.id).collect();
        for id in ids {
            self.update_remote(id, true, cx);
        }
    }

    /// Every minute, the remote profiles whose interval has passed update themselves.
    fn schedule_updates(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // Give the helper connection a moment, so a download can use the running core.
            cx.background_executor().timer(Duration::from_secs(5)).await;
            loop {
                let alive = this.update(cx, |m, cx| {
                    let now = format::now_ms();
                    let due: Vec<_> = m
                        .list
                        .iter()
                        .filter(|p| p.remote().is_some_and(|r| r.due(now, m.update_errors.get(&p.id).map(|e| e.at))))
                        .map(|p| p.id)
                        .collect();
                    for id in due {
                        m.update_remote(id, false, cx);
                    }
                    // "3 分钟前" moves on.
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(60)).await;
            }
        })
        .detach();
    }

    /// After a profile's content changed: the core reloads it if it is the one running.
    fn reload_if_running(&mut self, id: ProfileId, operation: String, cx: &mut Context<Self>) {
        if self.settings.selected == Some(id) && self.running() {
            self.apply(self.switches(), true, operation, None, cx);
        }
    }

    /// Copies a profile into a new local one, right after it.
    pub fn duplicate(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        match self.profiles.duplicate(id) {
            Ok(_) => self.reload(cx),
            Err(error) => self.fail("复制为新配置", error),
        }
        cx.notify();
    }

    pub fn place(&mut self, id: ProfileId, place: Place, cx: &mut Context<Self>) {
        if let Err(error) = self.profiles.place(id, place) {
            self.fail("移动", error);
        }
        self.reload(cx);
        cx.notify();
    }

    pub fn remove(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        if let Err(error) = self.profiles.remove(id) {
            self.fail("删除", error);
        }
        self.reload(cx);
        cx.notify();
    }

    /// Saves a profile's content to a file the user picks.
    pub fn export(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let (Some(profile), Ok(content)) = (self.profile(id), self.profiles.read(id)) else { return };
        let path = cx.prompt_for_new_path(&paths::downloads(), Some(&format!("{}.json", profile.name)));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            let result = std::fs::write(&path, content);
            this.update(cx, |m, cx| {
                if let Err(error) = result {
                    m.fail("导出", error);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows a profile's file in Finder or Explorer.
    pub fn reveal_profile(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        if id == DEFAULT_ID {
            return;
        }
        let path = self.profiles.content_path(id);
        match paths::reveal(&path) {
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => {
                self.fail(format!("打开 {}", path.display()), error);
                cx.notify();
            }
        }
    }

    pub fn copy_url(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let Some(url) = self.profile(id).and_then(Profile::remote).map(|r| r.url.clone()) else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        cx.notify();
    }

    /// Sends `switches` with the settings, and with the selected profile when `switch_to` or when no
    /// core runs or starts; otherwise helperd keeps the profile it runs. helperd starts, replaces or
    /// stops the core, and keeps the switches.
    fn apply(&mut self, switches: Switches, switch_to: bool, operation: String, proxy_action: Option<events::ProxyAction>, cx: &mut Context<Self>) {
        let proxy_switch = proxy_action.is_some();
        if proxy_switch {
            self.proxy_action = proxy_action;
        }
        let profile = if !(switches.system_proxy || switches.tun) || !(switch_to || !self.running()) {
            Ok(None)
        } else if let Some(id) = self.settings.selected {
            self.profiles.read(id).map(Some).map_err(|e| e.to_string())
        } else {
            Err("未选择配置".to_owned())
        };
        match profile {
            Ok(profile) => {
                let call = self.helper.apply(profile, &self.settings.overrides, switches);
                self.run(call, operation, cx, move |m, succeeded| {
                    if proxy_switch {
                        m.proxy_action = m.proxy_action.take().and_then(|action| action.applied(succeeded, m.proxy.as_ref()));
                    }
                });
            }
            Err(error) => {
                if proxy_switch {
                    self.proxy_action = None;
                }
                self.fail(operation, error);
                cx.notify();
            }
        }
    }

    /// The system proxy switch; the core runs while it or the tun switch is on.
    pub fn set_system_proxy(&mut self, on: bool, cx: &mut Context<Self>) {
        let switches = Switches { system_proxy: on, ..self.switches() };
        let action = events::ProxyAction::new(on, self.proxy.as_ref());
        self.apply(switches, false, action.operation().into(), Some(action), cx);
    }

    /// The tun switch; a running core is replaced, with the profile it runs and every setting as it
    /// is now.
    pub fn set_tun(&mut self, on: bool, cx: &mut Context<Self>) {
        let switches = Switches { tun: on, ..self.switches() };
        self.apply(switches, false, if on { "开启虚拟网卡" } else { "关闭虚拟网卡" }.into(), None, cx);
    }

    /// The tun inbound's settings: a running core with the tun switch on is replaced right away.
    pub fn set_tun_overrides(&mut self, change: impl FnOnce(&mut app_state::profiles::TunOverrides), cx: &mut Context<Self>) {
        let before = self.settings.overrides.tun.clone();
        self.set_overrides(|o| change(&mut o.tun), cx);
        if self.settings.overrides.tun != before && self.tun_on() && self.running() {
            self.apply(self.switches(), false, "应用虚拟网卡设置".into(), None, cx);
        }
    }

    /// The running core's tun inbound.
    pub fn running_tun(&self) -> Option<&helper_api::proto::TunStatus> {
        match &self.connection {
            Connection::Connected { status, .. } if self.running() => status.tun.as_ref(),
            _ => None,
        }
    }

    /// Takes effect at the next start.
    pub fn set_overrides(&mut self, change: impl FnOnce(&mut Overrides), cx: &mut Context<Self>) {
        let before = self.settings.overrides.clone();
        change(&mut self.settings.overrides);
        if self.settings.overrides != before {
            self.save_settings();
            cx.notify();
        }
    }

    pub fn select_outbound(&mut self, group: &str, item: &str, cx: &mut Context<Self>) {
        let call = self.core.select(group.to_owned(), item.to_owned());
        self.report(format!("选择 {group} {item}"), call, cx);
    }

    pub fn url_test(&mut self, tag: &str, cx: &mut Context<Self>) {
        let call = self.core.url_test(tag.to_owned());
        self.report(format!("测速 {tag}"), call, cx);
    }

    pub fn toggle_group(&mut self, group: &str, cx: &mut Context<Self>) {
        let expanded = self.runtime.groups.iter().any(|g| g.tag == group && g.expanded);
        let call = self.core.set_expanded(group.to_owned(), !expanded);
        self.report(format!("{} {group}", if expanded { "收起" } else { "展开" }), call, cx);
    }

    pub fn set_all_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        let tags: Vec<_> = self.runtime.groups.iter().filter(|g| g.expanded != expanded).map(|g| g.tag.clone()).collect();
        for tag in tags {
            let call = self.core.set_expanded(tag, expanded);
            self.report(if expanded { "全部展开" } else { "全部收起" }, call, cx);
        }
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

    /// Runs a quick core command; only a failure is worth a message.
    fn report(&mut self, operation: impl Into<SharedString>, call: impl Future<Output = Result<(), String>> + 'static, cx: &mut Context<Self>) {
        let operation = operation.into();
        cx.spawn(async move |this, cx| {
            if let Err(error) = call.await {
                this.update(cx, |m, cx| {
                    m.fail(operation, error);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn check_outdated(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = self.bundled.clone() else { return };
        let compared = blocking(move || bundled.compare(&installer::installed_bin()));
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

    fn load_schema(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = self.bundled.clone() else { return };
        let schema = blocking(move || bundled.schema());
        cx.spawn(async move |this, cx| match schema.await {
            Ok(schema) => this
                .update(cx, |m, cx| {
                    m.schema = Some(Arc::new(schema));
                    m.refresh_preview(cx);
                    cx.notify();
                })
                .ok(),
            Err(error) => {
                tracing::warn!(%error, "generating the bundled sing-box's schema");
                None
            }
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
    pub fn install_helper(&mut self, operation: &'static str, cx: &mut Context<Self>) {
        let Some(bundled) = &self.bundled else {
            self.fail(operation, installer::NOT_SHIPPED);
            cx.notify();
            return;
        };
        let bundled = bundled.clone();
        let done = if self.connected() { "GPUI-Box Helper 已更新" } else { "GPUI-Box Helper 已安装" };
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

    /// Shows a log directory in Finder or Explorer.
    pub fn reveal(&mut self, dir: std::path::PathBuf, cx: &mut Context<Self>) {
        match paths::open(&dir) {
            // Reaped off the UI thread; `open` returns once Finder has the request.
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => {
                self.fail(format!("打开 {}", dir.display()), error);
                cx.notify();
            }
        }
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
        operation: impl Into<SharedString>,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, bool) + 'static,
    ) {
        let operation = operation.into();
        self.busy = true;
        self.message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |m, cx| {
                m.busy = false;
                done(m, result.is_ok());
                if let Err(error) = result {
                    m.fail(operation, error);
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
fn hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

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

/// `port`, or `default` for 0.
fn or(port: u16, default: u16) -> u16 {
    if port == 0 { default } else { port }
}

/// This Mac's address on the network the default route goes through. Connecting a UDP socket
/// sends nothing; it only picks the interface.
pub fn lan_ip() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip()).filter(|ip| !ip.is_unspecified())
}
