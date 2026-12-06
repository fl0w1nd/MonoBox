use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use hyper_util::client::proxy::matcher::Matcher;
use reqwest::header::HeaderMap;
pub use crate::providers::{RemoteProvider, remote_providers};
use tokio::runtime::Handle;

use crate::profiles::{Profile, ProfileId};
use crate::{Error, ErrorKind};
use crate::subscription::SubscriptionInfo;

const TIMEOUT: Duration = Duration::from_secs(30);
const PROXY_CACHE_LIMIT: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateError {
    pub at: i64,
    pub error: Error,
}

/// Dropping an in-flight task cancels its update.
pub struct Updates<T = ()> {
    updating: HashMap<ProfileId, T>,
    errors: HashMap<ProfileId, UpdateError>,
}

impl<T> Default for Updates<T> {
    fn default() -> Self {
        Self { updating: HashMap::new(), errors: HashMap::new() }
    }
}

impl<T> Updates<T> {
    pub fn start(&mut self, id: ProfileId, task: T) {
        self.updating.insert(id, task);
    }

    pub fn is_updating(&self, id: ProfileId) -> bool {
        self.updating.contains_key(&id)
    }

    pub fn error(&self, id: ProfileId) -> Option<&UpdateError> {
        self.errors.get(&id)
    }

    fn clear_error(&mut self, id: ProfileId) {
        self.errors.remove(&id);
    }

    pub fn finish(&mut self, id: ProfileId, error: Option<&Error>, now_ms: i64) -> Option<T> {
        match error {
            Some(error) => { self.errors.insert(id, UpdateError { at: now_ms, error: error.clone() }); }
            None => self.clear_error(id),
        }
        self.updating.remove(&id)
    }

    pub fn reset(&mut self, id: ProfileId) {
        self.updating.remove(&id);
        self.errors.remove(&id);
    }

    pub fn retain(&mut self, profiles: &[Profile]) {
        self.updating.retain(|id, _| profiles.iter().any(|p| p.id == *id));
        self.errors.retain(|id, _| profiles.iter().any(|p| p.id == *id));
    }

