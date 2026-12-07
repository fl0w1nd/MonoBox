//! Supervisor behavior against a fake sing-box. A config picks the fake's behavior through the
//! tag of its first outbound: "ok", "bad-check", "slow-check" (checks for 60 s), "dies-on-start",
//! "fails-to-spawn" (cannot be executed), "never-ready", "slow-ready" (answers 2 s after
//! spawning), "slow-probe" (each probe takes 200 ms), "gated" (answers once the test opens the
//! gate), "ignores-sigterm", "stuck-starting" (never ready and ignores SIGTERM), "no-tun" (dies on
//! start with a tun inbound).

use std::collections::HashMap;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lifecycle::events::{NotRestored, SystemSetting};
use lifecycle::supervisor::{
    ApiEndpoint, ApplyRequest, CoreLauncher, CoreProcess, CoreState, DnsMode, DownReason, Error, ExitInfo, FailureReason, Handle, Hooks, Overrides, Policy, Run,
    GuiSession, RunningCore, Status, Supervisor, Switches,
};
use lifecycle::startup::{OutputSink, StartupOutput};
use lifecycle::state_file::JsonFile;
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
struct Downs(Arc<Mutex<Vec<(DownReason, u64)>>>, Arc<Mutex<Vec<NotRestored>>>);

impl Hooks for Downs {
    fn core_going_down(&mut self, reason: DownReason, invocation_id: u64) -> Vec<NotRestored> {
        self.0.lock().unwrap().push((reason, invocation_id));
        self.1.lock().unwrap().clone()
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

const PORT: u16 = 7890;


const PROXY: Switches = Switches { enable_system_proxy: true, enable_tun_mode: false };
const TUN: Switches = Switches { enable_system_proxy: false, enable_tun_mode: true };
const BOTH: Switches = Switches { enable_system_proxy: true, enable_tun_mode: true };
const OFF: Switches = Switches { enable_system_proxy: false, enable_tun_mode: false };

fn prefer(proxy_port: u16) -> Overrides {
    Overrides { proxy_port, ..Default::default() }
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
    with(profile(behavior), prefer(PORT))
}

fn proxy_on(run: Run) -> ApplyRequest {
    ApplyRequest { enable_system_proxy: Some(true), config: Some(run), ..Default::default() }
}

fn tun(on: bool, run: Option<Run>) -> ApplyRequest {
    ApplyRequest { enable_tun_mode: Some(on), config: run, ..Default::default() }
}

fn config(run: Run) -> ApplyRequest {
    ApplyRequest { config: Some(run), ..Default::default() }
}

fn off() -> ApplyRequest {
    ApplyRequest { enable_system_proxy: Some(false), enable_tun_mode: Some(false), config: None }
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
    _session: Option<GuiSession>,
}

impl Harness {
    fn new() -> Self {
        let mut h = Self::in_dir(tempfile::tempdir().unwrap());
        h._session = Some(h.handle.open_gui_session());
        h
    }
    fn in_dir(dir: tempfile::TempDir) -> Self {
        let (fake, downs) = (Fake::default(), Downs::default());
        let handle = Supervisor::spawn(fake.clone(), downs.clone(), policy(), dir.path(), dir.path().join("core"));
        Self { fake, downs, handle, dir, _session: None }
    }
    async fn apply(&self, request: ApplyRequest) -> Result<Status, Error> {
        self.handle.apply(request).await?;
        Ok(self.settled().await)
    }
    async fn settled(&self) -> Status {
        self.handle.work_dir_size().await.unwrap();
        self.wait_state(|s| matches!(s, CoreState::Running | CoreState::Stopped | CoreState::Failed)).await
    }
    fn status(&self) -> Status {
        self.handle.status().borrow().clone()
    }
    fn saved(&self) -> Option<Switches> {
        JsonFile::<Switches>::new(self.dir.path().join("helper-settings.json")).load().unwrap()
    }
    /// A directory where the settings file's temporary copy goes makes saving it fail.
    fn break_saving(&self) {
        std::fs::create_dir(self.dir.path().join("helper-settings.tmp")).unwrap();
    }
    fn fix_saving(&self) {
        std::fs::remove_dir(self.dir.path().join("helper-settings.tmp")).unwrap();
    }
    async fn spawned(&self, n: u32) -> u32 {
        while self.fake.spawned() < n {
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

#[tokio::test(start_paused = true)]
async fn a_switch_on_brings_the_core_up_with_fresh_credentials() {
    let h = Harness::new();
    let before = unix_ms();
    let status = h.apply(proxy_on(run("ok"))).await.unwrap();
    assert_eq!(status.state, CoreState::Running);
    assert!((before..=unix_ms()).contains(&core(&status).spawn_time_ms));
    assert_eq!((status.invocation_id, status.desired_switches, status.switch_request_count), (1, PROXY, 1));
    assert_eq!(core(&status).core_version, "1.14.0-fake");
    assert_eq!(core(&status).tun, None);
    let first = core(&status).endpoint.clone();
    assert!(h.fake.live(core(&status).pid));
    assert_eq!(h.saved(), Some(PROXY));

    let again = h.apply(tun(true, Some(run("ok")))).await.unwrap();
    assert_eq!((again.invocation_id, again.desired_switches), (2, BOTH));
    assert!(core(&again).tun.is_some());
    assert_ne!(first.secret, core(&again).endpoint.secret);
    assert!(!h.fake.live(core(&status).pid), "old process stopped");
    assert_eq!(h.downs.take(), [DownReason::Replace]);
    assert_eq!(h.saved(), Some(BOTH));
}

#[tokio::test(start_paused = true)]
async fn the_running_core_carries_the_config_it_was_started_from_and_runs() {
    let h = Harness::new();
    let first = with(
        r#"{"outbounds":[{"type":"direct","tag":"ok"}],"services":[{"type":"api","dashboard":true}]}"#.into(),
        prefer(PORT),
    );
    let running = h.apply(proxy_on(first.clone())).await.unwrap();
    assert_eq!(&*core(&running).config_json, first.config_json);
    assert_eq!(&*core(&running).runtime_json, h.fake.runtime_config_of(core(&running).pid));
    assert!(core(&running).endpoint.web_dashboard);

    // A replacement under check leaves the running process, and its configs, in the status.
    h.handle.apply(config(run("slow-check"))).await.unwrap();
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

    let running = h.apply(config(first)).await.unwrap();
    assert!(core(&running).endpoint.web_dashboard);
    assert!(h.apply(off()).await.unwrap().running.is_none());
}

#[tokio::test(start_paused = true)]
async fn only_another_config_overrides_or_tun_switch_replaces_the_running_core() {
    let h = Harness::new();
    let both = ApplyRequest { enable_system_proxy: Some(true), enable_tun_mode: Some(true), config: Some(run("ok")) };
    let running = h.apply(both).await.unwrap();

    let status = h.apply(ApplyRequest { enable_system_proxy: Some(false), ..Default::default() }).await.unwrap();
    assert_eq!((status.invocation_id, core(&status).pid, status.desired_switches), (running.invocation_id, core(&running).pid, TUN));
    assert_eq!(status.switch_request_count, running.switch_request_count + 1);
    assert_eq!(h.apply(config(run("ok"))).await.unwrap().invocation_id, running.invocation_id);

    let lan = Overrides { allow_lan: true, ..prefer(PORT) };
    assert_eq!(h.apply(config(with(profile("ok"), lan.clone()))).await.unwrap().invocation_id, running.invocation_id + 1);
    let mut apns = lan;
    apns.tun.exclude_apns = true;
    assert_eq!(h.apply(config(with(profile("ok"), apns.clone()))).await.unwrap().invocation_id, running.invocation_id + 2);
    let other = h.apply(config(with(profile("slow-ready"), apns))).await.unwrap();
    assert_eq!(other.invocation_id, running.invocation_id + 3);
    assert!(core(&other).overrides.tun.exclude_apns);
    assert_eq!(h.downs.take(), [DownReason::Replace; 3]);
    assert!(h.fake.world().signals.iter().all(|s| s.1 == "TERM"));
}

#[tokio::test(start_paused = true)]
async fn a_config_alone_is_kept_in_memory_without_saving_or_counting() {
    let h = Harness::new();
    let status = h.apply(config(run("ok"))).await.unwrap();
    assert_eq!((status.state, status.switch_request_count, status.invocation_id), (CoreState::Stopped, 0, 0));
    assert_eq!(h.saved(), None);

    // Accepted while the switches cannot be saved, since it saves nothing.
    h.break_saving();
    h.apply(config(run("slow-ready"))).await.unwrap();
    h.fix_saving();
    let status = h.apply(ApplyRequest { enable_system_proxy: Some(true), ..Default::default() }).await.unwrap();
    assert_eq!(status.state, CoreState::Running);
    assert_eq!(h.fake.behavior_of(core(&status).pid), "slow-ready");
}

#[tokio::test(start_paused = true)]
async fn a_switch_on_without_a_config_waits_for_one() {
    let h = Harness::new();
    let status = h.apply(ApplyRequest { enable_tun_mode: Some(true), ..Default::default() }).await.unwrap();
    assert_eq!((status.state, status.desired_switches), (CoreState::Stopped, TUN));
    assert_eq!(h.fake.spawned(), 0);
    let status = h.apply(config(run("ok"))).await.unwrap();
    assert_eq!(status.state, CoreState::Running);
    assert!(core(&status).tun.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_failed_check_stops_the_running_core_and_turns_the_switches_off() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    let status = h.apply(config(run("bad-check"))).await.unwrap();
    assert_eq!((status.state, status.desired_switches), (CoreState::Failed, Switches::OFF));
    assert!(status.last_error.unwrap().contains("unknown type"));
    assert_eq!(status.last_exit, None, "the check failed, the old core did not");
    assert_eq!(status.failure_reason, Some(FailureReason::ConfigCheckFailed));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.saved(), Some(Switches::OFF));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn a_replacement_that_fails_to_start_is_fatal() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    let status = h.apply(config(run("dies-on-start"))).await.unwrap();
    assert_eq!((status.state, status.desired_switches), (CoreState::Failed, Switches::OFF));
    assert!(status.last_exit.unwrap().process_output_excerpt.contains("bind"));
    assert!(status.last_error.unwrap().contains("address already in use"), "its last line names the cause");
    assert_eq!(status.failure_reason, Some(FailureReason::StartFailed), "a failed start, not a crash");
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.saved(), Some(Switches::OFF));
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Exited]);

    // Nothing to run at all is the same failure.
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    let status = h.apply(config(run("fails-to-spawn"))).await.unwrap();
    assert_eq!((status.state, status.desired_switches, &status.running), (CoreState::Failed, Switches::OFF, &None));
    assert!(status.last_error.unwrap().contains("permission denied"));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Exited]);
}

