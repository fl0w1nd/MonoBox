use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, Instant};

use hyper_util::client::proxy::matcher::Matcher;
use minisign_verify::PublicKey;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::manifest::{self, Asset, Manifest};
use super::{Channel, GithubToken, Network, Version};
use crate::remote::{classify, system_proxy};
use crate::{Error, ErrorKind};

const GITHUB_ORIGIN: &str = "https://github.com";
const REPO: &str = "fl0w1nd/MonoBox";
/// The R2 mirror: `channels/<channel>/<manifest>` and `releases/v<version>/<asset>`, as the
/// release workflow uploads them.
const MIRROR: &str = "https://dl.zcsouls.com/monobox";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest wait for the next bytes of a response.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest a manifest and its signature take through one route.
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const MANIFEST_LIMIT: u64 = 1 << 20;
const SIGNATURE_LIMIT: u64 = 16 << 10;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
/// How long a manifest no newer than this app waits for the other source, which may have a
/// release the first one does not show yet.
const MIRROR_WAIT: Duration = Duration::from_secs(3);

pub fn github_repository_url() -> String {
    format!("{GITHUB_ORIGIN}/{REPO}")
}

/// Where the manifests are and which host is official GitHub, the only one sent the token
/// unless the user allows the accelerator to have it.
pub(super) struct Endpoints {
    origin: String,
    official_host: String,
    mirror: Option<String>,
    https_only: bool,
    system_proxy: Option<Matcher>,
    #[cfg(test)]
    root: Option<reqwest::Certificate>,
}

impl Endpoints {
    pub(super) fn official() -> Self {
        // Debug builds only: points the updater at local servers for end-to-end tests, with no
        // mirror unless MONOBOX_UPDATE_MIRROR names one.
        #[cfg(debug_assertions)]
        if let Some(origin) = std::env::var("MONOBOX_UPDATE_ORIGIN").ok().filter(|o| !o.is_empty()) {
            let url = reqwest::Url::parse(&origin).expect("MONOBOX_UPDATE_ORIGIN is a URL");
            let mirror = std::env::var("MONOBOX_UPDATE_MIRROR").ok().filter(|m| !m.is_empty());
            let mirror_url = mirror.as_deref().map(|m| reqwest::Url::parse(m).expect("MONOBOX_UPDATE_MIRROR is a URL"));
            return Self {
                official_host: url.host_str().expect("MONOBOX_UPDATE_ORIGIN has a host").to_owned(),
                https_only: url.scheme() == "https" && mirror_url.is_none_or(|m| m.scheme() == "https"),
                origin: origin.trim_end_matches('/').to_owned(),
                mirror: mirror.map(|m| m.trim_end_matches('/').to_owned()),
                system_proxy: None,
                #[cfg(test)]
                root: None,
            };
        }
        Self {
            origin: GITHUB_ORIGIN.into(),
            official_host: "github.com".into(),
            mirror: Some(MIRROR.into()),
            https_only: true,
            system_proxy: None,
            #[cfg(test)]
            root: None,
        }
    }

    #[cfg(test)]
    pub(super) fn test(origin: &str, root: reqwest::Certificate) -> Self {
        let host = reqwest::Url::parse(origin).unwrap().host_str().unwrap().to_owned();
        Self {
            origin: origin.to_owned(), official_host: host, mirror: None, https_only: true,
            system_proxy: Some(Matcher::builder().build()), root: Some(root),
        }
    }

    #[cfg(test)]
    pub(super) fn with_mirror(self, mirror: &str) -> Self {
        Self { mirror: Some(mirror.to_owned()), ..self }
    }

    pub(super) fn manifest_url(&self, channel: Channel) -> String {
        match channel {
            Channel::Stable => format!("{}/{REPO}/releases/latest/download/latest.json", self.origin),
            Channel::Beta => format!("{}/{REPO}/releases/download/channel-beta/beta.json", self.origin),
        }
    }

