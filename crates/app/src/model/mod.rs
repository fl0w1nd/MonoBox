//! The app's state as a GPUI entity: app-state's profiles and helper connection, mirrored into
//! fields the window and the tray render, and the actions both trigger.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use app_state::core::{Connections, Core, Logs, Metrics, Snapshot, Tailscale, Traffic};
use app_state::events::{Events, Switch};
use app_state::last_panic::LastPanic;
use app_state::proxy_switch;
use app_state::helper::{Connection, Helper};
use app_state::installer::Bundled;
use app_state::outline::{Outline, Schema, Summary};
use app_state::format;
use app_state::{Error, ErrorKind};
use app_state::profiles::{DEFAULT_API_PORT, DEFAULT_PROXY_PORT, Overrides, Profile, ProfileId, Profiles, Settings};
use app_state::remote::{Downloader, ProviderUsages, Updates};
use gpui_kit::{Context, SharedString, Task};
use helper_api::proto::{CoreState, Switches, SystemProxyState, WorkingDirectory};
use tokio::sync::watch;

mod check;
mod helper;
mod preview;
mod profiles;
mod tailscale;
mod tools;

pub struct Model {
    helper: Helper,
    core: Core,
    profiles: Profiles,
    downloader: Downloader,
    pub settings: Settings,
    /// `settings.json` could not be read or is not a JSON object: the defaults are in use, the
    /// file is left as it is and nothing is saved over it until the next launch. Shown until then.
    pub settings_error: Option<Error>,
    /// This computer's interface addresses ([`app_state::paths::interface_addresses`]); refreshed
    /// every ten seconds.
    interface_addresses: Vec<app_state::paths::InterfaceAddress>,
    pub list: Vec<Profile>,
    pub connection: Connection,
    /// `None` while no system proxy state is available.
    pub proxy: Option<SystemProxyState>,
    /// Groups, nodes and mode of the running core; empty while none runs.
    pub runtime: Snapshot,
    /// The core's traffic samples, connection table and log, borrowed when rendering. Their
    /// changes notify the views that watch them, without notifying the model.
    pub metrics: watch::Receiver<Metrics>,
    pub connections: watch::Receiver<Connections>,
    pub logs: watch::Receiver<Logs>,
    /// Tailscale endpoints of the running core, and Taildrop sends.
    pub tailscale: Tailscale,
    /// Quitting waits for the core to stop.
    quitting: bool,
    /// Alive while the quit dialog is open (the dialog holds the other end).
    pub quit_dialog: std::rc::Weak<()>,
    /// Files sent from Explorer's menu, until sent or the dialog closes.
    #[cfg(windows)]
    pub taildrop_outbox: app_state::taildrop_menu::Outbox,
    /// Alive while the Taildrop send dialog is open (the dialog holds the other end).
    #[cfg(windows)]
    pub taildrop_dialog: std::rc::Weak<()>,
    /// Result of the last action, shown as a toast.
    pub message: Option<Message>,
    /// The helper, sing-box and the install script inside the app bundle.
    pub bundled: Option<Bundled>,
    /// The bundled sing-box's version, once known.
    pub bundled_core_version: Option<String>,
    /// The installed sing-box is the bundled file: true only once a comparison shows it.
    pub installed_core_is_bundled: bool,
    /// The administrator dialog or an elevated helper operation is running.
    pub helper_action: Option<HelperAction>,
    /// Remote downloads in flight and the last failure of each profile.
    pub updates: Updates<Task<()>>,
    /// What each profile's remote providers report to the GUI's own requests.
    pub provider_usages: ProviderUsages,
    /// The core's working directory, once asked (core page); `None` while not connected.
    pub work_dir: Option<Result<WorkingDirectory, Error>>,
    /// The request for `work_dir` in flight, replaced by the next and dropped on connecting or
    /// disconnecting: a dropped one changes nothing.
    work_dir_request: Option<Task<()>>,
    /// Taken in turn by exports, so writes to one file land in the order they were asked for.
    export_lock: Arc<tokio::sync::Mutex<()>>,
    /// The bundled core's configuration schema, once generated.
    schema: Option<Arc<Schema>>,
    /// The selected profile laid out by that schema, and whether the core accepts it.
    pub preview: Option<Preview>,
    scans: preview::Scans,
    /// The previewed content's `sing-box check`, dropped when the preview changes: one that has
    /// not started never does.
    preview_check: Option<Task<()>>,
    /// Shared by every `sing-box check`, which run this many at a time.
    check_permits: Arc<tokio::sync::Semaphore>,
    /// What each profile holds, by that schema.
    pub digests: HashMap<ProfileId, Digest>,
    /// The last `sing-box check` of each profile, by content hash.
    checks: HashMap<ProfileId, (u64, Result<(), Error>)>,
    /// Events that ended (the event capsule).
    pub events: Events,
    /// The GUI's panic in its last run, if it had one (system page).
    pub last_panic: Option<LastPanic>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HelperAction {
    Install,
    Uninstall,
    Restart,
}

/// What installing the bundled helper does, given the helper's connection: the button's label,
/// the operation's name and the message once it succeeds all follow from it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    Install,
    Update,
    Reinstall,
}

