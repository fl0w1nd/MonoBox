//! Core lifecycle owned by helperd (docs/research/macos-lifecycle.md §2).
//!
//! One actor task owns the sing-box child. Commands are handled one at a time; a Stop that
//! arrives during a start aborts it, a Start or Restart supersedes it (the newest request wins,
//! e.g. the GUI's Start while helperd is still resuming the last good config). Every process start gets a fresh API port, secret and
//! generation. Replacing a running config checks the candidate first, and if the new process
//! fails to come up, the last good config is started once more. An unexpected exit restarts the
//! last good config with backoff until the retry budget runs out.

use std::future::Future;
use std::net::TcpListener;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use singbox_config::{Config, Rewrite, Runtime};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, sleep_until};

use crate::proxy::ProxySpec;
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
    /// Delay before each automatic restart; its length is the retry budget.
    pub backoff: Vec<Duration>,
    /// Running this long resets the retry budget.
    pub healthy_after: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            ready_timeout: Duration::from_secs(15),
            probe_interval: Duration::from_millis(200),
            stop_timeout: Duration::from_secs(12),
            backoff: vec![Duration::from_secs(1), Duration::from_secs(5), Duration::from_secs(15)],
            healthy_after: Duration::from_secs(60),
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
    Backoff { attempt: usize, retry_at: Instant },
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
    /// Where the system proxy points for the current config (its proxy inbound), if anywhere.
    pub system_proxy: Option<ProxySpec>,
    pub last_exit: Option<ExitInfo>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid config: {0}")]
    Config(String),
    #[error("config check failed: {0}")]
    Check(String),
    #[error("core failed to start: {0}")]
    Start(String),
    #[error("stopped while starting")]
    Aborted,
    #[error("superseded by a newer start")]
    Superseded,
    #[error("no config to start")]
    NoConfig,
    #[error("stop the core first")]
    Running,
    #[error("working directory: {0}")]
    WorkDir(String),
    #[error("state: {0}")]
    State(String),
    #[error("supervisor is gone")]
    Gone,
}

/// Desired state, persisted so helperd restarts (launchd KeepAlive, reboot) resume it.
/// Only an explicit Stop clears `running`; shutdown keeps it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    pub running: bool,
    /// The last profile that came up successfully.
    pub last_good: Option<String>,
}

enum Command {
    Start { profile: String, reply: oneshot::Sender<Result<Status, Error>> },
    Restart { reply: oneshot::Sender<Result<Status, Error>> },
    Stop { reply: oneshot::Sender<Result<(), Error>> },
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
    /// Starts `profile`, replacing the running config if any. Resolves once the core is up.
    pub async fn start(&self, profile: String) -> Result<Status, Error> {
        self.call(|reply| Command::Start { profile, reply }).await?
    }

    /// Restarts the last good config with fresh credentials.
    pub async fn restart(&self) -> Result<Status, Error> {
        self.call(|reply| Command::Restart { reply }).await?
    }

