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
    let user_sid = process_sid(client_pid).map_err(|e| format!("读取进程 {client_pid} 的账户失败：{e}"))?;
    let dirs = Dirs::get().map_err(|e| format!("读取系统目录失败：{e}"))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let source = exe.parent().ok_or("gpui-box-helper.exe 没有所在目录")?;
    if !source.join(CORE).is_file() {
        return Err(format!("{} 不存在", source.join(CORE).display()));
    }
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)
        .map_err(|e| format!("打开服务管理器失败：{}", winapi(&e)))?;
    remove_service(&manager)?;

    std::fs::create_dir_all(&dirs.bin).map_err(|e| format!("创建 {} 失败：{e}", dirs.bin.display()))?;
    for name in [HELPER, CORE] {
        publish(&source.join(name), &dirs.bin.join(name))?;
    }
    for (dir, sddl) in [(&dirs.data, acl::DATA), (&dirs.logs, acl::LOGS)] {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
        acl::protect(dir, sddl).map_err(|e| format!("设置 {} 的权限失败：{e}", dir.display()))?;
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
        .map_err(|e| format!("创建服务失败：{}", winapi(&e)))?;
    let _ = service.set_description("gpui-box 的特权服务：运行 sing-box 核心");
    service.update_failure_actions(restart_on_failure()).map_err(|e| format!("设置服务恢复失败：{}", winapi(&e)))?;
    if let Err(error) = service.start::<&OsStr>(&[])
        && !has_code(&error, ERROR_SERVICE_ALREADY_RUNNING)
    {
        return Err(format!("启动服务失败：{}", winapi(&error)));
    }
    wait_running(&service)?;
    wait_listening()?;
    Ok(format!("{SERVICE_DISPLAY_NAME} 已安装：{}，所有者 {owner}", dirs.bin.display(), owner = user_sid))
}

/// Deletes the service and the binaries; the state and logs stay unless `purge`.
pub fn uninstall(purge: bool) -> Result<String, String> {
    let dirs = Dirs::get().map_err(|e| format!("读取系统目录失败：{e}"))?;
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("打开服务管理器失败：{}", winapi(&e)))?;
    remove_service(&manager)?;
    remove_dir(&dirs.bin)?;
    if let Some(parent) = dirs.bin.parent() {
        // `%ProgramFiles%\gpui-box`, once empty.
        let _ = std::fs::remove_dir(parent);
    }
    if purge {
        remove_dir(&dirs.data)?;
    }
    Ok(format!("{SERVICE_DISPLAY_NAME} 已卸载"))
}

/// Stops the installed service, starts it, and waits for its named pipe.
pub fn restart() -> Result<String, String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("打开服务管理器失败：{}", winapi(&e)))?;
    let service = manager
        .open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::START)
        .map_err(|e| format!("打开服务失败：{}", winapi(&e)))?;
    stop(&service)?;
    service.start::<&OsStr>(&[]).map_err(|e| format!("启动服务失败：{}", winapi(&e)))?;
    wait_running(&service)?;
    wait_listening()?;
    Ok(format!("{SERVICE_DISPLAY_NAME} 已重启"))
}

/// Copies through a staged file, so the target is the old or the new binary, never part of one.
fn publish(source: &Path, target: &Path) -> Result<(), String> {
    if same_file(source, target) {
        return Ok(());
    }
    let staged = target.with_extension("exe.new");
    std::fs::copy(source, &staged)
        .and_then(|_| std::fs::rename(&staged, target))
        .map_err(|e| format!("复制 {} 到 {} 失败：{e}", source.display(), target.display()))
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

fn remove_dir(dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("删除 {} 失败：{e}", dir.display())),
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
        Err(e) => return Err(format!("打开服务失败：{}", winapi(&e))),
    };
    stop(&service)?;
    if let Err(e) = service.delete()
        && !has_code(&e, ERROR_SERVICE_MARKED_FOR_DELETE)
    {
        return Err(format!("删除服务失败：{}", winapi(&e)));
    }
    drop(service);
    wait_deleted(manager)
}

fn stop(service: &Service) -> Result<(), String> {
    let start = Instant::now();
    loop {
        let state = service.query_status().map_err(|e| format!("查询服务失败：{}", winapi(&e)))?.current_state;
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
                return Err(format!("停止服务失败：{}", winapi(&e)));
            }
        }
        if start.elapsed() > TIMEOUT {
            return Err(format!("服务未停止：{state:?}"));
        }
        sleep(POLL);
    }
}

fn wait_deleted(manager: &ServiceManager) -> Result<(), String> {
    let start = Instant::now();
    loop {
        match manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
            Err(e) if has_code(&e, ERROR_SERVICE_DOES_NOT_EXIST) => return Ok(()),
            Err(e) if !has_code(&e, ERROR_SERVICE_MARKED_FOR_DELETE) => return Err(format!("查询服务失败：{}", winapi(&e))),
            _ => {}
        }
        if start.elapsed() > TIMEOUT {
            return Err("服务未删除".into());
        }
        sleep(POLL);
    }
}

fn wait_running(service: &Service) -> Result<(), String> {
    let start = Instant::now();
    loop {
        match service.query_status().map_err(|e| format!("查询服务失败：{}", winapi(&e)))?.current_state {
            ServiceState::Running => return Ok(()),
            ServiceState::Stopped => return Err("服务启动后停止".into()),
            state if start.elapsed() > TIMEOUT => return Err(format!("服务未启动：{state:?}")),
            _ => sleep(POLL),
        }
    }
}

fn wait_listening() -> Result<(), String> {
    let start = Instant::now();
    while !helper_api::endpoint_exists(helper_api::ENDPOINT.as_ref()) {
        if start.elapsed() > TIMEOUT {
            return Err(format!("{} 不存在", helper_api::ENDPOINT));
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
