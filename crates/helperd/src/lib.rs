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

/// Serves until `shutdown` resolves. A listener that fails for good ends serving with its error,
/// also when the server takes the end of its incoming connections, which that failure causes, as a
/// clean stop.
pub async fn serve<E: Into<Box<dyn std::error::Error>>>(
    server: impl std::future::Future<Output = Result<(), E>>,
    mut listener_failed: tokio::sync::oneshot::Receiver<std::io::Error>,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<(), Box<dyn std::error::Error>> {
    let result = tokio::select! {
        biased;
        Ok(error) = &mut listener_failed => return Err(error.into()),
        result = server => result.map_err(Into::into),
        () = shutdown => return Ok(()),
    };
    match listener_failed.try_recv() {
        Ok(error) => Err(error.into()),
        Err(_) => result,
    }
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::sync::oneshot;

    use super::serve;

    fn failure() -> std::io::Error {
        std::io::Error::other("creating the next pipe instance")
    }

    #[tokio::test]
    async fn a_failed_listener_ends_serving_with_its_error() {
        // The failure is sent, then the server sees its connections end and stops cleanly.
        let (failed_tx, failed) = oneshot::channel();
        let (ended_tx, ended) = oneshot::channel::<()>();
        tokio::spawn(async move {
            failed_tx.send(failure()).unwrap();
            drop(ended_tx);
        });
        let server = async {
            let _ = ended.await;
            Ok::<(), std::io::Error>(())
        };
        let error = serve(server, failed, std::future::pending()).await.unwrap_err();
        assert_eq!(error.to_string(), "creating the next pipe instance");

        // Both ready in the same poll.
        let (failed_tx, failed) = oneshot::channel();
        failed_tx.send(failure()).unwrap();
        assert!(serve(async { Ok::<(), std::io::Error>(()) }, failed, std::future::pending()).await.is_err());

        // A failure sent once the server has returned, before it is checked.
        let (failed_tx, failed) = oneshot::channel();
        let server = async move {
            failed_tx.send(failure()).unwrap();
            Ok::<(), std::io::Error>(())
        };
        assert!(serve(server, failed, std::future::pending()).await.is_err());
    }

    #[tokio::test]
    async fn shutdown_and_server_results_pass_through() {
        let (_failed_tx, failed) = oneshot::channel();
        assert!(serve(std::future::pending::<Result<(), std::io::Error>>(), failed, async {}).await.is_ok());
        let (failed_tx, failed) = oneshot::channel();
        drop(failed_tx);
        assert!(serve(async { Ok::<(), std::io::Error>(()) }, failed, std::future::pending()).await.is_ok());
        let (_failed_tx, failed) = oneshot::channel();
        let error = serve(async { Err::<(), _>(failure()) }, failed, std::future::pending()).await.unwrap_err();
        assert_eq!(error.to_string(), "creating the next pipe instance");
        let (_failed_tx, failed) = oneshot::channel();
        let server = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok::<(), std::io::Error>(())
        };
        assert!(serve(server, failed, std::future::pending()).await.is_ok());
    }
}
