//! helperd: the privileged lifecycle daemon.
//!
//! Runs as a root LaunchDaemon with KeepAlive. Owns the sing-box child and the system proxy,
//! and serves the GUI of one user (the owner given at install) on a Unix socket.
//!
//! Startup puts back any proxy and DNS settings an earlier helperd left behind before resuming
//! the core. SIGTERM (launchctl bootout, the Background Items switch, shutdown) stops the core,
//! which restores both first, and exits; the plist's ExitTimeOut must exceed that budget.

use std::path::PathBuf;
use std::process::ExitCode;

use helperd::core::SingBox;
use helperd::service::{HelperServer, HelperService, incoming, listen};
use lifecycle::dns::Dns;
use lifecycle::proxy::Proxies;
use lifecycle::service_settings::Controller;
use lifecycle::state_file::JsonFile;
use lifecycle::supervisor::{Policy, Supervisor};
use lifecycle::system_setting::SystemSetting;
use tokio::signal::unix::{SignalKind, signal};

const USAGE: &str = "usage: gpui-box-helper --owner-uid <uid> [--socket <path>] [--state-dir <dir>] [--log-dir <dir>] [--core <path>]
       gpui-box-helper ping [<socket>]
       gpui-box-helper restore [<state-dir>]";

const STATE_DIR: &str = "/Library/Application Support/gpui-box/state";

struct Args {
    owner_uid: u32,
    socket: PathBuf,
    state_dir: PathBuf,
    log_dir: PathBuf,
    core: PathBuf,
}

