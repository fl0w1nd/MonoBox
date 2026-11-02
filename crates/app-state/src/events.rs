//! What the event capsule at the top of the window lists, as it happened, newest first. Kept in
//! memory for the GUI's run. Errors: the core's crash, a lost connection to helperd, the GUI's
//! own crash in its last run, and system proxy failures or overwrites. Warnings: new network
//! services and tun inbounds removed from a profile with the tun switch on.

use helper_api::proto::{CoreState, SystemProxyState};

use crate::helper::Connection;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: u64,
    /// Unix ms.
    pub at: i64,
    pub level: Level,
    pub title: String,
    /// Shown on hover over the title.
    pub tooltip: Option<&'static str>,
    pub detail: String,
    /// What the details dialog shows under it: the core's last stderr lines, the panic.
    pub log: Option<String>,
    pub logs: Logs,
}

/// Whose log directory has more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Logs {
    /// The helper's and the core's.
    Helper,
    App,
}

/// An event before it is recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub level: Level,
    pub title: &'static str,
    pub tooltip: Option<&'static str>,
    pub detail: String,
    pub log: Option<String>,
    pub logs: Logs,
}

impl Report {
    /// An error.
    fn new(title: &'static str, detail: String, log: Option<String>, logs: Logs) -> Self {
        Self { level: Level::Error, title, tooltip: None, detail, log: log.filter(|l| !l.trim().is_empty()), logs }
    }
}

/// The system proxy switch's requested state and the error visible when it was toggled.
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

