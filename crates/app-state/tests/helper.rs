#[path = "support/helperd.rs"]
mod helperd;

use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::Ordering;
use std::time::Duration;

use app_state::ErrorKind;
use app_state::helper::{Connection, Helper, Mismatch, Requirement, RunConfig};
use app_state::installer::{BundleCheck, CORE, HELPER};
use app_state::profiles::{Checked, DEFAULT_ID, Overrides, Profiles, Settings, Source};
use helper_api::proto::{self, Empty};
use helperd::{MockHelperd, Seen, Write, transport};
use tonic::Status;

fn spawn(endpoint: PathBuf, bundle: Option<BundleCheck>) -> Helper {
    static ISOLATED: Once = Once::new();
    ISOLATED.call_once(|| {
        // SAFETY: std, Apple's libc and Win32 serialize environment access, and these variables are never written again.
        unsafe {
            std::env::set_var("MONOBOX_SANDBOX", "1");
            std::env::set_var("MONOBOX_DATA_DIR", std::env::temp_dir().join("monobox-helper-tests"));
        }
    });
    Helper::spawn(&tokio::runtime::Handle::current(), endpoint, bundle)
}

async fn until(what: &str, check: impl Fn() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn is_connected(helper: &Helper) -> bool {
    matches!(*helper.connection().borrow(), Connection::Connected { .. })
}

fn dns_error(helper: &Helper) -> Option<String> {
    helper.system_dns().borrow().as_ref().map(|state| state.apply_error.clone())
}

fn proxy_applied(helper: &Helper) -> Option<usize> {
    helper.system_proxy().borrow().as_ref().map(|s| s.applied.len())
}

fn core_state(helper: &Helper) -> Option<proto::CoreState> {
    match &*helper.connection().borrow() {
        Connection::Connected { status, .. } => Some(status.state()),
        _ => None,
    }
}

fn config(text: &str) -> RunConfig {
    RunConfig { config_json: text.into(), overrides: Overrides { proxy_port: 2080, ..Default::default() }, profile_id: DEFAULT_ID }
}

fn start(tun: bool, system_proxy: bool, config: &str) -> Write {
    Write::Start { tun, system_proxy, config: config.to_owned() }
}

fn writes(seen: &Seen) -> Vec<Write> {
    seen.writes.lock().unwrap().clone()
}

async fn connected(seen: &Seen) -> (tempfile::TempDir, MockHelperd, Helper) {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let helperd = MockHelperd::start(&socket, seen);
    let helper = spawn(socket, None);
    until("connected", || is_connected(&helper)).await;
    (dir, helperd, helper)
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnects_and_sends_nothing_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let socket: PathBuf = transport::endpoint(dir.path());
    let seen = Seen::new();
    let helper = spawn(socket.clone(), None);

    until("not installed", || *helper.connection().borrow() == Connection::EndpointMissing).await;
    assert_eq!(helper.start(config("a"), false, true).await.unwrap_err().kind(), &ErrorKind::HelperNotConnected);
    let idle_proxy = if cfg!(windows) { Some(0) } else { None };
    until("proxy initialized", || proxy_applied(&helper) == idle_proxy).await;

    let helperd = MockHelperd::start(&socket, &seen);
    until("connected", || is_connected(&helper)).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1, "a session is held while connected");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(writes(&seen), [], "the start refused while not connected is not sent later");

    helper.start(config("a"), false, true).await.unwrap();
    seen.status.send_modify(|status| status.state = proto::CoreState::Running.into());
    seen.proxy.send_replace(proto::SystemProxyState { applied: vec!["Wi-Fi".into()], ..Default::default() });
    assert_eq!(helper.working_directory().await.unwrap().size_bytes, 4096);

    let applied_proxy = if cfg!(windows) { Some(0) } else { Some(1) };
    until("running", || core_state(&helper) == Some(proto::CoreState::Running) && proxy_applied(&helper) == applied_proxy).await;
    seen.dns.send_replace(proto::SystemDnsState { apply_error: "denied".into(), ..Default::default() });
    let failed_dns = (!cfg!(windows)).then(|| "denied".to_owned());
    until("system DNS state", || dns_error(&helper) == failed_dns).await;
    let output = |first_seq, lines: &[&str]| proto::StartupOutput { invocation_id: 7, first_seq, lines: lines.iter().map(|l| (*l).to_owned()).collect() };
    seen.startup.send_modify(|all| all.push(output(0, &["INFO[0000] a"])));
    seen.startup.send_modify(|all| all.push(output(1, &["INFO[0001] b"])));
    until("startup output", || helper.startup_output().borrow().lines().len() == 2).await;
    helperd.kill(&socket).await;
    until("noticed", || !is_connected(&helper) && proxy_applied(&helper) == idle_proxy && dns_error(&helper).is_none()).await;
    until("startup output forgotten", || helper.startup_output().borrow().invocation_id == 0).await;
    let after = Seen::new();
    let _helperd = MockHelperd::start(&socket, &after);
    until("reconnected", || is_connected(&helper)).await;
    until("session opened again", || after.sessions.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(writes(&after), [], "nothing is replayed on a new connection");
    assert_eq!(core_state(&helper), Some(proto::CoreState::Stopped));
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_a_running_config_past_the_default_message_limit() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    let error = helper.running_config().await.unwrap_err();
    assert_eq!((error.kind(), error.detail()), (&ErrorKind::CoreNotRunning, None));

    let large = format!("{{\"outbounds\": [{}]}}", vec![r#"{"type": "direct"}"#; 300_000].join(","));
    assert!(large.len() > 4 << 20);
    let running = proto::RunningConfig { profile_id: "1".into(), config_json: large.clone(), runtime_json: large, invocation_id: 7 };
    *seen.running_config.lock().unwrap() = Some(running.clone());
    assert_eq!(helper.running_config().await.unwrap(), running);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_carries_its_config_switches_and_profile() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.start(config("a"), false, true).await.unwrap();
    helper.start(config("b"), true, false).await.unwrap();
    helper.stop().await.unwrap();
    helper.clear_working_directory_contents().await.unwrap();
    assert_eq!(writes(&seen), [start(false, true, "a"), start(true, false, "b"), Write::StopCore, Write::Clean]);
    let id = DEFAULT_ID.to_string();
    assert_eq!(*seen.profile_ids.lock().unwrap(), [id.clone(), id]);
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn the_system_proxy_switch_goes_to_helperd_alone() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    let error = helper.set_system_proxy(true).await.unwrap_err();
    assert_eq!((error.kind(), error.detail()), (&ErrorKind::CoreNotRunning, None));
    helper.start(config("a"), true, false).await.unwrap();
    helper.set_system_proxy(true).await.unwrap();
    helper.set_system_proxy(false).await.unwrap();
    assert_eq!(writes(&seen), [Write::SystemProxy(true), start(true, false, "a"), Write::SystemProxy(true), Write::SystemProxy(false)]);
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn a_leftover_proxy_error_is_dismissed_by_helperd() {
    let seen = Seen::new();
    seen.proxy.send_replace(proto::SystemProxyState { leftover_cleanup_error: "denied".into(), ..Default::default() });
    let (_dir, _helperd, helper) = connected(&seen).await;
    let error = || helper.system_proxy().borrow().as_ref().map(|state| state.leftover_cleanup_error.clone());
    until("reported", || error().as_deref() == Some("denied")).await;
    helper.dismiss_leftover_proxy_error().await.unwrap();
    until("dismissed", || error().as_deref() == Some("")).await;
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn the_system_proxy_switch_while_not_connected_fails() {
    let dir = tempfile::tempdir().unwrap();
    let helper = spawn(transport::endpoint(dir.path()), None);
    until("not installed", || *helper.connection().borrow() == Connection::EndpointMissing).await;
    assert_eq!(helper.set_system_proxy(true).await.unwrap_err().kind(), &ErrorKind::HelperNotConnected);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_start_returns_helperds_error() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    let error = helper.start(config("refused"), false, true).await.unwrap_err();
    assert_eq!(error.detail(), Some("no GUI session is open"));
    helper.start(config("a"), false, true).await.unwrap();
    assert_eq!(writes(&seen), [start(false, true, "refused"), start(false, true, "a")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_runs_the_profile_as_it_is_on_disk() {
    let data = tempfile::tempdir().unwrap();
    let mut profiles = Profiles::open(data.path()).unwrap();
    let id = profiles.create("a", Source::Local, &Checked::new("{}".into()).unwrap()).unwrap();
    let settings = Settings { selected_profile_id: Some(id), ..Settings::default() };
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.start(profiles.run_config(&settings).unwrap(), false, true).await.unwrap();
    std::fs::write(profiles.content_path(id), r#"{"log": {}}"#).unwrap();
    helper.start(profiles.run_config(&settings).unwrap(), false, true).await.unwrap();
    assert_eq!(writes(&seen), [start(false, true, "{}"), start(false, true, r#"{"log": {}}"#)]);
    assert_eq!(*seen.profile_ids.lock().unwrap(), [id.to_string(), id.to_string()]);
    std::fs::remove_file(profiles.content_path(id)).unwrap();
    assert!(profiles.run_config(&settings).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_go_in_the_order_they_were_made() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    seen.gate.send_replace(false);
    let first = helper.start(config("a"), false, true);
    until("in flight", || writes(&seen).len() == 1).await;
    let stop = helper.stop();
    let second = helper.start(config("b"), true, false);
    let clean = helper.clear_working_directory_contents();
    let third = helper.start(config("c"), false, true);
    seen.gate.send_replace(true);
    let (third, clean, second, stop, first) = tokio::join!(third, clean, second, stop, first);
    assert_eq!((first, stop, second, third), (Ok(()), Ok(()), Ok(()), Ok(())));
    assert!(clean.is_ok());
    assert_eq!(writes(&seen), [start(false, true, "a"), Write::StopCore, start(true, false, "b"), Write::Clean, start(false, true, "c")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_in_flight_across_a_reconnect_is_not_sent_again() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    seen.gate.send_replace(false);
    let first = helper.start(config("a"), false, true);
    until("in flight", || writes(&seen).len() == 1).await;
    seen.status_end.send_replace(());
    until("reconnected", || seen.status_opens.load(Ordering::SeqCst) == 2 && is_connected(&helper)).await;
    let stop = helper.stop();
    seen.gate.send_replace(true);
    first.await.unwrap();
    stop.await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(writes(&seen), [start(false, true, "a"), Write::StopCore]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_leaves_the_writer_going_and_a_stop_core_ends_it() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    helper.stop().await.unwrap();
    helper.start(config("a"), false, true).await.unwrap();
    *seen.stop_core_error.lock().unwrap() = Some("busy".into());
    assert_eq!(helper.stop_core().await.unwrap_err().detail(), Some("busy"));
    helper.start(config("b"), false, true).await.unwrap();
    *seen.stop_core_error.lock().unwrap() = None;
    helper.stop_core().await.unwrap();
    assert_eq!(helper.start(config("c"), false, true).await.unwrap_err().detail(), Some("the request queue is closed"));
    assert_eq!(helper.stop().await.unwrap_err().detail(), Some("the request queue is closed"));
    assert_eq!(
        writes(&seen),
        [Write::StopCore, start(false, true, "a"), Write::StopCore, start(false, true, "b"), Write::StopCore]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_leaves_the_system_proxy_or_dns_fails_and_can_be_tried_again() {
    let seen = Seen::new();
    let (_dir, _helperd, helper) = connected(&seen).await;
    let failure = |setting: proto::SystemSetting, error: &str| proto::CleanupFailure { setting: setting.into(), error: error.into() };
    *seen.cleanup_failures.lock().unwrap() = vec![
        failure(proto::SystemSetting::SystemProxy, "SCPreferencesCommitChanges failed"),
        failure(proto::SystemSetting::SystemDns, "SCDynamicStoreRemoveValue failed"),
    ];
    let error = helper.stop().await.unwrap_err();
    assert_eq!((error.kind(), error.detail()), (&ErrorKind::SystemProxyCleanupFailed, Some("SCPreferencesCommitChanges failed")));
    seen.cleanup_failures.lock().unwrap().remove(0);
    let error = helper.stop_core().await.unwrap_err();
    assert_eq!((error.kind(), error.detail()), (&ErrorKind::SystemDnsCleanupFailed, Some("SCDynamicStoreRemoveValue failed")));
    seen.cleanup_failures.lock().unwrap().clear();
    helper.stop_core().await.unwrap();
    assert_eq!(writes(&seen), [Write::StopCore, Write::StopCore, Write::StopCore]);
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_core_while_not_connected_fails() {
    let dir = tempfile::tempdir().unwrap();
    let helper = spawn(transport::endpoint(dir.path()), None);
    until("not installed", || *helper.connection().borrow() == Connection::EndpointMissing).await;
    assert!(helper.stop().await.is_err());
    assert!(helper.stop_core().await.is_err());
}

#[cfg(not(windows))]
async fn proxy_resubscribes(end: Result<(), Status>) {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new();
    *seen.proxy_end.lock().unwrap() = Some(end);
    let _helperd = MockHelperd::start(&socket, &seen);
    let helper = spawn(socket, None);
    until("proxy resubscribed", || seen.proxy_opens.load(Ordering::SeqCst) == 2 && proxy_applied(&helper) == Some(0)).await;
    assert!(is_connected(&helper));
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1);
    seen.proxy.send_replace(proto::SystemProxyState { applied: vec!["Wi-Fi".into()], ..Default::default() });
    until("proxy update", || proxy_applied(&helper) == Some(1)).await;
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn system_proxy_stream_resubscribes_after_a_clean_end() {
    proxy_resubscribes(Ok(())).await;
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn system_proxy_stream_resubscribes_after_an_error() {
    proxy_resubscribes(Err(Status::unavailable("stream ended"))).await;
}

fn info(executable_sha256: &str, core_sha256: &str) -> proto::Info {
    proto::Info { pid: 1, executable_sha256: executable_sha256.into(), core_sha256: core_sha256.into() }
}

#[test]
fn helperd_must_run_the_shipped_helper_and_core() {
    let requirement = Requirement { helper_sha256: "build".into(), core_sha256: "core".into() };
    assert_eq!(requirement.check(&info("build", "core")), Ok(()));
    assert_eq!(requirement.check(&info("another build", "core")), Err(Mismatch::Helper));
    assert_eq!(requirement.check(&info("", "core")), Err(Mismatch::Helper), "a helper hash helperd could not read");
    assert_eq!(requirement.check(&info("build", "older core")), Err(Mismatch::Core));
    assert_eq!(requirement.check(&info("build", "")), Err(Mismatch::Core));
}

fn bundle(dir: &Path) -> (PathBuf, String, String) {
    let shipped = dir.join("shipped");
    std::fs::create_dir_all(&shipped).unwrap();
    std::fs::write(shipped.join(HELPER), "bundled helper").unwrap();
    std::fs::write(shipped.join(CORE), "bundled core").unwrap();
    let hash = |name| helper_api::executable_sha256(&shipped.join(name)).unwrap();
    let (helper, core) = (hash(HELPER), hash(CORE));
    (shipped, helper, core)
}

#[test]
fn bundle_checks_read_what_the_bundle_ships() {
    let dir = tempfile::tempdir().unwrap();
    let (shipped, helper, core) = bundle(dir.path());
    let check = BundleCheck::new(shipped.clone());
    assert_eq!(check.read(), Ok(Requirement { helper_sha256: helper, core_sha256: core }));

    std::fs::remove_file(shipped.join(HELPER)).unwrap();
    assert!(check.read().unwrap_err().contains(HELPER));
    std::fs::create_dir(shipped.join(HELPER)).unwrap();
    assert!(check.read().is_err());
    std::fs::remove_dir(shipped.join(HELPER)).unwrap();
    std::fs::write(shipped.join(HELPER), "bundled helper").unwrap();
    std::fs::remove_file(shipped.join(CORE)).unwrap();
    assert!(check.read().unwrap_err().contains(CORE));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helperd_of_another_build_or_core_gets_no_session_until_the_bundled_one_runs() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let (shipped, helper_sha256, core_sha256) = bundle(dir.path());
    let seen = Seen::new();
    let old = MockHelperd::of_build(&socket, &seen, "old", &core_sha256);
    let helper = spawn(socket.clone(), Some(BundleCheck::new(shipped)));
    until("outdated", || *helper.connection().borrow() == Connection::Mismatch).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0);
    assert_eq!(helper.stop().await.unwrap_err(), ErrorKind::HelperNotConnected.into());
    old.kill(&socket).await;

    let checked = seen.infos.load(Ordering::SeqCst);
    let other_core = MockHelperd::of_build(&socket, &seen, &helper_sha256, "another core");
    until("the other core checked twice", || seen.infos.load(Ordering::SeqCst) > checked + 1).await;
    assert_eq!(*helper.connection().borrow(), Connection::Mismatch);
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0);
    other_core.kill(&socket).await;

    let _helperd = MockHelperd::of_build(&socket, &seen, &helper_sha256, &core_sha256);
    until("connected", || is_connected(&helper)).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_bundle_opens_no_session() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new();
    let _helperd = MockHelperd::start(&socket, &seen);
    let helper = spawn(socket.clone(), Some(BundleCheck::new(dir.path().join("missing"))));
    until("unreachable", || matches!(&*helper.connection().borrow(), Connection::Unreachable(e) if e.starts_with("reading the bundled helper"))).await;
    assert_eq!(seen.sessions.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_never_reaches_the_next_helperd_on_the_same_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let socket = transport::endpoint(dir.path());
    let seen = Seen::new();
    let first = MockHelperd::start(&socket, &seen);
    let mut client = helper_api::connect(&socket).await.unwrap();
    client.get_info(Empty {}).await.unwrap();
    first.kill(&socket).await;
    let next = Seen::new();
    let _next = MockHelperd::start(&socket, &next);
    for _ in 0..3 {
        assert!(client.get_info(Empty {}).await.is_err());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(client.open_gui_session(Empty {}).await.is_err());
    assert_eq!(next.sessions.load(Ordering::SeqCst), 0);
}
