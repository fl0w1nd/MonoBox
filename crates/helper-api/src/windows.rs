//! Windows: where GPUI-Box Helper is installed, the account behind a process, and the check that
//! the pipe was created by helperd.

use std::ffi::{OsString, c_void};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT};
use windows_sys::Win32::Security::{GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles, SHGetKnownFolderPath};
use windows_sys::core::{GUID, PWSTR};

/// The SCM service.
pub const SERVICE_NAME: &str = "dev.gpuibox.helper";
pub const SERVICE_DISPLAY_NAME: &str = "GPUI-Box Helper";

/// LocalSystem, the account helperd runs as.
pub const SYSTEM_SID: &str = "S-1-5-18";
/// BUILTIN\Administrators.
pub const ADMINISTRATORS_SID: &str = "S-1-5-32-544";

/// The file in [`Dirs::logs`] where the elevated install, uninstall and restart commands leave
/// their outcome for the GUI.
pub const INSTALL_LOG: &str = "install.log";

/// The installed layout. The folders come from the system's known-folder registry rather than
/// the environment, which the user controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// `%ProgramFiles%\gpui-box\bin`: `gpui-box-helper.exe`, `sing-box.exe`.
    pub bin: PathBuf,
    /// `%ProgramData%\gpui-box`: SYSTEM and Administrators only.
    pub data: PathBuf,
    /// `<data>\state`: the switches, the event record.
    pub state: PathBuf,
    /// `<state>\core`: the core's working directory.
    pub core: PathBuf,
    /// `<data>\Logs`: readable by every user.
    pub logs: PathBuf,
}

impl Dirs {
    pub fn get() -> io::Result<Self> {
        let data = known_folder(&FOLDERID_ProgramData)?.join("gpui-box");
        let state = data.join("state");
        Ok(Dirs {
            bin: known_folder(&FOLDERID_ProgramFiles)?.join(r"gpui-box\bin"),
            core: crate::core_dir(&state),
            logs: data.join("Logs"),
            state,
            data,
        })
    }
}

fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    let mut path: PWSTR = std::ptr::null_mut();
    // SAFETY: `path` receives a CoTaskMemAlloc'd, NUL-terminated string, freed below.
    let result = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut path) };
    let folder = (result >= 0).then(|| unsafe { wide_to_os(path) });
    unsafe { CoTaskMemFree(path as *const c_void) };
    folder.map(PathBuf::from).ok_or_else(|| io::Error::from_raw_os_error(result))
}

/// The account (`S-1-5-21-…`) the process `pid` runs as.
pub fn process_sid(pid: u32) -> io::Result<String> {
    // SAFETY: the handle is checked and closed once.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let sid = token_sid(process);
    unsafe { CloseHandle(process) };
    sid
}

/// The account this process runs as.
pub fn current_sid() -> io::Result<String> {
    // SAFETY: the pseudo handle needs no closing.
    token_sid(unsafe { GetCurrentProcess() })
}

fn token_sid(process: HANDLE) -> io::Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: plain token query; the token handle is closed below.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the token was just opened with TOKEN_QUERY.
    let sid = unsafe { token_user_sid(token) };
    unsafe { CloseHandle(token) };
    sid
}

/// The user of an access token the caller holds (and closes).
///
/// # Safety
/// `token` is an open access token handle with `TOKEN_QUERY`.
pub unsafe fn token_user_sid(token: HANDLE) -> io::Result<String> {
    let mut buffer = vec![0u64; 64];
    let mut len = 0;
    let size = (buffer.len() * 8) as u32;
    // SAFETY: the buffer is 8-aligned and `size` bytes long; TOKEN_USER fits in 512 bytes.
    if unsafe { GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), size, &mut len) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetTokenInformation filled in a TOKEN_USER.
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    sid_string(user.User.Sid)
}

fn sid_string(sid: PSID) -> io::Result<String> {
    let mut text: PWSTR = std::ptr::null_mut();
    // SAFETY: `sid` is valid for the call; `text` is LocalAlloc'd and freed below.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let string = unsafe { wide_to_os(text) }.to_string_lossy().into_owned();
    unsafe { LocalFree(text.cast()) };
    Ok(string)
}

/// Refuses a pipe whose owner is not SYSTEM, Administrators or this user: another user may have
/// created it before helperd did.
pub(crate) fn check_pipe_owner(pipe: &impl AsRawHandle) -> io::Result<()> {
    let mut owner: PSID = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `owner` points into `descriptor`, which is LocalAlloc'd and freed below.
    let result = unsafe {
        GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    let owner = sid_string(owner);
    unsafe { LocalFree(descriptor) };
    let owner = owner?;
    if owner == SYSTEM_SID || owner == ADMINISTRATORS_SID || owner == current_sid()? {
        return Ok(());
    }
    Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("pipe owned by {owner}")))
}

/// # Safety
/// `text` is a valid NUL-terminated UTF-16 string.
unsafe fn wide_to_os(text: PWSTR) -> OsString {
    let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
    OsString::from_wide(unsafe { std::slice::from_raw_parts(text, len) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_runs_as_a_sid() {
        let sid = current_sid().unwrap();
        assert!(sid.starts_with("S-1-5-"), "{sid}");
        assert_eq!(process_sid(std::process::id()).unwrap(), sid);
    }

    #[test]
    fn dirs_are_under_the_known_folders() {
        let dirs = Dirs::get().unwrap();
        assert!(dirs.bin.ends_with(r"gpui-box\bin"));
        assert!(dirs.core.starts_with(&dirs.data));
        assert!(dirs.data.is_absolute());
    }
}
