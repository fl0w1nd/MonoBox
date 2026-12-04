use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::null;

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{CREATE_SUSPENDED, CreateProcessW, PROCESS_INFORMATION, ResumeThread, STARTUPINFOW, TerminateProcess};

use super::{Method, Unreplaceable};
use crate::Error;

/// The installer's uninstall entry; its AppId is in `scripts/windows/installer.iss`.
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{EBF70D41-4551-440D-A382-2EE55D061EE2}_is1";

pub(super) fn method() -> Method {
    let exe = std::env::current_exe().ok();
    let location = crate::registry::read_machine_string(UNINSTALL_KEY, "InstallLocation").unwrap_or_else(|error| {
        tracing::warn!(%error, "reading the install location failed");
        None
    });
    match exe.as_deref().and_then(Path::parent) {
        Some(dir) if location.as_deref().is_some_and(|location| same_dir(Path::new(location), dir)) => Method::Installer,
        _ => Method::Save(Unreplaceable::Portable),
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
        _ => false,
    }
}

const INSTALLER_ARGUMENTS: &str = "/SILENT /SUPPRESSMSGBOXES /NORESTART /LAUNCH";

/// The installer as this process's user, created suspended: quitting cannot be undone, so it is
/// created before and resumed after. Once resumed it asks for elevation itself, waits for the GUI
/// to exit, installs silently and then starts the new GUI as that user. Dropped before
/// [`Installer::resume`], it is terminated; if this process ends first, its job ends it.
pub struct Installer {
    path: PathBuf,
    process: OwnedHandle,
    thread: OwnedHandle,
    job: OwnedHandle,
    resumed: bool,
}

impl Installer {
    pub fn create(installer: &Path) -> Result<Self, Error> {
        Self::suspended(installer, INSTALLER_ARGUMENTS)
    }

    fn suspended(path: &Path, arguments: &str) -> Result<Self, Error> {
        let application: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // Windows paths cannot contain `"`, so quoting the path needs no escaping.
        let mut line = OsString::from("\"");
        line.push(path);
        line.push("\" ");
        line.push(arguments);
        let mut line: Vec<u16> = line.encode_wide().chain([0]).collect();
        let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: both strings are NUL-terminated and outlive the call, and the command line is
        // writable, as CreateProcessW requires.
        let created = unsafe {
            CreateProcessW(application.as_ptr(), line.as_mut_ptr(), null(), null(), 0, CREATE_SUSPENDED, null(), null(), &startup, &mut info)
        };
        if created == 0 {
            return Err(Error::io(path, &io::Error::last_os_error()));
        }
        // SAFETY: CreateProcessW succeeded, so both handles are open and nothing else owns them.
        let (process, thread) = unsafe { (OwnedHandle::from_raw_handle(info.hProcess), OwnedHandle::from_raw_handle(info.hThread)) };
        // SAFETY: CreateJobObjectW takes no pointers here; a non-null result is a handle we own.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            // SAFETY: the process handle is open.
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
            return Err(Error::io(path, &io::Error::last_os_error()));
        }
        // SAFETY: the handle came from CreateJobObjectW above.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let installer = Self { path: path.to_owned(), process, thread, job, resumed: false };
        installer.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        // SAFETY: both handles are open.
        if unsafe { AssignProcessToJobObject(installer.job.as_raw_handle(), installer.process.as_raw_handle()) } == 0 {
            return Err(Error::io(path, &io::Error::last_os_error()));
        }
        Ok(installer)
    }

    fn limit(&self, flags: JOB_OBJECT_LIMIT) -> Result<(), Error> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: the job handle is open and `limits` is the structure the class names.
        let set = unsafe {
            SetInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set == 0 {
            return Err(Error::io(&self.path, &io::Error::last_os_error()));
        }
        Ok(())
    }

    /// The installer and the processes it starts stay in the job, which no longer ends them.
    pub fn resume(mut self) -> Result<(), Error> {
        self.limit(0)?;
        // SAFETY: the thread handle stays open for the life of self.
        if unsafe { ResumeThread(self.thread.as_raw_handle()) } == u32::MAX {
            return Err(Error::io(&self.path, &io::Error::last_os_error()));
        }
        self.resumed = true;
        Ok(())
    }
}