    fn mirror_manifest_url(&self, channel: Channel) -> Option<String> {
        let mirror = self.mirror.as_deref()?;
        Some(match channel {
            Channel::Stable => format!("{mirror}/channels/stable/latest.json"),
            Channel::Beta => format!("{mirror}/channels/beta/beta.json"),
        })
    }

    fn mirror_asset_url(&self, version: Version, name: &str) -> Option<String> {
        Some(format!("{}/releases/v{version}/{name}", self.mirror.as_deref()?))
    }

    fn is_official(&self, url: &str) -> bool {
        reqwest::Url::parse(url).is_ok_and(|url| url.host_str() == Some(&self.official_host))
    }
}

/// Where a manifest came from; a download tries that source's copy of the asset first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Github,
    Mirror,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Mirror => "mirror",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Via {
    Accelerator,
    CoreProxy(String),
    System(String),
    Direct,
}

/// One way to fetch a URL, tried in order until one succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Route {
    url: String,
    via: Via,
    token: bool,
}

impl Route {
    fn label(&self) -> &'static str {
        match self.via {
            Via::Accelerator => "accelerator",
            Via::CoreProxy(_) => "core proxy",
            Via::System(_) => "system proxy",
            Via::Direct => "direct",
        }
    }
}

fn routes(url: &str, network: &Network, endpoints: &Endpoints) -> Vec<Route> {
    let official = endpoints.is_official(url);
    let token = !network.token.is_empty();
    let mut routes = Vec::new();
    if official && !network.github_proxy.is_empty() {
        routes.push(Route { url: network.github_proxy.join(url), via: Via::Accelerator, token: token && network.token_to_proxy });
    }
    if let Some(proxy) = &network.core_proxy {
        routes.push(Route { url: url.to_owned(), via: Via::CoreProxy(proxy.clone()), token: token && official });
    }
    if let Some(proxy) = system_proxy(url, network.core_proxy.as_deref(), endpoints.system_proxy.as_ref()) {
        routes.push(Route { url: url.to_owned(), via: Via::System(proxy), token: token && official });
    }
    routes.push(Route { url: url.to_owned(), via: Via::Direct, token: token && official });
    routes
}

/// Redirects keep the default policy: reqwest drops `Authorization` when one leads to another
/// host or port, as GitHub's downloads do.
async fn client(endpoints: &Endpoints, via: &Via) -> Result<reqwest::Client, Error> {
    let proxy = match via {
        Via::CoreProxy(proxy) | Via::System(proxy) => Some(proxy.clone()),
        Via::Accelerator | Via::Direct => None,
    };
    let https_only = endpoints.https_only;
    #[cfg(test)]
    let root = endpoints.root.clone();
    let build = move || {
        let builder = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .https_only(https_only)
            .pool_max_idle_per_host(0)
            .user_agent(concat!("monobox/", env!("CARGO_PKG_VERSION")));
        #[cfg(test)]
        let builder = match root {
            Some(root) => builder.tls_built_in_root_certs(false).add_root_certificate(root),
            None => builder,
        };
        let builder = match proxy {
            Some(proxy) => builder.proxy(reqwest::Proxy::all(proxy).map_err(|e| Error::other(lifecycle::error::chain(&e)))?),
            None => builder,
        };
        builder.build().map_err(|e| Error::other(lifecycle::error::chain(&e)))
    };
    tokio::task::spawn_blocking(build).await?
}

/// Names the requested URL instead of reqwest's: after redirects that is the server's choice,
/// and a server that is sent the token can put it there.
fn transport(error: reqwest::Error, url: &str) -> Error {
    let host = reqwest::Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned));
    let error = error.without_url();
    let detail = format!("{url}: {}", lifecycle::error::chain(&error));
    classify(&error, host, detail)
}

async fn send(client: &reqwest::Client, url: &str, token: Option<&GithubToken>) -> Result<reqwest::Response, Error> {
    let mut request = client.get(url);
    if let Some(value) = token.and_then(GithubToken::authorization) {
        request = request.header(reqwest::header::AUTHORIZATION, value);
    }
    let response = request.send().await.map_err(|e| transport(e, url))?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::new(ErrorKind::ServerStatus(status.as_u16()), status.to_string()));
    }
    Ok(response)
}

