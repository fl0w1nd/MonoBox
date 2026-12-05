use std::path::{Path, PathBuf};
use std::process::ExitCode;

use helper_api::macos::Dirs;
use helperd::core::SingBox;
use helperd::service::HelperService;
use helperd::uds::{incoming, listen};
use lifecycle::dns::{DefaultResolver, DnsConfigurationController, NoopResolver};
use lifecycle::events::{EventKind, EventLog};
use lifecycle::proxy::Proxies;
use lifecycle::service_settings::{Controller, Dict, MemoryStore, NetworkService, SettingsStore, StoreError};
use lifecycle::state_file::JsonFile;
use lifecycle::supervisor::{Policy, Supervisor};
use lifecycle::system_setting::SystemSettingsController;
use tokio::signal::unix::{SignalKind, signal};

const USAGE: &str = "usage: monobox-helper --uid <uid> [--socket <path>] [--state-dir <dir>] [--log-dir <dir>] [--core <path>] [--sandbox]
       monobox-helper ping [<socket>]
       monobox-helper restore-system-proxy [<state-dir>]
       monobox-helper launchd-plist <uid>";

const PROXY_JOURNAL: &str = "proxy-journal.json";

#[derive(Debug, PartialEq, Eq)]
struct Args {
    uid: u32,
    socket: PathBuf,
    state_dir: PathBuf,
    log_dir: PathBuf,
    core: PathBuf,
    sandbox: bool,
}

impl Args {
    fn parse(input: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let dirs = Dirs::get();
        let mut args = Args {
            uid: u32::MAX,
            socket: helper_api::ENDPOINT.into(),
            state_dir: dirs.state,
            log_dir: dirs.logs,
            core: dirs.bin.join("sing-box"),
            sandbox: false,
        };
        let mut iter = input.into_iter();
        while let Some(flag) = iter.next() {
            if flag == "--sandbox" {
                args.sandbox = true;
                continue;
            }
            if !matches!(
                flag.as_str(),
                "--uid" | "--socket" | "--state-dir" | "--log-dir" | "--core"
            ) {
                return Err(format!("unknown argument {flag}"));
            }
            let value = iter.next().ok_or(format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--uid" => args.uid = value.parse().map_err(|_| format!("bad uid {value}"))?,
                "--socket" => args.socket = value.into(),
                "--state-dir" => args.state_dir = value.into(),
                "--log-dir" => args.log_dir = value.into(),
                _ => args.core = value.into(),
            }
        }
        if args.uid == u32::MAX {
            return Err("--uid is required".into());
        }
        Ok(args)
    }
}

pub fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("ping") => return ping(),
        Some("restore-system-proxy") => return restore_system_proxy(),
        Some("launchd-plist") => return print_launchd_plist(),
        _ => {}
    }
    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(args) => args,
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

