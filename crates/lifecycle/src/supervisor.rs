//! Core lifecycle owned by helperd.
//!
//! One actor task owns the sing-box child. Commands are handled one at a time; a Stop that
//! arrives during a start aborts it, a Start or Restart supersedes it (the newest request wins,
//! e.g. the GUI's Start while helperd is still resuming the last good config). Every process start
//! gets a new generation. Replacing a running config checks the candidate first, and if the new process
//! fails to come up, the last good config is started once more. An unexpected exit is final: the
//! core stays down (Fatal) and the running intent is cleared, so nothing brings it back on its own.
//!
//! Every config also gets the GUI's overrides (see `singbox_config`): the system proxy inbound and
//! the `api` service, each on the port the GUI prefers or the next free one up (a port the
//! replaced core holds counts as free: it lets go before the new one binds). The ports in use are
//! in the status.

use std::future::Future;
use std::net::TcpListener;
use std::time::Duration;

use serde::{Deserialize, Serialize};
pub use singbox_config::rewrite::TunFacts;
pub use singbox_config::{ApiOverrides, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DnsMode, Overrides, TunOverrides};
use singbox_config::rewrite::{self, Context};
use singbox_config::{Config, Rewrite};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep};

use crate::state_file::JsonFile;

/// How a core process ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// Last lines of stderr: startup errors never reach the API.
    pub stderr_tail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiEndpoint {
    pub port: u16,
    pub secret: String,
}

/// Starts sing-box. The real one runs the pinned binary; tests use a fake.
pub trait CoreLauncher: Send + 'static {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: CoreState,
    /// Increases with every process start; results tagged with an older one are stale.
    pub generation: u64,
    /// Set only while `Started`.
    pub endpoint: Option<ApiEndpoint>,
    pub core_version: Option<String>,
    pub pid: Option<u32>,
    pub rewrites: Vec<Rewrite>,
    /// The overrides with the ports bound, from the start of a process until it is replaced.
    pub overrides: Option<Overrides>,
    /// The tun inbound of that process, if it has one.
    pub tun: Option<TunFacts>,
    /// How the current generation's process ended; cleared when acknowledged or the next one starts.
    pub last_exit: Option<ExitInfo>,
    pub last_error: Option<String>,
    /// `Fatal` because the running core exited on its own, not because a start failed.
    pub crashed: bool,
}

impl Status {
    /// Port of the system proxy inbound.
    pub fn proxy_port(&self) -> Option<u16> {
        self.overrides.as_ref().map(|o| o.proxy_port)
    }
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

/// Desired state, persisted so helperd restarts (launchd KeepAlive, reboot) resume it.
/// An explicit Stop and a crash clear `running`; shutdown keeps it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    pub running: bool,
    /// The last profile that came up successfully.
    pub last_good: Option<String>,
    /// The overrides of the last Start, ports as preferred.
    #[serde(default)]
    pub overrides: Option<Overrides>,
}

enum Command {
    Start { profile: String, overrides: Overrides, reply: oneshot::Sender<Result<Status, Error>> },
    Restart { reply: oneshot::Sender<Result<Status, Error>> },
    Stop { reply: oneshot::Sender<Result<(), Error>> },
    ClearError { reply: oneshot::Sender<Status> },
    Shutdown { reply: oneshot::Sender<()> },
    /// The working directory's size, or with `clean` emptying it first.
    WorkDir { clean: bool, reply: oneshot::Sender<Result<u64, Error>> },
}

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Command>,
    status: watch::Receiver<Status>,
    work_dir: std::path::PathBuf,
}

impl Handle {
    /// Starts `profile` with `overrides`, replacing the running config if any. Resolves once the
    /// core is up.
    pub async fn start(&self, profile: String, overrides: Overrides) -> Result<Status, Error> {
        self.call(|reply| Command::Start { profile, overrides, reply }).await?
    }

    /// Restarts the last good config with the last overrides.
    pub async fn restart(&self) -> Result<Status, Error> {
        self.call(|reply| Command::Restart { reply }).await?
    }

    pub async fn stop(&self) -> Result<(), Error> {
        self.call(|reply| Command::Stop { reply }).await?
    }

    /// Acknowledges the failure without changing the running core or its saved intent.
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

    /// Stops the core but keeps the running intent (helperd exiting).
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
    launcher: L,
    hooks: H,
    policy: Policy,
    intent: JsonFile<Intent>,
    /// The core's working directory; its cache file is pinned in it.
    work_dir: std::path::PathBuf,
    rx: mpsc::Receiver<Command>,
    status: watch::Sender<Status>,
    running: Option<L::Process>,
    /// A Start or Restart that superseded an in-progress start; handled next.
    pending: Option<Command>,
}

