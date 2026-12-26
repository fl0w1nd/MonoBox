use std::path::Path;
use std::sync::Arc;

use core_client::proto::extended_service_server::{ExtendedService, ExtendedServiceServer};
use core_client::proto::started_service_server::{StartedService, StartedServiceServer};
use core_client::proto as core;
use helper_api::proto::helper_server::{Helper, HelperServer};
use helper_api::proto::{self as helper, Empty};
use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tokio_stream::StreamExt;
use tonic::codegen::BoxStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

type Reply<T> = Result<Response<T>, Status>;

#[derive(Clone, Default)]
pub struct HelperState {
    pub status: helper::Status,
    pub work_dir: helper::WorkingDirectory,
}

#[derive(Clone, Default)]
pub struct CoreState {
    pub started_at: i64,
    pub samples: Vec<core::Status>,
    pub groups: Vec<core::Group>,
    pub outbounds: Vec<core::GroupItem>,
    pub providers: Vec<core::OutboundProviderStatus>,
    pub modes: core::ClashModeStatus,
    pub connections: Vec<core::Connection>,
    pub logs: Vec<core::log::Message>,
    pub endpoints: Vec<core::TailscaleEndpointStatus>,
    pub dns_queries: Vec<core::DnsQueryLogEntry>,
}

struct FakeHelper(HelperState);
struct FakeCore(Arc<CoreState>);

fn hold<T: Send + 'static>(items: impl IntoIterator<Item = T, IntoIter: Send + 'static>) -> Reply<BoxStream<T>> {
    Ok(Response::new(Box::pin(tokio_stream::iter(items).map(Ok).chain(tokio_stream::pending()))))
}

#[tonic::async_trait]
impl Helper for FakeHelper {
    async fn get_info(&self, _: Request<Empty>) -> Reply<helper::Info> {
        Ok(Response::new(Default::default()))
    }

    type OpenGuiSessionStream = BoxStream<Empty>;
    async fn open_gui_session(&self, _: Request<Empty>) -> Reply<BoxStream<Empty>> {
        hold([])
    }

    async fn start_core(&self, _: Request<helper::StartRequest>) -> Reply<Empty> {
        Ok(Response::new(Default::default()))
    }

    async fn stop_core(&self, _: Request<Empty>) -> Reply<helper::StopCoreReply> {
        Ok(Response::new(Default::default()))
    }

    type WatchStatusStream = BoxStream<helper::Status>;
    async fn watch_status(&self, _: Request<Empty>) -> Reply<BoxStream<helper::Status>> {
        hold([self.0.status.clone()])
    }

    async fn set_system_proxy(&self, _: Request<helper::SetSystemProxyRequest>) -> Reply<Empty> {
        Ok(Response::new(Default::default()))
    }

    type WatchSystemProxyStream = BoxStream<helper::SystemProxyState>;
    async fn watch_system_proxy(&self, _: Request<Empty>) -> Reply<BoxStream<helper::SystemProxyState>> {
        hold([helper::SystemProxyState::default()])
    }

    async fn get_working_directory(&self, _: Request<Empty>) -> Reply<helper::WorkingDirectory> {
        Ok(Response::new(self.0.work_dir.clone()))
    }

    async fn clear_working_directory_contents(&self, _: Request<Empty>) -> Reply<helper::WorkingDirectory> {
        Ok(Response::new(Default::default()))
    }

    async fn dismiss_leftover_proxy_error(&self, _: Request<Empty>) -> Reply<Empty> {
        Ok(Response::new(Default::default()))
    }

    type WatchSystemDnsStream = BoxStream<helper::SystemDnsState>;
    async fn watch_system_dns(&self, _: Request<Empty>) -> Reply<BoxStream<helper::SystemDnsState>> {
        hold([helper::SystemDnsState::default()])
    }

    async fn get_running_config(&self, _: Request<Empty>) -> Reply<helper::RunningConfig> {
        Ok(Response::new(Default::default()))
    }

    type WatchStartupOutputStream = BoxStream<helper::StartupOutput>;
    async fn watch_startup_output(&self, _: Request<Empty>) -> Reply<BoxStream<helper::StartupOutput>> {
        hold([])
    }
}

#[tonic::async_trait]
impl StartedService for FakeCore {
    async fn get_started_at(&self, _: Request<()>) -> Reply<core::StartedAt> {
        Ok(Response::new(core::StartedAt { started_at: self.0.started_at }))
    }

