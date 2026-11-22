pub mod core;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod pipe;
pub mod service;
#[cfg(target_os = "macos")]
pub mod uds;
#[cfg(windows)]
pub mod windows;

/// Gives the supervisor whether the owner is present: the current value before returning, then
/// every change from a task of its own.
pub async fn watch_user_session_activity(core: lifecycle::supervisor::Handle, mut user_session_active: tokio::sync::watch::Receiver<bool>) {
    let now = *user_session_active.borrow_and_update();
    tracing::info!(user_session_active = now, "owner presence");
    let _ = core.set_user_session_active(now).await;
    tokio::spawn(async move {
        while user_session_active.changed().await.is_ok() {
            let now = *user_session_active.borrow_and_update();
            tracing::info!(user_session_active = now, "owner presence");
            if core.set_user_session_active(now).await.is_err() {
                return;
            }
        }
    });
}

/// Daily `helper.*.log` files in `dir`, seven kept, and panics logged before they unwind.
pub fn init_logging(dir: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let appender = logfile::Daily::new(dir, "helper")?;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(appender).init();
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!(%info, %backtrace, "panic");
        eprintln!("{info}\n{backtrace}");
    }));
    Ok(())
}

/// GetInfo on helperd's endpoint, retried for ten seconds.
pub fn ping(endpoint: &str) -> Result<helper_api::proto::Info, String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let mut last = String::new();
        for _ in 0..50 {
            match helper_api::connect(endpoint).await {
                Ok(mut client) => match client.get_info(helper_api::proto::Empty {}).await {
                    Ok(info) => return Ok(info.into_inner()),
                    Err(status) => last = status.to_string(),
                },
                Err(error) => last = error.to_string(),
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        Err(last)
    })
}
