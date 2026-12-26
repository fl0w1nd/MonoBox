#![cfg(target_os = "macos")]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use helper_api::proto::{self, CoreState};
use lifecycle::system_setting::{PORT_RECORD, PortRecord};
use tokio::process::{Child, Command};
use tokio_stream::StreamExt;

use common::{connect, free_port, settled};

fn binary() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box");
    path.exists().then_some(path)
}

fn spawn_helperd(dir: &Path, core: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_monobox-helper"))
        .env("RUST_LOG", "info")
        .arg("--uid")
        .arg(unsafe { libc::getuid() }.to_string())
        .arg("--socket")
        .arg(dir.join("run/helper.sock"))
        .arg("--state-dir")
        .arg(dir.join("state"))
        .arg("--log-dir")
        .arg(dir.join("logs"))
        .arg("--core")
        .arg(core)
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

fn alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

async fn terminate(mut helperd: Child) -> std::process::ExitStatus {
    unsafe { libc::kill(helperd.id().unwrap() as libc::pid_t, libc::SIGTERM) };
    tokio::time::timeout(Duration::from_secs(15), helperd.wait()).await.expect("exits on SIGTERM").unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_core_lives_with_the_gui_session_and_helperd_starts_nothing_by_itself() {
    let Some(core) = binary() else {
        eprintln!("skipped: no sing-box binary");
        return;
    };
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipped: as root the system proxy request writes this machine's settings");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut helperd = spawn_helperd(dir.path(), &core);
    let mut client = connect(&mut helperd, dir.path().join("run/helper.sock")).await;
    let info = client.get_info(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(info.core_sha256, helper_api::executable_sha256(&core).unwrap());
    assert_eq!(info.executable_sha256, helper_api::executable_sha256(Path::new(env!("CARGO_BIN_EXE_monobox-helper"))).unwrap());

    let port = free_port();
    let profile = serde_json::json!({
        "inbounds": [{"type": "mixed", "listen": "127.0.0.1", "listen_port": port}],
        "outbounds": [{"type": "direct"}]
    });
    let start = || proto::StartRequest {
        config_json: profile.to_string(),
        overrides: Some(proto::Overrides { proxy_port: free_port().into(), api_port: free_port().into(), ..Default::default() }),
        profile_id: String::new(),
        tun: false,
        system_proxy: true,
    };
    let error = client.start_core(start()).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);
    assert_eq!(settled(&mut client).await.state(), CoreState::Stopped);

    let session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    client.start_core(start()).await.unwrap();
    let status = settled(&mut client).await;
    assert_eq!(status.state(), CoreState::Running);
    let first_core = status.pid;
    let proxy_port = u16::try_from(status.overrides.unwrap().proxy_port).unwrap();

    let mut states = client.watch_system_proxy(proto::Empty {}).await.unwrap().into_inner();
    let failed = loop {
        let state = states.next().await.unwrap().unwrap();
        if !state.apply_error.is_empty() {
            break state;
        }
    };
    assert!(failed.apply_error.contains("SCPreferencesLock") && failed.applied.is_empty(), "{failed:?}");
    let recorded_port = lifecycle::state_file::JsonFile::<PortRecord>::new(dir.path().join("state").join(PORT_RECORD)).load().unwrap();
    assert_eq!(recorded_port, Some(PortRecord { port: proxy_port }), "recorded before the write");

    drop((client, session, states));
    common::eventually("core stopped with the session", || !alive(first_core)).await;
    let mut client = connect(&mut helperd, dir.path().join("run/helper.sock")).await;
    let session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(settled(&mut client).await.state(), CoreState::Stopped, "a session opening starts nothing");
    client.start_core(start()).await.unwrap();
    let second_core = settled(&mut client).await.pid;
    assert!(alive(second_core));

    let exit = terminate(helperd).await;
    drop(session);
    assert!(exit.success(), "{exit:?}");
    assert!(!alive(second_core), "core stopped with helperd");
    assert!(!dir.path().join("run/helper.sock").exists());
    let log = log(&dir.path().join("logs"), "helper");
    assert!(log.contains("helperd starting") && log.contains("bye"), "{log}");

    let mut helperd = spawn_helperd(dir.path(), &core);
    let mut client = connect(&mut helperd, dir.path().join("run/helper.sock")).await;
    let _session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(settled(&mut client).await.state(), CoreState::Stopped);
    client.start_core(start()).await.unwrap();
    let restarted = settled(&mut client).await;
    assert_eq!(restarted.state(), CoreState::Running);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());

    helperd.kill().await.unwrap();
    let mut helperd = spawn_helperd(dir.path(), &core);
    connect(&mut helperd, dir.path().join("run/helper.sock")).await;
    assert!(terminate(helperd).await.success());
}

#[tokio::test(flavor = "multi_thread")]
async fn core_output_goes_only_to_the_core_log() {
    let Some(core) = binary() else {
        eprintln!("skipped: no sing-box binary");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut helperd = spawn_helperd(dir.path(), &core);
    let mut client = connect(&mut helperd, dir.path().join("run/helper.sock")).await;
    let _session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    let start = |port: u16, outbound: &str| proto::StartRequest {
        config_json: serde_json::json!({
            "inbounds": [{"type": "mixed", "tag": "in-marker", "listen": "127.0.0.1", "listen_port": port}],
            "outbounds": [{"type": outbound}]
        })
        .to_string(),
        overrides: Some(proto::Overrides { proxy_port: free_port().into(), api_port: free_port().into(), ..Default::default() }),
        ..Default::default()
    };

    client.start_core(start(free_port(), "no-such-type")).await.unwrap();
    let rejected = settled(&mut client).await;
    assert!(rejected.last_error.contains("no-such-type"), "{rejected:?}");

    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    client.start_core(start(taken.local_addr().unwrap().port(), "direct")).await.unwrap();
    let exited = settled(&mut client).await;
    assert!(exited.last_error.contains("address already in use"), "{exited:?}");

    client.start_core(start(free_port(), "direct")).await.unwrap();
    let running = settled(&mut client).await;
    assert_eq!(running.state(), CoreState::Running, "{running:?}");
    unsafe { libc::kill(running.pid as i32, libc::SIGABRT) };
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    let crashed = loop {
        let status = statuses.next().await.unwrap().unwrap();
        if status.failure_reason() == proto::FailureReason::ExitedUnexpectedly {
            break status;
        }
    };
    assert!(crashed.last_exit.unwrap().process_output_excerpt.contains("SIGABRT"));
    assert!(terminate(helperd).await.success());

    let (helper, core) = (log(&dir.path().join("logs"), "helper"), log(&dir.path().join("logs/core"), "core"));
    for output in ["no-such-type", "address already in use", "sing-box started", "SIGABRT", "goroutine "] {
        assert!(core.contains(output), "{output}: {core}");
        assert!(!helper.contains(output), "{output}: {helper}");
    }
    assert!(helper.contains("start failed") && helper.contains("the core rejected the config") && helper.contains("core exited unexpectedly"), "{helper}");
    assert!(core.lines().all(|line| line.contains(" pid=")), "{core}");
    let state: Vec<_> = std::fs::read_dir(dir.path().join("state")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(state, ["core"]);
}

fn log(dir: &Path, prefix: &str) -> String {
    let mut logs = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.is_file());
    let log = logs.next().unwrap();
    assert!(log.file_name().unwrap().to_str().unwrap().starts_with(prefix) && logs.next().is_none(), "{}", log.display());
    std::fs::read_to_string(log).unwrap()
}