impl<L: CoreLauncher, H: Hooks> Supervisor<L, H> {
    /// `state_dir` holds `intent.json`; `work_dir` is the core's, where its cache file is pinned.
    pub fn spawn(launcher: L, hooks: H, policy: Policy, state_dir: &std::path::Path, work_dir: std::path::PathBuf) -> Handle {
        let (tx, rx) = mpsc::channel(16);
        let (status, status_rx) = watch::channel(Status {
            state: CoreState::Stopped,
            generation: 0,
            endpoint: None,
            core_version: None,
            pid: None,
            rewrites: Vec::new(),
            overrides: None,
            tun: None,
            last_exit: None,
            last_error: None,
            crashed: false,
        });
        let handle = Handle { tx, status: status_rx, work_dir: work_dir.clone() };
        let supervisor = Self {
            launcher,
            hooks,
            policy,
            intent: JsonFile::new(state_dir.join("intent.json")),
            work_dir,
            rx,
            status,
            running: None,
            pending: None,
        };
        tokio::spawn(supervisor.run());
        handle
    }

    async fn run(mut self) {
        self.resume().await;
        loop {
            if let Some(command) = self.pending.take() {
                self.handle(command).await;
                continue;
            }
            tokio::select! {
                command = self.rx.recv() => match command {
                    Some(Command::Shutdown { reply }) => {
                        self.shutdown().await;
                        let _ = reply.send(());
                        return;
                    }
                    // Every handle dropped: helperd is exiting.
                    None => return self.shutdown().await,
                    Some(command) => self.handle(command).await,
                },
                exit = wait_for(&mut self.running) => self.exited(exit),
            }
        }
    }

    /// helperd (re)started: bring back what was running before.
    async fn resume(&mut self) {
        let intent = self.load_intent();
        if let (true, Some(profile)) = (intent.running, intent.last_good) {
            tracing::info!("resuming the last good config");
            if let Err(error) = self.start(profile, intent.overrides.unwrap_or_default()).await {
                tracing::warn!(%error, "resume failed");
            }
        }
    }

    /// Stops the core but keeps the running intent, so the next helperd start resumes it.
    async fn shutdown(&mut self) {
        self.stop_core(DownReason::Shutdown).await;
        self.set(|s| s.state = CoreState::Stopped);
    }

    async fn handle(&mut self, command: Command) {
        match command {
            Command::Start { profile, overrides, reply } => {
                let result = self.start(profile, overrides).await;
                let _ = reply.send(result.map(|()| self.status.borrow().clone()));
            }
            Command::Restart { reply } => {
                let intent = self.load_intent();
                let result = match intent.last_good {
                    Some(profile) => self.start(profile, intent.overrides.unwrap_or_default()).await,
                    None => Err(Error::NoConfig),
                };
                let _ = reply.send(result.map(|()| self.status.borrow().clone()));
            }
            Command::Stop { reply } => {
                let result = self.save_intent(|i| i.running = false);
                self.stop_core(DownReason::Stop).await;
                self.set(|s| s.state = CoreState::Stopped);
                let _ = reply.send(result);
            }
            Command::WorkDir { clean, reply } => {
                let _ = reply.send(self.work_dir(clean));
            }
            Command::ClearError { reply } => {
                let _ = reply.send(self.clear_error());
            }
            Command::Shutdown { .. } => unreachable!("handled in run"),
        }
    }