impl InstallKind {
    pub fn of(connection: &Connection) -> Self {
        match connection {
            Connection::EndpointMissing => Self::Install,
            Connection::ExecutableHashMismatch { .. } => Self::Update,
            _ => Self::Reinstall,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Install => "安装",
            Self::Update => "更新",
            Self::Reinstall => "重新安装",
        }
    }

    pub fn operation(self) -> &'static str {
        match self {
            Self::Install => "安装 GPUI-Box Helper",
            Self::Update => "更新 GPUI-Box Helper",
            Self::Reinstall => "重新安装 GPUI-Box Helper",
        }
    }

    pub fn done(self) -> &'static str {
        match self {
            Self::Install => "GPUI-Box Helper 已安装",
            Self::Update => "GPUI-Box Helper 已更新",
            Self::Reinstall => "GPUI-Box Helper 已重新安装",
        }
    }
}

#[derive(Clone)]
pub struct Preview {
    pub id: ProfileId,
    content: Arc<str>,
    hash: u64,
    pub outline: Result<Arc<Outline>, Error>,
    /// `None` while `sing-box check` runs.
    pub check: Option<Result<(), Error>>,
}

pub struct Digest {
    /// Of the content it was made from.
    hash: u64,
    pub summary: Result<Summary, Error>,
}

/// What the new-profile dialog asks for.
pub struct NewProfile {
    /// Empty: named after the file or the URL's host.
    pub name: String,
    pub kind: NewKind,
}

pub enum NewKind {
    /// Local, starting from the built-in profile.
    Default,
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
    /// A success, or `{operation}失败`.
    pub text: SharedString,
    pub error: Option<Error>,
    /// Tells a message from an earlier one with the same text, so the toast enters again.
    pub id: u64,
}

