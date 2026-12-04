pub mod acl;
pub mod install;
mod presence;
mod scm;

use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;

use helper_api::windows::Dirs;
use lifecycle::events::{EventKind, EventLog};
use lifecycle::supervisor::{Policy, Supervisor};

use crate::core::SingBox;
use crate::pipe;
use crate::service::HelperService;

pub use scm::dispatch;

pub const USAGE: &str = "usage: gpui-box-helper service --user-sid <sid>
       gpui-box-helper run --user-sid <sid> [--pipe <name>] [--state-dir <dir>] [--log-dir <dir>] [--core <path>]
       gpui-box-helper install --client-pid <pid>
       gpui-box-helper upgrade
       gpui-box-helper uninstall [--purge]
       gpui-box-helper restart
       gpui-box-helper ctrl-break <pid>
       gpui-box-helper ping [<pipe>]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Service(Args),
    Run(Args),
    Install { client_pid: u32 },
    Upgrade,
    Uninstall { purge: bool },
    Restart,
    Ping { pipe: String },
    CtrlBreak { pid: u32 },
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub user_sid: String,
    pub pipe: PathBuf,
    pub state_dir: PathBuf,
    pub log_dir: PathBuf,
    pub core: PathBuf,
}

impl Command {
    pub fn parse(args: impl IntoIterator<Item = OsString>, dirs: &Dirs) -> Result<Self, String> {
        let args: Vec<String> = args.into_iter().map(|a| a.into_string().map_err(|a| format!("bad argument {a:?}"))).collect::<Result<_, _>>()?;
        let (command, rest) = args.split_first().ok_or("missing command")?;
        let flags = |allowed: &[&str]| -> Result<Vec<(String, String)>, String> {
            let mut pairs = Vec::new();
            let mut iter = rest.iter();
            while let Some(flag) = iter.next() {
                if !allowed.contains(&flag.as_str()) {
                    return Err(format!("unknown argument {flag}"));
                }
                pairs.push((flag.clone(), iter.next().ok_or(format!("{flag} needs a value"))?.clone()));
            }
            Ok(pairs)
        };
        match command.as_str() {
            "--version" if rest.is_empty() => Ok(Command::Version),
            "restart" => {
                if rest.is_empty() { Ok(Command::Restart) } else { Err("restart takes no arguments".into()) }
            }
            "upgrade" => {
                if rest.is_empty() { Ok(Command::Upgrade) } else { Err("upgrade takes no arguments".into()) }
            }
            "service" | "run" => {
                let allowed: &[&str] =
                    if command == "service" { &["--user-sid"] } else { &["--user-sid", "--pipe", "--state-dir", "--log-dir", "--core"] };
                let mut args = Args {
                    user_sid: String::new(),
                    pipe: helper_api::ENDPOINT.into(),
                    state_dir: dirs.state.clone(),
                    log_dir: dirs.logs.clone(),
                    core: dirs.bin.join("sing-box.exe"),
                };
                for (flag, value) in flags(allowed)? {
                    match flag.as_str() {
                        "--user-sid" => args.user_sid = value,
                        "--pipe" => args.pipe = value.into(),
                        "--state-dir" => args.state_dir = value.into(),
                        "--log-dir" => args.log_dir = value.into(),
                        _ => args.core = value.into(),
                    }
                }
                if !is_sid(&args.user_sid) {
                    return Err("--user-sid <sid> is required".into());
                }
                Ok(if command == "service" { Command::Service(args) } else { Command::Run(args) })
            }
            "install" => match flags(&["--client-pid"])?.as_slice() {
                [(_, pid)] => pid.parse().ok().filter(|&p| p != 0).map(|client_pid| Command::Install { client_pid }).ok_or(format!("bad pid {pid}")),
                _ => Err("install takes --client-pid <pid>".into()),
            },
            "uninstall" => match rest {
                [] => Ok(Command::Uninstall { purge: false }),
                [flag] if flag == "--purge" => Ok(Command::Uninstall { purge: true }),
                _ => Err("uninstall takes only --purge".into()),
            },
            "ping" => match rest {
                [] => Ok(Command::Ping { pipe: helper_api::ENDPOINT.into() }),
                [pipe] => Ok(Command::Ping { pipe: pipe.clone() }),
                _ => Err("ping takes at most a pipe name".into()),
            },
            "ctrl-break" => match rest {
                [pid] => pid.parse().ok().filter(|&p| p != 0).map(|pid| Command::CtrlBreak { pid }).ok_or(format!("bad pid {pid}")),
                _ => Err("ctrl-break takes a pid".into()),
            },
            other => Err(format!("unknown command {other}")),
        }
    }
}

