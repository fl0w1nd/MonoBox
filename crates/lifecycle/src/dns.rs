//! The system DNS while the tun inbound is up: the core does not set it on macOS, so a default
//! resolver pointing at the address the core answers DNS on is set for each core invocation
//! and removed when that invocation goes down. Each is recorded once it succeeds; a failure is
//! published and tried again with the next status, and every [`RECONCILE_INTERVAL`], until it
//! succeeds or no longer applies.

use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::supervisor::{DnsMode, DownReason, Hooks, Status};
use crate::system_setting::RECONCILE_INTERVAL;

/// Sets and removes the default resolver; on macOS a key of helperd's in the dynamic store.
pub trait DefaultResolver: Send + 'static {
    fn set(&mut self, servers: &[String]) -> Result<(), String>;
    fn remove(&mut self) -> Result<(), String>;
}

/// The last attempt to set or remove the default resolver failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsFailure {
    /// Removing failed: the default resolver points at a core that went down.
    pub removing: bool,
    pub error: String,
}

pub struct DnsConfigurationController<R> {
    inner: Arc<Mutex<Inner<R>>>,
}

struct Inner<R> {
    resolver: R,
    /// Invocation ID the resolver is set for, until it is removed.
    set_for: Option<u64>,
    /// Highest invocation ID of a process that went down; never set for again.
    stopped: Option<u64>,
    failure: watch::Sender<Option<DnsFailure>>,
}

impl<R: DefaultResolver> DnsConfigurationController<R> {
    pub fn new(resolver: R) -> Self {
        let (failure, _) = watch::channel(None);
        Self { inner: Arc::new(Mutex::new(Inner { resolver, set_for: None, stopped: None, failure })) }
    }

    pub fn hooks(&self) -> DnsHooks<R> {
        DnsHooks { inner: self.inner.clone() }
    }

    pub fn failure(&self) -> watch::Receiver<Option<DnsFailure>> {
        self.inner.lock().unwrap().failure.subscribe()
    }

    /// Brings the resolver to what each status asks for, and every [`RECONCILE_INTERVAL`].
    pub fn spawn(&self, mut status: watch::Receiver<Status>) -> JoinHandle<()> {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let mut retry = tokio::time::interval(RECONCILE_INTERVAL);
            loop {
                let now = status.borrow_and_update().clone();
                inner.lock().unwrap().reconcile(&now);
                tokio::select! {
                    changed = status.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    },
                    _ = retry.tick() => {}
                }
            }
        })
    }
}

impl<R: DefaultResolver> Inner<R> {
    /// Sets the resolver for an invocation whose process is up with its tun inbound answering
    /// DNS; otherwise removes one set for an invocation that went down.
    fn reconcile(&mut self, status: &Status) {
        let invocation_id = status.invocation_id;
        let live = !self.stopped.is_some_and(|stopped| invocation_id <= stopped);
        let tun = status.running.as_ref().and_then(|r| r.tun.as_ref()).filter(|tun| live && tun.dns_mode != DnsMode::Disabled && !tun.dns_address.is_empty());
        match tun {
            Some(tun) if self.set_for != Some(invocation_id) => {
                let result = self.resolver.set(&tun.dns_address);
                if result.is_ok() {
                    self.set_for = Some(invocation_id);
                }
                self.attempted(false, result, invocation_id);
            }
            Some(_) => {}
            None => self.remove_stale(),
        }
    }

    /// Removes the resolver if the invocation it was set for went down; with none set, a failure
    /// to set one no longer applies.
    fn remove_stale(&mut self) {
        match self.set_for {
            Some(set_for) if self.stopped.is_some_and(|stopped| set_for <= stopped) => {
                let result = self.resolver.remove();
                if result.is_ok() {
                    self.set_for = None;
                }
                self.attempted(true, result, set_for);
            }
            Some(_) => {}
            None => {
                self.failure.send_if_modified(|failure| failure.take().is_some());
            }
        }
    }

    /// Publishes the outcome; a failure is logged when it differs from the one published.
    fn attempted(&self, removing: bool, result: Result<(), String>, invocation_id: u64) {
        let next = result.err().map(|error| DnsFailure { removing, error });
        self.failure.send_if_modified(|failure| {
            if *failure == next {
                return false;
            }
            if let Some(next) = &next {
                let operation = if removing { "removing" } else { "setting" };
                tracing::error!(error = next.error, invocation_id, "{operation} the default resolver failed");
            }
            *failure = next;
            true
        });
    }
}

