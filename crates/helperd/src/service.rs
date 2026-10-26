//! The GUI-facing control plane (`helper.proto`) on a Unix socket.
//!
//! The socket is owned by the installing user with mode 0600, and every connection's peer UID is
//! checked as well (getpeereid), so only that user and root get through.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::pin::Pin;

use helper_api::proto::{self, helper_server::Helper};
use lifecycle::proxy::{JournalStore, ProxyStore};
use lifecycle::state_file::JsonFile;
use lifecycle::supervisor::{self, CoreState, Handle};
use lifecycle::system_proxy::{ProxyState, SystemProxy};
use tokio::net::UnixListener;
use tokio_stream::wrappers::{UnixListenerStream, WatchStream};
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

pub use helper_api::proto::helper_server::HelperServer;

pub struct HelperService<S, J> {
    pub core: Handle,
    pub proxy: SystemProxy<S, J>,
    /// The system proxy switch, saved so a helperd restart (or reboot) keeps it.
    pub switch: JsonFile<bool>,
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl<S, J> Helper for HelperService<S, J>
where
    S: ProxyStore + Send + 'static,
    J: JournalStore + Send + 'static,
{
    async fn get_info(&self, _: Request<proto::Empty>) -> Result<Response<proto::Info>, Status> {
        Ok(Response::new(proto::Info { version: env!("CARGO_PKG_VERSION").into(), pid: std::process::id() }))
    }

    type WatchStatusStream = Stream_<proto::Status>;

    async fn watch_status(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchStatusStream>, Status> {
        let stream = WatchStream::new(self.core.status()).map(|status| Ok(to_proto(&status)));
        Ok(Response::new(Box::pin(stream)))
    }

    async fn start(&self, request: Request<proto::StartRequest>) -> Result<Response<proto::Status>, Status> {
        let request = request.into_inner();
        let overrides = from_proto(request.overrides.unwrap_or_default())?;
        let status = self.core.start(request.profile, overrides).await.map_err(to_status)?;
        Ok(Response::new(to_proto(&status)))
    }

    async fn restart(&self, _: Request<proto::Empty>) -> Result<Response<proto::Status>, Status> {
        let status = self.core.restart().await.map_err(to_status)?;
        Ok(Response::new(to_proto(&status)))
    }

    async fn stop(&self, _: Request<proto::Empty>) -> Result<Response<proto::Status>, Status> {
        self.core.stop().await.map_err(to_status)?;
        Ok(Response::new(to_proto(&self.core.status().borrow())))
    }

    async fn clear_error(&self, _: Request<proto::Empty>) -> Result<Response<proto::Status>, Status> {
        let status = self.core.clear_error().await.map_err(to_status)?;
        Ok(Response::new(to_proto(&status)))
    }

    async fn get_working_directory(&self, _: Request<proto::Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        let size = self.core.work_dir_size().await.map_err(to_status)?;
        Ok(Response::new(proto::WorkingDirectory { path: self.core.work_dir().display().to_string(), size }))
    }

    async fn clean_working_directory(&self, _: Request<proto::Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        self.core.clean_work_dir().await.map_err(to_status)?;
        self.get_working_directory(Request::new(proto::Empty {})).await
    }

    async fn set_system_proxy(&self, request: Request<proto::SetSystemProxyRequest>) -> Result<Response<proto::SystemProxyState>, Status> {
        let enabled = request.into_inner().enabled;
        self.switch.save(&enabled).map_err(|e| Status::internal(format!("系统代理开关保存失败：{e}")))?;
        self.proxy.set_enabled(enabled);
        let mut state = self.proxy.state();
        // The reconcile loop picks the switch up right away; answer with what it did.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), state.wait_for(|s| s.requested == enabled)).await;
        Ok(Response::new(proxy_to_proto(&state.borrow())))
    }

    type WatchSystemProxyStream = Stream_<proto::SystemProxyState>;

    async fn watch_system_proxy(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchSystemProxyStream>, Status> {
        let stream = WatchStream::new(self.proxy.state()).map(|state| Ok(proxy_to_proto(&state)));
        Ok(Response::new(Box::pin(stream)))
    }
}

pub fn to_proto(status: &supervisor::Status) -> proto::Status {
    use proto::CoreState as P;
    let state = match &status.state {
        CoreState::Stopped => P::Stopped,
        CoreState::Checking => P::Checking,
        CoreState::Starting => P::Starting,
        CoreState::Started => P::Started,
        CoreState::Replacing => P::Replacing,
        CoreState::Stopping => P::Stopping,
        CoreState::Fatal => P::Fatal,
    };
    proto::Status {
        state: state.into(),
        generation: status.generation,
        api: status.endpoint.as_ref().map(|e| proto::ApiEndpoint { port: e.port.into(), secret: e.secret.clone() }),
        core_version: status.core_version.clone().unwrap_or_default(),
        pid: status.pid.unwrap_or_default(),
        rewrites: status.rewrites.iter().map(ToString::to_string).collect(),
        last_exit: status.last_exit.as_ref().map(|e| proto::ExitInfo {
            code: e.code,
            signal: e.signal,
            stderr_tail: e.stderr_tail.clone(),
        }),
        last_error: status.last_error.clone().unwrap_or_default(),
        overrides: status.overrides.as_ref().map(overrides_to_proto),
        crashed: status.crashed,
    }
}

fn from_proto(o: proto::Overrides) -> Result<supervisor::Overrides, Status> {
    let port = |port: u32| u16::try_from(port).map_err(|_| Status::invalid_argument(format!("端口 {port} 超出范围")));
    Ok(supervisor::Overrides {
        proxy_port: port(o.proxy_port)?,
        proxy_lan: o.proxy_lan,
        api: supervisor::ApiOverrides {
            port: port(o.api_port)?,
            secret: o.api_secret,
            lan: o.api_lan,
            allow_origin: o.api_allow_origin,
            allow_private_network: o.api_allow_private_network,
        },
    })
}

fn overrides_to_proto(o: &supervisor::Overrides) -> proto::Overrides {
    proto::Overrides {
        proxy_port: o.proxy_port.into(),
        proxy_lan: o.proxy_lan,
        api_port: o.api.port.into(),
        api_secret: o.api.secret.clone(),
        api_lan: o.api.lan,
        api_allow_origin: o.api.allow_origin.clone(),
        api_allow_private_network: o.api.allow_private_network,
    }
}

fn proxy_to_proto(state: &ProxyState) -> proto::SystemProxyState {
    proto::SystemProxyState {
        requested: state.requested,
        applied: state.applied.clone(),
        error: state.error.clone().unwrap_or_default(),
    }
}

fn to_status(error: supervisor::Error) -> Status {
    use supervisor::Error as E;
    let message = error.to_string();
    match error {
        E::Config(_) | E::Check(_) => Status::invalid_argument(message),
        E::Start(_) => Status::unavailable(message),
        E::Aborted | E::Superseded => Status::aborted(message),
        E::NoConfig | E::Running => Status::failed_precondition(message),
        E::State(_) | E::WorkDir(_) | E::Gone => Status::internal(message),
    }
}

/// Binds the socket for `owner` (mode 0600), replacing a stale one.
pub fn listen(path: &Path, owner: u32) -> io::Result<UnixListener> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    if unsafe { libc::geteuid() } == 0 {
        std::os::unix::fs::chown(path, Some(owner), None)?;
    }
    Ok(listener)
}

/// Connections from `owner` or root; others are closed right away.
pub fn incoming(listener: UnixListener, owner: u32) -> impl Stream<Item = io::Result<tokio::net::UnixStream>> {
    UnixListenerStream::new(listener).filter(move |conn| match conn {
        Ok(stream) => match stream.peer_cred() {
            Ok(cred) if cred.uid() == owner || cred.uid() == 0 => true,
            Ok(cred) => {
                tracing::warn!(uid = cred.uid(), pid = ?cred.pid(), "rejected connection from another user");
                false
            }
            Err(error) => {
                tracing::warn!(%error, "rejected connection without peer credentials");
                false
            }
        },
        Err(_) => true,
    })
}
