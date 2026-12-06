use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use helper_api::windows::{Dirs, SERVICE_DISPLAY_NAME, SERVICE_NAME, process_sid};
use windows_service::service::{
    Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl, ServiceFailureActions, ServiceFailureResetPeriod,
    ServiceInfo, ServiceStartType, ServiceState, ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

use super::{acl, firewall};

const HELPER: &str = "monobox-helper.exe";
const CORE: &str = "sing-box.exe";
/// Loaded by the core at run time when shipped (`with_naive_outbound` through `with_purego`).
const CORE_LIBRARIES: &[&str] = &["libcronet.dll"];
const TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

const ERROR_SERVICE_ALREADY_RUNNING: i32 = 1056;
const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;
const ERROR_SERVICE_CANNOT_ACCEPT_CTRL: i32 = 1061;
const ERROR_SERVICE_NOT_ACTIVE: i32 = 1062;
const ERROR_SERVICE_MARKED_FOR_DELETE: i32 = 1072;

pub fn install(client_pid: u32) -> Result<String, String> {
    let dirs = Dirs::get().map_err(|e| format!("failed to read the system directories: {e}"))?;
    install_service(&dirs, client_pid, true)
}

fn install_service(dirs: &Dirs, client_pid: u32, replace_existing: bool) -> Result<String, String> {
    let user_sid = process_sid(client_pid).map_err(|e| format!("failed to read the account of process {client_pid}: {e}"))?;
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)
        .map_err(|e| format!("failed to open the service control manager: {}", winapi(&e)))?;
    let staged = Staged::copy(&source()?, &dirs.bin)?;
    create_data_dirs(dirs)?;

    if replace_existing {
        remove_service(&manager)?;
    }
    staged.commit()?;
    let service = manager
        .create_service(&service_info(dirs, &user_sid), ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::CHANGE_CONFIG)
        .map_err(|e| format!("failed to create the service: {}", winapi(&e)))?;
    configure(&service)?;
    start(&service)?;
    Ok(format!("{SERVICE_DISPLAY_NAME} installed in {} for {user_sid}{}", dirs.bin.display(), allow_core(dirs)))
}

pub fn upgrade(client_pid: Option<u32>) -> Result<String, String> {
    let dirs = Dirs::get().map_err(|e| format!("failed to read the system directories: {e}"))?;
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("failed to open the service control manager: {}", winapi(&e)))?;
    let access = ServiceAccess::QUERY_CONFIG | ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::START | ServiceAccess::CHANGE_CONFIG;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(service) => service,
        Err(e) if has_code(&e, ERROR_SERVICE_DOES_NOT_EXIST) => {
            return match client_pid {
                Some(pid) => install_service(&dirs, pid, false),
                None => Ok(format!("{SERVICE_DISPLAY_NAME} is not installed")),
            };
        }
        Err(e) => return Err(format!("failed to open the service: {}", winapi(&e))),
    };
    let config = service.query_config().map_err(|e| format!("failed to query the service configuration: {}", winapi(&e)))?;
    let command_line = config.executable_path.to_string_lossy();
    let user_sid = super::service_owner(&command_line, &dirs)
        .map_err(|e| format!("failed to read the owner from the service command line {command_line}: {e}"))?;
    let staged = Staged::copy(&source()?, &dirs.bin)?;
    create_data_dirs(&dirs)?;

    stop(&service)?;
    staged.commit()?;
    service
        .change_config(&service_info(&dirs, &user_sid))
        .map_err(|e| format!("failed to change the service configuration: {}", winapi(&e)))?;
    configure(&service)?;
    start(&service)?;
    Ok(format!("{SERVICE_DISPLAY_NAME} upgraded in {} for {user_sid}{}", dirs.bin.display(), allow_core(&dirs)))
}

pub fn uninstall(purge: bool) -> Result<String, String> {
    let dirs = Dirs::get().map_err(|e| format!("failed to read the system directories: {e}"))?;
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("failed to open the service control manager: {}", winapi(&e)))?;
    remove_service(&manager)?;
    // netsh fails the same way when no rule matches as on any other error. A rule left behind only
    // names a program that no longer exists.
    let _ = firewall::remove(&dirs.bin.join(CORE));
    remove_dir(&dirs.bin)?;
    if let Some(parent) = dirs.bin.parent() {
        // `%ProgramFiles%\monobox`, once empty.
        let _ = std::fs::remove_dir(parent);
    }
    if purge {
        remove_dir(&dirs.data)?;
    }
    Ok(format!("{SERVICE_DISPLAY_NAME} uninstalled"))
}

