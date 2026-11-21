//! Core lifecycle owned by helperd.
//!
//! One actor task owns the sing-box child. The GUI's two switches (system proxy, tun) are the
//! target helperd pursues: an Apply with both off stops the core, one with either on starts it or,
//! when the profile or the tun inbound changes, replaces it. Commands are handled one at a time; an
//! Apply or shutdown that arrives during a start interrupts it, and the Apply is handled next (the
//! newest request wins, e.g. the GUI's Apply while helperd is still resuming the last good config).
//! Every process start gets a new generation. Replacing a running config checks the candidate
//! first, and if the new process fails to come up, the last good config is started once more. When
//! a start fails, the target becomes the switches of the core left running, or both off. An
//! unexpected exit is final: the core stays down (Fatal) and both switches go off, so nothing brings
//! it back on its own.
//!
//! The core starts only while a GUI is attached ([`Handle::attach`]) and the owner is present
//! ([`Handle::set_present`]). helperd starting does not start it; the first session to open resumes
//! the target switches with the last good config. Sessions closing leave the core running; the owner
//! leaving stops it and keeps the switches, and their return with a session open resumes them. An
//! Apply without a session or without the owner only records the switches.
//!
//! Every config also gets the GUI's overrides (see `singbox_config`): the system proxy inbound and
//! the `api` service, each on the port the GUI prefers or the next free one up (a port the
//! replaced core holds counts as free: it lets go before the new one binds). The ports in use are
//! in the status.

use std::future::Future;
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
pub use singbox_config::rewrite::TunFacts;
pub use singbox_config::{ApiOverrides, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DnsMode, Overrides, TunOverrides};
use singbox_config::rewrite::{self, Context};
use singbox_config::Config;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, sleep_until};

use crate::state_file::JsonFile;

/// How a core process ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// Last lines of the core's output, or its Go crash report from the header on: startup errors
    /// and crashes never reach the API.
    pub stderr_tail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiEndpoint {
    pub port: u16,
    pub secret: String,
}

/// Starts sing-box. The real one runs the pinned binary; tests use a fake.
pub trait CoreLauncher: Send + Sync + 'static {
    type Process: CoreProcess;
    /// `sing-box check` on the runtime config.
    fn check(&self, runtime_config: &str) -> impl Future<Output = Result<(), String>> + Send;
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
/// system proxy while the proxy port is still served when possible. `generation` is the process
/// going down; a later start always has a higher one.
pub trait Hooks: Send + 'static {
    fn core_going_down(&mut self, reason: DownReason, generation: u64);
}

/// None: nothing in the system follows the core.
impl Hooks for () {
    fn core_going_down(&mut self, _: DownReason, _: u64) {}
}

/// Both, in order.
impl<A: Hooks, B: Hooks> Hooks for (A, B) {
    fn core_going_down(&mut self, reason: DownReason, generation: u64) {
        self.0.core_going_down(reason, generation);
        self.1.core_going_down(reason, generation);
    }
}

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
    Checking,
    Starting,
    Started,
    Replacing,
    Stopping,
    Fatal,
}

/// The GUI's switches; the core runs while either is on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switches {
    pub system_proxy: bool,
    /// The runtime config has a tun inbound.
    pub tun: bool,
}

impl Switches {
    pub const OFF: Self = Self { system_proxy: false, tun: false };

    pub fn any(self) -> bool {
        self.system_proxy || self.tun
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: CoreState,
    /// The target: set by every Apply; after a failed start, those of the core left running or
    /// both off; both off after a crash.
    pub switches: Switches,
    /// Increases with every Apply, which also retries settings that failed to apply.
    pub requests: u64,
    /// Increases with every process start; results tagged with an older one are stale.
    pub generation: u64,
    /// The running core's API, retained while checking a replacement profile.
    pub endpoint: Option<ApiEndpoint>,
    pub core_version: Option<String>,
    pub pid: Option<u32>,
    /// The overrides with the ports bound, from the start of a process until it is replaced.
    pub overrides: Option<Overrides>,
    /// The tun inbound of that process, if it has one.
    pub tun: Option<TunFacts>,
    /// How the current generation's process ended; cleared when acknowledged or a start is tried.
    pub last_exit: Option<ExitInfo>,
    pub last_error: Option<String>,
    /// `Fatal` because the running core exited on its own, not because a start failed.
    pub crashed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("配置无效：{0}")]
    Config(String),
    #[error("配置校验失败：{0}")]
    Check(String),
    #[error("核心启动失败：{0}")]
    Start(String),
    #[error("启动已取消")]
    Aborted,
    #[error("启动请求已被替换")]
    Superseded,
    #[error("无可用配置")]
    NoConfig,
    #[error("核心仍在运行")]
    Running,
    #[error("工作目录错误：{0}")]
    WorkDir(String),
    #[error("状态保存失败：{0}")]
    State(String),
    #[error("核心管理服务不可用")]
    Gone,
}

