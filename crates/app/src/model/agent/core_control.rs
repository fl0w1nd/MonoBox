#[allow(dead_code)]
#[path = "../../../../app-state/tests/support/helperd.rs"]
mod helperd;

use app_state::agent::Reply;
use app_state::helper::Connection;
use gpui_kit::TestAppContext;
use helper_api::proto::{CleanupFailure, SystemProxyState, SystemSetting};
use tokio::sync::oneshot;

use super::*;
use crate::view::test_ui::Fixture;
use helperd::{MockHelperd, Seen, Write, transport};

const CONFIG: &str = r#"{"outbounds":[]}"#;
const ALL: [(bool, bool); 4] = [(false, false), (true, false), (false, true), (true, true)];
const OFF: (bool, bool) = (false, false);

struct Stage {
    fixture: Fixture,
    seen: Seen,
    helperd: Option<MockHelperd>,
    _socket: tempfile::TempDir,
}

type Answer = Result<CoreAction, ErrorKind>;

fn started((system_proxy, tun): (bool, bool)) -> Write {
    Write::Start { tun, system_proxy, config: CONFIG.into() }
}

impl Stage {
    fn new(cx: &mut TestAppContext) -> Self {
        let socket = tempfile::tempdir().unwrap();
        let endpoint = transport::endpoint(socket.path());
        let seen = Seen::new();
        let helperd = Some(MockHelperd::start(&endpoint, &seen));
        let stage = Self { fixture: Fixture::on(Some(endpoint), cx), seen, helperd, _socket: socket };
        stage.until("connected", cx, |m| m.connected());
        stage.fixture.model.update(cx, |m, cx| m.select_profile(stage.fixture.profile, cx)).unwrap();
        stage
    }

    fn until(&self, what: &str, cx: &mut TestAppContext, check: impl Fn(&Model) -> bool) {
        for _ in 0..1000 {
            self.fixture.poll(cx);
            if self.fixture.model.read_with(cx, |m, _| check(m)) {
                return;
            }
        }
        panic!("timed out waiting for {what}");
    }

    fn at(&self, state: CoreState, cx: &mut TestAppContext) {
        self.seen.status.send_modify(|status| status.state = state.into());
        self.until("the core state", cx, |m| m.core_state() == Some(state));
    }

    fn send(&self, request: impl FnOnce(Reply<CoreAction>) -> Request, cx: &mut TestAppContext) -> oneshot::Receiver<Result<CoreAction, Error>> {
        let (reply, answer) = oneshot::channel();
        self.fixture.model.update(cx, |m, cx| m.answer_agent(request(reply), cx));
        answer
    }

    fn answered(&self, mut answer: oneshot::Receiver<Result<CoreAction, Error>>, cx: &mut TestAppContext) -> Answer {
        for _ in 0..1000 {
            self.fixture.poll(cx);
            if let Ok(answer) = answer.try_recv() {
                return answer.map_err(|error| error.kind().clone());
            }
        }
        panic!("no answer");
    }

    fn switch(&self, to: (bool, bool), cx: &mut TestAppContext) -> Answer {
        let answer = self.send(|reply| Request::Switch { switches: Switches { system_proxy: to.0, tun: to.1 }, reply }, cx);
        self.answered(answer, cx)
    }

    fn restart(&self, cx: &mut TestAppContext) -> Answer {
        let answer = self.send(|reply| Request::Restart { reply }, cx);
        self.answered(answer, cx)
    }

    fn settle(&self, switches: (bool, bool), state: CoreState, cx: &mut TestAppContext) {
        self.at(CoreState::Running, cx);
        self.fixture.model.update(cx, |m, cx| m.change_settings(|s| (s.system_proxy, s.tun) = switches, cx)).unwrap();
        self.at(state, cx);
        self.commands();
    }

    fn commands(&self) -> Vec<Write> {
        std::mem::take(&mut self.seen.writes.lock().unwrap())
    }

    fn switches(&self, cx: &TestAppContext) -> (bool, bool) {
        let stored = self.fixture.stored();
        self.fixture.model.read_with(cx, |m, _| assert_eq!(m.settings, stored));
        (stored.system_proxy, stored.tun)
    }

    fn message(&self, cx: &TestAppContext) -> Option<String> {
        self.fixture.model.read_with(cx, |m, _| m.message.as_ref().map(|message| message.text.to_string()))
    }
}

