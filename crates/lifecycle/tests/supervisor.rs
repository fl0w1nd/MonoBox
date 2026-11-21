//! Supervisor behavior against a fake sing-box. A profile picks the fake's behavior through the
//! tag of its first outbound: "ok", "bad-check", "slow-check" (checks for 60 s), "dies-on-start",
//! "never-ready", "slow-ready" (answers 2 s after spawning), "ignores-sigterm", "no-tun" (dies on
//! start with a tun inbound).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lifecycle::supervisor::{
    ApiEndpoint, CoreLauncher, CoreProcess, CoreState, DnsMode, DownReason, Error, ExitInfo, Good, Handle, Hooks, Intent, Overrides,
    Policy, Run, Session, Status, Supervisor, Switches,
};
use lifecycle::state_file::JsonFile;
use serde_json::Value;
use tokio::sync::watch;

fn proxy_port(status: &Status) -> Option<u16> {
    status.overrides.as_ref().map(|o| o.proxy_port)
}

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
    fn behavior_of(&self, pid: u32) -> String {
        self.world().by_port.values().find(|p| p.pid == pid).unwrap().behavior.clone()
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
            "slow-check" => {
                tokio::time::sleep(Duration::from_secs(60)).await;
                Ok(())
            }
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
        let process = self.world().by_port.get(&endpoint.port).cloned();
        match process {
            Some(p) if p.behavior == "hung-probe" => std::future::pending().await,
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

const PROXY: Switches = Switches { system_proxy: true, tun: false };
const TUN: Switches = Switches { system_proxy: false, tun: true };
const BOTH: Switches = Switches { system_proxy: true, tun: true };

fn prefer(proxy_port: u16) -> Overrides {
    Overrides { proxy_port, ..Default::default() }
}

fn profile(behavior: &str) -> String {
    format!(r#"{{"outbounds": [{{"type": "direct", "tag": "{behavior}"}}]}}"#)
}

/// The target `switches`, and `behavior`'s profile on the preferred port as last good with `good`.
fn intent(switches: Switches, behavior: &str, good: Switches) -> Intent {
    Intent { switches, last_good: Some(Good { run: Run { profile: profile(behavior), overrides: prefer(PORT) }, switches: good }) }
}

fn last_good(h: &Harness) -> Option<String> {
    h.intent().last_good.map(|good| good.run.profile)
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
    _session: Option<Session>,
}

impl Harness {
    /// With a GUI session open.
    async fn new() -> Self {
        let mut h = Self::in_dir(tempfile::tempdir().unwrap());
        h._session = Some(h.handle.attach().await.unwrap());
        h
    }
    /// Without a session.
    fn in_dir(dir: tempfile::TempDir) -> Self {
        let (fake, downs) = (Fake::default(), Downs::default());
        let handle = Supervisor::spawn(fake.clone(), downs.clone(), policy(), dir.path(), dir.path().join("core"));
        Self { fake, downs, handle, dir, _session: None }
    }
    /// With the system proxy switch on.
    async fn on(&self, profile: String, overrides: Overrides) -> Result<Status, Error> {
        self.handle.apply(Some(profile), overrides, PROXY).await
    }
    async fn off(&self) -> Result<Status, Error> {
        self.handle.apply(None, Overrides::default(), Switches::OFF).await
    }
    fn status(&self) -> Status {
        self.handle.status().borrow().clone()
    }
    fn intent(&self) -> Intent {
        JsonFile::<Intent>::new(self.dir.path().join("intent.json")).load().unwrap().unwrap_or_default()
    }
    fn save_intent(dir: &tempfile::TempDir, intent: &Intent) {
        JsonFile::new(dir.path().join("intent.json")).save(intent).unwrap();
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
async fn a_switch_on_brings_the_core_up_with_fresh_credentials() {
    let h = Harness::new().await;
    let status = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    assert_eq!(status.state, CoreState::Started);
    assert_eq!((status.generation, status.switches), (1, PROXY));
    assert_eq!(status.core_version.as_deref(), Some("1.14.0-fake"));
    assert_eq!(status.tun, None);
    let first = status.endpoint.clone().unwrap();
    assert!(h.fake.live(status.pid.unwrap()));
    assert_eq!(h.intent(), intent(PROXY, "ok", PROXY));

    // The tun switch changes the runtime config: a new process.
    let again = h.handle.apply(Some(profile("ok")), prefer(PORT), BOTH).await.unwrap();
    assert_eq!((again.generation, again.switches), (2, BOTH));
    assert!(again.tun.is_some());
    let second = again.endpoint.unwrap();
    assert_ne!(first.secret, second.secret);
    assert!(!h.fake.live(status.pid.unwrap()), "old process stopped");
    assert_eq!(h.downs.take(), [DownReason::Replace]);
    assert_eq!(h.intent().switches, BOTH);
}

#[tokio::test(start_paused = true)]
async fn the_system_proxy_switch_alone_keeps_the_running_core() {
    let h = Harness::new().await;
    let running = h.handle.apply(Some(profile("ok")), prefer(PORT), BOTH).await.unwrap();
    let status = h.handle.apply(Some(profile("ok")), prefer(PORT), TUN).await.unwrap();
    assert_eq!((status.generation, status.pid, status.switches), (running.generation, running.pid, TUN));
    assert!(status.requests > running.requests);
    assert_eq!(h.intent().switches, TUN);

    // Other overrides take another process: whether the proxy listens on the LAN, the port.
    let lan = Overrides { proxy_lan: true, ..prefer(PORT) };
    assert_eq!(h.handle.apply(None, lan.clone(), BOTH).await.unwrap().generation, running.generation + 1);
    assert_eq!(h.intent().last_good.unwrap().run.overrides, lan);
    let moved = Overrides { proxy_port: PORT + 1, ..lan.clone() };
    assert_eq!(h.handle.apply(None, moved.clone(), BOTH).await.unwrap().generation, running.generation + 2);

    // So do the tun inbound's settings and the profile.
    let mut tun = moved;
    tun.tun.exclude_apns = true;
    assert_eq!(h.handle.apply(Some(profile("ok")), tun.clone(), BOTH).await.unwrap().generation, running.generation + 3);
    assert_eq!(h.handle.apply(Some(profile("slow-ready")), tun, BOTH).await.unwrap().generation, running.generation + 4);
    assert!(h.fake.world().signals.iter().all(|s| s.1 == "TERM"));
}

#[tokio::test(start_paused = true)]
async fn strict_route_changes_replace_a_running_tun_core() {
    let h = Harness::new().await;
    let mut overrides = prefer(PORT);
    let mut running = h.handle.apply(Some(profile("ok")), overrides.clone(), TUN).await.unwrap();
    for strict_route in [false, true] {
        overrides.tun.strict_route = strict_route;
        let status = h.handle.apply(None, overrides.clone(), TUN).await.unwrap();
        assert_eq!(status.generation, running.generation + 1);
        assert!(!h.fake.live(running.pid.unwrap()));
        assert!(h.fake.live(status.pid.unwrap()));
        assert_eq!(status.overrides.as_ref().unwrap().tun.strict_route, strict_route);
        assert_eq!(h.intent().last_good.unwrap().run.overrides.tun.strict_route, strict_route);
        running = status;
    }
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Replace]);
}

#[tokio::test(start_paused = true)]
async fn the_tun_inbounds_settings_do_not_matter_with_tun_off() {
    let h = Harness::new().await;
    let running = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    let mut tun = prefer(PORT);
    tun.tun.exclude_apns = true;
    tun.tun.strict_route = false;
    assert_eq!(h.on(profile("ok"), tun).await.unwrap().generation, running.generation);
}

#[tokio::test(start_paused = true)]
async fn failed_check_leaves_the_running_core_and_its_switches_alone() {
    let h = Harness::new().await;
    let running = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    let result = h.handle.apply(Some(profile("bad-check")), prefer(PORT), BOTH).await;
    assert!(matches!(result, Err(Error::Check(_))));
    let status = h.status();
    assert_eq!(status.state, CoreState::Started);
    assert_eq!((status.pid, status.switches), (running.pid, PROXY));
    assert!(h.fake.live(running.pid.unwrap()));
    assert!(h.downs.take().is_empty());
    assert_eq!(h.intent(), intent(PROXY, "ok", PROXY));
}

#[tokio::test(start_paused = true)]
async fn a_crash_during_check_is_fatal_and_aborts_the_apply() {
    let h = Harness::new().await;
    let running = h
        .handle
        .apply(Some(profile("ok")), prefer(PORT), BOTH)
        .await
        .unwrap();
    let applying = {
        let handle = h.handle.clone();
        tokio::spawn(async move {
            handle
                .apply(Some(profile("slow-check")), prefer(PORT), BOTH)
                .await
        })
    };
    h.wait_state(|s| *s == CoreState::Checking).await;
    h.fake.crash(running.pid.unwrap());

    assert_eq!(applying.await.unwrap(), Err(Error::Aborted));
    let status = h.status();
    assert_eq!(
        (status.state, status.switches),
        (CoreState::Fatal, Switches::OFF)
    );
    assert!(status.crashed);
    assert!(status.pid.is_none() && status.endpoint.is_none());
    assert_eq!(status.last_error.as_deref(), Some("核心已退出，退出码 2"));
    assert_eq!(status.last_exit.as_ref().unwrap().code, Some(2));
    assert_eq!(h.intent().switches, Switches::OFF);
    assert_eq!(last_good(&h), Some(profile("ok")));
    assert_eq!(
        h.downs.take_with_generations(),
        [(DownReason::Exited, running.generation)]
    );
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(h.status().state, CoreState::Fatal);
    assert_eq!(h.status().generation, running.generation);
    assert_eq!(
        h.fake.world().next_pid,
        1,
        "no replacement or rollback spawned"
    );
    assert!(h.fake.world().signals.is_empty());
    h.handle.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn replacement_that_fails_rolls_back_to_the_last_good_config() {
    let h = Harness::new().await;
    let old = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    let error = h.on(profile("dies-on-start"), prefer(PORT)).await.unwrap_err();
    assert!(matches!(&error, Error::Start(m) if m.contains("address already in use")), "{error}");

    let status = h.status();
    assert_eq!(status.state, CoreState::Started, "running the last good config again");
    assert_eq!((status.generation, status.switches), (3, PROXY));
    assert_ne!(status.pid, old.pid);
    assert!(status.last_error.unwrap().contains("address already in use"));
    assert_eq!(last_good(&h), Some(profile("ok")));
    // The old core (1) is replaced, the new one (2) fails, the rollback is 3.
    assert_eq!(h.downs.take_with_generations(), [(DownReason::Replace, 1), (DownReason::Exited, 2)]);
}

#[tokio::test(start_paused = true)]
async fn turning_tun_on_that_fails_rolls_back_to_tun_off() {
    let h = Harness::new().await;
    h.on(profile("no-tun"), prefer(PORT)).await.unwrap();
    assert!(matches!(h.handle.apply(Some(profile("no-tun")), prefer(PORT), BOTH).await, Err(Error::Start(_))));

    let status = h.status();
    assert_eq!(status.state, CoreState::Started, "running without tun again");
    assert_eq!((status.generation, status.switches), (3, PROXY));
    assert_eq!(status.tun, None);
    assert_eq!(h.intent().switches, PROXY);
}

#[tokio::test(start_paused = true)]
async fn tun_on_reports_the_kept_inbound() {
    let h = Harness::new().await;
    let status = h.handle.apply(Some(profile("ok")), prefer(PORT), TUN).await.unwrap();
    let facts = status.tun.unwrap();
    assert_eq!(facts.tag.as_deref(), Some("tun-in"));
    assert_eq!(facts.dns_address, ["172.19.0.2", "fdfe:dcba:9876::2"]);
    assert_eq!(h.intent(), intent(TUN, "ok", TUN));
}

#[tokio::test(start_paused = true)]
async fn a_tun_address_without_room_for_dns_leaves_the_running_core_alone() {
    let h = Harness::new().await;
    let running = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    for address in [&["172.19.0.1/32"][..], &["fdfe:dcba:9876::1/128"]] {
        let mut tun = prefer(PORT);
        tun.tun.address = address.iter().map(|a| a.to_string()).collect();
        assert!(matches!(h.handle.apply(Some(profile("ok")), tun, BOTH).await, Err(Error::Config(_))), "{address:?}");
    }
    let status = h.status();
    assert_eq!((status.state, status.generation, status.pid), (CoreState::Started, running.generation, running.pid));
    assert_eq!(status.switches, PROXY);

    let mut tun = prefer(PORT);
    tun.tun.address = vec!["172.19.0.1/32".into(), "fdfe:dcba:9876::1/126".into()];
    assert_eq!(h.handle.apply(Some(profile("ok")), tun.clone(), BOTH).await.unwrap().tun.unwrap().dns_address, ["fdfe:dcba:9876::2"]);
    tun.tun.address = vec!["172.19.0.1/32".into()];
    tun.tun.dns_mode = Some(DnsMode::Disabled);
    assert!(h.handle.apply(Some(profile("ok")), tun, BOTH).await.unwrap().tun.unwrap().dns_address.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_failed_first_start_is_fatal_with_stderr_and_the_switches_off() {
    let h = Harness::new().await;
    assert!(h.handle.apply(Some(profile("dies-on-start")), prefer(PORT), BOTH).await.is_err());
    let status = h.status();
    assert_eq!(status.state, CoreState::Fatal);
    assert_eq!(status.switches, Switches::OFF);
    assert!(status.last_exit.unwrap().stderr_tail.contains("bind"));
    assert!(!status.crashed, "a failed start, not a crash");
    assert!(status.last_error.unwrap().contains("address already in use"), "its last line names the cause");
    assert_eq!(h.intent(), Intent::default(), "nothing became last good");
}

#[tokio::test(start_paused = true)]
async fn a_crash_is_final_and_turns_the_switches_off() {
    let h = Harness::new().await;
    let first = h.handle.apply(Some(profile("ok")), prefer(PORT), BOTH).await.unwrap();

    h.fake.crash(first.pid.unwrap());
    let crashed = h.wait_state(|s| *s == CoreState::Fatal).await;
    assert_eq!(crashed.last_error.as_deref(), Some("核心已退出，退出码 2"), "the reason only");
    assert!(crashed.last_exit.as_ref().unwrap().stderr_tail.contains("panic: boom"));
    assert!(crashed.crashed);
    assert!(crashed.endpoint.is_none());
    assert_eq!(crashed.switches, Switches::OFF);
    assert_eq!(h.downs.take(), [DownReason::Exited]);
    assert_eq!(h.intent().switches, Switches::OFF, "a later helperd start does not bring it back");
    assert_eq!(last_good(&h), Some(profile("ok")));

    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(h.status().state, CoreState::Fatal);
    assert_eq!(h.status().generation, 1, "nothing was started on its own");

    // A retry that fails its check is that start's failure, not the crash again.
    assert!(matches!(h.on(profile("bad-check"), prefer(PORT)).await, Err(Error::Check(_))));
    let failed = h.status();
    assert_eq!(failed.state, CoreState::Fatal);
    assert!(!failed.crashed && failed.last_exit.is_none(), "{failed:?}");

    let restarted = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    assert_eq!((restarted.state, restarted.generation), (CoreState::Started, 2));
}

#[tokio::test(start_paused = true)]
async fn acknowledging_a_crash_clears_it_for_new_observers() {
    let h = Harness::new().await;
    let running = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    h.fake.crash(running.pid.unwrap());
    h.wait_state(|s| *s == CoreState::Fatal).await;
    let intent = h.intent();

    let cleared = h.handle.clear_error().await.unwrap();
    assert_eq!(cleared.state, CoreState::Stopped);
    assert!(cleared.last_error.is_none() && cleared.last_exit.is_none() && !cleared.crashed);
    assert_eq!(*h.handle.status().borrow(), cleared, "a new observer receives the cleared state");
    assert_eq!(h.intent(), intent);

    let restarted = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    h.fake.crash(restarted.pid.unwrap());
    let next = h.wait_state(|s| *s == CoreState::Fatal).await;
    assert!(next.crashed && next.last_error.is_some() && next.last_exit.is_some());
    h.handle.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn acknowledging_a_check_error_preserves_the_core_and_the_switches() {
    for running in [false, true] {
        let h = Harness::new().await;
        if running {
            h.on(profile("ok"), prefer(PORT)).await.unwrap();
        }
        let before = h.status();
        let intent = h.intent();
        assert!(matches!(h.on(profile("bad-check"), prefer(PORT)).await, Err(Error::Check(_))));
        assert!(h.status().last_error.is_some());

        let cleared = h.handle.clear_error().await.unwrap();
        assert_eq!(cleared, Status { requests: before.requests + 1, ..before.clone() });
        assert_eq!(h.intent(), intent);
        if let Some(pid) = before.pid {
            assert!(h.fake.live(pid));
        }
        assert!(h.fake.world().signals.is_empty());
        h.handle.shutdown().await;
    }
}

#[tokio::test(start_paused = true)]
async fn both_off_stops_the_core_and_records_the_switches() {
    let h = Harness::new().await;
    let status = h.handle.apply(Some(profile("ok")), prefer(PORT), BOTH).await.unwrap();
    h.downs.take();
    let stopped = h.off().await.unwrap();
    assert_eq!((stopped.state, stopped.switches), (CoreState::Stopped, Switches::OFF));
    assert!(stopped.endpoint.is_none());
    assert!(!h.fake.live(status.pid.unwrap()));
    assert_eq!(h.fake.world().signals, [(status.pid.unwrap(), "TERM")]);
    assert_eq!(h.downs.take(), [DownReason::Stop]);
    assert_eq!(h.intent(), intent(Switches::OFF, "ok", BOTH));
}

#[tokio::test(start_paused = true)]
async fn core_ignoring_sigterm_is_killed_after_the_timeout() {
    let h = Harness::new().await;
    let status = h.on(profile("ignores-sigterm"), prefer(PORT)).await.unwrap();
    let pid = status.pid.unwrap();
    let started = tokio::time::Instant::now();
    h.off().await.unwrap();
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(h.fake.world().signals, [(pid, "TERM"), (pid, "KILL")]);
    assert_eq!(h.status().last_exit.unwrap().signal, Some(9));
}

#[tokio::test(start_paused = true)]
async fn core_that_never_answers_is_killed_and_fatal() {
    let h = Harness::new().await;
    let error = h.on(profile("never-ready"), prefer(PORT)).await.unwrap_err();
    assert!(matches!(error, Error::Start(m) if m.contains("API 就绪超时")));
    assert_eq!((h.status().state, h.status().switches), (CoreState::Fatal, Switches::OFF));
    let world = h.fake.world();
    assert_eq!(world.signals.iter().map(|s| s.1).collect::<Vec<_>>(), ["TERM"]);
}

#[tokio::test(start_paused = true)]
async fn a_hung_probe_is_killed_at_the_readiness_deadline() {
    let h = Harness::new().await;
    let started = tokio::time::Instant::now();
    let error = tokio::time::timeout(
        Duration::from_secs(9),
        h.on(profile("hung-probe"), prefer(PORT)),
    )
    .await
    .expect("readiness has a deadline")
    .unwrap_err();
    assert!(matches!(error, Error::Start(m) if m.contains("API 就绪超时")));
    assert_eq!(started.elapsed(), policy().ready_timeout);
    assert_eq!(
        (h.status().state, h.status().switches),
        (CoreState::Fatal, Switches::OFF)
    );
    let world = h.fake.world();
    assert!(world.by_port.values().all(|p| p.exit.borrow().is_some()));
    assert_eq!(
        world.signals.iter().map(|s| s.1).collect::<Vec<_>>(),
        ["TERM"]
    );
}

#[tokio::test(start_paused = true)]
async fn both_off_during_start_aborts_it() {
    let h = Harness::new().await;
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("never-ready")), prefer(PORT), PROXY).await })
    };
    h.wait_state(|s| *s == CoreState::Starting).await;
    let stopped = h.off().await.unwrap();
    assert_eq!(starting.await.unwrap(), Err(Error::Aborted));
    assert_eq!((stopped.state, stopped.switches), (CoreState::Stopped, Switches::OFF));
    assert_eq!(h.intent().switches, Switches::OFF);
}

#[tokio::test(start_paused = true)]
async fn an_apply_during_start_supersedes_it() {
    let h = Harness::new().await;
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("never-ready")), prefer(PORT), PROXY).await })
    };
    let first = h.wait_status(|s| s.state == CoreState::Starting && s.pid.is_some()).await;
    let status = h.handle.apply(Some(profile("ok")), prefer(PORT), TUN).await.unwrap();
    assert_eq!(starting.await.unwrap(), Err(Error::Superseded));
    assert_eq!((status.state, status.switches), (CoreState::Started, TUN));
    assert!(!h.fake.live(first.pid.unwrap()), "superseded process terminated");
    assert_eq!(last_good(&h), Some(profile("ok")));
}

