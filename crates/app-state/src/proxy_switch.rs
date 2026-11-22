//! The system proxy switch: what it shows for the switch and the proxy state.

use helper_api::proto::SystemProxyState;

/// What the switch shows. A problem shows whatever the switch is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemProxyStatus {
    Off,
    /// On, and our settings are on at least one service.
    Applied,
    /// On, our settings not (yet) on any service.
    Waiting,
    /// Services changed by another program, the write error, or both.
    Problem { overwritten: Vec<String>, error: Option<String> },
}

impl SystemProxyStatus {
    pub fn new(on: bool, state: Option<&SystemProxyState>) -> Self {
        let Some(state) = state else { return if on { SystemProxyStatus::Waiting } else { SystemProxyStatus::Off } };
        if !state.overwritten.is_empty() || !state.error.is_empty() {
            SystemProxyStatus::Problem {
                overwritten: state.overwritten.clone(),
                error: (!state.error.is_empty()).then(|| state.error.clone()),
            }
        } else if !on {
            SystemProxyStatus::Off
        } else if state.applied.is_empty() {
            SystemProxyStatus::Waiting
        } else {
            SystemProxyStatus::Applied
        }
    }

    pub fn problem(&self) -> bool {
        matches!(self, SystemProxyStatus::Problem { .. })
    }

    /// The problem in a few words, for the tray row.
    pub fn note(&self) -> Option<&'static str> {
        let SystemProxyStatus::Problem { overwritten, error } = self else { return None };
        Some(match (overwritten.is_empty(), error.is_some()) {
            (false, true) => "被修改、出错",
            (false, false) => "被修改",
            (true, _) => "出错",
        })
    }

    /// The problem in full, one fact per line: the services, then that setting failed and the
    /// error itself.
    pub fn detail(&self) -> Option<String> {
        let SystemProxyStatus::Problem { overwritten, error } = self else { return None };
        let services = (!overwritten.is_empty()).then(|| format!("{} 被其他程序修改", overwritten.join("、")));
        let error = error.iter().flat_map(|error| ["系统代理设置失败".to_owned(), error.clone()]);
        Some(services.into_iter().chain(error).collect::<Vec<_>>().join("\n"))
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
    fn system_proxy_status_shows_problems_whatever_the_switch() {
        for on in [false, true] {
            let overwritten = SystemProxyStatus::new(on, Some(&state(&[], &["Wi-Fi", "以太网"], "")));
            assert_eq!((overwritten.note(), overwritten.detail().as_deref()), (Some("被修改"), Some("Wi-Fi、以太网 被其他程序修改")));
            let failed = SystemProxyStatus::new(on, Some(&state(&["Wi-Fi"], &[], "system proxy store: denied")));
            assert_eq!((failed.note(), failed.detail().as_deref()), (Some("出错"), Some("系统代理设置失败\nsystem proxy store: denied")));
            let both = SystemProxyStatus::new(on, Some(&state(&[], &["Wi-Fi"], "denied")));
            assert_eq!((both.note(), both.detail().as_deref()), (Some("被修改、出错"), Some("Wi-Fi 被其他程序修改\n系统代理设置失败\ndenied")));
            assert!(failed.problem() && overwritten.problem() && both.problem());
        }
        assert_eq!(SystemProxyStatus::new(false, Some(&state(&[], &[], ""))), SystemProxyStatus::Off);
        assert_eq!(SystemProxyStatus::new(false, None), SystemProxyStatus::Off);
        assert_eq!(SystemProxyStatus::new(true, None), SystemProxyStatus::Waiting);
        assert_eq!(SystemProxyStatus::new(true, Some(&state(&[], &[], ""))), SystemProxyStatus::Waiting);
        let applied = SystemProxyStatus::new(true, Some(&state(&["Wi-Fi"], &[], "")));
        assert_eq!(applied, SystemProxyStatus::Applied);
        assert!(!applied.problem());
        assert_eq!((applied.note(), applied.detail()), (None, None));
    }
}
