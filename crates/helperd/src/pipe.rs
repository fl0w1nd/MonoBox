//! The control plane's named pipe.
//!
//! Every instance carries a DACL that grants the installing user, SYSTEM and Administrators and
//! nobody else; remote clients are refused. The first instance must be new, so helperd never
//! serves on a pipe another process created first.

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::oneshot;
use tokio_stream::wrappers::ReceiverStream;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

/// Full access for `user_sid`, SYSTEM and Administrators; the DACL is protected from inheritance.
pub fn sddl(user_sid: &str) -> String {
    format!("D:P(A;;GA;;;{user_sid})(A;;GA;;;SY)(A;;GA;;;BA)")
}

/// A security descriptor built from SDDL, freed on drop.
struct Descriptor(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is immutable after creation and only read by CreateNamedPipeW.
unsafe impl Send for Descriptor {}
unsafe impl Sync for Descriptor {}

impl Descriptor {
    fn new(sddl: &str) -> io::Result<Self> {
        let wide: Vec<u16> = std::ffi::OsStr::new(sddl).encode_wide().chain([0]).collect();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated; the descriptor is LocalAlloc'd and freed on drop.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(wide.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut())
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }

    fn create(&self, name: &Path, first: bool) -> io::Result<NamedPipeServer> {
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        };
        let mut options = ServerOptions::new();
        options.first_pipe_instance(first).reject_remote_clients(true);
        // SAFETY: `attributes` and the descriptor it points to outlive the call.
        unsafe { options.create_with_security_attributes_raw(name, &mut attributes as *mut _ as *mut c_void) }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW, freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// Creates the pipe for `user_sid` and yields each connected instance; a new instance waits for
/// the next client after each. Fails if the pipe already exists. Once a new instance cannot be
/// created, its error is sent on the receiver returned with the stream, then the stream ends.
pub fn incoming(name: &Path, user_sid: &str) -> io::Result<(ReceiverStream<io::Result<Pipe>>, oneshot::Receiver<io::Error>)> {
    let descriptor = Arc::new(Descriptor::new(&sddl(user_sid))?);
    let mut server = descriptor.create(name, true)?;
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let (failed_tx, failed) = oneshot::channel();
    let name = name.to_owned();
    tokio::spawn(async move {
        loop {
            let connected = server.connect().await;
            let next = match descriptor.create(&name, false) {
                Ok(next) => next,
                Err(error) => {
                    tracing::error!(%error, "creating the next pipe instance");
                    let _ = failed_tx.send(error);
                    return;
                }
            };
            let server = std::mem::replace(&mut server, next);
            if tx.send(connected.map(|()| Pipe(server))).await.is_err() {
                return;
            }
        }
    });
    Ok((ReceiverStream::new(rx), failed))
}

/// A connected pipe instance, as tonic serves it.
pub struct Pipe(NamedPipeServer);

impl tonic::transport::server::Connected for Pipe {
    type ConnectInfo = ();
    fn connect_info(&self) {}
}

impl AsyncRead for Pipe {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Pipe {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dacl_names_only_the_owner_system_and_administrators() {
        let sddl = sddl("S-1-5-21-1-2-3-1001");
        assert_eq!(sddl, "D:P(A;;GA;;;S-1-5-21-1-2-3-1001)(A;;GA;;;SY)(A;;GA;;;BA)");
        assert!(!sddl.contains(";WD)") && !sddl.contains(";AU)") && !sddl.contains(";BU)"));
        Descriptor::new(&sddl).unwrap();
    }

    #[tokio::test]
    async fn a_second_server_on_the_same_name_fails() {
        let name = std::path::PathBuf::from(format!(r"\\.\pipe\gpui-box-test-first-{}", std::process::id()));
        let me = helper_api::windows::current_sid().unwrap();
        let _first = incoming(&name, &me).unwrap();
        assert!(incoming(&name, &me).is_err());
    }
}