pub fn ctrl_break(pid: u32) -> Result<(), String> {
    use windows_sys::Win32::Foundation::TRUE;
    use windows_sys::Win32::System::Console::{AttachConsole, CTRL_BREAK_EVENT, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler};

    // SAFETY: these calls change only this short-lived process's console association and send
    // the event to the process group identified by pid. No pointers are passed to handlers.
    unsafe {
        if FreeConsole() == 0 {
            return Err(format!("FreeConsole failed: {}", std::io::Error::last_os_error()));
        }
        if AttachConsole(pid) == 0 {
            return Err(format!("AttachConsole failed: {}", std::io::Error::last_os_error()));
        }
        if SetConsoleCtrlHandler(None, TRUE) == 0 {
            return Err(format!("SetConsoleCtrlHandler failed: {}", std::io::Error::last_os_error()));
        }
        if GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) == 0 {
            return Err(format!("GenerateConsoleCtrlEvent failed: {}", std::io::Error::last_os_error()));
        }
    }
    Ok(())
}

/// The owner in the service command line `install` registers: the executable, quoted when its
/// path has spaces, then the `service` arguments.
pub fn service_owner(command_line: &str, dirs: &Dirs) -> Result<String, String> {
    let arguments = match command_line.strip_prefix('"') {
        Some(rest) => rest.split_once('"').map(|(_, rest)| rest),
        None => command_line.split_once(char::is_whitespace).map(|(_, rest)| rest),
    }
    .ok_or("no arguments")?;
    match Command::parse(arguments.split_whitespace().map(OsString::from), dirs)? {
        Command::Service(args) => Ok(args.user_sid),
        other => Err(format!("not a service command: {other:?}")),
    }
}

fn is_sid(value: &str) -> bool {
    value.strip_prefix("S-1-").is_some_and(|rest| rest.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())))
}