/// A profile and the overrides it runs with, ports as preferred.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub profile: String,
    pub overrides: Overrides,
}

/// The last config that came up, and the switches it runs with. While a core runs, it is that core.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Good {
    pub run: Run,
    pub switches: Switches,
}

impl Good {
    /// Whether running `run` with the tun switch `tun` takes another process: another profile, the
    /// other tun switch, or other overrides, the tun inbound's only with tun on.
    fn differs(&self, run: &Run, tun: bool) -> bool {
        let outside_tun = |o: &Overrides| Overrides { tun: Default::default(), ..o.clone() };
        self.run.profile != run.profile
            || self.switches.tun != tun
            || if tun { self.run.overrides != run.overrides } else { outside_tun(&self.run.overrides) != outside_tun(&run.overrides) }
    }
}

/// What helperd pursues, persisted so the next GUI session resumes it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    /// The target switches; see [`Status::switches`].
    pub switches: Switches,
    pub last_good: Option<Good>,
}

enum Command {
    Apply { profile: Option<String>, overrides: Overrides, switches: Switches, reply: oneshot::Sender<Result<Status, Error>> },
    ClearError { reply: oneshot::Sender<Status> },
    /// Stops the core and keeps the switches (the GUI quitting, or the owner leaving).
    Suspend { reply: Option<oneshot::Sender<Status>> },
    /// The number of sessions changed.
    Sessions,
    /// Whether the owner is present: at the console on macOS, in an active session on Windows.
    Presence(bool),
    Shutdown { reply: oneshot::Sender<()> },
    /// The working directory's size, or with `clean` emptying it first.
    WorkDir { clean: bool, reply: oneshot::Sender<Result<u64, Error>> },
}

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Command>,
    status: watch::Receiver<Status>,
    work_dir: std::path::PathBuf,
    sessions: Arc<AtomicUsize>,
}

/// A GUI attached to helperd; dropping it detaches. See [`Handle::attach`].
pub struct Session {
    tx: mpsc::Sender<Command>,
    sessions: Arc<AtomicUsize>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.sessions.fetch_sub(1, Ordering::SeqCst);
        // The supervisor reads the count itself, so a late or repeated notice changes nothing.
        if let Err(mpsc::error::TrySendError::Full(command)) = self.tx.try_send(Command::Sessions)
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let tx = self.tx.clone();
            runtime.spawn(async move { tx.send(command).await });
        }
    }
}

impl Handle {
    /// Attaches a GUI. The first session resumes the target switches with the last good config
    /// while the owner is present; dropping the last one leaves the core running.
    pub async fn attach(&self) -> Result<Session, Error> {
        self.sessions.fetch_add(1, Ordering::SeqCst);
        let session = Session { tx: self.tx.clone(), sessions: Arc::clone(&self.sessions) };
        self.tx.send(Command::Sessions).await.map_err(|_| Error::Gone)?;
        Ok(session)
    }

    /// Whether the owner is present. Leaving stops the core and keeps the switches; returning with
    /// a session open resumes them. Present until told otherwise.
    pub async fn set_present(&self, present: bool) -> Result<(), Error> {
        self.tx.send(Command::Presence(present)).await.map_err(|_| Error::Gone)
    }

    /// Stops the core and keeps the switches, for the GUI quitting. Resolves once the core is down,
    /// after the hooks restored the system settings. A start in progress gives way.
    pub async fn suspend(&self) -> Result<Status, Error> {
        self.call(|reply| Command::Suspend { reply: Some(reply) }).await
    }

