use std::sync::Arc;

use lifecycle::runtime_config;
use singbox_config::{Config, Overrides};
use tokio::sync::Semaphore;

use crate::installer::Bundled;
use crate::profiles::{Checked, check_content};
use crate::remote::Download;
use crate::{Error, ErrorKind, blocking};

const TEMPORARY_SECRET: &str = "monobox-check";

#[derive(Clone)]
pub struct Checker {
    bundled: Option<Bundled>,
    permits: Arc<Semaphore>,
}

impl Checker {
    pub fn new(bundled: Option<Bundled>) -> Self {
        Self { bundled, permits: Arc::new(Semaphore::new(std::thread::available_parallelism().map_or(1, usize::from))) }
    }

    pub fn has_core(&self) -> bool {
        self.bundled.is_some()
    }

    pub async fn content(self, content: String) -> Result<Checked, Error> {
        self.run(move |bundled| {
            let content = Checked::content(content)?;
            check_bundled(bundled, &content)?;
            Ok(content)
        })
        .await
    }

    pub async fn download(self, mut download: Download) -> Result<(Checked, Download), Error> {
        let content = self.content(std::mem::take(&mut download.text)).await?;
        Ok((content, download))
    }

    pub async fn check(self, content: Arc<str>) -> Result<(), Error> {
        self.run(move |bundled| {
            check_content(&content)?;
            check_bundled(bundled, &content)
        })
        .await
    }

    pub async fn runtime(self, content: Arc<str>, overrides: Overrides, tun: bool) -> Result<(), Error> {
        self.run(move |bundled| check_bundled(bundled, &runtime_json(&content, overrides, tun)?)).await
    }

    // Once spawned, the check holds its permit even if the awaiting future is dropped.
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

fn check_bundled(bundled: Option<&Bundled>, content: &str) -> Result<(), Error> {
    bundled.map_or(Ok(()), |bundled| bundled.check_config(content))
}

fn runtime_json(content: &str, overrides: Overrides, tun: bool) -> Result<String, Error> {
    let invalid = |message| Error::new(ErrorKind::InvalidProfile, message);
    let config = Config::parse(content).map_err(|e| invalid(e.to_string()))?;
    let mut overrides = overrides.with_default_ports();
    overrides.api.secret = TEMPORARY_SECRET.into();
    if !overrides.clash_api.secret.is_empty() {
        overrides.clash_api.secret = TEMPORARY_SECRET.into();
    }
    let conflicts = runtime_config::unavailable_ports(&config, &overrides, |_, _| true);
    if !conflicts.is_empty() {
        let conflicts: Vec<_> = conflicts.iter().map(|c| format!("the {} port {} is already used in the configuration", c.kind, c.port)).collect();
        return Err(invalid(conflicts.join("; ")));
    }
    Ok(runtime_config::generate(config, &overrides, tun).map_err(invalid)?.config.to_json())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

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
        assert!(poll_once(&mut c) && poll_once(&mut d));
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
        let checker = Checker::new(None);
        runtime.block_on(async {
            let download = Download { text: "{}".into(), subscription: None, title: Some("t".into()) };
            let (content, rest) = checker.clone().download(download).await.unwrap();
            assert_eq!((&*content, rest.title.as_deref()), ("{}", Some("t")));
            let error = checker.clone().content("[]".into()).await.unwrap_err();
            assert_eq!(error.kind(), &ErrorKind::NotAProfile);
            assert!(checker.check("{".into()).await.is_err());
        });
    }

    #[test]
    fn a_runtime_config_listens_on_each_port_once() {
        let mut overrides = Overrides { proxy_port: 7001, ..Default::default() };
        overrides.api.port = 7002;
        let error = |content: &str, overrides: &Overrides| runtime_json(content, overrides.clone(), false).unwrap_err().text();
        let own = r#"{"inbounds": [{"type": "socks", "listen_port": 7001}], "services": [{"type": "api", "listen_port": 7001}, {"type": "api", "listen_port": 7002}]}"#;
        assert_eq!(error(own, &overrides), "无效的配置：the proxy port 7001 is already used in the configuration; the API port 7002 is already used in the configuration");
        overrides.api.port = 7001;
        assert_eq!(error("{}", &overrides), "无效的配置：the API port 7001 is already used in the configuration");
    }

    #[test]
    fn a_runtime_config_has_the_default_ports_and_never_the_real_secret() {
        let mut overrides = Overrides::default();
        overrides.api.secret = "real".into();
        overrides.clash_api.secret = "real".into();
        let config = Config::parse(&runtime_json("{}", overrides, false).unwrap()).unwrap();
        assert_eq!(config.experimental.unwrap().rest["clash_api"]["secret"], TEMPORARY_SECRET);
        assert_eq!(config.inbounds[0].rest["listen_port"], singbox_config::DEFAULT_PROXY_PORT);
        assert_eq!(config.services[0].rest["listen_port"], singbox_config::DEFAULT_API_PORT);
        assert_eq!(config.services[0].rest["secret"], TEMPORARY_SECRET);
    }

    #[test]
    fn a_tun_inbound_without_a_dns_address_is_invalid_only_with_tun_on() {
        let mut overrides = Overrides::default();
        overrides.tun.address = vec!["172.19.0.1/32".into()];
        overrides.tun.dns_mode = Some(singbox_config::DnsMode::Hijack);
        assert_eq!(runtime_json("{}", overrides.clone(), true).unwrap_err().kind(), &ErrorKind::InvalidProfile);
        assert!(runtime_json("{}", overrides, false).is_ok());
    }
}
