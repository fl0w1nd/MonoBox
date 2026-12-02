//! The helperd binary as launchd runs it, minus root: own socket and directories in a temp dir.
//! Needs `.cache/bin/sing-box`; skipped otherwise.

#![cfg(target_os = "macos")]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use helper_api::proto::{self, CoreState};
use tokio::process::{Child, Command};
use tokio_stream::StreamExt;

fn binary() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/bin/sing-box");
    path.exists().then_some(path)
}

fn spawn_helperd(dir: &Path, core: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_gpui-box-helper"))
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

async fn connect(dir: &Path) -> helper_api::HelperClient<tonic::transport::Channel> {
    for _ in 0..100 {
        if let Ok(client) = helper_api::connect(dir.join("run/helper.sock")).await {
            return client;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("helperd did not come up");
}

fn alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

async fn terminate(mut helperd: Child) -> std::process::ExitStatus {
    unsafe { libc::kill(helperd.id().unwrap() as libc::pid_t, libc::SIGTERM) };
    tokio::time::timeout(Duration::from_secs(15), helperd.wait()).await.expect("exits on SIGTERM").unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_stops_the_core_and_the_next_start_waits_for_the_guis_config() {
    let Some(core) = binary() else {
        eprintln!("skipped: no sing-box binary");
        return;
    };
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipped: as root the system proxy switch writes this machine's settings");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let helperd = spawn_helperd(dir.path(), &core);
    let mut client = connect(dir.path()).await;

    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let profile = serde_json::json!({
        "inbounds": [{"type": "mixed", "listen": "127.0.0.1", "listen_port": port}],
        "outbounds": [{"type": "direct"}]
    });
    let on = proto::ApplyRequest {
        enable_system_proxy: Some(true),
        enable_tun_mode: None,
        config_json: Some(profile.to_string()),
        overrides: Some(proto::Overrides::default()),
        profile_id: String::new(),
    };
    // Without a session the switches are only recorded.
    client.apply(on.clone()).await.unwrap();
    let recorded = settled(&mut client).await;
    assert_eq!(recorded.state(), CoreState::Stopped);
    assert_eq!(recorded.desired_switches, Some(proto::Switches { system_proxy: true, tun: false }));

    let session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    client.apply(on.clone()).await.unwrap();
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

    let exit = terminate(helperd).await;
    drop(session);
    assert!(exit.success(), "{exit:?}");
    assert!(!alive(first_core), "core stopped with helperd");
    assert!(!dir.path().join("run/helper.sock").exists());
    let log = std::fs::read_dir(dir.path().join("logs")).unwrap().next().unwrap().unwrap().path();
    let log = std::fs::read_to_string(log).unwrap();
    assert!(log.contains("helperd starting") && log.contains("bye"), "{log}");

    // launchd restarts helperd (KeepAlive, reboot): the switches are kept, and the core stays down
    // until a GUI opens a session and sends its config.
    let helperd = spawn_helperd(dir.path(), &core);
    let mut client = connect(dir.path()).await;
    // The exit was clean; the takeover failure ended when the core stopped, and is kept however
    // short.
    assert_eq!(recorded_kinds(&mut client).await, [proto::EventKind::SystemProxyFailed]);
    let _session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    let waiting = settled(&mut client).await;
    assert_eq!(waiting.state(), CoreState::Stopped, "a session opening starts nothing");
    assert_eq!(waiting.desired_switches, Some(proto::Switches { system_proxy: true, tun: false }));
    client.apply(proto::ApplyRequest { enable_system_proxy: None, ..on }).await.unwrap();
    let restarted = settled(&mut client).await;
    assert_eq!(restarted.state(), CoreState::Running);
    assert_ne!(restarted.pid, first_core);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());

    // Both switches off is remembered: the next helperd start stays stopped.
    client.apply(proto::ApplyRequest { enable_system_proxy: Some(false), enable_tun_mode: Some(false), ..Default::default() }).await.unwrap();
    assert_eq!(settled(&mut client).await.state(), CoreState::Stopped);
    assert!(terminate(helperd).await.success());
    let helperd = spawn_helperd(dir.path(), &core);
    let mut client = connect(dir.path()).await;
    let _session = client.open_gui_session(proto::Empty {}).await.unwrap().into_inner();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut statuses = client.watch_status(proto::Empty {}).await.unwrap().into_inner();
    assert_eq!(statuses.next().await.unwrap().unwrap().state(), CoreState::Stopped);

    // A helperd killed while serving is recorded by the next one.
    let mut helperd = helperd;
    helperd.kill().await.unwrap();
    let helperd = spawn_helperd(dir.path(), &core);
    let mut client = connect(dir.path()).await;
    let kinds = recorded_kinds(&mut client).await;
    assert_eq!(kinds[0], proto::EventKind::HelperExitedUnexpectedly, "{kinds:?}");
    assert!(terminate(helperd).await.success());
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

async fn recorded_kinds(client: &mut helper_api::HelperClient<tonic::transport::Channel>) -> Vec<proto::EventKind> {
    let mut recorded = client.watch_events(proto::Empty {}).await.unwrap().into_inner();
    recorded.next().await.unwrap().unwrap().items.iter().map(|item| item.kind()).collect()
}