    /// Sets the target switches: both off stops the core; otherwise `profile` runs with
    /// `overrides`, started or replacing the running core if that differs (see [`Good`]). Without
    /// `profile`, the profile of the running core or of the start in progress; [`Error::NoConfig`]
    /// if there is neither. Resolves once the core is up. Without a session only the switches are
    /// recorded, as they are while the owner is away; `profile` and `overrides` are dropped.
    pub async fn apply(&self, profile: Option<String>, overrides: Overrides, switches: Switches) -> Result<Status, Error> {
        self.call(|reply| Command::Apply { profile, overrides, switches, reply }).await?
    }

    /// Acknowledges the failure without changing the running core or the switches.
    pub async fn clear_error(&self) -> Result<Status, Error> {
        self.call(|reply| Command::ClearError { reply }).await
    }

    /// The bytes in the core's working directory (its cache file and whatever else it keeps).
    pub async fn work_dir_size(&self) -> Result<u64, Error> {
        self.call(|reply| Command::WorkDir { clean: false, reply }).await?
    }

    /// Empties the core's working directory. Refused unless the core is stopped.
    pub async fn clean_work_dir(&self) -> Result<(), Error> {
        self.call(|reply| Command::WorkDir { clean: true, reply }).await?.map(drop)
    }

    /// Stops the core but keeps the switches (helperd exiting). A start in progress gives way.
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
        self.tx.send(command(reply)).await.map_err(|_| Error::Gone)?;
        rx.await.map_err(|_| Error::Gone)
    }
}

pub struct Supervisor<L: CoreLauncher, H> {
    launcher: Arc<L>,
    hooks: H,
    policy: Policy,
    /// Authoritative; every change saves all of it to `intent_file`.
    intent: Intent,
    intent_file: JsonFile<Intent>,
    /// Why the last save failed, until one succeeds.
    unsaved: Option<String>,
    /// The core's working directory; its cache file is pinned in it.
    work_dir: std::path::PathBuf,
    rx: mpsc::Receiver<Command>,
    status: watch::Sender<Status>,
    /// Its config is `intent.last_good`.
    running: Option<L::Process>,
    /// The last start or the running core failed, and nothing has come up or been acknowledged since.
    fatal: bool,
    /// An Apply or Suspend that interrupted a start; handled next.
    pending: Option<Command>,
    /// GUI sessions open, counted by the handles.
    sessions: Arc<AtomicUsize>,
    /// Whether a session was open when the count was last looked at.
    attended: bool,
    /// The owner is present; see [`Handle::set_present`].
    present: bool,
    /// Shutdown arrived (or every handle is gone); nothing else is handled.
    closing: bool,
    closed: Option<oneshot::Sender<()>>,
}

impl<L: CoreLauncher, H: Hooks> Supervisor<L, H> {
    /// `state_dir` holds `intent.json`; `work_dir` is the core's, where its cache file is pinned.
    pub fn spawn(launcher: L, hooks: H, policy: Policy, state_dir: &std::path::Path, work_dir: std::path::PathBuf) -> Handle {
        let intent_file = JsonFile::new(state_dir.join("intent.json"));
        let intent = intent_file.load().unwrap_or_else(|error| {
            tracing::error!(%error, "unreadable intent, treating as stopped");
            None
        });
        let intent: Intent = intent.unwrap_or_default();
        let (tx, rx) = mpsc::channel(16);
        let (status, status_rx) = watch::channel(Status {
            state: CoreState::Stopped,
            switches: intent.switches,
            requests: 0,
            generation: 0,
            endpoint: None,
            core_version: None,
            pid: None,
            overrides: None,
            tun: None,
            last_exit: None,
            last_error: None,
            crashed: false,
        });
        let sessions = Arc::new(AtomicUsize::new(0));
        let handle = Handle { tx, status: status_rx, work_dir: work_dir.clone(), sessions: Arc::clone(&sessions) };
        let supervisor = Self {
            launcher: Arc::new(launcher),
            hooks,
            policy,
            intent,
            intent_file,
            unsaved: None,
            work_dir,
            rx,
            status,
            running: None,
            fatal: false,
            pending: None,
            sessions,
            attended: false,
            present: true,
            closing: false,
            closed: None,
        };
        tokio::spawn(supervisor.run());
        handle
    }

