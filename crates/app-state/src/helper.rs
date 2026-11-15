//! The GUI's connection to helperd. Reconnects on its own (helperd restarts with launchd), holds a
//! session while connected (the core runs only while one is open), follows the core status, the
//! system proxy and the interruption records, and runs commands. All of it lives on a
//! tokio runtime; the GUI only reads the watch channels and awaits the command futures, which work
//! from any executor.

use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use helper_api::HelperClient;
use helper_api::proto::{self, ApplyRequest, Empty, Interruptions, Switches, SystemProxyState};
use lifecycle::interruptions::Interruption;
use singbox_config::Overrides;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio_stream::StreamExt;
use tonic::transport::Channel;

const RETRY: Duration = Duration::from_secs(2);

type Client = HelperClient<Channel>;

#[derive(Debug, Clone, PartialEq)]
pub enum Connection {
    Connecting,
    /// No socket: helperd is not installed, or launchd has not started it.
    NotInstalled,
    Unreachable(String),
    /// helperd answers, but is not the build the GUI ships: no session is opened, so the core does
    /// not start until the bundled helper is installed.
    Outdated { version: String },
    Connected { version: String, status: Box<proto::Status> },
}

/// The core's state in a few words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Running,
    Idle,
    Failed,
}

/// What a failed core did: crashed after starting, or never started.
pub fn fatal_text(status: &proto::Status) -> &'static str {
    if status.crashed { "核心崩溃" } else { "启动失败" }
}

/// The one-line status the sidebar and the tray show.
pub fn status_line(connection: &Connection) -> (&'static str, Health) {
    use proto::CoreState;
    match connection {
        Connection::NotInstalled => ("Helper 未安装", Health::Idle),
        Connection::Unreachable(_) => ("Helper 未连接", Health::Failed),
        Connection::Outdated { .. } => ("Helper 版本不符", Health::Failed),
        Connection::Connected { status, .. } => match status.state() {
            CoreState::Started => ("运行中", Health::Running),
            CoreState::Fatal => (fatal_text(status), Health::Failed),
            CoreState::Checking | CoreState::Starting | CoreState::Replacing => ("启动中…", Health::Idle),
            // The header's button says "停止中…"; a transient blink here only adds noise.
            CoreState::Stopped | CoreState::Stopping => ("未运行", Health::Idle),
        },
        // Only for a moment after launch.
        Connection::Connecting => ("未运行", Health::Idle),
    }
}

/// Includes the selected profile when starting or switching, while either switch is on.
pub fn apply_needs_profile(switches: Switches, switch_to: bool, running: bool) -> bool {
    (switches.system_proxy || switches.tun) && (switch_to || !running)
}

pub struct Helper {
    connection: watch::Receiver<Connection>,
    proxy: watch::Receiver<Option<SystemProxyState>>,
    interruptions: watch::Receiver<Option<Interruptions>>,
    local_interruptions: watch::Receiver<Vec<Interruption>>,
    client: watch::Receiver<Option<Client>>,
    runtime: Handle,
    #[cfg(windows)]
    local_proxy: crate::system_proxy::LocalProxy,
}

impl Helper {
    /// Starts connecting to `socket`. With `bundled_helper`, only to a helperd of that executable's
    /// build.
    pub fn spawn(runtime: &Handle, socket: PathBuf, bundled_helper: Option<PathBuf>) -> Self {
        let (connection_tx, connection) = watch::channel(Connection::Connecting);
        let (client_tx, client) = watch::channel(None);
        let (proxy_tx, proxy) = watch::channel(None);
        let (interruptions_tx, interruptions) = watch::channel(None);
        #[cfg(windows)]
        let local_proxy = crate::system_proxy::LocalProxy::spawn(runtime, connection.clone(), proxy_tx);
        #[cfg(windows)]
        let local_interruptions = local_proxy.interruptions();
        #[cfg(not(windows))]
        let local_interruptions = watch::channel(Vec::new()).1;
        runtime.spawn(connect_loop(socket, bundled_helper, connection_tx, client_tx));
        #[cfg(not(windows))]
        runtime.spawn(follow(client.clone(), proxy_tx, |mut c| async move { c.watch_system_proxy(Empty {}).await }));
        runtime.spawn(follow(client.clone(), interruptions_tx, |mut c| async move { c.watch_interruptions(Empty {}).await }));
        Self {
            connection,
            proxy,
            interruptions,
            local_interruptions,
            client,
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
    pub fn interruptions(&self) -> watch::Receiver<Option<Interruptions>> {
        self.interruptions.clone()
    }

    /// The GUI's own interruption record: the system proxy it manages on Windows; empty elsewhere.
    pub fn local_interruptions(&self) -> watch::Receiver<Vec<Interruption>> {
        self.local_interruptions.clone()
    }

    /// Sets the target switches (kept by helperd, in `Status.switches`), with the profile and
    /// overrides to run while either is on; without a profile, helperd keeps the one it runs or is
    /// starting.
    pub fn apply(&self, profile: Option<String>, overrides: &Overrides, switches: Switches) -> impl Future<Output = Result<proto::Status, String>> + 'static {
        let request = ApplyRequest { switches: Some(switches), profile, overrides: Some(proto::Overrides::from(overrides)) };
        self.call(move |mut c| async move { c.apply(request).await })
    }

    /// Stops the core and keeps the switches, for quitting; resolves once the core is down and
    /// helperd's system settings are restored.
    pub fn suspend(&self) -> impl Future<Output = Result<proto::Status, String>> + 'static {
        self.call(|mut c| async move { c.suspend(Empty {}).await })
    }

