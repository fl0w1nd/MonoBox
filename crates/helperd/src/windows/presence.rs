//! Whether the owner is present: has a session in the `WTSActive` state, at the console or over
//! Remote Desktop. Switching to another user disconnects the owner's session and logging off ends
//! it; locking keeps it active. The SCM's session change controls say when to look again.

use std::io;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_NO_TOKEN, HANDLE};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFOW, WTSActive, WTSEnumerateSessionsW, WTSFreeMemory, WTSQueryUserToken,
};

/// Whether `user_sid` has an active session. Needs LocalSystem (`WTSQueryUserToken`). An error
/// reading any active session's user, unless another is the owner's, is an error.
pub fn has_active_session(user_sid: &str) -> io::Result<bool> {
    let mut sessions: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: the array is allocated by WTS and freed below.
    if unsafe { WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut sessions, &mut count) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: WTSEnumerateSessionsW returned `count` entries at `sessions`.
    let active: Vec<u32> = unsafe { std::slice::from_raw_parts(sessions, count as usize) }
        .iter()
        .filter(|session| session.State == WTSActive)
        .map(|session| session.SessionId)
        .collect();
    unsafe { WTSFreeMemory(sessions.cast()) };
    let mut failed = None;
    for id in active {
        match session_user(id) {
            Ok(Some(sid)) if sid.eq_ignore_ascii_case(user_sid) => return Ok(true),
            Ok(_) => {}
            Err(error) => failed = Some(error),
        }
    }
    failed.map_or(Ok(false), Err)
}

/// The user logged on to session `id`; `None` for sessions without one (a logon screen).
fn session_user(id: u32) -> io::Result<Option<String>> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the token handle is closed below.
    if unsafe { WTSQueryUserToken(id, &mut token) } == 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_NO_TOKEN as i32) { Ok(None) } else { Err(error) };
    }
    // SAFETY: WTSQueryUserToken returned a primary token, which allows TOKEN_QUERY.
    let sid = unsafe { helper_api::windows::token_user_sid(token) };
    unsafe { CloseHandle(token) };
    sid.map(Some)
}

/// Follows whether `user_sid` is present, reading again after every session change. Starts with
/// the current value; a failed read keeps the last one read, not present before any.
pub fn watch(user_sid: String, mut changes: tokio::sync::watch::Receiver<()>) -> tokio::sync::watch::Receiver<bool> {
    let read = move |last: bool| {
        has_active_session(&user_sid).unwrap_or_else(|error| {
            tracing::warn!(%error, last, "reading the owner's sessions, keeping the last value");
            last
        })
    };
    let (tx, rx) = tokio::sync::watch::channel(read(false));
    tokio::spawn(async move {
        while changes.changed().await.is_ok() {
            let user_session_active = read(*tx.borrow());
            tx.send_if_modified(|current| std::mem::replace(current, user_session_active) != user_session_active);
        }
    });
    rx
}