    async fn run(mut self) {
        while !self.closing {
            if let Some(command) = self.pending.take() {
                self.handle(command).await;
                continue;
            }
            tokio::select! {
                command = self.rx.recv() => match command {
                    Some(Command::Shutdown { reply }) => self.close(Some(reply)),
                    // Every handle dropped: helperd is exiting.
                    None => self.close(None),
                    Some(command) => self.handle(command).await,
                },
                exit = wait_for(&mut self.running) => self.exited(exit),
            }
        }
        self.stop_core(DownReason::Shutdown).await;
        self.settle();
        if let Some(reply) = self.closed.take() {
            let _ = reply.send(());
        }
    }

    fn close(&mut self, reply: Option<oneshot::Sender<()>>) {
        self.closing = true;
        self.closed = reply;
    }

    /// Whether a session is open now, ahead of a `Sessions` command still queued.
    fn refresh_attended(&mut self) -> bool {
        self.attended = self.sessions.load(Ordering::SeqCst) > 0;
        self.attended
    }

    /// The first session opened, or the last one closed, which leaves the core as it is.
    async fn sessions_changed(&mut self) {
        let was = self.attended;
        if self.refresh_attended() == was {
            return;
        }
        if self.attended {
            self.resume().await;
        } else {
            tracing::info!("no GUI session left, the core keeps running");
        }
    }

    /// The owner left (stop, keep the switches) or came back (resume, with a session open).
    async fn presence_changed(&mut self, present: bool) {
        if present == self.present {
            return;
        }
        self.present = present;
        if present {
            tracing::info!("owner present");
            self.resume().await;
        } else {
            tracing::info!("owner away, stopping the core");
            self.suspend().await;
        }
    }

    /// A session open, the owner present and nothing running: pursue the target switches with the
    /// last good config.
    async fn resume(&mut self) {
        let Intent { switches, last_good } = self.intent.clone();
        if !self.refresh_attended() || !self.present || !switches.any() || self.running.is_some() {
            return;
        }
        let Some(good) = last_good else {
            self.commit(|i| i.switches = Switches::OFF);
            return;
        };
        tracing::info!("resuming the last good config");
        let result = self.start(good.run, switches, true).await;
        if let Err(error) = &result {
            tracing::warn!(%error, "resume failed");
        }
        self.conclude(result.is_err());
    }

    async fn handle(&mut self, command: Command) {
        match command {
            Command::Apply { profile, overrides, switches, reply } => {
                let result = self.apply(profile, overrides, switches).await;
                let _ = reply.send(result.map(|()| self.status.borrow().clone()));
            }
            Command::WorkDir { clean, reply } => {
                let _ = reply.send(self.work_dir(clean));
            }
            Command::ClearError { reply } => {
                let _ = reply.send(self.clear_error());
            }
            Command::Suspend { reply } => {
                self.suspend().await;
                if let Some(reply) = reply {
                    let _ = reply.send(self.status.borrow().clone());
                }
            }
            Command::Sessions => self.sessions_changed().await,
            Command::Presence(present) => self.presence_changed(present).await,
            Command::Shutdown { reply } => self.close(Some(reply)),
        }
    }

    /// Stops the core; the intent stays as it is.
    async fn suspend(&mut self) {
        self.stop_core(DownReason::Stop).await;
        self.settle();
    }

    fn clear_error(&mut self) -> Status {
        self.fatal = false;
        self.set(|s| {
            s.last_error = None;
            s.last_exit = None;
            s.crashed = false;
            if s.state == CoreState::Fatal {
                s.state = CoreState::Stopped;
            }
        });
        self.status.borrow().clone()
    }

    fn work_dir(&self, clean: bool) -> Result<u64, Error> {
        let error = |e: std::io::Error| Error::WorkDir(e.to_string());
        if clean {
            if !matches!(self.status.borrow().state, CoreState::Stopped | CoreState::Fatal) {
                return Err(Error::Running);
            }
            empty_dir(&self.work_dir).map_err(error)?;
            tracing::info!("working directory cleaned");
            return Ok(0);
        }
        dir_size(&self.work_dir).map_err(error)
    }

