use std::time::{Duration, Instant};

use helper_api::proto::{CoreState, FailureReason, Status};

/// A start that ends sooner than this shows no startup panel; cached starts take well under it.
pub const SHOW_AFTER: Duration = Duration::from_millis(600);
/// How long the panel shows a start that succeeded before the overview takes its place.
pub const READY_HOLD: Duration = Duration::from_millis(900);
/// How long after the panel the overview's cards enter.
pub const ENTRANCE: Duration = Duration::from_millis(700);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Checking,
    Starting,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stage {
    /// Tells one start from the next, for keying animations.
    pub id: u64,
    pub phase: Phase,
    pub began: Instant,
    pub ended: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Ready,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Copy)]
struct Launch {
    id: u64,
    began: Instant,
    ended: Option<(Instant, Ending)>,
}

impl Launch {
    fn shown(&self) -> bool {
        self.ended.is_none_or(|(at, _)| at >= self.began + SHOW_AFTER)
    }
}

/// Starts as the GUI sees them: from the first status of a start with no core API to show, until
/// the core answers, fails or is stopped.
#[derive(Debug, Default)]
pub struct Launches {
    current: Option<Launch>,
    started: u64,
}

fn starting(status: &Status) -> bool {
    status.api.is_none() && matches!(status.state(), CoreState::CheckingConfig | CoreState::Starting | CoreState::Replacing)
}

impl Launches {
    /// Follows the latest status (`None` without helperd). Returns when the stage changes on its
    /// own: the panel appears, or the overview takes the place of a finished start.
    pub fn observe(&mut self, status: Option<&Status>, now: Instant) -> Option<Instant> {
        let active = self.current.filter(|launch| launch.ended.is_none());
        match (status, active) {
            (Some(status), None) if starting(status) => {
                self.started += 1;
                self.current = Some(Launch { id: self.started, began: now, ended: None });
                Some(now + SHOW_AFTER)
            }
            (Some(status), Some(_)) if starting(status) => None,
            (_, Some(mut launch)) => {
                let ending = match status.map(Status::state) {
                    Some(CoreState::Running) => Ending::Ready,
                    Some(CoreState::Failed) => Ending::Failed,
                    _ => Ending::Stopped,
                };
                launch.ended = Some((now, ending));
                self.current = Some(launch);
                (ending == Ending::Ready && launch.shown()).then(|| now + READY_HOLD)
            }
            _ => None,
        }
    }

    pub fn stage(&self, status: Option<&Status>, now: Instant) -> Option<Stage> {
        let launch = self.current?;
        let stage = |phase, ended| Some(Stage { id: launch.id, phase, began: launch.began, ended });
        match launch.ended {
            None if now < launch.began + SHOW_AFTER => None,
            None => stage(if status?.state() == CoreState::CheckingConfig { Phase::Checking } else { Phase::Starting }, None),
            // Ends early when the core that answered is gone.
            Some((at, Ending::Ready)) if launch.shown() && now < at + READY_HOLD && status?.api.is_some() => stage(Phase::Ready, Some(at)),
            // A start that failed keeps its output in view until the failure is acknowledged.
            Some((at, Ending::Failed))
                if status.is_some_and(|s| s.state() == CoreState::Failed && s.failure_reason() == FailureReason::StartFailed) =>
            {
                stage(Phase::Failed, Some(at))
            }
            _ => None,
        }
    }