pub async fn run(
    args: &Args,
    session_changes: Option<tokio::sync::watch::Receiver<()>>,
    shutdown: impl Future<Output = ()>,
    ready: impl FnOnce(),
) -> Result<(), Box<dyn std::error::Error>> {
    let executable_sha256 = crate::service::own_executable_sha256();
    let core_sha256 = crate::service::core_sha256(&args.core);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), executable_sha256, core_sha256, pid = std::process::id(), owner = args.user_sid, "helperd starting");
    let work_dir = helper_api::core_dir(&args.state_dir);
    std::fs::create_dir_all(&work_dir)?;
    // Opened before the supervisor reports to it; an exit before serving is not an unclean one.
    let record = EventLog::open(args.state_dir.join("events.json"), Some(EventKind::HelperExitedUnexpectedly));
    let core = Supervisor::spawn(
        SingBox { binary: args.core.clone(), work_dir: work_dir.clone() },
        record.clone(),
        Policy::default(),
        &args.state_dir,
        work_dir,
    );
    if let Some(changes) = session_changes {
        crate::watch_user_session_activity(core.clone(), presence::watch(args.user_sid.clone(), changes)).await;
    }
    let (incoming, listener_failed) = pipe::incoming(&args.pipe, &args.user_sid)?;
    // Once nothing can fail before serving, so only a process that died while serving leaves the
    // record open.
    record.serving();
    let service = HelperService { core: core.clone(), proxy: None, executable_sha256, core_sha256, events: record.subscribe() };
    let server = tonic::transport::Server::builder().add_service(service.into_server()).serve_with_incoming(incoming);
    tracing::info!(pipe = %args.pipe.display(), "listening");
    ready();
    let result = crate::serve(server, listener_failed, shutdown).await;
    tracing::info!("shutting down");
    core.shutdown().await;
    record.close();
    tracing::info!("bye");
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-1004336348-1177238915-682003330-1001";

    fn dirs() -> Dirs {
        Dirs {
            bin: r"C:\PF\gpui-box\bin".into(),
            data: r"C:\PD\gpui-box".into(),
            state: r"C:\PD\gpui-box\state".into(),
            core: r"C:\PD\gpui-box\state\core".into(),
            logs: r"C:\PD\gpui-box\Logs".into(),
        }
    }

    fn parse(args: &[&str]) -> Result<Command, String> {
        Command::parse(args.iter().map(OsString::from), &dirs())
    }

    #[test]
    fn the_service_takes_only_its_owner_and_the_installed_paths() {
        let Command::Service(args) = parse(&["service", "--user-sid", SID]).unwrap() else { panic!() };
        assert_eq!(args.user_sid, SID);
        assert_eq!(args.pipe, PathBuf::from(helper_api::ENDPOINT));
        assert_eq!(args.core, PathBuf::from(r"C:\PF\gpui-box\bin\sing-box.exe"));
        assert_eq!(args.state_dir, PathBuf::from(r"C:\PD\gpui-box\state"));
        assert!(parse(&["service", "--user-sid", SID, "--core", "x.exe"]).is_err());
        assert!(parse(&["service"]).is_err());
    }

    #[test]
    fn run_takes_its_paths() {
        let Command::Run(args) = parse(&["run", "--user-sid", SID, "--pipe", r"\\.\pipe\t", "--core", "c.exe"]).unwrap() else { panic!() };
        assert_eq!((args.pipe, args.core), (PathBuf::from(r"\\.\pipe\t"), PathBuf::from("c.exe")));
    }

    #[test]
    fn owners_must_be_sids_and_pids() {
        for sid in ["", "alice", "S-1-", "S-1-5-x", "S-2-5-18", "S-1-5-18 "] {
            assert!(parse(&["service", "--user-sid", sid]).is_err(), "{sid:?}");
        }
        assert_eq!(parse(&["install", "--client-pid", "42"]), Ok(Command::Install { client_pid: 42 }));
        for args in [&["install"][..], &["install", "--client-pid", "0"], &["install", "--client-pid", "x"], &["install", "42"]] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn other_commands() {
        assert_eq!(parse(&["uninstall"]), Ok(Command::Uninstall { purge: false }));
        assert_eq!(parse(&["uninstall", "--purge"]), Ok(Command::Uninstall { purge: true }));
        assert_eq!(parse(&["ping"]), Ok(Command::Ping { pipe: helper_api::ENDPOINT.into() }));
        assert_eq!(parse(&["--version"]), Ok(Command::Version));
        assert!(parse(&[]).is_err());
        assert!(parse(&["uninstall", "extra"]).is_err());
        assert_eq!(parse(&["restart"]), Ok(Command::Restart));
        assert!(parse(&["restart", "extra"]).is_err());
        assert!(parse(&["restart", "--purge"]).is_err());
        assert_eq!(parse(&["upgrade"]), Ok(Command::Upgrade));
        assert!(parse(&["upgrade", "--client-pid", "42"]).is_err());
    }

    #[test]
    fn the_owner_is_read_back_from_the_service_command_line() {
        let owner = |line: &str| service_owner(line, &dirs());
        assert_eq!(owner(&format!(r#""C:\Program Files\gpui-box\bin\gpui-box-helper.exe" service --user-sid {SID}"#)).as_deref(), Ok(SID));
        assert_eq!(owner(&format!(r"C:\gpui-box\bin\gpui-box-helper.exe service --user-sid {SID}")).as_deref(), Ok(SID));
        assert_eq!(owner(&format!(r#""C:\gpui-box-helper.exe" service --user-sid S-1-5-18 --user-sid {SID}"#)).as_deref(), Ok(SID));
        for line in [
            r#""C:\Program Files\gpui-box\bin\gpui-box-helper.exe" service"#,
            r#""C:\Program Files\gpui-box\bin\gpui-box-helper.exe""#,
            r#""C:\Program Files\gpui-box\bin\gpui-box-helper.exe"#,
            r#""C:\gpui-box-helper.exe" service --user-sid"#,
            r#""C:\gpui-box-helper.exe" service --user-sid alice"#,
            r#""C:\gpui-box-helper.exe" service --user-sid=S-1-5-18"#,
            r#""C:\gpui-box-helper.exe" service --user-sid S-1-5-18 --core x.exe"#,
            r#""C:\gpui-box-helper.exe" run --user-sid S-1-5-18"#,
            r#""C:\Program Files\gpui-box\bin\gpui-box-helper.exe" restart"#,
            r"C:\gpui-box-helper.exe",
        ] {
            assert!(owner(line).is_err(), "{line}");
        }
    }

    #[test]
    fn ctrl_break_requires_a_nonzero_pid() {
        assert_eq!(parse(&["ctrl-break", "42"]), Ok(Command::CtrlBreak { pid: 42 }));
        for args in [&["ctrl-break"][..], &["ctrl-break", "x"], &["ctrl-break", "0"], &["ctrl-break", "42", "43"]] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
