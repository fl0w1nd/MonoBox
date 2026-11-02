//! The app's state as a GPUI entity: app-state's profiles and helper connection, mirrored into
//! fields the window and the tray render, and the actions both trigger.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use app_state::core::{Connections, Core, Logs, Snapshot};
use app_state::events::{self, Event, Report};
use app_state::helper::{Connection, Helper};
use app_state::installer::{Bundled, Outdated};
use app_state::outline::{Outline, Schema, Summary};
use app_state::format;
use app_state::profiles::{DEFAULT_API_PORT, DEFAULT_PROXY_PORT, Overrides, Profile, ProfileId, Profiles, Settings};
use app_state::remote::{Downloader, Updates};
use gpui_kit::{Context, SharedString};
use helper_api::proto::{CoreState, Switches, SystemProxyState, WorkingDirectory};
use tokio::sync::watch;

mod helper;
mod preview;
mod profiles;

pub struct Model {
    helper: Helper,
    core: Core,
    profiles: Profiles,
    downloader: Downloader,
    pub settings: Settings,
    /// The default-route interface address, refreshed every ten seconds.
    pub lan_ip: Option<std::net::IpAddr>,
    pub list: Vec<Profile>,
    pub connection: Connection,
    /// `None` while no system proxy state is available.
    pub proxy: Option<SystemProxyState>,
    last_proxy: Option<SystemProxyState>,
    proxy_action: Option<events::ProxyAction>,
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
    /// Remote downloads in flight and the last failure of each profile.
    pub updates: Updates,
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
            let update = events::observe_system_proxy(&mut m.last_proxy, p.as_ref(), m.proxy_action.take());
            m.proxy_action = update.pending;
            for report in update.reports {
                m.record(format::now_ms(), report);
            }
            if let Some((operation, error)) = update.failure {
                m.fail(operation, error);
            }
            m.proxy = p;
        });
        mirror(core.snapshot(), cx, |m, s, _| m.runtime = s);
        watch_changes(core.connections(), cx);
        let mut settings = profiles.settings();
        // Kept from the first launch on, so a dashboard keeps working across starts.
        let new_secret = settings.overrides.api.secret.is_empty();
        if new_secret {
            settings.overrides.api.secret = app_state::profiles::new_secret();
        }
        let mut model = Self {
            connection: helper.connection().borrow().clone(),
            proxy: None,
            last_proxy: None,
            proxy_action: None,
            runtime: Snapshot::default(),
            connections: core.connections(),
            logs: core.logs(),
            helper,
            core,
            profiles,
            downloader,
            settings,
            lan_ip: app_state::paths::lan_ip(),
            list: Vec::new(),
            busy: false,
            quitting: false,
            quit_dialog: std::rc::Weak::new(),
            message: None,
            bundled: Bundled::locate(),
            bundled_core: None,
            outdated: Outdated::default(),
            helper_action: None,
            updates: Updates::default(),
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
        model.watch_lan_ip(cx);
        model
    }

    fn watch_lan_ip(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(10)).await;
                let ip = cx.background_executor().spawn(async { app_state::paths::lan_ip() }).await;
                if this.update(cx, |m, cx| {
                    if m.lan_ip != ip {
                        m.lan_ip = ip;
                        cx.notify();
                    }
                }).is_err() {
                    return;
                }
            }
        })
        .detach();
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

    /// The running core's tun inbound.
    pub fn running_tun(&self) -> Option<&helper_api::proto::TunStatus> {
        match &self.connection {
            Connection::Connected { status, .. } if self.running() => status.tun.as_ref(),
            _ => None,
        }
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

fn hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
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

/// `port`, or `default` for 0.
fn or(port: u16, default: u16) -> u16 {
    if port == 0 { default } else { port }
}