fn ping() -> ExitCode {
    let socket = std::env::args().nth(2).unwrap_or_else(|| helper_api::ENDPOINT.into());
    match helperd::ping(&socket) {
        Ok(info) => {
            println!("helperd (pid {}) on {socket}", info.pid);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("no answer on {socket}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn print_launchd_plist() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(2).collect();
    match &args[..] {
        [uid] if uid.parse::<u32>().is_ok_and(|uid| uid != 0) => {
            print!("{}", launchd_plist(uid, &Dirs::get()));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("launchd-plist takes the owner's uid, not root's\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// The LaunchDaemon helper.sh installs. It is in the binary so that a change to it changes the
/// executable's hash, which makes the GUI ask for the helper to be updated.
fn launchd_plist(uid: &str, dirs: &Dirs) -> String {
    let exe = dirs.bin.join("monobox-helper");
    let stderr = dirs.logs.join("helper.stderr.log");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>dev.monobox.helper</string>
	<key>ProgramArguments</key>
	<array>
		<string>{exe}</string>
		<string>--uid</string>
		<string>{uid}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>ThrottleInterval</key>
	<integer>5</integer>
	<!-- SIGTERM → the system proxy and DNS restores, then the core stop (up to 12 s, then SIGKILL), must fit. -->
	<key>ExitTimeOut</key>
	<integer>25</integer>
	<!-- The core carries interactive traffic; keep it out of background QoS. -->
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>Umask</key>
	<integer>18</integer>
	<!-- Output before the helper's own log is set up (bad arguments, early panics). -->
	<key>StandardErrorPath</key>
	<string>{stderr}</string>
</dict>
</plist>
"#,
        exe = exe.display(),
        stderr = stderr.display(),
    )
}

fn restore_system_proxy() -> ExitCode {
    let dir = std::env::args()
        .nth(2)
        .map_or_else(|| Dirs::get().state, PathBuf::from);
    restore_from(&dir, settings_store())
}

fn restore_from(dir: &Path, store: impl SettingsStore) -> ExitCode {
    let journal = dir.join(PROXY_JOURNAL);
    if let Err(error) = Controller::<Proxies, _, _>::new(store, JsonFile::new(journal.clone())).restore() {
        eprintln!("proxy: {error}");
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

enum ProxyStore {
    Real(helperd::macos::settings_store::ScPreferencesStore),
    Memory(MemoryStore),
}

impl SettingsStore for ProxyStore {
    fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
        match self {
            Self::Real(store) => store.services(),
            Self::Memory(store) => store.services(),
        }
    }

    fn read(&self, entity: &str, id: &str) -> Result<Option<Dict>, StoreError> {
        match self {
            Self::Real(store) => store.read(entity, id),
            Self::Memory(store) => store.read(entity, id),
        }
    }

    fn write(&mut self, entity: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
        match self {
            Self::Real(store) => store.write(entity, changes),
            Self::Memory(store) => store.write(entity, changes),
        }
    }
}

enum DnsResolver {
    Real(helperd::macos::dns::DynamicStoreResolver),
    Noop(NoopResolver),
}

impl DefaultResolver for DnsResolver {
    fn set(&mut self, servers: &[String]) -> Result<(), String> {
        match self {
            Self::Real(resolver) => resolver.set(servers),
            Self::Noop(resolver) => resolver.set(servers),
        }
    }

    fn remove(&mut self) -> Result<(), String> {
        match self {
            Self::Real(resolver) => resolver.remove(),
            Self::Noop(resolver) => resolver.remove(),
        }
    }
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let executable_sha256 = helperd::service::own_executable_sha256();
    let core_sha256 = helperd::service::core_sha256(&args.core);
    tracing::info!(executable_sha256, core_sha256, pid = std::process::id(), owner = args.uid, sandbox = args.sandbox, "helperd starting");
    let work_dir = helper_api::core_dir(&args.state_dir);
    create_private_dir(&args.state_dir)?;
    create_private_dir(&work_dir)?;

    // Opened before anything reports to it; an exit before serving is not an unclean one.
    let record = EventLog::open(args.state_dir.join("events.json"), Some(EventKind::HelperExitedUnexpectedly));
    let proxy_journal = JsonFile::new(args.state_dir.join(PROXY_JOURNAL));
    let store = if args.sandbox {
        ProxyStore::Memory(MemoryStore::new("sandbox-wifi", "Wi-Fi", Dict::new()))
    } else {
        ProxyStore::Real(settings_store())
    };
    let proxy = SystemSettingsController::<Proxies, _, _>::new(Controller::new(store, proxy_journal), record.clone());
    if let Some(problem) = proxy.restore() {
        tracing::warn!(problem, "startup recovery");
    }

    let resolver = if args.sandbox {
        DnsResolver::Noop(NoopResolver)
    } else {
        DnsResolver::Real(helperd::macos::dns::DynamicStoreResolver::default())
    };
    let dns = DnsConfigurationController::new(resolver, record.clone());
    let core = Supervisor::spawn(
        SingBox { binary: args.core.clone(), work_dir: work_dir.clone() },
        ((proxy.hooks(), dns.hooks()), record.clone()),
        Policy::default(),
        &args.state_dir,
        work_dir.clone(),
    );
    // The owner's presence is known before any session can open.
    helperd::watch_user_session_activity(core.clone(), helperd::macos::console::watch(args.uid)).await;
    let proxy_task = proxy.spawn(core.status());
    let dns_task = dns.spawn(core.status());

    if let Some(dir) = args.socket.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    }
    let listener = listen(&args.socket, args.uid)?;
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    // Once nothing can fail before serving, so only a process that died while serving leaves the
    // record open.
    record.serving();
    let service = HelperService { core: core.clone(), proxy: Some(proxy.state()), executable_sha256, core_sha256, events: record.subscribe() };
    let server = tonic::transport::Server::builder()
        .add_service(service.into_server())
        .serve_with_incoming(incoming(listener, args.uid));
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
    core.shutdown().await;
    // Covers a leftover journal with no running core or a failed shutdown hook restore.
    if let Some(problem) = proxy.restore() {
        tracing::warn!(problem, "shutdown restore");
    }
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

    fn parse(args: &[&str]) -> Result<Args, String> {
        Args::parse(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn the_launchd_plist_runs_the_installed_helper_for_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.plist");
        std::fs::write(&path, launchd_plist("501", &Dirs::get())).unwrap();
        let json = std::process::Command::new("plutil").args(["-convert", "json", "-o", "-"]).arg(&path).output().unwrap();
        assert!(json.status.success(), "{}", String::from_utf8_lossy(&json.stderr));
        let plist: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(plist["Label"], "dev.monobox.helper");
        assert_eq!(
            plist["ProgramArguments"],
            serde_json::json!(["/Library/Application Support/monobox/bin/monobox-helper", "--uid", "501"])
        );
        assert_eq!(plist["StandardErrorPath"], "/Library/Logs/monobox/helper.stderr.log");
        assert_eq!((&plist["KeepAlive"], &plist["ExitTimeOut"], &plist["Umask"]), (&serde_json::json!(true), &serde_json::json!(25), &serde_json::json!(18)));
    }

    #[test]
    fn run_requires_an_owner_and_rejects_missing_values_and_unknown_arguments() {
        assert!(parse(&[]).unwrap_err().contains("--uid is required"));
        for flag in [
            "--uid",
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
            parse(&["--uid", "invalid"])
                .unwrap_err()
                .contains("bad uid")
        );
        let args = parse(&["--uid", "501"]).unwrap();
        let dirs = Dirs::get();
        assert_eq!(args.uid, 501);
        assert_eq!(args.state_dir, dirs.state);
        assert_eq!(args.log_dir, dirs.logs);
        assert_eq!(args.core, dirs.bin.join("sing-box"));
        assert!(!args.sandbox);
        let sandbox = parse(&["--uid", "501", "--sandbox"]).unwrap();
        assert!(sandbox.sandbox);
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
            let path = dir.path().join(PROXY_JOURNAL);
            let mut store = Store {
                dict: Dict::new(),
                fail: false,
            };
            Controller::<Proxies, _, _>::new(&mut store, JsonFile::new(&path))
                .enable(&ProxySpec::mixed(2080))
                .unwrap();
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
                // Kept, with the original pending so the next restore writes it again.
                let journal: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                assert_eq!(journal["entries"][0]["pending"], serde_json::json!([{}]));
                assert_eq!(store.dict, applied);
            } else {
                assert_eq!(store.dict, Dict::new());
            }
        }
    }
}
