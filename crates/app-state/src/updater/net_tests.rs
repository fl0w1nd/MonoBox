use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio_rustls::rustls;

use super::*;
use crate::updater::manifest::tests::{Signer, signed};
use crate::updater::{GithubProxy, Updater};

const CA: &str = include_str!("testdata/ca.pem");
const CERT: &str = include_str!("testdata/server.pem");
const KEY: &str = include_str!("testdata/server.key");
const STABLE: &str = "/fl0w1nd/MonoBox/releases/latest/download/latest.json";
const TOKEN: &str = "ghp_test0123";
const MIRROR_STABLE: &str = "/monobox/channels/stable/latest.json";
const MIRROR_ASSET: &str = "/monobox/releases/v1.2.0/MonoBox-1.2.0-windows-x86_64.zip";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    path: String,
    authorization: Option<String>,
}

#[derive(Clone)]
enum Reply {
    Ok(Vec<u8>),
    Status(u16),
    Redirect(String),
    /// A body without `Content-Length`, ended by closing the connection.
    Unsized(Vec<u8>),
    /// Announces `len` bytes, sends `sent` and then holds the connection open.
    Stall { len: u64, sent: Vec<u8> },
}

struct Server {
    origin: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn authorizations(&self) -> Vec<Option<String>> {
        self.seen().into_iter().map(|seen| seen.authorization).collect()
    }
}

fn root() -> reqwest::Certificate {
    reqwest::Certificate::from_pem(CA.as_bytes()).unwrap()
}

fn acceptor() -> tokio_rustls::TlsAcceptor {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs = vec![CertificateDer::from_pem_slice(CERT.as_bytes()).unwrap()];
    let key = PrivateKeyDer::from_pem_slice(KEY.as_bytes()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .unwrap();
    tokio_rustls::TlsAcceptor::from(Arc::new(config))
}

/// An HTTPS server at `https://<host>:<port>`; `host` is `127.0.0.1` or `localhost`, which
/// reqwest treats as different hosts.
async fn serve(host: &str, reply: impl Fn(&str) -> Reply + Send + Sync + 'static) -> Server {
    serve_async(host, move |path| std::future::ready(reply(path))).await
}

async fn serve_async<Fut>(host: &str, reply: impl Fn(&str) -> Fut + Send + Sync + 'static) -> Server
where
    Fut: Future<Output = Reply> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("https://{host}:{}", listener.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let reply = Arc::new(reply);
    let (acceptor, recorded) = (acceptor(), Arc::clone(&seen));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let (acceptor, reply, seen) = (acceptor.clone(), Arc::clone(&reply), Arc::clone(&recorded));
            tokio::spawn(async move {
                if let Ok(mut stream) = acceptor.accept(stream).await {
                    respond(&mut stream, &*reply, &seen).await;
                }
            });
        }
    });
    Server { origin, seen }
}

async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> Option<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await.ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
    }
    String::from_utf8(head).ok()
}

async fn respond<S, Fut>(stream: &mut S, reply: impl FnOnce(&str) -> Fut, seen: &Mutex<Vec<Seen>>)
where
    S: AsyncRead + AsyncWrite + Unpin,
    Fut: Future<Output = Reply>,
{
    let Some(head) = read_head(stream).await else { return };
    let mut lines = head.lines();
    let path = lines.next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or_default().to_owned();
    let authorization = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("authorization").then(|| value.trim().to_owned())
    });
    seen.lock().unwrap().push(Seen { path: path.clone(), authorization });
    let (head, body) = match reply(&path).await {
        Reply::Ok(body) => (format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()), body),
        Reply::Status(code) => (format!("HTTP/1.1 {code} Status\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"), Vec::new()),
        Reply::Redirect(location) => (format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"), Vec::new()),
        Reply::Unsized(body) => ("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_owned(), body),
        Reply::Stall { len, sent } => {
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&sent).await;
            let _ = stream.flush().await;
            tokio::time::sleep(Duration::from_secs(3600)).await;
            return;
        }
    };
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&body).await;
    let _ = stream.shutdown().await;
}

/// A plain HTTP proxy that tunnels `CONNECT` requests, like the core's mixed inbound.
async fn connect_proxy(forward: bool) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let targets = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&targets);
    tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else { return };
            let targets = Arc::clone(&recorded);
            tokio::spawn(async move {
                let Some(head) = read_head(&mut client).await else { return };
                let Some(target) = head.strip_prefix("CONNECT ").and_then(|rest| rest.split_whitespace().next()) else { return };
                targets.lock().unwrap().push(target.to_owned());
                if !forward {
                    let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n").await;
                    return;
                }
                let Ok(mut upstream) = TcpStream::connect(target).await else { return };
                let _ = client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    (url, targets)
}

/// A proxy address with nothing listening.
async fn dead_proxy() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())
}

