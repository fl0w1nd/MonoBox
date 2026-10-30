//! The GUI-facing control plane (`helper.proto`), on whatever transport the caller serves it.

use std::pin::Pin;

use helper_api::proto::{self, helper_server::Helper};
use lifecycle::supervisor::{self, CoreState, Handle, Switches};
use lifecycle::system_setting::SettingState;
use tokio::sync::watch;
use tokio_stream::wrappers::WatchStream;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

pub use helper_api::proto::helper_server::HelperServer;

pub struct HelperService {
    pub core: Handle,
    /// What helperd does with the system proxy and system DNS; `None` where it leaves them alone
    /// (Windows), and the watch calls answer `Unimplemented`.
    pub proxy: Option<watch::Receiver<SettingState>>,
    pub dns: Option<watch::Receiver<SettingState>>,
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl Helper for HelperService {
    async fn get_info(&self, _: Request<proto::Empty>) -> Result<Response<proto::Info>, Status> {
        Ok(Response::new(proto::Info { version: env!("CARGO_PKG_VERSION").into(), pid: std::process::id() }))
    }

    type SessionStream = Stream_<proto::Empty>;

    /// Never yields; the session ends when the stream is dropped (the GUI hung up or died).
    async fn session(&self, _: Request<proto::Empty>) -> Result<Response<Self::SessionStream>, Status> {
        let session = self.core.attach().await.map_err(to_status)?;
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

    async fn apply(&self, request: Request<proto::ApplyRequest>) -> Result<Response<proto::Status>, Status> {
        let request = request.into_inner();
        let switches = request.switches.unwrap_or_default();
        let switches = Switches { system_proxy: switches.system_proxy, tun: switches.tun };
        let overrides = from_proto(request.overrides.unwrap_or_default())?;
        let status = self.core.apply(request.profile, overrides, switches).await.map_err(to_status)?;
        Ok(Response::new(to_proto(&status)))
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

    type WatchSystemProxyStream = Stream_<proto::SystemProxyState>;

    async fn watch_system_proxy(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchSystemProxyStream>, Status> {
        let Some(state) = self.proxy.clone() else { return Err(Status::unimplemented("helperd 不管理系统代理")) };
        let stream = WatchStream::new(state).map(|state| Ok(proxy_to_proto(&state)));
        Ok(Response::new(Box::pin(stream)))
    }

    type WatchSystemDnsStream = Stream_<proto::SystemDnsState>;

    async fn watch_system_dns(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchSystemDnsStream>, Status> {
        let Some(state) = self.dns.clone() else { return Err(Status::unimplemented("helperd 不管理系统 DNS")) };
        let stream = WatchStream::new(state).map(|state| Ok(dns_to_proto(&state)));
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
        requests: status.requests,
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
        overrides: status.overrides.as_ref().map(proto::Overrides::from),
        crashed: status.crashed,
        switches: Some(proto::Switches { system_proxy: status.switches.system_proxy, tun: status.switches.tun }),
        tun: status.tun.as_ref().map(|tun| proto::TunStatus {
            tag: tun.tag.clone().unwrap_or_default(),
            address: tun.address.clone(),
            dns_mode: proto::DnsMode::from(tun.dns_mode).into(),
            dns_address: tun.dns_address.clone(),
            removed: tun
                .removed
                .iter()
                .map(|inbound| proto::InboundRef { index: inbound.index as u32, tag: inbound.tag.clone().unwrap_or_default() })
                .collect(),
            local_dns: tun.local_dns,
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
    }
}

fn dns_to_proto(state: &SettingState) -> proto::SystemDnsState {
    proto::SystemDnsState { applied: state.applied.clone(), error: state.error.clone().unwrap_or_default(), settled: state.settled }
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