    async fn apply(&mut self, profile: Option<String>, overrides: Overrides, switches: Switches) -> Result<(), Error> {
        self.set(|s| s.requests += 1);
        let was_on = self.intent.switches.any();
        self.commit(|i| i.switches = switches);
        let result = self.pursue(profile, overrides, switches, was_on).await;
        self.conclude(result.is_err());
        match (result, self.unsaved.clone()) {
            (Ok(()), Some(error)) => Err(Error::State(error)),
            (result, _) => result,
        }
    }

    async fn pursue(&mut self, profile: Option<String>, overrides: Overrides, switches: Switches, was_on: bool) -> Result<(), Error> {
        if !switches.any() {
            self.fatal = false;
            self.stop_core(DownReason::Stop).await;
            return Ok(());
        }
        if !self.refresh_attended() || !self.present {
            tracing::info!(attended = self.attended, present = self.present, "switches recorded without starting the core");
            return Ok(());
        }
        let running = self.running.as_ref().and(self.intent.last_good.as_ref());
        let Some(profile) = profile.or_else(|| running.map(|good| good.run.profile.clone())) else {
            return Err(Error::NoConfig);
        };
        let run = Run { profile, overrides };
        if running.is_some_and(|good| !good.differs(&run, switches.tun)) {
            self.commit(|i| {
                if let Some(good) = &mut i.last_good {
                    good.switches = switches;
                }
            });
            return Ok(());
        }
        self.start(run, switches, was_on).await
    }

    /// After an Apply or the resume, unless a newer Apply or shutdown takes over: a failure leaves
    /// the switches of the core still running, or both off, as the target; the state settles.
    fn conclude(&mut self, failed: bool) {
        if self.pending.is_some() || self.closing {
            return;
        }
        if failed {
            let switches = match (&self.running, &self.intent.last_good) {
                (Some(_), Some(good)) => good.switches,
                _ => Switches::OFF,
            };
            self.commit(|i| i.switches = switches);
        }
        self.settle();
    }

    /// Started with a core, else Fatal after an unacknowledged failure, else Stopped.
    fn settle(&self) {
        let state = match (&self.running, self.fatal) {
            (Some(_), _) => CoreState::Started,
            (None, true) => CoreState::Fatal,
            (None, false) => CoreState::Stopped,
        };
        self.set(|s| s.state = state);
    }

    /// Check → (stop old) → spawn → wait until the API answers. If the new process fails after the
    /// old one was stopped and the target was on before (`fall_back`), the last good config is
    /// started once more.
    async fn start(&mut self, run: Run, switches: Switches, fall_back: bool) -> Result<(), Error> {
        let runtime = self.prepare(&run, switches)?;
        // A crash being retried is over: a failure from here on is this start's.
        self.set(|s| {
            s.state = CoreState::Checking;
            s.crashed = false;
            s.last_exit = None;
        });
        let checked = {
            let launcher = Arc::clone(&self.launcher);
            let check = launcher.check(&runtime.config);
            tokio::pin!(check);
            loop {
                tokio::select! {
                    result = &mut check => break result,
                    exit = wait_for(&mut self.running) => {
                        self.exited(exit);
                        return Err(Error::Aborted);
                    },
                    command = self.rx.recv() => if let Some(error) = self.during_start(command, &run) {
                        // The running core, if any, is untouched.
                        return Err(error);
                    },
                }
            }
        };
        if let Err(message) = checked {
            self.set(|s| s.last_error = Some(format!("配置校验失败：{message}")));
            return Err(Error::Check(message));
        }

        if self.running.is_some() {
            self.set(|s| s.state = CoreState::Replacing);
            self.stop_core(DownReason::Replace).await;
        }

        let error = match self.launch(runtime).await {
            Ok(()) => {
                self.commit(|i| i.last_good = Some(Good { run, switches }));
                return Ok(());
            }
            Err(error) => error,
        };
        let interrupted = self.pending.is_some() || self.closing;
        // The same profile with other overrides or the other tun switch rolls back too.
        let last_good = self.intent.last_good.clone().filter(|good| good.run != run || good.switches.tun != switches.tun);
        if let (true, false, Some(good)) = (fall_back, interrupted, last_good) {
            tracing::warn!(%error, "new config failed, rolling back to the last good one");
            match self.prepare(&good.run, good.switches) {
                Ok(runtime) => {
                    if let Err(error) = self.launch(runtime).await {
                        tracing::warn!(%error, "rollback failed");
                    }
                }
                Err(error) => tracing::warn!(%error, "rollback failed"),
            }
            self.set(|s| s.last_error = Some(error.to_string()));
        }
        Err(error)
    }

