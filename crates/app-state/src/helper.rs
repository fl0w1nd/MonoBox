use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use helper_api::HelperClient;
use helper_api::proto::{self, ApplyRequest, Empty, Events, SystemProxyState};
use lifecycle::events::Event;
use singbox_config::Overrides;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_stream::StreamExt;
use tonic::transport::Channel;

use crate::installer::BundleCheck;
use crate::profiles::ProfileId;
use crate::startup::StartupLog;
use crate::{Error, ErrorKind};

const RETRY: Duration = Duration::from_secs(2);

type Client = HelperClient<Channel>;

#[derive(Debug, Clone, PartialEq)]
pub enum Connection {
    Connecting,
    EndpointMissing,
    Unreachable(String),
    /// helperd is not the helper or does not run the core the GUI ships.
    Mismatch,
    Connected { status: Box<proto::Status> },
}

/// What helperd's `Info` must report before the GUI opens a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub helper_sha256: String,
    pub core_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mismatch {
    Helper,
    Core,
}

impl Requirement {
    pub fn check(&self, info: &proto::Info) -> Result<(), Mismatch> {
        if info.executable_sha256 != self.helper_sha256 {
            return Err(Mismatch::Helper);
        }
        if info.core_sha256 != self.core_sha256 {
            return Err(Mismatch::Core);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Running,
    Idle,
    Failed,
}

pub fn failed_text(status: &proto::Status) -> &'static str {
    use proto::FailureReason as R;
    match status.failure_reason() {
        R::ConfigInvalid => "无效的配置",
        R::ConfigCheckFailed => "配置校验失败",
        R::ExitedUnexpectedly => "核心崩溃",
        R::StartFailed | R::Unspecified => "启动失败",
    }
}

pub fn status_line(connection: &Connection) -> (&'static str, Health) {
    use proto::CoreState;
    match connection {
        Connection::EndpointMissing => ("Helper 未安装", Health::Idle),
        Connection::Unreachable(_) => ("Helper 未连接", Health::Failed),
        Connection::Mismatch => ("Helper 需要更新", Health::Failed),
        Connection::Connected { status, .. } => match status.state() {
            CoreState::Running => ("运行中", Health::Running),
            CoreState::Failed => (failed_text(status), Health::Failed),
            CoreState::CheckingConfig | CoreState::Starting | CoreState::Replacing => ("启动中…", Health::Idle),
            CoreState::Stopping => ("停止中…", Health::Idle),
            CoreState::Stopped => ("未运行", Health::Idle),
        },
        // Only for a moment after launch.
        Connection::Connecting => ("未运行", Health::Idle),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunConfig {
    pub config_json: String,
    pub overrides: Overrides,
    pub profile_id: ProfileId,
}

enum Input {
    Config(RunConfig),
    SwitchOn { system_proxy: Option<bool>, tun: Option<bool>, config: RunConfig, reply: oneshot::Sender<Result<(), Error>> },
    Command(Command),
}

impl From<Command> for Input {
    fn from(command: Command) -> Self {
        Self::Command(command)
    }
}

enum Command {
    SwitchOff { system_proxy: Option<bool>, tun: Option<bool>, reply: oneshot::Sender<Result<(), Error>> },
    ResetFailed { reply: oneshot::Sender<Result<(), Error>> },
    Clean { reply: oneshot::Sender<Result<proto::WorkingDirectory, Error>> },
    StopCore {
        #[cfg(windows)]
        local_proxy: crate::system_proxy::LocalProxy,
        /// Ends the writer loop (and Windows proxy task) once StopCore succeeds.
        quit: bool,
        reply: oneshot::Sender<Result<(), Error>>,
    },
}

pub struct Helper {
    connection: watch::Receiver<Connection>,
    proxy: watch::Receiver<Option<SystemProxyState>>,
    events: watch::Receiver<Option<Events>>,
    startup_output: watch::Receiver<StartupLog>,
    local_events: watch::Receiver<Vec<Event>>,
    client: watch::Receiver<Option<Client>>,
    published: std::sync::Mutex<Option<RunConfig>>,
    config_failure: watch::Receiver<Option<Error>>,
    commands: mpsc::UnboundedSender<Input>,
    runtime: Handle,
    #[cfg(windows)]
    local_proxy: crate::system_proxy::LocalProxy,
}

impl Helper {
    /// With `bundle`, opens a session only with a helperd that meets its requirement.
    pub fn spawn(runtime: &Handle, endpoint: PathBuf, bundle: Option<BundleCheck>) -> Self {
        let (connection_tx, connection) = watch::channel(Connection::Connecting);
        let (client_tx, client) = watch::channel(None);
        let (proxy_tx, proxy) = watch::channel(None);
        let (events_tx, events) = watch::channel(None);
        let (startup_output_tx, startup_output) = watch::channel(StartupLog::default());
        #[cfg(windows)]
        let local_proxy = crate::system_proxy::LocalProxy::spawn(runtime, connection.clone(), proxy_tx);
        #[cfg(windows)]
        let local_events = local_proxy.events();
        #[cfg(not(windows))]
        let local_events = watch::channel(Vec::new()).1;
        runtime.spawn(connect_loop(endpoint, bundle, connection_tx, client_tx));
        let (config_failure_tx, config_failure) = watch::channel(None);
        let (commands, commands_rx) = mpsc::unbounded_channel();
        runtime.spawn(write_loop(client.clone(), commands_rx, config_failure_tx));
        #[cfg(not(windows))]
        runtime.spawn(follow(client.clone(), proxy_tx, |mut c| async move { c.watch_system_proxy(Empty {}).await }, latest));
        runtime.spawn(follow(client.clone(), events_tx, |mut c| async move { c.watch_events(Empty {}).await }, latest));
        runtime.spawn(follow(
            client.clone(),
            startup_output_tx,
            |mut c| async move { c.watch_startup_output(Empty {}).await },
            |log, output| match output {
                Some(output) => log.apply(output),
                None => log.clear(),
            },
        ));
        Self {
            connection,
            proxy,
            events,
            startup_output,
            local_events,
            client,
            published: Default::default(),
            config_failure,
            commands,
            runtime: runtime.clone(),
            #[cfg(windows)]
            local_proxy,
        }
    }

    pub fn connection(&self) -> watch::Receiver<Connection> {
        self.connection.clone()
    }

    pub fn system_proxy(&self) -> watch::Receiver<Option<SystemProxyState>> {
        self.proxy.clone()
    }

    pub fn events(&self) -> watch::Receiver<Option<Events>> {
        self.events.clone()
    }

    pub fn startup_output(&self) -> watch::Receiver<StartupLog> {
        self.startup_output.clone()
    }

    pub fn local_events(&self) -> watch::Receiver<Vec<Event>> {
        self.local_events.clone()
    }

    pub fn publish_config(&self, config: RunConfig) {
        let mut published = self.published.lock().unwrap();
        if published.as_ref() != Some(&config) {
            *published = Some(config.clone());
            let _ = self.commands.send(Input::Config(config));
        }
    }

    pub fn config_failure(&self) -> watch::Receiver<Option<Error>> {
        self.config_failure.clone()
    }

    pub fn switch_off(&self, system_proxy: Option<bool>, tun: Option<bool>) -> impl Future<Output = Result<(), Error>> + 'static {
        self.command(move |reply| Command::SwitchOff { system_proxy, tun, reply })
    }

    pub fn switch_on(&self, system_proxy: Option<bool>, tun: Option<bool>, config: RunConfig) -> impl Future<Output = Result<(), Error>> + 'static {
        *self.published.lock().unwrap() = Some(config.clone());
        self.command(move |reply| Input::SwitchOn { system_proxy, tun, config, reply })
    }

    /// Stops the core for quitting; nothing more is sent once it succeeds.
    pub fn stop_core(&self) -> impl Future<Output = Result<(), Error>> + 'static {
        self.command(|reply| Command::StopCore {
            #[cfg(windows)]
            local_proxy: self.local_proxy.clone(),
            quit: true,
            reply,
        })
    }