/// The case found on the real system: right after install, the GUI's session resumes the last
/// good config and the GUI sends a new one meanwhile.
#[tokio::test(start_paused = true)]
async fn gui_apply_during_resume_wins_and_a_failing_one_falls_back() {
    let resuming = intent(PROXY, "slow-ready", PROXY);
    let dir = tempfile::tempdir().unwrap();
    Harness::save_intent(&dir, &resuming);
    let h = Harness::in_dir(dir);
    let _session = h.handle.attach().await.unwrap();
    h.wait_state(|s| *s == CoreState::Starting).await;
    let status = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    assert_eq!(status.state, CoreState::Started);
    assert_eq!(last_good(&h), Some(profile("ok")));

    // Same race, but the new profile cannot start: the last good one comes back.
    h.handle.shutdown().await;
    Harness::save_intent(&h.dir, &resuming);
    let h = Harness::in_dir(h.dir);
    let _session = h.handle.attach().await.unwrap();
    h.wait_state(|s| *s == CoreState::Starting).await;
    assert!(matches!(h.on(profile("dies-on-start"), prefer(PORT)).await, Err(Error::Start(_))));
    let status = h.status();
    assert_eq!((status.state, status.switches), (CoreState::Started, PROXY), "fell back to the last good config");
    assert_eq!(last_good(&h), Some(profile("slow-ready")));
}

