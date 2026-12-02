//! Core lifecycle owned by helperd.
//!
//! One actor task owns the sing-box child and pursues a desired state: the GUI's two switches
//! (saved in `helper-settings.json`), the latest config the GUI sent (kept in memory only) and
//! whether the owner is present. An Apply changes the desired state and returns once accepted; the
//! outcome is published in [`Status`]. StopCore (the GUI quitting) saves both switches off.
//!
//! After every command that changes the desired state the actor reconciles: both switches off or
//! the owner away stops the core; otherwise, with a GUI session open
//! ([`Handle::open_gui_session`]), the latest config runs with its overrides and the tun switch,
//! started or replacing a core that runs anything else. Sessions only gate starting: closing them
//! leaves the core and a start in progress alone. Commands keep being handled during a start; one
//! that changes the target ends the start, and the next command waits until the actor reconciled
//! to the new target. Every process start gets a new invocation ID.
//!
//! A start that fails (config, `sing-box check`, spawn, readiness) stops the running core, turns
//! both switches off and leaves `Failed`; so does the running core exiting on its own. Nothing
//! brings the core back on its own afterwards. `Failed` and its errors are acknowledged by
//! [`Handle::reset_failed`], by saving both switches off (an Apply, StopCore, clearing the working
//! directory), or by trying a start; a start a command then ends settles to the running core or
//! `Stopped`, not back to the earlier failure.
//!
//! Every config also gets the GUI's overrides (see `singbox_config`): the system proxy inbound and
//! the `api` service, each on the port the GUI prefers or the next free one up (a port the
//! replaced core holds counts as free: it lets go before the new one binds). The ports in use are
//! in the status.

use std::future::Future;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
pub use singbox_config::rewrite::TunFacts;
pub use singbox_config::{ApiOverrides, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DnsMode, Overrides, TunOverrides};
use singbox_config::rewrite::{self, Context};
use singbox_config::Config;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, sleep_until};

use crate::events::NotRestored;
use crate::state_file::{JsonFile, SaveError};

/// How a core process ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// Last lines of the core's output, or its Go crash report from the header on: startup errors
    /// and crashes never reach the API.
    pub process_output_excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiEndpoint {
    pub port: u16,
    pub secret: String,
}

/// Starts sing-box. The real one runs the pinned binary; tests use a fake.
pub trait CoreLauncher: Send + Sync + 'static {
    type Process: CoreProcess;
    /// `sing-box check` on the runtime config. Once `stop` resolves, the check ends early; the
    /// future resolves only after its process has exited.
    fn check(&self, runtime_config: &str, stop: oneshot::Receiver<()>) -> impl Future<Output = Result<(), String>> + Send;
    fn spawn(&self, runtime_config: &str) -> impl Future<Output = Result<Self::Process, String>> + Send;
    /// Authenticated call to the core's API (GetVersion); returns the core version.
    fn probe(&self, endpoint: &ApiEndpoint) -> impl Future<Output = Result<String, String>> + Send;
}

pub trait CoreProcess: Send + 'static {
    fn pid(&self) -> u32;
    /// Resolves when the process has exited and been reaped. Must be cancel-safe.
    fn wait(&mut self) -> impl Future<Output = ExitInfo> + Send;
    fn terminate(&mut self);
    fn kill(&mut self);
}

/// Called before the core goes away and after it went away unexpectedly, so helperd restores the
/// system proxy while the proxy port is still served when possible; again for the last process on
/// a StopCore with none running. `invocation_id` identifies the process going down; a later start
/// always has a higher one.
pub trait Hooks: Send + 'static {
    /// Puts back what follows the invocation going down; returns the settings it failed to.
    fn core_going_down(&mut self, reason: DownReason, invocation_id: u64) -> Vec<NotRestored>;

    /// Each status as it is published, in order.
    fn published(&self, _: &Status) {}
}

/// None: nothing in the system follows the core.
impl Hooks for () {
    fn core_going_down(&mut self, _: DownReason, _: u64) -> Vec<NotRestored> {
        Vec::new()
    }
}

/// Both, in order.
impl<A: Hooks, B: Hooks> Hooks for (A, B) {
    fn core_going_down(&mut self, reason: DownReason, invocation_id: u64) -> Vec<NotRestored> {
        let mut not_restored = self.0.core_going_down(reason, invocation_id);
        not_restored.extend(self.1.core_going_down(reason, invocation_id));
        not_restored
    }

    fn published(&self, status: &Status) {
        self.0.published(status);
        self.1.published(status);
    }
}

/// How a StopCore ended: the status once the core is down, and what the hooks that ran for it
/// failed to put back.
#[derive(Debug, Clone, PartialEq)]
pub struct Stopped {
    pub status: Status,
    pub not_restored: Vec<NotRestored>,
}

/// Why a process goes down. `Replace`: another process follows at once; the others end it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownReason {
    Stop,
    Replace,
    Exited,
    Shutdown,
}

