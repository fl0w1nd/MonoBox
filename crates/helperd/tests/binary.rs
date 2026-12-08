//! The helperd binary as launchd runs it, minus root: own socket and directories in a temp dir.
//! Needs `.cache/bin/sing-box`; skipped otherwise.

#![cfg(target_os = "macos")]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use helper_api::proto::{self, CoreState};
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

    // Without root the settings cannot be written: the open event says why, nothing is left over.
    let mut recorded = client.watch_events(proto::Empty {}).await.unwrap().into_inner();
    let failed = loop {
        let items = recorded.next().await.unwrap().unwrap().items;
        if let Some(failed) = items.into_iter().find(|item| item.end_time_ms.is_none() && item.kind() == proto::EventKind::SystemProxyFailed) {
            break failed;
        }
    };
    assert_eq!(failed.operation(), proto::Operation::Apply);
    assert!(failed.detail.contains("SCPreferencesLock"), "{failed:?}");
    assert!(!dir.path().join("state/proxy-journal.json").exists());

    drop((client, session, recorded));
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
    let log = std::fs::read_dir(dir.path().join("logs")).unwrap().next().unwrap().unwrap().path();
    let log = std::fs::read_to_string(log).unwrap();
    assert!(log.contains("helperd starting") && log.contains("bye"), "{log}");

    let mut helperd = spawn_helperd(dir.path(), &core);
    let mut client = connect(&mut helperd, dir.path().join("run/helper.sock")).await;
    // The exit was clean; the takeover failure ended when the core stopped, and is kept however
    // short.
    let kinds = recorded_kinds(&mut client).await;
    assert!(!kinds.is_empty() && kinds.iter().all(|kind| *kind == proto::EventKind::SystemProxyFailed), "{kinds:?}");
    let _session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(settled(&mut client).await.state(), CoreState::Stopped);
    client.start_core(start()).await.unwrap();
    let restarted = settled(&mut client).await;
    assert_eq!(restarted.state(), CoreState::Running);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());

    // A helperd killed while serving is recorded by the next one.
    helperd.kill().await.unwrap();
    let mut helperd = spawn_helperd(dir.path(), &core);
    let mut client = connect(&mut helperd, dir.path().join("run/helper.sock")).await;
    let kinds = recorded_kinds(&mut client).await;
    assert_eq!(kinds[0], proto::EventKind::HelperExitedUnexpectedly, "{kinds:?}");
    assert!(terminate(helperd).await.success());
}

async fn recorded_kinds(client: &mut helper_api::HelperClient<tonic::transport::Channel>) -> Vec<proto::EventKind> {
    let mut recorded = client.watch_events(proto::Empty {}).await.unwrap().into_inner();
    recorded.next().await.unwrap().unwrap().items.iter().map(|item| item.kind()).collect()
}
