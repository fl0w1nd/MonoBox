//! What the event capsule at the top of the window lists, newest first, kept in memory for the
//! GUI's run: the connection to helperd lost while no helper operation was running.

use crate::helper::Connection;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: u64,
    /// Unix ms.
    pub at: i64,
    pub title: String,
    pub detail: String,
    /// What the details dialog shows under it.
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
    pub title: &'static str,
    pub detail: String,
    pub log: Option<String>,
    pub logs: Logs,
}

/// The connection to helperd lost between two connection states, if it was. `installing`: the
/// user is (re)installing, restarting or removing the helper, which drops the connection on purpose.
pub fn helper_lost(before: &Connection, after: &Connection, installing: bool) -> Option<Report> {
    let detail = match (before, after) {
        (Connection::Connected { .. }, Connection::Unreachable(error)) if !installing => error.clone(),
        (Connection::Connected { .. }, Connection::NotInstalled) if !installing => format!("{} 不存在", helper_api::ENDPOINT),
        _ => return None,
    };
    Some(Report { title: "Helper 连接中断", detail, log: None, logs: Logs::Helper })
}

#[cfg(test)]
mod tests {
    use helper_api::proto;

    use super::*;

    fn connected() -> Connection {
        Connection::Connected { version: "1".into(), status: Box::new(proto::Status::default()) }
    }

    #[test]
    fn losing_helperd_counts_unless_an_administrator_operation_is_running() {
        let lost = Connection::Unreachable("Helper 连接已断开".into());
        assert_eq!(
            helper_lost(&connected(), &lost, false),
            Some(Report { title: "Helper 连接中断", detail: "Helper 连接已断开".into(), log: None, logs: Logs::Helper })
        );
        assert_eq!(helper_lost(&connected(), &Connection::NotInstalled, false).unwrap().detail, format!("{} 不存在", helper_api::ENDPOINT));
        assert_eq!(helper_lost(&connected(), &lost, true), None);
        assert_eq!(helper_lost(&connected(), &Connection::NotInstalled, true), None);
        assert_eq!(helper_lost(&Connection::Connecting, &lost, false), None);
        assert_eq!(helper_lost(&connected(), &connected(), false), None);
    }
}