impl Args {
    fn parse() -> Result<Self, String> {
        let mut args = Args {
            owner_uid: u32::MAX,
            socket: helper_api::SOCKET_PATH.into(),
            state_dir: STATE_DIR.into(),
            log_dir: "/Library/Logs/gpui-box".into(),
            core: "/Library/Application Support/gpui-box/bin/sing-box".into(),
        };
        let mut iter = std::env::args().skip(1);
        while let Some(flag) = iter.next() {
            if flag == "--version" {
                println!("gpui-box-helper {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            let value = iter.next().ok_or(format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--owner-uid" => args.owner_uid = value.parse().map_err(|_| format!("bad uid {value}"))?,
                "--socket" => args.socket = value.into(),
                "--state-dir" => args.state_dir = value.into(),
                "--log-dir" => args.log_dir = value.into(),
                "--core" => args.core = value.into(),
                _ => return Err(format!("unknown argument {flag}")),
            }
        }
        if args.owner_uid == u32::MAX {
            return Err("--owner-uid is required".into());
        }
        Ok(args)
    }
}

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("ping") => return ping(),
        Some("restore") => return restore(),
        _ => {}
    }
    let args = match Args::parse() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    // SAFETY: plain umask(2); files that hold secrets set 0600 themselves.
    unsafe { libc::umask(0o022) };
    if let Err(error) = init_logging(&args.log_dir) {
        eprintln!("logging to {}: {error}", args.log_dir.display());
    }
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!(%info, %backtrace, "panic");
        eprintln!("{info}\n{backtrace}");
    }));

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    match runtime.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "helperd failed");
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Handshake for the install script: GetInfo on the socket, retried for a few seconds.
fn ping() -> ExitCode {
    let socket = std::env::args().nth(2).unwrap_or_else(|| helper_api::SOCKET_PATH.into());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let result = runtime.block_on(async {
        let mut last = String::new();
        for _ in 0..50 {
            match helper_api::connect(socket.clone()).await {
                Ok(mut client) => match client.get_info(helper_api::proto::Empty {}).await {
                    Ok(info) => return Ok(info.into_inner()),
                    Err(status) => last = status.to_string(),
                },
                Err(error) => last = error.to_string(),
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        Err(last)
    });
    match result {
        Ok(info) => {
            println!("helperd {} (pid {}) on {socket}", info.version, info.pid);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("no answer on {socket}: {error}");
            ExitCode::FAILURE
        }
    }
}

/// For the uninstall script, with helperd stopped: puts back the proxy and DNS settings the
/// journals in the state directory record. Fails while either journal is left.
fn restore() -> ExitCode {
    let dir = PathBuf::from(std::env::args().nth(2).unwrap_or_else(|| STATE_DIR.into()));
    let mut left = false;
    let results = [
        ("proxy", "proxy-journal.json", Controller::<Proxies, _, _>::new(settings_store(), JsonFile::new(dir.join("proxy-journal.json"))).restore()),
        ("dns", "dns-journal.json", Controller::<Dns, _, _>::new(settings_store(), JsonFile::new(dir.join("dns-journal.json"))).restore()),
    ];
    for (what, file, result) in results {
        match result {
            Ok(report) => {
                for (service, keys) in report.conflicts {
                    println!("{what}: {service} changed by another program, left alone ({})", keys.join(", "));
                }
            }
            Err(error) => eprintln!("{what}: {error}"),
        }
        if dir.join(file).exists() {
            eprintln!("{what}: not restored, {} kept", dir.join(file).display());
            left = true;
        }
    }
    if left { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn init_logging(dir: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("helper")
        .filename_suffix("log")
        .max_log_files(7)
        .build(dir)?;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(appender).init();
    Ok(())
}

#[cfg(target_os = "macos")]
fn settings_store() -> helperd::macos::settings_store::ScPreferencesStore {
    helperd::macos::settings_store::ScPreferencesStore
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!(version = env!("CARGO_PKG_VERSION"), pid = std::process::id(), owner = args.owner_uid, "helperd starting");
    let work_dir = args.state_dir.join("core");
    create_private_dir(&args.state_dir)?;
    create_private_dir(&work_dir)?;

    // Crash recovery comes first: nothing of ours may stay in the system settings while no core
    // runs, and enabling refuses to journal over a pending change.
    let switch = JsonFile::<bool>::new(args.state_dir.join("system-proxy.json"));
    let enabled = switch.load().unwrap_or_else(|error| {
        tracing::error!(%error, "unreadable system proxy switch, treating as off");
        None
    });
    let proxy_journal = JsonFile::new(args.state_dir.join("proxy-journal.json"));
    let proxy = SystemSetting::new(Controller::new(settings_store(), proxy_journal), enabled.unwrap_or(false));
    // DNS follows the core's tun inbound alone: its switch stays on.
    let dns_journal = JsonFile::new(args.state_dir.join("dns-journal.json"));
    let dns = SystemSetting::new(Controller::new(settings_store(), dns_journal), true);
    for (what, problem) in [("proxy", proxy.restore()), ("dns", dns.restore())] {
        if let Some(problem) = problem {
            tracing::warn!(what, problem, "startup recovery");
        }
    }

    let core = Supervisor::spawn(
        SingBox { binary: args.core.clone(), work_dir: work_dir.clone() },
        (proxy.hooks(), dns.hooks()),
        Policy::default(),
        &args.state_dir,
        work_dir.clone(),
    );
    proxy.spawn(core.status());
    dns.spawn(core.status());

    if let Some(dir) = args.socket.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    }
    let listener = listen(&args.socket, args.owner_uid)?;
    let service = HelperService { core: core.clone(), proxy: proxy.clone(), dns: dns.clone(), switch };
    let server = tonic::transport::Server::builder()
        .add_service(HelperServer::new(service))
        .serve_with_incoming(incoming(listener, args.owner_uid));
    tracing::info!(socket = %args.socket.display(), "listening");

    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let result = tokio::select! {
        result = server => result.map_err(Into::into),
        _ = term.recv() => Ok(()),
        _ = int.recv() => Ok(()),
    };
    tracing::info!("shutting down");
    // Stops the core and keeps the running intent; the hooks restore the proxy and DNS first.
    core.shutdown().await;
    for (what, problem) in [("proxy", proxy.restore()), ("dns", dns.restore())] {
        if let Some(problem) = problem {
            tracing::warn!(what, problem, "shutdown restore");
        }
    }
    let _ = std::fs::remove_file(&args.socket);
    tracing::info!("bye");
    result
}

fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
}