#[tokio::test(start_paused = true)]
async fn helperd_start_waits_for_a_session_and_resumes_only_while_a_switch_is_on() {
    let h = Harness::new().await;
    h.handle.apply(Some(profile("ok")), prefer(PORT), TUN).await.unwrap();
    h.handle.shutdown().await;
    assert_eq!(h.downs.take(), [DownReason::Shutdown]);
    assert_eq!(h.intent().switches, TUN, "shutdown keeps the switches");

    let restarted = Harness::in_dir(h.dir);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!((restarted.status().state, restarted.status().switches), (CoreState::Stopped, TUN));
    assert_eq!(restarted.fake.world().checks, 0, "nothing starts without a GUI");

    let _session = restarted.handle.attach().await.unwrap();
    let status = restarted.wait_state(|s| *s == CoreState::Started).await;
    assert_eq!((status.generation, status.switches), (1, TUN));
    assert!(status.tun.is_some());

    restarted.off().await.unwrap();
    restarted.handle.shutdown().await;
    let stopped = Harness::in_dir(restarted.dir);
    let _session = stopped.handle.attach().await.unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(stopped.status().state, CoreState::Stopped);
    assert_eq!(stopped.fake.world().checks, 0);
}

#[tokio::test(start_paused = true)]
async fn a_failed_resume_turns_the_switches_off() {
    let dir = tempfile::tempdir().unwrap();
    Harness::save_intent(&dir, &intent(PROXY, "dies-on-start", PROXY));
    let h = Harness::in_dir(dir);
    let _session = h.handle.attach().await.unwrap();
    let status = h.wait_state(|s| *s == CoreState::Fatal).await;
    assert_eq!(status.switches, Switches::OFF);
    assert_eq!(h.intent().switches, Switches::OFF);
}