    /// A command that arrived during a start of `run`: answered in place, or, for an Apply or
    /// shutdown, the error the start gives way with. The Apply is handled next, without a profile
    /// of its own with `run`'s.
    fn during_start(&mut self, command: Option<Command>, run: &Run) -> Option<Error> {
        match command {
            Some(Command::Apply { profile, overrides, switches, reply }) => {
                tracing::info!("start interrupted by a newer request");
                let profile = profile.or_else(|| Some(run.profile.clone()));
                self.pending = Some(Command::Apply { profile, overrides, switches, reply });
                Some(if switches.any() { Error::Superseded } else { Error::Aborted })
            }
            Some(Command::Suspend { reply }) => {
                tracing::info!("start interrupted by a suspend");
                self.pending = Some(Command::Suspend { reply });
                Some(Error::Aborted)
            }
            Some(Command::Sessions) => {
                // The first session finds this start under way, which is what it would resume; the
                // last one closing leaves it going.
                self.refresh_attended();
                None
            }
            Some(Command::Presence(present)) => {
                if self.present && !present {
                    tracing::info!("owner away, start interrupted");
                    self.present = false;
                    self.pending = Some(Command::Suspend { reply: None });
                    return Some(Error::Aborted);
                }
                // Back while a start is under way: that start is what returning would resume.
                self.present = present;
                None
            }
            Some(Command::Shutdown { reply }) => {
                self.close(Some(reply));
                Some(Error::Aborted)
            }
            None => {
                self.close(None);
                Some(Error::Aborted)
            }
            Some(Command::WorkDir { clean, reply }) => {
                let _ = reply.send(self.work_dir(clean));
                None
            }
            Some(Command::ClearError { reply }) => {
                let _ = reply.send(self.clear_error());
                None
            }
        }
    }

    /// The runtime config: `run.overrides` with its ports bound and a secret if it has none, and a
    /// tun inbound if `switches.tun`.
    fn prepare(&self, run: &Run, switches: Switches) -> Result<Prepared, Error> {
        let config = Config::parse(&run.profile).map_err(|e| Error::Config(e.to_string()))?;
        let preferred = &run.overrides;
        let mut taken: Vec<u16> = config.listen_ports().collect();
        // The core being replaced holds its ports, and gives them up before the new one binds.
        let held: Vec<Held> = match (&self.running, &self.status.borrow().overrides) {
            (Some(_), Some(o)) => vec![Held { port: o.proxy_port, lan: o.proxy_lan }, Held { port: o.api.port, lan: o.api.lan }],
            _ => Vec::new(),
        };
        let mut overrides = preferred.clone();
        overrides.proxy_port = next_free(or(preferred.proxy_port, DEFAULT_PROXY_PORT), preferred.proxy_lan, &taken, &held)?;
        taken.push(overrides.proxy_port);
        overrides.api.port = next_free(or(preferred.api.port, DEFAULT_API_PORT), preferred.api.lan, &taken, &held)?;
        if overrides.api.secret.is_empty() {
            overrides.api.secret = random_secret()?;
        }
        let endpoint = ApiEndpoint { port: overrides.api.port, secret: overrides.api.secret.clone() };
        let output = rewrite::apply(config, &Context { overrides: &overrides, tun: switches.tun, cache_file: &self.work_dir.join("cache.db") });
        let report = output.report;
        // The core does not start (or panics) answering DNS with no address to answer on.
        if report.facts.tun.as_ref().is_some_and(|tun| tun.dns_mode != DnsMode::Disabled && tun.dns_address.is_empty()) {
            return Err(Error::Config("虚拟网卡地址没有可用的 DNS 地址".into()));
        }
        for rewrite in &report.rewrites {
            tracing::info!(%rewrite, "runtime config rewrite");
        }
        Ok(Prepared {
            config: output.config.to_json(),
            endpoint,
            tun: report.facts.tun,
            overrides,
            run: run.clone(),
        })
    }

