//! The helperd binary on Windows in the foreground (`run`), as the SCM runs it minus LocalSystem:
//! its own pipe and directories. Needs `.cache\bin\<triple>\sing-box.exe` beside the target
//! directory (or `SING_BOX_BIN`); skipped otherwise.

#![cfg(windows)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use helper_api::proto::{self, CoreState};
use lifecycle::supervisor::{ApiOverrides, Overrides};
use tokio::process::{Child, Command};
use tokio_stream::StreamExt;

/// `target\<triple>\<profile>\deps\<test>.exe`: the helper is in `<profile>`, the repository three
/// levels up. The paths compiled in are the build machine's.
fn profile_dir() -> PathBuf {
    std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().to_owned()
}

fn core() -> Option<PathBuf> {
    let path = std::env::var_os("SING_BOX_BIN").map(PathBuf::from).unwrap_or_else(|| {
        let triple = profile_dir().parent().unwrap().to_owned();
        triple.join(r"..\..\.cache\bin").join(triple.file_name().unwrap()).join("sing-box.exe")
    });
    path.exists().then_some(path)
}

fn pipe(dir: &Path) -> PathBuf {
    format!(r"\\.\pipe\gpui-box-test-{}", dir.file_name().unwrap().to_string_lossy()).into()
}

fn spawn_helperd(dir: &Path, core: &Path, flags: u32) -> Child {
    Command::new(profile_dir().join("gpui-box-helper.exe"))
        .arg("run")
        .arg("--user-sid")
        .arg(helper_api::windows::current_sid().unwrap())
        .arg("--pipe")
        .arg(pipe(dir))
        .arg("--state-dir")
        .arg(dir.join("state"))
        .arg("--log-dir")
        .arg(dir.join("logs"))
        .arg("--core")
        .arg(core)
        .creation_flags(flags)
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn connect(dir: &Path) -> helper_api::HelperClient<tonic::transport::Channel> {
    for _ in 0..100 {
        if let Ok(client) = helper_api::connect(pipe(dir)).await {
            return client;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("helperd did not come up");
}

async fn wait_for(client: &mut helper_api::HelperClient<tonic::transport::Channel>, state: CoreState) -> proto::Status {
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    let wait = async {
        loop {
            let status = statuses.next().await.unwrap().unwrap();
            if status.state() == state {
                return status;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait).await.expect("core state")
}

/// Whether `pid` is still running (not merely a handle someone holds on an exited process).
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the process is opened for status queries only; its handle is closed once.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut code = 0;
        let running = GetExitCodeProcess(process, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(process);
        running
    }
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The system proxy switch on, the profile's inbound on `port`, and the proxy inbound and the API
/// on ports of their own, so that tests running side by side do not share helperd's defaults.
fn profile(port: u16) -> proto::ApplyRequest {
    let overrides = Overrides { proxy_port: free_port(), api: ApiOverrides { port: free_port(), ..Default::default() }, ..Default::default() };
    let profile = serde_json::json!({
        "inbounds": [{"type": "mixed", "listen": "127.0.0.1", "listen_port": port}],
        "outbounds": [{"type": "direct"}]
    });
    proto::ApplyRequest {
        enable_system_proxy: Some(true),
        enable_tun_mode: None,
        config_json: Some(profile.to_string()),
        overrides: Some(proto::Overrides::from(&overrides)),
        profile_id: String::new(),
    }
}

/// The status once helperd took the requests sent so far and the core settled.
async fn settled(client: &mut helper_api::HelperClient<tonic::transport::Channel>) -> proto::Status {
    client.get_working_directory(proto::Empty {}).await.unwrap();
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    loop {
        let status = statuses.next().await.unwrap().unwrap();
        if matches!(status.state(), CoreState::Running | CoreState::Stopped | CoreState::Failed) {
            return status;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_core_outlives_the_session_and_dies_with_helperd() {
    session_and_job_lifecycle(0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_without_a_console_stops_the_core_gracefully() {
    session_and_job_lifecycle(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW).await;
}

async fn session_and_job_lifecycle(flags: u32) {
    let Some(core) = core() else {
        eprintln!("skipped: no sing-box.exe");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut helperd = spawn_helperd(dir.path(), &core, flags);
    let mut client = connect(dir.path()).await;

    // helperd leaves the system proxy to the GUI on Windows.
    let refused = client.watch_system_proxy(proto::Empty {}).await.unwrap_err();
    assert_eq!(refused.code(), tonic::Code::Unimplemented);

    let session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    let port = free_port();
    client.apply(profile(port)).await.unwrap();
    let status = settled(&mut client).await;
    assert_eq!(status.state(), CoreState::Running);
    let first = status.pid;
    assert!(alive(first));
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());

    // The GUI goes away: the core keeps running, and the next session finds it.
    drop(session);
    let _session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    let status = wait_for(&mut client, CoreState::Running).await;
    assert_eq!(status.pid, first);
    assert!(alive(first));

    // StopCore (the GUI quitting with a stop) stops it and saves both switches off.
    let reply = client.stop_core(proto::Empty {}).await.unwrap().into_inner();
    assert!(reply.not_restored.is_empty());
    let stopped = reply.status.unwrap();
    assert_eq!(stopped.state(), CoreState::Stopped);
    assert_eq!(stopped.desired_switches, Some(proto::Switches::default()));
    let exit = stopped.last_exit.as_ref().expect("core exit status");
    eprintln!("core stopped: {exit:?}");
    assert_eq!(exit.code, Some(0), "{exit:?}");
    assert_eq!(exit.signal, None);
    eventually("the first core to exit", || !alive(first)).await;

    client.apply(profile(free_port())).await.unwrap();
    let restarted = settled(&mut client).await;
    assert_eq!(restarted.state(), CoreState::Running);
    assert_ne!(restarted.pid, first);

    // helperd killed outright: closing its job handle ends the core.
    helperd.start_kill().unwrap();
    helperd.wait().await.unwrap();
    eventually("the core to die with helperd", || !alive(restarted.pid)).await;
    assert!(!helper_api::endpoint_exists(&pipe(dir.path())));
    let log = std::fs::read_dir(dir.path().join("logs")).unwrap().next().unwrap().unwrap().path();
    assert!(std::fs::read_to_string(log).unwrap().contains("helperd starting"));
}

#[tokio::test]
async fn ctrl_break_fails_for_a_nonexistent_pid() {
    let output = Command::new(profile_dir().join("gpui-box-helper.exe"))
        .args(["ctrl-break", "4294967294"])
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("AttachConsole failed"), "{output:?}");
}
