mod rules;

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::{Client, RequestBuilder};
use serde::de::IntoDeserializer;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use tokio::runtime::Handle;
use tokio::sync::{Semaphore, oneshot};

use rules::{Reply, disney_session, netflix_titles};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const TIMEOUT: Duration = Duration::from_secs(10);
const SMALL: usize = 32 * 1024;
const HTML: usize = 512 * 1024;
const PAGE: usize = 8 * 1024 * 1024;
const DISNEY: &str = "https://disney.api.edge.bamgrid.com";
const DISNEY_BROWSER_TOKEN: &str = "ZGlzbmV5JmJyb3dzZXImMS4wLjA.Cu56AgSfBTDag5NiRA81oLHkDZfu5L3CKadnefEAY84";
const NETFLIX_REGION_PATH: &str = "/title/80018499";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Service {
    Youtube,
    Chatgpt,
    Claude,
    Gemini,
    Netflix,
    DisneyPlus,
    PrimeVideo,
    Spotify,
    Tiktok,
    Discord,
    Bilibili,
}

impl Service {
    pub const ALL: [Self; 11] = [
        Self::Youtube, Self::Chatgpt, Self::Claude, Self::Gemini, Self::Netflix,
        Self::DisneyPlus, Self::PrimeVideo, Self::Spotify, Self::Tiktok, Self::Discord,
        Self::Bilibili,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Youtube => "YouTube",
            Self::Chatgpt => "ChatGPT",
            Self::Claude => "Claude",
            Self::Gemini => "Gemini",
            Self::Netflix => "Netflix",
            Self::DisneyPlus => "Disney+",
            Self::PrimeVideo => "Prime Video",
            Self::Spotify => "Spotify",
            Self::Tiktok => "TikTok",
            Self::Discord => "Discord",
            Self::Bilibili => "Bilibili",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    #[serde(deserialize_with = "deserialize_services")]
    order: Vec<Service>,
    #[serde(deserialize_with = "deserialize_services")]
    disabled: Vec<Service>,
}

fn deserialize_services<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Service>, D::Error> {
    Vec::<String>::deserialize(deserializer)?
        .into_iter()
        .filter(|name| !matches!(name.as_str(), "google" | "github"))
        .map(|name| Service::deserialize(name.into_deserializer()))
        .collect()
}

impl Preferences {
    pub fn ordered(&self) -> Vec<Service> {
        let mut ordered = Vec::with_capacity(Service::ALL.len());
        for service in self.order.iter().copied().chain(Service::ALL) {
            if !ordered.contains(&service) {
                ordered.push(service);
            }
        }
        ordered
    }

    pub fn enabled(&self) -> Vec<Service> {
        let mut ordered = self.ordered();
        if Service::ALL.iter().any(|service| !self.disabled.contains(service)) {
            ordered.retain(|service| !self.disabled.contains(service));
        }
        ordered
    }

    pub fn set_enabled(&mut self, service: Service, enabled: bool) {
        let current = self.enabled();
        if enabled {
            self.disabled.retain(|&disabled| disabled != service);
        } else if current.len() > 1 && current.contains(&service) {
            self.disabled = Service::ALL.into_iter()
                .filter(|&item| item == service || !current.contains(&item))
                .collect();
        }
    }

    pub fn reorder(&mut self, service: Service, anchor: Service, after: bool) {
        if service == anchor {
            return;
        }
        let mut order = self.ordered();
        order.retain(|&item| item != service);
        let index = order.iter().position(|&item| item == anchor).unwrap();
        order.insert(index + usize::from(after), service);
        self.order = order;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Available,
    Restricted,
    Unavailable,
    DisallowedIsp,
    Blocked,
    UnsupportedRegion,
    OriginalsOnly,
    ComingSoon,
    Timeout,
    Failed,
}

impl Status {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Available => "可用",
            Self::Restricted => "访问受限",
            Self::Unavailable => "不可用",
            Self::DisallowedIsp => "不允许的 ISP",
            Self::Blocked => "已被封禁",
            Self::UnsupportedRegion => "地区不支持",
            Self::OriginalsOnly => "仅限自制内容",
            Self::ComingSoon => "即将上线",
            Self::Timeout => "超时",
            Self::Failed => "检测失败",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub status: Status,
    pub latency: Option<Duration>,
    pub region: Option<String>,
    pub ip: Option<IpAddr>,
}

impl Check {
    pub fn new(status: Status) -> Self {
        Self { status, latency: None, region: None, ip: None }
    }
}

pub struct Probes {
    runtime: Handle,
    slots: Arc<Semaphore>,
}

impl Probes {
    pub fn new(runtime: &Handle) -> Self {
        Self { runtime: runtime.clone(), slots: Arc::new(Semaphore::new(4)) }
    }

