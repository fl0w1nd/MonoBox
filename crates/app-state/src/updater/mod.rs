use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use minisign_verify::PublicKey;
use reqwest::header::HeaderValue;
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::Error;

pub mod install;
mod manifest;
mod net;
mod version;

pub use manifest::{Asset, Manifest};
pub use net::{Progress, Source, github_repository_url};
pub use version::Version;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    #[default]
    Stable,
    Beta,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }
}

/// A GitHub download accelerator: requests go to `<proxy>/<GitHub URL>`. Empty, or an `https`
/// URL without credentials, query or fragment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct GithubProxy(String);

impl GithubProxy {
    pub fn parse(text: &str) -> Result<Self, InvalidProxy> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Self::default());
        }
        let url = reqwest::Url::parse(text).map_err(|_| if text.contains("://") { InvalidProxy::Malformed } else { InvalidProxy::NotHttps })?;
        if url.scheme() != "https" {
            return Err(InvalidProxy::NotHttps);
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(InvalidProxy::Malformed);
        }
        if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
            return Err(InvalidProxy::CredentialsOrParameters);
        }
        // `Url` gives a bare host a `/` path; requests join with a `/` either way.
        Ok(Self(String::from(url).trim_end_matches('/').to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn join(&self, url: &str) -> String {
        format!("{}/{url}", self.0.trim_end_matches('/'))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidProxy {
    Malformed,
    NotHttps,
    CredentialsOrParameters,
}

impl InvalidProxy {
    pub fn text(self) -> &'static str {
        match self {
            Self::Malformed => "地址格式无效",
            Self::NotHttps => "仅支持 https:// 地址",
            Self::CredentialsOrParameters => "地址不能包含凭据或参数",
        }
    }
}

impl fmt::Display for InvalidProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "not a URL",
            Self::NotHttps => "not an https URL",
            Self::CredentialsOrParameters => "credentials, query or fragment in the URL",
        })
    }
}

impl<'de> Deserialize<'de> for GithubProxy {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// A GitHub token. Never logged or shown: `Debug` hides it and errors never carry it.
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct GithubToken(String);

impl GithubToken {
    /// Visible ASCII only, so it is a valid header value.
    pub fn parse(text: &str) -> Result<Self, InvalidToken> {
        let text = text.trim();
        if !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(InvalidToken);
        }
        Ok(Self(text.to_owned()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The text for an input field the user edits.
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn authorization(&self) -> Option<HeaderValue> {
        if self.0.is_empty() {
            return None;
        }
        let mut value = HeaderValue::from_str(&format!("Bearer {}", self.0)).ok()?;
        value.set_sensitive(true);
        Some(value)
    }
}

impl fmt::Debug for GithubToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_empty() { "GithubToken(empty)" } else { "GithubToken(redacted)" })
    }
}

/// Text with characters other than visible ASCII. Never carries the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidToken;

impl InvalidToken {
    pub fn text(self) -> &'static str {
        "包含无效字符"
    }
}

impl<'de> Deserialize<'de> for GithubToken {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(deserializer)?).map_err(|_| serde::de::Error::custom("not a GitHub token"))
    }
}

/// How update requests reach GitHub.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Network {
    pub github_proxy: GithubProxy,
    pub token: GithubToken,
    pub token_to_proxy: bool,
    /// The core's proxy inbound, `http://127.0.0.1:<port>`, while the core runs.
    pub core_proxy: Option<String>,
}

/// The platform key of this build in the manifest's `assets`.
pub fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") { "macos-arm64" } else { "macos-x86_64" }
    } else if cfg!(target_arch = "aarch64") {
        "windows-aarch64"
    } else {
        "windows-x86_64"
    }
}

#[derive(Clone)]
pub struct Updater {
    runtime: Handle,
    endpoints: Arc<net::Endpoints>,
    keys: Arc<[PublicKey]>,
}

impl Updater {
    pub fn new(runtime: &Handle) -> Self {
        Self { runtime: runtime.clone(), endpoints: Arc::new(net::Endpoints::official()), keys: manifest::trusted_keys().into() }
    }

    #[cfg(test)]
    fn with(runtime: &Handle, endpoints: net::Endpoints, keys: Vec<PublicKey>) -> Self {
        Self { runtime: runtime.clone(), endpoints: Arc::new(endpoints), keys: keys.into() }
    }

    /// Whether a signing key is built in; without one no manifest is trusted.
    pub fn has_keys(&self) -> bool {
        !self.keys.is_empty()
    }