pub struct ProxyUpdate {
    pub reports: Vec<Report>,
    pub pending: Option<ProxyAction>,
    pub failure: Option<(&'static str, String)>,
}

/// Keeps the comparison state across unavailable updates; the first known state is compared with the default.
pub fn observe_system_proxy(last: &mut Option<SystemProxyState>, after: Option<&SystemProxyState>, pending: Option<ProxyAction>) -> ProxyUpdate {
    let update = match after {
        Some(after) => system_proxy(last.as_ref().unwrap_or(&SystemProxyState::default()), after, pending),
        None => ProxyUpdate { reports: Vec::new(), pending, failure: None },
    };
    if let Some(after) = after {
        *last = Some(after.clone());
    }
    update
}

/// Reports changes in proxy ownership and routes errors to the switch action or the event list.
pub fn system_proxy(before: &SystemProxyState, after: &SystemProxyState, pending: Option<ProxyAction>) -> ProxyUpdate {
    let mut reports = Vec::new();
    let overwritten: Vec<_> = after.overwritten.iter().filter(|name| !before.overwritten.contains(name)).cloned().collect();
    if !overwritten.is_empty() {
        reports.push(Report {
            tooltip: Some("使用系统代理的应用不再经过 gpui-box"),
            ..Report::new("系统代理被其他程序修改", overwritten.join("、"), None, Logs::Helper)
        });
    }
    if before.settled && after.settled {
        let added: Vec<_> = after.applied.iter().filter(|name| !before.applied.contains(name) && !before.overwritten.contains(name)).cloned().collect();
        if !added.is_empty() {
            reports.push(Report {
                level: Level::Warning,
                tooltip: Some("已设置系统代理"),
                ..Report::new("新网络服务", added.join("、"), None, Logs::Helper)
            });
        }
    }
    let mut update = ProxyUpdate { reports, pending: None, failure: None };
    if let Some(action) = pending {
        if !after.error.is_empty() && after.error != action.error {
            update.failure = Some((action.operation(), after.error.clone()));
        } else if after.settled != action.on {
            update.pending = Some(action);
        }
    } else if !after.error.is_empty() && after.error != before.error {
        update.reports.push(Report::new("系统代理错误", after.error.clone(), None, Logs::Helper));
    }
    update
}

/// The tun inbounds a process just started without, with the tun switch on: all of the profile's
/// but the first. Reported once per process.
pub fn redundant_tun(before: &Connection, after: &Connection) -> Option<Report> {
    let Connection::Connected { status: now, .. } = after else { return None };
    let tun = now.tun.as_ref().filter(|_| now.state() == CoreState::Started)?;
    let seen = matches!(before, Connection::Connected { status: was, .. } if was.generation == now.generation && was.state() == CoreState::Started);
    if seen || tun.removed.is_empty() {
        return None;
    }
    let kept = if tun.tag.is_empty() { "tun".to_owned() } else { format!("\"{}\"", tun.tag) };
    let removed: Vec<String> = tun
        .removed
        .iter()
        .map(|inbound| if inbound.tag.is_empty() { format!("/inbounds/{}", inbound.index) } else { format!("\"{}\"", inbound.tag) })
        .collect();
    Some(Report {
        level: Level::Warning,
        title: "配置重写：移除冗余的 tun 配置",
        tooltip: Some("只保留第一个 tun 入站"),
        detail: format!("保留 {kept}，移除 {}", removed.join("、")),
        log: None,
        logs: Logs::Helper,
    })
}

/// The crash between two connection states, if there was one. `installing`: the user is
/// (re)installing, restarting or removing the helper, which drops the connection on purpose.
pub fn crash(before: &Connection, after: &Connection, installing: bool) -> Option<Report> {
    match (before, after) {
        (Connection::Connected { status: was, .. }, Connection::Connected { status: now, .. }) => {
            // The same process, up a moment ago, now down for good: it exited on its own.
            let crashed = was.state() == CoreState::Started && now.state() == CoreState::Fatal && was.generation == now.generation;
            let log = now.last_exit.as_ref().map(|e| e.stderr_tail.clone());
            crashed.then(|| Report::new("核心崩溃", now.last_error.clone(), log, Logs::Helper))
        }
        (Connection::Connected { .. }, Connection::Unreachable(error)) if !installing => {
            Some(Report::new("Helper 连接中断", error.clone(), None, Logs::Helper))
        }
        (Connection::Connected { .. }, Connection::NotInstalled) if !installing => {
            Some(Report::new("Helper 连接中断", format!("{} 不存在", helper_api::ENDPOINT), None, Logs::Helper))
        }
        _ => None,
    }
}

/// What the panic hook left from the GUI's last run (a timestamp line, then the panic): when, and
/// the event. The panic's first line is the detail; all of it is the log.
pub fn last_panic(text: &str) -> Option<(i64, Report)> {
    let (at, panic) = text.split_once('\n')?;
    let panic = panic.trim();
    let detail = panic.lines().next().unwrap_or_default().to_owned();
    Some((at.trim().parse().ok()?, Report::new("gpui-box 上次运行时崩溃", detail, Some(panic.to_owned()), Logs::App)))
}

#[cfg(test)]
mod tests {
    use helper_api::proto;

    use super::*;

    fn proxy(settled: bool, applied: &[&str], overwritten: &[&str], error: &str) -> SystemProxyState {
        SystemProxyState {
            settled,
            applied: applied.iter().map(|s| (*s).into()).collect(),
            overwritten: overwritten.iter().map(|s| (*s).into()).collect(),
            error: error.into(),
        }
    }

    #[test]
    fn proxy_reconnect_keeps_overwrite_and_error_baselines() {
        let mut last = None;
        let owned = proxy(true, &["Wi-Fi"], &[], "");
        let lost = proxy(true, &[], &["Wi-Fi"], "系统代理设置错误：失败");
        assert!(observe_system_proxy(&mut last, Some(&owned), None).reports.is_empty());
        let reports = observe_system_proxy(&mut last, Some(&lost), None).reports;
        assert_eq!(reports.len(), 2);
        assert!(observe_system_proxy(&mut last, None, None).reports.is_empty());
        assert!(observe_system_proxy(&mut last, Some(&lost), None).reports.is_empty());
        assert!(observe_system_proxy(&mut last, Some(&owned), None).reports.is_empty());
        assert_eq!(observe_system_proxy(&mut last, Some(&lost), None).reports, reports);
    }

