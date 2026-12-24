use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use app_state::agent::{Agent, Library, LibraryRead, Sources};
use app_state::check::Checker;
use app_state::core::{Connections, Core, Logs, Metrics, Snapshot, Tailscale, Traffic};
use app_state::events::{Events, Switch};
use app_state::last_panic::LastPanic;
use app_state::proxy_switch;
use app_state::helper::{Connection, Helper};
use app_state::installer::Bundled;
use app_state::launch::{Launches, Stage};
use app_state::startup::StartupLog;
use app_state::outline::{Outline, Schema, Summary};
use app_state::format;
use app_state::{Error, ErrorKind, blocking};
use app_state::profiles::{DEFAULT_API_PORT, DEFAULT_PROXY_PORT, Overrides, Profile, ProfileId, Profiles, Settings};
use app_state::remote::{Downloader, ProviderUsages, Updates};
use app_state::updater::Updater;
use gpui_kit::{Context, SharedString, Task};
use helper_api::proto::{CoreState, SystemProxyState, WorkingDirectory};
use tokio::sync::watch;

mod agent;
mod backup;
mod diagnostics;
mod helper;
mod preview;
mod profiles;
mod service_status;
mod tailscale;
mod tools;
mod update;

pub use update::{AppUpdate, Download, Shown};

pub struct Model {
    tokio: tokio::runtime::Handle,
    helper: Helper,
    core: Core,
    profiles: Profiles,
    downloader: Downloader,
    pub settings: Settings,
    pub settings_error: Option<Error>,
    pub launch_at_login: Option<bool>,
    interface_addresses: Vec<app_state::paths::InterfaceAddress>,
    pub list: Vec<Profile>,
    pub connection: Connection,
    pub proxy: Option<SystemProxyState>,
    pub runtime: Snapshot,
    service_status: service_status::ServiceStatus,
    pub metrics: watch::Receiver<Metrics>,
    pub connections: watch::Receiver<Connections>,
    pub logs: watch::Receiver<Logs>,
    pub startup: watch::Receiver<StartupLog>,
    launches: Launches,
    pub tailscale: Tailscale,
    quitting: bool,
    auto_run_pending: bool,
    failed_switches: (bool, bool),
    pub quit_dialog: std::rc::Weak<()>,
    pub update_dialog: std::rc::Weak<()>,
    #[cfg(windows)]
    pub taildrop_outbox: app_state::taildrop_menu::Outbox,
    #[cfg(windows)]
    pub taildrop_dialog: std::rc::Weak<()>,
    pub message: Option<Message>,
    pub bundled: Option<Bundled>,
    pub bundled_core_version: Option<String>,
    pub helper_action: Option<HelperAction>,
    pub updates: Updates<Task<()>>,
    pub provider_usages: ProviderUsages,
    pub work_dir: Option<Result<WorkingDirectory, Error>>,
    work_dir_request: Option<Task<()>>,
    export_lock: Arc<tokio::sync::Mutex<()>>,
    schema: Option<Arc<Schema>>,
    agent: Agent,
    pub preview: Option<Preview>,
    scans: preview::Scans,
    preview_check: Option<Task<()>>,
    checker: Checker,
    pub digests: HashMap<ProfileId, Digest>,
    checks: HashMap<ProfileId, (u64, Result<(), Error>)>,
    pub events: Events,
    pub last_panic: Option<LastPanic>,
    pub app_update: AppUpdate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HelperAction {
    Install,
    Uninstall,
    Restart,
}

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
            Connection::Mismatch => Self::Update,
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
            Self::Install => "安装 MonoBox Helper",
            Self::Update => "更新 MonoBox Helper",
            Self::Reinstall => "重新安装 MonoBox Helper",
        }
    }

    pub fn done(self) -> &'static str {
        match self {
            Self::Install => "MonoBox Helper 已安装",
            Self::Update => "MonoBox Helper 已更新",
            Self::Reinstall => "MonoBox Helper 已重新安装",
        }
    }
}

