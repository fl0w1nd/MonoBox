mod api;
mod changes;
mod config;
mod control;
mod core;
mod diagnostics;
mod records;
mod runtime;
mod settings;
mod spec;

use std::fmt;
use std::io;
use std::net::Ipv4Addr;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use utoipa::ToSchema;

use crate::docs::Docs;
use crate::outline::Schema;
use crate::{Error, ErrorKind};
pub use changes::{Reply, Request};
pub use config::{Library, LibraryRead, Listed};
pub use core::Switches;
pub use runtime::Sources;
pub use settings::SettingsEdit;

pub const DEFAULT_PORT: u16 = 18421;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub port: u16,
    pub allow_lan: bool,
    pub key: Key,
    pub access: Access,
    pub confirm_start: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { port: DEFAULT_PORT, allow_lan: false, key: Key::default(), access: Access::default(), confirm_start: true }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Key(String);

impl Key {
    pub fn random() -> Self {
        Self(crate::profiles::new_secret())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_empty() { "Key(empty)" } else { "Key(redacted)" })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    #[default]
    ReadOnly,
    Full,
}

pub fn url(ip: Ipv4Addr, port: u16) -> String {
    format!("http://{ip}:{port}")
}

pub fn instructions(url: &str, key: &Key) -> String {
    format!(
        "MonoBox 已开启 Agent 服务。\n\nBase URL: {url}{}\nAuthorization: Bearer {}\n\n请先携带上述认证信息读取 GET /agent.md，\n了解可用接口，再执行我的任务。\n",
        api::PREFIX,
        key.expose(),
    )
}

pub struct Agent {
    wanted: watch::Sender<Option<Preferences>>,
    failure: watch::Receiver<Option<Error>>,
    bundled: Arc<BundledCore>,
    task: JoinHandle<()>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct BundledCore {
    docs: Option<Docs>,
    version: OnceLock<String>,
    schema: OnceLock<Arc<Schema>>,
}

impl Agent {
    pub fn spawn(runtime: &tokio::runtime::Handle, docs: Option<Docs>, sources: Sources) -> Self {
        let wanted = watch::Sender::new(None);
        let (failures, failure) = watch::channel(None);
        let bundled = Arc::new(BundledCore { docs, ..Default::default() });
        let task = runtime.spawn(serve(wanted.clone(), failures, bundled.clone(), Arc::new(sources)));
        Self { wanted, failure, bundled, task }
    }

    pub fn set_core_version(&self, version: String) {
        let _ = self.bundled.version.set(version);
    }

    pub fn set_schema(&self, schema: Arc<Schema>) {
        let _ = self.bundled.schema.set(schema);
    }

    pub fn start(&self, preferences: Preferences) -> Result<(), MissingKey> {
        if preferences.key.is_empty() {
            return Err(MissingKey);
        }
        self.wanted.send_replace(Some(preferences));
        Ok(())
    }

    pub fn stop(&self) {
        self.wanted.send_replace(None);
    }

    pub fn apply(&self, saved: &Preferences) {
        self.wanted.send_if_modified(|wanted| match wanted {
            Some(current) if current != saved => {
                *current = saved.clone();
                true
            }
            _ => false,
        });
    }

    pub fn is_on(&self) -> bool {
        self.wanted.borrow().is_some()
    }

    pub fn failure(&self) -> watch::Receiver<Option<Error>> {
        self.failure.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingKey;

type Listen = (u16, bool);

fn listen(preferences: &Preferences) -> Listen {
    (preferences.port, preferences.allow_lan)
}

async fn serve(wanted: watch::Sender<Option<Preferences>>, failures: watch::Sender<Option<Error>>, bundled: Arc<BundledCore>, sources: Arc<Sources>) {
    let mut changes = wanted.subscribe();
    let mut server: Option<(Listen, Server)> = None;
    loop {
        let next = changes.borrow_and_update().as_ref().map(listen);
        if server.as_ref().map(|(current, _)| *current) != next {
            if let Some((_, server)) = server.take() {
                server.stop().await;
            }
            if let Some(next) = next {
                match Server::start(next, wanted.subscribe(), bundled.clone(), sources.clone()).await {
                    Ok(started) => server = Some((next, started)),
                    Err(error) => {
                        wanted.send_if_modified(|wanted| wanted.take_if(|wanted| listen(wanted) == next).is_some());
                        failures.send_replace(Some(error));
                    }
                }
            }
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

struct Server {
    shutdown: watch::Sender<()>,
    task: JoinHandle<io::Result<()>>,
}

impl Server {
    async fn start(
        (port, allow_lan): Listen,
        preferences: watch::Receiver<Option<Preferences>>,
        bundled: Arc<BundledCore>,
        sources: Arc<Sources>,
    ) -> Result<Self, Error> {
        let mut addresses = vec![Ipv4Addr::UNSPECIFIED, Ipv4Addr::LOCALHOST];
        if allow_lan {
            addresses.extend(lifecycle::ports::interface_addresses()?);
        }
        let in_use = |error: &io::Error| error.kind() == io::ErrorKind::AddrInUse;
        if addresses.into_iter().any(|ip| lifecycle::ports::try_bind(ip, port).is_err_and(|error| in_use(&error))) {
            return Err(ErrorKind::PortInUse(port).into());
        }
        let ip = if allow_lan { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
        let listener = TcpListener::bind((ip, port)).await.map_err(|error| if in_use(&error) { ErrorKind::PortInUse(port).into() } else { Error::from(error) })?;
        tracing::info!(%ip, port, "agent service listening");
        let (shutdown, mut listening) = watch::channel(());
        let router = api::router(preferences, listening.clone(), bundled, sources);
        let server = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = listening.changed().await;
        });
        Ok(Self { shutdown, task: tokio::spawn(server.into_future()) })
    }

    async fn stop(self) {
        drop(self.shutdown);
        self.task.abort();
        let _ = self.task.await;
        tracing::info!("agent service stopped");
    }
}

#[cfg(test)]
mod tests;