    /// The channel's latest release, from a manifest a built-in key signed, and where it came
    /// from. Dropping the future cancels the check.
    pub fn check(&self, channel: Channel, network: Network) -> impl Future<Output = Result<(Manifest, Source), Error>> + 'static {
        let (endpoints, keys) = (Arc::clone(&self.endpoints), Arc::clone(&self.keys));
        Abortable(self.runtime.spawn(async move { net::check(&endpoints, &keys, channel, &network, Version::current()).await }))
    }

    /// Downloads `asset` of release `version` into `dir` under its file name and checks its size
    /// and SHA-256, from `source` first. The partial file is removed when the download fails or
    /// the future is dropped.
    pub fn download(
        &self,
        asset: Asset,
        version: Version,
        source: Source,
        network: Network,
        dir: PathBuf,
        progress: watch::Sender<Progress>,
    ) -> impl Future<Output = Result<PathBuf, Error>> + 'static {
        let endpoints = Arc::clone(&self.endpoints);
        Abortable(self.runtime.spawn(async move { net::download(&endpoints, &asset, version, source, &network, &dir, &progress).await }))
    }
}

struct Abortable<T>(tokio::task::JoinHandle<Result<T, Error>>);

impl<T> Future for Abortable<T> {
    type Output = Result<T, Error>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx).map(|joined| joined.map_err(Error::from).flatten())
    }
}

impl<T> Drop for Abortable<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxies_are_empty_or_plain_https_urls() {
        assert_eq!(GithubProxy::parse("  ").unwrap(), GithubProxy::default());
        assert_eq!(GithubProxy::parse(" https://ghfast.top ").unwrap().as_str(), "https://ghfast.top");
        assert_eq!(GithubProxy::parse("https://ghfast.top/").unwrap().as_str(), "https://ghfast.top");
        assert_eq!(GithubProxy::parse("https://mirror.example/gh/").unwrap().as_str(), "https://mirror.example/gh");
        for text in [
            "http://ghfast.top",
            "ghfast.top",
            "socks5://127.0.0.1:1080",
            "https://user:pass@ghfast.top",
            "https://token@ghfast.top",
            "https://ghfast.top/?a=1",
            "https://ghfast.top/#x",
            "https://",
            "file:///tmp",
        ] {
            assert!(GithubProxy::parse(text).is_err(), "{text}");
        }
        let reason = |text| GithubProxy::parse(text).unwrap_err();
        assert_eq!(reason("http://ghfast.top"), InvalidProxy::NotHttps);
        assert_eq!(reason("ghfast.top"), InvalidProxy::NotHttps);
        assert_eq!(reason("https://"), InvalidProxy::Malformed);
        assert_eq!(reason("https://token@ghfast.top"), InvalidProxy::CredentialsOrParameters);
        assert_eq!(reason("https://ghfast.top/#x"), InvalidProxy::CredentialsOrParameters);
    }

    #[test]
    fn proxied_urls_put_the_github_url_after_the_proxy() {
        let url = "https://github.com/fl0w1nd/MonoBox/releases/latest/download/latest.json";
        for proxy in ["https://ghfast.top", "https://ghfast.top/", "https://ghfast.top//"] {
            assert_eq!(GithubProxy::parse(proxy).unwrap().join(url), format!("https://ghfast.top/{url}"));
        }
        let joined = GithubProxy::parse("https://mirror.example/gh").unwrap().join(url);
        assert_eq!(joined, format!("https://mirror.example/gh/{url}"));
        assert_eq!(reqwest::Url::parse(&joined).unwrap().as_str(), joined, "the URL survives parsing unchanged");
    }

    #[test]
    fn tokens_never_show_in_debug_output() {
        let token = GithubToken::parse(" ghp_secret123 ").unwrap();
        assert_eq!(token.expose(), "ghp_secret123");
        let network = Network { token: token.clone(), ..Network::default() };
        for text in [format!("{token:?}"), format!("{network:?}"), format!("{:?}", token.authorization().unwrap())] {
            assert!(!text.contains("secret123"), "{text}");
        }
        assert_eq!(format!("{:?}", GithubToken::default()), "GithubToken(empty)");
        assert_eq!(GithubToken::default().authorization(), None);
        assert_eq!(token.authorization().unwrap().to_str().unwrap(), "Bearer ghp_secret123");
        for text in ["ghp secret", "ghp\u{7f}", "令牌", "a\nb"] {
            assert_eq!(GithubToken::parse(text), Err(InvalidToken), "{text:?}");
        }
        let error = serde_json::from_str::<GithubToken>(r#""ghp secret""#).unwrap_err();
        assert!(!error.to_string().contains("secret"), "{error}");
    }

    #[test]
    fn channels_serialize_as_their_names() {
        assert_eq!(serde_json::to_string(&Channel::Beta).unwrap(), r#""beta""#);
        assert_eq!(serde_json::from_str::<Channel>(r#""stable""#).unwrap(), Channel::Stable);
        assert!(serde_json::from_str::<Channel>(r#""nightly""#).is_err());
    }
}
