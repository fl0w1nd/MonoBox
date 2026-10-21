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
use lifecycle::supervisor::{self, CoreState, Handle};
use lifecycle::system_proxy::{ProxyState, SystemProxy};
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use tokio_stream::wrappers::{ReceiverStream, UnixListenerStream, WatchStream};
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

pub use helper_api::proto::helper_server::HelperServer;

pub struct HelperService<S, J> {
    pub core: Handle,
    pub proxy: SystemProxy<S, J>,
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
        let status = self.core.start(request.into_inner().profile).await.map_err(to_status)?;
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

    async fn get_working_directory(&self, _: Request<proto::Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        let size = self.core.work_dir_size().await.map_err(to_status)?;
        Ok(Response::new(proto::WorkingDirectory { path: self.core.work_dir().display().to_string(), size }))
    }

    async fn clean_working_directory(&self, _: Request<proto::Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        self.core.clean_work_dir().await.map_err(to_status)?;
        self.get_working_directory(Request::new(proto::Empty {})).await
    }

    type HoldSystemProxyStream = Stream_<proto::SystemProxyState>;

    async fn hold_system_proxy(&self, _: Request<proto::Empty>) -> Result<Response<Self::HoldSystemProxyStream>, Status> {
        let lease = self.proxy.hold();
        let mut state = self.proxy.state();
        let (tx, rx) = mpsc::channel(4);
        tokio::spawn(async move {
            // Released when the GUI closes the call or its connection goes away.
            let _lease = lease;
            loop {
                let current = proxy_to_proto(&state.borrow_and_update());
                if tx.send(Ok(current)).await.is_err() {
                    return;
                }
                tokio::select! {
                    changed = state.changed() => if changed.is_err() { return },
                    () = tx.closed() => return,
                }
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }
}

pub fn to_proto(status: &supervisor::Status) -> proto::Status {
    use proto::CoreState as P;
    let (state, backoff_attempt, retry_in_ms) = match &status.state {
        CoreState::Stopped => (P::Stopped, 0, 0),
        CoreState::Checking => (P::Checking, 0, 0),
        CoreState::Starting => (P::Starting, 0, 0),
        CoreState::Started => (P::Started, 0, 0),
        CoreState::Replacing => (P::Replacing, 0, 0),
        CoreState::Stopping => (P::Stopping, 0, 0),
        CoreState::Backoff { attempt, retry_at } => {
            let wait = retry_at.saturating_duration_since(tokio::time::Instant::now());
            (P::Backoff, *attempt as u32, wait.as_millis() as u64)
        }
        CoreState::Fatal => (P::Fatal, 0, 0),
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
        backoff_attempt,
        retry_in_ms,
        system_proxy_available: status.system_proxy.is_some(),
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
