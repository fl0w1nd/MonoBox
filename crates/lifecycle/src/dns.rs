//! The system DNS while the tun inbound is up: the core does not set it on macOS, so a default
//! resolver pointing at the address the core answers DNS on is set for each core invocation
//! and removed when that invocation goes down. Each is recorded once it succeeds; a failure goes
//! to the [`EventLog`] and is tried again with the next status, and every
//! [`RECONCILE_INTERVAL`], until it succeeds or no longer applies.

use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::events::{Condition, EventKind, EventLog, NotRestored, Operation, SystemSetting};
use crate::supervisor::{DnsMode, DownReason, Hooks, Status};
use crate::system_setting::RECONCILE_INTERVAL;

/// Sets and removes the default resolver; on macOS a key of helperd's in the dynamic store.
pub trait DefaultResolver: Send + 'static {
    fn set(&mut self, servers: &[String]) -> Result<(), String>;
    fn remove(&mut self) -> Result<(), String>;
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
    apply_error: Option<String>,
    restore_error: Option<String>,
    record: EventLog,
}

impl<R: DefaultResolver> DnsConfigurationController<R> {
    pub fn new(resolver: R, record: EventLog) -> Self {
        Self { inner: Arc::new(Mutex::new(Inner { resolver, set_for: None, stopped: None, apply_error: None, restore_error: None, record })) }
    }

