//! helperd: the privileged lifecycle daemon.
//!
//! On macOS it runs as a root LaunchDaemon with KeepAlive, owns the sing-box child, the system
//! proxy and the system DNS, and serves the GUI of one user (the owner given at install) on a Unix
//! socket. Startup puts back proxy settings an earlier helperd left behind; the core starts only
//! once the GUI opens a session. SIGTERM (launchctl bootout, the Background Items switch,
//! shutdown) stops the core, which restores both first, and exits; the plist's ExitTimeOut must
//! exceed that budget.
//!
//! On Windows it runs as an SCM service (LocalSystem) serving the GUI on a named pipe, and leaves
//! the system proxy to the GUI. The core manages its tun interface's DNS.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
#[path = "main_unix.rs"]
mod main_unix;
#[cfg(windows)]
#[path = "main_windows.rs"]
mod main_windows;

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    return main_unix::main();
    #[cfg(windows)]
    return main_windows::main();
}
