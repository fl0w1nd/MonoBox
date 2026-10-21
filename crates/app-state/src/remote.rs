//! Downloads remote profiles. Runs on the tokio runtime; the returned futures can be awaited from
//! any executor.

use std::future::Future;
use std::time::Duration;

use tokio::runtime::Handle;

const TIMEOUT: Duration = Duration::from_secs(30);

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
            if let Some(proxy) = proxy {
                match get(&url, Some(&proxy), &agent).await {
                    Ok(text) => return Ok(text),
                    Err(error) => tracing::info!(%error, proxy, "download through the proxy failed, trying directly"),
                }
            }
            get(&url, None, &agent).await
        });
        async move { task.await.map_err(|e| e.to_string())? }
    }
}

/// `gpui-box/0.1.0 (sing-box 1.14.3)`, like the official `SFM (sing-box 1.14.3; …)`.
pub fn user_agent(core_version: Option<&str>) -> String {
    let core = core_version.map(|v| format!("sing-box {v}")).unwrap_or_else(|| "sing-box".into());
    format!("gpui-box/{} ({core})", env!("CARGO_PKG_VERSION"))
}

/// Checks that `url` is something to download: http(s) with a host.
pub fn check_url(url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|e| format!("URL 无效：{e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none_or(str::is_empty) {
        return Err("URL 要以 http:// 或 https:// 开头".into());
    }
    Ok(())
}

/// A name for a profile from its URL: the host.
pub fn name_from_url(url: &str) -> Option<String> {
    reqwest::Url::parse(url.trim()).ok()?.host_str().map(str::to_owned)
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