    #[cfg(windows)]
    pub fn restore_system_proxy(&self, stop_core: bool) -> impl Future<Output = Result<(), Error>> + 'static {
        let local_proxy = self.local_proxy.clone();
        let stopping = local_proxy.clone();
        let stopped = stop_core.then(|| self.command(move |reply| Command::StopCore { local_proxy: stopping, quit: false, reply }));
        async move {
            match stopped {
                Some(stopped) => stopped.await,
                None => local_proxy.restore_and_follow(None).await,
            }
        }
    }

    pub fn leave_system_proxy(&self) -> impl Future<Output = Result<(), Error>> + 'static {
        #[cfg(windows)]
        return self.local_proxy.leave();
        #[cfg(not(windows))]
        return async { Ok(()) };
    }

    pub fn reset_failed(&self) -> impl Future<Output = Result<(), Error>> + 'static {
        self.command(|reply| Command::ResetFailed { reply })
    }

    pub fn working_directory(&self) -> impl Future<Output = Result<proto::WorkingDirectory, Error>> + 'static {
        self.call(|mut c| async move { c.get_working_directory(Empty {}).await })
    }

    pub fn running_config(&self) -> impl Future<Output = Result<proto::RunningConfig, Error>> + 'static {
        // A profile and its rewrite in pretty JSON, past tonic's 4 MiB default.
        self.call(|c| async move { c.max_decoding_message_size(usize::MAX).get_running_config(Empty {}).await })
    }

    pub fn clear_working_directory_contents(&self) -> impl Future<Output = Result<proto::WorkingDirectory, Error>> + 'static {
        self.command(|reply| Command::Clean { reply })
    }

    fn command<T: 'static, I: Into<Input>>(&self, command: impl FnOnce(oneshot::Sender<Result<T, Error>>) -> I) -> impl Future<Output = Result<T, Error>> + 'static {
        let (reply, result) = oneshot::channel();
        let sent = self.commands.send(command(reply).into()).is_ok();
        async move {
            match sent {
                true => result.await.unwrap_or_else(|_| Err(queue_closed())),
                false => Err(queue_closed()),
            }
        }
    }

    fn call<T, F, Fut>(&self, call: F) -> impl Future<Output = Result<T, Error>> + 'static + use<T, F, Fut>
    where
        T: Send + 'static,
        F: FnOnce(Client) -> Fut + Send + 'static,
        Fut: Future<Output = Result<tonic::Response<T>, tonic::Status>> + Send,
    {
        let client = self.client.borrow().clone();
        let task = self.runtime.spawn(async move {
            let client = client.ok_or_else(not_connected)?;
            call(client).await.map(tonic::Response::into_inner).map_err(Error::helper)
        });
        async move { task.await? }
    }
}