#[derive(Debug, Clone)]
pub struct Policy {
    pub ready_timeout: Duration,
    pub probe_interval: Duration,
    /// SIGTERM → SIGKILL. sing-box's own close watchdog is 10 s.
    pub stop_timeout: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            ready_timeout: Duration::from_secs(15),
            probe_interval: Duration::from_millis(200),
            stop_timeout: Duration::from_secs(12),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreState {
    Stopped,
    CheckingConfig,
    Starting,
    Running,
    Replacing,
    Stopping,
    Failed,
}

/// The GUI's switches; the core runs while either is on. Saved in `helper-settings.json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switches {
    pub enable_system_proxy: bool,
    /// The runtime config has a tun inbound.
    pub enable_tun_mode: bool,
}

impl Switches {
    pub const OFF: Self = Self { enable_system_proxy: false, enable_tun_mode: false };

    pub fn any(self) -> bool {
        self.enable_system_proxy || self.enable_tun_mode
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: CoreState,
    /// The target: set by every Apply with a switch; both off after a failed start or a crash.
    pub desired_switches: Switches,
    /// Increases each time the switches are saved (an Apply with a switch, StopCore, clearing the
    /// working directory), which also retries settings that failed to apply.
    pub switch_request_count: u64,
    /// Increases with every process start; results tagged with an older one are stale.
    pub invocation_id: u64,
    /// The process whose API answered: set on entering `Running`, kept while a replacement config
    /// is checked, cleared once the process is gone.
    pub running: Option<RunningCore>,
    /// How the current invocation ended; cleared when acknowledged or a start is tried.
    pub last_exit: Option<ExitInfo>,
    /// What went wrong, in the words of whatever failed; set exactly while `Failed`.
    pub last_error: Option<String>,
    /// Why the current invocation is `Failed`; set exactly while `Failed`.
    pub failure_reason: Option<FailureReason>,
}

/// Why the core is `Failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureReason {
    /// The config could not be prepared to run.
    ConfigInvalid,
    /// `sing-box check` rejected the config.
    ConfigCheckFailed,
    /// The process did not start or did not become ready.
    StartFailed,
    /// The running core exited on its own.
    ExitedUnexpectedly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningCore {
    pub endpoint: ApiEndpoint,
    pub core_version: String,
    pub pid: u32,
    /// The overrides with the ports bound.
    pub overrides: Overrides,
    /// Its tun inbound, if it has one.
    pub tun: Option<TunFacts>,
    /// [`Run::profile_id`] of the config it runs.
    pub profile_id: String,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("working directory")]
    WorkDir(#[source] Arc<std::io::Error>),
    #[error("failed to save helper settings")]
    StateWriteFailed(#[source] Arc<std::io::Error>),
    #[error("supervisor stopped")]
    Disconnected,
}

/// Why a start failed; published in `Status.last_error`.
#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Check(String),
    #[error("{0}")]
    Start(String),
}

impl Failure {
    fn reason(&self) -> FailureReason {
        match self {
            Failure::Config(_) => FailureReason::ConfigInvalid,
            Failure::Check(_) => FailureReason::ConfigCheckFailed,
            Failure::Start(_) => FailureReason::StartFailed,
        }
    }
}

/// A config and the overrides it runs with, ports as preferred.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Run {
    /// sing-box JSON.
    pub config_json: String,
    pub overrides: Overrides,
    /// The GUI's identifier of the profile the config was read from; opaque here. A config that
    /// differs only in it is another config.
    pub profile_id: String,
}

/// What an Apply changes; a field left `None` keeps its value.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApplyRequest {
    pub enable_system_proxy: Option<bool>,
    pub enable_tun_mode: Option<bool>,
    /// Becomes the latest config.
    pub config: Option<Run>,
}

impl ApplyRequest {
    /// Both switches off, the config kept.
    const SWITCHES_OFF: Self = Self { enable_system_proxy: Some(false), enable_tun_mode: Some(false), config: None };

    fn sets_switches(&self) -> bool {
        self.enable_system_proxy.is_some() || self.enable_tun_mode.is_some()
    }
}

enum Command {
    Apply { request: ApplyRequest, reply: oneshot::Sender<Result<(), Error>> },
    ResetFailed { reply: oneshot::Sender<Status> },
    /// Saves both switches off and stops the core (the GUI quitting).
    StopCore { reply: oneshot::Sender<Result<Stopped, Error>> },
    /// Whether the owner is present: at the console on macOS, in an active session on Windows.
    UserSessionActive(bool),
    Shutdown { reply: oneshot::Sender<()> },
    /// The working directory's size.
    WorkDirSize { reply: oneshot::Sender<Result<u64, Error>> },
    /// Both switches off, the core down, then the working directory emptied.
    ClearWorkDir { reply: oneshot::Sender<Result<u64, Error>> },
}

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Command>,
    status: watch::Receiver<Status>,
    work_dir: std::path::PathBuf,
    sessions: Arc<AtomicUsize>,
}

/// A GUI attached to helperd; dropping it detaches. See [`Handle::open_gui_session`].
pub struct GuiSession {
    sessions: Arc<AtomicUsize>,
}