    pub fn start(&self, service: Service) -> oneshot::Receiver<Check> {
        let (mut tx, rx) = oneshot::channel();
        let slots = self.slots.clone();
        self.runtime.spawn(async move {
            tokio::select! {
                biased;
                _ = tx.closed() => {}
                check = async {
                    let _permit = slots.acquire().await.expect("probe slots are never closed");
                    match attempt(service).await {
                        check if check.status == Status::Timeout => attempt(service).await,
                        check => check,
                    }
                } => { let _ = tx.send(check); }
            }
        });
        rx
    }
}

async fn attempt(service: Service) -> Check {
    let check = async { probe(&client()?, service).await };
    match check.await {
        Ok(check) => check,
        Err(error) if error.is_timeout() => Check::new(Status::Timeout),
        Err(_) => Check::new(Status::Failed),
    }
}

type Response = Result<Reply, reqwest::Error>;

async fn read(request: RequestBuilder, limit: usize) -> Response {
    let start = Instant::now();
    let mut response = request.send().await?;
    let mut reply = Reply {
        code: response.status().as_u16(),
        latency: Some(start.elapsed()),
        url: Some(response.url().clone()),
        location: response.headers().get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| response.url().join(value).ok()),
        body: String::new(),
    };
    let mut bytes = Vec::new();
    while bytes.len() < limit {
        let Some(chunk) = response.chunk().await? else { break };
        let count = chunk.len().min(limit - bytes.len());
        bytes.extend_from_slice(&chunk[..count]);
    }
    reply.body = String::from_utf8_lossy(&bytes).into_owned();
    Ok(reply)
}

fn client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .http1_only()
        .timeout(TIMEOUT)
        .pool_max_idle_per_host(0)
        .user_agent(USER_AGENT)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let first = &attempt.previous()[0];
            if first.host_str() == Some("www.netflix.com") && first.path() == NETFLIX_REGION_PATH {
                attempt.stop()
            } else {
                reqwest::redirect::Policy::default().redirect(attempt)
            }
        }))
        .build()
}

async fn probe(client: &Client, service: Service) -> Result<Check, reqwest::Error> {
    let get = |url, limit| read(client.get(url), limit);
    let check = match service {
        Service::Youtube => rules::youtube(&get("https://www.youtube.com/premium?hl=en", HTML).await?),
        Service::Chatgpt => {
            let (ios, trace, web) = tokio::join!(
                get("https://ios.chat.openai.com/", SMALL),
                get("https://chat.openai.com/cdn-cgi/trace", SMALL),
                get("https://api.openai.com/compliance/cookie_requirements", SMALL),
            );
            let ios = match ios {
                Ok(reply) => Some(reply),
                Err(_) if web.as_ref().is_ok_and(rules::chatgpt_region_blocked) => None,
                Err(error) => return Err(error),
            };
            rules::chatgpt(ios.as_ref(), trace.as_ref().ok(), web.as_ref().ok())
        }
        Service::Claude => rules::claude(&get("https://claude.ai/cdn-cgi/trace", SMALL).await?),
        Service::Gemini => rules::gemini(&get("https://gemini.google.com", PAGE).await?),
        Service::Netflix => netflix(client).await?,
        Service::DisneyPlus => disney(client).await?,
        Service::PrimeVideo => rules::prime_video(&get("https://www.primevideo.com", PAGE).await?),
        Service::Spotify => rules::spotify(&get("https://www.spotify.com/api/content/v1/country-selector?platform=web&format=json", SMALL).await?),
        Service::Tiktok => rules::tiktok(&get("https://www.tiktok.com/", PAGE).await?),
        Service::Discord => rules::discord(&get("https://discord.com/api/v9/auth/location-metadata", SMALL).await?),
        Service::Bilibili => {
            let playback = async {
                let cn = get("https://api.bilibili.com/pgc/player/web/playurl?avid=82846771&qn=0&type=&otype=json&ep_id=307247&fourk=1&fnver=0&fnval=16&module=bangumi", SMALL).await?;
                let other = if rules::bilibili(&cn, None).status == Status::UnsupportedRegion {
                    Some(get("https://api.bilibili.com/pgc/player/web/playurl?avid=18281381&cid=29892777&qn=0&type=&otype=json&ep_id=183799&fourk=1&fnver=0&fnval=16&module=bangumi", SMALL).await?)
                } else {
                    None
                };
                Ok::<_, reqwest::Error>(rules::bilibili(&cn, other.as_ref()))
            };
            let (check, zone) = tokio::join!(playback, get("https://api.bilibili.com/x/web-interface/zone", SMALL));
            let ip = zone.as_ref().ok().and_then(rules::bilibili_ip);
            Check { ip, ..check? }
        }
    };
    Ok(check)
}

