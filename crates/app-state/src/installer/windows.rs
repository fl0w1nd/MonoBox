//! Windows: the files are in `helper\` next to `gpui-box.exe`; `gpui-box-helper.exe install` runs
//! elevated through the UAC prompt (`ShellExecuteExW` with the `runas` verb) and reports a failure
//! in `install.log` under the helper's logs.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use helper_api::windows::{Dirs, INSTALL_LOG};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use super::Error;

/// Why there is no [`super::Bundled`].
pub const NOT_SHIPPED: &str = "gpui-box.exe 所在目录没有 helper 目录";

pub const HELPER: &str = "gpui-box-helper.exe";
pub const CORE: &str = "sing-box.exe";
pub const FILES: &[&str] = &[HELPER, CORE];

/// `gpui-box.exe` -> `helper\` beside it.
pub fn shipped(exe: &Path) -> Option<PathBuf> {
    Some(exe.parent()?.join("helper"))
}

fn dirs() -> Option<Dirs> {
    Dirs::get().inspect_err(|error| tracing::warn!(%error, "reading the system folders")).ok()
}

/// Where the installed binaries are.
pub fn installed_bin() -> PathBuf {
    dirs().map(|d| d.bin).unwrap_or_default()
}

/// The core's working directory under helperd's state.
pub fn installed_core_dir() -> PathBuf {
    dirs().map(|d| d.core).unwrap_or_default()
}

/// The helper's and the core's logs.
pub fn installed_logs() -> PathBuf {
    dirs().map(|d| d.logs).unwrap_or_default()
}

/// The helper registers the service for this process's account.
pub fn install(dir: &Path, _prompt: &str) -> Result<String, Error> {
    let client_pid = std::process::id().to_string();
    run_elevated(&dir.join(HELPER), &["install", "--client-pid", &client_pid])
}

pub fn uninstall(dir: &Path, _prompt: &str) -> Result<String, Error> {
    run_elevated(&dir.join(HELPER), &["uninstall"])
}

pub fn restart(dir: &Path, _prompt: &str) -> Result<String, Error> {
    run_elevated(&dir.join(HELPER), &["restart"])
}

/// Runs `program` elevated, without a window, and waits for it. Returns the outcome it left in
/// `install.log`.
fn run_elevated(program: &Path, args: &[&str]) -> Result<String, Error> {
    let outcome = || {
        let text = std::fs::read_to_string(installed_logs().join(INSTALL_LOG)).unwrap_or_default();
        Some(text.trim().to_owned()).filter(|text| !text.is_empty())
    };
    match shell_execute_runas(program, &args.join(" ")) {
        Ok(0) => Ok(outcome().unwrap_or_default()),
        Ok(code) => Err(Error::Failed(outcome().unwrap_or_else(|| format!("{} exited with code {code}", program.display())))),
        Err(code) if code == ERROR_CANCELLED => Err(Error::Cancelled),
        Err(code) => Err(Error::Failed(format!("ShellExecuteExW failed: {}", std::io::Error::from_raw_os_error(code as i32)))),
    }
}

/// The exit code, or the error ShellExecuteExW failed with (`ERROR_CANCELLED` when the UAC prompt
/// was declined).
fn shell_execute_runas(program: &Path, parameters: &str) -> Result<u32, u32> {
    let wide = |s: &OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let (verb, file, parameters) = (wide("runas".as_ref()), wide(program.as_os_str()), wide(parameters.as_ref()));
    // SAFETY: the strings outlive the call; the process handle is waited on and closed once.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = parameters.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            return Err(GetLastError());
        }
        if info.hProcess.is_null() {
            return Err(GetLastError());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0;
        let ok = GetExitCodeProcess(info.hProcess, &mut code);
        let error = GetLastError();
        CloseHandle(info.hProcess);
        if ok == 0 { Err(error) } else { Ok(code) }
    }
}