#[tokio::test(start_paused = true)]
async fn sessions_closing_leave_the_core_running_for_the_next_one() {
    let h = Harness::in_dir(tempfile::tempdir().unwrap());
    let first = h.handle.attach().await.unwrap();
    let second = h.handle.attach().await.unwrap();
    let started = h.on(profile("ok"), prefer(PORT)).await.unwrap();

    drop(first);
    drop(second);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let status = h.status();
    assert_eq!((status.state, status.pid, status.switches), (CoreState::Started, started.pid, PROXY));
    assert_eq!(h.downs.take(), []);
    assert!(h.fake.live(started.pid.unwrap()));

    // The GUI comes back to the same core.
    let _session = h.handle.attach().await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!((h.status().state, h.status().generation), (CoreState::Started, 1));
    assert_eq!(h.fake.world().checks, 1);
}

#[tokio::test(start_paused = true)]
async fn an_apply_without_a_session_records_only_the_switches() {
    let h = Harness::in_dir(tempfile::tempdir().unwrap());
    let session = h.handle.attach().await.unwrap();
    h.on(profile("ok"), prefer(PORT)).await.unwrap();
    h.handle.suspend().await.unwrap();
    drop(session);
    let checks = h.fake.world().checks;

    let status = h.handle.apply(Some(profile("slow-ready")), prefer(PORT), TUN).await.unwrap();
    assert_eq!((status.state, status.switches, status.pid), (CoreState::Stopped, TUN, None));
    assert_eq!(h.fake.world().checks, checks, "nothing checked or started");
    assert_eq!(h.intent(), intent(TUN, "ok", PROXY), "the profile is dropped");

    // The next session resumes the last good config with the recorded switches.
    let _session = h.handle.attach().await.unwrap();
    let status = h.wait_state(|s| *s == CoreState::Started).await;
    assert_eq!(status.switches, TUN);
    assert_eq!(h.fake.behavior_of(status.pid.unwrap()), "ok");
}

