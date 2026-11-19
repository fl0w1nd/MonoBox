//! Remote profile update state, scheduling and downloads. Downloads run on the tokio runtime;
//! the returned futures can be awaited from any executor.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::time::Duration;

use tokio::runtime::Handle;

use crate::profiles::{Profile, ProfileId};

const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateError {
    pub at: i64,
    pub text: String,
}

/// In-flight updates and the last failure of each profile, kept for the GUI's run.
#[derive(Default)]
pub struct Updates {
    updating: HashSet<ProfileId>,
    errors: HashMap<ProfileId, UpdateError>,
}

impl Updates {
    /// Starts an update unless the same profile already has one in flight.
    pub fn start(&mut self, id: ProfileId) -> bool {
        self.updating.insert(id)
    }

    pub fn is_updating(&self, id: ProfileId) -> bool {
        self.updating.contains(&id)
    }

    pub fn error(&self, id: ProfileId) -> Option<&UpdateError> {
        self.errors.get(&id)
    }

    pub fn clear_error(&mut self, id: ProfileId) {
        self.errors.remove(&id);
    }

    /// Ends an update, recording its failure or clearing the previous failure on success.
    pub fn finish(&mut self, id: ProfileId, error: Option<&str>, now_ms: i64) {
        self.updating.remove(&id);
        match error {
            Some(text) => { self.errors.insert(id, UpdateError { at: now_ms, text: text.to_owned() }); }
            None => self.clear_error(id),
        }
    }

    pub fn retain(&mut self, profiles: &[Profile]) {
        self.updating.retain(|id| profiles.iter().any(|p| p.id == *id));
        self.errors.retain(|id, _| profiles.iter().any(|p| p.id == *id));
    }

    /// Due automatic updates in profile order, excluding updates already in flight.
    pub fn due(&self, profiles: &[Profile], now_ms: i64) -> Vec<ProfileId> {
        profiles.iter().filter(|p| {
            !self.is_updating(p.id) && p.remote().is_some_and(|r| r.due(now_ms, self.error(p.id).map(|e| e.at)))
        }).map(|p| p.id).collect()
    }
}

/// Changed content reloads only the selected profile while the core runs or starts.
pub fn should_reload(id: ProfileId, selected: Option<ProfileId>, running: bool, changed: bool) -> bool {
    changed && selected == Some(id) && running
}

#[derive(Clone)]
pub struct Downloader {
    runtime: Handle,
}

impl Downloader {
    pub fn new(runtime: &Handle) -> Self {
        Self { runtime: runtime.clone() }
    }

    /// Fetches `url` as text, through `proxy` (`http://127.0.0.1:7890`) when given, retrying
    /// directly if the proxy fails: the profile being updated may be the one whose nodes are
    /// dead. `core_version` goes into the User-Agent, which subscription services read to pick
    /// the sing-box format.
    pub fn fetch(
        &self,
        url: String,
        proxy: Option<String>,
        core_version: Option<String>,
    ) -> impl Future<Output = Result<String, String>> + 'static {
        let task = self.runtime.spawn(async move {
            let agent = user_agent(core_version.as_deref());
            fetch_text(&url, proxy.as_deref(), &agent).await
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }
}

/// `gpui-box/0.1.0 (sing-box 1.14.3)`; without a core version, `gpui-box/0.1.0 (sing-box)`.
fn user_agent(core_version: Option<&str>) -> String {
    let core = core_version.map(|v| format!("sing-box {v}")).unwrap_or_else(|| "sing-box".into());
    format!("gpui-box/{} ({core})", env!("CARGO_PKG_VERSION"))
}

/// Checks that `url` is something to download: http(s) with a host.
pub fn check_url(url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|e| format!("URL 无效：{e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none_or(str::is_empty) {
        return Err("URL 无效".into());
    }
    Ok(())
}

/// A name for a profile from its URL: the host.
pub fn name_from_url(url: &str) -> Option<String> {
    reqwest::Url::parse(url.trim()).ok()?.host_str().map(str::to_owned)
}

async fn fetch_text(url: &str, proxy: Option<&str>, agent: &str) -> Result<String, String> {
    tokio::time::timeout(TIMEOUT, async {
        if let Some(proxy) = proxy {
            match get(url, Some(proxy), agent).await {
                Ok(text) => return Ok(text),
                Err(error) => tracing::info!(%error, proxy, "download through the proxy failed, trying directly"),
            }
        }
        get(url, None, agent).await
    }).await.map_err(|_| "下载超时".to_owned())?
}

async fn get(url: &str, proxy: Option<&str>, agent: &str) -> Result<String, String> {
    let mut builder = reqwest::Client::builder().user_agent(agent).timeout(TIMEOUT);
    builder = match proxy {
        Some(proxy) => builder.proxy(reqwest::Proxy::all(proxy).map_err(|e| e.to_string())?),
        None => builder.no_proxy(),
    };
    let client = builder.build().map_err(|e| e.to_string())?;
    let response = client.get(url.trim()).send().await.map_err(describe)?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("服务器返回 {status}"));
    }
    response.text().await.map_err(describe)
}

