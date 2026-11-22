//! Instance admission before opening profiles, proxy journals or Helper sessions.

use std::io;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Instance, ActivationArgs, acquire};

trait Gate {
    type Lease;
    fn try_claim(&self) -> io::Result<Option<Self::Lease>>;
    fn reopen(&self) -> io::Result<()>;
}

fn claim<G: Gate>(gate: &G) -> io::Result<Option<G::Lease>> {
    if let Some(lease) = gate.try_claim()? {
        Ok(Some(lease))
    } else {
        gate.reopen()?;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    struct Lease(Arc<AtomicBool>);
    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }

    struct FakeGate {
        occupied: Arc<AtomicBool>,
        requests: mpsc::Sender<()>,
    }
    impl Gate for FakeGate {
        type Lease = Lease;
        fn try_claim(&self) -> io::Result<Option<Lease>> {
            Ok(self
                .occupied
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
                .then(|| Lease(self.occupied.clone())))
        }
        fn reopen(&self) -> io::Result<()> {
            self.requests.send(()).map_err(io::Error::other)
        }
    }

    #[test]
    fn one_owner_secondary_requests_queue_and_shutdown_allows_a_new_owner() {
        let (requests, receiver) = mpsc::channel();
        let gate = FakeGate {
            occupied: Arc::default(),
            requests,
        };
        let owner = claim(&gate).unwrap().unwrap();
        assert!(receiver.try_recv().is_err());
        for _ in 0..2 {
            assert!(claim(&gate).unwrap().is_none());
        }
        assert_eq!(receiver.try_iter().count(), 2);
        drop(owner);
        assert!(claim(&gate).unwrap().is_some());
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn a_failed_notification_does_not_admit_a_second_owner() {
        let (requests, receiver) = mpsc::channel();
        let gate = FakeGate {
            occupied: Arc::default(),
            requests,
        };
        let _owner = claim(&gate).unwrap().unwrap();
        drop(receiver);
        assert!(claim(&gate).is_err());
        assert!(gate.occupied.load(Ordering::SeqCst));
    }
}