async fn read_limited(mut response: reqwest::Response, url: &str, limit: u64) -> Result<Vec<u8>, Error> {
    let too_large = || Error::new(ErrorKind::ManifestInvalid, format!("{url} over {limit} bytes"));
    if response.content_length().is_some_and(|length| length > limit) {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| transport(e, url))? {
        if (body.len() + chunk.len()) as u64 > limit {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The channel's manifest from GitHub and, when there is one, the mirror at once.
pub(super) async fn check(
    endpoints: &Endpoints,
    keys: &[PublicKey],
    channel: Channel,
    network: &Network,
    current: Version,
) -> Result<(Manifest, Source), Error> {
    if keys.is_empty() {
        return Err(ErrorKind::NoTrustedKeys.into());
    }
    let github = fetch_manifest(endpoints, keys, channel, network, Source::Github, endpoints.manifest_url(channel));
    let Some(url) = endpoints.mirror_manifest_url(channel) else {
        return github.await.map(|manifest| (manifest, Source::Github));
    };
    let mirror = fetch_manifest(endpoints, keys, channel, network, Source::Mirror, url);
    race(Box::pin(github), Box::pin(mirror), current, MIRROR_WAIT).await
}

type Fetching<'a> = Pin<Box<dyn Future<Output = Result<Manifest, Error>> + Send + 'a>>;

/// The first manifest newer than `current` wins. One that is not waits up to `window` for the
/// other source and gives way to a newer manifest from it. When both fail, GitHub's error.
async fn race(mut github: Fetching<'_>, mut mirror: Fetching<'_>, current: Version, window: Duration) -> Result<(Manifest, Source), Error> {
    let (first, source, other, other_source) = tokio::select! {
        biased;
        result = &mut github => (result, Source::Github, mirror, Source::Mirror),
        result = &mut mirror => (result, Source::Mirror, github, Source::Github),
    };
    match first {
        Ok(manifest) if manifest.version > current => Ok((manifest, source)),
        Ok(manifest) => match tokio::time::timeout(window, other).await {
            Ok(Ok(newer)) if newer.version > manifest.version => Ok((newer, other_source)),
            _ => Ok((manifest, source)),
        },
        Err(error) => match other.await {
            Ok(manifest) => Ok((manifest, other_source)),
            Err(other_error) => Err(if source == Source::Github { error } else { other_error }),
        },
    }
}

async fn fetch_manifest(endpoints: &Endpoints, keys: &[PublicKey], channel: Channel, network: &Network, source: Source, url: String) -> Result<Manifest, Error> {
    let mut failure = None;
    for route in routes(&url, network, endpoints) {
        let attempt = async {
            let client = client(endpoints, &route.via).await?;
            let token = route.token.then_some(&network.token);
            let bytes = read_limited(send(&client, &route.url, token).await?, &route.url, MANIFEST_LIMIT).await?;
            let signature_url = format!("{}.minisig", route.url);
            let signature = read_limited(send(&client, &signature_url, token).await?, &signature_url, SIGNATURE_LIMIT).await?;
            let signature = String::from_utf8(signature).map_err(|_| Error::new(ErrorKind::SignatureInvalid, "not UTF-8"))?;
            manifest::verify(&bytes, &signature, channel, keys)
        };
        let error = match tokio::time::timeout(CHECK_TIMEOUT, attempt).await {
            Ok(Ok(manifest)) => return Ok(manifest),
            Ok(Err(error)) => error,
            Err(_) => Error::new(ErrorKind::DownloadTimeout, format!("no manifest within {} s", CHECK_TIMEOUT.as_secs())),
        };
        tracing::info!(source = source.label(), route = route.label(), %error, "update check failed");
        failure = Some(error);
    }
    Err(failure.expect("the direct route is always tried"))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub downloaded: u64,
    pub total: u64,
    /// Bytes per second over the last interval.
    pub rate: u64,
}

/// Tries `source`'s copy of the asset first, then the other source's.
pub(super) async fn download(
    endpoints: &Endpoints,
    asset: &Asset,
    version: Version,
    source: Source,
    network: &Network,
    dir: &Path,
    progress: &watch::Sender<Progress>,
) -> Result<PathBuf, Error> {
    let name = manifest::file_name(&asset.url).ok_or_else(|| Error::new(ErrorKind::ManifestInvalid, asset.url.clone()))?;
    std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, &e))?;
    let target = dir.join(&name);
    // Its own name: a download cancelled a moment ago may still be removing its partial file.
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|e| Error::other(e.to_string()))?;
    let part = dir.join(format!("{name}.{}.part", suffix.iter().map(|b| format!("{b:02x}")).collect::<String>()));
    let mut urls = vec![(Source::Github, asset.url.clone())];
    if let Some(url) = endpoints.mirror_asset_url(version, &name) {
        let at = if source == Source::Mirror { 0 } else { 1 };
        urls.insert(at, (Source::Mirror, url));
    }
    let mut failure = None;
    for (source, url) in urls {
        for route in routes(&url, network, endpoints) {
            match fetch(endpoints, &route, network, asset, &part, &target, progress).await {
                Ok(()) => return Ok(target),
                Err(error) => {
                    tracing::info!(source = source.label(), route = route.label(), %error, "update download failed");
                    failure = Some(error);
                }
            }
        }
    }
    Err(failure.expect("the direct route is always tried"))
}

