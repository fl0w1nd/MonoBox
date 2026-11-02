//! The system DNS while the tun inbound is up: the core does not set it on macOS, so a default
//! resolver pointing at the address the core answers DNS on is set for each generation of the core
//! and removed before that generation goes down.

use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::supervisor::{CoreState, DnsMode, DownReason, Hooks, Status};

/// Sets and removes the default resolver; on macOS a key of helperd's in the dynamic store.
pub trait DefaultResolver: Send + 'static {
    fn set(&mut self, servers: &[String]) -> Result<(), String>;
    fn remove(&mut self) -> Result<(), String>;
}

pub struct Dns<R> {
    inner: Arc<Mutex<Inner<R>>>,
}

struct Inner<R> {
    resolver: R,
    /// Generation the resolver was set for, failed or not; not set again for it.
    set_for: Option<u64>,
    /// Highest generation that went down; never set for again.
    stopped: Option<u64>,
}

impl<R: DefaultResolver> Dns<R> {
    pub fn new(resolver: R) -> Self {
        Self { inner: Arc::new(Mutex::new(Inner { resolver, set_for: None, stopped: None })) }
    }

    pub fn hooks(&self) -> DnsHooks<R> {
        DnsHooks { inner: self.inner.clone() }
    }

    /// Sets the resolver once per generation that reaches `Started` with its tun inbound
    /// answering DNS; failures are logged.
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
    let generation = status.generation;
    if status.state != CoreState::Started || inner.stopped.is_some_and(|stopped| generation <= stopped) || inner.set_for == Some(generation) {
        return;
    }
    let Some(tun) = status.tun.as_ref().filter(|tun| tun.dns_mode != DnsMode::Disabled && !tun.dns_address.is_empty()) else {
        return;
    };
    inner.set_for = Some(generation);
    if let Err(error) = inner.resolver.set(&tun.dns_address) {
        tracing::error!(%error, generation, "setting the default resolver failed");
    }
}

pub struct DnsHooks<R> {
    inner: Arc<Mutex<Inner<R>>>,
}

/// Removes the resolver set for the generation going down.
impl<R: DefaultResolver> Hooks for DnsHooks<R> {
    fn core_going_down(&mut self, _: DownReason, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.stopped = inner.stopped.max(Some(generation));
        if inner.set_for == Some(generation) {
            inner.set_for = None;
            if let Err(error) = inner.resolver.remove() {
                tracing::error!(%error, generation, "removing the default resolver failed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::TunFacts;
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

    fn up(generation: u64) -> Status {
        let mut s = status(CoreState::Started, generation, None);
        s.tun = Some(TunFacts { tag: None, address: vec![], dns_mode: DnsMode::Hijack, dns_address: servers(), removed: vec![] });
        s
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn set_once_per_generation_and_removed_before_it_goes_down() {
        let resolver = Resolver::default();
        let calls = resolver.0.clone();
        let dns = Dns::new(resolver);
        let (tx, rx) = watch::channel(up(1));
        let task = dns.spawn(rx);
        settle().await;
        tx.send_replace(up(1));
        settle().await;
        assert_eq!(*calls.lock().unwrap(), [servers()]);

        dns.hooks().core_going_down(DownReason::Replace, 1);
        tx.send_replace(up(1));
        settle().await;
        assert_eq!(*calls.lock().unwrap(), [servers(), vec![]], "not set again for a generation that went down");

        tx.send_replace(up(2));
        settle().await;
        dns.hooks().core_going_down(DownReason::Exited, 2);
        assert_eq!(*calls.lock().unwrap(), [servers(), vec![], servers(), vec![]]);
        task.abort();
    }

    #[test]
    fn set_only_while_started_with_the_tun_inbound_answering_dns() {
        let resolver = Resolver::default();
        let calls = resolver.0.clone();
        let dns = Dns::new(resolver);
        let mut inner = dns.inner.lock().unwrap();
        let mut s = up(1);
        s.state = CoreState::Starting;
        started(&mut inner, &s);
        started(&mut inner, &status(CoreState::Started, 2, None));
        s = up(3);
        s.tun.as_mut().unwrap().dns_mode = DnsMode::Disabled;
        started(&mut inner, &s);
        s = up(4);
        s.tun.as_mut().unwrap().dns_address.clear();
        started(&mut inner, &s);
        assert!(calls.lock().unwrap().is_empty());
        s = up(5);
        s.tun.as_mut().unwrap().dns_mode = DnsMode::Native;
        started(&mut inner, &s);
        assert_eq!(*calls.lock().unwrap(), [servers()]);
    }

    #[test]
    fn a_failed_set_is_not_tried_again() {
        let resolver = Resolver(Arc::default(), true);
        let calls = resolver.0.clone();
        let dns = Dns::new(resolver);
        started(&mut dns.inner.lock().unwrap(), &up(1));
        started(&mut dns.inner.lock().unwrap(), &up(1));
        assert_eq!(*calls.lock().unwrap(), [servers()]);
    }
}
