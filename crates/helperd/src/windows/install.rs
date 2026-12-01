//! `install`, `uninstall` and `restart`, run elevated from the files shipped beside the GUI.
//!
//! Install replaces whatever is installed: it stops and deletes the service, copies
//! `gpui-box-helper.exe` and `sing-box.exe` into `%ProgramFiles%\gpui-box\bin`, gives
//! `%ProgramData%\gpui-box` its DACLs, then registers the service for the account of the GUI
//! process that asked (the elevated account may be another administrator) and waits for its pipe.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use helper_api::windows::{Dirs, SERVICE_DISPLAY_NAME, SERVICE_NAME, process_sid};
use windows_service::service::{
    Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl, ServiceFailureActions, ServiceFailureResetPeriod,
    ServiceInfo, ServiceStartType, ServiceState, ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

use super::acl;

const HELPER: &str = "gpui-box-helper.exe";
const CORE: &str = "sing-box.exe";
const TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

const ERROR_SERVICE_ALREADY_RUNNING: i32 = 1056;
const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;
const ERROR_SERVICE_CANNOT_ACCEPT_CTRL: i32 = 1061;
const ERROR_SERVICE_NOT_ACTIVE: i32 = 1062;
const ERROR_SERVICE_MARKED_FOR_DELETE: i32 = 1072;

pub fn install(client_pid: u32) -> Result<String, String> {
    let user_sid = process_sid(client_pid).map_err(|e| format!("failed to read the account of process {client_pid}: {e}"))?;
    let dirs = Dirs::get().map_err(|e| format!("failed to read the system directories: {e}"))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let source = exe.parent().ok_or("gpui-box-helper.exe has no parent directory")?;
    if !source.join(CORE).is_file() {
        return Err(format!("{} does not exist", source.join(CORE).display()));
    }
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)
        .map_err(|e| format!("failed to open the service control manager: {}", winapi(&e)))?;
    remove_service(&manager)?;

    std::fs::create_dir_all(&dirs.bin).map_err(|e| format!("failed to create {}: {e}", dirs.bin.display()))?;
    for name in [HELPER, CORE] {
        publish(&source.join(name), &dirs.bin.join(name))?;
    }
    for (dir, sddl) in [(&dirs.data, acl::DATA), (&dirs.logs, acl::LOGS)] {
        std::fs::create_dir_all(dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
        acl::protect(dir, sddl).map_err(|e| format!("failed to set the DACL of {}: {e}", dir.display()))?;
    }

    let info = ServiceInfo {
        name: SERVICE_NAME.into(),
        display_name: SERVICE_DISPLAY_NAME.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: dirs.bin.join(HELPER),
        launch_arguments: ["service", "--user-sid", user_sid.as_str()].map(OsString::from).to_vec(),
        dependencies: Vec::new(),
        account_name: None,
        account_password: None,
    };
    let service = manager
        .create_service(&info, ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::CHANGE_CONFIG)
        .map_err(|e| format!("failed to create the service: {}", winapi(&e)))?;
    let _ = service.set_description("Runs the sing-box core for gpui-box");
    service.update_failure_actions(restart_on_failure()).map_err(|e| format!("failed to set the service recovery actions: {}", winapi(&e)))?;
    // Also when the service stops with an error, not only when its process dies.
    service
        .set_failure_actions_on_non_crash_failures(true)
        .map_err(|e| format!("failed to set the service recovery actions: {}", winapi(&e)))?;
    if let Err(error) = service.start::<&OsStr>(&[])
        && !has_code(&error, ERROR_SERVICE_ALREADY_RUNNING)
    {
        return Err(format!("failed to start the service: {}", winapi(&error)));
    }
    wait_running(&service)?;
    wait_listening()?;
    Ok(format!("{SERVICE_DISPLAY_NAME} installed in {} for {user_sid}", dirs.bin.display()))
}

/// Deletes the service and the binaries; the state and logs stay unless `purge`.
pub fn uninstall(purge: bool) -> Result<String, String> {
    let dirs = Dirs::get().map_err(|e| format!("failed to read the system directories: {e}"))?;
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("failed to open the service control manager: {}", winapi(&e)))?;
    remove_service(&manager)?;
    remove_dir(&dirs.bin)?;
    if let Some(parent) = dirs.bin.parent() {
        // `%ProgramFiles%\gpui-box`, once empty.
        let _ = std::fs::remove_dir(parent);
    }
    if purge {
        remove_dir(&dirs.data)?;
    }
    Ok(format!("{SERVICE_DISPLAY_NAME} uninstalled"))
}

/// Stops the installed service, starts it, and waits for its named pipe.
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

/// Copies through a staged file, so the target is the old or the new binary, never part of one.
fn publish(source: &Path, target: &Path) -> Result<(), String> {
    if same_file(source, target) {
        return Ok(());
    }
    let staged = target.with_extension("exe.new");
    std::fs::copy(source, &staged)
        .and_then(|_| std::fs::rename(&staged, target))
        .map_err(|e| format!("failed to copy {} to {}: {e}", source.display(), target.display()))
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

/// The SCM's counterpart of launchd's KeepAlive: restarted after a crash, a clean stop stays.
fn restart_on_failure() -> ServiceFailureActions {
    let restart = ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(5) };
    ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 60 * 60)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart.clone(), restart.clone(), restart]),
    }
}

/// Stops (the core stops with it) and deletes the service, if there is one, and waits until the
/// SCM has let go of it.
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
