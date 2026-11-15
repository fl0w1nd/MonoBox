//! helperd on Windows: an SCM service running as LocalSystem, serving the GUI of the user named
//! at install on a named pipe. It leaves the system proxy and DNS to the GUI.

pub mod acl;
pub mod install;
mod presence;
mod scm;

use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;

use helper_api::windows::Dirs;
use lifecycle::interruptions::{self, Kind, Record};
use lifecycle::supervisor::{Policy, Supervisor};

use crate::core::SingBox;
use crate::pipe;
use crate::service::{HelperServer, HelperService};

pub use scm::dispatch;

pub const USAGE: &str = "usage: gpui-box-helper service --owner-sid <sid>
       gpui-box-helper run --owner-sid <sid> [--pipe <name>] [--state-dir <dir>] [--log-dir <dir>] [--core <path>]
       gpui-box-helper install --owner-pid <pid>
       gpui-box-helper uninstall [--purge]
       gpui-box-helper restart
       gpui-box-helper ctrl-break <pid>
       gpui-box-helper ping [<pipe>]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Started by the SCM.
    Service(Args),
    /// In the foreground until Ctrl-C.
    Run(Args),
    Install { owner_pid: u32 },
    Uninstall { purge: bool },
    Restart,
    Ping { pipe: String },
    CtrlBreak { pid: u32 },
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub owner_sid: String,
    pub pipe: PathBuf,
    pub state_dir: PathBuf,
    pub log_dir: PathBuf,
    pub core: PathBuf,
}

impl Command {
    /// `dirs` gives the defaults; `service` takes only the owner.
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
                if rest.is_empty() { Ok(Command::Restart) } else { Err("restart 不接受参数".into()) }
            }
            "service" | "run" => {
                let allowed: &[&str] =
                    if command == "service" { &["--owner-sid"] } else { &["--owner-sid", "--pipe", "--state-dir", "--log-dir", "--core"] };
                let mut args = Args {
                    owner_sid: String::new(),
                    pipe: helper_api::ENDPOINT.into(),
                    state_dir: dirs.state.clone(),
                    log_dir: dirs.logs.clone(),
                    core: dirs.bin.join("sing-box.exe"),
                };
                for (flag, value) in flags(allowed)? {
                    match flag.as_str() {
                        "--owner-sid" => args.owner_sid = value,
                        "--pipe" => args.pipe = value.into(),
                        "--state-dir" => args.state_dir = value.into(),
                        "--log-dir" => args.log_dir = value.into(),
                        _ => args.core = value.into(),
                    }
                }
                if !is_sid(&args.owner_sid) {
                    return Err("--owner-sid <sid> is required".into());
                }
                Ok(if command == "service" { Command::Service(args) } else { Command::Run(args) })
            }
            "install" => match flags(&["--owner-pid"])?.as_slice() {
                [(_, pid)] => pid.parse().ok().filter(|&p| p != 0).map(|owner_pid| Command::Install { owner_pid }).ok_or(format!("bad pid {pid}")),
                _ => Err("install takes --owner-pid <pid>".into()),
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
                [pid] => pid.parse().ok().filter(|&p| p != 0).map(|pid| Command::CtrlBreak { pid }).ok_or(format!("进程 ID 无效：{pid}")),
                _ => Err("ctrl-break 需要一个进程 ID".into()),
            },
            other => Err(format!("unknown command {other}")),
        }
    }
}

/// Detaches this process, attaches to the core's console, then signals its process group.
pub fn ctrl_break(pid: u32) -> Result<(), String> {
    use windows_sys::Win32::Foundation::TRUE;
    use windows_sys::Win32::System::Console::{AttachConsole, CTRL_BREAK_EVENT, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler};

    // SAFETY: these calls change only this short-lived process's console association and send
    // the event to the process group identified by pid. No pointers are passed to handlers.
    unsafe {
        if FreeConsole() == 0 {
            return Err(format!("分离控制台失败：{}", std::io::Error::last_os_error()));
        }
        if AttachConsole(pid) == 0 {
            return Err(format!("附加控制台失败：{}", std::io::Error::last_os_error()));
        }
        if SetConsoleCtrlHandler(None, TRUE) == 0 {
            return Err(format!("设置控制台处理程序失败：{}", std::io::Error::last_os_error()));
        }
        if GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) == 0 {
            return Err(format!("发送 Ctrl+Break 失败：{}", std::io::Error::last_os_error()));
        }
    }
    Ok(())
}

