//! Supervisor behavior against a fake sing-box. A profile picks the fake's behavior through the
//! tag of its first outbound: "ok", "bad-check", "dies-on-start", "never-ready", "slow-ready"
//! (answers 2 s after spawning), "ignores-sigterm", "no-tun" (dies on start with a tun inbound).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lifecycle::supervisor::{
    ApiEndpoint, CoreLauncher, CoreProcess, CoreState, DnsMode, DownReason, Error, ExitInfo, Handle, Hooks, Intent, Overrides, Policy,
    Status, Supervisor,
};
use lifecycle::state_file::JsonFile;
use serde_json::Value;
use tokio::sync::watch;

#[derive(Default)]
struct World {
    next_pid: u32,
    /// Live processes by API port.
    by_port: HashMap<u16, Proc>,
    checks: usize,
    signals: Vec<(u32, &'static str)>,
}

#[derive(Clone)]
struct Proc {
    pid: u32,
    behavior: String,
    spawned: tokio::time::Instant,
    exit: Arc<watch::Sender<Option<ExitInfo>>>,
}

impl Proc {
    fn exit(&self, code: Option<i32>, signal: Option<i32>, stderr: &str) {
        self.exit.send_if_modified(|slot| {
            let first = slot.is_none();
            if first {
                *slot = Some(ExitInfo { code, signal, stderr_tail: stderr.into() });
            }
            first
        });
    }
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<World>>);

impl Fake {
    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
    fn live(&self, pid: u32) -> bool {
        self.world().by_port.values().any(|p| p.pid == pid && p.exit.borrow().is_none())
    }
    /// The core dies on its own, like a panic.
    fn crash(&self, pid: u32) {
        let proc = self.world().by_port.values().find(|p| p.pid == pid).cloned().unwrap();
        proc.exit(Some(2), None, "panic: boom");
    }
}

fn behavior(runtime_config: &str) -> String {
    let config: Value = serde_json::from_str(runtime_config).unwrap();
    let tun = config["inbounds"].as_array().is_some_and(|inbounds| inbounds.iter().any(|i| i["type"] == "tun"));
    match config["outbounds"][0]["tag"].as_str().unwrap_or("ok") {
        "no-tun" if tun => "dies-on-start".into(),
        tag => tag.to_owned(),
    }
}

fn api_port(runtime_config: &str) -> u16 {
    let config: Value = serde_json::from_str(runtime_config).unwrap();
    let api = config["services"].as_array().unwrap().iter().find(|s| s["type"] == "api").unwrap();
    api["listen_port"].as_u64().unwrap() as u16
}

impl CoreLauncher for Fake {
    type Process = FakeProcess;

    async fn check(&self, runtime_config: &str) -> Result<(), String> {
        self.world().checks += 1;
        match behavior(runtime_config).as_str() {
            "bad-check" => Err("outbound[0]: unknown type".into()),
            _ => Ok(()),
        }
    }

    async fn spawn(&self, runtime_config: &str) -> Result<FakeProcess, String> {
        let mut world = self.world();
        world.next_pid += 1;
        let (tx, rx) = watch::channel(None);
        let proc = Proc {
            pid: 1000 + world.next_pid,
            behavior: behavior(runtime_config),
            spawned: tokio::time::Instant::now(),
            exit: Arc::new(tx),
        };
        if proc.behavior == "dies-on-start" {
            proc.exit(Some(1), None, "FATAL[0000] start service: listen tcp 127.0.0.1:2080: bind: address already in use");
        }
        world.by_port.insert(api_port(runtime_config), proc.clone());
        Ok(FakeProcess { proc, rx, fake: self.clone() })
    }