impl Drop for GuiSession {
    fn drop(&mut self) {
        self.sessions.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Handle {
    /// Attaches a GUI. A core starts only while one is attached; attaching starts nothing and
    /// dropping the last one leaves the core running.
    pub fn open_gui_session(&self) -> GuiSession {
        self.sessions.fetch_add(1, Ordering::SeqCst);
        GuiSession { sessions: Arc::clone(&self.sessions) }
    }

    /// Whether the owner is present. Leaving stops the core and keeps the switches; returning with
    /// a session open starts the latest config. Present until told otherwise.
    pub async fn set_user_session_active(&self, user_session_active: bool) -> Result<(), Error> {
        self.tx.send(Command::UserSessionActive(user_session_active)).await.map_err(|_| Error::Disconnected)
    }

    /// Saves both switches off and stops the core, for the GUI quitting. Resolves once the core is
    /// down and the hooks ran, for the last core when none was running. A start in progress ends.
    /// [`Error::StateWriteFailed`] when the switches cannot be saved; then nothing changes.
    pub async fn stop_core(&self) -> Result<Stopped, Error> {
        self.call(|reply| Command::StopCore { reply }).await?
    }

    /// Changes the desired state and resolves once it is accepted: switches saved, config kept.
    /// The core follows afterwards (see the module docs). [`Error::StateWriteFailed`] when the
    /// switches cannot be saved; then nothing changes.
    pub async fn apply(&self, request: ApplyRequest) -> Result<(), Error> {
        self.call(|reply| Command::Apply { request, reply }).await?
    }

    /// Acknowledges the failure without changing the running core, a start in progress, or the
    /// switches.
    pub async fn reset_failed(&self) -> Result<Status, Error> {
        self.call(|reply| Command::ResetFailed { reply }).await
    }

    /// The bytes in the core's working directory (its cache file and whatever else it keeps).
    pub async fn work_dir_size(&self) -> Result<u64, Error> {
        self.call(|reply| Command::WorkDirSize { reply }).await?
    }

    /// Turns both switches off, stops the core and empties its working directory, returning the
    /// size after. [`Error::StateWriteFailed`] when the switches cannot be saved; then nothing
    /// changes. A start in progress ends.
    pub async fn clear_working_directory_contents(&self) -> Result<u64, Error> {
        self.call(|reply| Command::ClearWorkDir { reply }).await?
    }

    /// Stops the core but keeps the switches (helperd exiting). A start in progress ends.
    pub async fn shutdown(&self) {
        let _ = self.call(|reply| Command::Shutdown { reply }).await;
    }

    pub fn status(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }

    pub fn work_dir(&self) -> &std::path::Path {
        &self.work_dir
    }

    async fn call<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Result<T, Error> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(command(reply)).await.map_err(|_| Error::Disconnected)?;
        rx.await.map_err(|_| Error::Disconnected)
    }
}

/// A core process and what it runs.
struct Running<P> {
    process: P,
    run: Run,
    tun: bool,
}

/// How a start ended.
enum Outcome {
    Running,
    Failed,
    /// The target changed or helperd is closing; the actor reconciles again.
    Interrupted,
}

pub struct Supervisor<L: CoreLauncher, H> {
    launcher: Arc<L>,
    hooks: H,
    policy: Policy,
    desired_switches: Switches,
    settings_file: JsonFile<Switches>,
    /// The latest config accepted; none until the GUI sends one.
    config: Option<Run>,
    /// The owner is present; see [`Handle::set_user_session_active`].
    user_session_active: bool,
    /// GUI sessions open, counted by the handles.
    sessions: Arc<AtomicUsize>,
    /// The core's working directory; its cache file is pinned in it.
    work_dir: std::path::PathBuf,
    rx: mpsc::Receiver<Command>,
    status: watch::Sender<Status>,
    running: Option<Running<L::Process>>,
    /// The last start or the running core failed, and no start was tried nor the failure
    /// acknowledged since.
    failed: bool,
    /// StopCore calls answered once the core is down.
    stop_core_replies: Vec<oneshot::Sender<Result<Stopped, Error>>>,
    /// What the hooks failed to put back the last time they ran.
    not_restored: Vec<NotRestored>,
    /// The working directory clear done and answered once the core is down.
    clear_work_dir_reply: Option<oneshot::Sender<Result<u64, Error>>>,
    /// The hooks ran since the first StopCore not answered yet arrived.
    down_since_stop_core: bool,
    /// Shutdown arrived (or every handle is gone).
    closing: bool,
    closed: Option<oneshot::Sender<()>>,
}

impl<L: CoreLauncher, H: Hooks> Supervisor<L, H> {
    /// `state_dir` holds `helper-settings.json`; `work_dir` is the core's, where its cache file is
    /// pinned.
    pub fn spawn(launcher: L, hooks: H, policy: Policy, state_dir: &std::path::Path, work_dir: std::path::PathBuf) -> Handle {
        let settings_file = JsonFile::new(state_dir.join("helper-settings.json"));
        let desired_switches = settings_file
            .load()
            .unwrap_or_else(|error| {
                tracing::error!(%error, "unreadable helper settings, both switches off");
                None
            })
            .unwrap_or_default();
        let (tx, rx) = mpsc::channel(16);
        let (status, status_rx) = watch::channel(Status {
            state: CoreState::Stopped,
            desired_switches,
            switch_request_count: 0,
            invocation_id: 0,
            running: None,
            last_exit: None,
            last_error: None,
            failure_reason: None,
        });
        let sessions = Arc::new(AtomicUsize::new(0));
        let handle = Handle { tx, status: status_rx, work_dir: work_dir.clone(), sessions: Arc::clone(&sessions) };
        let supervisor = Self {
            launcher: Arc::new(launcher),
            hooks,
            policy,
            desired_switches,
            settings_file,
            config: None,
            user_session_active: true,
            sessions,
            work_dir,
            rx,
            status,
            running: None,
            failed: false,
            stop_core_replies: Vec::new(),
            not_restored: Vec::new(),
            clear_work_dir_reply: None,
            down_since_stop_core: false,
            closing: false,
            closed: None,
        };
        tokio::spawn(supervisor.run());
        handle
    }

