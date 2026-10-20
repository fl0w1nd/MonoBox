//! The GUI ↔ helperd control plane (`proto/helper.proto`) and a client over its Unix socket.

use std::path::PathBuf;

use hyper_util::rt::TokioIo;
use tonic::transport::{Channel, Endpoint, Uri};

pub mod proto {
    tonic::include_proto!("gpuibox.helper.v1");
}

pub use proto::helper_client::HelperClient;

/// Where the installed helperd listens.
pub const SOCKET_PATH: &str = "/var/run/gpui-box/helperd.sock";

/// Connects to helperd. The URI is a placeholder; every connection goes to `socket`.
pub async fn connect(socket: impl Into<PathBuf>) -> Result<HelperClient<Channel>, tonic::transport::Error> {
    let socket = socket.into();
    let channel = Endpoint::from_static("http://helperd.invalid")
        .connect_with_connector(tower::service_fn(move |_: Uri| {
            let socket = socket.clone();
            async move { Ok::<_, std::io::Error>(TokioIo::new(tokio::net::UnixStream::connect(socket).await?)) }
        }))
        .await?;
    Ok(HelperClient::new(channel))
}
