//! The system proxy switch: what it shows of the proxy state. Its problems are the record's open
//! entries ([`crate::events::Events::problems`]).

use helper_api::proto::SystemProxyState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemProxyStatus {
    Off,
    /// On, and our settings are on at least one service.
    Applied,
    /// On, our settings not (yet) on any service.
    Waiting,
}

impl SystemProxyStatus {
    pub fn new(on: bool, state: Option<&SystemProxyState>) -> Self {
        match state {
            _ if !on => SystemProxyStatus::Off,
            Some(state) if !state.applied.is_empty() => SystemProxyStatus::Applied,
            _ => SystemProxyStatus::Waiting,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(applied: &[&str]) -> SystemProxyState {
        SystemProxyState { settled: true, applied: applied.iter().map(|s| (*s).into()).collect() }
    }

    #[test]
    fn applied_only_while_on_and_on_a_service() {
        assert_eq!(SystemProxyStatus::new(false, Some(&state(&["Wi-Fi"]))), SystemProxyStatus::Off);
        assert_eq!(SystemProxyStatus::new(false, None), SystemProxyStatus::Off);
        assert_eq!(SystemProxyStatus::new(true, None), SystemProxyStatus::Waiting);
        assert_eq!(SystemProxyStatus::new(true, Some(&state(&[]))), SystemProxyStatus::Waiting);
        assert_eq!(SystemProxyStatus::new(true, Some(&state(&["Wi-Fi"]))), SystemProxyStatus::Applied);
    }
}