    async fn run(mut self) {
        while !self.closing {
            tokio::select! {
                biased;
                command = self.rx.recv() => match command {
                    Some(command) => if self.handle(command) {
                        self.reconcile().await;
                    },
                    // Every handle dropped: helperd is exiting.
                    None => self.close(None),
                },
                exit = wait_for(&mut self.running) => self.exited(exit),
            }
        }
        let stopped = self.stop_core(DownReason::Shutdown).await;
        self.settle(stopped);
        if let Some(reply) = self.closed.take() {
            let _ = reply.send(());
        }
    }

    fn close(&mut self, reply: Option<oneshot::Sender<()>>) {
        self.closing = true;
        if reply.is_some() {
            self.closed = reply;
        }
    }

    /// Handles a command; whether it may have changed the desired state.
    fn handle(&mut self, command: Command) -> bool {
        match command {
            Command::Apply { request, reply } => {
                let result = self.accept(request);
                let accepted = result.is_ok();
                let _ = reply.send(result);
                accepted
            }
            Command::ResetFailed { reply } => {
                self.reset_failed();
                let _ = reply.send(self.status.borrow().clone());
                false
            }
            Command::StopCore { reply } => {
                if let Err(error) = self.accept(ApplyRequest::SWITCHES_OFF) {
                    let _ = reply.send(Err(error));
                    return false;
                }
                if self.stop_core_replies.is_empty() {
                    self.down_since_stop_core = false;
                }
                self.stop_core_replies.push(reply);
                true
            }
            Command::UserSessionActive(user_session_active) => {
                if user_session_active == self.user_session_active {
                    return false;
                }
                tracing::info!(user_session_active, "owner presence changed");
                self.user_session_active = user_session_active;
                true
            }
            Command::Shutdown { reply } => {
                self.close(Some(reply));
                true
            }
            Command::WorkDirSize { reply } => {
                let _ = reply.send(dir_size(&self.work_dir).map_err(|e| Error::WorkDir(Arc::new(e))));
                false
            }
            Command::ClearWorkDir { reply } => {
                if let Err(error) = self.accept(ApplyRequest::SWITCHES_OFF) {
                    let _ = reply.send(Err(error));
                    return false;
                }
                self.clear_work_dir_reply = Some(reply);
                true
            }
        }
    }

    /// Takes an Apply into the desired state. Saving the switches comes first; when it fails with
    /// the file unchanged, nothing changes. Saved but not synced, they are taken as the file has
    /// them.
    fn accept(&mut self, request: ApplyRequest) -> Result<(), Error> {
        if request.sets_switches() {
            let desired_switches = Switches {
                enable_system_proxy: request.enable_system_proxy.unwrap_or(self.desired_switches.enable_system_proxy),
                enable_tun_mode: request.enable_tun_mode.unwrap_or(self.desired_switches.enable_tun_mode),
            };
            match self.settings_file.save(&desired_switches) {
                Ok(()) => {}
                Err(error @ SaveError::Unsynced { .. }) => tracing::warn!(%error, "helper settings saved"),
                Err(error) => {
                    tracing::warn!(%error, "saving helper settings");
                    return Err(Error::StateWriteFailed(Arc::new(error.into_io())));
                }
            }
            self.desired_switches = desired_switches;
            self.set(|s| {
                s.desired_switches = desired_switches;
                s.switch_request_count += 1;
            });
            if !desired_switches.any() {
                self.reset_failed();
            }
        }
        if let Some(run) = request.config {
            self.config = Some(run);
        }
        Ok(())
    }

    /// Whether the desired state has a core running `run` with the tun switch `tun`.
    fn pursues(&self, run: &Run, tun: bool) -> bool {
        self.wants_core() && self.desired_switches.enable_tun_mode == tun && self.config.as_ref() == Some(run)
    }

    /// Whether the desired state has a core running at all.
    fn wants_core(&self) -> bool {
        self.desired_switches.any() && self.user_session_active && !self.closing
    }

