//! The control plane's macOS Unix socket.
//!
//! The socket is owned by the installing user with mode 0600, and every connection's peer UID is
//! checked as well (getpeereid), so only that user and root get through.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use tokio::net::UnixListener;
use tokio_stream::wrappers::UnixListenerStream;
use tokio_stream::{Stream, StreamExt};

/// Binds the socket for `owner` (mode 0600), replacing a stale one.
pub fn listen(path: &Path, owner: u32) -> io::Result<UnixListener> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    if unsafe { libc::geteuid() } == 0 {
        std::os::unix::fs::chown(path, Some(owner), None)?;
    }
    Ok(listener)
}

/// Connections from `owner` or root; others are closed right away.
pub fn incoming(listener: UnixListener, owner: u32) -> impl Stream<Item = io::Result<tokio::net::UnixStream>> {
    UnixListenerStream::new(listener).filter(move |conn| match conn {
        Ok(stream) => match stream.peer_cred() {
            Ok(cred) if cred.uid() == owner || cred.uid() == 0 => true,
            Ok(cred) => {
                tracing::warn!(uid = cred.uid(), pid = ?cred.pid(), "rejected connection from another user");
                false
            }
            Err(error) => {
                tracing::warn!(%error, "rejected connection without peer credentials");
                false
            }
        },
        Err(_) => true,
    })
}