#[derive(Clone)]
pub struct Preview {
    pub id: ProfileId,
    content: Arc<str>,
    hash: u64,
    pub outline: Result<Arc<Outline>, Error>,
    pub check: Option<Result<(), Error>>,
}

pub struct Digest {
    hash: u64,
    pub summary: Result<Summary, Error>,
}

pub struct NewProfile {
    pub name: String,
    pub kind: NewKind,
}

pub enum NewKind {
    Default,
    File(PathBuf),
    Remote(RemoteSettings),
}

pub struct RemoteSettings {
    pub url: String,
    pub auto_update: bool,
    pub interval_minutes: u32,
}

#[derive(Clone)]
pub struct Message {
    pub text: SharedString,
    pub error: Option<Error>,
    pub id: u64,
}

impl Message {
    fn new(text: SharedString, error: Option<Error>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self { text, error, id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }
}

impl Model {
    pub fn new(helper: Helper, core: Core, profiles: Profiles, runtime: &tokio::runtime::Handle, last_panic: Option<&str>, cx: &mut Context<Self>) -> Self {
        mirror(helper.connection(), cx, |m, c, cx| {
            let was_connected = m.connected();
            let follow = follow_connection(&m.connection, &c);
            let service_route = m.service_route();
            let profile = m.running_profile_id();
            m.connection = c;
            if m.service_route() != service_route || m.running_profile_id() != profile {
                m.service_status.invalidate();
            }
            m.observe_launch(cx);
            m.follow_connection(follow, cx);
            if m.connected() != was_connected {
                m.work_dir = None;
                m.work_dir_request = None;
                if m.connected() {
                    m.refresh_work_dir(cx);
                }
            }
        });
        let bundled = Bundled::locate();
        let checker = Checker::new(bundled.clone());
        let (library, library_reads) = tokio::sync::mpsc::unbounded_channel();
        let agent = Agent::spawn(runtime, bundled.as_ref().map(Bundled::docs), Sources::new(&helper, &core, library, checker.clone()));
        serve_library(library_reads, cx);
        mirror(agent.failure(), cx, |m, error, _| {
            if let Some(error) = error {
                m.fail(agent::START_AGENT, error);
            }
        });
        mirror(helper.system_proxy(), cx, |m, p, _| m.proxy = p);
        mirror(helper.events(), cx, |m, items, _| m.events.set_helper(items.as_ref()));
        mirror(helper.local_events(), cx, |m, items, _| m.events.set_local(&items));
        mirror(core.snapshot(), cx, |m, snapshot, _| {
            if app_state::service_status::route_changed(&m.runtime, &snapshot) {
                m.service_status.invalidate();
            }
            m.runtime = snapshot;
        });
        mirror(core.tailscale(), cx, |m, t, _| {
            if service_status::exit_nodes_changed(&m.tailscale, &t) {
                m.service_status.invalidate();
            }
            let failures: Vec<(String, Error)> = t.new_failures(&m.tailscale).filter_map(|s| Some((s.peer.clone(), s.error.clone()?))).collect();
            for (peer, error) in failures {
                m.fail(format!("发送到 {peer}"), error);
            }
            m.tailscale = t;
        });
        let (settings, settings_error) = match profiles.settings() {
            Ok(settings) => (settings, None),
            Err(error) => {
                match &error {
                    app_state::profiles::Error::MalformedSettings { .. } => tracing::error!(%error, "settings file malformed; using the defaults, not saving over it"),
                    _ => tracing::error!(%error, "settings file not readable; using the defaults, not saving over it"),
                }
                (Settings::default(), Some(Error::from(error)))
            }
        };
        let mut model = Self {
            tokio: runtime.clone(),
            connection: helper.connection().borrow().clone(),
            proxy: None,
            runtime: Snapshot::default(),
            service_status: service_status::ServiceStatus::new(runtime),
            metrics: core.metrics(),
            connections: core.connections(),
            logs: core.logs(),
            startup: helper.startup_output(),
            launches: Launches::default(),
            tailscale: Tailscale::default(),
            helper,
            core,
            profiles,
            downloader: Downloader::new(runtime),
            settings,
            settings_error,
            launch_at_login: helper::read_launch_at_login(),
            interface_addresses: app_state::paths::interface_addresses(),
            list: Vec::new(),
            quitting: false,
            auto_run_pending: false,
            failed_switches: (false, false),
            quit_dialog: std::rc::Weak::new(),
            update_dialog: std::rc::Weak::new(),
            #[cfg(windows)]
            taildrop_outbox: Default::default(),
            #[cfg(windows)]
            taildrop_dialog: std::rc::Weak::new(),
            message: None,
            bundled,
            bundled_core_version: None,
            helper_action: None,
            updates: Updates::default(),
            provider_usages: ProviderUsages::default(),
            work_dir: None,
            work_dir_request: None,
            export_lock: Arc::default(),
            schema: None,
            agent,
            preview: None,
            scans: preview::Scans::default(),
            preview_check: None,
            checker,
            digests: HashMap::new(),
            checks: HashMap::new(),
            events: Events::default(),
            last_panic: last_panic.and_then(app_state::last_panic::parse),
            app_update: AppUpdate::new(Updater::new(runtime)),
        };
        if model.settings.auto_run {
            model.auto_run_pending = model.switched_on();
        } else {
            model.update_settings(|s| (s.system_proxy, s.tun) = (false, false), cx);
        }
        model.follow_system_proxy_switch();
        model.fill_empty_secrets(cx);
        #[cfg(windows)]
        model.sync_taildrop_menu(cx);
        model.reload(cx);
        model.read_bundled_core(cx);
        model.load_schema(cx);
        model.schedule_updates(cx);
        model.schedule_update_checks(cx);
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
                        m.service_status.invalidate();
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

    pub fn lan_addresses(&self) -> Vec<app_state::paths::InterfaceAddress> {
        let tunnel = self.running_tun().map_or(&[][..], |tun| tun.address.as_slice());
        app_state::paths::lan_addresses(&self.interface_addresses, tunnel)
    }

    pub fn unread_events(&self) -> usize {
        self.events.unread(self.settings.events_seen)
    }

    pub fn mark_events_seen(&mut self, cx: &mut Context<Self>) {
        let Some(latest_end_time_ms) = self.events.latest_end_time_ms().filter(|end| *end > self.settings.events_seen) else { return };
        self.update_settings(|s| s.events_seen = latest_end_time_ms, cx);
    }

    pub fn current_metrics(&self) -> Option<watch::Ref<'_, Metrics>> {
        let metrics = self.metrics.borrow();
        (metrics.session.is_some() && metrics.session == self.runtime.session).then_some(metrics)
    }