    /// Brings the core to the desired state. A start interrupted by a newer target starts over.
    async fn reconcile(&mut self) {
        let mut stopped = None;
        while !self.closing {
            if !self.wants_core() {
                stopped = self.stop_core(DownReason::Stop).await;
                break;
            }
            let Some(run) = self.config.clone() else {
                tracing::info!("switches on, waiting for a config");
                break;
            };
            let tun = self.desired_switches.enable_tun_mode;
            if self.running.as_ref().is_some_and(|r| r.run == run && r.tun == tun) {
                break;
            }
            if self.sessions.load(Ordering::SeqCst) == 0 {
                tracing::info!("no GUI session, not starting the core");
                break;
            }
            match self.start(run, tun).await {
                Outcome::Running | Outcome::Failed => break,
                Outcome::Interrupted => {}
            }
        }
        // Closing: the core stops next, and the state follows from that.
        if !self.closing {
            // A StopCore with no core to stop runs the hooks again, so what they failed to put
            // back for the last core is tried again.
            if !self.stop_core_replies.is_empty() && !self.down_since_stop_core {
                self.down(DownReason::Stop);
            }
            self.settle(stopped);
        }
        for reply in self.stop_core_replies.drain(..) {
            let _ = reply.send(Ok(Stopped { status: self.status.borrow().clone(), not_restored: self.not_restored.clone() }));
        }
        // Both switches are off since the clear was accepted, and no command is taken until here,
        // so the core is down.
        if let Some(reply) = self.clear_work_dir_reply.take() {
            let _ = reply.send(self.clear_work_dir());
        }
    }

    /// Running with a core, else Failed after an unacknowledged failure, else Stopped; published
    /// with the exit of the core `stopped` here, and only when something changed.
    fn settle(&self, stopped: Option<ExitInfo>) {
        let state = match (&self.running, self.failed) {
            (Some(_), _) => CoreState::Running,
            (None, true) => CoreState::Failed,
            (None, false) => CoreState::Stopped,
        };
        if self.status.borrow().state == state && stopped.is_none() {
            return;
        }
        self.set(|s| {
            s.state = state;
            if let Some(exit) = stopped {
                s.running = None;
                s.last_exit = Some(exit);
            }
        });
    }

    /// Acknowledges a failure; a start in progress keeps its state.
    fn reset_failed(&mut self) {
        self.failed = false;
        self.set(|s| {
            s.last_error = None;
            s.last_exit = None;
            s.failure_reason = None;
            if s.state == CoreState::Failed {
                s.state = CoreState::Stopped;
            }
        });
    }

    fn clear_work_dir(&self) -> Result<u64, Error> {
        empty_dir(&self.work_dir).map_err(|e| Error::WorkDir(Arc::new(e)))?;
        tracing::info!("working directory cleaned");
        Ok(0)
    }

    /// A command that arrived during a start of `run`: handled, and whether it ends the start.
    fn interrupts(&mut self, command: Option<Command>, run: &Run, tun: bool) -> bool {
        match command {
            Some(command) => {
                self.handle(command);
            }
            None => self.close(None),
        }
        !self.pursues(run, tun)
    }

    /// Why a start that ends unfinished takes the core down: no spawn follows it, so the system
    /// settings are restored even when another start comes next.
    fn interruption(&self) -> DownReason {
        if self.closing { DownReason::Shutdown } else { DownReason::Stop }
    }