/// `S-1-<digits>-…`.
fn is_sid(value: &str) -> bool {
    value.strip_prefix("S-1-").is_some_and(|rest| rest.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())))
}

/// Serves the control plane until `shutdown` resolves, then stops the core. `ready` runs once the
/// pipe exists. With `session_changes` (the SCM's session change controls) the owner's presence
/// is read at start and after each; without, the owner is always present.
pub async fn run(
    args: &Args,
    session_changes: Option<tokio::sync::watch::Receiver<()>>,
    shutdown: impl Future<Output = ()>,
    ready: impl FnOnce(),
) -> Result<(), Box<dyn std::error::Error>> {
    let build = crate::service::own_build();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), build, pid = std::process::id(), owner = args.owner_sid, "helperd starting");
    let work_dir = args.state_dir.join("core");
    std::fs::create_dir_all(&work_dir)?;
    let core = Supervisor::spawn(
        SingBox { binary: args.core.clone(), work_dir: work_dir.clone() },
        (),
        Policy::default(),
        &args.state_dir,
        work_dir,
    );
    if let Some(changes) = session_changes {
        crate::follow_presence(core.clone(), presence::watch(args.owner_sid.clone(), changes)).await;
    }
    let incoming = pipe::incoming(&args.pipe, &args.owner_sid)?;
    // Opened once nothing can fail before serving, so only a process that died while serving
    // leaves it open.
    let record = Record::open(args.state_dir.join("interruptions.json"), Some(Kind::HelperExited));
    let recording = interruptions::follow_core(record.clone(), core.status());
    let service = HelperService { core: core.clone(), proxy: None, build, interruptions: record.subscribe() };
    let server = tonic::transport::Server::builder().add_service(HelperServer::new(service)).serve_with_incoming(incoming);
    tracing::info!(pipe = %args.pipe.display(), "listening");
    ready();
    let result = tokio::select! {
        result = server => result.map_err(Into::into),
        () = shutdown => Ok(()),
    };
    tracing::info!("shutting down");
    recording.abort();
    let _ = recording.await;
    core.shutdown().await;
    interruptions::record_core(&record, &core.status().borrow());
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
        let Command::Service(args) = parse(&["service", "--owner-sid", SID]).unwrap() else { panic!() };
        assert_eq!(args.owner_sid, SID);
        assert_eq!(args.pipe, PathBuf::from(helper_api::ENDPOINT));
        assert_eq!(args.core, PathBuf::from(r"C:\PF\gpui-box\bin\sing-box.exe"));
        assert_eq!(args.state_dir, PathBuf::from(r"C:\PD\gpui-box\state"));
        assert!(parse(&["service", "--owner-sid", SID, "--core", "x.exe"]).is_err());
        assert!(parse(&["service"]).is_err());
    }

    #[test]
    fn run_takes_its_paths() {
        let Command::Run(args) = parse(&["run", "--owner-sid", SID, "--pipe", r"\\.\pipe\t", "--core", "c.exe"]).unwrap() else { panic!() };
        assert_eq!((args.pipe, args.core), (PathBuf::from(r"\\.\pipe\t"), PathBuf::from("c.exe")));
    }

    #[test]
    fn owners_must_be_sids_and_pids() {
        for sid in ["", "alice", "S-1-", "S-1-5-x", "S-2-5-18", "S-1-5-18 "] {
            assert!(parse(&["service", "--owner-sid", sid]).is_err(), "{sid:?}");
        }
        assert_eq!(parse(&["install", "--owner-pid", "42"]), Ok(Command::Install { owner_pid: 42 }));
        for args in [&["install"][..], &["install", "--owner-pid", "0"], &["install", "--owner-pid", "x"], &["install", "42"]] {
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
    }

    #[test]
    fn ctrl_break_requires_a_nonzero_pid() {
        assert_eq!(parse(&["ctrl-break", "42"]), Ok(Command::CtrlBreak { pid: 42 }));
        for args in [&["ctrl-break"][..], &["ctrl-break", "x"], &["ctrl-break", "0"], &["ctrl-break", "42", "43"]] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
