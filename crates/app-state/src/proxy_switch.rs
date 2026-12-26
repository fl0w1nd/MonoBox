use helper_api::proto::SystemProxyState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemProxyStatus {
    Off,
    Applied,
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
        SystemProxyState { applied: applied.iter().map(|s| (*s).into()).collect(), ..Default::default() }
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
