//! Client for the core's built-in API service (`daemon.StartedService`, sing-box ≥ 1.14):
//! native gRPC over h2c on 127.0.0.1, authenticated with `authorization: Bearer <secret>`.

use std::time::Duration;

use tonic::metadata::AsciiMetadataValue;
use tonic::service::Interceptor;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Channel, Endpoint};

pub mod proto {
    tonic::include_proto!("daemon");
}

use proto::started_service_client::StartedServiceClient;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("connect: {0}")]
    Connect(#[from] tonic::transport::Error),
    #[error("{}: {}", .0.code(), .0.message())]
    Status(#[from] tonic::Status),
    #[error("secret is not a valid header value")]
    Secret,
}

#[derive(Clone)]
pub struct Bearer(AsciiMetadataValue);

impl Interceptor for Bearer {
    fn call(&mut self, mut request: tonic::Request<()>) -> Result<tonic::Request<()>, tonic::Status> {
        request.metadata_mut().insert("authorization", self.0.clone());
        Ok(request)
    }
}

pub type Client = StartedServiceClient<InterceptedService<Channel, Bearer>>;

/// Connects to the core's API on `127.0.0.1:<port>`. Requests have no deadline, since the
/// subscriptions are streams that last as long as the core.
pub async fn connect(port: u16, secret: &str, connect_timeout: Duration) -> Result<Client, Error> {
    let endpoint = endpoint(port)?.connect_timeout(connect_timeout);
    client(endpoint, secret).await
}

/// Core version and API version, the readiness check helperd runs after spawning the core.
pub async fn version(port: u16, secret: &str, timeout: Duration) -> Result<proto::Version, Error> {
    let endpoint = endpoint(port)?.connect_timeout(timeout).timeout(timeout);
    let mut client = client(endpoint, secret).await?;
    Ok(client.get_version(()).await?.into_inner())
}

fn endpoint(port: u16) -> Result<Endpoint, Error> {
    Ok(Endpoint::from_shared(format!("http://127.0.0.1:{port}"))?)
}

async fn client(endpoint: Endpoint, secret: &str) -> Result<Client, Error> {
    let bearer = format!("Bearer {secret}").parse().map_err(|_| Error::Secret)?;
    Ok(StartedServiceClient::with_interceptor(endpoint.connect().await?, Bearer(bearer)))
}