impl Drop for Installer {
    fn drop(&mut self) {
        // SAFETY: the process handle stays open for the life of self.
        if !self.resumed && unsafe { TerminateProcess(self.process.as_raw_handle(), 1) } == 0 {
            tracing::warn!(path = %self.path.display(), error = %io::Error::last_os_error(), "terminating the suspended installer failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};

    use super::*;

    fn exit_code(process: &OwnedHandle) -> u32 {
        let mut code = 0;
        // SAFETY: the handle is open for the duration of both calls.
        unsafe {
            assert_eq!(WaitForSingleObject(process.as_raw_handle(), 30_000), WAIT_OBJECT_0);
            assert_ne!(GetExitCodeProcess(process.as_raw_handle(), &mut code), 0);
        }
        code
    }

    fn cmd_in(dir: &Path) -> PathBuf {
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap().join(r"System32\cmd.exe");
        let copy = dir.join("cmd.exe");
        std::fs::copy(system, &copy).unwrap();
        copy
    }

    #[test]
    fn a_resumed_installer_runs_from_a_path_with_spaces_and_gets_its_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let odd = dir.path().join("a b & c");
        std::fs::create_dir(&odd).unwrap();
        let installer = Installer::suspended(&cmd_in(&odd), "/d /c exit 7").unwrap();
        let process = installer.process.try_clone().unwrap();
        installer.resume().unwrap();
        assert_eq!(exit_code(&process), 7);
    }

    #[test]
    fn an_installer_dropped_before_resuming_never_runs() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let installer = Installer::suspended(&cmd_in(dir.path()), &format!("/d /c echo ran> \"{}\"", marker.display())).unwrap();
        let process = installer.process.try_clone().unwrap();
        drop(installer);
        assert_eq!(exit_code(&process), 1, "terminated");
        assert!(!marker.exists());
    }

    const CRASH_OUT: &str = "GPUI_BOX_TEST_INSTALLER_CRASH_OUT";

    /// The process that creates an installer and dies without dropping it, for the test below.
    #[test]
    fn creates_an_installer_and_exits_abruptly() {
        let Some(out) = std::env::var_os(CRASH_OUT) else { return };
        let out = PathBuf::from(out);
        let installer = Installer::suspended(&cmd_in(out.parent().unwrap()), "/d /c exit 7").unwrap();
        // SAFETY: GetProcessId only reads the handle.
        let pid = unsafe { windows_sys::Win32::System::Threading::GetProcessId(installer.process.as_raw_handle()) };
        std::fs::write(&out, pid.to_string()).unwrap();
        std::process::exit(0);
    }

    #[test]
    fn an_installer_ends_when_the_app_dies_before_resuming_it() {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("pid");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "updater::install::windows::tests::creates_an_installer_and_exits_abruptly", "--nocapture"])
            .env(CRASH_OUT, &out)
            .status()
            .unwrap();
        assert!(status.success());
        let pid: u32 = std::fs::read_to_string(&out).unwrap().parse().unwrap();
        // SAFETY: a plain OpenProcess; a null result means the process is already gone.
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
        if process.is_null() {
            return;
        }
        // SAFETY: the handle came from OpenProcess above.
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        // SAFETY: the handle is open for both calls.
        let ended = unsafe { WaitForSingleObject(process.as_raw_handle(), 10_000) } == WAIT_OBJECT_0;
        if !ended {
            // SAFETY: the handle is open; ends what the failed test left.
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        }
        assert!(ended, "the suspended installer outlived the app");
    }

    #[test]
    fn a_missing_installer_is_reported_with_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("setup.exe");
        let error = Installer::create(&missing).err().unwrap();
        assert!(error.to_string().contains(&missing.display().to_string()), "{error}");
    }

    #[test]
    fn the_install_location_matches_the_executable_folder_in_any_form() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("gpui-box");
        std::fs::create_dir(&app).unwrap();
        let text = app.display().to_string();
        assert!(same_dir(Path::new(&format!("{text}\\")), &app), "trailing separator");
        assert!(same_dir(Path::new(&text.to_uppercase()), &app), "case");
        assert!(same_dir(&dir.path().join("gpui-box\\..\\gpui-box"), &app), "dot-dot");
        assert!(!same_dir(dir.path(), &app));
        assert!(!same_dir(&dir.path().join("missing"), &app));
    }
}
