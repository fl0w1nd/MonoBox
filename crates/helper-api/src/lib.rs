//! The GUI ↔ helperd control plane (`proto/helper.proto`), a client over its local endpoint (a Unix
//! socket, a named pipe on Windows), and the overrides in proto form.

use std::path::{Path, PathBuf};

use hyper_util::rt::TokioIo;
use tonic::transport::{Channel, Endpoint, Uri};

pub mod proto {
    tonic::include_proto!("gpuibox.helper.v1");
}

#[cfg(target_os = "macos")]
pub mod macos;
mod overrides;
#[cfg(windows)]
pub mod windows;

pub use overrides::dns_mode;

pub use proto::helper_client::HelperClient;

/// Where the installed helperd listens.
#[cfg(unix)]
pub const ENDPOINT: &str = "/var/run/gpui-box/helper.sock";
#[cfg(windows)]
pub const ENDPOINT: &str = r"\\.\pipe\gpui-box-helper";

/// The core's working directory in helperd's state directory `state`.
pub fn core_dir(state: &Path) -> PathBuf {
    state.join("core")
}

/// The largest sing-box config the GUI saves and sends.
pub const MAX_CONFIG_BYTES: usize = 16 * 1024 * 1024;

/// The largest message helperd accepts: a config of [`MAX_CONFIG_BYTES`] and the rest of its
/// `ApplyRequest`.
pub const MAX_REQUEST_BYTES: usize = 2 * MAX_CONFIG_BYTES;

/// Whether `endpoint` exists, without connecting to it.
#[cfg(unix)]
pub fn endpoint_exists(endpoint: &Path) -> bool {
    endpoint.exists()
}

/// Whether the pipe `endpoint` exists, without connecting to it; a pipe whose instances are all
/// busy exists too.
#[cfg(windows)]
pub fn endpoint_exists(endpoint: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, GetLastError};
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    let name: Vec<u16> = endpoint.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call.
    unsafe { WaitNamedPipeW(name.as_ptr(), 1) != 0 || GetLastError() != ERROR_FILE_NOT_FOUND }
}

/// The build identity of an executable: the SHA-256 of its contents, in hex. helperd reports its own
/// as it started; the GUI talks only to the build it ships.
pub fn executable_sha256(executable: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(executable)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// Connects to helperd. The URI is a placeholder; the connection goes to `endpoint`. The client
/// keeps the one transport connection it opened, so every call reaches the same helperd process:
/// once that connection drops, calls fail instead of reconnecting to whatever listens next.
pub async fn connect(endpoint: impl Into<PathBuf>) -> Result<HelperClient<Channel>, tonic::transport::Error> {
    let endpoint = endpoint.into();
    let opened = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let channel = Endpoint::from_static("http://helperd.invalid")
        .connect_with_connector(tower::service_fn(move |_: Uri| {
            let endpoint = endpoint.clone();
            let first = !opened.swap(true, std::sync::atomic::Ordering::SeqCst);
            async move {
                if !first {
                    return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "helperd connection closed"));
                }
                open(&endpoint).await.map(TokioIo::new)
            }
        }))
        .await?;
    Ok(HelperClient::new(channel))
}

#[cfg(unix)]
async fn open(endpoint: &Path) -> std::io::Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(endpoint).await
}

/// A pipe instance; while every instance is taken (`ERROR_PIPE_BUSY`), tries again for a few
/// seconds. The pipe must be owned by SYSTEM, Administrators or this user.
#[cfg(windows)]
async fn open(endpoint: &Path) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
    let mut tries = 0;
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 50 => tries += 1,
            Ok(pipe) => return windows::check_pipe_owner(&pipe).map(|()| pipe),
            Err(e) => return Err(e),
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}