    /// Spawns and waits for readiness; an Apply or shutdown arriving meanwhile interrupts it.
    async fn launch(&mut self, runtime: Prepared) -> Result<(), Error> {
        let generation = self.status.borrow().generation + 1;
        self.set(|s| {
            s.state = CoreState::Starting;
            s.generation = generation;
            s.endpoint = None;
            s.core_version = None;
            s.pid = None;
            s.overrides = Some(runtime.overrides.clone());
            s.tun = runtime.tun.clone();
            s.last_exit = None;
            s.crashed = false;
        });
        let mut process = match self.launcher.spawn(&runtime.config).await {
            Ok(process) => process,
            Err(message) => return Err(self.fail(Error::Start(message))),
        };
        let pid = process.pid();
        self.set(|s| s.pid = Some(pid));

        let deadline = Instant::now() + self.policy.ready_timeout;
        let version = loop {
            tokio::select! {
                exit = process.wait() => {
                    self.set(|s| s.last_exit = Some(exit.clone()));
                    return Err(self.fail(Error::Start(start_error(&exit))));
                }
                command = self.rx.recv() => if let Some(error) = self.during_start(command, &runtime.run) {
                    let reason = match (&error, self.closing) {
                        (_, true) => DownReason::Shutdown,
                        (Error::Aborted, false) => DownReason::Stop,
                        _ => DownReason::Replace,
                    };
                    self.down(reason);
                    terminate(&mut process, self.policy.stop_timeout).await;
                    self.set(|s| s.pid = None);
                    return Err(error);
                },
                _ = sleep_until(deadline) => {
                    terminate(&mut process, self.policy.stop_timeout).await;
                    return Err(self.fail(Error::Start("核心 API 就绪超时".into())));
                },
                result = self.launcher.probe(&runtime.endpoint) => match result {
                    Ok(version) => break version,
                    Err(_) => sleep(self.policy.probe_interval).await,
                },
            }
        };

        self.running = Some(process);
        self.fatal = false;
        self.set(|s| {
            s.state = CoreState::Started;
            s.endpoint = Some(runtime.endpoint);
            s.core_version = Some(version);
            s.last_error = None;
        });
        Ok(())
    }

    fn fail(&mut self, error: Error) -> Error {
        self.down(DownReason::Exited);
        self.fatal = true;
        self.set(|s| {
            s.state = CoreState::Fatal;
            s.pid = None;
            s.last_error = Some(error.to_string());
        });
        error
    }

    /// The running core exited on its own: it stays down, and is not resumed later either.
    fn exited(&mut self, exit: ExitInfo) {
        self.running.take();
        self.down(DownReason::Exited);
        tracing::warn!(?exit, "core exited");
        self.fatal = true;
        self.commit(|i| i.switches = Switches::OFF);
        self.set(|s| {
            s.state = CoreState::Fatal;
            s.endpoint = None;
            s.pid = None;
            s.last_error = Some(exit_reason(&exit));
            s.last_exit = Some(exit);
            s.crashed = true;
        });
    }

    async fn stop_core(&mut self, reason: DownReason) {
        let Some(mut running) = self.running.take() else { return };
        self.down(reason);
        if reason != DownReason::Replace {
            self.set(|s| s.state = CoreState::Stopping);
        }
        let exit = terminate(&mut running, self.policy.stop_timeout).await;
        self.set(|s| {
            s.endpoint = None;
            s.pid = None;
            s.last_exit = Some(exit);
        });
    }

    fn down(&mut self, reason: DownReason) {
        let generation = self.status.borrow().generation;
        self.hooks.core_going_down(reason, generation);
    }