/// reqwest's own text plus the underlying cause, which says what actually went wrong.
fn describe(error: reqwest::Error) -> String {
    let mut text = if error.is_timeout() { "下载超时".to_owned() } else { error.to_string() };
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        text = format!("{text}: {cause}");
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn p(n: u128) -> ProfileId {
        ProfileId::test(n)
    }

    fn profile(id: ProfileId, auto_update: bool, interval: u32, last_updated: i64) -> Profile {
        Profile { id, name: format!("p{id}"), builtin: false, source: crate::profiles::Source::Remote(crate::profiles::Remote::new("https://example.com", auto_update, interval, last_updated)), file: None }
    }

    #[test]
    fn updates_deduplicate_per_profile_and_clear_failures_on_success() {
        let mut updates = Updates::default();
        assert!(updates.start(p(1)));
        assert!(!updates.start(p(1)));
        assert!(updates.start(p(2)));
        updates.finish(p(1), Some("download failed"), 42);
        assert_eq!(updates.error(p(1)), Some(&UpdateError { at: 42, text: "download failed".into() }));
        assert!(!updates.is_updating(p(1)));
        assert!(updates.is_updating(p(2)));
        assert!(updates.start(p(1)));
        assert!(updates.error(p(1)).is_some());
        updates.finish(p(1), None, 43);
        assert!(updates.error(p(1)).is_none());
        assert!(updates.start(p(1)));
    }

    #[test]
    fn failed_updates_wait_for_the_configured_interval() {
        let minute = 60_000;
        let mut updates = Updates::default();
        let profiles = [profile(p(1), true, 15, 0)];
        assert_eq!(updates.due(&profiles, 15 * minute), [p(1)]);
        assert!(updates.start(p(1)));
        updates.finish(p(1), Some("failed"), 16 * minute);
        for (now, expected) in [(16, vec![]), (30, vec![]), (31, vec![p(1)])] {
            assert_eq!(updates.due(&profiles, now * minute), expected, "minute {now}");
        }
    }

    #[test]
    fn due_updates_follow_intervals_and_skip_disabled_local_and_inflight_profiles() {
        let minute = 60_000;
        for (interval, updated, failure, now, expected) in [
            (0, 0, None, 59, false), (0, 0, None, 60, true),
            (5, 0, None, 14, false), (5, 0, None, 15, true),
            (30, 10, None, 39, false), (30, 10, None, 40, true),
            (15, 20, Some(10), 34, false), (15, 20, Some(10), 35, true),
            (15, 20, None, 19, false),
        ] {
            let mut updates = Updates::default();
            if let Some(failed) = failure { updates.finish(p(1), Some("failed"), failed * minute); }
            let profiles = [profile(p(1), true, interval, updated * minute)];
            assert_eq!(!updates.due(&profiles, now * minute).is_empty(), expected, "interval={interval}, updated={updated}, failure={failure:?}, now={now}");
        }
        let mut updates = Updates::default();
        let mut local = profile(p(2), true, 15, 0);
        local.source = crate::profiles::Source::Local;
        let profiles = [profile(p(4), true, 15, 0), profile(p(1), false, 15, 0), local, profile(p(3), true, 15, 0)];
        assert!(updates.start(p(3)));
        assert_eq!(updates.due(&profiles, 60 * minute), [p(4)]);
    }

    #[test]
    fn update_state_retains_only_existing_profiles() {
        let mut updates = Updates::default();
        for id in [p(1), p(2)] {
            updates.finish(id, Some("failed"), 0);
            updates.start(id);
        }
        updates.retain(&[profile(p(2), true, 15, 0)]);
        assert!(!updates.is_updating(p(1)));
        assert!(updates.error(p(1)).is_none());
        assert!(updates.is_updating(p(2)));
        assert!(updates.error(p(2)).is_some());
        updates.clear_error(p(2));
        assert!(updates.error(p(2)).is_none());
        assert!(updates.is_updating(p(2)));
    }

    #[test]
    fn update_reload_requires_changed_content_selected_profile_and_running_core() {
        for (selected, running, changed, expected) in [
            (Some(p(1)), true, true, true), (Some(p(1)), true, false, false),
            (Some(p(1)), false, true, false), (Some(p(1)), false, false, false),
            (Some(p(2)), true, true, false), (Some(p(2)), true, false, false),
            (None, true, true, false), (None, false, true, false),
        ] {
            assert_eq!(should_reload(p(1), selected, running, changed), expected, "selected={selected:?}, running={running}, changed={changed}");
        }
    }

    #[test]
    fn urls_and_names() {
        assert!(check_url("https://example.com/sub?token=1").is_ok());
        assert!(check_url(" http://1.2.3.4:8080/a ").is_ok());
        assert!(check_url("ftp://example.com").is_err());
        assert!(check_url("example.com").is_err());
        assert_eq!(name_from_url("https://sub.example.com/x").as_deref(), Some("sub.example.com"));
        assert_eq!(user_agent(Some("1.14.3")), format!("gpui-box/{} (sing-box 1.14.3)", env!("CARGO_PKG_VERSION")));
    }

    /// One HTTP response from a local socket, returning the request it got.
    async fn serve_once(listener: tokio::net::TcpListener, status: &'static str, body: &'static str) -> String {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let n = socket.read(&mut request).await.unwrap();
        let response = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        socket.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&request[..n]).into_owned()
    }

    #[tokio::test]
    async fn proxy_fallback_shares_one_download_timeout() {
        let direct = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/sub", direct.local_addr().unwrap());
        let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
        let (proxy_tx, proxy_started) = tokio::sync::oneshot::channel();
        let (direct_tx, mut direct_started) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let proxy = tokio::spawn(async move {
            let (mut socket, _) = proxy.accept().await.unwrap();
            assert!(socket.read(&mut [0; 4096]).await.unwrap() > 0);
            proxy_tx.send(()).unwrap();
            released.await.unwrap();
            socket.write_all(b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\n\r\n").await.unwrap();
        });
        let direct = tokio::spawn(async move {
            let (mut socket, _) = direct.accept().await.unwrap();
            assert!(socket.read(&mut [0; 4096]).await.unwrap() > 0);
            direct_tx.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        let downloader = Downloader::new(&Handle::current());
        let fetch = tokio::spawn(downloader.fetch(url, Some(proxy_url), None));
        tokio::time::timeout(Duration::from_secs(10), proxy_started).await.unwrap().unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(20)).await;
        release.send(()).unwrap();
        let wait = std::time::Instant::now();
        while direct_started.try_recv().is_err() {
            assert!(wait.elapsed() < Duration::from_secs(10));
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(11)).await;
        for _ in 0..10 { tokio::task::yield_now().await; }
        assert!(fetch.is_finished(), "the direct attempt shares the original deadline");
        assert_eq!(fetch.await.unwrap(), Err("下载超时".into()));
        proxy.abort();
        direct.abort();
    }

    #[test]
    fn fetches_with_the_user_agent_and_reports_http_errors() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::new(runtime.handle());
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/sub", listener.local_addr().unwrap());
            let server = tokio::spawn(serve_once(listener, "200 OK", "{\"outbounds\": []}"));
            // A dead proxy falls back to a direct download.
            let text = downloader.fetch(url, Some("http://127.0.0.1:1".into()), Some("1.14.3".into())).await.unwrap();
            assert_eq!(text, "{\"outbounds\": []}");
            let request = server.await.unwrap().to_lowercase();
            assert!(request.contains("user-agent: gpui-box/") && request.contains("(sing-box 1.14.3)"), "{request}");

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/sub", listener.local_addr().unwrap());
            tokio::spawn(serve_once(listener, "404 Not Found", ""));
            let error = downloader.fetch(url, None, None).await.unwrap_err();
            assert!(error.contains("404"), "{error}");
        });
    }
}