impl Message {
    fn new(text: SharedString, error: Option<Error>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self { text, error, id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }
}

impl Model {
    /// `last_panic`: what the panic hook left from the last run.
    pub fn new(helper: Helper, core: Core, profiles: Profiles, downloader: Downloader, last_panic: Option<&str>, cx: &mut Context<Self>) -> Self {
        mirror(helper.connection(), cx, |m, c, cx| {
            let was_connected = m.connected();
            m.connection = c;
            if m.connected() != was_connected {
                m.work_dir = None;
                m.work_dir_request = None;
                if m.connected() {
                    m.compare_installed_core(cx);
                    m.refresh_work_dir(cx);
                }
            }
        });
        mirror(helper.system_proxy(), cx, |m, p, _| m.proxy = p);
        mirror(helper.config_failure(), cx, |m, failure, _| {
            if let Some(error) = failure {
                m.fail("应用配置", error);
            }
        });
        mirror(helper.events(), cx, |m, items, _| m.events.set_helper(items.as_ref()));
        mirror(helper.local_events(), cx, |m, items, _| m.events.set_local(&items));
        mirror(core.snapshot(), cx, |m, s, _| m.runtime = s);
        mirror(core.tailscale(), cx, |m, t, _| {
            let failures: Vec<(String, Error)> = t.new_failures(&m.tailscale).filter_map(|s| Some((s.peer.clone(), s.error.clone()?))).collect();
            for (peer, error) in failures {
                m.fail(format!("发送到 {peer}"), error);
            }
            m.tailscale = t;
        });
        let (settings, settings_error) = match profiles.settings() {
            Ok(loaded) => {
                for field in &loaded.defaulted {
                    tracing::warn!(%field, "settings field not readable; using its default");
                }
                (loaded.settings, None)
            }
            Err(error) => {
                match &error {
                    app_state::profiles::Error::MalformedSettings { .. } => tracing::error!(%error, "settings file malformed; using the defaults, not saving over it"),
                    _ => tracing::error!(%error, "settings file not readable; using the defaults, not saving over it"),
                }
                (Settings::default(), Some(Error::from(error)))
            }
        };
        let mut model = Self {
            connection: helper.connection().borrow().clone(),
            proxy: None,
            runtime: Snapshot::default(),
            metrics: core.metrics(),
            connections: core.connections(),
            logs: core.logs(),
            tailscale: Tailscale::default(),
            helper,
            core,
            profiles,
            downloader,
            settings,
            settings_error,
            interface_addresses: app_state::paths::interface_addresses(),
            list: Vec::new(),
            quitting: false,
            quit_dialog: std::rc::Weak::new(),
            #[cfg(windows)]
            taildrop_outbox: Default::default(),
            #[cfg(windows)]
            taildrop_dialog: std::rc::Weak::new(),
            message: None,
            bundled: Bundled::locate(),
            bundled_core_version: None,
            installed_core_is_bundled: false,
            helper_action: None,
            updates: Updates::default(),
            provider_usages: ProviderUsages::default(),
            work_dir: None,
            work_dir_request: None,
            export_lock: Arc::default(),
            schema: None,
            preview: None,
            scans: preview::Scans::default(),
            preview_check: None,
            check_permits: check::Checker::permits(),
            digests: HashMap::new(),
            checks: HashMap::new(),
            events: Events::default(),
            last_panic: last_panic.and_then(app_state::last_panic::parse),
        };
        // Kept from the first launch on, so a dashboard keeps working across starts.
        if model.settings_error.is_none() && model.settings.overrides.api.secret.is_empty() {
            model.update_settings(|s| s.overrides.api.secret = app_state::profiles::new_secret(), cx);
        }
        #[cfg(windows)]
        model.sync_taildrop_menu(cx);
        model.reload(cx);
        model.compare_installed_core(cx);
        model.read_bundled_core(cx);
        model.load_schema(cx);
        model.schedule_updates(cx);
        model.watch_interface_addresses(cx);
        model
    }

    fn watch_interface_addresses(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(10)).await;
                let addresses = cx.background_executor().spawn(async { app_state::paths::interface_addresses() }).await;
                if this.update(cx, |m, cx| {
                    if m.interface_addresses != addresses {
                        m.interface_addresses = addresses;
                        cx.notify();
                    }
                }).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// The addresses other devices reach this computer at: its interface addresses outside the
    /// running tun inbound.
    pub fn lan_addresses(&self) -> Vec<app_state::paths::InterfaceAddress> {
        let tunnel = self.running_tun().map_or(&[][..], |tun| tun.address.as_slice());
        app_state::paths::lan_addresses(&self.interface_addresses, tunnel)
    }

    /// Events that ended since the list was last opened.
    pub fn unread_events(&self) -> usize {
        self.events.unread(self.settings.events_seen)
    }