    /// Restores the user-session system proxy before the GUI quits.
    pub fn restore_system_proxy(&self) -> impl Future<Output = Result<(), String>> + 'static {
        #[cfg(windows)]
        return self.local_proxy.restore();
        #[cfg(not(windows))]
        return async { Ok(()) };
    }

    pub fn clear_error(&self) -> impl Future<Output = Result<proto::Status, String>> + 'static {
        self.call(|mut c| async move { c.clear_error(Empty {}).await })
    }

    pub fn working_directory(&self) -> impl Future<Output = Result<proto::WorkingDirectory, String>> + 'static {
        self.call(|mut c| async move { c.get_working_directory(Empty {}).await })
    }

    /// Refused unless the core is stopped.
    pub fn clean_working_directory(&self) -> impl Future<Output = Result<proto::WorkingDirectory, String>> + 'static + use<> {
        self.call(|mut c| async move { c.clean_working_directory(Empty {}).await })
    }

    fn call<T, F, Fut>(&self, call: F) -> impl Future<Output = Result<T, String>> + 'static + use<T, F, Fut>
    where
        T: Send + 'static,
        F: FnOnce(Client) -> Fut + Send + 'static,
        Fut: Future<Output = Result<tonic::Response<T>, tonic::Status>> + Send,
    {
        let client = self.client.borrow().clone();
        let task = self.runtime.spawn(async move {
            let client = client.ok_or_else(|| "Helper 未连接".to_owned())?;
            call(client).await.map(tonic::Response::into_inner).map_err(|status| status.message().to_owned())
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }
}

/// Connect, check helperd's build against `bundled_helper`'s, open a session and follow WatchStatus
/// until it ends (helperd exited), then start over. A helperd of another build gets no session.
async fn connect_loop(socket: PathBuf, bundled_helper: Option<PathBuf>, connection: watch::Sender<Connection>, client_tx: watch::Sender<Option<Client>>) {
    let expected = match bundled_helper {
        Some(path) => Some(
            tokio::task::spawn_blocking(move || helper_api::build_id(&path))
                .await
                .map_err(|e| e.to_string())
                .and_then(|read| read.map_err(|e| e.to_string()))
                .map_err(|error| format!("读取内置 Helper 失败：{error}")),
        ),
        None => None,
    };
    loop {
        if !helper_api::listening(&socket) {
            connection.send_if_modified(|c| std::mem::replace(c, Connection::NotInstalled) != Connection::NotInstalled);
            tokio::time::sleep(RETRY).await;
            continue;
        }
        let result: Result<Option<String>, String> = async {
            let mut client = helper_api::connect(&socket).await.map_err(|e| chain(&e))?;
            let info = client.get_info(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            if let Some(expected) = &expected
                && *expected.as_ref()? != info.build
            {
                return Ok(Some(info.version));
            }
            // Held for as long as this connection: helperd stops the core once it closes.
            let _session = client.session(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            let mut statuses = client.watch_status(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            tracing::info!(version = info.version, pid = info.pid, "connected to helperd");
            client_tx.send_replace(Some(client));
            while let Some(Ok(status)) = statuses.next().await {
                connection.send_replace(Connection::Connected { version: info.version.clone(), status: Box::new(status) });
            }
            Err("Helper 连接已断开".to_owned())
        }
        .await;
        client_tx.send_replace(None);
        match result {
            Ok(Some(version)) => {
                let outdated = Connection::Outdated { version };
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

/// An error with its sources, since tonic's top-level message is just "transport error".
fn chain(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        message = format!("{message}: {inner}");
        source = inner.source();
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_profile_follows_gui_events() {
        let off = Switches::default();
        let proxy = Switches { system_proxy: true, tun: false };
        let tun = Switches { system_proxy: false, tun: true };
        let both = Switches { system_proxy: true, tun: true };
        for (event, switches, switch_to, running, expected) in [
            ("enable proxy while stopped", proxy, false, false, true),
            ("enable proxy while running", both, false, true, false),
            ("disable proxy with tun on", tun, false, true, false),
            ("disable last switch", off, false, true, false),
            ("enable tun while stopped", tun, false, false, true),
            ("enable tun while running", both, false, true, false),
            ("select another profile", proxy, true, true, true),
            ("save selected content", tun, true, true, true),
            ("update selected remote content", both, true, true, true),
            ("change tun settings", tun, false, true, false),
            ("clean working directory", off, false, true, false),
            ("both switches off while stopped", off, false, false, false),
            ("switch profile with both switches off", off, true, true, false),
        ] {
            assert_eq!(apply_needs_profile(switches, switch_to, running), expected, "{event}");
        }
    }
}