    async fn get_default_log_level(&self, _: Request<()>) -> Reply<core::DefaultLogLevel> {
        Ok(Response::new(core::DefaultLogLevel { level: core::LogLevel::Info.into() }))
    }

    async fn subscribe_status(&self, _: Request<core::SubscribeStatusRequest>) -> Reply<BoxStream<core::Status>> {
        hold(self.0.samples.clone())
    }

    async fn subscribe_groups(&self, _: Request<()>) -> Reply<BoxStream<core::Groups>> {
        hold([core::Groups { group: self.0.groups.clone() }])
    }

    async fn subscribe_outbounds(&self, _: Request<()>) -> Reply<BoxStream<core::OutboundList>> {
        hold([core::OutboundList { outbounds: self.0.outbounds.clone() }])
    }

    async fn get_clash_mode_status(&self, _: Request<()>) -> Reply<core::ClashModeStatus> {
        Ok(Response::new(self.0.modes.clone()))
    }

    async fn subscribe_clash_mode(&self, _: Request<()>) -> Reply<BoxStream<core::ClashMode>> {
        hold([])
    }

    async fn subscribe_connections(&self, _: Request<core::SubscribeConnectionsRequest>) -> Reply<BoxStream<core::ConnectionEvents>> {
        let events = self.0.connections.iter().map(|c| core::ConnectionEvent {
            r#type: core::ConnectionEventType::ConnectionEventNew.into(),
            id: c.id.clone(),
            connection: Some(c.clone()),
            ..Default::default()
        });
        hold([core::ConnectionEvents { events: events.collect(), reset: true }])
    }

    async fn subscribe_log(&self, _: Request<()>) -> Reply<BoxStream<core::Log>> {
        hold([core::Log { messages: self.0.logs.clone(), reset: true }])
    }

    async fn subscribe_tailscale_status(&self, _: Request<()>) -> Reply<BoxStream<core::TailscaleStatusUpdate>> {
        hold([core::TailscaleStatusUpdate { endpoints: self.0.endpoints.clone() }])
    }
}

#[tonic::async_trait]
impl ExtendedService for FakeCore {
    async fn subscribe_outbound_providers(&self, _: Request<()>) -> Reply<BoxStream<core::OutboundProviderStatusUpdate>> {
        hold([core::OutboundProviderStatusUpdate { providers: self.0.providers.clone() }])
    }

    async fn get_capabilities(&self, _: Request<()>) -> Reply<core::ExtensionCapabilities> {
        Ok(Response::new(core::ExtensionCapabilities { capabilities: vec![core::ExtensionCapability { name: "dns_query".into(), version: 1 }] }))
    }

    async fn get_dns_query_log_status(&self, _: Request<()>) -> Reply<core::DnsQueryLogStatus> {
        Ok(Response::new(core::DnsQueryLogStatus { enabled: true, persistent: true, ..Default::default() }))
    }

    async fn query_dns_query_log(&self, _: Request<core::DnsQueryLogRequest>) -> Reply<core::DnsQueryLogPage> {
        Ok(Response::new(core::DnsQueryLogPage { entries: self.0.dns_queries.clone(), next: 0 }))
    }

    async fn subscribe_dns_query_log(&self, _: Request<core::DnsQueryLogRequest>) -> Reply<BoxStream<core::DnsQueryLogEntry>> {
        hold([])
    }

    async fn query_dns(&self, _: Request<core::DnsQueryRequest>) -> Reply<core::DnsQueryLogEntry> {
        Ok(Response::new(self.0.dns_queries[2].clone()))
    }
}

pub async fn serve(socket: &Path, state: HelperState, core: CoreState) {
    if let Some(api) = &state.status.api {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", api.port as u16)).await.expect("core API port");
        let core = Arc::new(core);
        let router = Server::builder()
            .add_service(StartedServiceServer::new(FakeCore(core.clone())))
            .add_service(ExtendedServiceServer::new(FakeCore(core)));
        tokio::spawn(router.serve_with_incoming(TcpListenerStream::new(listener)));
    }
    let incoming = UnixListenerStream::new(tokio::net::UnixListener::bind(socket).expect("helper socket"));
    tokio::spawn(Server::builder().add_service(HelperServer::new(FakeHelper(state))).serve_with_incoming(incoming));
}