    pub fn traffic(&self) -> Option<Traffic> {
        self.current_metrics()?.traffic
    }

    pub fn core_state(&self) -> Option<CoreState> {
        match &self.connection {
            Connection::Connected { status, .. } => Some(status.state()),
            _ => None,
        }
    }

    pub fn core_version(&self) -> Option<String> {
        match &self.connection {
            Connection::Connected { status, .. } if !status.core_version.is_empty() => Some(status.core_version.clone()),
            Connection::Connected { .. } if self.bundled.is_some() => self.bundled_core_version.clone(),
            _ => None,
        }
    }

    pub fn agent_core_version(&self) -> Option<String> {
        self.core_version().or_else(|| self.bundled_core_version.clone())
    }

    pub fn connected(&self) -> bool {
        matches!(self.connection, Connection::Connected { .. })
    }

    pub fn system_proxy_on(&self) -> bool {
        self.settings.system_proxy
    }

    pub fn switched_on(&self) -> bool {
        self.settings.system_proxy || self.settings.tun
    }

    pub fn tray_icon(&self) -> app_state::tray::IconState {
        let (_, health) = app_state::helper::status_line(&self.connection);
        let problem = !self.events.problems(Switch::SystemProxy).is_empty() || !self.events.problems(Switch::Tun).is_empty();
        app_state::tray::IconState::new(health, self.is_starting_or_running(), problem)
    }