#[tokio::test(start_paused = true)]
async fn suspend_stops_the_core_and_keeps_the_switches() {
    let h = Harness::in_dir(tempfile::tempdir().unwrap());
    let session = h.handle.attach().await.unwrap();
    h.handle.apply(Some(profile("ok")), prefer(PORT), BOTH).await.unwrap();
    let status = h.handle.suspend().await.unwrap();
    assert_eq!((status.state, status.switches, status.pid), (CoreState::Stopped, BOTH, None));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
    assert_eq!(h.intent().switches, BOTH);

    // The GUI quitting closes its session next; nothing is left to stop.
    drop(session);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(h.downs.take(), []);
    assert_eq!(h.fake.world().signals.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_last_session_closing_during_start_lets_it_finish() {
    let h = Harness::in_dir(tempfile::tempdir().unwrap());
    let session = h.handle.attach().await.unwrap();
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("slow-ready")), prefer(PORT), PROXY).await })
    };
    h.wait_status(|s| s.state == CoreState::Starting && s.pid.is_some()).await;
    drop(session);
    let status = starting.await.unwrap().unwrap();
    assert_eq!((status.state, status.switches), (CoreState::Started, PROXY));
    assert_eq!(h.downs.take(), []);
}

#[tokio::test(start_paused = true)]
async fn the_owner_leaving_stops_the_core_and_returning_resumes_it() {
    let h = Harness::new().await;
    h.handle.apply(Some(profile("ok")), prefer(PORT), BOTH).await.unwrap();

    h.handle.set_present(false).await.unwrap();
    let status = h.wait_state(|s| *s == CoreState::Stopped).await;
    assert_eq!((status.switches, status.pid), (BOTH, None));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
    assert_eq!(h.intent().switches, BOTH);

    // While away, an Apply only records the switches.
    let status = h.handle.apply(Some(profile("slow-ready")), prefer(PORT), PROXY).await.unwrap();
    assert_eq!((status.state, status.switches), (CoreState::Stopped, PROXY));
    assert_eq!(h.fake.world().checks, 1);

    h.handle.set_present(true).await.unwrap();
    let status = h.wait_state(|s| *s == CoreState::Started).await;
    assert_eq!((status.generation, status.switches), (2, PROXY));
    assert_eq!(h.fake.behavior_of(status.pid.unwrap()), "ok");
}

