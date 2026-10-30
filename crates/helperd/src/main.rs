//! helperd: the privileged lifecycle daemon.
//!
//! On macOS it runs as a root LaunchDaemon with KeepAlive. Owns the sing-box child and the system proxy,
//! and serves the GUI of one user (the owner given at install) on a Unix socket.
//!
//! Startup puts back any proxy and DNS settings an earlier helperd left behind; the core starts
//! only once the GUI opens a session. SIGTERM (launchctl bootout, the Background Items switch, shutdown) stops the core,
//! which restores both first, and exits; the plist's ExitTimeOut must exceed that budget.
//!
//! On Windows the binary exits with an error.

use std::process::ExitCode;

#[cfg(unix)]
#[path = "main_unix.rs"]
mod main_unix;

#[cfg(unix)]
fn main() -> ExitCode {
    main_unix::main()
}

#[cfg(windows)]
fn main() -> ExitCode {
    eprintln!("gpui-box-helper: not implemented on Windows");
    ExitCode::FAILURE
}