async fn connect_loop(endpoint: PathBuf, bundle: Option<BundleCheck>, connection: watch::Sender<Connection>, client_tx: watch::Sender<Option<Client>>) {
    let requirement = match bundle {
        Some(bundle) => Some(
            tokio::task::spawn_blocking(move || bundle.read())
                .await
                .map_err(|e| e.to_string())
                .and_then(|read| read)
                .map_err(|error| format!("reading the bundled helper: {error}")),
        ),
        None => None,
    };
    loop {
        if !helper_api::endpoint_exists(&endpoint) {
            connection.send_if_modified(|c| std::mem::replace(c, Connection::EndpointMissing) != Connection::EndpointMissing);
            tokio::time::sleep(RETRY).await;
            continue;
        }
        let result: Result<Mismatch, String> = async {
            let mut client = helper_api::connect(&endpoint).await.map_err(|e| lifecycle::error::chain(&e))?;
            let info = client.get_info(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            if let Some(requirement) = &requirement
                && let Err(mismatch) = requirement.as_ref()?.check(&info)
            {
                return Ok(mismatch);
            }
            // Held for as long as this connection: helperd starts the core only while a GUI session is open.
            let _session = client.open_gui_session(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            let mut statuses = client.watch_status(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            tracing::info!(pid = info.pid, "connected to helperd");
            client_tx.send_replace(Some(client));
            while let Some(Ok(status)) = statuses.next().await {
                connection.send_replace(Connection::Connected { status: Box::new(status) });
            }
            Err("the status stream ended".to_owned())
        }
        .await;
        client_tx.send_replace(None);
        match result {
            Ok(mismatch) => {
                if connection.send_if_modified(|c| std::mem::replace(c, Connection::Mismatch) != Connection::Mismatch) {
                    tracing::warn!(?mismatch, "helperd does not match the bundle");
                }
                tokio::time::sleep(RETRY).await;
            }
            Err(error) => {
                tracing::warn!(error, "helperd connection");
                connection.send_replace(Connection::Unreachable(error));
                tokio::time::sleep(RETRY / 4).await;
            }
        }
    }
}

/// Serializes state-mutating requests, coalescing adjacent config publishes and replaying the
/// latest config after reconnects.
async fn write_loop(mut client: watch::Receiver<Option<Client>>, mut commands: mpsc::UnboundedReceiver<Input>, failure: watch::Sender<Option<Error>>) {
    let mut writer = Writer { config: None, pending: false, replay: false, quiet: false, failure };
    let mut queue = std::collections::VecDeque::new();
    loop {
        while let Ok(input) = commands.try_recv() {
            queue.push_back(input);
        }
        if let Some(input) = queue.pop_front() {
            let current = writer.connection(&mut client);
            match input {
                Input::Config(config) => {
                    writer.config = Some(config);
                    (writer.pending, writer.quiet) = (true, false);
                }
                Input::SwitchOn { system_proxy, tun, config, reply } => {
                    let _ = reply.send(writer.switch_on(current, system_proxy, tun, config).await);
                }
                Input::Command(command) => {
                    if writer.pending {
                        writer.send_config(current.clone()).await;
                    }
                    if write(current, command).await {
                        return;
                    }
                }
            }
            continue;
        }
        if writer.pending || writer.replay {
            let current = writer.connection(&mut client);
            writer.send_config(current).await;
            continue;
        }
        tokio::select! {
            biased;
            changed = client.changed() => {
                if changed.is_err() { return }
                writer.replay = writer.config.is_some();
            }
            input = commands.recv() => match input {
                Some(input) => queue.push_back(input),
                None => return,
            },
        }
    }
}

struct Writer {
    config: Option<RunConfig>,
    pending: bool,
    replay: bool,
    /// Set when a switch-on carrying this config failed: the user already sees that failure, and
    /// sending the config alone on the same connection fails for the same reason, so that send is
    /// not reported again.
    quiet: bool,
    failure: watch::Sender<Option<Error>>,
}

impl Writer {
    fn connection(&mut self, client: &mut watch::Receiver<Option<Client>>) -> Option<Client> {
        let current = client.borrow_and_update();
        if current.has_changed() {
            (self.replay, self.quiet) = (self.config.is_some(), false);
        }
        current.clone()
    }

    async fn send_config(&mut self, client: Option<Client>) {
        (self.pending, self.replay) = (false, false);
        let quiet = std::mem::take(&mut self.quiet);
        let (Some(mut client), Some(run)) = (client, self.config.clone()) else { return };
        let request = ApplyRequest {
            overrides: Some(proto::Overrides::from(&run.overrides)),
            config_json: Some(run.config_json),
            profile_id: run.profile_id.to_string(),
            ..Default::default()
        };
        match client.apply(request).await.map(drop).map_err(Error::helper) {
            Err(error) if quiet => tracing::warn!(%error, "sending the config after the switch failed"),
            result => self.accepted(result.as_ref().err()),
        }
    }

    async fn switch_on(&mut self, client: Option<Client>, system_proxy: Option<bool>, tun: Option<bool>, run: RunConfig) -> Result<(), Error> {
        self.config = Some(run.clone());
        (self.pending, self.quiet) = (true, false);
        let mut client = client.ok_or_else(not_connected)?;
        let request = ApplyRequest {
            enable_system_proxy: system_proxy,
            enable_tun_mode: tun,
            overrides: Some(proto::Overrides::from(&run.overrides)),
            config_json: Some(run.config_json),
            profile_id: run.profile_id.to_string(),
        };
        let result = client.apply(request).await.map(drop).map_err(Error::helper);
        match result {
            Ok(()) => {
                (self.pending, self.replay) = (false, false);
                self.accepted(None);
            }
            Err(_) => self.quiet = true,
        }
        result
    }

    fn accepted(&self, error: Option<&Error>) {
        if let Some(error) = error {
            tracing::warn!(%error, "sending the config");
        }
        self.failure.send_if_modified(|failure| {
            let next = error.cloned();
            (*failure != next).then(|| *failure = next).is_some() || error.is_some()
        });
    }
}

fn not_connected() -> Error {
    ErrorKind::HelperNotConnected.into()
}

fn queue_closed() -> Error {
    Error::new(ErrorKind::HelperNotConnected, "the request queue is closed")
}

async fn write(client: Option<Client>, command: Command) -> bool {
    let rpc = Error::helper;
    match command {
        Command::SwitchOff { system_proxy, tun, reply } => {
            let request = ApplyRequest { enable_system_proxy: system_proxy, enable_tun_mode: tun, ..Default::default() };
            let result = match client {
                Some(mut client) => client.apply(request).await.map(drop).map_err(rpc),
                None => Err(not_connected()),
            };
            let _ = reply.send(result);
        }
        Command::ResetFailed { reply } => {
            let result = match client {
                Some(mut client) => client.reset_failed(Empty {}).await.map(drop).map_err(rpc),
                None => Err(not_connected()),
            };
            let _ = reply.send(result);
        }
        Command::Clean { reply } => {
            let result = match client {
                Some(mut client) => client.clear_working_directory_contents(Empty {}).await.map(tonic::Response::into_inner).map_err(rpc),
                None => Err(not_connected()),
            };
            let _ = reply.send(result);
        }
        Command::StopCore {
            #[cfg(windows)]
            local_proxy,
            quit,
            reply,
        } => {
            let result = async {
                let mut client = client.ok_or_else(not_connected)?;
                let stopped = client.stop_core(Empty {}).await.map_err(rpc)?.into_inner();
                // Each setting not put back also stays open in the event record.
                if let Some(not_restored) = stopped.not_restored.into_iter().next() {
                    let kind = match not_restored.setting() {
                        proto::SystemSetting::SystemDns => ErrorKind::SystemDnsNotRestored,
                        proto::SystemSetting::SystemProxy | proto::SystemSetting::Unspecified => ErrorKind::SystemProxyNotRestored,
                    };
                    return Err(Error::new(kind, not_restored.error));
                }
                #[cfg(windows)]
                let status = stopped.status.unwrap_or_default();
                #[cfg(windows)]
                if quit {
                    local_proxy.restore(status.invocation_id).await?;
                } else {
                    local_proxy.restore_and_follow(Some(status.invocation_id)).await?;
                }
                Ok(())
            }
            .await;
            let sealed = result.is_ok() && quit;
            let _ = reply.send(result);
            return sealed;
        }
    }
    false
}

fn latest<T>(state: &mut Option<T>, next: Option<T>) {
    *state = next;
}

/// Folds a helperd stream into `state` while connected; `None` when the stream ends or the
/// connection changes.
async fn follow<T, S, F, Fut>(mut client: watch::Receiver<Option<Client>>, state: watch::Sender<S>, open: F, fold: fn(&mut S, Option<T>))
where
    F: Fn(Client) -> Fut,
    Fut: Future<Output = Result<tonic::Response<tonic::Streaming<T>>, tonic::Status>>,
{
    let fold = |next: Option<T>| state.send_modify(|s| fold(s, next));
    loop {
        let current = client.borrow_and_update().clone();
        let Some(current) = current else {
            fold(None);
            if client.changed().await.is_err() { return }
            continue;
        };
        let result = tokio::select! {
            result = async {
                let mut states = open(current).await?.into_inner();
                while let Some(next) = states.next().await {
                    fold(Some(next?));
                }
                Ok::<(), tonic::Status>(())
            } => result,
            changed = client.changed() => {
                fold(None);
                if changed.is_err() { return }
                continue;
            }
        };
        fold(None);
        if let Err(error) = result {
            tracing::warn!(%error, "helperd watch stream");
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(1)) => {},
            changed = client.changed() => if changed.is_err() { return },
        }
    }
}