#[tokio::test(start_paused = true)]
async fn the_owner_returning_without_a_session_starts_nothing() {
    let h = Harness::in_dir(tempfile::tempdir().unwrap());
    let session = h.handle.attach().await.unwrap();
    h.on(profile("ok"), prefer(PORT)).await.unwrap();
    drop(session);
    h.handle.set_present(false).await.unwrap();
    h.wait_state(|s| *s == CoreState::Stopped).await;

    h.handle.set_present(true).await.unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!((h.status().state, h.status().switches), (CoreState::Stopped, PROXY));
    assert_eq!(h.fake.world().checks, 1);

    let _session = h.handle.attach().await.unwrap();
    let status = h.wait_state(|s| *s == CoreState::Started).await;
    assert_eq!(status.generation, 2);
}

#[tokio::test(start_paused = true)]
async fn the_owner_returning_as_the_last_session_closes_starts_nothing() {
    let h = Harness::in_dir(tempfile::tempdir().unwrap());
    let session = h.handle.attach().await.unwrap();
    h.on(profile("ok"), prefer(PORT)).await.unwrap();
    h.handle.set_present(false).await.unwrap();
    h.wait_state(|s| *s == CoreState::Stopped).await;

    // Both queued before the supervisor runs again: the return comes first.
    h.handle.set_present(true).await.unwrap();
    drop(session);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!((h.status().state, h.status().switches), (CoreState::Stopped, PROXY));
    assert_eq!(h.fake.world().checks, 1);
}

#[tokio::test(start_paused = true)]
async fn a_session_opening_while_the_owner_is_away_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    Harness::save_intent(&dir, &intent(PROXY, "ok", PROXY));
    let h = Harness::in_dir(dir);
    h.handle.set_present(false).await.unwrap();
    let _session = h.handle.attach().await.unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!((h.status().state, h.fake.world().checks), (CoreState::Stopped, 0));

    h.handle.set_present(true).await.unwrap();
    h.wait_state(|s| *s == CoreState::Started).await;
}

#[tokio::test(start_paused = true)]
async fn the_owner_leaving_during_start_aborts_it() {
    let h = Harness::new().await;
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("never-ready")), prefer(PORT), PROXY).await })
    };
    let first = h.wait_status(|s| s.state == CoreState::Starting && s.pid.is_some()).await;
    h.handle.set_present(false).await.unwrap();
    assert_eq!(starting.await.unwrap(), Err(Error::Aborted));
    let status = h.wait_state(|s| *s == CoreState::Stopped).await;
    assert_eq!(status.switches, PROXY);
    assert!(!h.fake.live(first.pid.unwrap()));
}

#[tokio::test(start_paused = true)]
async fn suspend_during_start_aborts_it() {
    let h = Harness::new().await;
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("slow-check")), prefer(PORT), PROXY).await })
    };
    h.wait_state(|s| *s == CoreState::Checking).await;
    let status = h.handle.suspend().await.unwrap();
    assert_eq!(starting.await.unwrap(), Err(Error::Aborted));
    assert_eq!((status.state, status.switches), (CoreState::Stopped, PROXY));
}