    /// Check → (stop the old core) → spawn → wait until the API answers.
    async fn start(&mut self, run: Run, tun: bool) -> Outcome {
        let runtime = match self.prepare(&run, tun) {
            Ok(runtime) => runtime,
            Err(error) => return self.fail_start(error, None).await,
        };
        // Trying a start acknowledges an earlier failure: a start a command ends settles to the
        // running core or `Stopped`.
        self.failed = false;
        self.set(|s| {
            s.state = CoreState::CheckingConfig;
            s.last_error = None;
            s.last_exit = None;
            s.failure_reason = None;
        });
        let checked = {
            let launcher = Arc::clone(&self.launcher);
            let (stop, stopped) = oneshot::channel();
            let check = launcher.check(&runtime.config, stopped);
            tokio::pin!(check);
            let checked = loop {
                tokio::select! {
                    biased;
                    command = self.rx.recv() => if self.interrupts(command, &run, tun) {
                        break None;
                    },
                    exit = wait_for(&mut self.running) => {
                        self.exited(exit);
                        break None;
                    },
                    result = &mut check => break Some(result),
                }
            };
            let Some(checked) = checked else {
                // The check's process is gone before the next command runs; the running core, if
                // any, is untouched.
                let _ = stop.send(());
                let _ = check.await;
                return Outcome::Interrupted;
            };
            checked
        };
        if let Err(message) = checked {
            return self.fail_start(Failure::Check(message), None).await;
        }

        let replaced = self.running.is_some();
        if replaced {
            self.set(|s| s.state = CoreState::Replacing);
            let exit = self.stop_core(DownReason::Replace).await;
            self.set(|s| {
                s.running = None;
                s.last_exit = exit;
            });
        }
        // Commands that queued while the old core stopped.
        while self.pursues(&run, tun) {
            match self.rx.try_recv() {
                Ok(command) => {
                    self.handle(command);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.close(None),
            }
        }
        if !self.pursues(&run, tun) {
            if replaced {
                // The old core went down as replaced; no spawn follows it now.
                self.down(self.interruption());
            }
            return Outcome::Interrupted;
        }
        self.launch(runtime, run, tun).await
    }

    /// The runtime config: `run.overrides` with its ports bound and a secret if it has none, and a
    /// tun inbound if `tun`.
    fn prepare(&self, run: &Run, tun: bool) -> Result<Prepared, Failure> {
        let config = Config::parse(&run.config_json).map_err(|e| Failure::Config(e.to_string()))?;
        let preferred = &run.overrides;
        let mut taken: Vec<u16> = config.listen_ports().collect();
        // The core being replaced holds its ports, and gives them up before the new one binds.
        let replaced = self.status.borrow().running.as_ref().map(|r| r.overrides.clone());
        let held = |port: u16| {
            let o = replaced.as_ref()?;
            [(o.proxy_port, o.allow_lan), (o.api.port, o.api.allow_lan)].into_iter().find(|(p, _)| *p == port).map(|(_, lan)| lan)
        };
        let interfaces = if preferred.allow_lan || preferred.api.allow_lan { interface_addresses()? } else { Vec::new() };
        let mut overrides = preferred.clone();
        overrides.proxy_port = next_free(or(preferred.proxy_port, DEFAULT_PROXY_PORT), preferred.allow_lan, &taken, held, &interfaces)?;
        taken.push(overrides.proxy_port);
        overrides.api.port = next_free(or(preferred.api.port, DEFAULT_API_PORT), preferred.api.allow_lan, &taken, held, &interfaces)?;
        if overrides.api.secret.is_empty() {
            overrides.api.secret = random_secret().map_err(|e| Failure::Start(format!("generating the API secret: {e}")))?;
        }
        let endpoint = ApiEndpoint { port: overrides.api.port, secret: overrides.api.secret.clone() };
        let output = rewrite::apply(config, &Context { overrides: &overrides, tun, cache_file: &self.work_dir.join("cache.db") });
        let report = output.report;
        // The core does not start (or panics) answering DNS with no address to answer on.
        if report.facts.tun.as_ref().is_some_and(|tun| tun.dns_mode != DnsMode::Disabled && tun.dns_address.is_empty()) {
            return Err(Failure::Config("the tun inbound's addresses leave no DNS address".into()));
        }
        for rewrite in &report.rewrites {
            tracing::info!(%rewrite, "runtime config rewrite");
        }
        Ok(Prepared { config: output.config.to_json(), endpoint, tun: report.facts.tun, overrides })
    }

    /// Spawns and waits for readiness; a command changing the target ends it first.
    async fn launch(&mut self, runtime: Prepared, run: Run, tun: bool) -> Outcome {
        let invocation_id = self.status.borrow().invocation_id + 1;
        self.set(|s| {
            s.state = CoreState::Starting;
            s.invocation_id = invocation_id;
        });
        let mut process = match self.launcher.spawn(&runtime.config).await {
            Ok(process) => process,
            Err(message) => {
                self.down(DownReason::Exited);
                return self.fail_start(Failure::Start(message), None).await;
            }
        };
        let pid = process.pid();

        let deadline = sleep_until(Instant::now() + self.policy.ready_timeout);
        // One probe-and-retry run for the whole wait: commands handled in between do not restart it.
        let ready = {
            let (launcher, endpoint, interval) = (Arc::clone(&self.launcher), runtime.endpoint.clone(), self.policy.probe_interval);
            async move {
                loop {
                    match launcher.probe(&endpoint).await {
                        Ok(version) => break version,
                        Err(_) => sleep(interval).await,
                    }
                }
            }
        };
        tokio::pin!(deadline, ready);
        let version = loop {
            tokio::select! {
                biased;
                command = self.rx.recv() => if self.interrupts(command, &run, tun) {
                    self.down(self.interruption());
                    // Never ready, so no running core is published with it.
                    self.set(|s| s.state = CoreState::Stopping);
                    terminate(&mut process, self.policy.stop_timeout).await;
                    return Outcome::Interrupted;
                },
                exit = process.wait() => {
                    self.down(DownReason::Exited);
                    let error = Failure::Start(start_error(&exit));
                    return self.fail_start(error, Some(exit)).await;
                }
                _ = &mut deadline => {
                    self.down(DownReason::Exited);
                    let exit = terminate(&mut process, self.policy.stop_timeout).await;
                    return self.fail_start(Failure::Start(format!("the core API did not answer within {} s", self.policy.ready_timeout.as_secs())), Some(exit)).await;
                },
                version = &mut ready => break version,
            }
        };

        let profile_id = run.profile_id.clone();
        self.running = Some(Running { process, run, tun });
        self.set(|s| {
            s.state = CoreState::Running;
            s.running = Some(RunningCore {
                endpoint: runtime.endpoint,
                core_version: version,
                pid,
                overrides: runtime.overrides,
                tun: runtime.tun,
                profile_id,
            });
            // The replaced core's exit.
            s.last_exit = None;
        });
        Outcome::Running
    }

    /// A start failed: the running core, if any, stops, then [`Self::fail`].
    async fn fail_start(&mut self, error: Failure, exit: Option<ExitInfo>) -> Outcome {
        tracing::warn!(%error, "start failed");
        self.stop_core(DownReason::Stop).await;
        self.fail(error.to_string(), exit, error.reason());
        Outcome::Failed
    }

    /// The running core exited on its own: it stays down, and nothing starts it again.
    fn exited(&mut self, exit: ExitInfo) {
        self.running.take();
        self.down(DownReason::Exited);
        tracing::warn!(?exit, "core exited");
        self.fail(exit_reason(&exit), Some(exit), FailureReason::ExitedUnexpectedly);
    }

    /// With no core left: both switches off, saved (off in memory even when saving fails), and
    /// published with `Failed` and no running core in one update.
    fn fail(&mut self, error: String, exit: Option<ExitInfo>, reason: FailureReason) {
        self.failed = true;
        self.desired_switches = Switches::OFF;
        if let Err(error) = self.settings_file.save(&Switches::OFF) {
            tracing::error!(%error, "saving helper settings with both switches off");
        }
        self.set(|s| {
            s.state = CoreState::Failed;
            s.desired_switches = Switches::OFF;
            s.running = None;
            s.last_error = Some(error);
            s.last_exit = exit;
            s.failure_reason = Some(reason);
        });
    }

    /// Stops the running core, if any, and returns its exit; `Stopping` while it exits, except when
    /// replaced. The caller publishes that it is gone with the state that follows.
    async fn stop_core(&mut self, reason: DownReason) -> Option<ExitInfo> {
        let mut running = self.running.take()?;
        self.down(reason);
        if reason != DownReason::Replace {
            self.set(|s| s.state = CoreState::Stopping);
        }
        Some(terminate(&mut running.process, self.policy.stop_timeout).await)
    }

    fn down(&mut self, reason: DownReason) {
        self.down_since_stop_core = true;
        let invocation_id = self.status.borrow().invocation_id;
        self.not_restored = self.hooks.core_going_down(reason, invocation_id);
    }

    fn set(&self, change: impl FnOnce(&mut Status)) {
        self.status.send_modify(|s| {
            change(s);
            debug_assert!(
                match s.state {
                    CoreState::Running => s.running.is_some(),
                    CoreState::Stopped | CoreState::Failed | CoreState::Starting => s.running.is_none(),
                    CoreState::CheckingConfig | CoreState::Replacing | CoreState::Stopping => true,
                },
                "{:?} published with running {:?}",
                s.state,
                s.running.is_some(),
            );
        });
        let status = self.status.borrow().clone();
        self.hooks.published(&status);
    }
}

struct Prepared {
    config: String,
    endpoint: ApiEndpoint,
    tun: Option<TunFacts>,
    overrides: Overrides,
}

async fn wait_for<P: CoreProcess>(running: &mut Option<Running<P>>) -> ExitInfo {
    match running {
        Some(running) => running.process.wait().await,
        None => std::future::pending().await,
    }
}
/// SIGTERM, then SIGKILL after `timeout`; always reaps.
async fn terminate<P: CoreProcess>(process: &mut P, timeout: Duration) -> ExitInfo {
    process.terminate();
    match tokio::time::timeout(timeout, process.wait()).await {
        Ok(exit) => exit,
        Err(_) => {
            tracing::warn!(pid = process.pid(), "core ignored SIGTERM, killing");
            process.kill();
            process.wait().await
        }
    }
}

/// How the core ended. Its output excerpt stays in [`ExitInfo`]; after a crash it is mostly
/// ordinary log.
fn exit_reason(exit: &ExitInfo) -> String {
    match (exit.code, exit.signal) {
        (_, Some(signal)) => format!("the core was killed by signal {signal}"),
        (Some(code), None) => format!("the core exited with code {code}"),
        (None, None) => "the core exited".to_owned(),
    }
}

/// A core that died while starting: how, and its last words, which name the cause
/// (`FATAL[0000] start service: … address already in use`).
fn start_error(exit: &ExitInfo) -> String {
    let how = exit_reason(exit);
    match exit.process_output_excerpt.lines().map(str::trim).rfind(|line| !line.is_empty()) {
        Some(last) => format!("{how}: {last}"),
        None => how,
    }
}

fn or(port: u16, default: u16) -> u16 {
    if port == 0 { default } else { port }
}

/// `preferred`, or the first port above it that is not `taken` and was free a moment ago (see
/// [`port_is_free`]); `held` tells whether the replaced core listens on a port, on every interface
/// or on 127.0.0.1. The core may still lose the race to bind it; that shows up as a start failure.
fn next_free(preferred: u16, lan: bool, taken: &[u16], held: impl Fn(u16) -> Option<bool>, interfaces: &[Ipv4Addr]) -> Result<u16, Failure> {
    let port = (preferred..=u16::MAX)
        .find(|port| !taken.contains(port) && port_is_free(*port, lan, held(*port), interfaces))
        .ok_or_else(|| Failure::Start(format!("no free port from {preferred} up")))?;
    if port != preferred {
        tracing::info!(preferred, port, "preferred port is taken");
    }
    Ok(port)
}

/// Whether `port` could be bound a moment ago where the core would listen: on 127.0.0.1, or with
/// `lan` on every interface and on each of `interfaces`, since a listener on one address can share
/// the port with one on every interface. The address the replaced core listens on (`held`: every
/// interface, or 127.0.0.1) is not tried; it gives it up first. An interface address gone since it
/// was listed is not tried either.
fn port_is_free(port: u16, lan: bool, held: Option<bool>, interfaces: &[Ipv4Addr]) -> bool {
    let mut addresses = if lan { [&[Ipv4Addr::UNSPECIFIED][..], interfaces].concat() } else { vec![Ipv4Addr::LOCALHOST] };
    if let Some(held_lan) = held {
        let own = if held_lan { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
        addresses.retain(|ip| *ip != own);
    }
    addresses.into_iter().all(|ip| match TcpListener::bind((ip, port)) {
        Ok(_) => true,
        Err(error) => error.kind() == std::io::ErrorKind::AddrNotAvailable,
    })
}

/// The IPv4 addresses of every interface, loopback included.
fn interface_addresses() -> Result<Vec<Ipv4Addr>, Failure> {
    let interfaces = if_addrs::get_if_addrs().map_err(|e| Failure::Start(format!("listing the interface addresses: {e}")))?;
    Ok(interfaces
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            std::net::IpAddr::V4(ip) => Some(ip),
            std::net::IpAddr::V6(_) => None,
        })
        .collect())
}

/// A secret for the `api` service: 24 random bytes in hex.
pub fn random_secret() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The bytes of the files under `dir`; none if it does not exist.
fn dir_size(dir: &std::path::Path) -> std::io::Result<u64> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut size = 0;
    for entry in entries {
        let entry = entry?;
        // Not following links: only what is in the directory itself counts.
        size += if entry.file_type()?.is_dir() { dir_size(&entry.path())? } else { entry.metadata()?.len() };
    }
    Ok(size)
}

