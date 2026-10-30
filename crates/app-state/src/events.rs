//! What the event capsule at the top of the window lists, as it happened, newest first. Kept in
//! memory for the GUI's run. Errors: the core's crash, a lost connection to helperd, the GUI's
//! own crash in its last run. Warnings: tun inbounds removed from a profile with the tun switch on.

use helper_api::proto::{CoreState, DnsMode};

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

/// A process that just started with the tun inbound answering DNS, and so the system DNS on it,
/// while the config resolves through `local`, which reads the system DNS. Reported once per process.
/// Never on Windows, where `local` skips the core's own interface.
pub fn local_dns(before: &Connection, after: &Connection) -> Option<Report> {
    if cfg!(windows) {
        return None;
    }
    let Connection::Connected { status: now, .. } = after else { return None };
    let tun = now.tun.as_ref().filter(|tun| now.state() == CoreState::Started && tun.local_dns && tun.dns_mode() != DnsMode::Disabled)?;
    let seen = matches!(before, Connection::Connected { status: was, .. } if was.generation == now.generation && was.state() == CoreState::Started);
    (!seen).then(|| Report {
        level: Level::Warning,
        title: "local DNS 指向虚拟网卡",
        tooltip: None,
        detail: format!("系统 DNS：{}", tun.dns_address.join("、")),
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

    fn connected(state: CoreState, generation: u64, error: &str) -> Connection {
        let last_exit = proto::ExitInfo { signal: Some(9), stderr_tail: "INFO[0000] sing-box started".into(), ..Default::default() };
        let status = proto::Status { state: state.into(), generation, last_error: error.into(), last_exit: Some(last_exit), ..Default::default() };
        Connection::Connected { version: "1".into(), status }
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
            Connection::Connected { version: "1".into(), status }
        };
        let starting = connected(CoreState::Starting, 2, "");
        let up = started(2, &[(2, "tun-b"), (3, "")]);
        let report = redundant_tun(&starting, &up).unwrap();
        assert_eq!((report.level, report.title, report.tooltip), (Level::Warning, "配置重写：移除冗余的 tun 配置", Some("只保留第一个 tun 入站")));
        assert_eq!(report.detail, "保留 \"tun-a\"，移除 \"tun-b\"、/inbounds/3");
        assert_eq!(redundant_tun(&up, &up), None, "the same process");
        assert_eq!(redundant_tun(&starting, &started(3, &[])), None, "nothing removed");
    }

    #[test]
    fn local_dns_with_the_system_dns_on_the_tun_is_one_warning_per_process() {
        let started = |generation, local_dns, dns_mode: proto::DnsMode| {
            let mut tun = proto::TunStatus { dns_address: vec!["172.19.0.2".into(), "fdfe:dcba:9876::2".into()], local_dns, ..Default::default() };
            tun.set_dns_mode(dns_mode);
            let status = proto::Status { state: CoreState::Started.into(), generation, tun: Some(tun), ..Default::default() };
            Connection::Connected { version: "1".into(), status }
        };
        let starting = connected(CoreState::Starting, 2, "");
        let up = started(2, true, proto::DnsMode::Hijack);
        if cfg!(windows) {
            assert_eq!(local_dns(&starting, &up), None);
            return;
        }
        let report = local_dns(&starting, &up).unwrap();
        assert_eq!((report.level, report.title), (Level::Warning, "local DNS 指向虚拟网卡"));
        assert_eq!(report.detail, "系统 DNS：172.19.0.2、fdfe:dcba:9876::2");
        assert_eq!(local_dns(&up, &up), None, "the same process");
        assert_eq!(local_dns(&starting, &started(2, false, proto::DnsMode::Hijack)), None);
        assert_eq!(local_dns(&starting, &started(2, true, proto::DnsMode::Disabled)), None);
    }
}