#[tokio::test(start_paused = true)]
async fn invalid_profile_is_rejected_before_anything_runs() {
    let h = Harness::new().await;
    assert!(matches!(h.on("{not json".into(), prefer(PORT)).await, Err(Error::Config(_))));
    assert_eq!(h.fake.world().checks, 0);
    assert_eq!((h.status().state, h.status().switches), (CoreState::Stopped, Switches::OFF));
}

#[tokio::test(start_paused = true)]
async fn cleans_the_working_directory_only_while_stopped() {
    let h = Harness::new().await;
    let work = h.dir.path().join("core");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    std::fs::write(work.join("cache.db"), [0u8; 100]).unwrap();
    std::fs::write(work.join("sub/rule-set.srs"), [0u8; 20]).unwrap();
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 120);

    h.on(profile("ok"), prefer(PORT)).await.unwrap();
    assert!(matches!(h.handle.clean_work_dir().await, Err(Error::Running)));
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 120, "untouched while running");

    h.off().await.unwrap();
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
    let h = Harness::new().await;
    let (listener, port) = occupied();
    drop(listener);
    let status = h.on(profile("ok"), prefer(port)).await.unwrap();
    assert_eq!(proxy_port(&status), Some(port));
}

#[tokio::test(start_paused = true)]
async fn a_taken_preferred_port_steps_up_and_replacing_keeps_it() {
    let h = Harness::new().await;
    let (_listener, port) = occupied();
    let first = h.on(profile("ok"), prefer(port)).await.unwrap();
    let fallback = proxy_port(&first).unwrap();
    assert!(fallback > port, "the next free port up");

    let second = h.handle.apply(Some(profile("ok")), prefer(port), BOTH).await.unwrap();
    assert!(second.generation > first.generation);
    assert_eq!(proxy_port(&second), Some(fallback), "the port the replaced core gave up");
}

#[tokio::test(start_paused = true)]
async fn listening_on_the_lan_steps_past_the_held_port_taken_on_another_address() {
    let Some(ip) = if_addrs::get_if_addrs().unwrap().into_iter().find_map(|interface| match interface.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() => Some(ip),
        _ => None,
    }) else {
        return;
    };
    let h = Harness::new().await;
    let other = std::net::TcpListener::bind((ip, 0)).unwrap();
    let port = other.local_addr().unwrap().port();
    let first = h.on(profile("ok"), prefer(port)).await.unwrap();
    assert_eq!(proxy_port(&first), Some(port), "free on 127.0.0.1");

    let lan = h.on(profile("ok"), Overrides { proxy_lan: true, ..prefer(port) }).await.unwrap();
    assert!(proxy_port(&lan).unwrap() > port, "{ip}:{port} is taken");
}

#[tokio::test(start_paused = true)]
async fn a_preferred_port_the_profile_uses_itself_falls_back() {
    let h = Harness::new().await;
    let (listener, port) = occupied();
    drop(listener);
    let own = format!(r#"{{"inbounds": [{{"type": "mixed", "listen_port": {port}}}], "outbounds": [{{"type": "direct", "tag": "ok"}}]}}"#);
    let status = h.on(own, prefer(port)).await.unwrap();
    assert_ne!(proxy_port(&status), Some(port));
}

#[tokio::test(start_paused = true)]
async fn the_api_service_gets_the_settings_and_steps_around_the_proxy_port() {
    let h = Harness::new().await;
    let (listener, port) = occupied();
    drop(listener);
    let overrides = Overrides {
        proxy_port: port,
        api: lifecycle::supervisor::ApiOverrides { port, secret: "a".repeat(48), ..Default::default() },
        ..Default::default()
    };
    let status = h.on(profile("ok"), overrides).await.unwrap();
    let endpoint = status.endpoint.clone().unwrap();
    assert_eq!(proxy_port(&status), Some(port));
    assert!(endpoint.port > port, "the proxy inbound has the port");
    assert_eq!(endpoint.secret, "a".repeat(48));
    assert_eq!(status.overrides.unwrap().api.port, endpoint.port);
}

#[tokio::test(start_paused = true)]
async fn the_switches_are_the_target_from_the_request_on() {
    let h = Harness::new().await;
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("slow-ready")), prefer(PORT), TUN).await })
    };
    let status = h.wait_state(|s| *s == CoreState::Starting).await;
    assert_eq!(status.switches, TUN);
    starting.await.unwrap().unwrap();

    // A restarted helperd shows the saved target before a session resumes it.
    h.handle.shutdown().await;
    let resumed = Harness::in_dir(h.dir);
    assert_eq!(resumed.status().switches, TUN);
    let _session = resumed.handle.attach().await.unwrap();
    assert_eq!(resumed.wait_state(|s| *s == CoreState::Started).await.switches, TUN);
}