    pub fn system_proxy_status(&self) -> proxy_switch::SystemProxyStatus {
        proxy_switch::SystemProxyStatus::new(self.system_proxy_on(), self.proxy.as_ref())
    }

    pub fn tun_on(&self) -> bool {
        self.settings.tun
    }

    pub fn overrides(&self) -> &Overrides {
        &self.settings.overrides
    }

    pub fn preferred_proxy_port(&self) -> u16 {
        or(self.settings.overrides.proxy_port, DEFAULT_PROXY_PORT)
    }

    pub fn preferred_api_port(&self) -> u16 {
        or(self.settings.overrides.api.port, DEFAULT_API_PORT)
    }

    fn status(&self) -> Option<&helper_api::proto::Status> {
        match &self.connection {
            Connection::Connected { status, .. } => Some(status),
            _ => None,
        }
    }

    pub fn running_overrides(&self) -> Option<&helper_api::proto::Overrides> {
        self.status()?.overrides.as_ref()
    }

    pub fn running_api(&self) -> Option<&helper_api::proto::ApiEndpoint> {
        self.status()?.api.as_ref()
    }

    pub fn web_dashboard_url(&self) -> Option<String> {
        let api = self.running_api()?;
        api.web_dashboard.then(|| format!("http://127.0.0.1:{}/dashboard/", api.port))
    }

    pub fn proxy_port(&self) -> u16 {
        self.running_overrides().map_or_else(|| self.preferred_proxy_port(), |o| o.proxy_port as u16)
    }

    fn observe_launch(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        let status = match &self.connection {
            Connection::Connected { status, .. } => Some(&**status),
            _ => None,
        };
        let Some(wake) = self.launches.observe(status, now) else { return };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wake.saturating_duration_since(now)).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    pub fn launch_stage(&self) -> Option<Stage> {
        self.launches.stage(self.status(), std::time::Instant::now())
    }

    pub fn launch_entering(&self) -> Option<u64> {
        self.launches.entering(std::time::Instant::now())
    }

    pub fn startup_invocation(&self) -> Option<u64> {
        let status = self.status()?;
        match status.state() {
            CoreState::Starting | CoreState::Running => Some(status.invocation_id),
            CoreState::Failed if status.failure_reason() == helper_api::proto::FailureReason::StartFailed => Some(status.invocation_id),
            _ => None,
        }
    }

    pub fn launch_output(&self, count: usize) -> Vec<std::sync::Arc<app_state::core::logs::Line>> {
        let Some(status) = self.status() else { return Vec::new() };
        let current = match status.state() {
            CoreState::Starting | CoreState::Running => true,
            CoreState::Failed => status.failure_reason() == helper_api::proto::FailureReason::StartFailed,
            _ => false,
        };
        let log = self.startup.borrow();
        if !current || log.invocation_id != status.invocation_id {
            return Vec::new();
        }
        let lines = log.lines();
        lines.iter().skip(lines.len().saturating_sub(count)).cloned().collect()
    }

    pub fn awaiting_core(&self) -> &'static str {
        if self.is_starting_or_running() { "加载中…" } else { "核心未运行" }
    }

    pub fn is_starting_or_running(&self) -> bool {
        matches!(
            self.core_state(),
            Some(CoreState::Running | CoreState::Starting | CoreState::CheckingConfig | CoreState::Replacing)
        )
    }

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

    pub fn show_error(&mut self, operation: impl Into<SharedString>, error: impl Into<Error>, cx: &mut Context<Self>) {
        self.fail(operation, error);
        cx.notify();
    }