    #[test]
    fn first_known_proxy_state_reports_existing_problems_once_across_reconnects() {
        let mut last = None;
        let lost = proxy(true, &[], &["Wi-Fi"], "系统代理旧错误");
        assert!(observe_system_proxy(&mut last, None, None).reports.is_empty());
        let reports = observe_system_proxy(&mut last, Some(&lost), None).reports;
        assert_eq!(reports.iter().map(|report| (report.title, report.detail.as_str())).collect::<Vec<_>>(), [
            ("系统代理被其他程序修改", "Wi-Fi"),
            ("系统代理错误", "系统代理旧错误"),
        ]);
        assert_eq!(last, Some(lost.clone()));
        assert!(observe_system_proxy(&mut last, None, None).reports.is_empty());
        assert_eq!(last, Some(lost.clone()));
        assert!(observe_system_proxy(&mut last, Some(&lost), None).reports.is_empty());
    }

    #[test]
    fn unavailable_proxy_state_preserves_pending_action_until_known() {
        for error in ["", "系统代理设置错误：失败"] {
            let mut last = None;
            let action = ProxyAction::new(true, None);
            let waiting = observe_system_proxy(&mut last, None, Some(action.clone()));
            assert_eq!(waiting.pending, Some(action));
            let after = proxy(true, &["Wi-Fi"], &[], error);
            let done = observe_system_proxy(&mut last, Some(&after), waiting.pending);
            assert!(done.reports.is_empty());
            assert_eq!(done.pending, None);
            assert_eq!(done.failure, if error.is_empty() { None } else { Some(("开启系统代理", error.into())) });
        }
    }

    #[test]
    fn overwritten_services_are_reported_once_until_retaken() {
        let owned = proxy(true, &["Wi-Fi", "以太网"], &[], "");
        let lost = proxy(true, &[], &["Wi-Fi", "以太网"], "");
        let reports = system_proxy(&owned, &lost, None).reports;
        assert_eq!(reports, vec![Report {
            level: Level::Error,
            title: "系统代理被其他程序修改",
            tooltip: Some("使用系统代理的应用不再经过 gpui-box"),
            detail: "Wi-Fi、以太网".into(),
            log: None,
            logs: Logs::Helper,
        }]);
        assert!(system_proxy(&lost, &lost, None).reports.is_empty());
        let more = proxy(true, &[], &["Wi-Fi", "以太网", "VPN"], "");
        assert_eq!(system_proxy(&lost, &more, None).reports[0].detail, "VPN");
        assert!(system_proxy(&lost, &owned, None).reports.is_empty());
        assert_eq!(system_proxy(&owned, &lost, None).reports, reports);
    }

    #[test]
    fn new_services_while_settled_are_one_warning() {
        let before = proxy(true, &["Wi-Fi"], &[], "");
        let after = proxy(true, &["Wi-Fi", "以太网", "VPN"], &[], "");
        assert_eq!(system_proxy(&before, &after, None).reports, vec![Report {
            level: Level::Warning,
            title: "新网络服务",
            tooltip: Some("已设置系统代理"),
            detail: "以太网、VPN".into(),
            log: None,
            logs: Logs::Helper,
        }]);
        assert!(system_proxy(&after, &after, None).reports.is_empty());
    }

    #[test]
    fn first_takeover_and_unsettled_updates_are_not_new_services() {
        let off = proxy(false, &[], &[], "");
        let on = proxy(true, &["Wi-Fi"], &[], "");
        assert!(system_proxy(&off, &on, None).reports.is_empty());
        assert!(system_proxy(&on, &proxy(false, &["VPN"], &[], ""), None).reports.is_empty());
    }