#[tokio::test(start_paused = true)]
async fn without_a_profile_the_running_one_runs_with_the_requests_overrides() {
    let h = Harness::new().await;
    assert_eq!(h.handle.apply(None, prefer(PORT), PROXY).await, Err(Error::NoConfig));
    assert_eq!((h.status().state, h.status().switches), (CoreState::Stopped, Switches::OFF));

    let running = h.on(profile("no-tun"), prefer(PORT)).await.unwrap();
    let status = h.handle.apply(None, prefer(PORT), TUN).await.unwrap_err();
    assert!(matches!(status, Error::Start(_)), "the running profile, now with tun");
    let status = h.status();
    assert_eq!((status.state, status.switches), (CoreState::Started, PROXY));
    assert_eq!(h.fake.behavior_of(status.pid.unwrap()), "no-tun");
    assert!(status.generation > running.generation);

    // While a start is in progress, its config.
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("slow-ready")), prefer(PORT), PROXY).await })
    };
    h.wait_status(|s| s.state == CoreState::Starting && s.pid.is_some()).await;
    let mut tun = prefer(PORT);
    tun.tun.address = vec!["172.20.0.1/30".into()];
    let status = h.handle.apply(None, tun.clone(), BOTH).await.unwrap();
    assert_eq!(starting.await.unwrap(), Err(Error::Superseded));
    assert_eq!((status.state, status.switches), (CoreState::Started, BOTH));
    assert_eq!(h.fake.behavior_of(status.pid.unwrap()), "slow-ready");
    assert_eq!(status.tun.unwrap().address, ["172.20.0.1/30"]);
    assert_eq!(h.intent().last_good.unwrap().run, Run { profile: profile("slow-ready"), overrides: tun });
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_start_settles_with_what_runs() {
    // Superseded by an Apply whose check fails: nothing runs, and it is not a failed start.
    let h = Harness::new().await;
    let starting = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("never-ready")), prefer(PORT), PROXY).await })
    };
    h.wait_status(|s| s.state == CoreState::Starting && s.pid.is_some()).await;
    assert!(matches!(h.on(profile("bad-check"), prefer(PORT)).await, Err(Error::Check(_))));
    assert_eq!(starting.await.unwrap(), Err(Error::Superseded));
    let status = h.status();
    assert_eq!((status.state, status.pid, status.switches), (CoreState::Stopped, None, Switches::OFF));

    // Interrupted during the check of a replacement: the running core stays, then gets the newer one.
    let running = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    let checking = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("slow-check")), prefer(PORT), PROXY).await })
    };
    h.wait_state(|s| *s == CoreState::Checking).await;
    let status = h.handle.apply(None, prefer(PORT), TUN).await.unwrap();
    assert_eq!(checking.await.unwrap(), Err(Error::Superseded));
    assert_eq!((status.state, status.switches), (CoreState::Started, TUN));
    assert_eq!(h.fake.behavior_of(status.pid.unwrap()), "slow-check", "the config being checked");
    assert!(!h.fake.live(running.pid.unwrap()));
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_a_check_or_a_rollback_ends_it_and_keeps_the_target() {
    let h = Harness::new().await;
    let running = h.on(profile("ok"), prefer(PORT)).await.unwrap();
    let checking = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("slow-check")), prefer(PORT), BOTH).await })
    };
    h.wait_state(|s| *s == CoreState::Checking).await;
    let asked = tokio::time::Instant::now();
    h.handle.shutdown().await;
    assert!(asked.elapsed() < Duration::from_secs(5), "the check does not hold up shutdown");
    assert_eq!(checking.await.unwrap(), Err(Error::Aborted));
    assert!(!h.fake.live(running.pid.unwrap()));
    assert_eq!(h.downs.take(), [DownReason::Shutdown]);
    assert_eq!(h.intent(), intent(BOTH, "ok", PROXY));
    assert!(matches!(h.on(profile("ok"), prefer(PORT)).await, Err(Error::Gone)));

    // The rollback after a failed replacement gives way too.
    let h = Harness::new().await;
    h.on(profile("slow-ready"), prefer(PORT)).await.unwrap();
    let replacing = {
        let handle = h.handle.clone();
        tokio::spawn(async move { handle.apply(Some(profile("dies-on-start")), prefer(PORT), PROXY).await })
    };
    let rollback = h.wait_status(|s| s.state == CoreState::Starting && s.generation == 3 && s.pid.is_some()).await;
    h.handle.shutdown().await;
    assert!(matches!(replacing.await.unwrap(), Err(Error::Start(_))));
    assert!(!h.fake.live(rollback.pid.unwrap()));
    assert_eq!(h.intent().switches, PROXY, "shutdown keeps the target");
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(h.status().generation, 3, "nothing started after shutdown");
}

/// Saving is made to fail with a read-only directory, which only Unix permissions give.
#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn the_intent_in_memory_holds_when_saving_fails() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::new().await;
    h.on(profile("ok"), prefer(PORT)).await.unwrap();
    let mode = |m| std::fs::set_permissions(h.dir.path(), std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);
    assert!(matches!(h.on(profile("no-tun"), prefer(PORT)).await, Err(Error::State(_))), "running, but not saved");
    mode(0o755);
    assert_eq!(h.status().state, CoreState::Started);

    // The rollback brings back the config that runs, not the one last saved.
    assert!(matches!(h.handle.apply(None, prefer(PORT), BOTH).await, Err(Error::Start(_))));
    let status = h.status();
    assert_eq!((status.state, status.switches), (CoreState::Started, PROXY));
    assert_eq!(h.fake.behavior_of(status.pid.unwrap()), "no-tun");
    assert_eq!(h.intent(), intent(PROXY, "no-tun", PROXY), "saved whole with the next change");
}
