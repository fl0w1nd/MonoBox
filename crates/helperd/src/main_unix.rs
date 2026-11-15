//! helperd on macOS: the LaunchDaemon.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use helper_api::macos::Dirs;
use helperd::core::SingBox;
use helperd::service::{HelperServer, HelperService};
use helperd::uds::{incoming, listen};
use lifecycle::dns::Dns;
use lifecycle::interruptions::{self, Kind, Record};
use lifecycle::proxy::Proxies;
use lifecycle::service_settings::{Controller, SettingsStore};
use lifecycle::state_file::JsonFile;
use lifecycle::supervisor::{Policy, Supervisor};
use lifecycle::system_setting::SystemSetting;
use tokio::signal::unix::{SignalKind, signal};

const USAGE: &str = "usage: gpui-box-helper --owner-uid <uid> [--socket <path>] [--state-dir <dir>] [--log-dir <dir>] [--core <path>]
       gpui-box-helper ping [<socket>]
       gpui-box-helper restore [<state-dir>]";

#[derive(Debug, PartialEq, Eq)]
struct Args {
    owner_uid: u32,
    socket: PathBuf,
    state_dir: PathBuf,
    log_dir: PathBuf,
    core: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Run(Args),
    Version,
}

impl Command {
    fn parse(input: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let input: Vec<String> = input.into_iter().collect();
        if input.iter().any(|arg| arg == "--version") {
            return if input.len() == 1 {
                Ok(Self::Version)
            } else {
                Err("--version must be the only argument".into())
            };
        }
        let dirs = Dirs::get();
        let mut args = Args {
            owner_uid: u32::MAX,
            socket: helper_api::ENDPOINT.into(),
            state_dir: dirs.state,
            log_dir: dirs.logs,
            core: dirs.bin.join("sing-box"),
        };
        let mut iter = input.into_iter();
        while let Some(flag) = iter.next() {
            if !matches!(
                flag.as_str(),
                "--owner-uid" | "--socket" | "--state-dir" | "--log-dir" | "--core"
            ) {
                return Err(format!("unknown argument {flag}"));
            }
            let value = iter.next().ok_or(format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--owner-uid" => args.owner_uid = value.parse().map_err(|_| format!("bad uid {value}"))?,
                "--socket" => args.socket = value.into(),
                "--state-dir" => args.state_dir = value.into(),
                "--log-dir" => args.log_dir = value.into(),
                _ => args.core = value.into(),
            }
        }
        if args.owner_uid == u32::MAX {
            return Err("--owner-uid is required".into());
        }
        Ok(Self::Run(args))
    }
}