#[gpui_kit::test]
async fn one_request_sends_at_most_one_command(cx: &mut TestAppContext) {
    let stage = Stage::new(cx);
    for was in ALL {
        for now in ALL {
            let state = if was == OFF { CoreState::Stopped } else { CoreState::Running };
            stage.settle(was, state, cx);
            let (action, commands) = match () {
                () if now == was => (CoreAction::None, vec![]),
                () if now == OFF => (CoreAction::Stop, vec![Write::StopCore]),
                () if was == OFF => (CoreAction::Start, vec![started(now)]),
                () if now.1 != was.1 => (CoreAction::Restart, vec![started(now)]),
                () if cfg!(windows) => (CoreAction::SystemProxy, vec![]),
                () => (CoreAction::SystemProxy, vec![Write::SystemProxy(now.0)]),
            };
            assert_eq!(stage.switch(now, cx), Ok(action), "{was:?} {now:?}");
            assert_eq!((stage.commands(), stage.switches(cx)), (commands, now), "{was:?} {now:?}");
            assert_eq!(stage.switch(now, cx), Ok(CoreAction::None), "{was:?} {now:?}");
            assert_eq!(stage.commands(), [], "{was:?} {now:?}");
        }
    }
    assert_eq!(stage.message(cx), None);
}

#[gpui_kit::test]
async fn a_start_in_progress_can_be_changed_and_stopped_but_not_restarted(cx: &mut TestAppContext) {
    let stage = Stage::new(cx);
    for state in [CoreState::CheckingConfig, CoreState::Starting, CoreState::Replacing] {
        for (to, action, command) in [((true, true), CoreAction::Restart, started((true, true))), (OFF, CoreAction::Stop, Write::StopCore)] {
            stage.settle((true, false), state, cx);
            assert_eq!(stage.restart(cx), Err(ErrorKind::CoreNotRunning), "{state:?}");
            assert_eq!(stage.commands(), []);
            assert_eq!(stage.switch(to, cx), Ok(action), "{state:?}");
            assert_eq!((stage.commands(), stage.switches(cx)), (vec![command], to), "{state:?}");
        }
    }
}

#[gpui_kit::test]
async fn only_a_running_core_restarts(cx: &mut TestAppContext) {
    let stage = Stage::new(cx);
    for switches in ALL {
        stage.settle(switches, CoreState::Running, cx);
        let expected = if switches == OFF { (Err(ErrorKind::CoreNotRunning), vec![]) } else { (Ok(CoreAction::Restart), vec![started(switches)]) };
        assert_eq!((stage.restart(cx), stage.commands()), expected);
        assert_eq!(stage.switches(cx), switches);
    }
    for state in [CoreState::Stopped, CoreState::Stopping, CoreState::Failed] {
        stage.settle(OFF, state, cx);
        assert_eq!((stage.restart(cx), stage.commands()), (Err(ErrorKind::CoreNotRunning), vec![]), "{state:?}");
    }
    assert_eq!(stage.message(cx), None);
}

#[gpui_kit::test]
async fn a_failure_turns_the_switches_off_and_is_cleared_by_asking_for_off_again(cx: &mut TestAppContext) {
    let stage = Stage::new(cx);
    stage.settle((true, true), CoreState::Starting, cx);
    stage.at(CoreState::Failed, cx);
    assert_eq!(stage.switches(cx), OFF);
    assert_eq!((stage.switch(OFF, cx), stage.commands()), (Ok(CoreAction::Stop), vec![Write::StopCore]));
    stage.until("the failure cleared", cx, |m| m.core_state() == Some(CoreState::Stopped));
    assert_eq!((stage.switch(OFF, cx), stage.commands()), (Ok(CoreAction::None), vec![]));

    stage.at(CoreState::Failed, cx);
    assert_eq!((stage.switch((true, true), cx), stage.commands()), (Ok(CoreAction::Start), vec![started((true, true))]));
    assert_eq!(stage.switches(cx), (true, true));
}

