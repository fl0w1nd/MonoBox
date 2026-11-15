//! The system proxy switch: what it shows for the switch and the proxy state, and the switch the
//! user toggled, until the proxy state shows its outcome: the requested state reached, or an
//! error that was not there when it was toggled (the operation's failure).

use helper_api::proto::SystemProxyState;

/// What the switch shows. A problem shows whatever the switch is: services overwritten by another
/// program first, then an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    Off,
    /// On, and our settings are on at least one service.
    Applied,
    /// On, our settings not (yet) on any service.
    Waiting,
    Failed(String),
    Overwritten(Vec<String>),
}

impl Shown {
    pub fn new(on: bool, state: Option<&SystemProxyState>) -> Self {
        let Some(state) = state else { return if on { Shown::Waiting } else { Shown::Off } };
        if !state.overwritten.is_empty() {
            Shown::Overwritten(state.overwritten.clone())
        } else if !state.error.is_empty() {
            Shown::Failed(state.error.clone())
        } else if !on {
            Shown::Off
        } else if state.applied.is_empty() {
            Shown::Waiting
        } else {
            Shown::Applied
        }
    }

    pub fn problem(&self) -> bool {
        matches!(self, Shown::Failed(_) | Shown::Overwritten(_))
    }

    /// The problem in a few words, for the tray row.
    pub fn note(&self) -> Option<&'static str> {
        match self {
            Shown::Overwritten(_) => Some("被修改"),
            Shown::Failed(_) => Some("出错"),
            _ => None,
        }
    }

    /// The problem in full: the services, or the error.
    pub fn detail(&self) -> Option<String> {
        match self {
            Shown::Overwritten(services) => Some(format!("{} 被其他程序修改", services.join("、"))),
            Shown::Failed(error) => Some(error.clone()),
            _ => None,
        }
    }
}

/// The switch's requested state and the error visible when it was toggled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyAction {
    on: bool,
    error: String,
}

impl ProxyAction {
    pub fn new(on: bool, state: Option<&SystemProxyState>) -> Self {
        Self { on, error: state.map(|s| s.error.clone()).unwrap_or_default() }
    }

