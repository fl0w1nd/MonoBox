//! The GUI's connection to helperd. Reconnects on its own (helperd restarts with launchd), holds
//! the system proxy lease while the user's switch is on (again after every reconnect), and runs
//! commands. All of it lives on a tokio runtime; the GUI only reads the watch channels and awaits
//! the command futures, which work from any executor.

use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use helper_api::HelperClient;
use helper_api::proto::{self, Empty, StartRequest, SystemProxyState};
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
    Connected { version: String, status: proto::Status },
}

pub struct Helper {
    connection: watch::Receiver<Connection>,
    proxy: watch::Receiver<Option<SystemProxyState>>,
    client: watch::Receiver<Option<Client>>,
    want_proxy: watch::Sender<bool>,
    runtime: Handle,
}

impl Helper {
    /// Starts connecting to `socket`; `system_proxy` is the saved switch position.
    pub fn spawn(runtime: &Handle, socket: PathBuf, system_proxy: bool) -> Self {
        let (connection_tx, connection) = watch::channel(Connection::Connecting);
        let (client_tx, client) = watch::channel(None);
        let (proxy_tx, proxy) = watch::channel(None);
        let (want_proxy, want_rx) = watch::channel(system_proxy);
        runtime.spawn(connect_loop(socket, connection_tx, client_tx));
        runtime.spawn(lease_loop(want_rx, client.clone(), proxy_tx));
        Self { connection, proxy, client, want_proxy, runtime: runtime.clone() }
    }

    pub fn connection(&self) -> watch::Receiver<Connection> {
        self.connection.clone()
    }

    /// `None` while the switch is off.
    pub fn system_proxy(&self) -> watch::Receiver<Option<SystemProxyState>> {
        self.proxy.clone()
    }

    pub fn set_system_proxy(&self, on: bool) {
        self.want_proxy.send_if_modified(|want| std::mem::replace(want, on) != on);
    }

    pub fn start(&self, profile: String) -> impl Future<Output = Result<proto::Status, String>> + 'static {
        self.call(move |mut c| async move { c.start(StartRequest { profile }).await })
    }

    pub fn restart(&self) -> impl Future<Output = Result<proto::Status, String>> + 'static {
        self.call(|mut c| async move { c.restart(Empty {}).await })
    }

    pub fn stop(&self) -> impl Future<Output = Result<proto::Status, String>> + 'static {
        self.call(|mut c| async move { c.stop(Empty {}).await })
    }

    pub fn working_directory(&self) -> impl Future<Output = Result<proto::WorkingDirectory, String>> + 'static {
        self.call(|mut c| async move { c.get_working_directory(Empty {}).await })
    }

    /// Refused unless the core is stopped.
    pub fn clean_working_directory(&self) -> impl Future<Output = Result<proto::WorkingDirectory, String>> + 'static {
        self.call(|mut c| async move { c.clean_working_directory(Empty {}).await })
    }

    fn call<T, F, Fut>(&self, call: F) -> impl Future<Output = Result<T, String>> + 'static
    where
        T: Send + 'static,
        F: FnOnce(Client) -> Fut + Send + 'static,
        Fut: Future<Output = Result<tonic::Response<T>, tonic::Status>> + Send,
    {
        let client = self.client.borrow().clone();
        let task = self.runtime.spawn(async move {
            let client = client.ok_or_else(|| "helperd is not connected".to_owned())?;
            call(client).await.map(tonic::Response::into_inner).map_err(|status| match status.code() {
                // A helper installed before the call existed; the system page updates it.
                tonic::Code::Unimplemented => "Helper 版本较旧，更新后才能用".to_owned(),
                _ => status.message().to_owned(),
            })
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }
}

/// Connect, then follow WatchStatus until it ends (helperd exited), then start over.
async fn connect_loop(socket: PathBuf, connection: watch::Sender<Connection>, client_tx: watch::Sender<Option<Client>>) {
    loop {
        if !socket.exists() {
            connection.send_if_modified(|c| std::mem::replace(c, Connection::NotInstalled) != Connection::NotInstalled);
            tokio::time::sleep(RETRY).await;
            continue;
        }
        let result: Result<(), String> = async {
            let mut client = helper_api::connect(&socket).await.map_err(|e| chain(&e))?;
            let info = client.get_info(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            let mut statuses = client.watch_status(Empty {}).await.map_err(|s| s.message().to_owned())?.into_inner();
            tracing::info!(version = info.version, pid = info.pid, "connected to helperd");
            client_tx.send_replace(Some(client));
            while let Some(Ok(status)) = statuses.next().await {
                connection.send_replace(Connection::Connected { version: info.version.clone(), status });
            }
            Err("helperd went away".to_owned())
        }
        .await;
        client_tx.send_replace(None);
        if let Err(error) = result {
            tracing::warn!(error, "helperd connection");
            connection.send_replace(Connection::Unreachable(error));
        }
        tokio::time::sleep(RETRY / 4).await;
    }
}

/// Holds the system proxy lease while wanted and connected. Dropping the stream releases it.
async fn lease_loop(
    mut want: watch::Receiver<bool>,
    mut client: watch::Receiver<Option<Client>>,
    proxy: watch::Sender<Option<SystemProxyState>>,
) {
    loop {
        let mut current = loop {
            let wanted = *want.borrow_and_update();
            if !wanted {
                proxy.send_replace(None);
            } else if let Some(client) = client.borrow_and_update().clone() {
                break client;
            }
            tokio::select! {
                changed = want.changed() => if changed.is_err() { return },
                changed = client.changed() => if changed.is_err() { return },
            }
        };
        match current.hold_system_proxy(Empty {}).await {
            Ok(response) => {
                let mut states = response.into_inner();
                loop {
                    tokio::select! {
                        state = states.next() => match state {
                            Some(Ok(state)) => { proxy.send_replace(Some(state)); }
                            _ => break,
                        },
                        changed = want.changed() => {
                            if changed.is_err() { return }
                            if !*want.borrow() {
                                drop(states);
                                proxy.send_replace(None);
                                break;
                            }
                        }
                    }
                }
            }
            Err(status) => {
                proxy.send_replace(Some(SystemProxyState {
                    requested: true,
                    applied: Vec::new(),
                    error: status.message().to_owned(),
                }));
            }
        }
        // The stream also ends when helperd goes away; wait for the reconnect rather than spin.
        tokio::time::sleep(Duration::from_millis(200)).await;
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