    pub fn dismiss_message(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        cx.notify();
    }

    pub fn running_tun(&self) -> Option<&helper_api::proto::TunStatus> {
        self.status()?.tun.as_ref()
    }

    fn report(&mut self, operation: impl Into<SharedString>, call: impl Future<Output = Result<(), Error>> + 'static, cx: &mut Context<Self>) {
        self.reported(operation, call, cx).detach();
    }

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

fn serve_library(mut reads: tokio::sync::mpsc::UnboundedReceiver<LibraryRead>, cx: &mut Context<Model>) {
    cx.spawn(async move |this, cx| {
        while let Some(read) = reads.recv().await {
            if this.update(cx, |m, _| read(Library { list: &m.list, profiles: &m.profiles, settings: &m.settings })).is_err() {
                return;
            }
        }
    })
    .detach();
}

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

#[derive(Debug, PartialEq, Eq)]
struct Follow {
    ended: Option<Ended>,
    connected: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Ended {
    Disconnected,
    Failed,
}

fn follow_connection(was: &Connection, now: &Connection) -> Follow {
    let connected = |c: &Connection| matches!(c, Connection::Connected { .. });
    let failed = |c: &Connection| matches!(c, Connection::Connected { status } if status.state() == CoreState::Failed);
    let ended = match () {
        () if connected(was) && !connected(now) => Some(Ended::Disconnected),
        () if failed(now) => Some(Ended::Failed),
        () => None,
    };
    Follow { ended, connected: connected(now) }
}

fn or(port: u16, default: u16) -> u16 {
    if port == 0 { default } else { port }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(state: CoreState) -> Connection {
        Connection::Connected { status: Box::new(helper_api::proto::Status { state: state.into(), ..Default::default() }) }
    }

    #[test]
    fn the_switches_go_off_when_the_session_ends_or_the_core_fails() {
        use CoreState as S;
        let follow = |was: &Connection, now: &Connection| follow_connection(was, now);
        let ended = |was: &Connection, now: &Connection| follow(was, now).ended;
        assert_eq!(follow(&Connection::Connecting, &connected(S::Stopped)), Follow { ended: None, connected: true });
        assert_eq!(follow(&Connection::Mismatch, &Connection::Mismatch), Follow { ended: None, connected: false });
        assert_eq!(ended(&connected(S::Running), &connected(S::Running)), None);
        for now in [Connection::Unreachable("gone".into()), Connection::EndpointMissing, Connection::Mismatch, Connection::Connecting] {
            assert_eq!(follow(&connected(S::Running), &now), Follow { ended: Some(Ended::Disconnected), connected: false });
        }
        assert_eq!(ended(&connected(S::Starting), &connected(S::Failed)), Some(Ended::Failed));
        assert_eq!(ended(&Connection::Connecting, &connected(S::Failed)), Some(Ended::Failed));
        assert_eq!(ended(&connected(S::Failed), &connected(S::Failed)), Some(Ended::Failed));
        assert_eq!(ended(&connected(S::Failed), &connected(S::Stopped)), None);
        assert_eq!(ended(&connected(S::Failed), &Connection::Connecting), Some(Ended::Disconnected));
    }

    #[test]
    fn a_dialog_that_failed_is_an_error_and_a_cancelled_one_is_nothing() {
        type Answer = Result<Result<Option<u8>, &'static str>, ()>;
        assert_eq!(dialog_pick(Answer::Ok(Ok(Some(1))), true).unwrap(), Some(1));
        assert_eq!(dialog_pick(Answer::Ok(Ok(None)), true).unwrap(), None);
        assert_eq!(dialog_pick(Answer::Err(()), true).unwrap(), None);
        assert_eq!(dialog_pick(Answer::Ok(Err("COM failure")), true).unwrap_err().text(), "COM failure");
        assert_eq!(dialog_pick(Answer::Ok(Err("dialog owner has closed")), false).unwrap(), None);
    }
}
