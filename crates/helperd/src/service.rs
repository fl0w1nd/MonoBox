//! The GUI-facing control plane (`helper.proto`), on whatever transport the caller serves it.

use std::pin::Pin;

use helper_api::proto::{self, helper_server::Helper};
use lifecycle::interruptions::{Interruption, Kind};
use lifecycle::supervisor::{self, CoreState, Handle};
use lifecycle::system_setting::SettingState;
use tokio::sync::watch;
use tokio_stream::wrappers::WatchStream;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

pub use helper_api::proto::helper_server::HelperServer;

pub struct HelperService {
    pub core: Handle,
    /// What helperd does with the system proxy; `None` where it leaves it alone (Windows), and
    /// `WatchSystemProxy` answers `Unimplemented`.
    pub proxy: Option<watch::Receiver<SettingState>>,
    /// `Info.build`: from `own_build`, at start.
    pub build: String,
    /// The ended interruptions of helperd's record.
    pub interruptions: watch::Receiver<Vec<Interruption>>,
}

impl HelperService {
    /// The tonic service, accepting an `ApplyRequest` with a config of up to
    /// [`helper_api::MAX_CONFIG_BYTES`].
    pub fn into_server(self) -> HelperServer<Self> {
        HelperServer::new(self).max_decoding_message_size(helper_api::MAX_REQUEST_BYTES)
    }
}

/// The build identity of this executable; empty, with the error logged, if it cannot be read.
pub fn own_build() -> String {
    std::env::current_exe().and_then(|exe| helper_api::build_id(&exe)).unwrap_or_else(|error| {
        tracing::error!(%error, "reading own executable for the build identity");
        String::new()
    })
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl Helper for HelperService {
    async fn get_info(&self, _: Request<proto::Empty>) -> Result<Response<proto::Info>, Status> {
        Ok(Response::new(proto::Info { version: env!("CARGO_PKG_VERSION").into(), pid: std::process::id(), build: self.build.clone() }))
    }

    type SessionStream = Stream_<proto::Empty>;

    /// Never yields; the session ends when the stream is dropped (the GUI hung up or died).
    async fn session(&self, _: Request<proto::Empty>) -> Result<Response<Self::SessionStream>, Status> {
        let session = self.core.attach();
        tracing::info!("GUI session opened");
        let stream = tokio_stream::pending().map(move |item| {
            let _ = &session;
            item
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn suspend(&self, _: Request<proto::Empty>) -> Result<Response<proto::Status>, Status> {
        let status = self.core.suspend().await.map_err(to_status)?;
        Ok(Response::new(to_proto(&status)))
    }

    type WatchStatusStream = Stream_<proto::Status>;

    async fn watch_status(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchStatusStream>, Status> {
        let stream = WatchStream::new(self.core.status()).map(|status| Ok(to_proto(&status)));
        Ok(Response::new(Box::pin(stream)))
    }

    async fn apply(&self, request: Request<proto::ApplyRequest>) -> Result<Response<proto::Empty>, Status> {
        let request = request.into_inner();
        let config = match (request.config_json, request.overrides) {
            (Some(config_json), Some(overrides)) => Some(supervisor::Run { config_json, overrides: from_proto(overrides)? }),
            (None, None) => None,
            _ => return Err(Status::invalid_argument("config_json and overrides must be set together")),
        };
        let request = supervisor::ApplyRequest { enable_system_proxy: request.enable_system_proxy, enable_tun_mode: request.enable_tun_mode, config };
        self.core.apply(request).await.map_err(to_status)?;
        Ok(Response::new(proto::Empty {}))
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
        let size = self.core.clean_work_dir().await.map_err(to_status)?;
        Ok(Response::new(proto::WorkingDirectory { path: self.core.work_dir().display().to_string(), size }))
    }

    type WatchSystemProxyStream = Stream_<proto::SystemProxyState>;

    async fn watch_system_proxy(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchSystemProxyStream>, Status> {
        let Some(state) = self.proxy.clone() else { return Err(Status::unimplemented("helperd 不管理系统代理")) };
        let stream = WatchStream::new(state).map(|state| Ok(proxy_to_proto(&state)));
        Ok(Response::new(Box::pin(stream)))
    }

    type WatchInterruptionsStream = Stream_<proto::Interruptions>;

    async fn watch_interruptions(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchInterruptionsStream>, Status> {
        let stream = WatchStream::new(self.interruptions.clone())
            .map(|entries| Ok(proto::Interruptions { items: entries.iter().map(interruption_to_proto).collect() }));
        Ok(Response::new(Box::pin(stream)))
    }
}

fn interruption_to_proto(entry: &Interruption) -> proto::Interruption {
    use proto::InterruptionKind as P;
    let kind = match entry.kind {
        Kind::CoreExited => P::CoreExited,
        Kind::HelperExited => P::HelperExited,
        Kind::SystemProxyOverwritten => P::SystemProxyOverwritten,
        Kind::SystemProxyFailed => P::SystemProxyFailed,
    };
    proto::Interruption {
        id: entry.id,
        kind: kind.into(),
        since: entry.since,
        until: entry.until.unwrap_or(entry.since),
        detail: entry.detail.clone(),
        log: entry.log.clone().unwrap_or_default(),
    }
}

fn to_proto(status: &supervisor::Status) -> proto::Status {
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
        requests: status.requests,
        api: status.endpoint.as_ref().map(|e| proto::ApiEndpoint { port: e.port.into(), secret: e.secret.clone() }),
        core_version: status.core_version.clone().unwrap_or_default(),
        pid: status.pid.unwrap_or_default(),
        last_exit: status.last_exit.as_ref().map(|e| proto::ExitInfo {
            code: e.code,
            signal: e.signal,
            stderr_tail: e.stderr_tail.clone(),
        }),
        last_error: status.last_error.clone().unwrap_or_default(),
        overrides: status.overrides.as_ref().map(proto::Overrides::from),
        crashed: status.crashed,
        switches: Some(proto::Switches { system_proxy: status.switches.enable_system_proxy, tun: status.switches.enable_tun_mode }),
        tun: status.tun.as_ref().map(|tun| proto::TunStatus {
            tag: tun.tag.clone().unwrap_or_default(),
            address: tun.address.clone(),
            dns_mode: proto::DnsMode::from(tun.dns_mode).into(),
            dns_address: tun.dns_address.clone(),
        }),
    }
}

fn from_proto(o: proto::Overrides) -> Result<supervisor::Overrides, Status> {
    supervisor::Overrides::try_from(o).map_err(Status::invalid_argument)
}

fn proxy_to_proto(state: &SettingState) -> proto::SystemProxyState {
    proto::SystemProxyState {
        applied: state.applied.clone(),
        error: state.error.clone().unwrap_or_default(),
        settled: state.settled,
        overwritten: state.overwritten.clone(),
    }
}

fn to_status(error: supervisor::Error) -> Status {
    use supervisor::Error as E;
    let message = chain(&error);
    match error {
        E::Running => Status::failed_precondition(message),
        E::StateWriteFailed(_) | E::WorkDir(_) | E::Gone => Status::internal(message),
    }
}

/// An error and its sources, joined with ": ", for the RPC status message.
fn chain(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        message = format!("{message}: {inner}");
        source = inner.source();
    }
    message
}