#[gpui_kit::test]
async fn a_refused_command_puts_back_only_the_switches_it_changed(cx: &mut TestAppContext) {
    let stage = Stage::new(cx);
    std::fs::write(stage.fixture.library().content_path(stage.fixture.profile), "refused").unwrap();
    for (was, to, state) in [(OFF, (true, true), CoreState::Stopped), ((true, false), (true, true), CoreState::Running), ((true, false), (false, true), CoreState::Running)] {
        stage.settle(was, state, cx);
        assert_eq!(stage.switch(to, cx), Err(ErrorKind::Other), "{was:?} {to:?}");
        assert_eq!((stage.commands().len(), stage.switches(cx)), (1, was), "{was:?} {to:?}");
    }
    assert_eq!(stage.restart(cx), Err(ErrorKind::Other));
    assert_eq!((stage.commands().len(), stage.switches(cx)), (1, (true, false)));

    *stage.seen.stop_core_error.lock().unwrap() = Some("busy".into());
    assert_eq!(stage.switch(OFF, cx), Err(ErrorKind::Other));
    assert_eq!((stage.commands(), stage.switches(cx)), (vec![Write::StopCore], (true, false)));

    *stage.seen.stop_core_error.lock().unwrap() = None;
    for (setting, kind) in [(SystemSetting::SystemProxy, ErrorKind::SystemProxyCleanupFailed), (SystemSetting::SystemDns, ErrorKind::SystemDnsCleanupFailed)] {
        stage.settle((true, true), CoreState::Running, cx);
        *stage.seen.cleanup_failures.lock().unwrap() = vec![CleanupFailure { setting: setting.into(), error: "denied".into() }];
        assert_eq!((stage.switch(OFF, cx), stage.switches(cx)), (Err(kind), OFF));
    }
    assert_eq!(stage.message(cx), None);
}

#[gpui_kit::test]
async fn what_cannot_be_read_or_saved_sends_nothing(cx: &mut TestAppContext) {
    let stage = Stage::new(cx);
    let library = stage.fixture.library();
    let blocked = library.settings_path().with_extension("json.tmp");
    for (was, to, state) in [(OFF, (true, false), CoreState::Stopped), ((true, false), OFF, CoreState::Running), ((true, true), (false, true), CoreState::Running)] {
        stage.settle(was, state, cx);
        std::fs::create_dir(&blocked).unwrap();
        assert!(stage.switch(to, cx).is_err());
        std::fs::remove_dir(&blocked).unwrap();
        assert_eq!((stage.commands(), stage.switches(cx)), (vec![], was));
    }

    stage.settle((true, false), CoreState::Running, cx);
    std::fs::remove_file(library.content_path(stage.fixture.profile)).unwrap();
    assert_eq!(stage.switch((true, true), cx), Err(ErrorKind::FileNotFound));
    assert_eq!(stage.restart(cx), Err(ErrorKind::FileNotFound));
    assert_eq!((stage.commands(), stage.switches(cx)), (vec![], (true, false)));
    assert_eq!(stage.switch(OFF, cx), Ok(CoreAction::Stop));
    assert_eq!(stage.message(cx), None);
}

#[gpui_kit::test]
async fn without_the_helper_or_while_leaving_nothing_changes(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.settle((true, false), CoreState::Running, cx);
    stage.fixture.model.update(cx, |m, _| m.quitting = true);
    for request in [true, false] {
        let mut answer = stage.send(|reply| if request { Request::Switch { switches: Switches { system_proxy: false, tun: false }, reply } } else { Request::Restart { reply } }, cx);
        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    }
    stage.fixture.model.update(cx, |m, _| drop(m.profiles.begin_restore()));
    assert_eq!((stage.switch(OFF, cx), stage.restart(cx)), (Err(ErrorKind::Restoring), Err(ErrorKind::Restoring)));
    stage.fixture.model.update(cx, |m, _| {
        m.profiles.abandon_restore();
        m.quitting = false;
    });
    assert_eq!((stage.commands(), stage.switches(cx)), (vec![], (true, false)));

    drop(stage.helperd.take());
    stage.until("disconnected", cx, |m| !m.connected());
    for connection in [Connection::Connecting, Connection::EndpointMissing, Connection::Mismatch, Connection::Unreachable("gone".into())] {
        for switches in [OFF, (true, false)] {
            stage.fixture.model.update(cx, |m, cx| {
                m.change_settings(|s| (s.system_proxy, s.tun) = switches, cx).unwrap();
                m.connection = connection.clone();
            });
            for to in ALL {
                assert_eq!(stage.switch(to, cx), Err(ErrorKind::HelperNotConnected), "{connection:?} {to:?}");
            }
            assert_eq!(stage.restart(cx), Err(ErrorKind::HelperNotConnected));
            assert_eq!(stage.switches(cx), switches);
        }
    }
    assert_eq!(stage.message(cx), None);
}