async fn netflix(client: &Client) -> Result<Check, reqwest::Error> {
    let cdn = read(client.get("https://api.fast.com/netflix/speedtest/v2?https=true&token=YXNkZmFzZGxmbnNkYWZoYXNkZmhrYWxm&urlCount=5"), SMALL).await;
    if let Some(check) = cdn.as_ref().ok().and_then(rules::netflix_cdn) {
        return Ok(check);
    }
    let title = |id| read(client.get(format!("https://www.netflix.com/title/{id}")), 0);
    let (first, second) = tokio::try_join!(title("81280792"), title("70143836"))?;
    let mut check = netflix_titles(&first, &second);
    if check.status == Status::Available && check.region.is_none() {
        let url = format!("https://www.netflix.com{NETFLIX_REGION_PATH}");
        check.region = read(client.get(url), 0).await.ok()
            .and_then(|reply| reply.location.as_ref().and_then(rules::netflix_region));
    }
    Ok(check)
}

async fn disney(client: &Client) -> Result<Check, reqwest::Error> {
    let post = |path| client.post(format!("{DISNEY}{path}")).bearer_auth(DISNEY_BROWSER_TOKEN);
    let device = read(post("/devices")
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(json!({
            "deviceFamily": "browser",
            "applicationRuntime": "chrome",
            "deviceProfile": "windows",
            "attributes": {}
        }).to_string()), SMALL).await?;
    let assertion = match rules::disney_device(&device) {
        Ok(assertion) => assertion,
        Err(status) => return Ok(device.check(status)),
    };
    let token = read(post("/token").form(&[
        ("grant_type", "urn:ietf:params:oauth:grant-type:token-exchange"),
        ("latitude", "0"),
        ("longitude", "0"),
        ("platform", "browser"),
        ("subject_token", assertion.as_str()),
        ("subject_token_type", "urn:bamtech:params:oauth:token-type:device"),
    ]), SMALL).await?;
    let refresh_token = match rules::disney_token(&token) {
        Ok(token) => token,
        Err(status) => return Ok(token.check(status)),
    };
    let response = read(post("/graph/v1/device/graphql")
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(json!({
            "query": "mutation refreshToken($input: RefreshTokenInput!) { refreshToken(refreshToken: $input) { activeSession { sessionId } } }",
            "variables": { "input": { "refreshToken": refresh_token } }
        }).to_string()), SMALL).await?;
    Ok(disney_session(&device, &response))
}

pub fn route_changed(before: &crate::core::Snapshot, after: &crate::core::Snapshot) -> bool {
    fn groups(snapshot: &crate::core::Snapshot) -> impl Iterator<Item = (&str, &str)> {
        snapshot.groups.iter().map(|group| (group.tag.as_str(), group.selected.as_str()))
    }
    fn providers(snapshot: &crate::core::Snapshot) -> impl Iterator<Item = (&str, Option<i64>)> {
        snapshot.providers.iter().map(|provider| (provider.tag.as_str(), provider.updated_at))
    }
    before.session != after.session
        || before.modes.as_ref().map(|mode| &mode.current) != after.modes.as_ref().map(|mode| &mode.current)
        || groups(before).ne(groups(after))
        || providers(before).ne(providers(after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_keep_order_and_at_least_one_enabled_service() {
        let mut settings: crate::profiles::Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.services.enabled(), Service::ALL);
        settings.services.reorder(Service::Discord, Service::Youtube, false);
        for service in Service::ALL.into_iter().filter(|&service| service != Service::Discord) {
            settings.services.set_enabled(service, false);
        }
        settings.services.set_enabled(Service::Discord, false);
        let saved = serde_json::to_value(settings).unwrap();
        assert_eq!(saved["services"]["order"][0], "discord");
        let settings: crate::profiles::Settings = serde_json::from_value(saved).unwrap();
        assert_eq!(settings.services.enabled(), [Service::Discord]);
        assert_eq!(settings.services.ordered()[..2], [Service::Discord, Service::Youtube]);
    }

    #[test]
    fn settings_keep_preferences_for_services_that_are_still_listed() {
        let settings: crate::profiles::Settings = serde_json::from_value(json!({
            "services": {
                "order": ["google", "netflix", "github", "bilibili"],
                "disabled": ["github", "discord", "google"]
            }
        })).unwrap();
        assert_eq!(settings.services.ordered()[..2], [Service::Netflix, Service::Bilibili]);
        assert!(!settings.services.enabled().contains(&Service::Discord));
        let saved = serde_json::to_value(settings).unwrap();
        assert_eq!(saved["services"]["order"], json!(["netflix", "bilibili"]));
        assert_eq!(saved["services"]["disabled"], json!(["discord"]));
    }

    #[test]
    fn a_changed_route_clears_results_but_a_new_latency_sample_does_not() {
        use crate::core::{Group, Item, Snapshot};
        let before = Snapshot {
            groups: vec![Group {
                tag: "Proxy".into(),
                kind: "selector".into(),
                selectable: true,
                selected: "Tokyo".into(),
                items: vec![Item { tag: "Tokyo".into(), kind: "socks".into(), delay: None }],
            }],
            ..Snapshot::default()
        };
        let mut after = before.clone();
        after.groups[0].items[0].delay = Some(100);
        assert!(!route_changed(&before, &after));
        after.groups[0].selected = "Osaka".into();
        assert!(route_changed(&before, &after));
    }
}