    #[test]
    fn retaken_services_are_not_new_services() {
        let before = proxy(true, &[], &["Wi-Fi"], "");
        let after = proxy(true, &["Wi-Fi", "VPN"], &[], "");
        let reports = system_proxy(&before, &after, None).reports;
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].detail, "VPN");
    }

    #[test]
    fn new_background_errors_are_events_even_when_unsettled() {
        for settled in [false, true] {
            let before = proxy(settled, &[], &[], "系统代理旧错误");
            let after = proxy(settled, &[], &[], "系统代理设置错误：失败");
            let update = system_proxy(&before, &after, None);
            assert_eq!(update.reports, vec![Report::new("系统代理错误", after.error.clone(), None, Logs::Helper)]);
            assert_eq!(update.failure, None);
            assert!(system_proxy(&after, &after, None).reports.is_empty());
            let cleared = proxy(settled, &[], &[], "");
            assert!(system_proxy(&after, &cleared, None).reports.is_empty());
            assert_eq!(system_proxy(&cleared, &after, None).reports, update.reports);
        }
    }

    #[test]
    fn switch_errors_are_failure_toasts_and_take_priority_over_settled() {
        for on in [false, true] {
            let before = proxy(!on, &[], &[], "");
            let after = proxy(on, &[], &[], "系统代理设置错误：失败");
            let action = ProxyAction::new(on, Some(&before));
            let operation = action.operation();
            assert_eq!(operation, if on { "开启系统代理" } else { "关闭系统代理" });
            let update = system_proxy(&before, &after, Some(action));
            assert_eq!(update.failure, Some((operation, after.error.clone())));
            assert!(update.reports.is_empty());
            assert_eq!(update.pending, None);
            assert!(system_proxy(&after, &after, update.pending).reports.is_empty());
        }
    }

    #[test]
    fn stale_error_at_toggle_time_is_not_the_switch_failure() {
        let before = proxy(false, &[], &[], "系统代理旧错误");
        let action = ProxyAction::new(true, Some(&before));
        let waiting = system_proxy(&before, &before, Some(action.clone()));
        assert_eq!(waiting.pending, Some(action));
        assert!(waiting.reports.is_empty());
        assert_eq!(waiting.failure, None);
        // The old text can clear and return without becoming this action's error.
        let cleared = proxy(false, &[], &[], "");
        let waiting = system_proxy(&before, &cleared, waiting.pending);
        let waiting = system_proxy(&cleared, &before, waiting.pending);
        assert_eq!(waiting.failure, None);
        assert!(waiting.reports.is_empty());
        let settled = proxy(true, &[], &[], "系统代理旧错误");
        let done = system_proxy(&before, &settled, waiting.pending);
        assert_eq!(done.pending, None);
        assert_eq!(done.failure, None);
        assert!(done.reports.is_empty());
    }

    #[test]
    fn switches_resolve_silently_at_the_requested_settled_state() {
        for on in [false, true] {
            let before = proxy(!on, &[], &[], "");
            let action = ProxyAction::new(on, Some(&before));
            let waiting = system_proxy(&before, &before, Some(action.clone()));
            assert_eq!(waiting.pending, Some(action));
            let after = proxy(on, &[], &[], "");
            let done = system_proxy(&before, &after, waiting.pending);
            assert_eq!(done.pending, None);
            assert_eq!(done.failure, None);
            assert!(done.reports.is_empty());
        }
    }

    #[test]
    fn apply_completion_drops_failed_or_already_satisfied_actions() {
        for on in [false, true] {
            let before = proxy(!on, &[], &[], "系统代理旧错误");
            let action = ProxyAction::new(on, Some(&before));
            assert_eq!(action.clone().applied(false, Some(&before)), None);
            assert_eq!(action.clone().applied(false, None), None);
            assert_eq!(action.clone().applied(true, Some(&before)), Some(action.clone()));
            assert_eq!(action.clone().applied(true, None), Some(action.clone()));
            let after = proxy(on, &[], &[], "系统代理旧错误");
            assert_eq!(action.applied(true, Some(&after)), None);
        }
    }

    fn connected(state: CoreState, generation: u64, error: &str) -> Connection {
        let last_exit = proto::ExitInfo { signal: Some(9), stderr_tail: "INFO[0000] sing-box started".into(), ..Default::default() };
        let status = proto::Status { state: state.into(), generation, last_error: error.into(), last_exit: Some(last_exit), ..Default::default() };
        Connection::Connected { version: "1".into(), status: Box::new(status) }
    }

    #[test]
    fn the_running_core_going_fatal_is_a_crash() {
        let up = connected(CoreState::Started, 3, "");
        let down = connected(CoreState::Fatal, 3, "核心被信号 9 终止");
        let report = crash(&up, &down, false).unwrap();
        assert_eq!((report.title, report.detail.as_str()), ("核心崩溃", "核心被信号 9 终止"));
        assert_eq!(report.log.as_deref(), Some("INFO[0000] sing-box started"), "stderr for the details");
    }

    #[test]
    fn a_failed_start_or_a_stop_is_not() {
        let starting = connected(CoreState::Starting, 4, "");
        assert_eq!(crash(&starting, &connected(CoreState::Fatal, 4, "x"), false), None);
        assert_eq!(crash(&connected(CoreState::Started, 3, ""), &connected(CoreState::Stopped, 3, ""), false), None);
        // A replacement that failed: a new process, not the one that was up.
        assert_eq!(crash(&connected(CoreState::Started, 3, ""), &connected(CoreState::Fatal, 4, "x"), false), None);
    }

    #[test]
    fn losing_helperd_counts_unless_an_administrator_operation_is_running() {
        let up = connected(CoreState::Stopped, 0, "");
        let lost = Connection::Unreachable("Helper 连接已断开".into());
        assert_eq!(crash(&up, &lost, false), Some(Report::new("Helper 连接中断", "Helper 连接已断开".into(), None, Logs::Helper)));
        assert_eq!(crash(&up, &lost, true), None);
        assert_eq!(crash(&up, &Connection::NotInstalled, true), None);
        assert_eq!(crash(&Connection::Connecting, &lost, false), None);
    }

    #[test]
    fn last_panic_reads_the_hooks_file() {
        let text = "1761465600000\npanicked at src/view/mod.rs:10:5:\nboom\n";
        let (at, report) = last_panic(text).unwrap();
        assert_eq!(at, 1761465600000);
        assert_eq!(report.detail, "panicked at src/view/mod.rs:10:5:");
        assert_eq!(report.log.as_deref(), Some("panicked at src/view/mod.rs:10:5:\nboom"));
        assert_eq!(last_panic("garbage"), None);
    }

    #[test]
    fn removed_tun_inbounds_are_one_warning_per_process() {
        let started = |generation, removed: &[(u32, &str)]| {
            let removed = removed.iter().map(|&(index, tag)| proto::InboundRef { index, tag: tag.into() }).collect();
            let status = proto::Status {
                state: CoreState::Started.into(),
                generation,
                tun: Some(proto::TunStatus { tag: "tun-a".into(), removed, ..Default::default() }),
                ..Default::default()
            };
            Connection::Connected { version: "1".into(), status: Box::new(status) }
        };
        let starting = connected(CoreState::Starting, 2, "");
        let up = started(2, &[(2, "tun-b"), (3, "")]);
        let report = redundant_tun(&starting, &up).unwrap();
        assert_eq!((report.level, report.title, report.tooltip), (Level::Warning, "配置重写：移除冗余的 tun 配置", Some("只保留第一个 tun 入站")));
        assert_eq!(report.detail, "保留 \"tun-a\"，移除 \"tun-b\"、/inbounds/3");
        assert_eq!(redundant_tun(&up, &up), None, "the same process");
        assert_eq!(redundant_tun(&starting, &started(3, &[])), None, "nothing removed");
    }

}
