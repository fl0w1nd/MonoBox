use std::future::Future;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
pub use singbox_config::rewrite::TunFacts;
pub use singbox_config::{ApiOverrides, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DnsMode, Overrides, TunOverrides};
use singbox_config::Config;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::sleep;

use crate::ports;
use crate::runtime_config;
pub use crate::runtime_config::{PortKind, PortUnavailable};
use crate::startup::{OutputSink, StartupOutput};
use crate::system_setting::CleanupFailure;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub process_output_excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiEndpoint {
    pub port: u16,
    pub secret: String,
    pub web_dashboard: bool,
}

pub trait CoreLauncher: Send + Sync + 'static {
    type Process: CoreProcess;
    fn check(&self, runtime_config: &str, stop: oneshot::Receiver<()>) -> impl Future<Output = Result<(), CheckError>> + Send;
    fn spawn(&self, runtime_config: &str, output: OutputSink) -> impl Future<Output = Result<Self::Process, String>> + Send;
    fn probe(&self, endpoint: &ApiEndpoint) -> impl Future<Output = Result<String, String>> + Send;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    Rejected(String),
    NotRun(String),
}

pub trait CoreProcess: Send + 'static {
    fn pid(&self) -> u32;
    fn wait(&mut self) -> impl Future<Output = ExitInfo> + Send;
    fn terminate(&mut self);
    fn kill(&mut self);
}

pub trait Hooks: Send + 'static {
    fn core_going_down(&mut self, reason: DownReason, invocation_id: u64) -> Vec<CleanupFailure>;
}

impl Hooks for () {
    fn core_going_down(&mut self, _: DownReason, _: u64) -> Vec<CleanupFailure> {
        Vec::new()
    }
}

