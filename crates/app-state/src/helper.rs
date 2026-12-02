//! The GUI's connection to helperd. Reconnects on its own (helperd restarts with launchd), holds a
//! session while connected (the core runs only while one is open), follows the core status, the
//! system proxy and the interruption records, and runs commands. All of it lives on a
//! tokio runtime; the GUI only reads the watch channels and awaits the command futures, which work
//! from any executor.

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

use crate::profiles::ProfileId;
use crate::{Error, ErrorKind};

const RETRY: Duration = Duration::from_secs(2);

type Client = HelperClient<Channel>;

#[derive(Debug, Clone, PartialEq)]
pub enum Connection {
    Connecting,
    /// The endpoint does not exist: helperd is not installed or not running.
    EndpointMissing,
    Unreachable(String),
    /// helperd answers, but is not the build the GUI ships: no session is opened, so the core does
    /// not start until the bundled helper is installed.
    ExecutableHashMismatch { version: String },
    Connected { version: String, status: Box<proto::Status> },
}

/// The core's state in a few words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Running,
    Idle,
    Failed,
}

/// What a failed core did: which step of starting failed, or that it crashed after starting.
pub fn failed_text(status: &proto::Status) -> &'static str {
    use proto::FailureReason as R;
    match status.failure_reason() {
        R::ConfigInvalid => "无效的配置",
        R::ConfigCheckFailed => "配置校验失败",
        R::ExitedUnexpectedly => "核心崩溃",
        R::StartFailed | R::Unspecified => "启动失败",
    }
}

