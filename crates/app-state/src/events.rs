//! What the event capsule at the top of the window lists: things that went wrong, as they
//! happened, newest first. Kept in memory for the GUI's run. For now only crashes: the core's,
//! a lost connection to helperd, and the GUI's own from its last run.

use helper_api::proto::CoreState;

use crate::helper::Connection;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: u64,
    /// Unix ms.
    pub at: i64,
    pub title: String,
    pub detail: String,
}

/// The crash between two connection states, if there was one. `installing`: the user is
/// (re)installing or removing the helper, which drops the connection on purpose.
pub fn crash(before: &Connection, after: &Connection, installing: bool) -> Option<(&'static str, String)> {
    match (before, after) {
        (Connection::Connected { status: was, .. }, Connection::Connected { status: now, .. }) => {
            // The same process, up a moment ago, now down for good: it exited on its own.
            let crashed = was.state() == CoreState::Started && now.state() == CoreState::Fatal && was.generation == now.generation;
            crashed.then(|| ("核心崩溃", now.last_error.clone()))
        }
        (Connection::Connected { .. }, Connection::Unreachable(error)) if !installing => Some(("Helper 连接中断", error.clone())),
        (Connection::Connected { .. }, Connection::NotInstalled) if !installing => {
            Some(("Helper 连接中断", format!("{} 不存在", helper_api::SOCKET_PATH)))
        }
        _ => None,
    }
}

/// What the panic hook left from the GUI's last run: when, then the panic and its backtrace.
pub fn last_panic(text: &str) -> Option<(i64, String)> {
    let (at, panic) = text.split_once('\n')?;
    Some((at.trim().parse().ok()?, panic.trim().to_owned()))
}

#[cfg(test)]
mod tests {
    use helper_api::proto;

    use super::*;

    fn connected(state: CoreState, generation: u64, error: &str) -> Connection {
        let status = proto::Status { state: state.into(), generation, last_error: error.into(), ..Default::default() };
        Connection::Connected { version: "1".into(), status }
    }

    #[test]
    fn the_running_core_going_fatal_is_a_crash() {
        let up = connected(CoreState::Started, 3, "");
        let down = connected(CoreState::Fatal, 3, "核心被信号 9 终止");
        assert_eq!(crash(&up, &down, false), Some(("核心崩溃", "核心被信号 9 终止".into())));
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
    fn losing_helperd_counts_unless_it_is_being_installed() {
        let up = connected(CoreState::Stopped, 0, "");
        let lost = Connection::Unreachable("Helper 连接已断开".into());
        assert_eq!(crash(&up, &lost, false), Some(("Helper 连接中断", "Helper 连接已断开".into())));
        assert_eq!(crash(&up, &lost, true), None);
        assert_eq!(crash(&up, &Connection::NotInstalled, true), None);
        assert_eq!(crash(&Connection::Connecting, &lost, false), None);
    }

    #[test]
    fn last_panic_reads_the_hooks_file() {
        let text = "1761465600000\npanicked at src/view/mod.rs:10:5:\nboom\n";
        assert_eq!(last_panic(text), Some((1761465600000, "panicked at src/view/mod.rs:10:5:\nboom".into())));
        assert_eq!(last_panic("garbage"), None);
    }
}