pub fn restart() -> Result<String, String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("failed to open the service control manager: {}", winapi(&e)))?;
    let service = manager
        .open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::START)
        .map_err(|e| format!("failed to open the service: {}", winapi(&e)))?;
    stop(&service)?;
    service.start::<&OsStr>(&[]).map_err(|e| format!("failed to start the service: {}", winapi(&e)))?;
    wait_running(&service)?;
    wait_listening()?;
    Ok(format!("{SERVICE_DISPLAY_NAME} restarted"))
}

/// Without the rule the core is unreachable from the LAN, but the helper works, so a failure is
/// reported rather than failing the installation.
fn allow_core(dirs: &Dirs) -> String {
    match firewall::allow(&dirs.bin.join(CORE)) {
        Ok(()) => String::new(),
        Err(e) => format!("; firewall rule not added: {e}"),
    }
}

fn source() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let source = exe.parent().ok_or("monobox-helper.exe has no parent directory")?;
    if !source.join(CORE).is_file() {
        return Err(format!("{} does not exist", source.join(CORE).display()));
    }
    Ok(source.to_owned())
}

/// The helper, the core and the core's libraries copied beside the installed ones, so that a
/// failed copy leaves the installed helper running. The copies are removed unless committed.
struct Staged {
    renames: Vec<(PathBuf, PathBuf)>,
    removals: Vec<PathBuf>,
}

impl Staged {
    /// A library not shipped is removed on commit.
    fn copy(source: &Path, bin: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(bin).map_err(|e| format!("failed to create {}: {e}", bin.display()))?;
        let mut staged = Staged { renames: Vec::new(), removals: Vec::new() };
        for name in [HELPER, CORE].iter().chain(CORE_LIBRARIES) {
            let (from, to) = (source.join(name), bin.join(name));
            if CORE_LIBRARIES.contains(name) && !from.is_file() {
                staged.removals.push(to);
            } else if !same_file(&from, &to) {
                let mut copy = to.as_os_str().to_owned();
                copy.push(".new");
                let copy = PathBuf::from(copy);
                std::fs::copy(&from, &copy)
                    .and_then(|_| writable(&copy))
                    .map_err(|e| format!("failed to copy {} to {}: {e}", from.display(), copy.display()))?;
                staged.renames.push((copy, to));
            }
        }
        Ok(staged)
    }

    fn commit(mut self) -> Result<(), String> {
        while let Some((copy, target)) = self.renames.last() {
            std::fs::rename(copy, target).map_err(|e| format!("failed to replace {}: {e}", target.display()))?;
            self.renames.pop();
        }
        for target in &self.removals {
            if let Err(e) = std::fs::remove_file(target)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(format!("failed to remove {}: {e}", target.display()));
            }
        }
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        for (copy, _) in &self.renames {
            let _ = std::fs::remove_file(copy);
        }
    }
}

/// CopyFileEx keeps the source's read-only attribute, and a read-only file cannot be replaced by
/// the next upgrade.
#[allow(clippy::permissions_set_readonly_false)] // Windows: clears only FILE_ATTRIBUTE_READONLY.
fn writable(path: &Path) -> std::io::Result<()> {
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions)
}

fn create_data_dirs(dirs: &Dirs) -> Result<(), String> {
    for (dir, sddl) in [(&dirs.data, acl::DATA), (&dirs.logs, acl::LOGS)] {
        std::fs::create_dir_all(dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
        acl::protect(dir, sddl).map_err(|e| format!("failed to set the DACL of {}: {e}", dir.display()))?;
    }
    Ok(())
}

fn service_info(dirs: &Dirs, user_sid: &str) -> ServiceInfo {
    ServiceInfo {
        name: SERVICE_NAME.into(),
        display_name: SERVICE_DISPLAY_NAME.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: dirs.bin.join(HELPER),
        launch_arguments: ["service", "--user-sid", user_sid].map(OsString::from).to_vec(),
        dependencies: Vec::new(),
        account_name: None,
        account_password: None,
    }
}

fn configure(service: &Service) -> Result<(), String> {
    let _ = service.set_description("Runs the sing-box core for MonoBox");
    service.update_failure_actions(restart_on_failure()).map_err(|e| format!("failed to set the service recovery actions: {}", winapi(&e)))?;
    // Also when the service stops with an error, not only when its process dies.
    service
        .set_failure_actions_on_non_crash_failures(true)
        .map_err(|e| format!("failed to set the service recovery actions: {}", winapi(&e)))
}

fn start(service: &Service) -> Result<(), String> {
    if let Err(error) = service.start::<&OsStr>(&[])
        && !has_code(&error, ERROR_SERVICE_ALREADY_RUNNING)
    {
        return Err(format!("failed to start the service: {}", winapi(&error)));
    }
    wait_running(service)?;
    wait_listening()
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

fn remove_dir(dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("failed to remove {}: {e}", dir.display())),
        _ => Ok(()),
    }
}