    /// Changes the intent, mirrors its switches into the status and saves all of it.
    fn commit(&mut self, change: impl FnOnce(&mut Intent)) {
        change(&mut self.intent);
        let switches = self.intent.switches;
        self.set(|s| s.switches = switches);
        self.unsaved = match self.intent_file.save(&self.intent) {
            Ok(()) => None,
            Err(error) => {
                tracing::warn!(%error, "saving the intent");
                Some(error.to_string())
            }
        };
    }

    fn set(&self, change: impl FnOnce(&mut Status)) {
        self.status.send_modify(change);
    }
}

struct Prepared {
    config: String,
    endpoint: ApiEndpoint,
    tun: Option<TunFacts>,
    overrides: Overrides,
    run: Run,
}

async fn wait_for<P: CoreProcess>(running: &mut Option<P>) -> ExitInfo {
    match running {
        Some(process) => process.wait().await,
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

/// How the core ended. Its stderr stays in [`ExitInfo`]; after a crash it is mostly ordinary log.
fn exit_reason(exit: &ExitInfo) -> String {
    match (exit.code, exit.signal) {
        (_, Some(signal)) => format!("核心被信号 {signal} 终止"),
        (Some(code), None) => format!("核心已退出，退出码 {code}"),
        (None, None) => "核心已退出".to_owned(),
    }
}

/// A core that died while starting: how, and its last words, which name the cause
/// (`FATAL[0000] start service: … address already in use`).
fn start_error(exit: &ExitInfo) -> String {
    let how = exit_reason(exit);
    match exit.stderr_tail.lines().map(str::trim).rfind(|line| !line.is_empty()) {
        Some(last) => format!("{how}: {last}"),
        None => how,
    }
}

fn or(port: u16, default: u16) -> u16 {
    if port == 0 { default } else { port }
}

/// A port of the core being replaced, and whether it listens on every interface.
struct Held {
    port: u16,
    lan: bool,
}

/// `preferred`, or the first port above it that is not `taken` and was free a moment ago. A port
/// the replaced core holds counts as free where it listens; listening on every interface where it
/// listened on 127.0.0.1 also needs the port free on each other interface address. The core may
/// still lose the race to bind it; that shows up as a start failure.
fn next_free(preferred: u16, lan: bool, taken: &[u16], held: &[Held]) -> Result<u16, Error> {
    let free = |port: u16| match held.iter().find(|h| h.port == port) {
        Some(held) => held.lan || !lan || free_beside_loopback(port),
        None => port_is_free(port, lan),
    };
    let port = (preferred..=u16::MAX)
        .find(|port| !taken.contains(port) && free(*port))
        .ok_or_else(|| Error::Start(format!("{preferred} 以上没有空闲端口")))?;
    if port != preferred {
        tracing::info!(preferred, port, "preferred port is taken");
    }
    Ok(port)
}

/// Whether `port` could be bound a moment ago, on every interface or on 127.0.0.1.
fn port_is_free(port: u16, lan: bool) -> bool {
    TcpListener::bind((if lan { "0.0.0.0" } else { "127.0.0.1" }, port)).is_ok()
}

/// Whether `port` could be bound a moment ago on each IPv4 interface address but 127.0.0.1.
fn free_beside_loopback(port: u16) -> bool {
    let addresses = if_addrs::get_if_addrs().unwrap_or_default();
    addresses
        .iter()
        .filter_map(|interface| match interface.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() => Some(ip),
            _ => None,
        })
        .all(|ip| TcpListener::bind((ip, port)).is_ok())
}

fn random_secret() -> Result<String, Error> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| Error::Start(format!("随机数生成失败：{e}")))?;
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
pub(crate) mod testing {
    use super::{CoreState, Overrides, Status, Switches};

    /// A status with the proxy port bound, or none bound yet.
    pub fn status(state: CoreState, generation: u64, port: Option<u16>) -> Status {
        Status {
            state,
            switches: Switches::OFF,
            requests: 0,
            generation,
            endpoint: None,
            core_version: None,
            pid: None,
            overrides: port.map(|proxy_port| Overrides { proxy_port, ..Default::default() }),
            tun: None,
            last_exit: None,
            last_error: None,
            crashed: false,
        }
    }
}