    pub fn hooks(&self) -> DnsHooks<R> {
        DnsHooks { inner: self.inner.clone() }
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
    /// DNS. If no resolver is wanted or setting it fails, removes one left by a stopped invocation.
    fn reconcile(&mut self, status: &Status) {
        let invocation_id = status.invocation_id;
        let live = !self.stopped.is_some_and(|stopped| invocation_id <= stopped);
        let tun = status.running.as_ref().and_then(|r| r.tun.as_ref()).filter(|tun| live && tun.dns_mode != DnsMode::Disabled && !tun.dns_address.is_empty());
        match tun {
            Some(tun) if self.set_for != Some(invocation_id) => match self.resolver.set(&tun.dns_address) {
                Ok(()) => {
                    self.set_for = Some(invocation_id);
                    self.apply_error = None;
                    // The one key now holds this invocation's servers, whatever an earlier
                    // removal left.
                    self.restore_error = None;
                }
                Err(error) => {
                    self.apply_error = Some(error);
                    self.remove_stale();
                }
            },
            Some(_) => {}
            None => {
                self.apply_error = None;
                self.remove_stale();
            }
        }
        self.sync();
    }

    /// Removes the resolver if the invocation it was set for went down, and returns the error
    /// when that failed.
    fn remove_stale(&mut self) -> Option<String> {
        let error = match self.set_for {
            Some(set_for) if self.stopped.is_some_and(|stopped| set_for <= stopped) => {
                // Publish the apply change before removing the resolver.
                self.sync();
                let error = self.resolver.remove().err();
                if error.is_none() {
                    self.set_for = None;
                }
                self.restore_error = error.clone();
                error
            }
            _ => None,
        };
        self.sync();
        error
    }

    fn sync(&self) {
        self.record.set(EventKind::SystemDnsFailed(Operation::Apply), self.apply_error.clone().map(Condition::error));
        self.record.set(EventKind::SystemDnsFailed(Operation::Restore), self.restore_error.clone().map(Condition::error));
    }
}

pub struct DnsHooks<R> {
    inner: Arc<Mutex<Inner<R>>>,
}

/// Ends the apply failure and tries to remove any resolver left by a stopped invocation.
impl<R: DefaultResolver> Hooks for DnsHooks<R> {
    fn core_going_down(&mut self, _: DownReason, invocation_id: u64) -> Vec<NotRestored> {
        let mut inner = self.inner.lock().unwrap();
        inner.stopped = inner.stopped.max(Some(invocation_id));
        inner.apply_error = None;
        inner.remove_stale().map(|error| NotRestored { setting: SystemSetting::SystemDns, error }).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::{CoreState, TunFacts};
    use crate::supervisor::testing::status;

    fn record() -> (tempfile::TempDir, EventLog) {
        let dir = tempfile::tempdir().unwrap();
        let record = EventLog::open(dir.path().join("events.json"), None);
        (dir, record)
    }

    /// The default resolver's open failures.
    fn failing(record: &EventLog) -> Vec<Operation> {
        let mut failing: Vec<Operation> = record
            .subscribe()
            .borrow()
            .iter()
            .filter(|e| e.end_time_ms.is_none())
            .filter_map(|e| match e.kind {
                EventKind::SystemDnsFailed(operation) => Some(operation),
                _ => None,
            })
            .collect();
        failing.sort_by_key(|o| *o as u8);
        failing
    }

    /// Records `set` as its servers and `remove` as an empty list.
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
        let calls = resolver.calls.clone();
        let (_dir, record) = record();
        let dns = DnsConfigurationController::new(resolver, record.clone());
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
        let (_dir, record) = record();
        let dns = DnsConfigurationController::new(resolver, record.clone());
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
    fn a_failure_is_recorded_and_tried_again_until_it_succeeds() {
        let resolver = Resolver { fail_set: true, ..Default::default() };
        let calls = resolver.calls.clone();
        let (_dir, record) = record();
        let dns = DnsConfigurationController::new(resolver, record.clone());
        let mut inner = dns.inner.lock().unwrap();
        inner.reconcile(&up(1));
        assert_eq!(failing(&record), [Operation::Apply]);
        inner.reconcile(&up(1));
        assert_eq!(calls.lock().unwrap().len(), 2, "set again");
        inner.resolver.fail_set = false;
        inner.reconcile(&up(1));
        assert_eq!(failing(&record), []);
        inner.reconcile(&up(1));
        assert_eq!(calls.lock().unwrap().len(), 3, "not set again once set");

        inner.resolver.fail_remove = true;
        drop(inner);
        let not_restored = dns.hooks().core_going_down(DownReason::Stop, 1);
        assert_eq!(not_restored, [NotRestored { setting: SystemSetting::SystemDns, error: "failed".into() }]);
        assert_eq!(failing(&record), [Operation::Restore]);
        let mut inner = dns.inner.lock().unwrap();
        inner.reconcile(&status(CoreState::Stopped, 1, None));
        assert_eq!(calls.lock().unwrap().len(), 5, "removed again");
        inner.resolver.fail_remove = false;
        inner.reconcile(&status(CoreState::Stopped, 1, None));
        assert_eq!(failing(&record), []);
        inner.reconcile(&status(CoreState::Stopped, 1, None));
        assert_eq!(calls.lock().unwrap().len(), 6, "not removed again once removed");
        drop(inner);
        assert_eq!(dns.hooks().core_going_down(DownReason::Stop, 1), [], "nothing left to remove");
        let ended: Vec<EventKind> = record.subscribe().borrow().iter().map(|e| e.kind).collect();
        assert_eq!(ended, [EventKind::SystemDnsFailed(Operation::Restore), EventKind::SystemDnsFailed(Operation::Apply)], "both kept, however short");
    }

    #[test]
    fn a_resolver_left_set_stays_failing_until_removed_or_set_over() {
        let resolver = Resolver::default();
        let (_dir, record) = record();
        let dns = DnsConfigurationController::new(resolver, record.clone());
        dns.inner.lock().unwrap().reconcile(&up(1));
        {
            let mut inner = dns.inner.lock().unwrap();
            inner.resolver.fail_set = true;
            inner.resolver.fail_remove = true;
        }
        dns.hooks().core_going_down(DownReason::Replace, 1);
        dns.inner.lock().unwrap().reconcile(&up(2));
        assert_eq!(failing(&record), [Operation::Apply, Operation::Restore], "the next invocation's set does not end the removal's failure");
        dns.inner.lock().unwrap().resolver.fail_set = false;
        dns.inner.lock().unwrap().reconcile(&up(2));
        assert_eq!(failing(&record), [], "set over by the next invocation");
    }

    #[test]
    fn a_stale_resolver_is_removed_while_setting_its_replacement_fails() {
        let (_dir, record) = record();
        let dns = DnsConfigurationController::new(Resolver::default(), record.clone());
        {
            let mut inner = dns.inner.lock().unwrap();
            inner.reconcile(&up(1));
            inner.resolver.fail_remove = true;
        }
        assert!(!dns.hooks().core_going_down(DownReason::Replace, 1).is_empty());

        let mut inner = dns.inner.lock().unwrap();
        inner.resolver.fail_set = true;
        inner.reconcile(&up(2));
        assert_eq!(failing(&record), [Operation::Apply, Operation::Restore]);

        inner.resolver.fail_remove = false;
        inner.reconcile(&up(2));
        assert_eq!(failing(&record), [Operation::Apply]);
        assert_eq!(*inner.resolver.calls.lock().unwrap(), [servers(), vec![], servers(), vec![], servers(), vec![]]);
    }

    #[test]
    fn a_failure_to_set_ends_with_the_request_even_if_a_stale_resolver_remains() {
        for stop in [false, true] {
            let (_dir, record) = record();
            let dns = DnsConfigurationController::new(Resolver::default(), record.clone());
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
            assert_eq!(failing(&record), [Operation::Apply, Operation::Restore]);

            if stop {
                assert!(!dns.hooks().core_going_down(DownReason::Stop, 2).is_empty());
            } else {
                dns.inner.lock().unwrap().reconcile(&status(CoreState::Running, 2, Some(7890)));
            }
            assert_eq!(failing(&record), [Operation::Restore], "stop hook: {stop}");
        }
    }

    #[test]
    fn a_failure_to_set_ends_once_no_resolver_is_wanted() {
        for gone in ["tun off", "stopped"] {
            let resolver = Resolver { fail_set: true, ..Default::default() };
            let calls = resolver.calls.clone();
            let (_dir, record) = record();
            let dns = DnsConfigurationController::new(resolver, record.clone());
            dns.inner.lock().unwrap().reconcile(&up(1));
            assert_eq!(failing(&record), [Operation::Apply]);
            match gone {
                "tun off" => {
                    dns.hooks().core_going_down(DownReason::Replace, 1);
                    dns.inner.lock().unwrap().reconcile(&status(CoreState::Running, 2, Some(7890)));
                }
                _ => assert_eq!(dns.hooks().core_going_down(DownReason::Stop, 1), []),
            }
            assert_eq!(failing(&record), [], "{gone}");
            assert_eq!(calls.lock().unwrap().len(), 1, "nothing to remove: {gone}");
        }
    }
}