/// The files of a release: the stable manifest and its signature, and one asset.
#[derive(Clone)]
struct Release {
    manifest: Vec<u8>,
    signature: Vec<u8>,
    asset: Vec<u8>,
}

impl Release {
    fn new(signer: &Signer) -> Self {
        let (manifest, signature) = signed(signer, "1.2.0", "stable");
        Self { manifest, signature: signature.into_bytes(), asset: b"installer bytes".to_vec() }
    }

    /// Serves the release at its GitHub paths, also behind an accelerator prefix
    /// `/https://<host>:<port>`.
    fn reply(&self, path: &str) -> Reply {
        let path = match path.strip_prefix("/https://") {
            Some(proxied) => &proxied[proxied.find('/').unwrap_or(proxied.len())..],
            None => path,
        };
        match path {
            STABLE => Reply::Ok(self.manifest.clone()),
            p if p == format!("{STABLE}.minisig") => Reply::Ok(self.signature.clone()),
            "/asset/MonoBox-1.2.0-windows-x86_64.zip" => Reply::Ok(self.asset.clone()),
            _ => Reply::Status(404),
        }
    }

    /// Serves the release at the mirror's paths under `/monobox`.
    fn mirror_reply(&self, path: &str) -> Reply {
        match path {
            MIRROR_STABLE => Reply::Ok(self.manifest.clone()),
            p if p == format!("{MIRROR_STABLE}.minisig") => Reply::Ok(self.signature.clone()),
            MIRROR_ASSET => Reply::Ok(self.asset.clone()),
            _ => Reply::Status(404),
        }
    }