    async fn probe(&self, endpoint: &ApiEndpoint) -> Result<String, String> {
        assert_eq!(endpoint.secret.len(), 48);
        match self.world().by_port.get(&endpoint.port) {
            Some(p) if p.behavior == "slow-ready" && p.spawned.elapsed() < Duration::from_secs(2) => Err("connection refused".into()),
            Some(p) if p.exit.borrow().is_none() && p.behavior != "never-ready" => Ok("1.14.0-fake".into()),
            _ => Err("connection refused".into()),
        }
    }
}

struct FakeProcess {
    proc: Proc,
    rx: watch::Receiver<Option<ExitInfo>>,
    fake: Fake,
}

impl CoreProcess for FakeProcess {
    fn pid(&self) -> u32 {
        self.proc.pid
    }
    async fn wait(&mut self) -> ExitInfo {
        self.rx.wait_for(Option::is_some).await.unwrap().clone().unwrap()
    }
    fn terminate(&mut self) {
        self.fake.world().signals.push((self.proc.pid, "TERM"));
        if self.proc.behavior != "ignores-sigterm" {
            self.proc.exit(Some(0), None, "");
        }
    }
    fn kill(&mut self) {
        self.fake.world().signals.push((self.proc.pid, "KILL"));
        self.proc.exit(None, Some(9), "");
    }
}

#[derive(Clone, Default)]
struct Downs(Arc<Mutex<Vec<(DownReason, u64)>>>);

impl Hooks for Downs {
    fn core_going_down(&mut self, reason: DownReason, generation: u64) {
        self.0.lock().unwrap().push((reason, generation));
    }
}

impl Downs {
    fn take(&self) -> Vec<DownReason> {
        self.take_with_generations().into_iter().map(|(reason, _)| reason).collect()
    }
    fn take_with_generations(&self) -> Vec<(DownReason, u64)> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// Preferred system proxy port; whether it is free on this machine does not matter to most tests.
const PORT: u16 = 7890;

fn prefer(proxy_port: u16) -> Overrides {
    Overrides { proxy_port, ..Default::default() }
}

fn profile(behavior: &str) -> String {
    format!(r#"{{"outbounds": [{{"type": "direct", "tag": "{behavior}"}}]}}"#)
}

fn policy() -> Policy {
    Policy {
        ready_timeout: Duration::from_secs(5),
        probe_interval: Duration::from_millis(100),
        stop_timeout: Duration::from_secs(3),
    }
}

struct Harness {
    fake: Fake,
    downs: Downs,
    handle: Handle,
    dir: tempfile::TempDir,
}

impl Harness {
    fn new() -> Self {
        Self::in_dir(tempfile::tempdir().unwrap())
    }
    fn in_dir(dir: tempfile::TempDir) -> Self {
        let (fake, downs) = (Fake::default(), Downs::default());
        let handle = Supervisor::spawn(fake.clone(), downs.clone(), policy(), dir.path(), dir.path().join("core"));
        Self { fake, downs, handle, dir }
    }
    fn status(&self) -> Status {
        self.handle.status().borrow().clone()
    }
    fn intent(&self) -> Intent {
        JsonFile::<Intent>::new(self.dir.path().join("intent.json")).load().unwrap().unwrap_or_default()
    }
    async fn wait_state(&self, want: impl Fn(&CoreState) -> bool) -> Status {
        self.wait_status(|s| want(&s.state)).await
    }
    async fn wait_status(&self, want: impl Fn(&Status) -> bool) -> Status {
        let mut rx = self.handle.status();
        tokio::time::timeout(Duration::from_secs(120), rx.wait_for(|s| want(s)))
            .await
            .expect("state reached")
            .unwrap()
            .clone()
    }
}

#[tokio::test(start_paused = true)]
async fn start_brings_the_core_up_with_fresh_credentials() {
    let h = Harness::new();
    let status = h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    assert_eq!(status.state, CoreState::Started);
    assert_eq!(status.generation, 1);
    assert_eq!(status.core_version.as_deref(), Some("1.14.0-fake"));
    let first = status.endpoint.clone().unwrap();
    assert!(h.fake.live(status.pid.unwrap()));
    assert_eq!(h.intent(), Intent { running: true, last_good: Some(profile("ok")), overrides: Some(prefer(PORT)) });

    let again = h.handle.restart().await.unwrap();
    assert_eq!(again.generation, 2);
    let second = again.endpoint.unwrap();
    assert_ne!(first.secret, second.secret);
    assert!(!h.fake.live(status.pid.unwrap()), "old process stopped");
    assert_eq!(h.downs.take(), [DownReason::Replace]);
}

#[tokio::test(start_paused = true)]
async fn failed_check_leaves_the_running_core_alone() {
    let h = Harness::new();
    let running = h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    assert!(matches!(h.handle.start(profile("bad-check"), prefer(PORT)).await, Err(Error::Check(_))));
    let status = h.status();
    assert_eq!(status.state, CoreState::Started);
    assert_eq!(status.pid, running.pid);
    assert!(h.fake.live(running.pid.unwrap()));
    assert!(h.downs.take().is_empty());
    assert_eq!(h.intent().last_good, Some(profile("ok")));
}

#[tokio::test(start_paused = true)]
async fn replacement_that_fails_rolls_back_to_the_last_good_config() {
    let h = Harness::new();
    let old = h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    let error = h.handle.start(profile("dies-on-start"), prefer(PORT)).await.unwrap_err();
    assert!(matches!(&error, Error::Start(m) if m.contains("address already in use")), "{error}");

    let status = h.status();
    assert_eq!(status.state, CoreState::Started, "running the last good config again");
    assert_eq!(status.generation, 3);
    assert_ne!(status.pid, old.pid);
    assert!(status.last_error.unwrap().contains("address already in use"));
    assert_eq!(h.intent().last_good, Some(profile("ok")));
    // The old core (1) is replaced, the new one (2) fails, the rollback is 3.
    assert_eq!(h.downs.take_with_generations(), [(DownReason::Replace, 1), (DownReason::Exited, 2)]);
}

#[tokio::test(start_paused = true)]
async fn turning_tun_on_that_fails_rolls_back_to_tun_off() {
    let h = Harness::new();
    h.handle.start(profile("no-tun"), prefer(PORT)).await.unwrap();
    let mut tun = prefer(PORT);
    tun.tun.enabled = true;
    assert!(matches!(h.handle.start(profile("no-tun"), tun).await, Err(Error::Start(_))));

    let status = h.status();
    assert_eq!(status.state, CoreState::Started, "running without tun again");
    assert_eq!(status.generation, 3);
    assert!(!status.overrides.unwrap().tun.enabled);
    assert_eq!(status.tun, None);
    assert_eq!(h.intent().overrides, Some(prefer(PORT)));
}

#[tokio::test(start_paused = true)]
async fn tun_on_reports_the_kept_inbound() {
    let h = Harness::new();
    let mut tun = prefer(PORT);
    tun.tun.enabled = true;
    let status = h.handle.start(profile("ok"), tun.clone()).await.unwrap();
    let facts = status.tun.unwrap();
    assert_eq!(facts.tag.as_deref(), Some("tun-in"));
    assert_eq!(facts.dns_address, ["172.19.0.2", "fdfe:dcba:9876::2"]);
    assert_eq!(h.intent().overrides, Some(tun));
}

#[tokio::test(start_paused = true)]
async fn a_tun_address_without_room_for_dns_leaves_the_running_core_alone() {
    let h = Harness::new();
    let running = h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    for address in [&["172.19.0.1/32"][..], &["fdfe:dcba:9876::1/128"]] {
        let mut tun = prefer(PORT);
        tun.tun.enabled = true;
        tun.tun.address = address.iter().map(|a| a.to_string()).collect();
        assert!(matches!(h.handle.start(profile("ok"), tun).await, Err(Error::Config(_))), "{address:?}");
    }
    let status = h.status();
    assert_eq!((status.state, status.generation, status.pid), (CoreState::Started, running.generation, running.pid));

    let mut tun = prefer(PORT);
    tun.tun.enabled = true;
    tun.tun.address = vec!["172.19.0.1/32".into(), "fdfe:dcba:9876::1/126".into()];
    assert_eq!(h.handle.start(profile("ok"), tun.clone()).await.unwrap().tun.unwrap().dns_address, ["fdfe:dcba:9876::2"]);
    tun.tun.address = vec!["172.19.0.1/32".into()];
    tun.tun.dns_mode = Some(DnsMode::Disabled);
    assert!(h.handle.start(profile("ok"), tun).await.unwrap().tun.unwrap().dns_address.is_empty());
}

#[tokio::test(start_paused = true)]
async fn first_start_failure_is_fatal_with_stderr() {
    let h = Harness::new();
    assert!(h.handle.start(profile("dies-on-start"), prefer(PORT)).await.is_err());
    let status = h.status();
    assert_eq!(status.state, CoreState::Fatal);
    assert!(status.last_exit.unwrap().stderr_tail.contains("bind"));
    assert!(!status.crashed, "a failed start, not a crash");
    assert!(status.last_error.unwrap().contains("address already in use"), "its last line names the cause");
    assert_eq!(h.intent(), Intent::default(), "nothing became last good");
}

#[tokio::test(start_paused = true)]
async fn a_crash_is_final_and_clears_the_running_intent() {
    let h = Harness::new();
    let first = h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();

    h.fake.crash(first.pid.unwrap());
    let crashed = h.wait_state(|s| *s == CoreState::Fatal).await;
    assert_eq!(crashed.last_error.as_deref(), Some("核心已退出，退出码 2"), "the reason only");
    assert!(crashed.last_exit.as_ref().unwrap().stderr_tail.contains("panic: boom"));
    assert!(crashed.crashed);
    assert!(crashed.endpoint.is_none());
    assert_eq!(h.downs.take(), [DownReason::Exited]);
    assert!(!h.intent().running, "a later helperd start does not bring it back");
    assert_eq!(h.intent().last_good, Some(profile("ok")), "Restart still can");

    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(h.status().state, CoreState::Fatal);
    assert_eq!(h.status().generation, 1, "nothing was started on its own");

    let restarted = h.handle.restart().await.unwrap();
    assert_eq!((restarted.state, restarted.generation), (CoreState::Started, 2));
}

#[tokio::test(start_paused = true)]
async fn acknowledging_a_crash_clears_it_for_new_observers_and_keeps_restart_available() {
    let h = Harness::new();
    let running = h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    h.fake.crash(running.pid.unwrap());
    h.wait_state(|s| *s == CoreState::Fatal).await;
    let intent = h.intent();

    let cleared = h.handle.clear_error().await.unwrap();
    assert_eq!(cleared.state, CoreState::Stopped);
    assert!(cleared.last_error.is_none() && cleared.last_exit.is_none() && !cleared.crashed);
    assert_eq!(*h.handle.status().borrow(), cleared, "a new observer receives the cleared state");
    assert_eq!(h.intent(), intent);

    let restarted = h.handle.restart().await.unwrap();
    h.fake.crash(restarted.pid.unwrap());
    let next = h.wait_state(|s| *s == CoreState::Fatal).await;
    assert!(next.crashed && next.last_error.is_some() && next.last_exit.is_some());
    h.handle.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn acknowledging_a_check_error_preserves_the_core_and_running_intent() {
    for running in [false, true] {
        let h = Harness::new();
        if running {
            h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
        }
        let before = h.status();
        let intent = h.intent();
        assert!(matches!(h.handle.start(profile("bad-check"), prefer(PORT)).await, Err(Error::Check(_))));
        assert!(h.status().last_error.is_some());

        let cleared = h.handle.clear_error().await.unwrap();
        assert_eq!(cleared, before);
        assert_eq!(h.intent(), intent);
        if let Some(pid) = before.pid {
            assert!(h.fake.live(pid));
        }
        assert!(h.fake.world().signals.is_empty());
        h.handle.shutdown().await;
    }
}

#[tokio::test(start_paused = true)]
async fn stop_terminates_and_records_the_intent() {
    let h = Harness::new();
    let status = h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    h.downs.take();
    h.handle.stop().await.unwrap();
    assert_eq!(h.status().state, CoreState::Stopped);
    assert!(h.status().endpoint.is_none());
    assert!(!h.fake.live(status.pid.unwrap()));
    assert_eq!(h.fake.world().signals, [(status.pid.unwrap(), "TERM")]);
    assert_eq!(h.downs.take(), [DownReason::Stop]);
    assert!(!h.intent().running);
}

#[tokio::test(start_paused = true)]
async fn core_ignoring_sigterm_is_killed_after_the_timeout() {
    let h = Harness::new();
    let status = h.handle.start(profile("ignores-sigterm"), prefer(PORT)).await.unwrap();
    let pid = status.pid.unwrap();
    let started = tokio::time::Instant::now();
    h.handle.stop().await.unwrap();
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(h.fake.world().signals, [(pid, "TERM"), (pid, "KILL")]);
    assert_eq!(h.status().last_exit.unwrap().signal, Some(9));
}

#[tokio::test(start_paused = true)]
async fn core_that_never_answers_is_killed_and_fatal() {
    let h = Harness::new();
    let error = h.handle.start(profile("never-ready"), prefer(PORT)).await.unwrap_err();
    assert!(matches!(error, Error::Start(m) if m.contains("API 就绪超时")));
    assert_eq!(h.status().state, CoreState::Fatal);
    let world = h.fake.world();
    assert_eq!(world.signals.iter().map(|s| s.1).collect::<Vec<_>>(), ["TERM"]);
}

#[tokio::test(start_paused = true)]
async fn stop_during_start_aborts_it() {
    let h = Harness::new();
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.start(profile("never-ready"), prefer(PORT)).await })
    };
    h.wait_state(|s| *s == CoreState::Starting).await;
    h.handle.stop().await.unwrap();
    assert_eq!(starting.await.unwrap(), Err(Error::Aborted));
    assert_eq!(h.status().state, CoreState::Stopped);
    assert!(!h.intent().running);
}

#[tokio::test(start_paused = true)]
async fn start_during_start_supersedes_it() {
    let h = Harness::new();
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.start(profile("never-ready"), prefer(PORT)).await })
    };
    let first = h.wait_status(|s| s.state == CoreState::Starting && s.pid.is_some()).await;
    let status = h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    assert_eq!(starting.await.unwrap(), Err(Error::Superseded));
    assert_eq!(status.state, CoreState::Started);
    assert!(!h.fake.live(first.pid.unwrap()), "superseded process terminated");
    assert_eq!(h.intent().last_good, Some(profile("ok")));
}