    /// The start whose panel just gave way to the overview, while the overview's cards enter.
    pub fn entering(&self, now: Instant) -> Option<u64> {
        let launch = self.current?;
        match launch.ended {
            Some((at, Ending::Ready)) if launch.shown() && now >= at + READY_HOLD && now < at + READY_HOLD + ENTRANCE => Some(launch.id),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helper_api::proto::ApiEndpoint;

    fn status(state: CoreState) -> Status {
        let api = (state == CoreState::Running).then(|| ApiEndpoint { port: 9090, ..Default::default() });
        Status { state: state.into(), api, ..Default::default() }
    }

    fn failed(reason: FailureReason) -> Status {
        Status { failure_reason: reason.into(), ..status(CoreState::Failed) }
    }

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_quick_start_shows_no_panel() {
        let (mut launches, t0) = (Launches::default(), Instant::now());
        assert_eq!(launches.observe(Some(&status(CoreState::CheckingConfig)), t0), Some(t0 + SHOW_AFTER));
        assert_eq!(launches.observe(Some(&status(CoreState::Starting)), t0 + 100 * MS), None);
        let running = status(CoreState::Running);
        assert_eq!(launches.observe(Some(&running), t0 + 300 * MS), None);
        assert_eq!(launches.stage(Some(&running), t0 + 300 * MS), None);
        assert_eq!(launches.stage(Some(&running), t0 + 2000 * MS), None);
        assert_eq!(launches.entering(t0 + 1500 * MS), None);
    }

    #[test]
    fn a_slow_start_shows_its_phases_then_ready_then_the_overview() {
        let (mut launches, t0) = (Launches::default(), Instant::now());
        let checking = status(CoreState::CheckingConfig);
        launches.observe(Some(&checking), t0);
        assert_eq!(launches.stage(Some(&checking), t0 + 599 * MS), None);
        let stage = launches.stage(Some(&checking), t0 + SHOW_AFTER).unwrap();
        assert_eq!((stage.id, stage.phase, stage.began, stage.ended), (1, Phase::Checking, t0, None));

        let starting = status(CoreState::Starting);
        launches.observe(Some(&starting), t0 + 1000 * MS);
        assert_eq!(launches.stage(Some(&starting), t0 + 30_000 * MS).unwrap().phase, Phase::Starting);

        let running = status(CoreState::Running);
        let end = t0 + 40_000 * MS;
        assert_eq!(launches.observe(Some(&running), end), Some(end + READY_HOLD));
        assert_eq!(launches.stage(Some(&running), end).unwrap(), Stage { id: 1, phase: Phase::Ready, began: t0, ended: Some(end) });
        assert_eq!(launches.stage(Some(&running), end + READY_HOLD), None);
        assert_eq!(launches.entering(end + READY_HOLD), Some(1));
        assert_eq!(launches.entering(end + READY_HOLD + ENTRANCE), None);
    }

    #[test]
    fn ready_gives_way_when_the_core_that_answered_is_gone() {
        let (mut launches, t0) = (Launches::default(), Instant::now());
        launches.observe(Some(&status(CoreState::Starting)), t0);
        let end = t0 + 5000 * MS;
        launches.observe(Some(&status(CoreState::Running)), end);
        let crashed = failed(FailureReason::ExitedUnexpectedly);
        launches.observe(Some(&crashed), end + 100 * MS);
        assert_eq!(launches.stage(Some(&crashed), end + 100 * MS), None);
    }

    #[test]
    fn a_replacement_check_with_the_old_core_still_shown_is_no_start() {
        let mut launches = Launches::default();
        let checking = Status { api: Some(ApiEndpoint::default()), ..status(CoreState::CheckingConfig) };
        assert_eq!(launches.observe(Some(&checking), Instant::now()), None);
        assert_eq!(launches.stage(Some(&checking), Instant::now() + SHOW_AFTER), None);
    }

    #[test]
    fn a_failed_start_stays_until_acknowledged_and_a_new_start_begins_anew() {
        let (mut launches, t0) = (Launches::default(), Instant::now());
        launches.observe(Some(&status(CoreState::Starting)), t0);
        let failure = failed(FailureReason::StartFailed);
        launches.observe(Some(&failure), t0 + 50 * MS);
        let stage = launches.stage(Some(&failure), t0 + 10_000 * MS).unwrap();
        assert_eq!((stage.phase, stage.ended), (Phase::Failed, Some(t0 + 50 * MS)), "shown even when quick: it keeps the output");

        let acknowledged = status(CoreState::Stopped);
        launches.observe(Some(&acknowledged), t0 + 11_000 * MS);
        assert_eq!(launches.stage(Some(&acknowledged), t0 + 11_000 * MS), None);

        launches.observe(Some(&status(CoreState::CheckingConfig)), t0 + 12_000 * MS);
        assert_eq!(launches.stage(Some(&status(CoreState::CheckingConfig)), t0 + 13_000 * MS).unwrap().id, 2);
    }

    #[test]
    fn a_rejected_config_or_a_stop_shows_no_panel() {
        let (mut launches, t0) = (Launches::default(), Instant::now());
        launches.observe(Some(&status(CoreState::CheckingConfig)), t0);
        let rejected = failed(FailureReason::ConfigCheckFailed);
        launches.observe(Some(&rejected), t0 + 2000 * MS);
        assert_eq!(launches.stage(Some(&rejected), t0 + 2000 * MS), None);

        launches.observe(Some(&status(CoreState::Starting)), t0 + 3000 * MS);
        launches.observe(None, t0 + 5000 * MS);
        assert_eq!(launches.stage(None, t0 + 5000 * MS), None);
    }
}