#[gpui_kit::test]
async fn a_command_ends_the_same_without_its_client(cx: &mut TestAppContext) {
    let stage = Stage::new(cx);
    stage.seen.gate.send_replace(false);
    drop(stage.send(|reply| Request::Switch { switches: Switches { system_proxy: true, tun: true }, reply }, cx));
    for _ in 0..200 {
        stage.fixture.poll(cx);
        if !stage.seen.writes.lock().unwrap().is_empty() {
            break;
        }
    }
    assert_eq!((stage.commands(), stage.switches(cx)), (vec![started((true, true))], (true, true)));
    let waiting = stage.send(|reply| Request::Switch { switches: Switches { system_proxy: false, tun: false }, reply }, cx);
    stage.seen.gate.send_replace(true);
    assert_eq!(stage.answered(waiting, cx), Ok(CoreAction::Stop));
    assert_eq!((stage.commands(), stage.switches(cx)), (vec![Write::StopCore], OFF));

    std::fs::write(stage.fixture.library().content_path(stage.fixture.profile), "refused").unwrap();
    drop(stage.send(|reply| Request::Switch { switches: Switches { system_proxy: true, tun: false }, reply }, cx));
    assert_eq!(stage.switches(cx), (true, false));
    stage.until("the switch put back", cx, |m| !m.switched_on());
    assert_eq!(stage.switches(cx), OFF);
}

#[gpui_kit::test]
async fn the_app_names_the_operation_that_failed(cx: &mut TestAppContext) {
    let stage = Stage::new(cx);
    let library = stage.fixture.library();
    let blocked = library.settings_path().with_extension("json.tmp");
    let content = library.content_path(stage.fixture.profile);
    let writable = std::fs::metadata(library.settings_path()).unwrap().permissions();
    let block = || {
        std::fs::write(&blocked, "").unwrap();
        let mut denied = writable.clone();
        denied.set_readonly(true);
        std::fs::set_permissions(&blocked, denied).unwrap();
    };
    let unblock = || std::fs::set_permissions(&blocked, writable.clone()).unwrap();
    let turn_on = |cx: &mut TestAppContext| stage.fixture.model.update(cx, |m, cx| m.set_system_proxy(true, cx));

    block();
    turn_on(cx);
    assert_eq!((stage.message(cx).as_deref(), stage.commands()), (Some("保存设置失败"), vec![]));
    unblock();

    std::fs::write(&content, "refused").unwrap();
    turn_on(cx);
    assert_eq!(stage.switches(cx), (true, false));
    stage.until("the switch put back", cx, |m| !m.switched_on());

    turn_on(cx);
    block();
    stage.fixture.model.update(cx, |m, cx| m.stop(cx));
    (0..20).for_each(|_| stage.fixture.poll(cx));
    assert_eq!(stage.message(cx).as_deref(), Some("保存设置失败"));
    unblock();

    std::fs::remove_file(&content).unwrap();
    stage.settle(OFF, CoreState::Stopped, cx);
    turn_on(cx);
    assert_eq!((stage.message(cx).as_deref(), stage.commands()), (Some("读取配置失败"), vec![]));
}

#[gpui_kit::test]
async fn a_system_proxy_that_was_not_applied_turns_its_switch_off(cx: &mut TestAppContext) {
    let stage = Stage::new(cx);
    let refuse = |cx: &mut TestAppContext| {
        let state = SystemProxyState { apply_error: "denied".into(), ..Default::default() };
        stage.fixture.model.update(cx, |m, cx| m.follow_system_proxy(Some(state), cx));
        (0..20).for_each(|_| stage.fixture.poll(cx));
    };
    stage.settle((true, false), CoreState::Running, cx);
    refuse(cx);
    assert_eq!((stage.commands(), stage.switches(cx)), (vec![Write::StopCore], OFF));

    stage.settle((true, true), CoreState::Running, cx);
    refuse(cx);
    let written = if cfg!(windows) { vec![] } else { vec![Write::SystemProxy(false)] };
    assert_eq!((stage.commands(), stage.switches(cx)), (written, (false, true)));

    stage.settle(OFF, CoreState::Stopped, cx);
    refuse(cx);
    assert_eq!((stage.commands(), stage.switches(cx)), (vec![], OFF));
}