pub fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("ping") => return ping(),
        Some("restore") => return restore(),
        _ => {}
    }
    let args = match Command::parse(std::env::args().skip(1)) {
        Ok(Command::Run(args)) => args,
        Ok(Command::Version) => {
            println!("gpui-box-helper {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("{error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    // SAFETY: plain umask(2); files that hold secrets set 0600 themselves.
    unsafe { libc::umask(0o022) };
    if let Err(error) = helperd::init_logging(&args.log_dir) {
        eprintln!("logging to {}: {error}", args.log_dir.display());
    }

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
    let socket = std::env::args().nth(2).unwrap_or_else(|| helper_api::ENDPOINT.into());
    match helperd::ping(&socket) {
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

/// For the uninstall script, with helperd stopped: puts back the proxy settings the journal in
/// the state directory records, then discards the journal.
fn restore() -> ExitCode {
    let dir = std::env::args()
        .nth(2)
        .map_or_else(|| Dirs::get().state, PathBuf::from);
    restore_from(&dir, settings_store())
}

fn restore_from(dir: &Path, store: impl SettingsStore) -> ExitCode {
    let journal = dir.join("proxy-journal.json");
    match Controller::<Proxies, _, _>::new(store, JsonFile::new(journal.clone())).uninstall() {
        Ok(report) => {
            for (service, keys) in report.conflicts {
                println!("proxy: {service} changed by another program, left alone ({})", keys.join(", "));
            }
        }
        Err(error) => eprintln!("proxy: {error}"),
    }
    if journal.exists() {
        eprintln!("proxy: not restored, {} kept", journal.display());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn settings_store() -> helperd::macos::settings_store::ScPreferencesStore {
    helperd::macos::settings_store::ScPreferencesStore
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let build = helperd::service::own_build();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), build, pid = std::process::id(), owner = args.owner_uid, "helperd starting");
    let work_dir = args.state_dir.join("core");
    create_private_dir(&args.state_dir)?;
    create_private_dir(&work_dir)?;

    // Crash recovery restores owned services before accepting connections.
    let proxy_journal = JsonFile::new(args.state_dir.join("proxy-journal.json"));
    let proxy = SystemSetting::<Proxies, _, _>::new(Controller::new(settings_store(), proxy_journal));
    if let Some(problem) = proxy.restore() {
        tracing::warn!(problem, "startup recovery");
    }

    let dns = Dns::new(helperd::macos::dns::DynamicStoreResolver::default());
    let core = Supervisor::spawn(
        SingBox { binary: args.core.clone(), work_dir: work_dir.clone() },
        (proxy.hooks(), dns.hooks()),
        Policy::default(),
        &args.state_dir,
        work_dir.clone(),
    );
    // The owner's presence is known before any session can open.
    helperd::follow_presence(core.clone(), helperd::macos::console::watch(args.owner_uid)).await;
    let proxy_task = proxy.spawn(core.status());
    let dns_task = dns.spawn(core.status());

    if let Some(dir) = args.socket.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    }
    let listener = listen(&args.socket, args.owner_uid)?;
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    // Opened once nothing can fail before serving, so only a process that died while serving
    // leaves it open.
    let record = Record::open(args.state_dir.join("interruptions.json"), Some(Kind::HelperExited));
    let recording = [interruptions::follow_core(record.clone(), core.status()), interruptions::follow_system_proxy(record.clone(), proxy.state())];
    let service = HelperService { core: core.clone(), proxy: Some(proxy.state()), build, interruptions: record.subscribe() };
    let server = tonic::transport::Server::builder()
        .add_service(HelperServer::new(service))
        .serve_with_incoming(incoming(listener, args.owner_uid));
    tracing::info!(socket = %args.socket.display(), "listening");

    let result = tokio::select! {
        result = server => result.map_err(Into::into),
        _ = term.recv() => Ok(()),
        _ = int.recv() => Ok(()),
    };
    tracing::info!("shutting down");
    proxy_task.abort();
    dns_task.abort();
    let _ = proxy_task.await;
    let _ = dns_task.await;
    for task in recording {
        task.abort();
        let _ = task.await;
    }
    // Stops the core and keeps the running intent; the hooks restore the proxy and remove the
    // default resolver first.
    core.shutdown().await;
    // Restores a journal without a running core, or retries a failed shutdown hook restore.
    if let Some(problem) = proxy.restore() {
        tracing::warn!(problem, "shutdown restore");
    }
    // What the shutdown left, including a restore that failed.
    interruptions::record_core(&record, &core.status().borrow());
    interruptions::record_system_proxy(&record, &proxy.state().borrow());
    record.close();
    let _ = std::fs::remove_file(&args.socket);
    tracing::info!("bye");
    result
}

fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lifecycle::proxy::ProxySpec;
    use lifecycle::service_settings::{Dict, NetworkService, StoreError};

    fn parse(args: &[&str]) -> Result<Command, String> {
        Command::parse(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn version_is_only_accepted_alone() {
        assert_eq!(parse(&["--version"]), Ok(Command::Version));
        for args in [
            vec!["--version", "--owner-uid", "501"],
            vec!["--owner-uid", "501", "--version"],
            vec!["--socket", "--version"],
        ] {
            assert!(parse(&args).unwrap_err().contains("only argument"));
        }
    }

    #[test]
    fn run_requires_an_owner_and_rejects_missing_values_and_unknown_arguments() {
        assert!(parse(&[]).unwrap_err().contains("--owner-uid is required"));
        for flag in [
            "--owner-uid",
            "--socket",
            "--state-dir",
            "--log-dir",
            "--core",
        ] {
            assert_eq!(parse(&[flag]).unwrap_err(), format!("{flag} needs a value"));
        }
        assert_eq!(
            parse(&["--unknown"]).unwrap_err(),
            "unknown argument --unknown"
        );
        assert!(
            parse(&["--owner-uid", "invalid"])
                .unwrap_err()
                .contains("bad uid")
        );
        let Command::Run(args) = parse(&["--owner-uid", "501"]).unwrap() else {
            panic!()
        };
        let dirs = Dirs::get();
        assert_eq!(args.owner_uid, 501);
        assert_eq!(args.state_dir, dirs.state);
        assert_eq!(args.state_dir.join("core"), dirs.core);
        assert_eq!(args.log_dir, dirs.logs);
        assert_eq!(args.core, dirs.bin.join("sing-box"));
    }

    struct Store {
        dict: Dict,
        fail: bool,
    }

    impl SettingsStore for &mut Store {
        fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
            Ok(vec![NetworkService {
                id: "wifi".into(),
                name: "Wi-Fi".into(),
            }])
        }
        fn read(&self, _: &str, _: &str) -> Result<Option<Dict>, StoreError> {
            Ok(Some(self.dict.clone()))
        }
        fn write(&mut self, _: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
            if self.fail {
                return Err("settings write failed".into());
            }
            for (_, dict) in changes {
                self.dict = dict.clone();
            }
            Ok(())
        }
    }

    #[test]
    fn restore_removes_journal_on_success_and_keeps_it_on_failure() {
        for fail in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("proxy-journal.json");
            let mut store = Store {
                dict: Dict::new(),
                fail: false,
            };
            Controller::<Proxies, _, _>::new(&mut store, JsonFile::new(&path))
                .enable(&ProxySpec::mixed(2080))
                .unwrap();
            let bytes = std::fs::read(&path).unwrap();
            let applied = store.dict.clone();
            store.fail = fail;
            assert_eq!(
                restore_from(dir.path(), &mut store),
                if fail {
                    ExitCode::FAILURE
                } else {
                    ExitCode::SUCCESS
                }
            );
            assert_eq!(path.exists(), fail);
            if fail {
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
                assert_eq!(store.dict, applied);
            } else {
                assert_eq!(store.dict, Dict::new());
            }
        }
    }
}
