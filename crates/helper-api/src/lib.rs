use std::path::{Path, PathBuf};

use hyper_util::rt::TokioIo;
use tonic::transport::{Channel, Endpoint, Uri};

pub mod proto {
    tonic::include_proto!("monobox.helper.v1");
}

#[cfg(target_os = "macos")]
pub mod macos;
mod overrides;
#[cfg(windows)]
pub mod windows;

pub use proto::helper_client::HelperClient;

#[cfg(unix)]
pub const ENDPOINT: &str = "/var/run/monobox/helper.sock";
#[cfg(windows)]
pub const ENDPOINT: &str = r"\\.\pipe\monobox-helper";

pub fn core_dir(state: &Path) -> PathBuf {
    state.join("core")
}

pub fn core_log_dir(logs: &Path) -> PathBuf {
    logs.join("core")
}

pub const MAX_CONFIG_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_REQUEST_BYTES: usize = 2 * MAX_CONFIG_BYTES;

#[cfg(unix)]
pub fn endpoint_exists(endpoint: &Path) -> bool {
    endpoint.exists()
}

// WaitNamedPipeW reports ERROR_SEM_TIMEOUT when every pipe instance stays busy.
#[cfg(windows)]
pub fn endpoint_exists(endpoint: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, GetLastError};
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    let name: Vec<u16> = endpoint.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call.
    unsafe { WaitNamedPipeW(name.as_ptr(), 1) != 0 || GetLastError() != ERROR_FILE_NOT_FOUND }
}

pub fn executable_sha256(executable: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(executable)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

// Tonic can invoke the connector again after the transport drops.
pub async fn connect(endpoint: impl Into<PathBuf>) -> Result<HelperClient<Channel>, tonic::transport::Error> {
    let endpoint = endpoint.into();
    let attempted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let channel = Endpoint::from_static("http://helperd.invalid")
        .connect_with_connector(tower::service_fn(move |_: Uri| {
            let endpoint = endpoint.clone();
            let first = !attempted.swap(true, std::sync::atomic::Ordering::SeqCst);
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