    pub fn operation(&self) -> &'static str {
        if self.on { "开启系统代理" } else { "关闭系统代理" }
    }

    /// Drops the action on Apply failure or when its target state is already visible.
    pub fn applied(self, succeeded: bool, state: Option<&SystemProxyState>) -> Option<Self> {
        if !succeeded || state.is_some_and(|s| s.settled == self.on) { None } else { Some(self) }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Settled {
    /// Still waiting.
    pub pending: Option<ProxyAction>,
    /// The operation and its error.
    pub failure: Option<(&'static str, String)>,
}

/// The pending action against the next proxy state; an unknown state (`None`) keeps it waiting.
pub fn settle(pending: Option<ProxyAction>, after: Option<&SystemProxyState>) -> Settled {
    let (Some(action), Some(after)) = (pending.clone(), after) else { return Settled { pending, failure: None } };
    if !after.error.is_empty() && after.error != action.error {
        Settled { pending: None, failure: Some((action.operation(), after.error.clone())) }
    } else if after.settled != action.on {
        Settled { pending: Some(action), failure: None }
    } else {
        Settled { pending: None, failure: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(applied: &[&str], overwritten: &[&str], error: &str) -> SystemProxyState {
        SystemProxyState {
            settled: true,
            applied: applied.iter().map(|s| (*s).into()).collect(),
            overwritten: overwritten.iter().map(|s| (*s).into()).collect(),
            error: error.into(),
        }
    }

    #[test]
    fn shown_puts_problems_first_whatever_the_switch() {
        for on in [false, true] {
            let overwritten = Shown::new(on, Some(&state(&[], &["Wi-Fi", "以太网"], "错误")));
            assert_eq!(overwritten, Shown::Overwritten(vec!["Wi-Fi".into(), "以太网".into()]));
            assert_eq!((overwritten.note(), overwritten.detail().as_deref()), (Some("被修改"), Some("Wi-Fi、以太网 被其他程序修改")));
            let failed = Shown::new(on, Some(&state(&["Wi-Fi"], &[], "系统代理设置错误：失败")));
            assert_eq!((failed.note(), failed.detail().as_deref()), (Some("出错"), Some("系统代理设置错误：失败")));
            assert!(failed.problem() && overwritten.problem());
        }
        assert_eq!(Shown::new(false, Some(&state(&[], &[], ""))), Shown::Off);
        assert_eq!(Shown::new(false, None), Shown::Off);
        assert_eq!(Shown::new(true, None), Shown::Waiting);
        assert_eq!(Shown::new(true, Some(&state(&[], &[], ""))), Shown::Waiting);
        let applied = Shown::new(true, Some(&state(&["Wi-Fi"], &[], "")));
        assert_eq!(applied, Shown::Applied);
        assert!(!applied.problem());
        assert_eq!((applied.note(), applied.detail()), (None, None));
    }

    fn proxy(settled: bool, error: &str) -> SystemProxyState {
        SystemProxyState { settled, error: error.into(), ..Default::default() }
    }

    #[test]
    fn unknown_state_keeps_the_action_until_known() {
        for error in ["", "系统代理设置错误：失败"] {
            let action = ProxyAction::new(true, None);
            let waiting = settle(Some(action.clone()), None);
            assert_eq!(waiting.pending, Some(action));
            let done = settle(waiting.pending, Some(&proxy(true, error)));
            assert_eq!(done.pending, None);
            assert_eq!(done.failure, if error.is_empty() { None } else { Some(("开启系统代理", error.into())) });
        }
    }

    #[test]
    fn a_new_error_is_the_failure_and_takes_priority_over_settled() {
        for on in [false, true] {
            let action = ProxyAction::new(on, Some(&proxy(!on, "")));
            let operation = action.operation();
            assert_eq!(operation, if on { "开启系统代理" } else { "关闭系统代理" });
            let update = settle(Some(action), Some(&proxy(on, "系统代理设置错误：失败")));
            assert_eq!(update, Settled { pending: None, failure: Some((operation, "系统代理设置错误：失败".into())) });
        }
    }

    #[test]
    fn the_error_visible_at_toggle_time_is_not_the_failure() {
        let before = proxy(false, "系统代理旧错误");
        let action = ProxyAction::new(true, Some(&before));
        let waiting = settle(Some(action.clone()), Some(&before));
        assert_eq!(waiting, Settled { pending: Some(action), failure: None });
        // The old text can clear and return without becoming this action's error.
        let waiting = settle(waiting.pending, Some(&proxy(false, "")));
        let waiting = settle(waiting.pending, Some(&before));
        assert_eq!(waiting.failure, None);
        assert_eq!(settle(waiting.pending, Some(&proxy(true, "系统代理旧错误"))), Settled { pending: None, failure: None });
    }

    #[test]
    fn the_requested_state_resolves_silently() {
        for on in [false, true] {
            let action = ProxyAction::new(on, Some(&proxy(!on, "")));
            let waiting = settle(Some(action.clone()), Some(&proxy(!on, "")));
            assert_eq!(waiting.pending, Some(action));
            assert_eq!(settle(waiting.pending, Some(&proxy(on, ""))), Settled { pending: None, failure: None });
        }
    }

    #[test]
    fn nothing_pending_settles_to_nothing() {
        assert_eq!(settle(None, Some(&proxy(true, "错误"))), Settled { pending: None, failure: None });
    }

    #[test]
    fn apply_completion_drops_failed_or_already_satisfied_actions() {
        for on in [false, true] {
            let before = proxy(!on, "系统代理旧错误");
            let action = ProxyAction::new(on, Some(&before));
            assert_eq!(action.clone().applied(false, Some(&before)), None);
            assert_eq!(action.clone().applied(false, None), None);
            assert_eq!(action.clone().applied(true, Some(&before)), Some(action.clone()));
            assert_eq!(action.clone().applied(true, None), Some(action.clone()));
            assert_eq!(action.applied(true, Some(&proxy(on, "系统代理旧错误"))), None);
        }
    }
}
