//! The service side of the SCM: status reports and the Stop, Shutdown and SessionChange controls.

use std::ffi::OsString;
use std::sync::OnceLock;
use std::time::Duration;

use helper_api::windows::SERVICE_NAME;
use windows_service::service::{ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

use super::Args;

/// Longer than the supervisor takes to stop a core.
const STOP_WAIT: Duration = Duration::from_secs(20);
const START_WAIT: Duration = Duration::from_secs(10);

static ARGS: OnceLock<Args> = OnceLock::new();

/// Hands the process to the SCM; returns once the service has stopped.
pub fn dispatch(args: Args) -> windows_service::Result<()> {
    let _ = ARGS.set(args);
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
}

define_windows_service!(ffi_service_main, service_main);

fn service_main(_: Vec<OsString>) {
    if let Err(error) = run_service() {
        tracing::error!(%error, "helperd failed");
    }
}

fn run_service() -> Result<(), Box<dyn std::error::Error>> {
    let args = ARGS.get().ok_or("no arguments")?;
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    let (session_tx, session_rx) = tokio::sync::watch::channel(());
    let recheck = session_tx.clone();
    let handle = service_control_handler::register(SERVICE_NAME, move |control| match control {
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop_tx.send(true);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::SessionChange(_) => {
            session_tx.send_replace(());
            ServiceControlHandlerResult::NoError
        }
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    handle.set_service_status(status(ServiceState::StartPending, ServiceControlAccept::empty(), START_WAIT, 0))?;
    let result = tokio::runtime::Runtime::new().map_err(Into::into).and_then(|runtime| {
        runtime.block_on(super::run(
            args,
            Some(session_rx),
            async {
                let _ = stop_rx.wait_for(|stop| *stop).await;
                let _ = handle.set_service_status(status(ServiceState::StopPending, ServiceControlAccept::empty(), STOP_WAIT, 0));
            },
            || {
                let accept = ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN | ServiceControlAccept::SESSION_CHANGE;
                let _ = handle.set_service_status(status(ServiceState::Running, accept, Duration::ZERO, 0));
                recheck.send_replace(());
            },
        ))
    });
    let code = u32::from(result.is_err());
    handle.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty(), Duration::ZERO, code))?;
    result
}

fn status(state: ServiceState, accept: ServiceControlAccept, wait: Duration, code: u32) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accept,
        exit_code: ServiceExitCode::Win32(code),
        checkpoint: u32::from(!wait.is_zero()),
        wait_hint: wait,
        process_id: None,
    }
}