/// The case found on the real system: right after install, helperd is still resuming the last
/// good config when the GUI sends a new one.
#[tokio::test(start_paused = true)]
async fn gui_start_during_resume_wins_and_a_failing_one_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    JsonFile::new(dir.path().join("intent.json"))
        .save(&Intent { running: true, last_good: Some(profile("slow-ready")), overrides: None })
        .unwrap();
    let h = Harness::in_dir(dir);
    h.wait_state(|s| *s == CoreState::Starting).await;
    let status = h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    assert_eq!(status.state, CoreState::Started);
    assert_eq!(h.intent().last_good, Some(profile("ok")));

    // Same race, but the new profile cannot start: the last good one comes back.
    h.handle.shutdown().await;
    JsonFile::new(h.dir.path().join("intent.json"))
        .save(&Intent { running: true, last_good: Some(profile("slow-ready")), overrides: None })
        .unwrap();
    let h = Harness::in_dir(h.dir);
    h.wait_state(|s| *s == CoreState::Starting).await;
    assert!(matches!(h.handle.start(profile("dies-on-start"), prefer(PORT)).await, Err(Error::Start(_))));
    let status = h.status();
    assert_eq!(status.state, CoreState::Started, "fell back to the last good config");
    assert_eq!(h.intent().last_good, Some(profile("slow-ready")));
}

