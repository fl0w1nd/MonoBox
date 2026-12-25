use std::net::IpAddr;
use std::time::{Duration, Instant};

use helper_api::proto::CoreState;
use tokio::net::lookup_host;
use tokio::time::timeout;

use super::dns::{self, bound_client};
use super::echo::Echo;
use super::{Failure, Reading, Uplink};
use crate::core::Grade;
use crate::format;

const CAPTIVE_HOST: &str = "captive.apple.com";
const CAPTIVE_URL: &str = "http://captive.apple.com/hotspot-detect.html";
const PROXY_URL: &str = "https://www.gstatic.com/generate_204";
const GATEWAY_TIMEOUT: Duration = Duration::from_secs(2);
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
const DIRECT_TIMEOUT: Duration = Duration::from_secs(5);
const PROXY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Gateway,
    Dns,
    Direct,
    Proxy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Delay(Duration),
    Timeout,
    Failed,
    SignInRequired,
    CoreStopped,
    Unavailable,
    NoNetwork,
    NotApplicable,
}

impl Outcome {
    pub fn delay(self) -> Option<Duration> {
        match self {
            Self::Delay(delay) => Some(delay),
            _ => None,
        }
    }

    pub fn text(self) -> String {
        match self {
            Self::Delay(delay) if delay < Duration::from_millis(1) => "<1 ms".into(),
            Self::Delay(delay) => format::delay(delay.as_millis() as u32),
            Self::Timeout => "超时".into(),
            Self::Failed => "失败".into(),
            Self::SignInRequired => "需要登录".into(),
            Self::NoNetwork => "无网络".into(),
            Self::CoreStopped | Self::Unavailable | Self::NotApplicable => super::NONE.into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checks {
    pub(super) outcomes: [Option<Outcome>; Check::ALL.len()],
    pub current: Option<Check>,
}

impl Checks {
    pub fn get(&self, check: Check) -> Option<Outcome> {
        self.outcomes[check as usize]
    }

    pub(super) fn set(&mut self, check: Check, outcome: Outcome) {
        self.outcomes[check as usize] = Some(outcome);
    }
}

impl Check {
    pub const ALL: [Self; 4] = [Self::Gateway, Self::Dns, Self::Direct, Self::Proxy];

    pub fn title(self) -> &'static str {
        match self {
            Self::Gateway => "网关",
            Self::Dns => "DNS 解析",
            Self::Direct => "直连",
            Self::Proxy => "代理",
        }
    }

    pub fn grade(self, outcome: Outcome) -> Option<Grade> {
        match outcome {
            Outcome::Delay(_) | Outcome::CoreStopped | Outcome::Unavailable | Outcome::NotApplicable => None,
            // Routers may drop ICMP echo requests.
            Outcome::Timeout if self == Self::Gateway => Some(Grade::Fair),
            Outcome::SignInRequired => Some(Grade::Fair),
            Outcome::Timeout | Outcome::Failed | Outcome::NoNetwork => Some(Grade::Bad),
        }
    }

    pub(super) async fn run(self, reading: &Reading) -> Outcome {
        let uplink = reading.system.uplink.as_ref();
        match (self, uplink) {
            (Self::Gateway | Self::Direct, None) => Outcome::NoNetwork,
            (Self::Gateway, Some(uplink)) => gateway(uplink.gateway).await,
            (Self::Direct, Some(uplink)) => within(DIRECT_TIMEOUT, direct(uplink, CAPTIVE_URL)).await,
            (Self::Dns, _) => within(DNS_TIMEOUT, async {
                let started = Instant::now();
                lookup_host((CAPTIVE_HOST, 80)).await?.next().ok_or("no address")?;
                Ok(Outcome::Delay(started.elapsed()))
            }).await,
            (Self::Proxy, _) => match (reading.monobox.proxy_port, reading.monobox.core.map(|core| core.state)) {
                (Some(port), _) => within(PROXY_TIMEOUT, proxy(port, PROXY_URL)).await,
                (None, Some(CoreState::Stopped | CoreState::Failed)) => Outcome::CoreStopped,
                (None, _) => Outcome::Unavailable,
            },
        }
    }
}

async fn within(limit: Duration, check: impl Future<Output = Result<Outcome, Failure>>) -> Outcome {
    match timeout(limit, check).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => {
            tracing::info!(error = %lifecycle::error::chain(&*error), "connectivity check failed");
            Outcome::Failed
        }
        Err(_) => Outcome::Timeout,
    }
}

async fn gateway(address: IpAddr) -> Outcome {
    if matches!(address, IpAddr::V6(ip) if ip.is_unicast_link_local()) {
        return Outcome::NotApplicable;
    }
    match Echo::new(address, None, GATEWAY_TIMEOUT).await {
        Ok(mut echo) => echo.send().await,
        Err(error) => {
            tracing::info!(%error, "gateway check failed");
            Outcome::Failed
        }
    }
}

async fn proxy(port: u16, url: &str) -> Result<Outcome, Failure> {
    let client = reqwest::Client::builder().proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{port}"))?).build()?;
    let started = Instant::now();
    let response = client.get(url).send().await?;
    match response.status() {
        reqwest::StatusCode::NO_CONTENT => Ok(Outcome::Delay(started.elapsed())),
        status => Err(format!("unexpected status {status}").into()),
    }
}

async fn direct(uplink: &Uplink, url: &str) -> Result<Outcome, Failure> {
    let address = dns::resolve(uplink, CAPTIVE_HOST).await?;
    captive_portal(bound_client(uplink)?.resolve(CAPTIVE_HOST, (address, 0).into()), url).await
}

async fn captive_portal(client: reqwest::ClientBuilder, url: &str) -> Result<Outcome, Failure> {
    let client = client.redirect(reqwest::redirect::Policy::none()).build()?;
    let started = Instant::now();
    let response = client.get(url).send().await?;
    let status = response.status();
    if !(status.is_success() || status.is_redirection() || status == reqwest::StatusCode::NETWORK_AUTHENTICATION_REQUIRED) {
        return Err(format!("unexpected status {status}").into());
    }
    let elapsed = started.elapsed();
    let signed_in = status == reqwest::StatusCode::OK && response.text().await?.contains("Success");
    Ok(if signed_in { Outcome::Delay(elapsed) } else { Outcome::SignInRequired })
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn respond(response: &'static str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0; 4096]).await;
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        port
    }

    #[tokio::test]
    async fn only_the_expected_page_counts_as_online() {
        let outcome = async |response| {
            let port = respond(response).await;
            captive_portal(reqwest::Client::builder().no_proxy(), &format!("http://127.0.0.1:{port}/")).await
        };
        assert!(matches!(outcome("HTTP/1.1 200 OK\r\ncontent-length: 7\r\n\r\nSuccess").await, Ok(Outcome::Delay(_))));
        for portal in [
            "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nLogin",
            "HTTP/1.1 302 Found\r\nlocation: http://portal.invalid/Success\r\ncontent-length: 0\r\n\r\n",
            "HTTP/1.1 511 Network Authentication Required\r\ncontent-length: 0\r\n\r\n",
        ] {
            assert!(matches!(outcome(portal).await, Ok(Outcome::SignInRequired)), "{portal}");
        }
        for broken in ["HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\n\r\n", ""] {
            assert!(outcome(broken).await.is_err(), "{broken}");
        }
    }

    #[tokio::test]
    async fn the_proxy_answers_for_the_target_and_not_with_its_own_error() {
        let port = respond("HTTP/1.1 204 No Content\r\n\r\n").await;
        assert!(matches!(proxy(port, "http://example.invalid/generate_204").await, Ok(Outcome::Delay(_))));
        let port = respond("HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\n\r\n").await;
        assert!(proxy(port, "http://example.invalid/generate_204").await.is_err());
    }

    #[tokio::test]
    async fn a_check_past_its_limit_times_out() {
        assert_eq!(within(Duration::from_millis(5), std::future::pending()).await, Outcome::Timeout);
    }

    #[test]
    fn a_silent_gateway_is_not_a_failure() {
        assert_eq!(Check::Gateway.grade(Outcome::Timeout), Some(Grade::Fair));
        assert_eq!(Check::Proxy.grade(Outcome::Timeout), Some(Grade::Bad));
        assert_eq!(Check::Proxy.grade(Outcome::CoreStopped), None);
        assert_eq!(Outcome::Delay(Duration::from_micros(400)).text(), "<1 ms");
    }
}
