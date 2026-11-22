//! helperd on Windows: the SCM service, a foreground run, and the elevated install commands.

use std::process::ExitCode;

use helper_api::windows::Dirs;
use helperd::windows::{Command, USAGE, acl, dispatch, install};

/// Elevated service commands write their outcome here, where the GUI reads a failure.
const INSTALL_LOG: &str = "install.log";

pub fn main() -> ExitCode {
    let dirs = match Dirs::get() {
        Ok(dirs) => dirs,
        Err(error) => {
            eprintln!("reading the system folders: {error}");
            return ExitCode::FAILURE;
        }
    };
    let command = match Command::parse(std::env::args_os().skip(1), &dirs) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match command {
        Command::Version => {
            println!("gpui-box-helper {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Command::Service(args) => {
            if let Err(error) = helperd::init_logging(&args.log_dir) {
                eprintln!("logging to {}: {error}", args.log_dir.display());
            }
            match dispatch(args) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    tracing::error!(%error, "service dispatcher");
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
            }
        }
        Command::Run(args) => {
            if let Err(error) = helperd::init_logging(&args.log_dir) {
                eprintln!("logging to {}: {error}", args.log_dir.display());
            }
            let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
            let shutdown = async {
                let _ = tokio::signal::ctrl_c().await;
            };
            match runtime.block_on(helperd::windows::run(&args, None, shutdown, || println!("listening on {}", args.pipe.display()))) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    tracing::error!(%error, "helperd failed");
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
            }
        }
        Command::Install { client_pid } => report(&dirs, install::install(client_pid)),
        Command::Uninstall { purge } => report(&dirs, install::uninstall(purge)),
        Command::Restart => report(&dirs, install::restart()),
        Command::CtrlBreak { pid } => match helperd::windows::ctrl_break(pid) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        },
        Command::Ping { pipe } => match helperd::ping(&pipe) {
            Ok(info) => {
                println!("helperd {} (pid {}) on {pipe}", info.version, info.pid);
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("no answer on {pipe}: {error}");
                ExitCode::FAILURE
            }
        },
    }
}

/// Prints the outcome and leaves it in `Logs\install.log`, replacing the last run's; a success
/// that removed the logs (uninstall --purge) leaves nothing.
fn report(dirs: &Dirs, result: Result<String, String>) -> ExitCode {
    let (text, code) = match &result {
        Ok(done) => (done, ExitCode::SUCCESS),
        Err(error) => (error, ExitCode::FAILURE),
    };
    if result.is_ok() { println!("{text}") } else { eprintln!("{text}") }
    if (result.is_err() || dirs.logs.is_dir()) && std::fs::create_dir_all(&dirs.logs).is_ok() {
        let _ = acl::protect(&dirs.logs, acl::LOGS);
        let _ = std::fs::write(dirs.logs.join(INSTALL_LOG), format!("{text}\n"));
    }
    code
}