pub struct DnsHooks<R> {
    inner: Arc<Mutex<Inner<R>>>,
}

/// Removes the resolver set for the invocation going down.
impl<R: DefaultResolver> Hooks for DnsHooks<R> {
    fn core_going_down(&mut self, _: DownReason, invocation_id: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.stopped = inner.stopped.max(Some(invocation_id));
        inner.remove_stale();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::{CoreState, TunFacts};
    use crate::supervisor::testing::status;

    /// Records `set` as its servers and `remove` as an empty list; fails both when `.1`.
    #[derive(Clone, Default)]
    struct Resolver(Arc<Mutex<Vec<Vec<String>>>>, bool);

    impl DefaultResolver for Resolver {
        fn set(&mut self, servers: &[String]) -> Result<(), String> {
            self.0.lock().unwrap().push(servers.to_vec());
            if self.1 { Err("failed".into()) } else { Ok(()) }
        }
        fn remove(&mut self) -> Result<(), String> {
            self.0.lock().unwrap().push(Vec::new());
            if self.1 { Err("failed".into()) } else { Ok(()) }
        }
    }

    fn servers() -> Vec<String> {
        vec!["172.19.0.2".into(), "fdfe:dcba:9876::2".into()]
    }

    fn up(invocation_id: u64) -> Status {
        let mut s = status(CoreState::Running, invocation_id, Some(7890));
        s.running.as_mut().unwrap().tun = Some(TunFacts { tag: None, address: vec![], dns_mode: DnsMode::Hijack, dns_address: servers() });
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
        let calls = resolver.0.clone();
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
        let calls = resolver.0.clone();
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
    fn a_failure_is_published_and_tried_again_until_it_succeeds() {
        let resolver = Resolver(Arc::default(), true);
        let calls = resolver.0.clone();
        let dns = DnsConfigurationController::new(resolver);
        let failure = dns.failure();
        let mut inner = dns.inner.lock().unwrap();
        inner.reconcile(&up(1));
        assert_eq!(*failure.borrow(), Some(DnsFailure { removing: false, error: "failed".into() }));
        inner.reconcile(&up(1));
        assert_eq!(calls.lock().unwrap().len(), 2, "set again");
        inner.resolver.1 = false;
        inner.reconcile(&up(1));
        assert_eq!(*failure.borrow(), None);
        inner.reconcile(&up(1));
        assert_eq!(calls.lock().unwrap().len(), 3, "not set again once set");

        inner.resolver.1 = true;
        drop(inner);
        dns.hooks().core_going_down(DownReason::Stop, 1);
        assert_eq!(*failure.borrow(), Some(DnsFailure { removing: true, error: "failed".into() }));
        let mut inner = dns.inner.lock().unwrap();
        inner.reconcile(&status(CoreState::Stopped, 1, None));
        assert_eq!(calls.lock().unwrap().len(), 5, "removed again");
        inner.resolver.1 = false;
        inner.reconcile(&status(CoreState::Stopped, 1, None));
        assert_eq!(*failure.borrow(), None);
        inner.reconcile(&status(CoreState::Stopped, 1, None));
        assert_eq!(calls.lock().unwrap().len(), 6, "not removed again once removed");
    }

    #[test]
    fn a_failure_to_set_ends_once_no_resolver_is_wanted() {
        for gone in ["tun off", "stopped"] {
            let resolver = Resolver(Arc::default(), true);
            let calls = resolver.0.clone();
            let dns = DnsConfigurationController::new(resolver);
            let failure = dns.failure();
            dns.inner.lock().unwrap().reconcile(&up(1));
            assert!(failure.borrow().is_some());
            match gone {
                "tun off" => {
                    dns.hooks().core_going_down(DownReason::Replace, 1);
                    dns.inner.lock().unwrap().reconcile(&status(CoreState::Running, 2, Some(7890)));
                }
                _ => dns.hooks().core_going_down(DownReason::Stop, 1),
            }
            assert_eq!(*failure.borrow(), None, "{gone}");
            assert_eq!(calls.lock().unwrap().len(), 1, "nothing to remove: {gone}");
        }
    }
}
