//! The system DNS while the tun inbound is up: the core does not set it on macOS, so a default
//! resolver pointing at the address the core answers DNS on is set for each core invocation
//! and removed before that invocation goes down.

use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::supervisor::{DnsMode, DownReason, Hooks, Status};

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
    /// Invocation ID the resolver was set for, failed or not; not set again for it.
    set_for: Option<u64>,
    /// Highest invocation ID of a process that went down; never set for again.
    stopped: Option<u64>,
}

impl<R: DefaultResolver> DnsConfigurationController<R> {
    pub fn new(resolver: R) -> Self {
        Self { inner: Arc::new(Mutex::new(Inner { resolver, set_for: None, stopped: None })) }
    }

    pub fn hooks(&self) -> DnsHooks<R> {
        DnsHooks { inner: self.inner.clone() }
    }

    /// Sets the resolver once per invocation whose process is up with its tun inbound answering
    /// DNS; failures are logged.
    pub fn spawn(&self, mut status: watch::Receiver<Status>) -> JoinHandle<()> {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            loop {
                let now = status.borrow_and_update().clone();
                started(&mut inner.lock().unwrap(), &now);
                if status.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}

fn started<R: DefaultResolver>(inner: &mut Inner<R>, status: &Status) {
    let invocation_id = status.invocation_id;
    if inner.stopped.is_some_and(|stopped| invocation_id <= stopped) || inner.set_for == Some(invocation_id) {
        return;
    }
    let Some(tun) = status.running.as_ref().and_then(|r| r.tun.as_ref()).filter(|tun| tun.dns_mode != DnsMode::Disabled && !tun.dns_address.is_empty()) else {
        return;
    };
    inner.set_for = Some(invocation_id);
    if let Err(error) = inner.resolver.set(&tun.dns_address) {
        tracing::error!(%error, invocation_id, "setting the default resolver failed");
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
        if inner.set_for == Some(invocation_id) {
            inner.set_for = None;
            if let Err(error) = inner.resolver.remove() {
                tracing::error!(%error, invocation_id, "removing the default resolver failed");
            }
        }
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
        started(&mut inner, &s);
        assert_eq!(*calls.lock().unwrap(), [servers()], "first seen while a replacement config is checked");
        started(&mut inner, &status(CoreState::Starting, 2, None));
        s = up(3);
        s.running.as_mut().unwrap().tun.as_mut().unwrap().dns_mode = DnsMode::Disabled;
        started(&mut inner, &s);
        s = up(4);
        s.running.as_mut().unwrap().tun.as_mut().unwrap().dns_address.clear();
        started(&mut inner, &s);
        assert_eq!(*calls.lock().unwrap(), [servers()]);
        s = up(5);
        s.running.as_mut().unwrap().tun.as_mut().unwrap().dns_mode = DnsMode::Native;
        started(&mut inner, &s);
        assert_eq!(*calls.lock().unwrap(), [servers(), servers()]);
    }

    #[test]
    fn a_failed_set_is_not_tried_again() {
        let resolver = Resolver(Arc::default(), true);
        let calls = resolver.0.clone();
        let dns = DnsConfigurationController::new(resolver);
        started(&mut dns.inner.lock().unwrap(), &up(1));
        started(&mut dns.inner.lock().unwrap(), &up(1));
        assert_eq!(*calls.lock().unwrap(), [servers()]);
    }
}