    /// The list was opened: everything in it has been seen.
    pub fn mark_events_seen(&mut self, cx: &mut Context<Self>) {
        let Some(latest_end_time_ms) = self.events.latest_end_time_ms().filter(|end| *end > self.settings.events_seen) else { return };
        self.update_settings(|s| s.events_seen = latest_end_time_ms, cx);
    }

    /// The traffic samples, while they are of the session [`Self::runtime`] is from.
    pub fn current_metrics(&self) -> Option<watch::Ref<'_, Metrics>> {
        let metrics = self.metrics.borrow();
        (metrics.session.is_some() && metrics.session == self.runtime.session).then_some(metrics)
    }

    /// The latest traffic sample of the session [`Self::runtime`] is from.
    pub fn traffic(&self) -> Option<Traffic> {
        self.current_metrics()?.traffic
    }

    pub fn core_state(&self) -> Option<CoreState> {
        match &self.connection {
            Connection::Connected { status, .. } => Some(status.state()),
            _ => None,
        }
    }

    /// The installed sing-box's version: the one the helper reports when it has reported one, else
    /// the bundled one's when the installed binary is byte-identical to it.
    pub fn core_version(&self) -> Option<String> {
        match &self.connection {
            Connection::Connected { status, .. } if !status.core_version.is_empty() => Some(status.core_version.clone()),
            Connection::Connected { .. } if self.installed_core_is_bundled => self.bundled_core_version.clone(),
            _ => None,
        }
    }

    /// The core version the User-Agent of a profile download or a provider request names: the
    /// installed core's when known, else the bundled one's, which is what the helper installs.
    pub fn agent_core_version(&self) -> Option<String> {
        self.core_version().or_else(|| self.bundled_core_version.clone())
    }

    pub fn connected(&self) -> bool {
        matches!(self.connection, Connection::Connected { .. })
    }

    /// The target switches helperd keeps; both off while not connected.
    pub fn desired_switches(&self) -> Switches {
        match &self.connection {
            Connection::Connected { status, .. } => status.desired_switches.unwrap_or_default(),
            _ => Switches::default(),
        }
    }

    pub fn system_proxy_on(&self) -> bool {
        self.desired_switches().system_proxy
    }

    /// What the tray icon shows.
    pub fn tray_icon(&self) -> app_state::tray::IconState {
        let (_, health) = app_state::helper::status_line(&self.connection);
        let problem = !self.events.problems(Switch::SystemProxy).is_empty() || !self.events.problems(Switch::Tun).is_empty();
        app_state::tray::IconState::new(health, self.is_starting_or_running(), problem)
    }

    /// What the system proxy switch shows.
    pub fn system_proxy_status(&self) -> proxy_switch::SystemProxyStatus {
        proxy_switch::SystemProxyStatus::new(self.system_proxy_on(), self.proxy.as_ref())
    }

    pub fn tun_on(&self) -> bool {
        self.desired_switches().tun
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

    /// The helper's status while connected.
    fn status(&self) -> Option<&helper_api::proto::Status> {
        match &self.connection {
            Connection::Connected { status, .. } => Some(status),
            _ => None,
        }
    }

    /// What the running core was started with, ports as bound; its API endpoint is
    /// [`Self::running_api`].
    pub fn running_overrides(&self) -> Option<&helper_api::proto::Overrides> {
        self.status()?.overrides.as_ref()
    }

    pub fn running_api(&self) -> Option<&helper_api::proto::ApiEndpoint> {
        self.status()?.api.as_ref()
    }

    /// Where the local proxy listens: the running core's port, else the preferred one.
    pub fn proxy_port(&self) -> u16 {
        self.running_overrides().map_or_else(|| self.preferred_proxy_port(), |o| o.proxy_port as u16)
    }

    /// What a page without data from the core shows: whether a core runs or is on its way.
    pub fn awaiting_core(&self) -> &'static str {
        if self.is_starting_or_running() { "加载中…" } else { "核心未运行" }
    }

