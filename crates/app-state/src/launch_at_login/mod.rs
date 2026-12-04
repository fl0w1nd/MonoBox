use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(windows)]
pub use windows::ARGUMENT;

static SANDBOX: AtomicBool = AtomicBool::new(false);

/// On macOS this reads the Apple event being handled, so it answers only while the application
/// finishes launching.
pub fn launched_at_login() -> bool {
    platform::launched_at_login()
}

pub fn enabled() -> io::Result<bool> {
    if crate::paths::sandboxed() {
        return Ok(SANDBOX.load(Ordering::Relaxed));
    }
    platform::enabled()
}

pub fn set(on: bool) -> io::Result<()> {
    if crate::paths::sandboxed() {
        SANDBOX.store(on, Ordering::Relaxed);
        return Ok(());
    }
    platform::set(on)
}

/// Windows: see `windows::repair`. Nothing in the sandbox.
#[cfg(windows)]
pub fn repair() -> io::Result<bool> {
    if crate::paths::sandboxed() {
        return Ok(false);
    }
    platform::repair()
}
