//! Supervisor behavior against a fake sing-box. A config picks the fake's behavior through the
//! tag of its first outbound: "ok", "bad-check", "slow-check" (checks for 60 s), "dies-on-start",
//! "fails-to-spawn" (cannot be executed), "never-ready", "slow-ready" (answers 2 s after
//! spawning), "slow-probe" (each probe takes 200 ms), "gated" (answers once the test opens the
//! gate), "ignores-sigterm", "stuck-starting" (never ready and ignores SIGTERM), "no-tun" (dies on
//! start with a tun inbound).

use std::collections::HashMap;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lifecycle::events::{NotRestored, SystemSetting};
use lifecycle::supervisor::{
    ApiEndpoint, ApiOverrides, CoreLauncher, CoreProcess, CoreState, DnsMode, DownReason, Error, ExitInfo, FailureReason, GuiSession, Handle, Hooks, Overrides,
    Policy, PortKind, PortUnavailable, Run, RunningCore, StartRequest, Status, Supervisor,
};
use lifecycle::startup::{OutputSink, StartupOutput};
use serde_json::Value;
use tokio::sync::{oneshot, watch};

fn proxy_port(status: &Status) -> Option<u16> {
    status.running.as_ref().map(|r| r.overrides.proxy_port)
}

fn unix_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

fn core(status: &Status) -> &RunningCore {
    status.running.as_ref().expect("a running core")
}