    pub async fn stop(&self) -> Result<(), Error> {
        self.call(|reply| Command::Stop { reply }).await?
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

struct Running<P> {
    process: P,
    started_at: Instant,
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
    running: Option<Running<L::Process>>,
    attempt: usize,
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
            system_proxy: None,
            last_exit: None,
            last_error: None,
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
            attempt: 0,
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
            let retry_at = match self.status.borrow().state {
                CoreState::Backoff { retry_at, .. } => Some(retry_at),
                _ => None,
            };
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
                () = sleep_until(retry_at.unwrap_or_else(Instant::now)), if retry_at.is_some() => {
                    self.retry().await;
                }
            }
        }
    }

    /// helperd (re)started: bring back what was running before.
    async fn resume(&mut self) {
        let intent = self.load_intent();
        if let (true, Some(profile)) = (intent.running, intent.last_good) {
            tracing::info!("resuming the last good config");
            if let Err(error) = self.start(profile).await {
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
            Command::Start { profile, reply } => {
                self.attempt = 0;
                let result = self.start(profile).await;
                let _ = reply.send(result.map(|()| self.status.borrow().clone()));
            }
            Command::Restart { reply } => {
                self.attempt = 0;
                let result = match self.load_intent().last_good {
                    Some(profile) => self.start(profile).await,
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
            Command::Shutdown { .. } => unreachable!("handled in run"),
        }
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
    async fn start(&mut self, profile: String) -> Result<(), Error> {
        let runtime = self.prepare(&profile)?;
        let previous = self.status.borrow().state.clone();
        self.set(|s| s.state = CoreState::Checking);
        if let Err(message) = self.launcher.check(&runtime.config).await {
            // The running core, if any, is untouched.
            self.set(|s| {
                s.state = previous;
                s.last_error = Some(format!("check: {message}"));
            });
            return Err(Error::Check(message));
        }

        let replacing = self.running.is_some();
        // A failed start falls back to the last good config if the core was meant to be running
        // (replacing, resuming, restarting after a crash), not after an explicit Stop.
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
                })?;
                Ok(())
            }
            Err(error) => {
                let last_good = self.load_intent().last_good.filter(|good| *good != profile);
                let fall_back = was_running && !matches!(error, Error::Aborted | Error::Superseded);
                if let (true, Some(good)) = (fall_back, last_good) {
                    tracing::warn!(%error, "new config failed, rolling back to the last good one");
                    if let Ok(runtime) = self.prepare(&good) {
                        let _ = self.launch(runtime).await;
                    }
                    self.set(|s| s.last_error = Some(error.to_string()));
                }
                Err(error)
            }
        }
    }

    async fn retry(&mut self) {
        let Some(profile) = self.load_intent().last_good else {
            self.set(|s| s.state = CoreState::Fatal);
            return;
        };
        match self.start(profile).await {
            Ok(()) | Err(Error::Superseded) => {}
            Err(error) => {
                tracing::warn!(%error, attempt = self.attempt, "restart failed");
                self.schedule_retry();
            }
        }
    }

    fn prepare(&mut self, profile: &str) -> Result<Prepared, Error> {
        let config = Config::parse(profile).map_err(|e| Error::Config(e.to_string()))?;
        let endpoint = ApiEndpoint { port: free_port()?, secret: random_secret()? };
        let system_proxy = config.proxy_inbound().map(|inbound| ProxySpec::from(&inbound));
        let (config, rewrites) =
            config.into_runtime(&Runtime { api_port: endpoint.port, api_secret: &endpoint.secret, cache_file: &self.work_dir.join("cache.db") });
        Ok(Prepared { config: config.to_json(), endpoint, rewrites, system_proxy })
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
            s.system_proxy = runtime.system_proxy.clone();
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
                    return Err(self.fail(Error::Start(exit_message(&exit))));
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
                    None => {}
                },
                result = self.launcher.probe(&runtime.endpoint) => match result {
                    Ok(version) => break version,
                    Err(_) if Instant::now() >= deadline => {
                        terminate(&mut process, self.policy.stop_timeout).await;
                        return Err(self.fail(Error::Start("the API did not answer in time".into())));
                    }
                    Err(_) => sleep(self.policy.probe_interval).await,
                },
            }
        };

        self.running = Some(Running { process, started_at: Instant::now() });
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

    /// The running core exited on its own.
    fn exited(&mut self, exit: ExitInfo) {
        let ran_for = self.running.take().map(|r| r.started_at.elapsed()).unwrap_or_default();
        self.down(DownReason::Exited);
        tracing::warn!(?exit, "core exited");
        if ran_for >= self.policy.healthy_after {
            self.attempt = 0;
        }
        self.set(|s| {
            s.endpoint = None;
            s.pid = None;
            s.last_error = Some(exit_message(&exit));
            s.last_exit = Some(exit);
        });
        self.schedule_retry();
    }

    fn schedule_retry(&mut self) {
        match self.policy.backoff.get(self.attempt) {
            Some(delay) => {
                self.attempt += 1;
                let (attempt, retry_at) = (self.attempt, Instant::now() + *delay);
                self.set(|s| s.state = CoreState::Backoff { attempt, retry_at });
            }
            None => self.set(|s| s.state = CoreState::Fatal),
        }
    }

    async fn stop_core(&mut self, reason: DownReason) {
        let Some(mut running) = self.running.take() else { return };
        self.down(reason);
        if reason != DownReason::Replace {
            self.set(|s| s.state = CoreState::Stopping);
        }
        let exit = terminate(&mut running.process, self.policy.stop_timeout).await;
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
    system_proxy: Option<ProxySpec>,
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

fn exit_message(exit: &ExitInfo) -> String {
    let how = match (exit.code, exit.signal) {
        (_, Some(signal)) => format!("killed by signal {signal}"),
        (Some(code), None) => format!("exited with code {code}"),
        (None, None) => "exited".to_owned(),
    };
    match exit.stderr_tail.trim() {
        "" => how,
        tail => format!("{how}: {tail}"),
    }
}

/// A port that was free a moment ago. The core may still lose the race to bind it; that shows
/// up as a start failure, and the next start picks another port.
fn free_port() -> Result<u16, Error> {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .map_err(|e| Error::Start(format!("no free port: {e}")))
}

fn random_secret() -> Result<String, Error> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| Error::Start(format!("no randomness: {e}")))?;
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