/// Removes everything in `dir`, keeping `dir` itself (and its permissions).
fn empty_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        // A link goes, not what it points at.
        if entry.file_type()?.is_dir() { std::fs::remove_dir_all(entry.path())? } else { std::fs::remove_file(entry.path())? }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOPBACK: &[Ipv4Addr] = &[Ipv4Addr::LOCALHOST];

    fn listening(ip: Ipv4Addr, port: u16) -> TcpListener {
        TcpListener::bind((ip, port)).unwrap()
    }

    fn free_port() -> u16 {
        listening(Ipv4Addr::LOCALHOST, 0).local_addr().unwrap().port()
    }

    #[test]
    fn with_no_core_to_replace_the_port_is_tried_on_each_address() {
        let port = free_port();
        assert!(port_is_free(port, false, None, LOOPBACK));
        assert!(port_is_free(port, true, None, LOOPBACK));
        let _other = listening(Ipv4Addr::LOCALHOST, port);
        assert!(!port_is_free(port, false, None, LOOPBACK));
        // Every interface could share the port with the listener on 127.0.0.1.
        assert!(!port_is_free(port, true, None, LOOPBACK));
    }

    #[test]
    fn an_interface_address_gone_since_it_was_listed_is_not_tried() {
        // 192.0.2.0/24 is reserved for documentation (RFC 5737); no interface has it.
        assert!(port_is_free(free_port(), true, None, &[Ipv4Addr::LOCALHOST, Ipv4Addr::new(192, 0, 2, 1)]));
    }

    #[test]
    fn the_replaced_cores_own_address_is_the_only_one_not_tried() {
        // The replaced core on 127.0.0.1: every interface can be bound beside it.
        let port = free_port();
        let _core = listening(Ipv4Addr::LOCALHOST, port);
        assert!(port_is_free(port, false, Some(false), LOOPBACK));
        assert!(port_is_free(port, true, Some(false), LOOPBACK));
        // Something else on every interface is found.
        let _other = listening(Ipv4Addr::UNSPECIFIED, port);
        assert!(!port_is_free(port, true, Some(false), LOOPBACK));

        // The replaced core on every interface: 127.0.0.1 can be bound beside it.
        let port = free_port();
        let _core = listening(Ipv4Addr::UNSPECIFIED, port);
        assert!(port_is_free(port, false, Some(true), LOOPBACK));
        assert!(port_is_free(port, true, Some(true), LOOPBACK));
        // Something else on 127.0.0.1 is found.
        let _other = listening(Ipv4Addr::LOCALHOST, port);
        assert!(!port_is_free(port, false, Some(true), LOOPBACK));
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::{ApiEndpoint, CoreState, Overrides, RunningCore, Status, Switches};

    /// A status with a running process whose proxy port is `port`, or with none.
    pub fn status(state: CoreState, invocation_id: u64, port: Option<u16>) -> Status {
        Status {
            state,
            desired_switches: Switches::OFF,
            switch_request_count: 0,
            invocation_id,
            running: port.map(|proxy_port| RunningCore {
                endpoint: ApiEndpoint { port: 9090, secret: String::new() },
                core_version: String::new(),
                pid: 1,
                overrides: Overrides { proxy_port, ..Default::default() },
                tun: None,
                profile_id: String::new(),
            }),
            last_exit: None,
            last_error: None,
            failure_reason: None,
        }
    }
}