#[derive(Default)]
struct World {
    next_pid: u32,
    by_port: HashMap<u16, Proc>,
    checks: usize,
    checking: usize,
    signals: Vec<(u32, &'static str)>,
    gate: watch::Sender<bool>,
}

#[derive(Clone)]
struct Proc {
    pid: u32,
    behavior: String,
    runtime_config: String,
    spawned: tokio::time::Instant,
    exit: Arc<watch::Sender<Option<ExitInfo>>>,
    output: OutputSink,
}

impl Proc {
    fn exit(&self, code: Option<i32>, signal: Option<i32>, stderr: &str) {
        self.exit.send_if_modified(|slot| {
            let first = slot.is_none();
            if first {
                *slot = Some(ExitInfo { code, signal, process_output_excerpt: stderr.into() });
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
    fn runtime_config_of(&self, pid: u32) -> String {
        self.world().by_port.values().find(|p| p.pid == pid).unwrap().runtime_config.clone()
    }
    fn write(&self, pid: u32, line: &str) {
        self.world().by_port.values().find(|p| p.pid == pid).unwrap().output.write(line);
    }
    fn behavior_of(&self, pid: u32) -> String {
        self.world().by_port.values().find(|p| p.pid == pid).unwrap().behavior.clone()
    }
    fn spawned(&self) -> u32 {
        self.world().next_pid
    }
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

    async fn check(&self, runtime_config: &str, stop: oneshot::Receiver<()>) -> Result<(), String> {
        self.world().checks += 1;
        match behavior(runtime_config).as_str() {
            "bad-check" => Err("outbound[0]: unknown type".into()),
            "slow-check" => {
                self.world().checking += 1;
                let result = tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(60)) => Ok(()),
                    _ = stop => Err("stopped".into()),
                };
                self.world().checking -= 1;
                result
            }
            _ => Ok(()),
        }
    }

    async fn spawn(&self, runtime_config: &str, output: OutputSink) -> Result<FakeProcess, String> {
        if behavior(runtime_config) == "fails-to-spawn" {
            return Err("permission denied".into());
        }
        let mut world = self.world();
        world.next_pid += 1;
        let (tx, rx) = watch::channel(None);
        let proc = Proc {
            pid: 1000 + world.next_pid,
            behavior: behavior(runtime_config),
            runtime_config: runtime_config.to_owned(),
            spawned: tokio::time::Instant::now(),
            exit: Arc::new(tx),
            output,
        };
        proc.output.write(&format!("spawned {}", proc.pid));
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
            Some(p) if p.behavior == "gated" => {
                let mut gate = self.world().gate.subscribe();
                gate.wait_for(|open| *open).await.unwrap();
                Ok("1.14.0-fake".into())
            }
            Some(p) if p.behavior == "slow-probe" => {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok("1.14.0-fake".into())
            }
            Some(p) if p.behavior == "slow-ready" && p.spawned.elapsed() < Duration::from_secs(2) => Err("connection refused".into()),
            Some(p) if p.exit.borrow().is_none() && !matches!(p.behavior.as_str(), "never-ready" | "stuck-starting") => Ok("1.14.0-fake".into()),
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
        if !matches!(self.proc.behavior.as_str(), "ignores-sigterm" | "stuck-starting") {
            self.proc.exit(Some(0), None, "");
        }
    }
    fn kill(&mut self) {
        self.fake.world().signals.push((self.proc.pid, "KILL"));
        self.proc.exit(None, Some(9), "");
    }
}

#[derive(Clone, Default)]
struct Downs(Arc<Mutex<Vec<(DownReason, u64)>>>, Arc<Mutex<Vec<NotRestored>>>, Arc<Mutex<Vec<Status>>>);

impl Hooks for Downs {
    fn core_going_down(&mut self, reason: DownReason, invocation_id: u64) -> Vec<NotRestored> {
        self.0.lock().unwrap().push((reason, invocation_id));
        self.1.lock().unwrap().clone()
    }

    fn published(&self, status: &Status) {
        self.2.lock().unwrap().push(status.clone());
    }
}

impl Downs {
    fn take(&self) -> Vec<DownReason> {
        self.take_with_generations().into_iter().map(|(reason, _)| reason).collect()
    }
    fn take_with_generations(&self) -> Vec<(DownReason, u64)> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
    fn take_published(&self) -> Vec<Status> {
        std::mem::take(&mut self.2.lock().unwrap())
    }
}

static NEXT_PORT: AtomicU16 = AtomicU16::new(20000);

const PORT_BLOCK: u16 = 4;

thread_local! {
    /// Each test's own block, since two probes of one port at once fail each other and a suggestion
    /// probes the ports above an unavailable one. Free when taken, and below every system's
    /// ephemeral range so no listener a test opens on port 0 gets them; the fake core binds nothing.
    static PORTS: (u16, u16) = own_ports();
}

fn own_ports() -> (u16, u16) {
    loop {
        let base = NEXT_PORT.fetch_add(PORT_BLOCK, Ordering::Relaxed);
        if (base..base + PORT_BLOCK).all(is_free) {
            return (base, base + 1);
        }
    }
}

fn is_free(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok() && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

fn ports() -> (u16, u16) {
    PORTS.with(|ports| *ports)
}

fn prefer(proxy_port: u16) -> Overrides {
    Overrides { proxy_port, api: ApiOverrides { port: ports().1, ..Default::default() }, ..Default::default() }
}

fn profile(behavior: &str) -> String {
    format!(r#"{{"outbounds": [{{"type": "direct", "tag": "{behavior}"}}]}}"#)
}

fn with(config_json: String, overrides: Overrides) -> Run {
    Run { config_json, overrides, profile_id: String::new() }
}

fn of(profile_id: &str, behavior: &str) -> Run {
    Run { profile_id: profile_id.into(), ..run(behavior) }
}

fn run(behavior: &str) -> Run {
    with(profile(behavior), prefer(ports().0))
}

fn proxy(run: Run) -> StartRequest {
    StartRequest { run, tun: false, system_proxy: true }
}

fn tun(run: Run) -> StartRequest {
    StartRequest { run, tun: true, system_proxy: false }
}

fn policy() -> Policy {
    Policy {
        probe_interval: Duration::from_millis(100),
        stop_timeout: Duration::from_secs(3),
    }
}

struct Harness {
    fake: Fake,
    downs: Downs,
    handle: Handle,
    dir: tempfile::TempDir,
    session: Option<GuiSession>,
}

impl Harness {
    fn new() -> Self {
        let mut h = Self::without_session();
        h.session = Some(h.handle.open_gui_session());
        h
    }
    fn without_session() -> Self {
        let (fake, downs, dir) = (Fake::default(), Downs::default(), tempfile::tempdir().unwrap());
        let handle = Supervisor::spawn(fake.clone(), downs.clone(), policy(), dir.path().join("core"));
        Self { fake, downs, handle, dir, session: None }
    }
    async fn start(&self, request: StartRequest) -> Status {
        self.handle.start_core(request).await.unwrap();
        self.settled().await
    }
    async fn stop(&self) -> Status {
        self.handle.stop_core().await.unwrap().status
    }
    /// Once everything sent before is taken.
    async fn settled(&self) -> Status {
        self.handle.work_dir_size().await.unwrap();
        self.wait_state(|s| matches!(s, CoreState::Running | CoreState::Stopped | CoreState::Failed)).await
    }
    fn status(&self) -> Status {
        self.handle.status().borrow().clone()
    }
    async fn spawned(&self, n: u32) -> u32 {
        let since = tokio::time::Instant::now();
        while self.fake.spawned() < n {
            assert!(since.elapsed() < Duration::from_secs(120), "process {n} never spawned: {:?}", self.status());
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        1000 + n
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

fn errors(status: &Status) -> (Option<String>, Option<ExitInfo>, Option<FailureReason>, Vec<PortUnavailable>) {
    (status.last_error.clone(), status.last_exit.clone(), status.failure_reason, status.unavailable_ports.clone())
}

const NO_ERRORS: (Option<String>, Option<ExitInfo>, Option<FailureReason>, Vec<PortUnavailable>) = (None, None, None, Vec::new());

#[tokio::test(start_paused = true)]
async fn a_start_brings_the_core_up_with_fresh_credentials() {
    let h = Harness::new();
    let before = unix_ms();
    let status = h.start(proxy(run("ok"))).await;
    assert_eq!(status.state, CoreState::Running);
    assert!((before..=unix_ms()).contains(&core(&status).spawn_time_ms));
    assert_eq!((status.invocation_id, status.system_proxy, status.proxy_request), (1, true, 1));
    assert_eq!(core(&status).core_version, "1.14.0-fake");
    assert_eq!(core(&status).tun, None);
    let first = core(&status).endpoint.clone();
    assert!(h.fake.live(core(&status).pid));

    let again = h.start(tun(run("ok"))).await;
    assert_eq!((again.invocation_id, again.system_proxy, again.proxy_request), (2, false, 2));
    assert!(core(&again).tun.is_some());
    assert_ne!(first.secret, core(&again).endpoint.secret);
    assert!(!h.fake.live(core(&status).pid), "old process stopped");
    assert_eq!(h.downs.take(), [DownReason::Replace]);
}

#[tokio::test(start_paused = true)]
async fn the_running_core_carries_the_config_it_was_started_from_and_runs() {
    let h = Harness::new();
    let first = with(
        r#"{"outbounds":[{"type":"direct","tag":"ok"}],"services":[{"type":"api","dashboard":true}]}"#.into(),
        prefer(ports().0),
    );
    let running = h.start(proxy(first.clone())).await;
    assert_eq!(&*core(&running).config_json, first.config_json);
    assert_eq!(&*core(&running).runtime_json, h.fake.runtime_config_of(core(&running).pid));
    assert!(core(&running).endpoint.web_dashboard);

    // A replacement under check leaves the running process, and its configs, in the status.
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    let checking = h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(core(&checking).config_json, core(&running).config_json);
    assert_eq!(core(&checking).runtime_json, core(&running).runtime_json);
    assert_eq!(core(&checking).spawn_time_ms, core(&running).spawn_time_ms);
    assert!(core(&checking).endpoint.web_dashboard);

    let replaced = h.settled().await;
    assert_eq!(&*core(&replaced).config_json, profile("slow-check"));
    assert_eq!(&*core(&replaced).runtime_json, h.fake.runtime_config_of(core(&replaced).pid));
    assert_ne!(core(&replaced).runtime_json, core(&running).runtime_json);
    assert!(!core(&replaced).endpoint.web_dashboard);

    let running = h.start(proxy(first)).await;
    assert!(core(&running).endpoint.web_dashboard);
    assert!(h.stop().await.running.is_none());
}

#[tokio::test(start_paused = true)]
async fn every_start_replaces_the_running_core() {
    let h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    assert_eq!(h.start(proxy(run("ok"))).await.invocation_id, running.invocation_id + 1, "the same config again");

    let mut apns = Overrides { allow_lan: true, ..prefer(ports().0) };
    apns.tun.exclude_apns = true;
    let other = h.start(tun(with(profile("slow-ready"), apns))).await;
    assert_eq!(other.invocation_id, running.invocation_id + 2);
    assert!(core(&other).overrides.tun.exclude_apns);
    assert_eq!(h.downs.take(), [DownReason::Replace; 2]);
    assert!(h.fake.world().signals.iter().all(|s| s.1 == "TERM"));
}

#[tokio::test(start_paused = true)]
async fn the_system_proxy_request_changes_without_restarting_the_core() {
    let h = Harness::new();
    let running = h.start(tun(run("ok"))).await;
    assert_eq!((running.system_proxy, running.proxy_request), (false, 1));
    h.handle.set_system_proxy(true).await.unwrap();
    let status = h.settled().await;
    assert_eq!((status.system_proxy, status.proxy_request), (true, 2));
    assert_eq!((status.invocation_id, core(&status).pid), (running.invocation_id, core(&running).pid));
    h.handle.set_system_proxy(true).await.unwrap();
    assert_eq!(h.settled().await.proxy_request, 3, "counted again unchanged");
    assert_eq!(h.downs.take(), []);
    assert_eq!(h.fake.spawned(), 1);

    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.handle.set_system_proxy(false).await.unwrap();
    let status = h.settled().await;
    assert_eq!((status.state, status.system_proxy, status.invocation_id), (CoreState::Running, false, 2));
    assert_eq!(h.fake.world().checks, 2);
}

#[tokio::test(start_paused = true)]
async fn the_system_proxy_request_needs_a_core_running_or_starting() {
    let h = Harness::new();
    assert!(matches!(h.handle.set_system_proxy(true).await, Err(Error::NoCore)));
    assert_eq!(h.settled().await.proxy_request, 0);

    let (start, set) = tokio::join!(h.handle.start_core(tun(run("slow-check"))), h.handle.set_system_proxy(true));
    start.unwrap();
    set.unwrap();
    assert_eq!((h.status().state, h.fake.spawned()), (CoreState::CheckingConfig, 0));
    h.handle.set_system_proxy(false).await.unwrap();
    let status = h.settled().await;
    assert_eq!((status.state, status.system_proxy), (CoreState::Running, false));

    let (stop, set) = tokio::join!(h.handle.stop_core(), h.handle.set_system_proxy(true));
    stop.unwrap();
    assert!(matches!(set, Err(Error::NoCore)), "{set:?}");
    assert!(!h.settled().await.system_proxy);
}

#[tokio::test(start_paused = true)]
async fn a_failed_check_stops_the_running_core() {
    let h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    let status = h.start(proxy(run("bad-check"))).await;
    assert_eq!(status.state, CoreState::Failed);
    assert!(status.last_error.unwrap().contains("unknown type"));
    assert_eq!(status.last_exit, None, "the check failed, the old core did not");
    assert_eq!(status.failure_reason, Some(FailureReason::ConfigCheckFailed));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn a_replacement_that_fails_to_start_is_fatal() {
    let h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    let status = h.start(proxy(run("dies-on-start"))).await;
    assert_eq!(status.state, CoreState::Failed);
    assert!(status.last_exit.unwrap().process_output_excerpt.contains("bind"));
    assert!(status.last_error.unwrap().contains("address already in use"), "its last line names the cause");
    assert_eq!(status.failure_reason, Some(FailureReason::StartFailed), "a failed start, not a crash");
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Exited]);

    // Nothing to run at all is the same failure.
    let running = h.start(proxy(run("ok"))).await;
    let status = h.start(proxy(run("fails-to-spawn"))).await;
    assert_eq!((status.state, &status.running), (CoreState::Failed, &None));
    assert!(status.last_error.unwrap().contains("permission denied"));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Exited]);
}

#[tokio::test(start_paused = true)]
async fn a_crash_during_a_check_ends_the_start_once() {
    let h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.fake.crash(core(&running).pid);
    let status = h.settled().await;
    assert_eq!((status.state, status.failure_reason), (CoreState::Failed, Some(FailureReason::ExitedUnexpectedly)));
    assert_eq!(h.fake.spawned(), 1, "the checked config never ran");
    assert_eq!(h.downs.take(), [DownReason::Exited]);
}

#[tokio::test(start_paused = true)]
async fn tun_on_reports_the_dns_address() {
    let h = Harness::new();
    let status = h.start(tun(run("ok"))).await;
    let facts = core(&status).tun.clone().unwrap();
    assert_eq!(facts.dns_address, ["172.19.0.2", "fdfe:dcba:9876::2"]);
}

#[tokio::test(start_paused = true)]
async fn a_tun_address_without_room_for_dns_is_fatal_and_stops_the_running_core() {
    let h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    let mut overrides = prefer(ports().0);
    overrides.tun.address = vec!["172.19.0.1/32".into()];
    let status = h.start(tun(with(profile("ok"), overrides.clone()))).await;
    assert_eq!(status.state, CoreState::Failed);
    assert!(status.last_error.unwrap().contains("DNS"));
    assert_eq!(status.failure_reason, Some(FailureReason::ConfigInvalid));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.fake.world().checks, 1, "nothing was checked");

    overrides.tun.address = vec!["172.19.0.1/32".into(), "fdfe:dcba:9876::1/126".into()];
    let status = h.start(tun(with(profile("ok"), overrides.clone()))).await;
    assert_eq!(core(&status).tun.as_ref().unwrap().dns_address, ["fdfe:dcba:9876::2"]);
    overrides.tun.address = vec!["172.19.0.1/32".into()];
    overrides.tun.dns_mode = Some(DnsMode::Disabled);
    let status = h.start(tun(with(profile("ok"), overrides))).await;
    assert!(core(&status).tun.as_ref().unwrap().dns_address.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unparsable_config_is_fatal_before_anything_runs() {
    let h = Harness::new();
    let status = h.start(proxy(with("{".into(), prefer(ports().0)))).await;
    assert_eq!((status.state, status.failure_reason), (CoreState::Failed, Some(FailureReason::ConfigInvalid)));
    assert_eq!(h.fake.world().checks, 0);
    assert_eq!(h.fake.spawned(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_crash_is_final() {
    let h = Harness::new();
    let first = h.start(proxy(run("ok"))).await;
    h.fake.crash(core(&first).pid);
    let status = h.wait_state(|s| *s == CoreState::Failed).await;
    assert_eq!(status.failure_reason, Some(FailureReason::ExitedUnexpectedly));
    assert_eq!(status.running, None);
    let exit = status.last_exit.unwrap();
    assert_eq!((exit.code, exit.process_output_excerpt.as_str()), (Some(2), "panic: boom"));
    assert_eq!(h.downs.take(), [DownReason::Exited]);

    assert!(matches!(h.handle.set_system_proxy(false).await, Err(Error::NoCore)));
    let status = h.settled().await;
    assert_eq!((status.state, status.failure_reason), (CoreState::Failed, Some(FailureReason::ExitedUnexpectedly)));
    assert_eq!(h.fake.spawned(), 1);
}

#[tokio::test(start_paused = true)]
async fn trying_a_start_clears_the_failure_before_the_core_comes_up() {
    let h = Harness::new();
    let failed = h.start(proxy(run("bad-check"))).await;
    assert_eq!((failed.state, failed.failure_reason), (CoreState::Failed, Some(FailureReason::ConfigCheckFailed)));
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    let checking = h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(errors(&checking), NO_ERRORS);
    assert_eq!(h.settled().await.state, CoreState::Running);

    let h = Harness::new();
    let first = h.start(proxy(run("ok"))).await;
    h.fake.crash(core(&first).pid);
    let crashed = h.wait_state(|s| *s == CoreState::Failed).await;
    assert!(crashed.last_exit.is_some());
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    let checking = h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(errors(&checking), NO_ERRORS);
    let status = h.settled().await;
    assert_eq!((&status.state, errors(&status)), (&CoreState::Running, NO_ERRORS));
}

#[tokio::test(start_paused = true)]
async fn a_retry_ended_unfinished_settles_without_the_old_failure() {
    let mut h = Harness::new();
    let first = h.start(proxy(run("ok"))).await;
    h.fake.crash(core(&first).pid);
    h.wait_state(|s| *s == CoreState::Failed).await;

    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.session = None;
    let status = h.settled().await;
    assert_eq!((&status.state, errors(&status)), (&CoreState::Stopped, NO_ERRORS));
    assert_eq!(h.fake.spawned(), 1, "the retry never ran");
    h.session = Some(h.handle.open_gui_session());

    h.start(proxy(run("dies-on-start"))).await;
    h.handle.start_core(proxy(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(3).await;
    assert_eq!(errors(&h.wait_state(|s| *s == CoreState::Starting).await), NO_ERRORS);
    let status = h.stop().await;
    assert_eq!((&status.state, errors(&status)), (&CoreState::Stopped, NO_ERRORS));
    assert!(!h.fake.live(starting));
}

#[tokio::test(start_paused = true)]
async fn a_retry_that_fails_again_publishes_its_own_failure() {
    let h = Harness::new();
    let first = h.start(proxy(run("ok"))).await;
    h.fake.crash(core(&first).pid);
    h.wait_state(|s| *s == CoreState::Failed).await;

    let status = h.start(proxy(run("bad-check"))).await;
    assert_eq!((status.state, status.failure_reason, &status.last_exit), (CoreState::Failed, Some(FailureReason::ConfigCheckFailed), &None));
    assert!(status.last_error.unwrap().contains("unknown type"));

    let status = h.start(proxy(run("dies-on-start"))).await;
    assert_eq!((status.state, status.failure_reason), (CoreState::Failed, Some(FailureReason::StartFailed)));
    assert!(status.last_error.unwrap().contains("address already in use"));
    assert!(status.last_exit.unwrap().process_output_excerpt.contains("bind"));

    // A config that cannot be prepared fails before the check, and still replaces the last exit.
    let status = h.start(proxy(with("{".into(), prefer(ports().0)))).await;
    assert_eq!((status.state, status.failure_reason, &status.last_exit), (CoreState::Failed, Some(FailureReason::ConfigInvalid), &None));
    assert!(!status.last_error.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn while_failed_only_a_failure_or_leaving_it_is_published() {
    let h = Harness::new();
    h.start(tun(run("bad-check"))).await;
    h.downs.take_published();

    let status = h.start(proxy(with("{".into(), prefer(ports().0)))).await;
    assert_eq!((status.state, status.failure_reason), (CoreState::Failed, Some(FailureReason::ConfigInvalid)));
    let published: Vec<_> = h.downs.take_published().into_iter().map(|s| (s.state, s.failure_reason)).collect();
    assert_eq!(published, [(CoreState::Failed, Some(FailureReason::ConfigInvalid))]);

    h.start(proxy(run("ok"))).await;
    let published = h.downs.take_published();
    assert_eq!((&published[0].state, published[0].system_proxy, published[0].proxy_request), (&CoreState::CheckingConfig, true, 2));
    assert_eq!(published.last().unwrap().state, CoreState::Running);
}

#[tokio::test(start_paused = true)]
async fn a_failure_is_acknowledged_by_stop_core_the_last_session_closing_or_trying_a_start() {
    let mut h = Harness::new();
    let first = h.start(proxy(run("ok"))).await;
    h.fake.crash(core(&first).pid);
    h.wait_state(|s| *s == CoreState::Failed).await;
    let status = h.stop().await;
    assert_eq!((&status.state, errors(&status)), (&CoreState::Stopped, NO_ERRORS));

    assert_eq!(h.start(proxy(run("dies-on-start"))).await.state, CoreState::Failed);
    h.session = None;
    let status = h.settled().await;
    assert_eq!((&status.state, errors(&status)), (&CoreState::Stopped, NO_ERRORS));
    h.session = Some(h.handle.open_gui_session());

    assert_eq!(h.start(proxy(run("bad-check"))).await.state, CoreState::Failed);
    let status = h.start(proxy(run("ok"))).await;
    assert_eq!((&status.state, errors(&status)), (&CoreState::Running, NO_ERRORS));
}

#[tokio::test(start_paused = true)]
async fn the_running_core_is_published_only_while_its_process_is_up() {
    let h = Harness::new();
    let old = h.start(proxy(run("ok"))).await;

    // Checking a replacement: the old process still runs and is still the one published.
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    let checking = h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(checking.running, old.running);

    // Once the old process is stopped, nothing is published until the new one answers.
    h.handle.start_core(proxy(run("slow-ready"))).await.unwrap();
    let pid = h.spawned(2).await;
    let starting = h.status();
    assert_eq!((starting.state, starting.running), (CoreState::Starting, None));
    let status = h.settled().await;
    assert_eq!((core(&status).pid, status.invocation_id), (pid, 2));

    let status = h.start(proxy(run("dies-on-start"))).await;
    assert_eq!((status.state, status.running), (CoreState::Failed, None));
}

#[tokio::test(start_paused = true)]
async fn the_running_core_carries_the_profile_id_of_its_config() {
    let h = Harness::new();
    let a = h.start(proxy(of("a", "ok"))).await;
    assert_eq!(core(&a).profile_id, "a");

    // Checking b: the old process and its profile ID are still the ones published.
    h.handle.start_core(proxy(of("b", "slow-check"))).await.unwrap();
    let checking = h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(core(&checking).profile_id, "a");
    let b = h.settled().await;
    assert_eq!((core(&b).profile_id.as_str(), b.invocation_id), ("b", 2));

    assert_eq!(h.stop().await.running, None);
    let failed = h.start(proxy(of("d", "dies-on-start"))).await;
    assert_eq!((failed.state, failed.running), (CoreState::Failed, None));
}

#[tokio::test(start_paused = true)]
async fn stop_core_stops_the_core_and_runs_the_hooks_again_without_one() {
    let h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    let status = h.stop().await;
    assert_eq!((status.state, status.running.is_some()), (CoreState::Stopped, false));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), [DownReason::Stop]);

    assert_eq!(h.stop().await.state, CoreState::Stopped);
    assert_eq!(h.downs.take_with_generations(), [(DownReason::Stop, 1)]);
    assert_eq!(h.fake.spawned(), 1);
}

#[tokio::test(start_paused = true)]
async fn core_ignoring_sigterm_is_killed_after_the_timeout() {
    let h = Harness::new();
    let status = h.start(proxy(run("ignores-sigterm"))).await;
    let pid = core(&status).pid;
    let started = tokio::time::Instant::now();
    h.stop().await;
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(h.fake.world().signals, [(pid, "TERM"), (pid, "KILL")]);
    assert_eq!(h.status().last_exit.unwrap().signal, Some(9));
}

#[tokio::test(start_paused = true)]
async fn readiness_has_no_deadline() {
    for behavior in ["never-ready", "hung-probe"] {
        let h = Harness::new();
        h.handle.start_core(proxy(run(behavior))).await.unwrap();
        let starting = h.spawned(1).await;
        h.wait_state(|s| *s == CoreState::Starting).await;
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert_eq!(h.status().state, CoreState::Starting, "{behavior}");
        assert!(h.fake.live(starting) && h.fake.world().signals.is_empty(), "{behavior}");

        let status = h.stop().await;
        assert_eq!((status.state, status.failure_reason), (CoreState::Stopped, None), "{behavior}");
        assert!(!h.fake.live(starting), "{behavior}");
        assert_eq!(h.downs.take(), [DownReason::Stop], "{behavior}");
    }
}

#[tokio::test(start_paused = true)]
async fn startup_output_is_the_latest_process_until_it_answers() {
    let h = Harness::new();
    h.handle.start_core(proxy(run("gated"))).await.unwrap();
    let first = h.spawned(1).await;
    h.fake.write(first, "updated rule-set geosite-cn");
    let output = h.handle.startup_output().borrow().clone();
    assert_eq!((output.invocation_id, Vec::from(output.lines)), (1, vec![format!("spawned {first}"), "updated rule-set geosite-cn".into()]));

    h.fake.world().gate.send_replace(true);
    assert_eq!(h.settled().await.state, CoreState::Running);
    h.fake.write(first, "after the API answered");
    assert_eq!(h.handle.startup_output().borrow().written, 2);

    // A replacement starts another record.
    h.handle.start_core(proxy(run("never-ready"))).await.unwrap();
    let second = h.spawned(2).await;
    let output = h.handle.startup_output().borrow().clone();
    assert_eq!((output.invocation_id, Vec::from(output.lines)), (2, vec![format!("spawned {second}")]));
}

#[tokio::test(start_paused = true)]
async fn a_start_failing_before_its_process_has_no_startup_output() {
    let h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    assert_eq!(h.handle.startup_output().borrow().invocation_id, running.invocation_id);

    let failed = h.start(proxy(with("{".into(), prefer(ports().0)))).await;
    assert_eq!((failed.state, failed.failure_reason, failed.invocation_id), (CoreState::Failed, Some(FailureReason::ConfigInvalid), running.invocation_id));
    assert_eq!(*h.handle.startup_output().borrow(), StartupOutput::default());
}

#[tokio::test(start_paused = true)]
async fn stop_core_during_a_start_answers_once_the_core_is_down() {
    let h = Harness::new();
    h.handle.start_core(proxy(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(1).await;
    let status = h.stop().await;
    assert_eq!((status.state, status.running.is_some()), (CoreState::Stopped, false));
    assert!(!h.fake.live(starting));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn a_start_ended_during_readiness_is_stopping_until_its_process_is_gone() {
    for session_closes in [false, true] {
        let mut h = Harness::new();
        h.handle.start_core(proxy(run("stuck-starting"))).await.unwrap();
        let starting = h.spawned(1).await;
        h.wait_state(|s| *s == CoreState::Starting).await;
        let stop = h.handle.clone();
        let stopped = tokio::spawn(async move {
            if !session_closes {
                stop.stop_core().await.unwrap();
            }
        });
        if session_closes {
            h.session = None;
        }
        let stopping = h.wait_state(|s| *s != CoreState::Starting).await;
        assert_eq!((stopping.state, stopping.running.is_some()), (CoreState::Stopping, false), "session closes: {session_closes}");
        assert!(h.fake.live(starting), "published before the process is gone");
        stopped.await.unwrap();
        let status = h.settled().await;
        assert_eq!((status.state, status.running.is_some()), (CoreState::Stopped, false));
        assert!(!h.fake.live(starting));
        assert_eq!(h.fake.world().signals, [(starting, "TERM"), (starting, "KILL")]);
        assert_eq!(h.downs.take(), [DownReason::Stop]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_new_start_during_a_start_ends_it_and_other_commands_do_not() {
    let h = Harness::new();
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.handle.set_system_proxy(false).await.unwrap();
    h.handle.work_dir_size().await.unwrap();
    assert_eq!((h.status().state, h.fake.world().checks), (CoreState::CheckingConfig, 1), "still the first check");

    let status = h.start(proxy(run("slow-ready"))).await;
    assert_eq!((status.state, status.invocation_id), (CoreState::Running, 1));
    assert_eq!(h.fake.world().checks, 2);
    assert_eq!(h.fake.spawned(), 1);

    h.handle.start_core(proxy(run("never-ready"))).await.unwrap();
    let starting = h.spawned(2).await;
    h.handle.start_core(tun(run("never-ready"))).await.unwrap();
    let next = h.spawned(3).await;
    let status = h.status();
    assert_eq!((status.state, status.invocation_id), (CoreState::Starting, 3));
    assert!(!h.fake.live(starting) && h.fake.live(next));
    assert_eq!(h.fake.behavior_of(next), "never-ready");
    let runtime: Value = serde_json::from_str(&h.fake.runtime_config_of(next)).unwrap();
    assert!(runtime["inbounds"].as_array().unwrap().iter().any(|i| i["type"] == "tun"), "the latest request");
    // The process given way to went down as stopped: the next one is checked before it spawns.
    assert_eq!(h.fake.world().checks, 4);
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn commands_during_readiness_do_not_restart_the_probe() {
    let h = Harness::new();
    h.handle.start_core(proxy(run("slow-probe"))).await.unwrap();
    h.spawned(1).await;
    // A status query every 50 ms, more often than one probe takes.
    for _ in 0..120 {
        h.handle.work_dir_size().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(h.settled().await.state, CoreState::Running);
}

#[tokio::test(start_paused = true)]
async fn a_start_needs_a_gui_session() {
    let mut h = Harness::without_session();
    assert!(matches!(h.handle.start_core(proxy(run("ok"))).await, Err(Error::NoGuiSession)));
    assert_eq!(h.settled().await.state, CoreState::Stopped);
    assert_eq!(h.fake.spawned(), 0);

    h.session = Some(h.handle.open_gui_session());
    assert_eq!(h.settled().await.state, CoreState::Stopped);
    assert_eq!(h.start(proxy(run("ok"))).await.state, CoreState::Running);
}

#[tokio::test(start_paused = true)]
async fn the_last_session_closing_stops_the_core() {
    let mut h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;

    let other = h.handle.open_gui_session();
    drop(other);
    let status = h.settled().await;
    assert_eq!((status.state, status.invocation_id), (CoreState::Running, running.invocation_id));

    h.session = None;
    let status = h.settled().await;
    assert_eq!((status.state, status.running.is_some()), (CoreState::Stopped, false));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn the_last_session_closing_and_another_opening_at_once_still_stop_the_core() {
    let mut h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    h.session = None;
    h.session = Some(h.handle.open_gui_session());
    let status = h.settled().await;
    assert_eq!(status.state, CoreState::Stopped);
    assert!(!h.fake.live(core(&running).pid));

    let running = h.start(proxy(run("ok"))).await;
    h.session = None;
    h.session = Some(h.handle.open_gui_session());
    let status = h.start(proxy(run("ok"))).await;
    assert_eq!((status.state, status.invocation_id), (CoreState::Running, running.invocation_id + 1));
    assert!(!h.fake.live(core(&running).pid));
}

#[tokio::test(start_paused = true)]
async fn the_last_session_closing_during_a_start_ends_it() {
    let mut h = Harness::new();
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.session = None;
    assert_eq!(h.settled().await.state, CoreState::Stopped);
    let checking = h.fake.world().checking;
    assert_eq!((checking, h.fake.spawned()), (0, 0));

    h.session = Some(h.handle.open_gui_session());
    h.handle.start_core(proxy(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(1).await;
    h.session = None;
    assert_eq!(h.settled().await.state, CoreState::Stopped);
    assert!(!h.fake.live(starting));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn the_last_session_closing_while_the_old_core_stops_prevents_the_spawn() {
    let mut h = Harness::new();
    h.start(proxy(run("ignores-sigterm"))).await;
    h.handle.start_core(proxy(run("ok"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::Replacing).await;
    h.session = None;
    let status = h.settled().await;
    assert_eq!(status.state, CoreState::Stopped);
    assert_eq!(h.fake.spawned(), 1, "the replacement never spawned");
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn a_replacement_abandoned_before_its_spawn_restores_the_system_settings_before_the_next_check() {
    let h = Harness::new();
    h.start(proxy(run("ignores-sigterm"))).await;
    h.handle.start_core(proxy(run("ok"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::Replacing).await;
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    h.wait_status(|s| s.state == CoreState::CheckingConfig && s.running.is_none()).await;
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Stop], "restored while the next config is checked");
    let status = h.stop().await;
    assert_eq!(status.state, CoreState::Stopped);
    assert_eq!(h.fake.spawned(), 1);
    assert_eq!(h.downs.take(), [DownReason::Stop], "run again for the last core");
}

#[tokio::test(start_paused = true)]
async fn stop_core_answers_with_what_its_hooks_failed_to_put_back() {
    let h = Harness::new();
    h.start(proxy(run("ok"))).await;
    let failure = NotRestored { setting: SystemSetting::SystemDns, error: "SCDynamicStoreRemoveValue failed".into() };
    *h.downs.1.lock().unwrap() = vec![failure.clone()];
    let stopped = h.handle.stop_core().await.unwrap();
    assert_eq!((stopped.status.state, stopped.not_restored), (CoreState::Stopped, vec![failure]));
    // With no core, the hooks run again; this time they put everything back.
    h.downs.1.lock().unwrap().clear();
    assert_eq!(h.handle.stop_core().await.unwrap().not_restored, []);
    assert_eq!(h.downs.take(), [DownReason::Stop, DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn the_last_session_closing_as_the_replacement_becomes_ready_stops_it() {
    let mut h = Harness::new();
    let old = h.start(proxy(run("ok"))).await;
    h.handle.start_core(proxy(run("gated"))).await.unwrap();
    let starting = h.spawned(2).await;
    h.session = None;
    h.fake.world().gate.send_replace(true);
    let status = h.settled().await;
    // Never running: terminated while starting, not stopped after it started.
    assert_eq!((status.state, status.invocation_id, status.running.is_some()), (CoreState::Stopped, 2, false));
    assert!(!h.fake.live(core(&old).pid) && !h.fake.live(starting));
    assert_eq!(h.downs.take_with_generations(), [(DownReason::Replace, 1), (DownReason::Stop, 2)]);
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_a_start_ends_it() {
    let h = Harness::new();
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.handle.shutdown().await;
    assert_eq!(h.fake.spawned(), 0);
    assert_eq!(h.status().state, CoreState::Stopped);

    let h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    h.handle.start_core(proxy(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(2).await;
    h.handle.shutdown().await;
    assert!(!h.fake.live(core(&running).pid) && !h.fake.live(starting));
    assert_eq!(h.downs.take_with_generations(), [(DownReason::Replace, 1), (DownReason::Shutdown, 2)]);
}

#[tokio::test(start_paused = true)]
async fn clearing_the_working_directory_stops_the_core_first() {
    let h = Harness::new();
    let work = h.dir.path().join("core");
    let fill = || {
        std::fs::create_dir_all(work.join("sub")).unwrap();
        std::fs::write(work.join("cache.db"), [0u8; 100]).unwrap();
        std::fs::write(work.join("sub/rule-set.srs"), [0u8; 20]).unwrap();
    };
    fill();
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 120);

    let running = h.start(proxy(run("ok"))).await;
    std::fs::write(h.dir.path().join("outside"), []).unwrap();
    assert_eq!(h.handle.clear_working_directory_contents().await.unwrap(), 0);
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.handle.status().borrow().state, CoreState::Stopped);
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);
    assert!(work.is_dir(), "the directory itself stays");
    assert!(h.dir.path().join("outside").exists(), "what is outside it stays");

    // A start in progress ends.
    fill();
    h.handle.start_core(proxy(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(2).await;
    h.handle.clear_working_directory_contents().await.unwrap();
    assert!(!h.fake.live(starting));
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);

    // So does a check in progress, before the directory is emptied.
    fill();
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(h.fake.world().checking, 1);
    h.handle.clear_working_directory_contents().await.unwrap();
    assert_eq!(h.fake.world().checking, 0);
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);

    assert_eq!(h.start(proxy(run("bad-check"))).await.state, CoreState::Failed);
    h.handle.clear_working_directory_contents().await.unwrap();
    assert_eq!(errors(&h.status()), NO_ERRORS);
}

#[tokio::test(start_paused = true)]
async fn a_clear_sent_while_another_is_in_progress_runs_after_it() {
    let h = Harness::new();
    let work = h.dir.path().join("core");
    let fill = || {
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("cache.db"), [0u8; 100]).unwrap();
    };

    // The first waits for a core slow to stop; the second arrives meanwhile.
    let running = h.start(proxy(run("ignores-sigterm"))).await;
    let second = async {
        h.wait_state(|s| *s == CoreState::Stopping).await;
        fill();
        h.handle.clear_working_directory_contents().await
    };
    let (first, second) = tokio::join!(h.handle.clear_working_directory_contents(), second);
    assert_eq!((first.unwrap(), second.unwrap()), (0, 0));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);

    // The first ends a check in progress; the second arrives before it.
    fill();
    h.handle.start_core(proxy(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    let (first, second) = tokio::join!(h.handle.clear_working_directory_contents(), h.handle.clear_working_directory_contents());
    assert_eq!((first.unwrap(), second.unwrap()), (0, 0));
    assert_eq!(h.fake.world().checking, 0);
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);
}

fn occupied(ip: Ipv4Addr) -> (TcpListener, u16) {
    let listener = TcpListener::bind((ip, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

#[tokio::test(start_paused = true)]
async fn the_proxy_inbound_gets_the_port_asked_for() {
    let h = Harness::new();
    let status = h.start(proxy(run("ok"))).await;
    assert_eq!(proxy_port(&status), Some(ports().0));
    assert_eq!(core(&status).endpoint.port, ports().1);
}

#[tokio::test(start_paused = true)]
async fn a_port_that_cannot_be_bound_fails_the_start_and_names_a_free_one() {
    let h = Harness::new();
    let running = h.start(proxy(run("ok"))).await;
    let (_listener, port) = occupied(Ipv4Addr::LOCALHOST);
    let status = h.start(proxy(with(profile("ok"), prefer(port)))).await;
    assert_eq!((status.state, status.failure_reason, &status.running), (CoreState::Failed, Some(FailureReason::PortUnavailable), &None));
    let [unavailable] = status.unavailable_ports[..] else { panic!("{:?}", status.unavailable_ports) };
    assert_eq!((unavailable.kind, unavailable.port), (PortKind::Proxy, port));
    let suggested = unavailable.suggested.unwrap();
    assert!(suggested > port);
    assert!(status.last_error.unwrap().contains(&port.to_string()));
    assert!(!h.fake.live(core(&running).pid), "the running core stops as with any failed start");
    assert_eq!(h.fake.world().checks, 1, "nothing was checked");

    let status = h.start(proxy(with(profile("ok"), prefer(suggested)))).await;
    assert_eq!((&status.state, errors(&status)), (&CoreState::Running, NO_ERRORS));
    assert_eq!(proxy_port(&status), Some(suggested));
}

#[tokio::test(start_paused = true)]
async fn the_ports_the_replaced_core_holds_stay_available_to_its_replacement() {
    let h = Harness::new();
    let (listener, port) = occupied(Ipv4Addr::LOCALHOST);
    drop(listener);
    let first = h.start(proxy(with(profile("ok"), prefer(port)))).await;
    assert_eq!(proxy_port(&first), Some(port));
    // What the fake core does not do itself: hold its port on 127.0.0.1.
    let _held = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    let second = h.start(tun(with(profile("ok"), prefer(port)))).await;
    assert_eq!((&second.state, second.invocation_id, proxy_port(&second)), (&CoreState::Running, first.invocation_id + 1, Some(port)));
}

#[tokio::test(start_paused = true)]
async fn listening_on_the_lan_finds_the_port_taken_on_another_address() {
    let Some(ip) = if_addrs::get_if_addrs().unwrap().into_iter().find_map(|interface| match interface.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() => Some(ip),
        _ => None,
    }) else {
        return;
    };
    let h = Harness::new();
    let (_other, port) = occupied(ip);
    let first = h.start(proxy(with(profile("ok"), prefer(port)))).await;
    assert_eq!(proxy_port(&first), Some(port), "free on 127.0.0.1");

    let lan = h.start(proxy(with(profile("ok"), Overrides { allow_lan: true, ..prefer(port) }))).await;
    assert_eq!(lan.failure_reason, Some(FailureReason::PortUnavailable), "{ip}:{port} is taken");
    assert_eq!(lan.unavailable_ports[0].port, port);
}

#[tokio::test(start_paused = true)]
async fn a_port_the_config_uses_itself_is_unavailable() {
    let h = Harness::new();
    let port = ports().0;
    let own = format!(r#"{{"inbounds": [{{"type": "mixed", "listen_port": {port}}}], "outbounds": [{{"type": "direct", "tag": "ok"}}]}}"#);
    let status = h.start(proxy(with(own, prefer(port)))).await;
    assert_eq!(status.failure_reason, Some(FailureReason::PortUnavailable));
    let [unavailable] = status.unavailable_ports[..] else { panic!("{:?}", status.unavailable_ports) };
    assert_eq!((unavailable.kind, unavailable.port), (PortKind::Proxy, port));
    assert!(unavailable.suggested.is_some_and(|suggested| suggested > port && suggested != ports().1));
}

#[tokio::test(start_paused = true)]
async fn the_api_service_gets_the_settings_and_its_own_port() {
    let h = Harness::new();
    let overrides = Overrides { api: ApiOverrides { port: ports().1, secret: "a".repeat(48), ..Default::default() }, ..prefer(ports().0) };
    let status = h.start(proxy(with(profile("ok"), overrides))).await;
    let endpoint = core(&status).endpoint.clone();
    assert_eq!((proxy_port(&status), endpoint.port), (Some(ports().0), ports().1));
    assert_eq!(endpoint.secret, "a".repeat(48));
    assert_eq!(core(&status).overrides.api.port, endpoint.port);

    let same = Overrides { api: ApiOverrides { port: ports().0, ..Default::default() }, ..prefer(ports().0) };
    let status = h.start(proxy(with(profile("ok"), same))).await;
    let [unavailable] = status.unavailable_ports[..] else { panic!("{:?}", status.unavailable_ports) };
    assert_eq!((unavailable.kind, unavailable.port), (PortKind::Api, ports().0));
}