#[tokio::test(start_paused = true)]
async fn helperd_restart_resumes_only_what_was_running() {
    let h = Harness::new();
    h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    h.handle.shutdown().await;
    assert_eq!(h.downs.take(), [DownReason::Shutdown]);
    assert!(h.intent().running, "shutdown keeps the intent");

    let resumed = Harness::in_dir(h.dir);
    let status = resumed.wait_state(|s| *s == CoreState::Started).await;
    assert_eq!(status.generation, 1);

    resumed.handle.stop().await.unwrap();
    resumed.handle.shutdown().await;
    let stopped = Harness::in_dir(resumed.dir);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(stopped.status().state, CoreState::Stopped);
    assert_eq!(stopped.fake.world().checks, 0);
}

#[tokio::test(start_paused = true)]
async fn invalid_profile_is_rejected_before_anything_runs() {
    let h = Harness::new();
    assert!(matches!(h.handle.start("{not json".into(), prefer(PORT)).await, Err(Error::Config(_))));
    assert_eq!(h.fake.world().checks, 0);
    assert_eq!(h.status().state, CoreState::Stopped);
}

#[tokio::test(start_paused = true)]
async fn cleans_the_working_directory_only_while_stopped() {
    let h = Harness::new();
    let work = h.dir.path().join("core");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    std::fs::write(work.join("cache.db"), [0u8; 100]).unwrap();
    std::fs::write(work.join("sub/rule-set.srs"), [0u8; 20]).unwrap();
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 120);

    h.handle.start(profile("ok"), prefer(PORT)).await.unwrap();
    assert!(matches!(h.handle.clean_work_dir().await, Err(Error::Running)));
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 120, "untouched while running");

    h.handle.stop().await.unwrap();
    h.handle.clean_work_dir().await.unwrap();
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);
    assert!(work.is_dir(), "the directory itself stays");
    assert!(h.dir.path().join("intent.json").exists(), "state outside it stays");
}