#[tokio::test(start_paused = true)]
async fn a_crash_during_a_check_ends_the_start_once() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.handle.apply(config(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.fake.crash(core(&running).pid);
    let status = h.settled().await;
    assert_eq!((status.state, status.desired_switches, status.failure_reason), (CoreState::Failed, Switches::OFF, Some(FailureReason::ExitedUnexpectedly)));
    assert_eq!(h.fake.spawned(), 1, "the checked config never ran");
    assert_eq!(h.downs.take(), [DownReason::Exited]);
}

#[tokio::test(start_paused = true)]
async fn tun_on_reports_the_dns_address() {
    let h = Harness::new();
    let status = h.apply(tun(true, Some(run("ok")))).await.unwrap();
    let facts = core(&status).tun.clone().unwrap();
    assert_eq!(facts.dns_address, ["172.19.0.2", "fdfe:dcba:9876::2"]);
    assert_eq!(h.saved(), Some(TUN));
}

#[tokio::test(start_paused = true)]
async fn a_tun_address_without_room_for_dns_is_fatal_and_stops_the_running_core() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    let mut overrides = prefer(PORT);
    overrides.tun.address = vec!["172.19.0.1/32".into()];
    let status = h.apply(tun(true, Some(with(profile("ok"), overrides.clone())))).await.unwrap();
    assert_eq!((status.state, status.desired_switches), (CoreState::Failed, Switches::OFF));
    assert!(status.last_error.unwrap().contains("DNS"));
    assert_eq!(status.failure_reason, Some(FailureReason::ConfigInvalid));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.fake.world().checks, 1, "nothing was checked");

    overrides.tun.address = vec!["172.19.0.1/32".into(), "fdfe:dcba:9876::1/126".into()];
    let status = h.apply(tun(true, Some(with(profile("ok"), overrides.clone())))).await.unwrap();
    assert_eq!(core(&status).tun.as_ref().unwrap().dns_address, ["fdfe:dcba:9876::2"]);
    overrides.tun.address = vec!["172.19.0.1/32".into()];
    overrides.tun.dns_mode = Some(DnsMode::Disabled);
    let status = h.apply(config(with(profile("ok"), overrides))).await.unwrap();
    assert!(core(&status).tun.as_ref().unwrap().dns_address.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unparsable_config_is_fatal_before_anything_runs() {
    let h = Harness::new();
    let status = h.apply(proxy_on(with("{".into(), prefer(PORT)))).await.unwrap();
    assert_eq!((status.state, status.desired_switches), (CoreState::Failed, Switches::OFF));
    assert_eq!(status.failure_reason, Some(FailureReason::ConfigInvalid));
    assert_eq!(h.fake.world().checks, 0);
    assert_eq!(h.fake.spawned(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_crash_is_final_and_turns_the_switches_off() {
    let h = Harness::new();
    let first = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.fake.crash(core(&first).pid);
    let status = h.wait_state(|s| *s == CoreState::Failed).await;
    assert_eq!(status.failure_reason, Some(FailureReason::ExitedUnexpectedly));
    assert_eq!((status.desired_switches, &status.running), (Switches::OFF, &None));
    let exit = status.last_exit.unwrap();
    assert_eq!((exit.code, exit.process_output_excerpt.as_str()), (Some(2), "panic: boom"));
    assert_eq!(h.saved(), Some(Switches::OFF));
    assert_eq!(h.downs.take(), [DownReason::Exited]);

    // Neither a config nor the owner's return acknowledges it or starts anything.
    assert_eq!(h.apply(config(run("ok"))).await.unwrap().state, CoreState::Failed);
    h.handle.set_user_session_active(false).await.unwrap();
    h.handle.set_user_session_active(true).await.unwrap();
    let status = h.settled().await;
    assert_eq!((status.state, status.failure_reason), (CoreState::Failed, Some(FailureReason::ExitedUnexpectedly)));
    assert_eq!(h.fake.spawned(), 1);
}

fn errors(status: &Status) -> (Option<String>, Option<ExitInfo>, Option<FailureReason>) {
    (status.last_error.clone(), status.last_exit.clone(), status.failure_reason)
}

const NO_ERRORS: (Option<String>, Option<ExitInfo>, Option<FailureReason>) = (None, None, None);

#[tokio::test(start_paused = true)]
async fn trying_a_start_clears_the_failure_before_the_core_comes_up() {
    let h = Harness::new();
    let failed = h.apply(proxy_on(run("bad-check"))).await.unwrap();
    assert_eq!((failed.state, failed.failure_reason), (CoreState::Failed, Some(FailureReason::ConfigCheckFailed)));
    h.handle.apply(proxy_on(run("slow-check"))).await.unwrap();
    let checking = h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(errors(&checking), NO_ERRORS);
    assert_eq!(h.settled().await.state, CoreState::Running);

    let h = Harness::new();
    let first = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.fake.crash(core(&first).pid);
    let crashed = h.wait_state(|s| *s == CoreState::Failed).await;
    assert!(crashed.last_exit.is_some());
    h.handle.apply(proxy_on(run("slow-check"))).await.unwrap();
    let checking = h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(errors(&checking), NO_ERRORS);
    let status = h.settled().await;
    assert_eq!((&status.state, errors(&status)), (&CoreState::Running, NO_ERRORS));
}

#[tokio::test(start_paused = true)]
async fn a_retry_ended_unfinished_settles_without_the_old_failure() {
    let h = Harness::new();
    let first = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.fake.crash(core(&first).pid);
    h.wait_state(|s| *s == CoreState::Failed).await;

    // The owner leaving keeps the switches, so nothing else acknowledges the crash.
    h.handle.apply(proxy_on(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.handle.set_user_session_active(false).await.unwrap();
    let status = h.settled().await;
    assert_eq!((&status.state, status.desired_switches, errors(&status)), (&CoreState::Stopped, PROXY, NO_ERRORS));
    assert_eq!(h.fake.spawned(), 1, "the retry never ran");
    h.apply(off()).await.unwrap();
    h.handle.set_user_session_active(true).await.unwrap();

    h.apply(proxy_on(run("dies-on-start"))).await.unwrap();
    h.handle.apply(proxy_on(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(3).await;
    assert_eq!(errors(&h.wait_state(|s| *s == CoreState::Starting).await), NO_ERRORS);
    h.handle.set_user_session_active(false).await.unwrap();
    let status = h.settled().await;
    assert_eq!((&status.state, status.desired_switches, errors(&status)), (&CoreState::Stopped, PROXY, NO_ERRORS));
    assert!(!h.fake.live(starting));

    // Switching off ends it the same way.
    h.apply(off()).await.unwrap();
    h.handle.set_user_session_active(true).await.unwrap();
    h.apply(proxy_on(run("bad-check"))).await.unwrap();
    h.handle.apply(proxy_on(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    let status = h.apply(off()).await.unwrap();
    assert_eq!((&status.state, errors(&status)), (&CoreState::Stopped, NO_ERRORS));
}

#[tokio::test(start_paused = true)]
async fn a_retry_that_fails_again_publishes_its_own_failure() {
    let h = Harness::new();
    let first = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.fake.crash(core(&first).pid);
    h.wait_state(|s| *s == CoreState::Failed).await;

    let status = h.apply(proxy_on(run("bad-check"))).await.unwrap();
    assert_eq!((status.state, status.failure_reason, &status.last_exit), (CoreState::Failed, Some(FailureReason::ConfigCheckFailed), &None));
    assert!(status.last_error.unwrap().contains("unknown type"));

    let status = h.apply(proxy_on(run("dies-on-start"))).await.unwrap();
    assert_eq!((status.state, status.failure_reason), (CoreState::Failed, Some(FailureReason::StartFailed)));
    assert!(status.last_error.unwrap().contains("address already in use"));
    assert!(status.last_exit.unwrap().process_output_excerpt.contains("bind"));

    // A config that cannot be prepared fails before the check, and still replaces the last exit.
    let status = h.apply(proxy_on(with("{".into(), prefer(PORT)))).await.unwrap();
    assert_eq!((status.state, status.failure_reason, &status.last_exit), (CoreState::Failed, Some(FailureReason::ConfigInvalid), &None));
    assert!(!status.last_error.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_failure_is_acknowledged_by_reset_failed_turning_both_off_or_trying_a_start() {
    let h = Harness::new();
    let first = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.fake.crash(core(&first).pid);
    h.wait_state(|s| *s == CoreState::Failed).await;
    let status = h.handle.reset_failed().await.unwrap();
    assert_eq!((status.state, status.last_error, status.last_exit, status.failure_reason), (CoreState::Stopped, None, None, None));
    assert_eq!(h.status().state, CoreState::Stopped);

    assert_eq!(h.apply(proxy_on(run("dies-on-start"))).await.unwrap().state, CoreState::Failed);
    let status = h.apply(off()).await.unwrap();
    assert_eq!((status.state, status.last_error), (CoreState::Stopped, None));

    assert_eq!(h.apply(proxy_on(run("bad-check"))).await.unwrap().state, CoreState::Failed);
    let status = h.apply(proxy_on(run("ok"))).await.unwrap();
    assert_eq!((status.state, status.last_error), (CoreState::Running, None));
}

#[tokio::test(start_paused = true)]
async fn the_running_core_is_published_only_while_its_process_is_up() {
    let h = Harness::new();
    let old = h.apply(proxy_on(run("ok"))).await.unwrap();

    // Checking a replacement: the old process still runs and is still the one published.
    h.handle.apply(config(run("slow-check"))).await.unwrap();
    let checking = h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(checking.running, old.running);

    // Once the old process is stopped, nothing is published until the new one answers.
    h.handle.apply(config(run("slow-ready"))).await.unwrap();
    let pid = h.spawned(2).await;
    let starting = h.status();
    assert_eq!((starting.state, starting.running), (CoreState::Starting, None));
    let status = h.settled().await;
    assert_eq!((core(&status).pid, status.invocation_id), (pid, 2));

    let status = h.apply(config(run("dies-on-start"))).await.unwrap();
    assert_eq!((status.state, status.running), (CoreState::Failed, None));
}

#[tokio::test(start_paused = true)]
async fn the_running_core_carries_the_profile_id_of_its_config() {
    let h = Harness::new();
    let a = h.apply(proxy_on(of("a", "ok"))).await.unwrap();
    assert_eq!(core(&a).profile_id, "a");

    // Checking b: the old process and its profile ID are still the ones published.
    h.handle.apply(config(of("b", "slow-check"))).await.unwrap();
    let checking = h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(core(&checking).profile_id, "a");
    let b = h.settled().await;
    assert_eq!((core(&b).profile_id.as_str(), b.invocation_id), ("b", 2));

    // The same content from another profile is another config.
    let c = h.apply(config(of("c", "slow-check"))).await.unwrap();
    assert_eq!((core(&c).profile_id.as_str(), c.invocation_id), ("c", 3));

    assert_eq!(h.apply(off()).await.unwrap().running, None);
    let failed = h.apply(proxy_on(of("d", "dies-on-start"))).await.unwrap();
    assert_eq!((failed.state, failed.running), (CoreState::Failed, None));
}

#[tokio::test(start_paused = true)]
async fn acknowledging_during_a_start_leaves_it_going() {
    let h = Harness::new();
    h.apply(proxy_on(run("dies-on-start"))).await.unwrap();
    h.handle.apply(proxy_on(run("slow-ready"))).await.unwrap();
    h.spawned(2).await;
    let status = h.handle.reset_failed().await.unwrap();
    assert_eq!((status.state, status.last_error), (CoreState::Starting, None));
    assert_eq!(h.settled().await.state, CoreState::Running);
}

#[tokio::test(start_paused = true)]
async fn both_off_stops_the_core_and_records_the_switches() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    let status = h.apply(off()).await.unwrap();
    assert_eq!((status.state, status.desired_switches, &status.running), (CoreState::Stopped, Switches::OFF, &None));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.saved(), Some(Switches::OFF));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn core_ignoring_sigterm_is_killed_after_the_timeout() {
    let h = Harness::new();
    let status = h.apply(proxy_on(run("ignores-sigterm"))).await.unwrap();
    let pid = core(&status).pid;
    let started = tokio::time::Instant::now();
    h.apply(off()).await.unwrap();
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(h.fake.world().signals, [(pid, "TERM"), (pid, "KILL")]);
    assert_eq!(h.status().last_exit.unwrap().signal, Some(9));
}

#[tokio::test(start_paused = true)]
async fn readiness_has_no_deadline() {
    for behavior in ["never-ready", "hung-probe"] {
        let h = Harness::new();
        h.handle.apply(proxy_on(run(behavior))).await.unwrap();
        let starting = h.spawned(1).await;
        h.wait_state(|s| *s == CoreState::Starting).await;
        tokio::time::sleep(Duration::from_secs(3600)).await;
        let status = h.status();
        assert_eq!((status.state, status.desired_switches), (CoreState::Starting, PROXY), "{behavior}");
        assert!(h.fake.live(starting) && h.fake.world().signals.is_empty(), "{behavior}");

        let status = h.apply(off()).await.unwrap();
        assert_eq!((status.state, status.failure_reason), (CoreState::Stopped, None), "{behavior}");
        assert!(!h.fake.live(starting), "{behavior}");
        assert_eq!(h.downs.take(), [DownReason::Stop], "{behavior}");
    }
}

#[tokio::test(start_paused = true)]
async fn startup_output_is_the_latest_process_until_it_answers() {
    let h = Harness::new();
    h.handle.apply(proxy_on(run("gated"))).await.unwrap();
    let first = h.spawned(1).await;
    h.fake.write(first, "updated rule-set geosite-cn");
    let output = h.handle.startup_output().borrow().clone();
    assert_eq!((output.invocation_id, Vec::from(output.lines)), (1, vec![format!("spawned {first}"), "updated rule-set geosite-cn".into()]));

    h.fake.world().gate.send_replace(true);
    assert_eq!(h.settled().await.state, CoreState::Running);
    h.fake.write(first, "after the API answered");
    assert_eq!(h.handle.startup_output().borrow().written, 2);

    // A replacement starts another record.
    h.handle.apply(config(run("never-ready"))).await.unwrap();
    let second = h.spawned(2).await;
    let output = h.handle.startup_output().borrow().clone();
    assert_eq!((output.invocation_id, Vec::from(output.lines)), (2, vec![format!("spawned {second}")]));
}

#[tokio::test(start_paused = true)]
async fn a_start_failing_before_its_process_has_no_startup_output() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    assert_eq!(h.handle.startup_output().borrow().invocation_id, running.invocation_id);

    // The profile's own inbound holds the only port the preference allows.
    let taken = with(r#"{"inbounds":[{"type":"mixed","listen_port":65535}],"outbounds":[{"type":"direct","tag":"ok"}]}"#.into(), prefer(65535));
    let failed = h.apply(config(taken)).await.unwrap();
    assert_eq!((failed.state, failed.failure_reason, failed.invocation_id), (CoreState::Failed, Some(FailureReason::StartFailed), running.invocation_id));
    assert_eq!(*h.handle.startup_output().borrow(), StartupOutput::default());
}

#[tokio::test(start_paused = true)]
async fn both_off_during_a_start_ends_it() {
    let h = Harness::new();
    h.handle.apply(proxy_on(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(1).await;
    let status = h.apply(off()).await.unwrap();
    assert_eq!((status.state, status.desired_switches, status.running.is_some()), (CoreState::Stopped, Switches::OFF, false));
    assert!(!h.fake.live(starting));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn a_start_ended_during_readiness_is_stopping_until_its_process_is_gone() {
    for owner_leaves in [false, true] {
        let h = Harness::new();
        h.handle.apply(proxy_on(run("stuck-starting"))).await.unwrap();
        let starting = h.spawned(1).await;
        h.wait_state(|s| *s == CoreState::Starting).await;
        if owner_leaves {
            h.handle.set_user_session_active(false).await.unwrap();
        } else {
            h.handle.apply(off()).await.unwrap();
        }
        let stopping = h.wait_state(|s| *s != CoreState::Starting).await;
        assert_eq!((stopping.state, stopping.running.is_some()), (CoreState::Stopping, false), "owner leaves: {owner_leaves}");
        assert!(h.fake.live(starting), "published before the process is gone");
        let status = h.settled().await;
        assert_eq!((status.state, status.running.is_some()), (CoreState::Stopped, false));
        assert!(!h.fake.live(starting));
        assert_eq!(h.fake.world().signals, [(starting, "TERM"), (starting, "KILL")]);
        assert_eq!(h.downs.take(), [DownReason::Stop]);
    }
}

#[tokio::test(start_paused = true)]
async fn another_target_during_a_start_ends_it_and_the_same_one_does_not() {
    let h = Harness::new();
    h.handle.apply(proxy_on(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.handle.apply(config(run("slow-check"))).await.unwrap();
    h.handle.apply(ApplyRequest { enable_system_proxy: Some(true), ..Default::default() }).await.unwrap();
    h.handle.work_dir_size().await.unwrap();
    assert_eq!((h.status().state, h.fake.world().checks), (CoreState::CheckingConfig, 1), "still the first check");

    // Another config during the check: the next one starts, nothing ran meanwhile.
    let status = h.apply(config(run("slow-ready"))).await.unwrap();
    assert_eq!((status.state, status.invocation_id), (CoreState::Running, 1));
    assert_eq!(h.fake.world().checks, 2);
    assert_eq!(h.fake.spawned(), 1);

    // Another config during readiness: the new process gives way.
    h.handle.apply(config(run("never-ready"))).await.unwrap();
    let starting = h.spawned(2).await;
    h.handle.apply(tun(true, None)).await.unwrap();
    let next = h.spawned(3).await;
    let status = h.status();
    assert_eq!((status.state, status.desired_switches, status.invocation_id), (CoreState::Starting, BOTH, 3), "the tun switch with the latest config");
    assert!(!h.fake.live(starting) && h.fake.live(next));
    // The process given way to went down as stopped: the next one is checked before it spawns.
    assert_eq!(h.fake.world().checks, 4);
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn commands_during_readiness_do_not_restart_the_probe() {
    let h = Harness::new();
    h.handle.apply(proxy_on(run("slow-probe"))).await.unwrap();
    h.spawned(1).await;
    // A status query every 50 ms, more often than one probe takes.
    for _ in 0..120 {
        h.handle.work_dir_size().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(h.settled().await.state, CoreState::Running);
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn switches_saved_but_not_synced_are_taken() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::new();
    let dir = h.dir.path();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o300)).unwrap();
    if std::fs::File::open(dir).is_ok() {
        return; // root reads it anyway
    }
    let accepted = h.handle.apply(ApplyRequest { enable_system_proxy: Some(true), ..Default::default() }).await;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    accepted.unwrap();
    assert_eq!(h.saved(), Some(PROXY));
    let status = h.status();
    assert_eq!((status.desired_switches, status.switch_request_count), (PROXY, 1));
}

#[tokio::test(start_paused = true)]
async fn switches_that_cannot_be_saved_change_nothing() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.break_saving();
    let error = h.handle.apply(tun(true, Some(run("slow-ready")))).await.unwrap_err();
    assert!(matches!(error, Error::StateWriteFailed(_)));
    assert!(std::error::Error::source(&error).is_some(), "the I/O error is the source");
    let status = h.settled().await;
    assert_eq!((status.invocation_id, core(&status).pid, status.desired_switches, status.switch_request_count), (running.invocation_id, core(&running).pid, PROXY, 1));
    assert_eq!(h.saved(), Some(PROXY));

    // The config that came with it was not taken either.
    h.fix_saving();
    let status = h.apply(tun(true, None)).await.unwrap();
    assert_eq!(h.fake.behavior_of(core(&status).pid), "ok");
}

#[tokio::test(start_paused = true)]
async fn switches_that_cannot_be_saved_leave_a_start_in_progress_alone() {
    let h = Harness::new();
    h.handle.apply(proxy_on(run("slow-ready"))).await.unwrap();
    h.spawned(1).await;
    h.break_saving();
    assert!(matches!(h.handle.apply(off()).await, Err(Error::StateWriteFailed(_))));
    let status = h.settled().await;
    assert_eq!((status.state, status.desired_switches, status.switch_request_count), (CoreState::Running, PROXY, 1));
    assert_eq!(h.downs.take(), []);
}

#[tokio::test(start_paused = true)]
async fn helperd_restarting_keeps_the_switches_and_waits_for_a_config() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.handle.shutdown().await;
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), [DownReason::Shutdown]);
    assert_eq!(h.saved(), Some(PROXY));

    let mut h = Harness::in_dir(h.dir);
    assert_eq!((h.status().state, h.status().desired_switches), (CoreState::Stopped, PROXY));
    h._session = Some(h.handle.open_gui_session());
    h.handle.set_user_session_active(true).await.unwrap();
    assert_eq!(h.settled().await.state, CoreState::Stopped, "no config yet");
    let status = h.apply(config(run("ok"))).await.unwrap();
    assert_eq!((status.state, status.invocation_id), (CoreState::Running, 1));
}

#[tokio::test(start_paused = true)]
async fn sessions_only_gate_starting() {
    let h = Harness::in_dir(tempfile::tempdir().unwrap());
    let status = h.apply(proxy_on(run("ok"))).await.unwrap();
    assert_eq!((status.state, status.desired_switches), (CoreState::Stopped, PROXY));
    assert_eq!(h.fake.spawned(), 0);

    // Attaching starts nothing; the next Apply does.
    let session = h.handle.open_gui_session();
    assert_eq!(h.settled().await.state, CoreState::Stopped);
    let running = h.apply(config(run("ok"))).await.unwrap();
    assert_eq!(running.state, CoreState::Running);

    // Without a session the core keeps running, and another config is kept but not started.
    drop(session);
    let status = h.apply(config(run("slow-ready"))).await.unwrap();
    assert_eq!((status.state, status.invocation_id), (CoreState::Running, running.invocation_id));
    assert!(h.fake.live(core(&running).pid));
}

#[tokio::test(start_paused = true)]
async fn the_last_session_closing_during_a_start_lets_it_finish() {
    let mut h = Harness::new();
    h.handle.apply(proxy_on(run("slow-ready"))).await.unwrap();
    h.spawned(1).await;
    h._session = None;
    assert_eq!(h.settled().await.state, CoreState::Running);
}

#[tokio::test(start_paused = true)]
async fn stop_core_saves_both_switches_off_and_stops_the_core() {
    let mut h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    let status = h.handle.stop_core().await.unwrap().status;
    assert_eq!((status.state, status.desired_switches, status.running.is_some()), (CoreState::Stopped, OFF, false));
    assert_eq!(status.switch_request_count, 2);
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
    assert_eq!(h.saved(), Some(OFF));

    // Another StopCore runs the hooks again for the last core.
    assert_eq!(h.handle.stop_core().await.unwrap().status.state, CoreState::Stopped);
    assert_eq!(h.downs.take_with_generations(), [(DownReason::Stop, 1)]);

    // Nothing starts the core again but a switch: not a config alone, a new session or the
    // owner's return.
    assert_eq!(h.apply(config(run("ok"))).await.unwrap().state, CoreState::Stopped);
    h._session = Some(h.handle.open_gui_session());
    h.handle.set_user_session_active(false).await.unwrap();
    h.handle.set_user_session_active(true).await.unwrap();
    assert_eq!(h.settled().await.state, CoreState::Stopped);
    assert_eq!(h.fake.spawned(), 1);
    let status = h.apply(ApplyRequest { enable_system_proxy: Some(true), ..Default::default() }).await.unwrap();
    assert_eq!((status.state, status.invocation_id), (CoreState::Running, 2));
}

#[tokio::test(start_paused = true)]
async fn stop_core_that_cannot_save_the_switches_changes_nothing() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.break_saving();
    let error = h.handle.stop_core().await.unwrap_err();
    assert!(matches!(error, Error::StateWriteFailed(_)));
    let status = h.settled().await;
    assert_eq!((status.state, status.desired_switches, status.switch_request_count), (CoreState::Running, PROXY, 1));
    assert!(h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), []);
    assert_eq!(h.saved(), Some(PROXY));

    h.fix_saving();
    assert_eq!(h.handle.stop_core().await.unwrap().status.desired_switches, OFF);
    assert!(!h.fake.live(core(&running).pid));
}

#[tokio::test(start_paused = true)]
async fn sessions_closing_and_opening_keep_the_switches() {
    let mut h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    h._session = None;
    h._session = Some(h.handle.open_gui_session());
    h.apply(config(run("ok"))).await.unwrap();
    let status = h.settled().await;
    assert_eq!((status.state, status.desired_switches, status.invocation_id), (CoreState::Running, PROXY, running.invocation_id));
    assert_eq!(h.saved(), Some(PROXY));
}

#[tokio::test(start_paused = true)]
async fn stop_core_during_a_start_answers_once_the_core_is_down() {
    let h = Harness::new();
    h.handle.apply(proxy_on(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(1).await;
    let status = h.handle.stop_core().await.unwrap().status;
    assert_eq!((status.state, status.desired_switches, status.running.is_some()), (CoreState::Stopped, OFF, false));
    assert!(!h.fake.live(starting));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn the_owner_leaving_stops_the_core_and_returning_starts_the_latest_config() {
    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.handle.set_user_session_active(false).await.unwrap();
    let status = h.settled().await;
    assert_eq!((status.state, status.desired_switches), (CoreState::Stopped, PROXY));
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.downs.take(), [DownReason::Stop]);

    assert_eq!(h.apply(config(run("slow-ready"))).await.unwrap().state, CoreState::Stopped);
    h.handle.set_user_session_active(true).await.unwrap();
    let status = h.settled().await;
    assert_eq!(h.fake.behavior_of(core(&status).pid), "slow-ready");
    assert_eq!((status.state, status.invocation_id), (CoreState::Running, 2));
}

#[tokio::test(start_paused = true)]
async fn the_owner_returning_without_a_session_starts_nothing() {
    let mut h = Harness::new();
    h.apply(proxy_on(run("ok"))).await.unwrap();
    h._session = None;
    h.handle.set_user_session_active(false).await.unwrap();
    h.handle.set_user_session_active(true).await.unwrap();
    assert_eq!(h.settled().await.state, CoreState::Stopped);
    assert_eq!(h.fake.spawned(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_owner_leaving_during_a_start_ends_it() {
    let h = Harness::new();
    h.handle.apply(proxy_on(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(1).await;
    h.handle.set_user_session_active(false).await.unwrap();
    let status = h.settled().await;
    assert_eq!((status.state, status.desired_switches), (CoreState::Stopped, PROXY));
    assert!(!h.fake.live(starting));
    assert_eq!(h.downs.take(), [DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn the_owner_leaving_while_the_old_core_stops_prevents_the_spawn() {
    let h = Harness::new();
    h.apply(proxy_on(run("ignores-sigterm"))).await.unwrap();
    h.handle.apply(config(run("ok"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::Replacing).await;
    h.handle.set_user_session_active(false).await.unwrap();
    let status = h.settled().await;
    assert_eq!((status.state, status.desired_switches), (CoreState::Stopped, PROXY));
    assert_eq!(h.fake.spawned(), 1, "the replacement never spawned");
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Stop]);
}

#[tokio::test(start_paused = true)]
async fn a_replacement_abandoned_before_its_spawn_restores_the_system_settings_before_the_next_check() {
    let h = Harness::new();
    h.apply(proxy_on(run("ignores-sigterm"))).await.unwrap();
    h.handle.apply(config(run("ok"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::Replacing).await;
    h.handle.apply(config(run("slow-check"))).await.unwrap();
    h.wait_status(|s| s.state == CoreState::CheckingConfig && s.running.is_none()).await;
    assert_eq!(h.downs.take(), [DownReason::Replace, DownReason::Stop], "restored while the next config is checked");
    let status = h.handle.stop_core().await.unwrap().status;
    assert_eq!(status.state, CoreState::Stopped);
    assert_eq!(h.fake.spawned(), 1);
    assert_eq!(h.downs.take(), [DownReason::Stop], "run again for the last core");
}

#[tokio::test(start_paused = true)]
async fn stop_core_answers_with_what_its_hooks_failed_to_put_back() {
    let h = Harness::new();
    h.apply(proxy_on(run("ok"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::Running).await;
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
async fn the_owner_leaving_as_the_replacement_becomes_ready_stops_it() {
    let h = Harness::new();
    let old = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.handle.apply(config(run("gated"))).await.unwrap();
    let starting = h.spawned(2).await;
    // The departure and the API answering are ready together; the departure wins.
    h.handle.set_user_session_active(false).await.unwrap();
    h.fake.world().gate.send_replace(true);
    let status = h.settled().await;
    // Never running: terminated while starting, not stopped after it started.
    assert_eq!((status.state, status.invocation_id, status.running.is_some()), (CoreState::Stopped, 2, false));
    assert!(!h.fake.live(core(&old).pid) && !h.fake.live(starting));
    assert_eq!(h.downs.take_with_generations(), [(DownReason::Replace, 1), (DownReason::Stop, 2)]);
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_a_start_ends_it_and_keeps_the_switches() {
    let h = Harness::new();
    h.handle.apply(proxy_on(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    h.handle.shutdown().await;
    assert_eq!(h.fake.spawned(), 0);
    assert_eq!((h.status().state, h.status().desired_switches), (CoreState::Stopped, PROXY));
    assert_eq!(h.saved(), Some(PROXY));

    let h = Harness::new();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.handle.apply(config(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(2).await;
    h.handle.shutdown().await;
    assert!(!h.fake.live(core(&running).pid) && !h.fake.live(starting));
    assert_eq!(h.downs.take_with_generations(), [(DownReason::Replace, 1), (DownReason::Shutdown, 2)]);
    assert_eq!(h.saved(), Some(PROXY));
}

#[tokio::test(start_paused = true)]
async fn clearing_the_working_directory_turns_both_switches_off_and_stops_the_core_first() {
    let h = Harness::new();
    let work = h.dir.path().join("core");
    let fill = || {
        std::fs::create_dir_all(work.join("sub")).unwrap();
        std::fs::write(work.join("cache.db"), [0u8; 100]).unwrap();
        std::fs::write(work.join("sub/rule-set.srs"), [0u8; 20]).unwrap();
    };
    fill();
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 120);

    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    assert_eq!(h.handle.clear_working_directory_contents().await.unwrap(), 0);
    assert!(!h.fake.live(core(&running).pid));
    assert_eq!(h.saved(), Some(Switches::OFF));
    assert_eq!(h.handle.status().borrow().state, CoreState::Stopped);
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);
    assert!(work.is_dir(), "the directory itself stays");
    assert!(h.dir.path().join("helper-settings.json").exists(), "state outside it stays");

    // A start in progress ends.
    fill();
    h.handle.apply(proxy_on(run("slow-ready"))).await.unwrap();
    let starting = h.spawned(2).await;
    h.handle.clear_working_directory_contents().await.unwrap();
    assert!(!h.fake.live(starting));
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);

    // So does a check in progress, before the directory is emptied.
    fill();
    h.handle.apply(proxy_on(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    assert_eq!(h.fake.world().checking, 1);
    h.handle.clear_working_directory_contents().await.unwrap();
    assert_eq!(h.fake.world().checking, 0);
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);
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
    let running = h.apply(proxy_on(run("ignores-sigterm"))).await.unwrap();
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
    h.handle.apply(proxy_on(run("slow-check"))).await.unwrap();
    h.wait_state(|s| *s == CoreState::CheckingConfig).await;
    let (first, second) = tokio::join!(h.handle.clear_working_directory_contents(), h.handle.clear_working_directory_contents());
    assert_eq!((first.unwrap(), second.unwrap()), (0, 0));
    assert_eq!(h.fake.world().checking, 0);
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 0);
    assert_eq!(h.saved(), Some(Switches::OFF));
}

#[tokio::test(start_paused = true)]
async fn switches_that_cannot_be_saved_leave_the_core_and_the_working_directory() {
    let h = Harness::new();
    let work = h.dir.path().join("core");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("cache.db"), [0u8; 100]).unwrap();
    let running = h.apply(proxy_on(run("ok"))).await.unwrap();
    h.break_saving();
    assert!(matches!(h.handle.clear_working_directory_contents().await, Err(Error::StateWriteFailed(_))));
    assert!(h.fake.live(core(&running).pid));
    assert_eq!(h.handle.status().borrow().desired_switches, PROXY);
    assert_eq!(h.handle.work_dir_size().await.unwrap(), 100);
}

fn occupied(ip: Ipv4Addr) -> (TcpListener, u16) {
    // Keep the lower port so the supervisor can fall back to a higher one.
    let listeners = [TcpListener::bind((ip, 0)).unwrap(), TcpListener::bind((ip, 0)).unwrap()];
    listeners.into_iter().map(|listener| {
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }).min_by_key(|(_, port)| *port).unwrap()
}

#[tokio::test(start_paused = true)]
async fn the_proxy_inbound_gets_the_preferred_port_when_free() {
    let h = Harness::new();
    let (listener, port) = occupied(Ipv4Addr::LOCALHOST);
    drop(listener);
    let status = h.apply(proxy_on(with(profile("ok"), prefer(port)))).await.unwrap();
    assert_eq!(proxy_port(&status), Some(port));
}

#[tokio::test(start_paused = true)]
async fn a_taken_preferred_port_steps_up_and_replacing_keeps_it() {
    let h = Harness::new();
    let (_listener, port) = occupied(Ipv4Addr::LOCALHOST);
    let first = h.apply(proxy_on(with(profile("ok"), prefer(port)))).await.unwrap();
    let fallback = proxy_port(&first).unwrap();
    assert!(fallback > port, "the next free port up");

    let second = h.apply(tun(true, Some(with(profile("ok"), prefer(port))))).await.unwrap();
    assert!(second.invocation_id > first.invocation_id);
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
    let h = Harness::new();
    let (_other, port) = occupied(ip);
    let first = h.apply(proxy_on(with(profile("ok"), prefer(port)))).await.unwrap();
    assert_eq!(proxy_port(&first), Some(port), "free on 127.0.0.1");

    let lan = h.apply(config(with(profile("ok"), Overrides { allow_lan: true, ..prefer(port) }))).await.unwrap();
    assert!(proxy_port(&lan).unwrap() > port, "{ip}:{port} is taken");
}

#[tokio::test(start_paused = true)]
async fn a_preferred_port_the_config_uses_itself_falls_back() {
    let h = Harness::new();
    let (listener, port) = occupied(Ipv4Addr::LOCALHOST);
    drop(listener);
    let own = format!(r#"{{"inbounds": [{{"type": "mixed", "listen_port": {port}}}], "outbounds": [{{"type": "direct", "tag": "ok"}}]}}"#);
    let status = h.apply(proxy_on(with(own, prefer(port)))).await.unwrap();
    assert!(core(&status).overrides.proxy_port > port);
}

#[tokio::test(start_paused = true)]
async fn the_api_service_gets_the_settings_and_steps_around_the_proxy_port() {
    let h = Harness::new();
    let (listener, port) = occupied(Ipv4Addr::LOCALHOST);
    drop(listener);
    let overrides = Overrides {
        proxy_port: port,
        api: lifecycle::supervisor::ApiOverrides { port, secret: "a".repeat(48), ..Default::default() },
        ..Default::default()
    };
    let status = h.apply(proxy_on(with(profile("ok"), overrides))).await.unwrap();
    let endpoint = core(&status).endpoint.clone();
    assert_eq!(proxy_port(&status), Some(port));
    assert!(endpoint.port > port, "the proxy inbound has the port");
    assert_eq!(endpoint.secret, "a".repeat(48));
    assert_eq!(core(&status).overrides.api.port, endpoint.port);
}