struct Partial<'a> {
    path: &'a Path,
    keep: bool,
}

impl Drop for Partial<'_> {
    fn drop(&mut self) {
        if !self.keep && let Err(error) = std::fs::remove_file(self.path) && error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(path = %self.path.display(), %error, "removing a partial download failed");
        }
    }
}

async fn fetch(
    endpoints: &Endpoints,
    route: &Route,
    network: &Network,
    asset: &Asset,
    part: &Path,
    target: &Path,
    progress: &watch::Sender<Progress>,
) -> Result<(), Error> {
    let mismatch = |detail: String| Error::new(ErrorKind::ChecksumMismatch, detail);
    let client = client(endpoints, &route.via).await?;
    let mut response = send(&client, &route.url, route.token.then_some(&network.token)).await?;
    if let Some(length) = response.content_length().filter(|length| *length != asset.size) {
        return Err(mismatch(format!("{length} bytes, expected {}", asset.size)));
    }
    // Declared before the file, so the file is closed before it is removed.
    let mut partial = Partial { path: part, keep: false };
    let mut file = std::fs::File::create(part).map_err(|e| Error::io(part, &e))?;
    let mut hasher = Sha256::new();
    let (mut done, mut mark, mut mark_bytes, mut rate) = (0u64, Instant::now(), 0u64, 0u64);
    progress.send_replace(Progress { downloaded: 0, total: asset.size, rate: 0 });
    while let Some(chunk) = response.chunk().await.map_err(|e| transport(e, &route.url))? {
        done += chunk.len() as u64;
        if done > asset.size {
            return Err(mismatch(format!("over {} bytes", asset.size)));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).map_err(|e| Error::io(part, &e))?;
        let elapsed = mark.elapsed();
        if elapsed >= PROGRESS_INTERVAL {
            rate = ((done - mark_bytes) as f64 / elapsed.as_secs_f64()) as u64;
            (mark, mark_bytes) = (Instant::now(), done);
            progress.send_replace(Progress { downloaded: done, total: asset.size, rate });
        }
    }
    progress.send_replace(Progress { downloaded: done, total: asset.size, rate });
    file.sync_all().map_err(|e| Error::io(part, &e))?;
    drop(file);
    if done != asset.size {
        return Err(mismatch(format!("{done} bytes, expected {}", asset.size)));
    }
    let sha256: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if sha256 != asset.sha256 {
        return Err(mismatch(format!("SHA-256 {sha256}, expected {}", asset.sha256)));
    }
    std::fs::rename(part, target).map_err(|e| Error::io(target, &e))?;
    partial.keep = true;
    Ok(())
}

#[cfg(test)]
#[path = "net_tests.rs"]
mod tests;