/// A port something else is listening on for as long as the listener lives.
fn occupied() -> (std::net::TcpListener, u16) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

#[tokio::test(start_paused = true)]
async fn the_proxy_inbound_gets_the_preferred_port_when_free() {
    let h = Harness::new();
    let (listener, port) = occupied();
    drop(listener);
    let status = h.handle.start(profile("ok"), prefer(port)).await.unwrap();
    assert_eq!(status.proxy_port(), Some(port));
}

#[tokio::test(start_paused = true)]
async fn a_taken_preferred_port_steps_up_and_replacing_keeps_it() {
    let h = Harness::new();
    let (_listener, port) = occupied();
    let first = h.handle.start(profile("ok"), prefer(port)).await.unwrap();
    let fallback = first.proxy_port().unwrap();
    assert!(fallback > port, "the next free port up");

    let second = h.handle.start(profile("ok"), prefer(port)).await.unwrap();
    assert!(second.generation > first.generation);
    assert_eq!(second.proxy_port(), Some(fallback), "the port the replaced core gave up");
}

#[tokio::test(start_paused = true)]
async fn a_preferred_port_the_profile_uses_itself_falls_back() {
    let h = Harness::new();
    let (listener, port) = occupied();
    drop(listener);
    let own = format!(r#"{{"inbounds": [{{"type": "mixed", "listen_port": {port}}}], "outbounds": [{{"type": "direct", "tag": "ok"}}]}}"#);
    let status = h.handle.start(own, prefer(port)).await.unwrap();
    assert_ne!(status.proxy_port(), Some(port));
}

#[tokio::test(start_paused = true)]
async fn the_api_service_gets_the_settings_and_steps_around_the_proxy_port() {
    let h = Harness::new();
    let (listener, port) = occupied();
    drop(listener);
    let overrides = Overrides {
        proxy_port: port,
        api: lifecycle::supervisor::ApiOverrides { port, secret: "a".repeat(48), ..Default::default() },
        ..Default::default()
    };
    let status = h.handle.start(profile("ok"), overrides).await.unwrap();
    let endpoint = status.endpoint.clone().unwrap();
    assert_eq!(status.proxy_port(), Some(port));
    assert!(endpoint.port > port, "the proxy inbound has the port");
    assert_eq!(endpoint.secret, "a".repeat(48));
    assert_eq!(status.overrides.unwrap().api.port, endpoint.port);
}
