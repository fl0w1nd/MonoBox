//! macOS platform pieces.

use std::ffi::{CStr, c_char, c_int};

pub mod console;
pub mod dns;
pub mod settings_store;

// system-configuration-sys does not provide these bindings.
#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCError() -> c_int;
    fn SCErrorString(status: c_int) -> *const c_char;
}

/// `kSCStatusNoKey`: no such key.
const SC_STATUS_NO_KEY: c_int = 1004;

/// The status of the last SystemConfiguration call that failed on this thread.
fn sc_status() -> c_int {
    // SAFETY: no arguments; reads thread-local state.
    unsafe { SCError() }
}

/// The last SystemConfiguration error, as "`what` failed: message (code)".
fn sc_error(what: &str) -> String {
    let code = sc_status();
    // SAFETY: SCErrorString returns a static C string for any status.
    let message = unsafe { CStr::from_ptr(SCErrorString(code)).to_string_lossy().into_owned() };
    format!("{what} failed: {message} ({code})")
}