    pub fn due(&self, profiles: &[Profile], now_ms: i64) -> Vec<ProfileId> {
        profiles.iter().filter(|p| {
            !self.is_updating(p.id) && p.remote().is_some_and(|r| r.due(now_ms, self.error(p.id).map(|e| e.at)))
        }).map(|p| p.id).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderUsage {
    pub tag: String,
    pub url: String,
    pub subscription: Result<Option<SubscriptionInfo>, Error>,
}

#[derive(Default)]
pub struct ProviderUsages {
    results: HashMap<ProfileId, Vec<ProviderUsage>>,
    rounds: HashMap<ProfileId, u64>,
    next_round: u64,
}

impl ProviderUsages {
    pub fn start(&mut self, id: ProfileId) -> u64 {
        self.next_round += 1;
        self.rounds.insert(id, self.next_round);
        self.next_round
    }

    /// Keeps the results the content still names, the same tag at the same URL; false once a
    /// later round started.
    pub fn read(&mut self, id: ProfileId, round: u64, providers: &[RemoteProvider]) -> bool {
        if self.rounds.get(&id) != Some(&round) {
            return false;
        }
        if let Some(results) = self.results.get_mut(&id) {
            results.retain(|usage| providers.iter().any(|p| p.tag == usage.tag && p.url == usage.url));
            if results.is_empty() {
                self.results.remove(&id);
            }
        }
        true
    }

    pub fn finish(&mut self, id: ProfileId, round: u64, usages: Vec<ProviderUsage>) -> bool {
        if self.rounds.get(&id) != Some(&round) {
            return false;
        }
        self.rounds.remove(&id);
        if usages.is_empty() {
            self.results.remove(&id);
        } else {
            self.results.insert(id, usages);
        }
        true
    }

    pub fn get(&self, id: ProfileId) -> &[ProviderUsage] {
        self.results.get(&id).map_or(&[], Vec::as_slice)
    }

    pub fn retain(&mut self, profiles: &[Profile]) {
        self.results.retain(|id, _| profiles.iter().any(|p| p.id == *id));
        self.rounds.retain(|id, _| profiles.iter().any(|p| p.id == *id));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageLine {
    pub origin: UsageOrigin,
    pub label: String,
    pub subscription: Result<Option<SubscriptionInfo>, Error>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageOrigin {
    Profile,
    Provider,
}

pub fn usage_lines(profile: &Profile, providers: &[ProviderUsage]) -> Vec<UsageLine> {
    let own = profile.remote().and_then(|remote| {
        let subscription = remote.subscription.clone()?;
        Some(UsageLine {
            origin: UsageOrigin::Profile,
            label: name_from_url(&remote.url).unwrap_or_else(|| remote.url.clone()),
            subscription: Ok(Some(subscription)),
        })
    });
    own.into_iter()
        .chain(providers.iter().map(|usage| UsageLine {
            origin: UsageOrigin::Provider,
            label: usage.tag.clone(),
            subscription: usage.subscription.clone(),
        }))
        .collect()
}

pub fn usage_brief(lines: &[UsageLine]) -> Option<(&UsageLine, &SubscriptionInfo, usize)> {
    let mut reported = lines.iter().filter_map(|line| Some((line, line.subscription.as_ref().ok()?.as_ref()?)));
    let (line, subscription) = reported.next()?;
    Some((line, subscription, reported.count()))
}

#[derive(Clone)]
pub struct Downloader {
    runtime: Handle,
    clients: Arc<Clients>,
    system_proxy: Option<Arc<Matcher>>,
}

impl Downloader {
    pub fn new(runtime: &Handle) -> Self {
        Self { runtime: runtime.clone(), clients: Arc::default(), system_proxy: None }
    }

    /// Tries the next route on request failure because the core's profile may have dead nodes.
    /// Includes `core_version` in User-Agent so subscription servers return sing-box format.
    pub fn fetch(
        &self,
        url: String,
        proxy: Option<String>,
        core_version: Option<String>,
    ) -> impl Future<Output = Result<Download, Error>> + 'static {
        let clients = Arc::clone(&self.clients);
        let matcher = self.system_proxy.clone();
        let task = self.runtime.spawn(async move {
            let agent = user_agent(core_version.as_deref());
            with_fallback(&url, proxy, matcher.as_deref(), |proxy| {
                let (url, agent, clients) = (url.clone(), agent.clone(), Arc::clone(&clients));
                async move {
                    let client = clients.get(proxy.as_deref()).await.map_err(Failure::Request)?;
                    let response = get(&client, &url, &agent, &[]).await.map_err(Failure::Request)?;
                    let (subscription, title) = (subscription(response.headers()), title(response.headers()));
                    let text = read_limited(response).await?;
                    Ok(Download { text, subscription, title })
                }
            })
            .await
        });
        async move { task.await? }
    }

    /// Reads only the `subscription-userinfo` header without consuming the body.
    pub fn fetch_subscription_info(
        &self,
        provider: RemoteProvider,
        proxy: Option<String>,
        core_version: Option<String>,
    ) -> impl Future<Output = Result<Option<SubscriptionInfo>, Error>> + 'static + use<> {
        let clients = Arc::clone(&self.clients);
        let matcher = self.system_proxy.clone();
        let task = self.runtime.spawn(async move {
            let agent = provider.user_agent.clone().unwrap_or_else(|| core_agent(core_version.as_deref()));
            with_fallback(&provider.url, proxy, matcher.as_deref(), |proxy| {
                let (provider, agent, clients) = (provider.clone(), agent.clone(), Arc::clone(&clients));
                async move {
                    let client = clients.get(proxy.as_deref()).await.map_err(Failure::Request)?;
                    let response = get(&client, &provider.url, &agent, &provider.headers).await.map_err(Failure::Request)?;
                    Ok(subscription(response.headers()))
                }
            })
            .await
        });
        async move { task.await? }
    }
}

async fn read_limited(mut response: reqwest::Response) -> Result<String, Failure> {
    let encoding = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<mime::Mime>().ok())
        .and_then(|mime| mime.get_param(mime::CHARSET).and_then(|charset| encoding_rs::Encoding::for_label(charset.as_str().as_bytes())))
        .unwrap_or(encoding_rs::UTF_8);
    let limit = helper_api::MAX_CONFIG_BYTES;
    if response.content_length().is_some_and(|length| length > limit as u64) {
        return Err(Failure::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| Failure::Request(describe(e)))? {
        if body.len() + chunk.len() > limit {
            return Err(Failure::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(encoding.decode(&body).0.into_owned())
}

/// A response over the size limit is the same through any route, so the next route is not tried.
enum Failure {
    Request(Error),
    TooLarge,
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Request(error) => error,
            Failure::TooLarge => ErrorKind::TooLarge.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub text: String,
    pub subscription: Option<SubscriptionInfo>,
    pub title: Option<String>,
}

fn user_agent(core_version: Option<&str>) -> String {
    format!("monobox/{} ({})", env!("CARGO_PKG_VERSION"), core_agent(core_version))
}

fn core_agent(core_version: Option<&str>) -> String {
    match core_version {
        Some(version) => format!("sing-box {version}"),
        None => "sing-box".into(),
    }
}

fn subscription(headers: &HeaderMap) -> Option<SubscriptionInfo> {
    SubscriptionInfo::from_userinfo(headers.get("subscription-userinfo")?.to_str().ok()?)
}

fn title(headers: &HeaderMap) -> Option<String> {
    let header = |name| headers.get(name).map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
    let from_title = header("profile-title").and_then(|value| match value.trim().strip_prefix("base64:") {
        Some(encoded) => base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok()),
        None => Some(value),
    });
    let from_disposition = || {
        let value = header("content-disposition")?;
        let params: Vec<(String, String)> = value
            .split(';')
            .filter_map(|part| part.split_once('='))
            .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().trim_matches('"').to_owned()))
            .collect();
        let find = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let name = match find("filename*") {
            Some(extended) => extended.split_once("''").map_or(extended, |(_, name)| name),
            None => find("filename")?,
        };
        Some(percent_encoding::percent_decode_str(name).decode_utf8_lossy().into_owned())
    };
    from_title.or_else(from_disposition).map(|name| name.trim().to_owned()).filter(|name| !name.is_empty())
}

pub fn check_url(url: &str) -> Result<(), Error> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|e| Error::new(ErrorKind::InvalidUrl, e.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none_or(str::is_empty) {
        return Err(ErrorKind::InvalidUrl.into());
    }
    Ok(())
}

pub fn name_from_url(url: &str) -> Option<String> {
    reqwest::Url::parse(url.trim()).ok()?.host_str().map(str::to_owned)
}

pub(crate) fn system_proxy(url: &str, core: Option<&str>, matcher: Option<&Matcher>) -> Option<String> {
    let dst = reqwest::Url::parse(url.trim()).ok()?.as_str().parse().ok()?;
    let intercepted = match matcher {
        Some(matcher) => matcher.intercept(&dst),
        None => Matcher::from_system().intercept(&dst),
    }?;
    let proxy = reqwest::Url::parse(&intercepted.uri().to_string()).ok()?;
    let scheme = proxy.scheme();
    let host = proxy.host_str()?;
    let port = proxy.port_or_known_default().or_else(|| scheme.starts_with("socks").then_some(1080))?;
    let loopback = |host: &str| host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "[::1]");
    if let Some(core) = core.and_then(|url| reqwest::Url::parse(url).ok())
        && core.port_or_known_default() == Some(port)
        && core.host_str().is_some_and(|core_host| core_host.eq_ignore_ascii_case(host) || (loopback(core_host) && loopback(host)))
    {
        return None;
    }
    Some(format!("{scheme}://{host}:{port}"))
}

async fn with_fallback<T, F, Fut>(url: &str, core: Option<String>, matcher: Option<&Matcher>, attempt: F) -> Result<T, Error>
where
    F: Fn(Option<String>) -> Fut,
    Fut: Future<Output = Result<T, Failure>>,
{
    tokio::time::timeout(TIMEOUT, async {
        let system = system_proxy(url, core.as_deref(), matcher);
        let routes = [(core, "core proxy"), (system, "system proxy")];
        for (proxy, route) in routes {
            let Some(proxy) = proxy else { continue };
            match attempt(Some(proxy)).await {
                Err(Failure::Request(error)) => tracing::info!(%error, route, "download route failed"),
                result => return result.map_err(Error::from),
            }
        }
        attempt(None).await.map_err(Error::from)
    }).await.map_err(|_| Error::new(ErrorKind::DownloadTimeout, format!("download did not finish within {} s", TIMEOUT.as_secs())))?
}

/// The HTTP clients, reused across requests and built on a blocking thread: building one loads
/// the system's root certificates. Neither keeps idle connections, so each request connects
/// anew, through whatever the proxy routes to at the time.
#[derive(Default)]
struct Clients {
    direct: tokio::sync::OnceCell<reqwest::Client>,
    proxied: tokio::sync::Mutex<HashMap<String, reqwest::Client>>,
    #[cfg(test)]
    built: std::sync::atomic::AtomicUsize,
}

impl Clients {
    async fn get(&self, proxy: Option<&str>) -> Result<reqwest::Client, Error> {
        let Some(proxy) = proxy else {
            return self.direct.get_or_try_init(|| self.build(None)).await.cloned();
        };
        let mut clients = self.proxied.lock().await;
        if let Some(client) = clients.get(proxy) {
            return Ok(client.clone());
        }
        let client = self.build(Some(proxy.to_owned())).await?;
        if clients.len() >= PROXY_CACHE_LIMIT {
            clients.clear();
        }
        clients.insert(proxy.to_owned(), client.clone());
        Ok(client)
    }

    async fn build(&self, proxy: Option<String>) -> Result<reqwest::Client, Error> {
        #[cfg(test)]
        self.built.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let build = move || {
            let builder = reqwest::Client::builder().no_proxy().timeout(TIMEOUT).pool_max_idle_per_host(0);
            #[cfg(test)]
            let builder = builder.tls_built_in_root_certs(false);
            let builder = match proxy {
                Some(proxy) => builder.proxy(reqwest::Proxy::all(proxy).map_err(|e| Error::other(lifecycle::error::chain(&e)))?),
                None => builder,
            };
            builder.build().map_err(|e| Error::other(lifecycle::error::chain(&e)))
        };
        tokio::task::spawn_blocking(build).await.map_err(|e| Error::other(e.to_string()))?
    }
}

async fn get(client: &reqwest::Client, url: &str, agent: &str, headers: &[(String, String)]) -> Result<reqwest::Response, Error> {
    let mut request = client.get(url.trim());
    for (name, value) in headers {
        request = request.header(name, value);
    }
    if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(reqwest::header::USER_AGENT.as_str())) {
        request = request.header(reqwest::header::USER_AGENT, agent);
    }
    let response = request.send().await.map_err(describe)?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::new(ErrorKind::ServerStatus(status.as_u16()), status.to_string()));
    }
    Ok(response)
}

