use std::sync::Arc;

use app_state::Error;
use app_state::installer::Bundled;
use app_state::profiles::{Checked, check_content};
use app_state::remote::Download;
use tokio::sync::Semaphore;

use super::blocking;

/// Checks profile content the way a start would: it parses, and the bundled sing-box (when there
/// is one) accepts it. Checks sharing `permits` run that many at a time.
#[derive(Clone)]
pub(super) struct Checker {
    pub(super) bundled: Option<Bundled>,
    pub(super) permits: Arc<Semaphore>,
}

impl Checker {
    /// As many permits as the machine runs threads at once.
    pub(super) fn permits() -> Arc<Semaphore> {
        Arc::new(Semaphore::new(std::thread::available_parallelism().map_or(1, usize::from)))
    }

    /// `content`, checked.
    pub(super) async fn content(self, content: String) -> Result<Checked, Error> {
        self.run(move |bundled| {
            let content = Checked::content(content)?;
            check_bundled(bundled, &content)?;
            Ok(content)
        })
        .await
    }

    /// A download's text, checked and taken out of it.
    pub(super) async fn download(self, mut download: Download) -> Result<(Checked, Download), Error> {
        let content = self.content(std::mem::take(&mut download.text)).await?;
        Ok((content, download))
    }

    /// Checks content without keeping it.
    pub(super) async fn check(self, content: Arc<str>) -> Result<(), Error> {
        self.run(move |bundled| {
            check_content(&content)?;
            check_bundled(bundled, &content)
        })
        .await
    }

    /// Runs `check` on its own thread once a permit is free. The thread holds the permit until
    /// `check` returns, even when this future is dropped first; dropped while waiting, no thread
    /// starts.
    async fn run<T: Send + 'static>(self, check: impl FnOnce(Option<&Bundled>) -> T + Send + 'static) -> T {
        let permit = self.permits.acquire_owned().await.expect("the permits are never closed");
        let bundled = self.bundled;
        blocking(move || {
            let _permit = permit;
            check(bundled.as_ref())
        })
        .await
    }
}

/// Whether the bundled sing-box, when there is one, accepts `content`.
fn check_bundled(bundled: Option<&Bundled>, content: &str) -> Result<(), Error> {
    bundled.map_or(Ok(()), |bundled| bundled.check_config(content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// Counts the checks running, and the most at once.
    #[derive(Default)]
    struct Running {
        now: AtomicUsize,
        most: AtomicUsize,
        entered: AtomicUsize,
    }

    impl Running {
        fn enter(&self) {
            self.entered.fetch_add(1, Ordering::SeqCst);
            let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
        }

        fn leave(&self) {
            self.now.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn checks_run_at_most_as_many_as_the_permits_even_when_dropped() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let checker = Checker { bundled: None, permits: Arc::new(Semaphore::new(2)) };
        let running = Arc::new(Running::default());
        let (entered_tx, entered) = std::sync::mpsc::channel();
        // A check that waits for its release once it runs.
        let check = || {
            let (running, entered_tx) = (Arc::clone(&running), entered_tx.clone());
            let (release, released) = std::sync::mpsc::channel::<()>();
            let check = checker.clone().run(move |_| {
                running.enter();
                entered_tx.send(()).unwrap();
                let _ = released.recv();
                running.leave();
            });
            (Box::pin(check) as Pin<Box<dyn Future<Output = ()>>>, release)
        };
        let poll_once = |check: &mut Pin<Box<dyn Future<Output = ()>>>| {
            runtime.block_on(std::future::poll_fn(|cx| std::task::Poll::Ready(check.as_mut().poll(cx).is_pending())))
        };
        let [(mut a, release_a), (mut b, release_b), (mut c, _release_c), (mut d, release_d)] = [check(), check(), check(), check()];
        for check in [&mut a, &mut b] {
            assert!(poll_once(check));
            entered.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        // No permit is left: these two wait.
        assert!(poll_once(&mut c) && poll_once(&mut d));
        // Dropped while running, a check keeps its permit until it returns; dropped while
        // waiting, one never starts.
        drop((a, b, c));
        assert_eq!(checker.permits.available_permits(), 0);
        release_a.send(()).unwrap();
        release_b.send(()).unwrap();
        release_d.send(()).unwrap();
        runtime.block_on(d);
        assert_eq!(running.entered.load(Ordering::SeqCst), 3, "the check dropped while waiting did not run");
        assert_eq!(running.most.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn content_and_downloads_are_checked_into_checked() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let checker = Checker { bundled: None, permits: Checker::permits() };
        runtime.block_on(async {
            let download = Download { text: "{}".into(), subscription: None, title: Some("t".into()) };
            let (content, rest) = checker.clone().download(download).await.unwrap();
            assert_eq!((&*content, rest.title.as_deref()), ("{}", Some("t")));
            let error = checker.clone().content("[]".into()).await.unwrap_err();
            assert_eq!(error.kind(), &app_state::ErrorKind::NotAProfile);
            assert!(checker.check("{".into()).await.is_err());
        });
    }
}