impl<A: Hooks, B: Hooks> Hooks for (A, B) {
    fn core_going_down(&mut self, reason: DownReason, invocation_id: u64) -> Vec<CleanupFailure> {
        let mut cleanup_failures = self.0.core_going_down(reason, invocation_id);
        cleanup_failures.extend(self.1.core_going_down(reason, invocation_id));
        cleanup_failures
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stopped {
    pub status: Status,
    pub cleanup_failures: Vec<CleanupFailure>,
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
    pub probe_interval: Duration,
    pub stop_timeout: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            probe_interval: Duration::from_millis(200),
            // sing-box's shutdown watchdog fires after 10 seconds.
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: CoreState,
    pub invocation_id: u64,
    pub running: Option<RunningCore>,
    pub last_exit: Option<ExitInfo>,
    pub last_error: Option<String>,
    pub failure_reason: Option<FailureReason>,
    pub unavailable_ports: Vec<PortUnavailable>,
    pub system_proxy: bool,
    pub proxy_request: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureReason {
    ConfigInvalid,
    ConfigCheckFailed,
    StartFailed,
    ExitedUnexpectedly,
    PortUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningCore {
    pub endpoint: ApiEndpoint,
    pub core_version: String,
    pub pid: u32,
    pub spawn_time_ms: i64,
    pub overrides: Overrides,
    pub tun: Option<TunFacts>,
    pub profile_id: String,
    pub config_json: Arc<str>,
    pub runtime_json: Arc<str>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("working directory")]
    WorkDir(#[source] Arc<std::io::Error>),
    #[error("no GUI session is open")]
    NoGuiSession,
    #[error("no core is running or starting")]
    NoCore,
    #[error("supervisor stopped")]
    Disconnected,
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Check(String),
    #[error("{0}")]
    Start(String),
    #[error("{}", start_error(.0))]
    Exited(ExitInfo),
    #[error("{}", unavailable_message(.0))]
    PortUnavailable(Vec<PortUnavailable>),
}

impl Failure {
    fn reason(&self) -> FailureReason {
        match self {
            Failure::Config(_) => FailureReason::ConfigInvalid,
            Failure::Check(_) => FailureReason::ConfigCheckFailed,
            Failure::Start(_) | Failure::Exited(_) => FailureReason::StartFailed,
            Failure::PortUnavailable(_) => FailureReason::PortUnavailable,
        }
    }

    fn without_core_output(&self) -> String {
        match self {
            Failure::Check(_) => "the core rejected the config".to_owned(),
            Failure::Exited(exit) => exit_reason(exit),
            Failure::Config(_) | Failure::Start(_) | Failure::PortUnavailable(_) => self.to_string(),
        }
    }
}

fn unavailable_message(ports: &[PortUnavailable]) -> String {
    ports.iter().map(|p| format!("the {} port {} cannot be bound", p.kind, p.port)).collect::<Vec<_>>().join("; ")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Run {
    pub config_json: String,
    pub overrides: Overrides,
    pub profile_id: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartRequest {
    pub run: Run,
    pub tun: bool,
    pub system_proxy: bool,
}

enum Command {
    Start(StartRequest),
    SetSystemProxy { on: bool, reply: oneshot::Sender<Result<(), Error>> },
    StopCore { reply: oneshot::Sender<Result<Stopped, Error>> },
    Shutdown { reply: oneshot::Sender<()> },
    WorkDirSize { reply: oneshot::Sender<Result<u64, Error>> },
    ClearWorkDir { reply: oneshot::Sender<Result<u64, Error>> },
}

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Command>,
    status: watch::Receiver<Status>,
    startup_output: watch::Receiver<StartupOutput>,
    work_dir: std::path::PathBuf,
    sessions: Arc<watch::Sender<Sessions>>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Sessions {
    open: usize,
    // A watch receiver can miss the zero-session snapshot if another session opens before it reads.
    empty_transitions: u64,
}

pub struct GuiSession {
    sessions: Arc<watch::Sender<Sessions>>,
}

impl Drop for GuiSession {
    fn drop(&mut self) {
        self.sessions.send_modify(|s| {
            s.open -= 1;
            if s.open == 0 {
                s.empty_transitions += 1;
            }
        });
    }
}

impl Handle {
    pub fn open_gui_session(&self) -> GuiSession {
        self.sessions.send_modify(|s| s.open += 1);
        GuiSession { sessions: Arc::clone(&self.sessions) }
    }

    pub async fn start_core(&self, request: StartRequest) -> Result<(), Error> {
        if self.sessions.borrow().open == 0 {
            return Err(Error::NoGuiSession);
        }
        self.tx.send(Command::Start(request)).await.map_err(|_| Error::Disconnected)
    }

    pub async fn set_system_proxy(&self, on: bool) -> Result<(), Error> {
        self.call(|reply| Command::SetSystemProxy { on, reply }).await?
    }

    pub async fn stop_core(&self) -> Result<Stopped, Error> {
        self.call(|reply| Command::StopCore { reply }).await?
    }

    pub async fn work_dir_size(&self) -> Result<u64, Error> {
        self.call(|reply| Command::WorkDirSize { reply }).await?
    }

    pub async fn clear_working_directory_contents(&self) -> Result<u64, Error> {
        self.call(|reply| Command::ClearWorkDir { reply }).await?
    }

    pub async fn shutdown(&self) {
        let _ = self.call(|reply| Command::Shutdown { reply }).await;
    }

    pub fn status(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }

    pub fn startup_output(&self) -> watch::Receiver<StartupOutput> {
        self.startup_output.clone()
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

enum Outcome {
    Running,
    Failed,
    Interrupted,
}

enum Next {
    Start(StartRequest),
    Stop,
}

enum Input {
    Command(Option<Command>),
    SessionsChanged,
}

pub struct Supervisor<L: CoreLauncher, H> {
    launcher: Arc<L>,
    hooks: H,
    policy: Policy,
    next: Option<Next>,
    sessions: watch::Receiver<Sessions>,
    seen_empty_transitions: u64,
    work_dir: std::path::PathBuf,
    rx: mpsc::Receiver<Command>,
    status: watch::Sender<Status>,
    startup_output: watch::Sender<StartupOutput>,
    running: Option<L::Process>,
    starting: bool,
    failed: bool,
    stop_core_replies: Vec<oneshot::Sender<Result<Stopped, Error>>>,
    cleanup_failures: Vec<CleanupFailure>,
    clear_work_dir_reply: Option<oneshot::Sender<Result<u64, Error>>>,
    down_since_stop_core: bool,
    closing: bool,
    closed: Option<oneshot::Sender<()>>,
}

impl<L: CoreLauncher, H: Hooks> Supervisor<L, H> {
    pub fn spawn(launcher: L, hooks: H, policy: Policy, work_dir: std::path::PathBuf) -> Handle {
        let (tx, rx) = mpsc::channel(16);
        let (status, status_rx) = watch::channel(Status {
            state: CoreState::Stopped,
            invocation_id: 0,
            running: None,
            last_exit: None,
            last_error: None,
            failure_reason: None,
            unavailable_ports: Vec::new(),
            system_proxy: false,
            proxy_request: 0,
        });
        let (startup_output, startup_output_rx) = watch::channel(StartupOutput::default());
        let (sessions, sessions_rx) = watch::channel(Sessions::default());
        let handle = Handle { tx, status: status_rx, startup_output: startup_output_rx, work_dir: work_dir.clone(), sessions: Arc::new(sessions) };
        let supervisor = Self {
            launcher: Arc::new(launcher),
            hooks,
            policy,
            next: None,
            sessions: sessions_rx,
            seen_empty_transitions: 0,
            work_dir,
            rx,
            status,
            startup_output,
            running: None,
            starting: false,
            failed: false,
            stop_core_replies: Vec::new(),
            cleanup_failures: Vec::new(),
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
                input = input(&mut self.rx, &mut self.sessions) => self.take(input),
                exit = wait_for(&mut self.running) => self.exited(exit),
            }
            self.act().await;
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

    fn take(&mut self, input: Input) {
        match input {
            Input::Command(Some(command)) => self.handle(command),
            Input::Command(None) => self.close(None),
            Input::SessionsChanged => {
                let empty_transitions = self.sessions.borrow_and_update().empty_transitions;
                if empty_transitions != self.seen_empty_transitions {
                    self.seen_empty_transitions = empty_transitions;
                    tracing::info!("no GUI session left, stopping the core");
                    self.reset_failed();
                    self.next = Some(Next::Stop);
                }
            }
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Start(request) => {
                if self.sessions.borrow().open == 0 {
                    tracing::info!("no GUI session, not starting the core");
                    return;
                }
                self.next = Some(Next::Start(request));
            }
            Command::SetSystemProxy { on, reply } => {
                let result = match self.has_core() {
                    true => {
                        self.set_system_proxy(on);
                        Ok(())
                    }
                    false => Err(Error::NoCore),
                };
                let _ = reply.send(result);
            }
            Command::StopCore { reply } => {
                self.reset_failed();
                if self.stop_core_replies.is_empty() {
                    self.down_since_stop_core = false;
                }
                self.stop_core_replies.push(reply);
                self.next = Some(Next::Stop);
            }
            Command::Shutdown { reply } => self.close(Some(reply)),
            Command::WorkDirSize { reply } => {
                let _ = reply.send(dir_size(&self.work_dir).map_err(|e| Error::WorkDir(Arc::new(e))));
            }
            Command::ClearWorkDir { reply } => {
                self.reset_failed();
                self.clear_work_dir_reply = Some(reply);
                self.next = Some(Next::Stop);
            }
        }
    }

    fn has_core(&self) -> bool {
        self.running.is_some() || self.starting
    }

    fn set_system_proxy(&self, on: bool) {
        self.set(|s| {
            s.system_proxy = on;
            s.proxy_request += 1;
        });
    }

    async fn act(&mut self) {
        let mut stopped = None;
        while !self.closing {
            match self.next.take() {
                None => break,
                Some(Next::Stop) => stopped = self.stop_core(DownReason::Stop).await.or(stopped),
                Some(Next::Start(request)) => {
                    stopped = None;
                    self.starting = true;
                    self.start(request).await;
                    self.starting = false;
                }
            }
        }
        if !self.closing {
            if !self.stop_core_replies.is_empty() && !self.down_since_stop_core {
                self.down(DownReason::Stop);
            }
            self.settle(stopped);
        }
        for reply in self.stop_core_replies.drain(..) {
            let _ = reply.send(Ok(Stopped { status: self.status.borrow().clone(), cleanup_failures: self.cleanup_failures.clone() }));
        }
        if let Some(reply) = self.clear_work_dir_reply.take() {
            let _ = reply.send(self.clear_work_dir());
        }
    }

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

    fn reset_failed(&mut self) {
        self.failed = false;
        self.set(|s| {
            s.last_error = None;
            s.last_exit = None;
            s.failure_reason = None;
            s.unavailable_ports.clear();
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

    fn superseded(&self) -> bool {
        self.next.is_some() || self.closing
    }

    fn interrupts(&mut self, input: Input) -> bool {
        self.take(input);
        self.superseded()
    }

    fn interruption(&self) -> DownReason {
        if self.closing { DownReason::Shutdown } else { DownReason::Stop }
    }

    async fn start(&mut self, request: StartRequest) -> Outcome {
        let StartRequest { run, tun, system_proxy } = request;
        let runtime = match self.prepare(&run, tun) {
            Ok(runtime) => runtime,
            Err(error) => {
                self.startup_output.send_replace(StartupOutput::default());
                return self.fail_start(error).await;
            }
        };
        self.failed = false;
        self.set(|s| {
            s.state = CoreState::CheckingConfig;
            s.system_proxy = system_proxy;
            s.proxy_request += 1;
            s.last_error = None;
            s.last_exit = None;
            s.failure_reason = None;
            s.unavailable_ports.clear();
        });
        let checked = {
            let launcher = Arc::clone(&self.launcher);
            let (stop, stopped) = oneshot::channel();
            let check = launcher.check(&runtime.config, stopped);
            tokio::pin!(check);
            let checked = loop {
                tokio::select! {
                    biased;
                    input = input(&mut self.rx, &mut self.sessions) => if self.interrupts(input) {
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
                let _ = stop.send(());
                let _ = check.await;
                return Outcome::Interrupted;
            };
            checked
        };
        match checked {
            Ok(()) => {}
            Err(CheckError::Rejected(message)) => return self.fail_start(Failure::Check(message)).await,
            Err(CheckError::NotRun(message)) => {
                self.startup_output.send_replace(StartupOutput::default());
                return self.fail_start(Failure::Start(message)).await;
            }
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
        while !self.superseded() {
            if self.sessions.has_changed().unwrap_or(false) {
                self.take(Input::SessionsChanged);
                continue;
            }
            match self.rx.try_recv() {
                Ok(command) => self.handle(command),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.close(None),
            }
        }
        if self.superseded() {
            if replaced {
                self.down(self.interruption());
            }
            return Outcome::Interrupted;
        }
        self.launch(runtime, run).await
    }

    fn prepare(&self, run: &Run, tun: bool) -> Result<Prepared, Failure> {
        let config = Config::parse(&run.config_json).map_err(|e| Failure::Config(e.to_string()))?;
        let preferred = &run.overrides;
        let replaced = self.status.borrow().running.as_ref().map(|r| r.overrides.clone());
        let held = |port: u16| {
            let o = replaced.as_ref()?;
            [(o.proxy_port, o.allow_lan), (o.api.port, o.api.allow_lan)].into_iter().find(|(p, _)| *p == port).map(|(_, lan)| lan)
        };
        let interfaces = if preferred.allow_lan || preferred.api.allow_lan {
            ports::interface_addresses().map_err(|e| Failure::Start(format!("listing the interface addresses: {e}")))?
        } else {
            Vec::new()
        };
        let mut overrides = preferred.clone().with_default_ports();
        let unavailable = runtime_config::unavailable_ports(&config, &overrides, |port, lan| port_is_free(port, lan, held(port), &interfaces));
        if !unavailable.is_empty() {
            for PortUnavailable { kind, port, suggested } in &unavailable {
                tracing::info!(?kind, port, ?suggested, "port unavailable");
            }
            return Err(Failure::PortUnavailable(unavailable));
        }
        if overrides.api.secret.is_empty() {
            overrides.api.secret = random_secret().map_err(|e| Failure::Start(format!("generating the API secret: {e}")))?;
        }
        let output = runtime_config::generate(config, &overrides, tun).map_err(Failure::Config)?;
        let report = output.report;
        let endpoint = ApiEndpoint { port: overrides.api.port, secret: overrides.api.secret.clone(), web_dashboard: report.facts.web_dashboard };
        for rewrite in &report.rewrites {
            tracing::info!(%rewrite, "runtime config rewrite");
        }
        Ok(Prepared { config: output.config.to_json(), endpoint, tun: report.facts.tun, overrides })
    }

    async fn launch(&mut self, runtime: Prepared, run: Run) -> Outcome {
        let invocation_id = self.status.borrow().invocation_id + 1;
        self.set(|s| {
            s.state = CoreState::Starting;
            s.invocation_id = invocation_id;
        });
        let output = OutputSink::start(&self.startup_output, invocation_id);
        let mut process = match self.launcher.spawn(&runtime.config, output.clone()).await {
            Ok(process) => process,
            Err(message) => {
                self.down(DownReason::Exited);
                return self.fail_start(Failure::Start(message)).await;
            }
        };
        let (pid, spawn_time_ms) = (process.pid(), now());

        // sing-box can download remote rule-sets and providers before its API starts listening.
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
        tokio::pin!(ready);
        let version = loop {
            tokio::select! {
                biased;
                input = input(&mut self.rx, &mut self.sessions) => if self.interrupts(input) {
                    self.down(self.interruption());
                    self.set(|s| s.state = CoreState::Stopping);
                    terminate(&mut process, self.policy.stop_timeout).await;
                    return Outcome::Interrupted;
                },
                exit = process.wait() => {
                    self.down(DownReason::Exited);
                    return self.fail_start(Failure::Exited(exit)).await;
                }
                version = &mut ready => break version,
            }
        };
        output.stop_recording();

        let (profile_id, config_json, runtime_json) = (run.profile_id.clone(), Arc::from(run.config_json.as_str()), Arc::from(runtime.config));
        self.running = Some(process);
        self.set(|s| {
            s.state = CoreState::Running;
            s.running = Some(RunningCore {
                endpoint: runtime.endpoint,
                core_version: version,
                pid,
                spawn_time_ms,
                overrides: runtime.overrides,
                tun: runtime.tun,
                profile_id,
                config_json,
                runtime_json,
            });
            s.last_exit = None;
        });
        Outcome::Running
    }

    async fn fail_start(&mut self, error: Failure) -> Outcome {
        tracing::warn!(reason = ?error.reason(), error = error.without_core_output(), "start failed");
        self.stop_core(DownReason::Stop).await;
        let (message, reason) = (error.to_string(), error.reason());
        let (exit, unavailable_ports) = match error {
            Failure::Exited(exit) => (Some(exit), Vec::new()),
            Failure::PortUnavailable(ports) => (None, ports),
            Failure::Config(_) | Failure::Check(_) | Failure::Start(_) => (None, Vec::new()),
        };
        self.fail(message, exit, reason, unavailable_ports);
        Outcome::Failed
    }

    fn exited(&mut self, exit: ExitInfo) {
        self.running.take();
        self.down(DownReason::Exited);
        tracing::warn!(reason = exit_reason(&exit), "core exited unexpectedly");
        self.fail(exit_reason(&exit), Some(exit), FailureReason::ExitedUnexpectedly, Vec::new());
    }

    fn fail(&mut self, error: String, exit: Option<ExitInfo>, reason: FailureReason, unavailable_ports: Vec<PortUnavailable>) {
        self.failed = true;
        self.set(|s| {
            s.state = CoreState::Failed;
            s.running = None;
            s.last_error = Some(error);
            s.last_exit = exit;
            s.failure_reason = Some(reason);
            s.unavailable_ports = unavailable_ports;
        });
    }

    async fn stop_core(&mut self, reason: DownReason) -> Option<ExitInfo> {
        let mut process = self.running.take()?;
        self.down(reason);
        if reason != DownReason::Replace {
            self.set(|s| s.state = CoreState::Stopping);
        }
        Some(terminate(&mut process, self.policy.stop_timeout).await)
    }

    fn down(&mut self, reason: DownReason) {
        self.down_since_stop_core = true;
        let invocation_id = self.status.borrow().invocation_id;
        self.cleanup_failures = self.hooks.core_going_down(reason, invocation_id);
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
    }
}

struct Prepared {
    config: String,
    endpoint: ApiEndpoint,
    tun: Option<TunFacts>,
    overrides: Overrides,
}

async fn input(rx: &mut mpsc::Receiver<Command>, sessions: &mut watch::Receiver<Sessions>) -> Input {
    tokio::select! {
        biased;
        Ok(()) = sessions.changed() => Input::SessionsChanged,
        command = rx.recv() => Input::Command(command),
    }
}

async fn wait_for<P: CoreProcess>(running: &mut Option<P>) -> ExitInfo {
    match running {
        Some(process) => process.wait().await,
        None => std::future::pending().await,
    }
}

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

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn exit_reason(exit: &ExitInfo) -> String {
    match (exit.code, exit.signal) {
        (_, Some(signal)) => format!("the core was killed by signal {signal}"),
        (Some(code), None) => format!("the core exited with code {code}"),
        (None, None) => "the core exited".to_owned(),
    }
}

fn start_error(exit: &ExitInfo) -> String {
    let how = exit_reason(exit);
    match exit.process_output_excerpt.lines().map(str::trim).rfind(|line| !line.is_empty()) {
        Some(last) => format!("{how}: {last}"),
        None => how,
    }
}

fn port_is_free(port: u16, lan: bool, held: Option<bool>, interfaces: &[Ipv4Addr]) -> bool {
    let mut addresses = if lan { [&[Ipv4Addr::UNSPECIFIED][..], interfaces].concat() } else { vec![Ipv4Addr::LOCALHOST] };
    if let Some(held_lan) = held {
        let own = if held_lan { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
        addresses.retain(|ip| *ip != own);
    }
    addresses.into_iter().all(|ip| match ports::try_bind(ip, port) {
        Ok(()) => true,
        Err(error) => error.kind() == std::io::ErrorKind::AddrNotAvailable,
    })
}

pub fn random_secret() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn dir_size(dir: &std::path::Path) -> std::io::Result<u64> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut size = 0;
    for entry in entries {
        let entry = entry?;
        size += if entry.file_type()?.is_dir() { dir_size(&entry.path())? } else { entry.metadata()?.len() };
    }
    Ok(size)
}

fn empty_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() { std::fs::remove_dir_all(entry.path())? } else { std::fs::remove_file(entry.path())? }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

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
        assert!(!port_is_free(port, true, None, LOOPBACK));
    }

    #[test]
    fn an_interface_address_gone_since_it_was_listed_is_not_tried() {
        // RFC 5737 reserves 192.0.2.0/24 for documentation.
        assert!(port_is_free(free_port(), true, None, &[Ipv4Addr::LOCALHOST, Ipv4Addr::new(192, 0, 2, 1)]));
    }

    #[test]
    fn the_replaced_cores_own_address_is_the_only_one_not_tried() {
        let port = free_port();
        let _core = listening(Ipv4Addr::LOCALHOST, port);
        assert!(port_is_free(port, false, Some(false), LOOPBACK));
        assert!(port_is_free(port, true, Some(false), LOOPBACK));
        let _other = listening(Ipv4Addr::UNSPECIFIED, port);
        assert!(!port_is_free(port, true, Some(false), LOOPBACK));

        let port = free_port();
        let _core = listening(Ipv4Addr::UNSPECIFIED, port);
        assert!(port_is_free(port, false, Some(true), LOOPBACK));
        assert!(port_is_free(port, true, Some(true), LOOPBACK));
        let _other = listening(Ipv4Addr::LOCALHOST, port);
        assert!(!port_is_free(port, false, Some(true), LOOPBACK));
    }

}

#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Arc;

    use super::{ApiEndpoint, CoreState, Overrides, RunningCore, Status};

    pub fn status(state: CoreState, invocation_id: u64, port: Option<u16>) -> Status {
        Status {
            state,
            invocation_id,
            running: port.map(|proxy_port| RunningCore {
                endpoint: ApiEndpoint { port: 9090, secret: String::new(), web_dashboard: false },
                core_version: String::new(),
                pid: 1,
                spawn_time_ms: 0,
                overrides: Overrides { proxy_port, ..Default::default() },
                tun: None,
                profile_id: String::new(),
                config_json: Arc::from(""),
                runtime_json: Arc::from(""),
            }),
            last_exit: None,
            last_error: None,
            failure_reason: None,
            unavailable_ports: Vec::new(),
            system_proxy: false,
            proxy_request: 0,
        }
    }
}