fn describe(error: reqwest::Error) -> Error {
    let host = error.url().and_then(|url| url.host_str()).map(str::to_owned);
    classify(&error, host, lifecycle::error::chain(&error))
}

pub(crate) fn classify(error: &reqwest::Error, host: Option<String>, detail: String) -> Error {
    match host {
        _ if error.is_timeout() => Error::new(ErrorKind::DownloadTimeout, detail),
        Some(host) if error.is_connect() => Error::new(ErrorKind::CannotConnect { host }, detail),
        _ => Error::other(detail),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    impl Downloader {
        fn test(runtime: &Handle) -> Self {
            Self { system_proxy: Some(Arc::new(Matcher::builder().build())), ..Self::new(runtime) }
        }
    }

    fn p(n: u128) -> ProfileId {
        ProfileId::test(n)
    }

    fn profile(id: ProfileId, auto_update: bool, interval: u32, last_updated: i64) -> Profile {
        Profile { id, name: format!("p{id}"), builtin: false, source: crate::profiles::Source::Remote(crate::profiles::Remote::new("https://example.com", auto_update, interval, last_updated)), file_metadata: None }
    }

    #[test]
    fn updates_deduplicate_per_profile_and_clear_failures_on_success() {
        let mut updates = Updates::default();
        updates.start(p(1), 1);
        updates.start(p(2), 2);
        assert_eq!(updates.finish(p(1), Some(&Error::other("download failed")), 42), Some(1));
        assert_eq!(updates.error(p(1)), Some(&UpdateError { at: 42, error: Error::other("download failed") }));
        assert!(!updates.is_updating(p(1)));
        assert!(updates.is_updating(p(2)));
        updates.start(p(1), 3);
        assert!(updates.error(p(1)).is_some());
        assert_eq!(updates.finish(p(1), None, 43), Some(3));
        assert!(updates.error(p(1)).is_none());
    }

    #[test]
    fn a_reset_drops_the_update_in_flight_and_the_failure() {
        let task = std::rc::Rc::new(());
        let mut updates = Updates::default();
        updates.finish(p(1), Some(&Error::other("failed")), 0);
        updates.start(p(1), task.clone());
        updates.start(p(2), task.clone());
        updates.reset(p(1));
        assert!(!updates.is_updating(p(1)) && updates.error(p(1)).is_none());
        assert!(updates.is_updating(p(2)));
        assert_eq!(std::rc::Rc::strong_count(&task), 2);
        assert_eq!(updates.finish(p(1), None, 1), None);
    }

    #[test]
    fn failed_updates_wait_for_the_configured_interval() {
        let minute = 60_000;
        let mut updates = Updates::default();
        let profiles = [profile(p(1), true, 15, 0)];
        assert_eq!(updates.due(&profiles, 15 * minute), [p(1)]);
        updates.start(p(1), ());
        updates.finish(p(1), Some(&Error::other("failed")), 16 * minute);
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
            let mut updates = Updates::<()>::default();
            if let Some(failed) = failure { updates.finish(p(1), Some(&Error::other("failed")), failed * minute); }
            let profiles = [profile(p(1), true, interval, updated * minute)];
            assert_eq!(!updates.due(&profiles, now * minute).is_empty(), expected, "interval={interval}, updated={updated}, failure={failure:?}, now={now}");
        }
        let mut updates = Updates::default();
        let mut local = profile(p(2), true, 15, 0);
        local.source = crate::profiles::Source::Local;
        let profiles = [profile(p(4), true, 15, 0), profile(p(1), false, 15, 0), local, profile(p(3), true, 15, 0)];
        updates.start(p(3), ());
        assert_eq!(updates.due(&profiles, 60 * minute), [p(4)]);
    }

    #[test]
    fn update_state_retains_only_existing_profiles() {
        let mut updates = Updates::default();
        for id in [p(1), p(2)] {
            updates.finish(id, Some(&Error::other("failed")), 0);
            updates.start(id, ());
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
    fn provider_usage_keeps_only_the_latest_round() {
        let usage = |tag: &str, download| ProviderUsage { tag: tag.into(), url: format!("https://{tag}"), subscription: Ok(SubscriptionInfo::from_counts(0, download, 100, 0)) };
        let named = |tags: &[&str]| tags.iter().map(|tag| RemoteProvider { tag: (*tag).into(), url: format!("https://{tag}"), user_agent: None, headers: vec![] }).collect::<Vec<_>>();
        let mut usages = ProviderUsages::default();
        assert!(usages.get(p(1)).is_empty());
        let first = usages.start(p(1));
        let second = usages.start(p(1));
        assert!(!usages.read(p(1), first, &named(&["a", "b"])), "a later round started");
        assert!(usages.read(p(1), second, &named(&["a", "b"])));
        assert!(!usages.finish(p(1), first, vec![usage("a", 1)]));
        assert!(usages.get(p(1)).is_empty());
        let failed = ProviderUsage { tag: "b".into(), url: "https://b".into(), subscription: Err(Error::other("failed")) };
        assert!(usages.finish(p(1), second, vec![usage("a", 2), failed]));
        assert_eq!(usages.get(p(1))[0], usage("a", 2));
        assert_eq!(usages.get(p(1)).len(), 2);
        // A new round keeps what the content still names, the same tag at the same URL, until it ends.
        let mut moved = named(&["a"]);
        moved.push(RemoteProvider { url: "https://elsewhere".into(), ..named(&["b"]).remove(0) });
        let third = usages.start(p(1));
        assert_eq!(usages.get(p(1)).len(), 2, "results stay until the content is read");
        assert!(usages.read(p(1), third, &moved));
        assert_eq!(usages.get(p(1)), [usage("a", 2)]);
        // A profile that no longer names remote providers has no results.
        let fourth = usages.start(p(1));
        assert!(!usages.read(p(1), third, &moved));
        assert!(usages.read(p(1), fourth, &[]));
        assert!(usages.get(p(1)).is_empty());
        assert!(!usages.finish(p(1), third, vec![usage("a", 3)]));
        assert!(usages.finish(p(1), fourth, vec![]));
        assert!(usages.get(p(1)).is_empty());
        let fifth = usages.start(p(2));
        usages.retain(&[]);
        assert!(!usages.finish(p(2), fifth, vec![usage("a", 1)]));
    }

    #[test]
    fn usage_lines_put_the_profile_url_before_its_providers() {
        let used = |download| SubscriptionInfo::from_counts(0, download, 100, 0);
        let providers = [
            ProviderUsage { tag: "a".into(), url: "https://a".into(), subscription: Ok(used(1)) },
            ProviderUsage { tag: "b".into(), url: "https://b".into(), subscription: Err(Error::other("failed")) },
        ];
        let mut remote = profile(p(1), true, 0, 0);
        let lines = usage_lines(&remote, &providers);
        assert_eq!(lines.iter().map(|l| (l.origin, l.label.as_str())).collect::<Vec<_>>(), [(UsageOrigin::Provider, "a"), (UsageOrigin::Provider, "b")]);
        if let crate::profiles::Source::Remote(r) = &mut remote.source {
            r.subscription = used(7);
        }
        let lines = usage_lines(&remote, &providers);
        assert_eq!(lines[0], UsageLine { origin: UsageOrigin::Profile, label: "example.com".into(), subscription: Ok(used(7)) });
        assert_eq!(lines[1].subscription, Ok(used(1)));
        assert_eq!(lines[2].subscription, Err(Error::other("failed")));
        assert!(usage_lines(&remote, &[]).len() == 1);
    }

    #[test]
    fn usage_brief_takes_the_first_reported_line_and_counts_the_rest() {
        let line = |origin, label: &str, subscription| UsageLine { origin, label: label.into(), subscription };
        let used = |download| SubscriptionInfo::from_counts(0, download, 100, 0);
        assert!(usage_brief(&[]).is_none());
        let lines = [
            line(UsageOrigin::Provider, "a", Ok(None)),
            line(UsageOrigin::Provider, "b", Err(Error::other("failed"))),
            line(UsageOrigin::Provider, "c", Ok(used(3))),
            line(UsageOrigin::Provider, "d", Ok(used(4))),
        ];
        let (first, subscription, others) = usage_brief(&lines).unwrap();
        assert_eq!((first.label.as_str(), subscription, others), ("c", &used(3).unwrap(), 1));
        assert!(usage_brief(&lines[..2]).is_none());
    }

    #[test]
    fn urls_and_names() {
        assert!(check_url("https://example.com/sub?token=1").is_ok());
        assert!(check_url(" http://1.2.3.4:8080/a ").is_ok());
        assert!(check_url("ftp://example.com").is_err());
        assert!(check_url("example.com").is_err());
        assert_eq!(name_from_url("https://sub.example.com/x").as_deref(), Some("sub.example.com"));
        assert_eq!(user_agent(Some("1.14.3")), format!("monobox/{} (sing-box 1.14.3)", env!("CARGO_PKG_VERSION")));
    }

    /// One HTTP response from a local socket, returning the request it got.
    async fn serve_once(listener: tokio::net::TcpListener, status: &'static str, body: &'static str) -> String {
        serve_with(listener, status, "", body).await
    }

    /// Like [`serve_once`], with extra response header lines, each ending in `\r\n`.
    async fn serve_with(listener: tokio::net::TcpListener, status: &'static str, headers: &'static str, body: &'static str) -> String {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let n = socket.read(&mut request).await.unwrap();
        let response = format!("HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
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
        let downloader = Downloader::test(&Handle::current());
        let began = tokio::time::Instant::now();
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
        // The direct server never answers; the paused clock jumps to the next deadline.
        assert_eq!(fetch.await.unwrap().unwrap_err().kind(), &ErrorKind::DownloadTimeout);
        let took = began.elapsed();
        assert!(took >= TIMEOUT && took < TIMEOUT + Duration::from_secs(5), "the direct attempt shares the original deadline: {took:?}");
        proxy.abort();
        direct.abort();
    }

    #[test]
    fn fetches_with_the_user_agent_and_reports_http_errors() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/sub", listener.local_addr().unwrap());
            let server = tokio::spawn(serve_once(listener, "200 OK", "{\"outbounds\": []}"));
            // A dead proxy falls back to a direct download.
            let download = downloader.fetch(url, Some("http://127.0.0.1:1".into()), Some("1.14.3".into())).await.unwrap();
            assert_eq!(download, Download { text: "{\"outbounds\": []}".into(), subscription: None, title: None });
            let request = server.await.unwrap().to_lowercase();
            assert!(request.contains("user-agent: monobox/") && request.contains("(sing-box 1.14.3)"), "{request}");

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/sub", listener.local_addr().unwrap());
            tokio::spawn(serve_once(listener, "404 Not Found", ""));
            let error = downloader.fetch(url, None, None).await.unwrap_err();
            assert_eq!(error.kind(), &ErrorKind::ServerStatus(404), "{error}");
        });
    }

    #[test]
    fn download_reads_subscription_and_title_headers() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/sub", listener.local_addr().unwrap());
            let headers = "subscription-userinfo: upload=1; download=2; total=3; expire=1893456000\r\nprofile-title: base64:5py65Zy6\r\n";
            tokio::spawn(serve_with(listener, "200 OK", headers, "{}"));
            let download = downloader.fetch(url, None, None).await.unwrap();
            assert_eq!(download.subscription, Some(SubscriptionInfo { upload: 1, download: 2, quota_bytes: 3, expire_time_ms: Some(1_893_456_000_000) }));
            assert_eq!(download.title.as_deref(), Some("机场"));
        });
    }

    #[test]
    fn a_download_over_the_size_limit_stops_without_reading_it_all() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        let too_large = Error::from(ErrorKind::TooLarge);
        runtime.block_on(async {
            // Announced by its length.
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/sub", listener.local_addr().unwrap());
            tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let _ = socket.read(&mut request).await;
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", helper_api::MAX_CONFIG_BYTES + 1);
                let _ = socket.write_all(head.as_bytes()).await;
            });
            assert_eq!(downloader.fetch(url, None, None).await.unwrap_err(), too_large);

            // Streamed without a length: the client stops partway.
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/sub", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let _ = socket.read(&mut request).await;
                socket.write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n").await.unwrap();
                let chunk = format!("100000\r\n{}\r\n", " ".repeat(0x100000));
                let mut sent = 0;
                while sent < 64 && socket.write_all(chunk.as_bytes()).await.is_ok() {
                    sent += 1;
                }
                sent
            });
            assert_eq!(downloader.fetch(url, None, None).await.unwrap_err(), too_large);
            assert!(server.await.unwrap() < 64, "the rest was not read");
        });
    }

    /// Answers each connection with `response`; counts the requests.
    async fn serve(response: &'static [u8]) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (address, requests) = (listener.local_addr().unwrap(), Arc::new(AtomicUsize::new(0)));
        let counted = Arc::clone(&requests);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = vec![0; 4096];
                let _ = socket.read(&mut request).await;
                counted.fetch_add(1, Ordering::SeqCst);
                let _ = socket.write_all(response).await;
            }
        });
        (address, requests)
    }

    #[test]
    fn text_is_decoded_by_its_byte_order_mark_or_declared_charset() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        runtime.block_on(async {
            let (address, _) = serve(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\n\xEF\xBB\xBF{}").await;
            assert_eq!(downloader.fetch(format!("http://{address}/sub"), None, None).await.unwrap().text, "{}");
            let (address, _) = serve(b"HTTP/1.1 200 OK\r\ncontent-type: text/plain; charset=windows-1252\r\ncontent-length: 3\r\n\r\n\"\xE9\"").await;
            assert_eq!(downloader.fetch(format!("http://{address}/sub"), None, None).await.unwrap().text, "\"é\"");
        });
    }

    #[test]
    fn a_download_over_the_size_limit_through_the_proxy_is_not_tried_directly() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        runtime.block_on(async {
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", helper_api::MAX_CONFIG_BYTES + 1);
            let (proxy, through_proxy) = serve(head.leak().as_bytes()).await;
            let (origin, direct) = serve(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").await;
            let result = downloader.fetch(format!("http://{origin}/sub"), Some(format!("http://{proxy}")), None).await;
            assert_eq!(result.unwrap_err().kind(), &ErrorKind::TooLarge);
            assert_eq!((through_proxy.load(Ordering::SeqCst), direct.load(Ordering::SeqCst)), (1, 0));
        });
    }

    /// Answers every request (a GET: a head and no body) on each connection with `response`,
    /// keeping the connection open; counts the connections and returns each request's head.
    async fn serve_kept_alive(response: &'static [u8]) -> (std::net::SocketAddr, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let requests: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let (address, connections) = (listener.local_addr().unwrap(), Arc::new(AtomicUsize::new(0)));
        let (counted, heads) = (Arc::clone(&connections), Arc::clone(&requests));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                let heads = Arc::clone(&heads);
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut buffer = vec![0; 4096];
                    while let Ok(n @ 1..) = socket.read(&mut buffer).await {
                        head.extend_from_slice(&buffer[..n]);
                        if !head.ends_with(b"\r\n\r\n") {
                            continue;
                        }
                        heads.lock().unwrap().push(String::from_utf8_lossy(&std::mem::take(&mut head)).into_owned());
                        if socket.write_all(response).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (address, connections, requests)
    }

    #[test]
    fn clients_are_built_once_per_route_and_reused() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        let built = || downloader.clients.built.load(Ordering::SeqCst);
        runtime.block_on(async {
            let ok = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}";
            let (origin, _) = serve(ok).await;
            let url = format!("http://{origin}/sub");
            let fetch = || downloader.fetch(url.clone(), None, None);
            let first = tokio::join!(fetch(), fetch(), fetch(), fetch());
            assert!([first.0, first.1, first.2, first.3].iter().all(Result::is_ok));
            assert_eq!(built(), 1, "concurrent first requests share one build");
            downloader.fetch(url.clone(), None, None).await.unwrap();
            assert_eq!(built(), 1);

            let ((a, through_a), (b, through_b)) = (serve(ok).await, serve(ok).await);
            let (a, b) = (format!("http://{a}"), format!("http://{b}"));
            for proxy in [&a, &a, &b, &b, &a] {
                downloader.fetch(url.clone(), Some(proxy.clone()), None).await.unwrap();
            }
            assert_eq!((through_a.load(Ordering::SeqCst), through_b.load(Ordering::SeqCst)), (3, 2));
            assert_eq!(built(), 3, "one direct client and one per proxy URL");
            downloader.fetch(url, None, None).await.unwrap();
            assert_eq!(built(), 3);
        });
    }

    #[tokio::test]
    async fn proxy_clients_are_evicted_when_the_cache_is_full() {
        let clients = Clients::default();
        let proxy = |i| format!("http://127.0.0.1:{}", 8000 + i);
        for i in 0..=PROXY_CACHE_LIMIT {
            clients.get(Some(&proxy(i))).await.unwrap();
        }
        assert_eq!(clients.proxied.lock().await.len(), 1);
        clients.get(Some(&proxy(0))).await.unwrap();
        assert_eq!(clients.built.load(Ordering::SeqCst), PROXY_CACHE_LIMIT + 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn downloads_try_the_core_then_the_system_proxy_then_direct() {
        const FAILED: &[u8] = b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\n\r\n";
        const SYSTEM: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\nsystem";
        const DIRECT: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\ndirect";
        for (reply, expected, direct_count) in [(SYSTEM, "system", 0), (FAILED, "direct", 1)] {
            let (core, core_requests) = serve(FAILED).await;
            let (system, system_requests) = serve(reply).await;
            let (origin, direct_requests) = serve(DIRECT).await;
            let downloader = Downloader {
                system_proxy: Some(Arc::new(Matcher::builder().all(format!("http://{system}")).build())),
                ..Downloader::new(&Handle::current())
            };
            let download = downloader.fetch(format!("http://{origin}/sub"), Some(format!("http://{core}")), None).await.unwrap();
            assert_eq!(download.text, expected);
            assert_eq!(core_requests.load(Ordering::SeqCst), 1);
            assert_eq!(system_requests.load(Ordering::SeqCst), 1);
            assert_eq!(direct_requests.load(Ordering::SeqCst), direct_count);
        }
    }

    #[test]
    fn each_request_connects_anew() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        runtime.block_on(async {
            let ok = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}";
            let (origin, direct, _) = serve_kept_alive(ok).await;
            let (proxy, proxied, _) = serve_kept_alive(ok).await;
            let url = format!("http://{origin}/sub");
            for _ in 0..2 {
                downloader.fetch(url.clone(), None, None).await.unwrap();
                downloader.fetch(url.clone(), Some(format!("http://{proxy}")), None).await.unwrap();
            }
            assert_eq!((direct.load(Ordering::SeqCst), proxied.load(Ordering::SeqCst)), (2, 2));
        });
    }

    #[test]
    fn provider_headers_go_with_the_user_agent_unless_they_set_one() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        runtime.block_on(async {
            let (origin, _, heads) = serve_kept_alive(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
            let provider = |user_agent: Option<&str>, headers: &[(&str, &str)]| RemoteProvider {
                tag: "p".into(),
                url: format!("http://{origin}/p"),
                user_agent: user_agent.map(Into::into),
                headers: headers.iter().map(|(n, v)| ((*n).into(), (*v).into())).collect(),
            };
            let requests = [
                provider(None, &[("x-a", "1"), ("x-a", "2")]),
                provider(Some("custom/1"), &[]),
                provider(Some("custom/1"), &[("User-Agent", "header/2")]),
                // As the core, a header replaces an agent that cannot be sent.
                provider(Some("bad\nagent"), &[("user-agent", "header/3")]),
            ];
            for request in requests {
                downloader.fetch_subscription_info(request, None, Some("1.14.3".into())).await.unwrap();
            }
            assert!(downloader.fetch_subscription_info(provider(Some("bad\nagent"), &[]), None, None).await.is_err());
            let agents: Vec<Vec<String>> = heads.lock().unwrap().iter().map(|head| {
                let lines = head.lines().map(str::to_lowercase);
                lines.filter_map(|line| line.strip_prefix("user-agent: ").map(str::to_owned)).collect()
            }).collect();
            assert_eq!(agents, [vec!["sing-box 1.14.3"], vec!["custom/1"], vec!["header/2"], vec!["header/3"]]);
            assert!(heads.lock().unwrap()[0].to_lowercase().contains("x-a: 1\r\nx-a: 2\r\n"));
        });
    }

    #[test]
    fn titles_from_profile_title_then_content_disposition() {
        let title_of = |pairs: &[(&'static str, &'static str)]| {
            let mut headers = HeaderMap::new();
            for (name, value) in pairs {
                headers.insert(*name, reqwest::header::HeaderValue::from_static(value));
            }
            title(&headers)
        };
        assert_eq!(title_of(&[("profile-title", "Plain")]).as_deref(), Some("Plain"));
        assert_eq!(title_of(&[("profile-title", "base64:WEJvYXJk"), ("content-disposition", "attachment; filename=x")]).as_deref(), Some("XBoard"));
        assert_eq!(title_of(&[("content-disposition", "attachment; filename*=UTF-8''%E6%9C%BA%E5%9C%BA%20A")]).as_deref(), Some("机场 A"));
        assert_eq!(title_of(&[("content-disposition", "attachment; filename=\"a.json\"; filename*=UTF-8''b.json")]).as_deref(), Some("b.json"));
        assert_eq!(title_of(&[("content-disposition", "attachment; filename=\"a.json\"")]).as_deref(), Some("a.json"));
        for pairs in [&[][..], &[("profile-title", "base64:!!")], &[("profile-title", "  ")], &[("content-disposition", "inline")]] {
            assert_eq!(title_of(pairs), None, "{pairs:?}");
        }
    }

    #[test]
    fn fetch_subscription_info_sends_the_provider_request_and_reads_only_the_header() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        runtime.block_on(async {
            let provider = |url: String, user_agent: Option<&str>| RemoteProvider {
                tag: "a".into(),
                url,
                user_agent: user_agent.map(str::to_owned),
                headers: vec![("X-Token".into(), "t".into())],
            };
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/nodes", listener.local_addr().unwrap());
            let server = tokio::spawn(serve_with(listener, "200 OK", "subscription-userinfo: download=5; total=10\r\n", "nodes"));
            let subscription = downloader.fetch_subscription_info(provider(url, None), None, Some("1.14.3".into())).await.unwrap();
            assert_eq!(subscription, Some(SubscriptionInfo { upload: 0, download: 5, quota_bytes: 10, expire_time_ms: None }));
            let request = server.await.unwrap().to_lowercase();
            assert!(request.contains("user-agent: sing-box 1.14.3\r\n") && request.contains("x-token: t\r\n"), "{request}");

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/nodes", listener.local_addr().unwrap());
            let server = tokio::spawn(serve_once(listener, "200 OK", "nodes"));
            assert_eq!(downloader.fetch_subscription_info(provider(url, Some("clash.meta")), None, None).await.unwrap(), None);
            assert!(server.await.unwrap().to_lowercase().contains("user-agent: clash.meta\r\n"));
        });
    }

    #[test]
    fn fetch_subscription_info_returns_on_the_headers_without_waiting_for_the_body() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let downloader = Downloader::test(runtime.handle());
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/nodes", listener.local_addr().unwrap());
            // Headers promising a body that never comes.
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                assert!(socket.read(&mut [0; 4096]).await.unwrap() > 0);
                socket.write_all(b"HTTP/1.1 200 OK\r\nsubscription-userinfo: total=10\r\ncontent-length: 1000\r\n\r\n").await.unwrap();
                std::future::pending::<()>().await;
            });
            let provider = RemoteProvider { tag: "a".into(), url, user_agent: None, headers: vec![] };
            let subscription = downloader.fetch_subscription_info(provider, None, None).await.unwrap();
            assert_eq!(subscription, SubscriptionInfo::from_counts(0, 0, 10, 0));
            server.abort();
        });
    }
}
