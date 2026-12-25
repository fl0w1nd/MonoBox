use std::pin::Pin;

use helper_api::proto::{self, helper_server::Helper};
use lifecycle::events::{CleanupFailure, Event, EventKind, Operation, SystemSetting};
use lifecycle::startup::Delta;
use lifecycle::supervisor::{self, CoreState, FailureReason, Handle, PortKind};
use lifecycle::system_setting::SettingState;
use tokio::sync::watch;
use tokio_stream::wrappers::WatchStream;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

pub use helper_api::proto::helper_server::HelperServer;

pub struct HelperService {
    pub core: Handle,
    pub proxy: Option<watch::Receiver<SettingState>>,
    pub executable_sha256: String,
    pub core_sha256: String,
    pub events: watch::Receiver<Vec<Event>>,
}

impl HelperService {
    pub fn into_server(self) -> HelperServer<Self> {
        HelperServer::new(self).max_decoding_message_size(helper_api::MAX_REQUEST_BYTES)
    }
}

pub fn own_executable_sha256() -> String {
    std::env::current_exe().and_then(|exe| helper_api::executable_sha256(&exe)).unwrap_or_else(|error| {
        tracing::error!(%error, "reading own executable for the build identity");
        String::new()
    })
}

pub fn core_sha256(core: &std::path::Path) -> String {
    helper_api::executable_sha256(core).unwrap_or_else(|error| {
        tracing::error!(%error, core = %core.display(), "reading the core for its identity");
        String::new()
    })
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl Helper for HelperService {
    async fn get_info(&self, _: Request<proto::Empty>) -> Result<Response<proto::Info>, Status> {
        Ok(Response::new(proto::Info {
            pid: std::process::id(),
            executable_sha256: self.executable_sha256.clone(),
            core_sha256: self.core_sha256.clone(),
        }))
    }

    type OpenGuiSessionStream = Stream_<proto::Empty>;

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
        let stopped = self.core.stop_core().await.map_err(to_status)?;
        let cleanup_failures = stopped.cleanup_failures.iter().map(cleanup_failure_to_proto).collect();
        Ok(Response::new(proto::StopCoreReply { status: Some(to_proto(&stopped.status)), cleanup_failures }))
    }

    type WatchStatusStream = Stream_<proto::Status>;

    async fn watch_status(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchStatusStream>, Status> {
        let stream = WatchStream::new(self.core.status()).map(|status| Ok(to_proto(&status)));
        Ok(Response::new(Box::pin(stream)))
    }

    async fn start_core(&self, request: Request<proto::StartRequest>) -> Result<Response<proto::Empty>, Status> {
        let request = request.into_inner();
        let Some(overrides) = request.overrides else { return Err(Status::invalid_argument("overrides are required")) };
        let run = supervisor::Run { config_json: request.config_json, overrides: from_proto(overrides)?, profile_id: request.profile_id };
        let request = supervisor::StartRequest { run, tun: request.tun, system_proxy: request.system_proxy };
        self.core.start_core(request).await.map_err(to_status)?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn set_system_proxy(&self, request: Request<proto::SetSystemProxyRequest>) -> Result<Response<proto::Empty>, Status> {
        if self.proxy.is_none() {
            return Err(Status::unimplemented("the helper does not manage the system proxy"));
        }
        self.core.set_system_proxy(request.into_inner().on).await.map_err(to_status)?;
        Ok(Response::new(proto::Empty {}))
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

    type WatchStartupOutputStream = Stream_<proto::StartupOutput>;

    async fn watch_startup_output(&self, _: Request<proto::Empty>) -> Result<Response<Self::WatchStartupOutputStream>, Status> {
        let mut delta = Delta::default();
        let stream = WatchStream::new(self.core.startup_output()).filter_map(move |output| {
            let (first_seq, lines) = delta.next(&output)?;
            Some(Ok(proto::StartupOutput { invocation_id: output.invocation_id, first_seq, lines }))
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn get_running_config(&self, _: Request<proto::Empty>) -> Result<Response<proto::RunningConfig>, Status> {
        let supervisor::Status { invocation_id, running: Some(running), .. } = self.core.status().borrow().clone() else {
            return Err(Status::failed_precondition("no core is running"));
        };
        Ok(Response::new(proto::RunningConfig {
            profile_id: running.profile_id,
            config_json: running.config_json.to_string(),
            runtime_json: running.runtime_json.to_string(),
            invocation_id,
        }))
    }
}

fn event_to_proto(entry: &Event) -> proto::Event {
    use proto::EventKind as P;
    let (kind, operation) = match entry.kind {
        EventKind::CoreExitedUnexpectedly => (P::CoreExitedUnexpectedly, None),
        EventKind::HelperExitedUnexpectedly => (P::HelperExitedUnexpectedly, None),
        EventKind::SystemProxyOverwritten => (P::SystemProxyOverwritten, None),
        EventKind::SystemProxyFailed(operation) => (P::SystemProxyFailed, Some(operation)),
        EventKind::SystemDnsFailed(operation) => (P::SystemDnsFailed, Some(operation)),
    };
    let operation = operation.map_or(proto::Operation::Unspecified, |operation| match operation {
        Operation::Apply => proto::Operation::Apply,
        Operation::Clear => proto::Operation::Clear,
    });
    proto::Event {
        kind: kind.into(),
        start_time_ms: entry.start_time_ms,
        end_time_ms: entry.end_time_ms,
        detail: entry.detail.clone(),
        process_output_excerpt: entry.process_output_excerpt.clone().unwrap_or_default(),
        services: entry.services.clone(),
        operation: operation.into(),
    }
}

fn cleanup_failure_to_proto(failure: &CleanupFailure) -> proto::CleanupFailure {
    let setting = match failure.setting {
        SystemSetting::SystemProxy => proto::SystemSetting::SystemProxy,
        SystemSetting::SystemDns => proto::SystemSetting::SystemDns,
    };
    proto::CleanupFailure { setting: setting.into(), error: failure.error.clone() }
}

fn overrides_without_secrets(overrides: &supervisor::Overrides) -> proto::Overrides {
    let mut overrides = proto::Overrides { api_port: 0, api_secret: String::new(), ..overrides.into() };
    if let Some(clash_api) = &mut overrides.clash_api {
        clash_api.secret.clear();
    }
    overrides
}

fn to_proto(status: &supervisor::Status) -> proto::Status {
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
        api: running.map(|r| proto::ApiEndpoint {
            port: r.endpoint.port.into(),
            secret: r.endpoint.secret.clone(),
            web_dashboard: r.endpoint.web_dashboard,
        }),
        core_version: running.map(|r| r.core_version.clone()).unwrap_or_default(),
        pid: running.map_or(0, |r| r.pid),
        spawn_time_ms: running.map_or(0, |r| r.spawn_time_ms),
        profile_id: running.map(|r| r.profile_id.clone()).unwrap_or_default(),
        last_exit: status.last_exit.as_ref().map(|e| proto::ExitInfo {
            code: e.code,
            signal: e.signal,
            process_output_excerpt: e.process_output_excerpt.clone(),
        }),
        last_error: status.last_error.clone().unwrap_or_default(),
        overrides: running.map(|r| overrides_without_secrets(&r.overrides)),
        failure_reason: status.failure_reason.map_or(proto::FailureReason::Unspecified, |reason| match reason {
            FailureReason::ConfigInvalid => proto::FailureReason::ConfigInvalid,
            FailureReason::ConfigCheckFailed => proto::FailureReason::ConfigCheckFailed,
            FailureReason::StartFailed => proto::FailureReason::StartFailed,
            FailureReason::ExitedUnexpectedly => proto::FailureReason::ExitedUnexpectedly,
            FailureReason::PortUnavailable => proto::FailureReason::PortUnavailable,
        }).into(),
        unavailable_ports: status
            .unavailable_ports
            .iter()
            .map(|p| proto::PortUnavailable {
                kind: match p.kind {
                    PortKind::Proxy => proto::PortKind::Proxy,
                    PortKind::Api => proto::PortKind::Api,
                }
                .into(),
                port: p.port.into(),
                suggested: p.suggested.map(u32::from),
            })
            .collect(),
        tun: running.and_then(|r| r.tun.as_ref()).map(|tun| proto::TunStatus {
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
    proto::SystemProxyState { applied: state.applied.clone(), settled: state.settled }
}

fn to_status(error: supervisor::Error) -> Status {
    use supervisor::Error as E;
    let message = lifecycle::error::chain(&error);
    match error {
        E::NoGuiSession | E::NoCore => Status::failed_precondition(message),
        E::WorkDir(_) | E::Disconnected => Status::internal(message),
    }
}