    /// The core is up or on its way.
    pub fn is_starting_or_running(&self) -> bool {
        matches!(
            self.core_state(),
            Some(CoreState::Running | CoreState::Starting | CoreState::CheckingConfig | CoreState::Replacing)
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

    /// A request for a core session that is gone did not run and is not shown.
    fn fail(&mut self, operation: impl Into<SharedString>, error: impl Into<Error>) {
        let operation = operation.into();
        let error = error.into();
        if error.kind() == &ErrorKind::Superseded {
            tracing::debug!(%operation, "superseded");
            return;
        }
        tracing::warn!(%operation, %error, "action failed");
        self.message = Some(Message::new(format::spaced(&operation, "失败").into(), Some(error)));
    }

    /// Shows an error until it is closed.
    pub fn show_error(&mut self, operation: impl Into<SharedString>, error: impl Into<Error>, cx: &mut Context<Self>) {
        self.fail(operation, error);
        cx.notify();
    }

    /// Closes the toast.
    pub fn dismiss_message(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        cx.notify();
    }

    pub fn dismiss_failure(&mut self, cx: &mut Context<Self>) {
        let call = self.helper.reset_failed();
        self.report("关闭", call, cx);
    }

    /// The running core's tun inbound.
    pub fn running_tun(&self) -> Option<&helper_api::proto::TunStatus> {
        self.status()?.tun.as_ref()
    }

    /// Runs a quick core command; only a failure is worth a message.
    fn report(&mut self, operation: impl Into<SharedString>, call: impl Future<Output = Result<(), Error>> + 'static, cx: &mut Context<Self>) {
        self.reported(operation, call, cx).detach();
    }

    /// Runs a quick core command as [`Self::report`] does; the task ends with whether it succeeded.
    fn reported(&mut self, operation: impl Into<SharedString>, call: impl Future<Output = Result<(), Error>> + 'static, cx: &mut Context<Self>) -> Task<bool> {
        let operation = operation.into();
        cx.spawn(async move |this, cx| {
            let Err(error) = call.await else { return true };
            this.update(cx, |m, cx| {
                m.fail(operation, error);
                cx.notify();
            })
            .ok();
            false
        })
    }
}

/// What a file dialog answers: the pick, or `None` when it was cancelled or went away. A dialog
/// the system could not show is an error; one that ended because the main window closed (on
/// Windows, the window owns it) is a cancellation.
pub async fn dialog_answer<T, E: std::fmt::Display, C>(
    answer: impl Future<Output = Result<Result<Option<T>, E>, C>>,
    cx: &gpui_kit::AsyncApp,
) -> Result<Option<T>, Error> {
    let answer = answer.await;
    let window_open = cx.update(|cx| crate::main_window(cx).is_some());
    dialog_pick(answer, window_open)
}

fn dialog_pick<T, E: std::fmt::Display, C>(answer: Result<Result<Option<T>, E>, C>, window_open: bool) -> Result<Option<T>, Error> {
    match answer {
        Ok(Ok(pick)) => Ok(pick),
        Ok(Err(error)) if window_open => Err(Error::other(error.to_string())),
        Ok(Err(_)) | Err(_) => Ok(None),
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

/// `port`, or `default` for 0.
fn or(port: u16, default: u16) -> u16 {
    if port == 0 { default } else { port }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dialog_that_failed_is_an_error_and_a_cancelled_one_is_nothing() {
        type Answer = Result<Result<Option<u8>, &'static str>, ()>;
        assert_eq!(dialog_pick(Answer::Ok(Ok(Some(1))), true).unwrap(), Some(1));
        assert_eq!(dialog_pick(Answer::Ok(Ok(None)), true).unwrap(), None);
        assert_eq!(dialog_pick(Answer::Err(()), true).unwrap(), None);
        assert_eq!(dialog_pick(Answer::Ok(Err("COM failure")), true).unwrap_err().text(), "COM failure");
        // Its window closed.
        assert_eq!(dialog_pick(Answer::Ok(Err("dialog owner has closed")), false).unwrap(), None);
    }
}