/// The one-line status the sidebar and the tray show.
pub fn status_line(connection: &Connection) -> (&'static str, Health) {
    use proto::CoreState;
    match connection {
        Connection::EndpointMissing => ("Helper 未安装", Health::Idle),
        Connection::Unreachable(_) => ("Helper 未连接", Health::Failed),
        Connection::ExecutableHashMismatch { .. } => ("Helper 需要更新", Health::Failed),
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

/// What the core runs while a switch is on: the selected profile's content and the overrides.
#[derive(Debug, Clone, PartialEq)]
pub struct RunConfig {
    pub config_json: String,
    pub overrides: Overrides,
    /// The profile `config_json` was read from; helperd publishes it while this config runs.
    pub profile_id: ProfileId,
}

/// What the writer takes, in the order it was made.
enum Input {
    /// A new current config.
    Config(RunConfig),
    Command(Command),
}

/// A request that changes helperd's state.
enum Command {
    /// With `config` when it turns a switch on.
    Switch { system_proxy: Option<bool>, tun: Option<bool>, config: Option<RunConfig>, reply: oneshot::Sender<Result<(), Error>> },
    ResetFailed { reply: oneshot::Sender<Result<(), Error>> },
    Clean { reply: oneshot::Sender<Result<proto::WorkingDirectory, Error>> },
    StopCore {
        /// Restores the system proxy this process sets, once the core is down.
        #[cfg(windows)]
        local_proxy: crate::system_proxy::LocalProxy,
        /// For quitting: once it succeeds nothing more is sent, and on Windows the system proxy
        /// task ends.
        quit: bool,
        reply: oneshot::Sender<Result<(), Error>>,
    },
}

pub struct Helper {
    connection: watch::Receiver<Connection>,
    proxy: watch::Receiver<Option<SystemProxyState>>,
    events: watch::Receiver<Option<Events>>,
    local_events: watch::Receiver<Vec<Event>>,
    client: watch::Receiver<Option<Client>>,
    /// The config last published, to publish only changes.
    published: std::sync::Mutex<Option<RunConfig>>,
    config_failure: watch::Receiver<Option<Error>>,
    commands: mpsc::UnboundedSender<Input>,
    runtime: Handle,
    #[cfg(windows)]
    local_proxy: crate::system_proxy::LocalProxy,
}

impl Helper {
    /// Starts connecting to `endpoint`. With `bundled_helper`, only to a helperd whose executable has the same
    /// SHA-256.
    pub fn spawn(runtime: &Handle, endpoint: PathBuf, bundled_helper: Option<PathBuf>) -> Self {
        let (connection_tx, connection) = watch::channel(Connection::Connecting);
        let (client_tx, client) = watch::channel(None);
        let (proxy_tx, proxy) = watch::channel(None);
        let (events_tx, events) = watch::channel(None);
        #[cfg(windows)]
        let local_proxy = crate::system_proxy::LocalProxy::spawn(runtime, connection.clone(), proxy_tx);
        #[cfg(windows)]
        let local_events = local_proxy.events();
        #[cfg(not(windows))]
        let local_events = watch::channel(Vec::new()).1;
        runtime.spawn(connect_loop(endpoint, bundled_helper, connection_tx, client_tx));
        let (config_failure_tx, config_failure) = watch::channel(None);
        let (commands, commands_rx) = mpsc::unbounded_channel();
        runtime.spawn(write_loop(client.clone(), commands_rx, config_failure_tx));
        #[cfg(not(windows))]
        runtime.spawn(follow(client.clone(), proxy_tx, |mut c| async move { c.watch_system_proxy(Empty {}).await }));
        runtime.spawn(follow(client.clone(), events_tx, |mut c| async move { c.watch_events(Empty {}).await }));
        Self {
            connection,
            proxy,
            events,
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

    /// The system proxy state, from the user session on Windows and helperd elsewhere.
    pub fn system_proxy(&self) -> watch::Receiver<Option<SystemProxyState>> {
        self.proxy.clone()
    }

    /// helperd's interruption record; `None` while not connected.
    pub fn events(&self) -> watch::Receiver<Option<Events>> {
        self.events.clone()
    }

    /// The GUI's own interruption record: the system proxy it manages on Windows; empty elsewhere.
    pub fn local_events(&self) -> watch::Receiver<Vec<Event>> {
        self.local_events.clone()
    }

    /// Publishes the config helperd runs while a switch is on, when it differs from the last one
    /// published; it is sent in order with the other requests, and again on each new connection.
    pub fn publish_config(&self, config: RunConfig) {
        let mut published = self.published.lock().unwrap();
        if published.as_ref() != Some(&config) {
            *published = Some(config.clone());
            let _ = self.commands.send(Input::Config(config));
        }
    }

    /// Why helperd did not accept the current config; cleared once it does.
    pub fn config_failure(&self) -> watch::Receiver<Option<Error>> {
        self.config_failure.clone()
    }

    /// Turns off the switches given. Resolves once helperd accepted the request; the outcome is in
    /// `Status`.
    pub fn switch_off(&self, system_proxy: Option<bool>, tun: Option<bool>) -> impl Future<Output = Result<(), Error>> + 'static {
        self.command(move |reply| Command::Switch { system_proxy, tun, config: None, reply })
    }

    /// Changes the switches given, at least one turned on, with `config`: the selected profile as
    /// read for this request, which becomes the published config. Resolves once helperd accepted
    /// the request; the outcome is in `Status`.
    pub fn switch_on(&self, system_proxy: Option<bool>, tun: Option<bool>, config: RunConfig) -> impl Future<Output = Result<(), Error>> + 'static {
        *self.published.lock().unwrap() = Some(config.clone());
        self.command(move |reply| Command::Switch { system_proxy, tun, config: Some(config), reply })
    }

    /// Saves both switches off and stops the core, for quitting; resolves once the core is down and
    /// the system proxy and DNS are restored: by helperd, and on Windows the system proxy here. A
    /// restore that failed fails it, and the next one tries again. Queued behind the requests
    /// before it, and fails if not connected when its turn comes. Nothing is sent after it
    /// succeeds.
    pub fn stop_core(&self) -> impl Future<Output = Result<(), Error>> + 'static {
        self.command(|reply| Command::StopCore {
            #[cfg(windows)]
            local_proxy: self.local_proxy.clone(),
            quit: true,
            reply,
        })
    }

    /// Before helperd is uninstalled on Windows: restores the system proxy this process sets, and
    /// with `stop_core` first saves both switches off and stops the core as [`Self::stop_core`]
    /// does. Requests and the system proxy go on as before afterwards. Resolves once restored;
    /// fails if not connected when the stop's turn comes.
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

    /// Leaves the user-session system proxy as it is before the GUI quits, with its events
    /// recorded.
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

    /// Turns both switches off, stops the core and empties its working directory, in one request.
    pub fn clear_working_directory_contents(&self) -> impl Future<Output = Result<proto::WorkingDirectory, Error>> + 'static {
        self.command(|reply| Command::Clean { reply })
    }

    fn command<T: 'static>(&self, command: impl FnOnce(oneshot::Sender<Result<T, Error>>) -> Command) -> impl Future<Output = Result<T, Error>> + 'static {
        let (reply, result) = oneshot::channel();
        let sent = self.commands.send(Input::Command(command(reply))).is_ok();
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

/// Connect, check helperd's build against `bundled_helper`'s, open a session and follow WatchStatus
/// until it ends (helperd exited), then start over. A helperd of another build gets no session.
async fn connect_loop(endpoint: PathBuf, bundled_helper: Option<PathBuf>, connection: watch::Sender<Connection>, client_tx: watch::Sender<Option<Client>>) {
    let expected = match bundled_helper {
        Some(path) => Some(
            tokio::task::spawn_blocking(move || helper_api::executable_sha256(&path))
                .await
                .map_err(|e| e.to_string())
                .and_then(|read| read.map_err(|e| e.to_string()))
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
        let result: Result<Option<String>, String> = async {
            let mut client = helper_api::connect(&endpoint).await.map_err(|e| lifecycle::error::chain(&e))?;
            let info = client.get_info(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            if let Some(expected) = &expected
                && *expected.as_ref()? != info.executable_sha256
            {
                return Ok(Some(info.version));
            }
            // Held for as long as this connection: helperd starts the core only while a GUI session is open.
            let _session = client.open_gui_session(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            let mut statuses = client.watch_status(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            tracing::info!(version = info.version, pid = info.pid, "connected to helperd");
            client_tx.send_replace(Some(client));
            while let Some(Ok(status)) = statuses.next().await {
                connection.send_replace(Connection::Connected { version: info.version.clone(), status: Box::new(status) });
            }
            Err("the status stream ended".to_owned())
        }
        .await;
        client_tx.send_replace(None);
        match result {
            Ok(Some(version)) => {
                let outdated = Connection::ExecutableHashMismatch { version };
                if connection.send_if_modified(|c| (*c != outdated).then(|| *c = outdated.clone()).is_some()) {
                    tracing::warn!("helperd is not the bundled build");
                }
                tokio::time::sleep(RETRY).await;
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(error, "helperd connection");
                connection.send_replace(Connection::Unreachable(error));
            }
        }
        tokio::time::sleep(RETRY / 4).await;
    }
}

/// The one sender of the requests that change helperd's state, in the order they were made.
/// Configs published one after another go as the last of them. A pending config goes with a
/// switch turned on right after it, otherwise alone before the next request, or once nothing else
/// is queued; it goes again on each new connection once nothing is queued. Ends after a `StopCore`
/// for quitting succeeds.
async fn write_loop(mut client: watch::Receiver<Option<Client>>, mut commands: mpsc::UnboundedReceiver<Input>, failure: watch::Sender<Option<Error>>) {
    let mut writer = Writer { config: None, pending: false, replay: false, failure };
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
                    writer.pending = true;
                }
                Input::Command(Command::Switch { system_proxy, tun, config: Some(config), reply }) => {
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
    /// The latest published config.
    config: Option<RunConfig>,
    /// `config` was published and is still to be sent.
    pending: bool,
    /// `config` is still to be sent on the current connection.
    replay: bool,
    failure: watch::Sender<Option<Error>>,
}

impl Writer {
    /// The current connection; the config is still to be sent on one not seen before.
    fn connection(&mut self, client: &mut watch::Receiver<Option<Client>>) -> Option<Client> {
        let current = client.borrow_and_update();
        if current.has_changed() {
            self.replay = self.config.is_some();
        }
        current.clone()
    }

    /// Sends the config alone; a failure is published and the config waits for the next change or
    /// connection.
    async fn send_config(&mut self, client: Option<Client>) {
        (self.pending, self.replay) = (false, false);
        let (Some(mut client), Some(run)) = (client, self.config.clone()) else { return };
        let request = ApplyRequest {
            overrides: Some(proto::Overrides::from(&run.overrides)),
            config_json: Some(run.config_json),
            profile_id: run.profile_id.to_string(),
            ..Default::default()
        };
        let result = client.apply(request).await.map(drop).map_err(Error::helper);
        self.accepted(result.as_ref().err());
    }

    /// Turns switches on with `run`, which becomes the current config whatever was sent before;
    /// when helperd refuses, it is still to be sent alone.
    async fn switch_on(&mut self, client: Option<Client>, system_proxy: Option<bool>, tun: Option<bool>, run: RunConfig) -> Result<(), Error> {
        self.config = Some(run.clone());
        self.pending = true;
        let mut client = client.ok_or_else(not_connected)?;
        let request = ApplyRequest {
            enable_system_proxy: system_proxy,
            enable_tun_mode: tun,
            overrides: Some(proto::Overrides::from(&run.overrides)),
            config_json: Some(run.config_json),
            profile_id: run.profile_id.to_string(),
        };
        let result = client.apply(request).await.map(drop).map_err(Error::helper);
        if result.is_ok() {
            (self.pending, self.replay) = (false, false);
            self.accepted(None);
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

/// The writer has ended: after a `StopCore` for quitting, or with the runtime.
fn queue_closed() -> Error {
    Error::new(ErrorKind::HelperNotConnected, "the request queue is closed")
}

/// Sends a request that carries no config; whether it was a `StopCore` for quitting that succeeded.
async fn write(client: Option<Client>, command: Command) -> bool {
    let rpc = Error::helper;
    match command {
        Command::Switch { system_proxy, tun, config: _, reply } => {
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

/// Follows one of helperd's watch streams (`open`) while connected; `None` while not.
async fn follow<T, F, Fut>(mut client: watch::Receiver<Option<Client>>, state: watch::Sender<Option<T>>, open: F)
where
    F: Fn(Client) -> Fut,
    Fut: Future<Output = Result<tonic::Response<tonic::Streaming<T>>, tonic::Status>>,
{
    loop {
        let current = client.borrow_and_update().clone();
        let Some(current) = current else {
            state.send_replace(None);
            if client.changed().await.is_err() { return }
            continue;
        };
        let result = tokio::select! {
            result = async {
                let mut states = open(current).await?.into_inner();
                while let Some(next) = states.next().await {
                    state.send_replace(Some(next?));
                }
                Ok::<(), tonic::Status>(())
            } => result,
            changed = client.changed() => {
                state.send_replace(None);
                if changed.is_err() { return }
                continue;
            }
        };
        state.send_replace(None);
        if let Err(error) = result {
            tracing::warn!(%error, "helperd watch stream");
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(1)) => {},
            changed = client.changed() => if changed.is_err() { return },
        }
    }
}
