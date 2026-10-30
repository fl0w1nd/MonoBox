pub mod core;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod pipe;
pub mod service;
#[cfg(unix)]
pub mod uds;
#[cfg(windows)]
pub mod windows;

/// Daily `helper.*.log` files in `dir`, seven kept, and panics logged before they unwind.
pub fn init_logging(dir: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("helper")
        .filename_suffix("log")
        .max_log_files(7)
        .build(dir)?;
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