fn restart_on_failure() -> ServiceFailureActions {
    let restart = ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(5) };
    ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 60 * 60)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart.clone(), restart.clone(), restart]),
    }
}

fn remove_service(manager: &ServiceManager) -> Result<(), String> {
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(service) => service,
        Err(e) if has_code(&e, ERROR_SERVICE_DOES_NOT_EXIST) => return Ok(()),
        Err(e) if has_code(&e, ERROR_SERVICE_MARKED_FOR_DELETE) => return wait_deleted(manager),
        Err(e) => return Err(format!("failed to open the service: {}", winapi(&e))),
    };
    stop(&service)?;
    if let Err(e) = service.delete()
        && !has_code(&e, ERROR_SERVICE_MARKED_FOR_DELETE)
    {
        return Err(format!("failed to delete the service: {}", winapi(&e)));
    }
    drop(service);
    wait_deleted(manager)
}

fn stop(service: &Service) -> Result<(), String> {
    let start = Instant::now();
    loop {
        let state = service.query_status().map_err(|e| format!("failed to query the service: {}", winapi(&e)))?.current_state;
        if state == ServiceState::Stopped {
            return Ok(());
        }
        if state != ServiceState::StopPending
            && let Err(e) = service.stop()
        {
            if has_code(&e, ERROR_SERVICE_NOT_ACTIVE) {
                return Ok(());
            }
            if !has_code(&e, ERROR_SERVICE_CANNOT_ACCEPT_CTRL) {
                return Err(format!("failed to stop the service: {}", winapi(&e)));
            }
        }
        if start.elapsed() > TIMEOUT {
            return Err(format!("the service did not stop: {state:?}"));
        }
        sleep(POLL);
    }
}

fn wait_deleted(manager: &ServiceManager) -> Result<(), String> {
    let start = Instant::now();
    loop {
        match manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
            Err(e) if has_code(&e, ERROR_SERVICE_DOES_NOT_EXIST) => return Ok(()),
            Err(e) if !has_code(&e, ERROR_SERVICE_MARKED_FOR_DELETE) => return Err(format!("failed to query the service: {}", winapi(&e))),
            _ => {}
        }
        if start.elapsed() > TIMEOUT {
            return Err("the service was not deleted".into());
        }
        sleep(POLL);
    }
}

fn wait_running(service: &Service) -> Result<(), String> {
    let start = Instant::now();
    loop {
        match service.query_status().map_err(|e| format!("failed to query the service: {}", winapi(&e)))?.current_state {
            ServiceState::Running => return Ok(()),
            ServiceState::Stopped => return Err("the service stopped after starting".into()),
            state if start.elapsed() > TIMEOUT => return Err(format!("the service did not start: {state:?}")),
            _ => sleep(POLL),
        }
    }
}

fn wait_listening() -> Result<(), String> {
    let start = Instant::now();
    while !helper_api::endpoint_exists(helper_api::ENDPOINT.as_ref()) {
        if start.elapsed() > TIMEOUT {
            return Err(format!("{} does not exist", helper_api::ENDPOINT));
        }
        sleep(POLL);
    }
    Ok(())
}

fn has_code(error: &windows_service::Error, code: i32) -> bool {
    matches!(error, windows_service::Error::Winapi(e) if e.raw_os_error() == Some(code))
}

/// The OS error behind a windows-service error, which its own message leaves out.
fn winapi(error: &windows_service::Error) -> String {
    match error {
        windows_service::Error::Winapi(e) => e.to_string(),
        other => other.to_string(),
    }
}
