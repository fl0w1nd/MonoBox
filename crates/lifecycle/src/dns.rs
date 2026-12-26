use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::supervisor::{DnsMode, DownReason, Hooks, Status};
use crate::system_setting::{CleanupFailure, SystemSetting};

pub trait DefaultResolver: Send + 'static {
    fn set(&mut self, servers: &[String]) -> Result<(), String>;
    fn remove(&mut self) -> Result<(), String>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DnsState {
    pub apply_error: Option<String>,
    pub clear_error: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NoopResolver;

impl DefaultResolver for NoopResolver {
    fn set(&mut self, _: &[String]) -> Result<(), String> {
        Ok(())
    }

    fn remove(&mut self) -> Result<(), String> {
        Ok(())
    }
}

pub struct DnsConfigurationController<R> {
    inner: Arc<Mutex<Inner<R>>>,
}

struct Inner<R> {
    resolver: R,
    set_for: Option<u64>,
    stopped_through: Option<u64>,
    state: watch::Sender<DnsState>,
}

impl<R: DefaultResolver> DnsConfigurationController<R> {
    pub fn new(resolver: R) -> Self {
        let (state, _) = watch::channel(DnsState::default());
        Self { inner: Arc::new(Mutex::new(Inner { resolver, set_for: None, stopped_through: None, state })) }
    }

    pub fn state(&self) -> watch::Receiver<DnsState> {
        self.inner.lock().unwrap().state.subscribe()
    }

    pub fn hooks(&self) -> DnsHooks<R> {
        DnsHooks { inner: self.inner.clone() }
    }

    pub fn spawn(&self, mut status: watch::Receiver<Status>) -> JoinHandle<()> {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            loop {
                let now = status.borrow_and_update().clone();
                inner.lock().unwrap().reconcile(&now);
                if status.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}

impl<R: DefaultResolver> Inner<R> {
    fn reconcile(&mut self, status: &Status) {
        let invocation_id = status.invocation_id;
        let live = !self.stopped_through.is_some_and(|stopped| invocation_id <= stopped);
        let tun = status.running.as_ref().and_then(|r| r.tun.as_ref()).filter(|tun| live && tun.dns_mode != DnsMode::Disabled && !tun.dns_address.is_empty());
        match tun {
            Some(tun) if self.set_for != Some(invocation_id) => match self.resolver.set(&tun.dns_address) {
                Ok(()) => {
                    tracing::info!(servers = ?tun.dns_address, "system DNS set");
                    self.set_for = Some(invocation_id);
                    self.update(|state| *state = DnsState::default());
                }
                Err(error) => {
                    tracing::error!(error, "setting the system DNS failed");
                    self.update(|state| state.apply_error = Some(error));
                    self.remove_stale();
                }
            },
            Some(_) => {}
            None => {
                self.update(|state| state.apply_error = None);
                self.remove_stale();
            }
        }
    }

    fn remove_stale(&mut self) -> Option<String> {
        let (set_for, stopped) = (self.set_for?, self.stopped_through?);
        if set_for > stopped {
            return None;
        }
        let error = self.resolver.remove().err();
        match &error {
            None => {
                tracing::info!("system DNS removed");
                self.set_for = None;
            }
            Some(error) => tracing::error!(error, "removing the system DNS failed"),
        }
        self.update(|state| state.clear_error = error.clone());
        error
    }

    fn update(&self, change: impl FnOnce(&mut DnsState)) {
        self.state.send_if_modified(|state| {
            let before = state.clone();
            change(state);
            *state != before
        });
    }
}

pub struct DnsHooks<R> {
    inner: Arc<Mutex<Inner<R>>>,
}

impl<R: DefaultResolver> Hooks for DnsHooks<R> {
    fn core_going_down(&mut self, _: DownReason, invocation_id: u64) -> Vec<CleanupFailure> {
        let mut inner = self.inner.lock().unwrap();
        inner.stopped_through = inner.stopped_through.max(Some(invocation_id));
        inner.update(|state| state.apply_error = None);
        inner.remove_stale().map(|error| CleanupFailure { setting: SystemSetting::SystemDns, error }).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::{CoreState, TunFacts};
    use crate::supervisor::testing::status;

    #[derive(Debug, PartialEq, Eq)]
    enum Failing {
        Set,
        Remove,
    }

    fn failing(state: &watch::Receiver<DnsState>) -> Vec<Failing> {
        let state = state.borrow().clone();
        state.apply_error.map(|_| Failing::Set).into_iter().chain(state.clear_error.map(|_| Failing::Remove)).collect()
    }

    #[derive(Clone, Default)]
    struct Resolver {
        calls: Arc<Mutex<Vec<Vec<String>>>>,
        fail_set: bool,
        fail_remove: bool,
    }

    impl DefaultResolver for Resolver {
        fn set(&mut self, servers: &[String]) -> Result<(), String> {
            self.calls.lock().unwrap().push(servers.to_vec());
            if self.fail_set { Err("failed".into()) } else { Ok(()) }
        }
        fn remove(&mut self) -> Result<(), String> {
            self.calls.lock().unwrap().push(Vec::new());
            if self.fail_remove { Err("failed".into()) } else { Ok(()) }
        }
    }

    fn servers() -> Vec<String> {
        vec!["172.19.0.2".into(), "fdfe:dcba:9876::2".into()]
    }

    fn up(invocation_id: u64) -> Status {
        let mut s = status(CoreState::Running, invocation_id, Some(7890));
        s.running.as_mut().unwrap().tun = Some(TunFacts { address: vec![], dns_mode: DnsMode::Hijack, dns_address: servers() });
        s
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn set_once_per_invocation_id_and_removed_before_it_goes_down() {
        let resolver = Resolver::default();
        let calls = resolver.calls.clone();
        let dns = DnsConfigurationController::new(resolver);
        let (tx, rx) = watch::channel(up(1));
        let task = dns.spawn(rx);
        settle().await;
        tx.send_replace(up(1));
        settle().await;
        assert_eq!(*calls.lock().unwrap(), [servers()]);

        dns.hooks().core_going_down(DownReason::Replace, 1);
        tx.send_replace(up(1));
        settle().await;
        assert_eq!(*calls.lock().unwrap(), [servers(), vec![]], "not set again for an invocation that went down");

        tx.send_replace(up(2));
        settle().await;
        dns.hooks().core_going_down(DownReason::Exited, 2);
        assert_eq!(*calls.lock().unwrap(), [servers(), vec![], servers(), vec![]]);
        task.abort();
    }

    #[test]
    fn set_for_a_process_up_with_the_tun_inbound_answering_dns() {
        let resolver = Resolver::default();
        let calls = resolver.calls.clone();
        let dns = DnsConfigurationController::new(resolver);
        let mut inner = dns.inner.lock().unwrap();
        let mut s = up(1);
        s.state = CoreState::CheckingConfig;
        inner.reconcile(&s);
        assert_eq!(*calls.lock().unwrap(), [servers()], "first seen while a replacement config is checked");
        inner.reconcile(&status(CoreState::Starting, 2, None));
        s = up(3);
        s.running.as_mut().unwrap().tun.as_mut().unwrap().dns_mode = DnsMode::Disabled;
        inner.reconcile(&s);
        s = up(4);
        s.running.as_mut().unwrap().tun.as_mut().unwrap().dns_address.clear();
        inner.reconcile(&s);
        assert_eq!(*calls.lock().unwrap(), [servers()]);
        s = up(5);
        s.running.as_mut().unwrap().tun.as_mut().unwrap().dns_mode = DnsMode::Native;
        inner.reconcile(&s);
        assert_eq!(*calls.lock().unwrap(), [servers(), servers()]);
    }

    #[test]
    fn a_failure_is_reported_and_tried_again_on_the_next_status_until_it_succeeds() {
        let resolver = Resolver { fail_set: true, ..Default::default() };
        let calls = resolver.calls.clone();
        let dns = DnsConfigurationController::new(resolver);
        let state = dns.state();
        let mut inner = dns.inner.lock().unwrap();
        inner.reconcile(&up(1));
        assert_eq!(failing(&state), [Failing::Set]);
        inner.reconcile(&up(1));
        assert_eq!(calls.lock().unwrap().len(), 2, "set again");
        inner.resolver.fail_set = false;
        inner.reconcile(&up(1));
        assert_eq!(failing(&state), []);
        inner.reconcile(&up(1));
        assert_eq!(calls.lock().unwrap().len(), 3, "not set again once set");

        inner.resolver.fail_remove = true;
        drop(inner);
        let failures = dns.hooks().core_going_down(DownReason::Stop, 1);
        assert_eq!(failures, [CleanupFailure { setting: SystemSetting::SystemDns, error: "failed".into() }]);
        assert_eq!(failing(&state), [Failing::Remove]);
        let mut inner = dns.inner.lock().unwrap();
        inner.reconcile(&status(CoreState::Stopped, 1, None));
        assert_eq!(calls.lock().unwrap().len(), 5, "removed again");
        inner.resolver.fail_remove = false;
        inner.reconcile(&status(CoreState::Stopped, 1, None));
        assert_eq!(failing(&state), []);
        inner.reconcile(&status(CoreState::Stopped, 1, None));
        assert_eq!(calls.lock().unwrap().len(), 6, "not removed again once removed");
        drop(inner);
        assert_eq!(dns.hooks().core_going_down(DownReason::Stop, 1), [], "nothing left to remove");
    }

    #[test]
    fn a_resolver_left_set_stays_failing_until_removed_or_set_over() {
        let resolver = Resolver::default();
        let dns = DnsConfigurationController::new(resolver);
        let state = dns.state();
        dns.inner.lock().unwrap().reconcile(&up(1));
        {
            let mut inner = dns.inner.lock().unwrap();
            inner.resolver.fail_set = true;
            inner.resolver.fail_remove = true;
        }
        dns.hooks().core_going_down(DownReason::Replace, 1);
        dns.inner.lock().unwrap().reconcile(&up(2));
        assert_eq!(failing(&state), [Failing::Set, Failing::Remove], "the next invocation's set does not end the removal's failure");
        dns.inner.lock().unwrap().resolver.fail_set = false;
        dns.inner.lock().unwrap().reconcile(&up(2));
        assert_eq!(failing(&state), [], "set over by the next invocation");
    }

    #[test]
    fn a_stale_resolver_is_removed_while_setting_its_replacement_fails() {
        let dns = DnsConfigurationController::new(Resolver::default());
        let state = dns.state();
        {
            let mut inner = dns.inner.lock().unwrap();
            inner.reconcile(&up(1));
            inner.resolver.fail_remove = true;
        }
        assert!(!dns.hooks().core_going_down(DownReason::Replace, 1).is_empty());

        let mut inner = dns.inner.lock().unwrap();
        inner.resolver.fail_set = true;
        inner.reconcile(&up(2));
        assert_eq!(failing(&state), [Failing::Set, Failing::Remove]);

        inner.resolver.fail_remove = false;
        inner.reconcile(&up(2));
        assert_eq!(failing(&state), [Failing::Set]);
        assert_eq!(*inner.resolver.calls.lock().unwrap(), [servers(), vec![], servers(), vec![], servers(), vec![]]);
    }

    #[test]
    fn a_failure_to_set_ends_with_the_request_even_if_a_stale_resolver_remains() {
        for stop in [false, true] {
            let dns = DnsConfigurationController::new(Resolver::default());
            let state = dns.state();
            {
                let mut inner = dns.inner.lock().unwrap();
                inner.reconcile(&up(1));
                inner.resolver.fail_remove = true;
            }
            dns.hooks().core_going_down(DownReason::Replace, 1);
            {
                let mut inner = dns.inner.lock().unwrap();
                inner.resolver.fail_set = true;
                inner.reconcile(&up(2));
            }
            assert_eq!(failing(&state), [Failing::Set, Failing::Remove]);

            if stop {
                assert!(!dns.hooks().core_going_down(DownReason::Stop, 2).is_empty());
            } else {
                dns.inner.lock().unwrap().reconcile(&status(CoreState::Running, 2, Some(7890)));
            }
            assert_eq!(failing(&state), [Failing::Remove], "stop hook: {stop}");
        }
    }

    #[test]
    fn a_failure_to_set_ends_once_no_resolver_is_wanted() {
        for gone in ["tun off", "stopped"] {
            let resolver = Resolver { fail_set: true, ..Default::default() };
            let calls = resolver.calls.clone();
            let dns = DnsConfigurationController::new(resolver);
            let state = dns.state();
            dns.inner.lock().unwrap().reconcile(&up(1));
            assert_eq!(failing(&state), [Failing::Set]);
            match gone {
                "tun off" => {
                    dns.hooks().core_going_down(DownReason::Replace, 1);
                    dns.inner.lock().unwrap().reconcile(&status(CoreState::Running, 2, Some(7890)));
                }
                _ => assert_eq!(dns.hooks().core_going_down(DownReason::Stop, 1), []),
            }
            assert_eq!(failing(&state), [], "{gone}");
            assert_eq!(calls.lock().unwrap().len(), 1, "nothing to remove: {gone}");
        }
    }
}
