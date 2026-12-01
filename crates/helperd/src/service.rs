//! The GUI-facing control plane (`helper.proto`), on whatever transport the caller serves it.

use std::pin::Pin;

use helper_api::proto::{self, helper_server::Helper};
use lifecycle::dns::DnsFailure;
use lifecycle::events::{Event, EventKind};
use lifecycle::supervisor::{self, CoreState, FailureReason, Handle};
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
    /// The system DNS helperd sets; `None` where it leaves it alone (Windows).
    pub dns: Option<watch::Receiver<Option<DnsFailure>>>,
    /// `Info.executable_sha256`: from `own_executable_sha256`, at start.
    pub executable_sha256: String,
    /// The ended events of helperd's record.
    pub events: watch::Receiver<Vec<Event>>,
}

impl HelperService {
    /// The tonic service, accepting an `ApplyRequest` with a config of up to
    /// [`helper_api::MAX_CONFIG_BYTES`].
    pub fn into_server(self) -> HelperServer<Self> {
        HelperServer::new(self).max_decoding_message_size(helper_api::MAX_REQUEST_BYTES)
    }
}

/// The build identity of this executable; empty, with the error logged, if it cannot be read.
pub fn own_executable_sha256() -> String {
    std::env::current_exe().and_then(|exe| helper_api::executable_sha256(&exe)).unwrap_or_else(|error| {
        tracing::error!(%error, "reading own executable for the build identity");
        String::new()
    })
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl Helper for HelperService {
    async fn get_info(&self, _: Request<proto::Empty>) -> Result<Response<proto::Info>, Status> {
        Ok(Response::new(proto::Info { version: env!("CARGO_PKG_VERSION").into(), pid: std::process::id(), executable_sha256: self.executable_sha256.clone() }))
    }

    type OpenGuiSessionStream = Stream_<proto::Empty>;

    /// Never yields; the session ends when the stream is dropped (the GUI hung up or died).
    async fn open_gui_session(&self, _: Request<proto::Empty>) -> Result<Response<Self::OpenGuiSessionStream>, Status> {
        let session = self.core.open_gui_session();
        tracing::info!("GUI session opened");
        let stream = tokio_stream::pending().map(move |item| {
            let _ = &session;
            item
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn stop_core(&self, _: Request<proto::Empty>) -> Result<Response<proto::StopCoreReply>, Status> {
        let status = self.core.stop_core().await.map_err(to_status)?;
        let system_proxy = self.proxy.as_ref().map(|proxy| proxy_to_proto(&proxy.borrow()));
        Ok(Response::new(proto::StopCoreReply { status: Some(self.status(&status)), system_proxy }))
    }

    type WatchStatusStream = Stream_<proto::Status>;

    async fn watch_status(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchStatusStream>, Status> {
        let status = self.core.status();
        let dns = self.dns.clone().unwrap_or_else(|| watch::channel(None).1);
        let changes = WatchStream::new(status.clone()).map(drop).merge(WatchStream::from_changes(dns.clone()).map(drop));
        let stream = changes.map(move |()| Ok(to_proto(&status.borrow(), dns.borrow().as_ref())));
        Ok(Response::new(Box::pin(stream)))
    }

    async fn apply(&self, request: Request<proto::ApplyRequest>) -> Result<Response<proto::Empty>, Status> {
        let request = request.into_inner();
        let config = match (request.config_json, request.overrides) {
            (Some(config_json), Some(overrides)) => Some(supervisor::Run { config_json, overrides: from_proto(overrides)?, profile_id: request.profile_id }),
            (None, None) if request.profile_id.is_empty() => None,
            (None, None) => return Err(Status::invalid_argument("profile_id is set only with config_json")),
            _ => return Err(Status::invalid_argument("config_json and overrides must be set together")),
        };
        let request = supervisor::ApplyRequest { enable_system_proxy: request.enable_system_proxy, enable_tun_mode: request.enable_tun_mode, config };
        self.core.apply(request).await.map_err(to_status)?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn reset_failed(&self, _: Request<proto::Empty>) -> Result<Response<proto::Status>, Status> {
        let status = self.core.reset_failed().await.map_err(to_status)?;
        Ok(Response::new(self.status(&status)))
    }

    async fn get_working_directory(&self, _: Request<proto::Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        let size_bytes = self.core.work_dir_size().await.map_err(to_status)?;
        Ok(Response::new(proto::WorkingDirectory { path: self.core.work_dir().display().to_string(), size_bytes }))
    }

    async fn clear_working_directory_contents(&self, _: Request<proto::Empty>) -> Result<Response<proto::WorkingDirectory>, Status> {
        let size_bytes = self.core.clear_working_directory_contents().await.map_err(to_status)?;
        Ok(Response::new(proto::WorkingDirectory { path: self.core.work_dir().display().to_string(), size_bytes }))
    }

    type WatchSystemProxyStream = Stream_<proto::SystemProxyState>;

    async fn watch_system_proxy(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchSystemProxyStream>, Status> {
        let Some(state) = self.proxy.clone() else { return Err(Status::unimplemented("the helper does not manage the system proxy")) };
        let stream = WatchStream::new(state).map(|state| Ok(proxy_to_proto(&state)));
        Ok(Response::new(Box::pin(stream)))
    }

    type WatchEventsStream = Stream_<proto::Events>;

    async fn watch_events(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchEventsStream>, Status> {
        let stream = WatchStream::new(self.events.clone())
            .map(|entries| Ok(proto::Events { items: entries.iter().map(event_to_proto).collect() }));
        Ok(Response::new(Box::pin(stream)))
    }
}

impl HelperService {
    fn status(&self, status: &supervisor::Status) -> proto::Status {
        to_proto(status, self.dns.as_ref().and_then(|dns| dns.borrow().clone()).as_ref())
    }
}

fn event_to_proto(entry: &Event) -> proto::Event {
    use proto::EventKind as P;
    let kind = match entry.kind {
        EventKind::CoreExitedUnexpectedly => P::CoreExitedUnexpectedly,
        EventKind::HelperExitedUnexpectedly => P::HelperExitedUnexpectedly,
        EventKind::SystemProxyOverwritten => P::SystemProxyOverwritten,
        EventKind::SystemProxyFailed => P::SystemProxyFailed,
    };
    proto::Event {
        id: entry.id,
        kind: kind.into(),
        start_time_ms: entry.start_time_ms,
        end_time_ms: entry.end_time_ms.unwrap_or(entry.start_time_ms),
        detail: entry.detail.clone(),
        process_output_excerpt: entry.process_output_excerpt.clone().unwrap_or_default(),
    }
}

fn to_proto(status: &supervisor::Status, dns: Option<&DnsFailure>) -> proto::Status {
    use proto::CoreState as P;
    let state = match &status.state {
        CoreState::Stopped => P::Stopped,
        CoreState::CheckingConfig => P::CheckingConfig,
        CoreState::Starting => P::Starting,
        CoreState::Running => P::Running,
        CoreState::Replacing => P::Replacing,
        CoreState::Stopping => P::Stopping,
        CoreState::Failed => P::Failed,
    };
    let running = status.running.as_ref();
    proto::Status {
        state: state.into(),
        invocation_id: status.invocation_id,
        switch_request_count: status.switch_request_count,
        api: running.map(|r| proto::ApiEndpoint { port: r.endpoint.port.into(), secret: r.endpoint.secret.clone() }),
        core_version: running.map(|r| r.core_version.clone()).unwrap_or_default(),
        pid: running.map_or(0, |r| r.pid),
        profile_id: running.map(|r| r.profile_id.clone()).unwrap_or_default(),
        last_exit: status.last_exit.as_ref().map(|e| proto::ExitInfo {
            code: e.code,
            signal: e.signal,
            process_output_excerpt: e.process_output_excerpt.clone(),
        }),
        last_error: status.last_error.clone().unwrap_or_default(),
        // The endpoint is `api`; input-only in `Overrides`.
        overrides: running.map(|r| proto::Overrides { api_port: 0, api_secret: String::new(), ..proto::Overrides::from(&r.overrides) }),
        failure_reason: status.failure_reason.map_or(proto::FailureReason::Unspecified, |reason| match reason {
            FailureReason::ConfigInvalid => proto::FailureReason::ConfigInvalid,
            FailureReason::ConfigCheckFailed => proto::FailureReason::ConfigCheckFailed,
            FailureReason::StartFailed => proto::FailureReason::StartFailed,
            FailureReason::ExitedUnexpectedly => proto::FailureReason::ExitedUnexpectedly,
        }).into(),
        desired_switches: Some(proto::Switches { system_proxy: status.desired_switches.enable_system_proxy, tun: status.desired_switches.enable_tun_mode }),
        tun: running.and_then(|r| r.tun.as_ref()).map(|tun| proto::TunStatus {
            tag: tun.tag.clone().unwrap_or_default(),
            address: tun.address.clone(),
            dns_mode: proto::DnsMode::from(tun.dns_mode).into(),
            dns_address: tun.dns_address.clone(),
        }),
        system_dns_failure: dns.map(|dns| proto::SystemDnsFailure { removing: dns.removing, error: dns.error.clone() }),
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
    let message = lifecycle::error::chain(&error);
    match error {
        E::StateWriteFailed(_) | E::WorkDir(_) | E::Disconnected => Status::internal(message),
    }
}