    fn asset(&self, origin: &str) -> Asset {
        Asset {
            url: format!("{origin}/asset/MonoBox-1.2.0-windows-x86_64.zip"),
            sha256: sha256(&self.asset),
            size: self.asset.len() as u64,
            format: "zip".into(),
        }
    }
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

async fn official(release: &Release) -> Server {
    let release = release.clone();
    serve("127.0.0.1", move |path| release.reply(path)).await
}

/// An accelerator on another host that mirrors `release`.
async fn accelerator(release: &Release) -> Server {
    let release = release.clone();
    serve("localhost", move |path| release.reply(path)).await
}

/// A mirror on another host than `official`, so it is never taken for GitHub.
async fn mirror(release: &Release) -> Server {
    let release = release.clone();
    serve("localhost", move |path| release.mirror_reply(path)).await
}

fn mirrored_updater(official: &Server, mirror: &Server, keys: Vec<PublicKey>) -> Updater {
    let endpoints = Endpoints::test(&official.origin, root()).with_mirror(&format!("{}/monobox", mirror.origin));
    Updater::with(&Handle::current(), endpoints, keys)
}

fn updater(official: &Server, keys: Vec<PublicKey>) -> Updater {
    Updater::with(&Handle::current(), Endpoints::test(&official.origin, root()), keys)
}

fn network(accelerator: Option<&Server>, token: &str, token_to_proxy: bool, core_proxy: Option<String>) -> Network {
    Network {
        github_proxy: accelerator.map_or_else(GithubProxy::default, |server| GithubProxy::parse(&server.origin).unwrap()),
        token: GithubToken::parse(token).unwrap(),
        token_to_proxy,
        core_proxy,
    }
}

/// The version of `Release`.
fn version() -> Version {
    "1.2.0".parse().unwrap()
}

fn bearer() -> Option<String> {
    Some(format!("Bearer {TOKEN}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_built_in_keys_nothing_is_requested() {
    let signer = Signer::new();
    let official = official(&Release::new(&signer)).await;
    let error = updater(&official, Vec::new()).check(Channel::Stable, network(None, TOKEN, false, None)).await.unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::NoTrustedKeys);
    assert_eq!(official.seen(), []);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_check_returns_the_signed_manifest() {
    let signer = Signer::new();
    let official = official(&Release::new(&signer)).await;
    let (manifest, source) = updater(&official, vec![signer.public()]).check(Channel::Stable, Network::default()).await.unwrap();
    assert_eq!((manifest.version.to_string(), source), ("1.2.0".to_owned(), Source::Github));
    let paths: Vec<String> = official.seen().into_iter().map(|seen| seen.path).collect();
    assert_eq!(paths, [STABLE.to_owned(), format!("{STABLE}.minisig")]);
}

#[test]
fn routes_go_through_the_accelerator_then_the_core_proxy_then_directly() {
    let endpoints = Endpoints::test("https://github.com", root());
    let url = endpoints.manifest_url(Channel::Beta);
    assert_eq!(url, "https://github.com/fl0w1nd/MonoBox/releases/download/channel-beta/beta.json");
    let core = Some("http://127.0.0.1:7890".to_owned());
    let accelerator = GithubProxy::parse("https://ghfast.top").unwrap();
    let with = |token: &str, token_to_proxy, core_proxy: Option<String>| Network {
        github_proxy: accelerator.clone(),
        token: GithubToken::parse(token).unwrap(),
        token_to_proxy,
        core_proxy,
    };
    let route = |url: &str, via, token| Route { url: url.to_owned(), via, token };
    let proxied = format!("https://ghfast.top/{url}");
    assert_eq!(
        routes(&url, &with(TOKEN, false, core.clone()), &endpoints),
        [
            route(&proxied, Via::Accelerator, false),
            route(&url, Via::CoreProxy("http://127.0.0.1:7890".into()), true),
            route(&url, Via::Direct, true),
        ]
    );
    assert_eq!(routes(&url, &with(TOKEN, true, None), &endpoints), [route(&proxied, Via::Accelerator, true), route(&url, Via::Direct, true)]);
    assert_eq!(routes(&url, &with("", true, None), &endpoints), [route(&proxied, Via::Accelerator, false), route(&url, Via::Direct, false)]);
    let plain = Network { token: GithubToken::parse(TOKEN).unwrap(), ..Network::default() };
    assert_eq!(routes(&url, &plain, &endpoints), [route(&url, Via::Direct, true)]);
    // A URL off GitHub gets neither the accelerator nor the token.
    let other = "https://objects.example/file.zip";
    assert_eq!(routes(other, &with(TOKEN, true, core), &endpoints)[1..], [route(other, Via::Direct, false)]);
    assert_eq!(routes(other, &with(TOKEN, true, None), &endpoints), [route(other, Via::Direct, false)]);
}

#[test]
fn the_system_proxy_goes_before_direct_unless_it_matches_the_core() {
    let mut endpoints = Endpoints::test("https://github.com", root()).with_mirror(MIRROR);
    let github = endpoints.manifest_url(Channel::Stable);
    let mirror = endpoints.mirror_manifest_url(Channel::Stable).unwrap();
    let core = "http://127.0.0.1:7890";
    let network = Network {
        github_proxy: GithubProxy::parse("https://accelerator.example").unwrap(),
        token: GithubToken::parse(TOKEN).unwrap(),
        core_proxy: Some(core.to_owned()),
        ..Network::default()
    };
    for same in ["http://127.0.0.1:7890/", "http://localhost:7890", "http://[::1]:7890", "socks5://LOCALHOST:7890"] {
        endpoints.system_proxy = Some(Matcher::builder().all(same).build());
        let vias: Vec<_> = routes(&github, &network, &endpoints).into_iter().map(|route| route.via).collect();
        assert_eq!(vias, [Via::Accelerator, Via::CoreProxy(core.into()), Via::Direct], "{same}");
    }

    endpoints.system_proxy = Some(Matcher::builder().all("socks5h://user:pass@[::1]:7891").build());
    let expected = |token| [(Via::CoreProxy(core.into()), token), (Via::System("socks5h://[::1]:7891".into()), token), (Via::Direct, token)];
    let route_types = |url| routes(url, &network, &endpoints).into_iter().map(|route| (route.via, route.token)).collect::<Vec<_>>();
    let github_routes = route_types(&github);
    assert_eq!(github_routes[0], (Via::Accelerator, false));
    assert_eq!(github_routes[1..], expected(true));
    assert_eq!(route_types(&mirror), expected(false));
    assert_eq!(route_types("https://objects.example/file.zip"), expected(false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_token_reaches_the_accelerator_only_when_allowed() {
    let signer = Signer::new();
    let release = Release::new(&signer);
    for (token_to_proxy, expected) in [(false, None), (true, bearer())] {
        let (official, accelerator) = (official(&release).await, accelerator(&release).await);
        let updater = updater(&official, vec![signer.public()]);
        updater.check(Channel::Stable, network(Some(&accelerator), TOKEN, token_to_proxy, None)).await.unwrap();
        assert_eq!(accelerator.authorizations(), [expected.clone(), expected.clone()], "token_to_proxy {token_to_proxy}");
        assert_eq!(official.seen(), [], "the accelerator answered");
        // Downloads follow the same rule.
        let dir = tempfile::tempdir().unwrap();
        let (progress, _) = watch::channel(Progress::default());
        let asset = release.asset(&official.origin);
        updater.download(asset, version(), Source::Github, network(Some(&accelerator), TOKEN, token_to_proxy, None), dir.path().to_owned(), progress).await.unwrap();
        assert_eq!(accelerator.authorizations().last(), Some(&expected));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn official_github_gets_the_token_after_the_accelerator_fails() {
    let signer = Signer::new();
    let official = official(&Release::new(&signer)).await;
    let failing = serve("localhost", |_| Reply::Status(502)).await;
    let updater = updater(&official, vec![signer.public()]);
    updater.check(Channel::Stable, network(Some(&failing), TOKEN, false, None)).await.unwrap();
    assert_eq!(failing.authorizations(), [None]);
    assert_eq!(official.authorizations(), [bearer(), bearer()]);

    let (official2, failing2) = (self::official(&Release::new(&signer)).await, serve("localhost", |_| Reply::Status(502)).await);
    self::updater(&official2, vec![signer.public()]).check(Channel::Stable, network(Some(&failing2), "", true, None)).await.unwrap();
    assert_eq!((failing2.authorizations(), official2.authorizations()), (vec![None], vec![None, None]), "no token, none sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_core_proxy_comes_before_a_direct_connection() {
    let signer = Signer::new();
    let release = Release::new(&signer);
    let official = official(&release).await;
    let host = official.origin.trim_start_matches("https://").to_owned();
    let (proxy, targets) = connect_proxy(true).await;
    let failing = serve("localhost", |_| Reply::Status(503)).await;
    let updater = updater(&official, vec![signer.public()]);
    updater.check(Channel::Stable, network(Some(&failing), TOKEN, false, Some(proxy))).await.unwrap();
    assert_eq!(failing.seen().len(), 1);
    assert_eq!(*targets.lock().unwrap(), [host.clone(), host.clone()], "both requests went through the proxy");
    assert_eq!(official.authorizations(), [bearer(), bearer()], "the tunnel carries the token to GitHub");

    // A core proxy that does not answer falls back to a direct connection.
    let official = self::official(&release).await;
    let updater = self::updater(&official, vec![signer.public()]);
    updater.check(Channel::Stable, network(None, TOKEN, false, Some(dead_proxy().await))).await.unwrap();
    assert_eq!(official.authorizations(), [bearer(), bearer()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_system_proxy_tunnels_after_the_core_fails_and_sends_the_token_only_to_github() {
    let signer = Signer::new();
    let release = Release::new(&signer);
    let (official, mirror) = (official(&release).await, mirror(&release).await);
    let (proxy, targets) = connect_proxy(true).await;
    let mut endpoints = Endpoints::test(&official.origin, root());
    endpoints.system_proxy = Some(Matcher::builder().all(&proxy).build());
    let network = network(None, TOKEN, false, Some(dead_proxy().await));
    let updater = Updater::with(&Handle::current(), endpoints, vec![signer.public()]);
    updater.check(Channel::Stable, network.clone()).await.unwrap();
    let github_target = official.origin.trim_start_matches("https://");
    assert_eq!(*targets.lock().unwrap(), [github_target, github_target]);
    assert_eq!(official.authorizations(), [bearer(), bearer()]);

    let mut endpoints = Endpoints::test(&official.origin, root()).with_mirror(&format!("{}/monobox", mirror.origin));
    endpoints.system_proxy = Some(Matcher::builder().all(proxy).build());
    let updater = Updater::with(&Handle::current(), endpoints, vec![signer.public()]);
    let dir = tempfile::tempdir().unwrap();
    let (progress, _) = watch::channel(Progress::default());
    updater.download(release.asset(&official.origin), version(), Source::Mirror, network, dir.path().to_owned(), progress).await.unwrap();
    assert_eq!(targets.lock().unwrap()[2..], [mirror.origin.trim_start_matches("https://")]);
    assert_eq!(mirror.authorizations(), [None]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_system_proxy_falls_back_to_direct() {
    let signer = Signer::new();
    let official = official(&Release::new(&signer)).await;
    let (proxy, targets) = connect_proxy(false).await;
    let mut endpoints = Endpoints::test(&official.origin, root());
    endpoints.system_proxy = Some(Matcher::builder().all(proxy).build());
    let updater = Updater::with(&Handle::current(), endpoints, vec![signer.public()]);
    updater.check(Channel::Stable, network(None, TOKEN, false, Some(dead_proxy().await))).await.unwrap();
    assert_eq!(*targets.lock().unwrap(), [official.origin.trim_start_matches("https://")]);
    assert_eq!(official.authorizations(), [bearer(), bearer()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirects_to_another_host_or_port_drop_the_token() {
    let signer = Signer::new();
    let release = Release::new(&signer);
    let other_host = accelerator(&release).await;
    let other_port = official(&release).await;
    let (to_host, to_port) = (other_host.origin.clone(), other_port.origin.clone());
    let official = serve("127.0.0.1", move |path| match path {
        STABLE => Reply::Redirect(format!("{to_host}{STABLE}")),
        p if p == format!("{STABLE}.minisig") => Reply::Redirect(format!("{to_port}{STABLE}.minisig")),
        "/asset/MonoBox-1.2.0-windows-x86_64.zip" => Reply::Redirect("/same-origin/MonoBox-1.2.0-windows-x86_64.zip".into()),
        "/same-origin/MonoBox-1.2.0-windows-x86_64.zip" => Reply::Redirect(format!("{to_host}/asset/MonoBox-1.2.0-windows-x86_64.zip")),
        _ => Reply::Status(404),
    })
    .await;
    let updater = updater(&official, vec![signer.public()]);
    updater.check(Channel::Stable, network(None, TOKEN, false, None)).await.unwrap();
    assert_eq!(official.authorizations(), [bearer(), bearer()]);
    assert_eq!((other_host.authorizations(), other_port.authorizations()), (vec![None], vec![None]));

    let dir = tempfile::tempdir().unwrap();
    let (progress, _) = watch::channel(Progress::default());
    let file = updater.download(release.asset(&official.origin), version(), Source::Github, network(None, TOKEN, false, None), dir.path().to_owned(), progress).await.unwrap();
    assert_eq!(std::fs::read(file).unwrap(), release.asset);
    // The redirect within the same origin keeps the token; the one to another host does not.
    assert_eq!(official.authorizations()[2..], [bearer(), bearer()]);
    assert_eq!(other_host.authorizations().last(), Some(&None));

    // An accelerator allowed the token does not pass it on through a redirect either.
    let target = official.origin.clone();
    let redirecting = serve("localhost", move |path| Reply::Redirect(format!("{target}/elsewhere{path}"))).await;
    // The redirect target does not have the manifest, so the check falls back to GitHub.
    updater.check(Channel::Stable, network(Some(&redirecting), TOKEN, true, None)).await.unwrap();
    assert_eq!(redirecting.authorizations(), [bearer()]);
    let elsewhere: Vec<Seen> = official.seen().into_iter().filter(|seen| seen.path.starts_with("/elsewhere")).collect();
    assert_eq!(elsewhere.len(), 1);
    assert_eq!(elsewhere[0].authorization, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tampered_mirror_falls_back_to_github() {
    let signer = Signer::new();
    let release = Release::new(&signer);
    let mut tampered = release.clone();
    tampered.manifest = String::from_utf8(release.manifest.clone()).unwrap().replace("1.2.0", "9.9.9").into_bytes();
    let (official, accelerator) = (official(&release).await, accelerator(&tampered).await);
    let (manifest, _) = updater(&official, vec![signer.public()]).check(Channel::Stable, network(Some(&accelerator), "", false, None)).await.unwrap();
    assert_eq!(manifest.version.to_string(), "1.2.0");
    assert_eq!(official.seen().len(), 2);

    // When every route fails, the direct route's error is reported.
    let other = Signer::new();
    let error = updater(&official, vec![other.public()]).check(Channel::Stable, network(Some(&accelerator), "", false, None)).await.unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::SignatureInvalid);
    let missing = serve("127.0.0.1", |_| Reply::Status(404)).await;
    let error = updater(&missing, vec![signer.public()]).check(Channel::Stable, network(Some(&accelerator), "", false, None)).await.unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::ServerStatus(404));
    let error = updater(&official, vec![signer.public()]).check(Channel::Beta, Network::default()).await.unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::ServerStatus(404), "the beta manifest is elsewhere");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_is_kept_only_when_its_size_and_hash_match() {
    let signer = Signer::new();
    let release = Release::new(&signer);
    let official = official(&release).await;
    let updater = updater(&official, vec![signer.public()]);
    let asset = release.asset(&official.origin);
    let dir = tempfile::tempdir().unwrap();
    let (progress, watched) = watch::channel(Progress::default());
    let file = updater.download(asset.clone(), version(), Source::Github, Network::default(), dir.path().to_owned(), progress).await.unwrap();
    assert_eq!(file, dir.path().join("MonoBox-1.2.0-windows-x86_64.zip"));
    assert_eq!(std::fs::read(&file).unwrap(), release.asset);
    assert_eq!(*watched.borrow(), Progress { downloaded: asset.size, total: asset.size, rate: 0 });
    std::fs::remove_file(&file).unwrap();

    let same_length = b"installer bytez".to_vec();
    let longer = b"installer bytes and more".to_vec();
    for (case, reply) in [
        ("other bytes", Reply::Ok(same_length.clone())),
        ("other length", Reply::Ok(longer.clone())),
        ("longer without a length", Reply::Unsized(longer.clone())),
        ("shorter without a length", Reply::Unsized(b"installer".to_vec())),
    ] {
        let bad = serve("127.0.0.1", move |_| reply.clone()).await;
        let mut wrong = asset.clone();
        wrong.url = format!("{}/asset/MonoBox-1.2.0-windows-x86_64.zip", bad.origin);
        let (progress, _) = watch::channel(Progress::default());
        let error = self::updater(&bad, vec![]).download(wrong, version(), Source::Github, Network::default(), dir.path().to_owned(), progress).await.unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::ChecksumMismatch, "{case}: {error}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "{case}: nothing is left");
    }

    // A mirror with other bytes is passed over for GitHub.
    let mut bad_mirror = release.clone();
    bad_mirror.asset = same_length;
    let accelerator = accelerator(&bad_mirror).await;
    let (progress, _) = watch::channel(Progress::default());
    let file = updater.download(asset, version(), Source::Github, network(Some(&accelerator), "", false, None), dir.path().to_owned(), progress).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), release.asset);
    assert_eq!(accelerator.seen().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_download_removes_its_own_partial_file_only() {
    let stalling = serve("127.0.0.1", |_| Reply::Stall { len: 1 << 20, sent: vec![7; 4096] }).await;
    let updater = updater(&stalling, vec![]);
    let asset = Asset {
        url: format!("{}/asset/MonoBox-1.2.0-windows-x86_64.zip", stalling.origin),
        sha256: "0".repeat(64),
        size: 1 << 20,
        format: "zip".into(),
    };
    let dir = tempfile::tempdir().unwrap();
    let start = || tokio::spawn(updater.download(asset.clone(), version(), Source::Github, Network::default(), dir.path().to_owned(), watch::channel(Progress::default()).0));
    // Two downloads of the same asset, as when one is retried right after a cancel.
    let first = start();
    let kept = written_files(dir.path(), 1, "bytes reach the first partial file").await;
    let second = start();
    written_files(dir.path(), 2, "each download writes its own partial file").await;
    first.abort();
    let left = written_files(dir.path(), 1, "the cancelled download removes its partial file").await;
    assert_ne!(left, kept, "the other download's file stays");
    second.abort();
    written_files(dir.path(), 0, "no partial file is left").await;
}

/// Waits until `dir` holds exactly `count` files, all with bytes in them.
async fn written_files(dir: &Path, count: usize, what: &str) -> Vec<PathBuf> {
    // Windows lists the size an open file had when the listing was last updated, so each file is asked.
    let files = || -> Vec<(PathBuf, u64)> {
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).map(|path| (path.clone(), std::fs::metadata(&path).map_or(0, |m| m.len()))).collect()
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let files = files();
            if files.len() == count && files.iter().all(|(_, len)| *len > 0) {
                return files.into_iter().map(|(path, _)| path).collect();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: {:?}", files()))
}

/// An origin with nothing listening.
async fn dead_origin() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    format!("https://127.0.0.1:{}", listener.local_addr().unwrap().port())
}

fn assert_no_token(error: &Error) {
    for text in [error.to_string(), error.text()] {
        assert!(!text.contains(TOKEN), "{text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn errors_do_not_repeat_a_token_a_server_put_in_a_redirect() {
    let signer = Signer::new();
    let dead = dead_origin().await;
    let release = Release::new(&signer);
    let official = serve("127.0.0.1", move |path| match path {
        STABLE => Reply::Redirect(format!("{dead}/gone?t={TOKEN}")),
        p if p.starts_with("/asset/") => Reply::Redirect(format!("/big?t={TOKEN}")),
        p if p.starts_with("/big") => Reply::Ok(vec![b'x'; (MANIFEST_LIMIT + 1) as usize]),
        p => release.reply(p),
    })
    .await;
    let updater = updater(&official, vec![signer.public()]);
    let error = updater.check(Channel::Stable, network(None, TOKEN, false, None)).await.unwrap_err();
    assert_no_token(&error);

    let mut big = Release::new(&signer).asset(&official.origin);
    big.size = MANIFEST_LIMIT + 1;
    big.sha256 = sha256(&vec![b'y'; big.size as usize]);
    let dir = tempfile::tempdir().unwrap();
    let (progress, _) = watch::channel(Progress::default());
    let error = updater.download(big, version(), Source::Github, network(None, TOKEN, false, None), dir.path().to_owned(), progress).await.unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::ChecksumMismatch);
    assert_no_token(&error);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oversized_manifest_behind_a_redirect_is_reported_without_the_token() {
    let signer = Signer::new();
    let official = serve("127.0.0.1", move |path| match path {
        STABLE => Reply::Redirect(format!("/big?t={TOKEN}")),
        _ => Reply::Ok(vec![b'x'; (MANIFEST_LIMIT + 1) as usize]),
    })
    .await;
    let error = updater(&official, vec![signer.public()]).check(Channel::Stable, network(None, TOKEN, false, None)).await.unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::ManifestInvalid);
    assert_no_token(&error);
}

fn released(version: &str) -> Manifest {
    Manifest {
        version: version.parse().unwrap(),
        channel: Channel::Beta,
        pub_date: String::new(),
        release_url: String::new(),
        notes: String::new(),
        core_version: String::new(),
        assets: Default::default(),
    }
}

/// A source that answers after `ms` milliseconds.
fn after(ms: u64, result: Result<Manifest, Error>) -> Fetching<'static> {
    Box::pin(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        result
    })
}

fn found(version: &str) -> Result<Manifest, Error> {
    Ok(released(version))
}

fn failed(kind: ErrorKind) -> Result<Manifest, Error> {
    Err(kind.into())
}

/// The race between `github` and `mirror` for an app at 1.0.0: what wins and how long it took.
async fn race_of(github: Fetching<'static>, mirror: Fetching<'static>) -> (Result<(String, Source), ErrorKind>, Duration) {
    let start = tokio::time::Instant::now();
    let result = race(github, mirror, "1.0.0".parse().unwrap(), MIRROR_WAIT).await;
    (result.map(|(manifest, source)| (manifest.version.to_string(), source)).map_err(|e| e.kind().clone()), start.elapsed())
}

fn won(version: &str, source: Source) -> Result<(String, Source), ErrorKind> {
    Ok((version.to_owned(), source))
}

#[tokio::test(start_paused = true)]
async fn a_newer_release_wins_at_once_and_an_older_one_waits_briefly_for_the_other_source() {
    let never = || -> Fetching<'static> { Box::pin(std::future::pending()) };
    let ms = Duration::from_millis;
    // A newer release does not wait for the other source.
    assert_eq!(race_of(after(10, found("1.1.0")), never()).await, (won("1.1.0", Source::Github), ms(10)));
    assert_eq!(race_of(never(), after(10, found("1.1.0"))).await, (won("1.1.0", Source::Mirror), ms(10)));
    // No newer release: the other source gets the window and wins only with a higher version.
    assert_eq!(race_of(after(1000, found("1.1.0")), after(10, found("1.0.0"))).await, (won("1.1.0", Source::Github), ms(1000)));
    assert_eq!(race_of(after(10, found("1.0.0")), after(1000, found("0.9.0"))).await, (won("1.0.0", Source::Github), ms(1000)));
    assert_eq!(race_of(after(1000, found("1.0.0")), after(10, found("1.0.0"))).await, (won("1.0.0", Source::Mirror), ms(1000)));
    assert_eq!(race_of(after(10, found("1.0.0")), after(1000, failed(ErrorKind::SignatureInvalid))).await, (won("1.0.0", Source::Github), ms(1000)));
    // The window closes before a late newer release.
    assert_eq!(race_of(after(10, found("0.9.0")), after(5000, found("1.1.0"))).await, (won("0.9.0", Source::Github), ms(10) + MIRROR_WAIT));
    assert_eq!(race_of(after(10, found("1.0.0")), never()).await, (won("1.0.0", Source::Github), ms(10) + MIRROR_WAIT));
    // A failure waits for the other source without a window.
    assert_eq!(race_of(after(5000, found("1.0.0")), after(10, failed(ErrorKind::ServerStatus(404)))).await, (won("1.0.0", Source::Github), ms(5000)));
    assert_eq!(race_of(after(10, failed(ErrorKind::ServerStatus(502))), after(5000, found("0.9.0"))).await, (won("0.9.0", Source::Mirror), ms(5000)));
    // Both failed: GitHub's error, whichever came first.
    let github = || failed(ErrorKind::ServerStatus(502));
    let mirror = || failed(ErrorKind::SignatureInvalid);
    assert_eq!(race_of(after(10, github()), after(20, mirror())).await.0, Err(ErrorKind::ServerStatus(502)));
    assert_eq!(race_of(after(20, github()), after(10, mirror())).await.0, Err(ErrorKind::ServerStatus(502)));
}

#[test]
fn the_mirror_keeps_the_release_workflows_layout() {
    let endpoints = Endpoints::official();
    assert_eq!(endpoints.mirror_manifest_url(Channel::Stable).unwrap(), "https://dl.zcsouls.com/monobox/channels/stable/latest.json");
    assert_eq!(endpoints.mirror_manifest_url(Channel::Beta).unwrap(), "https://dl.zcsouls.com/monobox/channels/beta/beta.json");
    let name = "MonoBox-1.2.0-beta.3-windows-x86_64.zip";
    let url = endpoints.mirror_asset_url("1.2.0-beta.3".parse().unwrap(), name).unwrap();
    assert_eq!(url, format!("https://dl.zcsouls.com/monobox/releases/v1.2.0-beta.3/{name}"));
    let test = Endpoints::test("https://127.0.0.1:1", root());
    assert_eq!((test.mirror_manifest_url(Channel::Stable), test.mirror_asset_url(version(), name)), (None, None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mirror_answers_when_github_fails_and_never_gets_the_token_or_the_accelerator() {
    let signer = Signer::new();
    let release = Release::new(&signer);
    let (record_github, github_seen) = watch::channel(false);
    let official = serve("127.0.0.1", move |_| {
        record_github.send_replace(true);
        Reply::Status(502)
    }).await;
    let accelerator = serve("localhost", |_| Reply::Status(502)).await;
    let mirror_release = release.clone();
    // A newer mirror manifest can cancel the GitHub request before it reaches the server.
    let mirror = serve_async("localhost", move |path| {
        let reply = mirror_release.mirror_reply(path);
        let mut github_seen = github_seen.clone();
        async move {
            github_seen.wait_for(|seen| *seen).await.unwrap();
            reply
        }
    }).await;
    let updater = mirrored_updater(&official, &mirror, vec![signer.public()]);
    let (manifest, source) = updater.check(Channel::Stable, network(Some(&accelerator), TOKEN, true, None)).await.unwrap();
    assert_eq!((manifest.version.to_string(), source), ("1.2.0".to_owned(), Source::Mirror));
    let paths: Vec<String> = mirror.seen().into_iter().map(|seen| seen.path).collect();
    assert_eq!(paths, [MIRROR_STABLE.to_owned(), format!("{MIRROR_STABLE}.minisig")]);
    assert_eq!(mirror.authorizations(), [None, None]);
    assert!(accelerator.seen().iter().all(|seen| !seen.path.contains("monobox")), "{:?}", accelerator.seen());
    assert_eq!(official.authorizations(), [bearer()], "GitHub still gets the token");

    // The mirror's copy of the asset, without the token, and GitHub's is not asked for.
    let dir = tempfile::tempdir().unwrap();
    let (progress, _) = watch::channel(Progress::default());
    let asset = release.asset(&official.origin);
    let file = updater.download(asset, version(), Source::Mirror, network(Some(&accelerator), TOKEN, true, None), dir.path().to_owned(), progress).await.unwrap();
    assert_eq!(std::fs::read(file).unwrap(), release.asset);
    assert_eq!(mirror.seen().last(), Some(&Seen { path: MIRROR_ASSET.to_owned(), authorization: None }));
    assert_eq!(official.seen().len(), 1, "only the failed manifest request reached GitHub");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tampered_or_missing_mirror_falls_back_to_github_and_the_other_way_round() {
    let signer = Signer::new();
    let release = Release::new(&signer);
    let mut tampered = release.clone();
    tampered.manifest = String::from_utf8(release.manifest.clone()).unwrap().replace("1.2.0", "9.9.9").into_bytes();
    tampered.asset = b"installer bytez".to_vec();
    let official = official(&release).await;
    let bad_mirror = mirror(&tampered).await;
    let updater = mirrored_updater(&official, &bad_mirror, vec![signer.public()]);
    let (manifest, source) = updater.check(Channel::Stable, Network::default()).await.unwrap();
    assert_eq!((manifest.version.to_string(), source), ("1.2.0".to_owned(), Source::Github));

    // The mirror first: its copy fails the hash, GitHub's is kept and nothing else is left.
    let dir = tempfile::tempdir().unwrap();
    let (progress, watched) = watch::channel(Progress::default());
    let asset = release.asset(&official.origin);
    let file = updater.download(asset.clone(), version(), Source::Mirror, Network::default(), dir.path().to_owned(), progress).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), release.asset);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(*watched.borrow(), Progress { downloaded: asset.size, total: asset.size, rate: 0 });
    assert_eq!(bad_mirror.seen().last().unwrap().path, MIRROR_ASSET);
    assert!(official.seen().last().unwrap().path.ends_with("/asset/MonoBox-1.2.0-windows-x86_64.zip"));
    std::fs::remove_file(&file).unwrap();

    // GitHub first: a missing asset there is taken from the mirror.
    let missing = serve("127.0.0.1", |_| Reply::Status(404)).await;
    let good_mirror = mirror(&release).await;
    let updater = mirrored_updater(&missing, &good_mirror, vec![signer.public()]);
    let (progress, _) = watch::channel(Progress::default());
    let file = updater.download(release.asset(&missing.origin), version(), Source::Github, Network::default(), dir.path().to_owned(), progress).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), release.asset);
    let order: Vec<bool> = missing.seen().iter().map(|_| true).chain(good_mirror.seen().iter().map(|_| false)).collect();
    assert_eq!(order, [true, false], "GitHub was asked first, then the mirror");
}