    fn clear_error(&self) -> Status {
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
        }
        dir_size(&self.work_dir).map_err(error)
    }

    /// Check → (stop old) → spawn → wait until the API answers. On failure after the old core
    /// was stopped, the last good config is started once more.
    async fn start(&mut self, profile: String, overrides: Overrides) -> Result<(), Error> {
        let runtime = self.prepare(&profile, &overrides)?;
        let previous = self.status.borrow().state.clone();
        self.set(|s| s.state = CoreState::Checking);
        if let Err(message) = self.launcher.check(&runtime.config).await {
            // The running core, if any, is untouched.
            self.set(|s| {
                s.state = previous;
                s.last_error = Some(format!("配置校验失败：{message}"));
            });
            return Err(Error::Check(message));
        }

        let replacing = self.running.is_some();
        // A failed start falls back to the last good config if the core was meant to be running
        // (replacing, resuming), not after an explicit Stop or a crash.
        let was_running = replacing || self.load_intent().running;
        if replacing {
            self.set(|s| s.state = CoreState::Replacing);
            self.stop_core(DownReason::Replace).await;
        }

        match self.launch(runtime).await {
            Ok(()) => {
                self.save_intent(|i| {
                    i.running = true;
                    i.last_good = Some(profile);
                    i.overrides = Some(overrides);
                })?;
                Ok(())
            }
            Err(error) => {
                let intent = self.load_intent();
                let preferred = intent.overrides.unwrap_or_default();
                // The same profile with other overrides (the tun switch) rolls back too.
                let last_good = intent.last_good.filter(|good| *good != profile || preferred != overrides);
                let fall_back = was_running && !matches!(error, Error::Aborted | Error::Superseded);
                if let (true, Some(good)) = (fall_back, last_good) {
                    tracing::warn!(%error, "new config failed, rolling back to the last good one");
                    if let Ok(runtime) = self.prepare(&good, &preferred) {
                        let _ = self.launch(runtime).await;
                    }
                    self.set(|s| s.last_error = Some(error.to_string()));
                }
                Err(error)
            }
        }
    }

    /// The runtime config: `preferred` with its ports bound and a secret if it has none.
    fn prepare(&mut self, profile: &str, preferred: &Overrides) -> Result<Prepared, Error> {
        let config = Config::parse(profile).map_err(|e| Error::Config(e.to_string()))?;
        let mut taken: Vec<u16> = config.listen_ports().collect();
        // The core being replaced holds its ports, and gives them up before the new one binds.
        let held: Vec<u16> = match (&self.running, &self.status.borrow().overrides) {
            (Some(_), Some(o)) => vec![o.proxy_port, o.api.port],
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
        let output = rewrite::apply(config, &Context { overrides: &overrides, cache_file: &self.work_dir.join("cache.db") });
        let report = output.report;
        // The core does not start (or panics) answering DNS with no address to answer on.
        if report.facts.tun.as_ref().is_some_and(|tun| tun.dns_mode != DnsMode::Disabled && tun.dns_address.is_empty()) {
            return Err(Error::Config("虚拟网卡地址没有可用的 DNS 地址".into()));
        }
        Ok(Prepared { config: output.config.to_json(), endpoint, rewrites: report.rewrites, tun: report.facts.tun, overrides })
    }

    /// Spawns and waits for readiness. A Stop arriving meanwhile aborts the start.
    async fn launch(&mut self, runtime: Prepared) -> Result<(), Error> {
        let generation = self.status.borrow().generation + 1;
        self.set(|s| {
            s.state = CoreState::Starting;
            s.generation = generation;
            s.endpoint = None;
            s.core_version = None;
            s.pid = None;
            s.rewrites = runtime.rewrites.clone();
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
                command = self.rx.recv() => match command {
                    Some(Command::Stop { reply }) => {
                        let intent = self.save_intent(|i| i.running = false);
                        terminate(&mut process, self.policy.stop_timeout).await;
                        self.set(|s| { s.state = CoreState::Stopped; s.pid = None; });
                        let _ = reply.send(intent);
                        return Err(Error::Aborted);
                    }
                    Some(Command::Shutdown { reply }) => {
                        terminate(&mut process, self.policy.stop_timeout).await;
                        self.set(|s| { s.state = CoreState::Stopped; s.pid = None; });
                        let _ = reply.send(());
                        return Err(Error::Aborted);
                    }
                    Some(command @ (Command::Start { .. } | Command::Restart { .. })) => {
                        tracing::info!("start superseded by a newer request");
                        self.down(DownReason::Replace);
                        terminate(&mut process, self.policy.stop_timeout).await;
                        self.set(|s| s.pid = None);
                        self.pending = Some(command);
                        return Err(Error::Superseded);
                    }
                    Some(Command::WorkDir { clean, reply }) => {
                        let _ = reply.send(self.work_dir(clean));
                    }
                    Some(Command::ClearError { reply }) => {
                        let _ = reply.send(self.clear_error());
                    }
                    None => {}
                },
                result = self.launcher.probe(&runtime.endpoint) => match result {
                    Ok(version) => break version,
                    Err(_) if Instant::now() >= deadline => {
                        terminate(&mut process, self.policy.stop_timeout).await;
                        return Err(self.fail(Error::Start("核心 API 就绪超时".into())));
                    }
                    Err(_) => sleep(self.policy.probe_interval).await,
                },
            }
        };

        self.running = Some(process);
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
        if let Err(error) = self.save_intent(|i| i.running = false) {
            tracing::warn!(%error, "clearing the running intent");
        }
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

    fn load_intent(&self) -> Intent {
        self.intent.load().unwrap_or_else(|error| {
            tracing::error!(%error, "unreadable intent, treating as stopped");
            None
        }).unwrap_or_default()
    }

    fn save_intent(&self, change: impl FnOnce(&mut Intent)) -> Result<(), Error> {
        let mut intent = self.load_intent();
        change(&mut intent);
        self.intent.save(&intent).map_err(|e| Error::State(e.to_string()))
    }

    fn set(&self, change: impl FnOnce(&mut Status)) {
        self.status.send_modify(change);
    }
}

struct Prepared {
    config: String,
    endpoint: ApiEndpoint,
    rewrites: Vec<Rewrite>,
    tun: Option<TunFacts>,
    overrides: Overrides,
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

/// `preferred`, or the first port above it that is not `taken` and is `held` by the replaced core
/// or was free a moment ago. The core may still lose the race to bind it; that shows up as a start
/// failure.
fn next_free(preferred: u16, lan: bool, taken: &[u16], held: &[u16]) -> Result<u16, Error> {
    let port = (preferred..=u16::MAX)
        .find(|port| !taken.contains(port) && (held.contains(port) || port_is_free(*port, lan)))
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
    use super::{CoreState, Overrides, Status};

    /// A status with the proxy port bound, or none bound yet.
    pub fn status(state: CoreState, generation: u64, port: Option<u16>) -> Status {
        Status {
            state,
            generation,
            endpoint: None,
            core_version: None,
            pid: None,
            rewrites: Vec::new(),
            overrides: port.map(|proxy_port| Overrides { proxy_port, ..Default::default() }),
            tun: None,
            last_exit: None,
            last_error: None,
            crashed: false,
        }
    }
}
