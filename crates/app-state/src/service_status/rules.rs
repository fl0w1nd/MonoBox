use std::net::IpAddr;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use reqwest::Url;
use serde_json::Value;

use super::{Check, Status};
use Status::*;

#[derive(Default)]
pub(super) struct Reply {
    pub code: u16,
    pub latency: Option<Duration>,
    pub url: Option<Url>,
    pub location: Option<Url>,
    pub body: String,
}

impl Reply {
    fn success(&self) -> bool {
        (200..300).contains(&self.code)
    }

    pub fn check(&self, status: Status) -> Check {
        Check {
            latency: if status == Available { self.latency } else { None },
            ..Check::new(status)
        }
    }

    fn with_region(&self, status: Status, region: Option<String>) -> Check {
        Check { region, ..self.check(status) }
    }

    fn says(&self, phrases: &[&str]) -> bool {
        let body = self.body.to_ascii_lowercase();
        phrases.iter().any(|phrase| body.contains(phrase))
    }
}

fn country(code: &str) -> Option<String> {
    let code = code.trim();
    (matches!(code.len(), 2 | 3) && code.bytes().all(|ch| ch.is_ascii_alphabetic()))
        .then(|| code.to_ascii_uppercase())
}

fn ip_address(value: &str) -> Option<IpAddr> {
    value.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

fn capture<'a>(pattern: &Regex, text: &'a str) -> Option<&'a str> {
    Some(pattern.captures(text)?.get(1)?.as_str())
}

fn find_field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(object) => object.get(key).or_else(|| object.values().find_map(|child| find_field(child, key))),
        Value::Array(items) => items.iter().find_map(|child| find_field(child, key)),
        _ => None,
    }
}

fn trace(reply: &Reply) -> (Option<String>, Option<IpAddr>) {
    let value = |key| reply.body.lines().filter_map(|line| line.split_once('='))
        .find(|(name, _)| *name == key).map(|(_, value)| value.trim());
    (value("loc").and_then(country), value("ip").and_then(ip_address))
}

pub(super) fn reachable(reply: &Reply) -> Check {
    reply.check(match reply.code {
        200..=299 => Available,
        401 | 403 | 429 | 451 => Restricted,
        _ => Unavailable,
    })
}

pub(super) fn youtube(reply: &Reply) -> Check {
    static COUNTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)id=['"]country-code['"][^>]*>\s*([a-z]{2,3})\s*<"#).unwrap());
    static LOCALE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""(?:GL|countryCode|country_code)"\s*:\s*"([A-Za-z]{2})""#).unwrap());
    let region = capture(&COUNTRY, &reply.body).or_else(|| capture(&LOCALE, &reply.body)).and_then(country);
    let status = if reply.says(&["premium is not available in your country", "premium is not available in your region"]) {
        UnsupportedRegion
    } else {
        reachable(reply).status
    };
    reply.with_region(status, region)
}

pub(super) fn chatgpt_region_blocked(reply: &Reply) -> bool {
    reply.says(&["unsupported_country"])
}

pub(super) fn chatgpt(ios: Option<&Reply>, metadata: Option<&Reply>, web: Option<&Reply>) -> Check {
    let status = match ios {
        _ if web.is_some_and(chatgpt_region_blocked) => UnsupportedRegion,
        Some(reply) if reply.says(&["you may be connected to a disallowed isp"]) => DisallowedIsp,
        Some(reply) if reply.says(&["sorry, you have been blocked"]) => Blocked,
        Some(reply) if reply.says(&["request is not allowed. please try again later."]) => Available,
        _ => Failed,
    };
    let (region, ip) = metadata.map(trace).unwrap_or_default();
    let check = ios.map_or_else(|| Check::new(status), |reply| reply.check(status));
    Check { region, ip, ..check }
}

pub(super) fn claude(reply: &Reply) -> Check {
    let (region, ip) = trace(reply);
    let status = match region.as_deref() {
        Some("AF" | "BY" | "CN" | "CU" | "HK" | "IR" | "KP" | "MO" | "RU" | "SY") => UnsupportedRegion,
        Some(_) => Available,
        None => Failed,
    };
    Check { ip, ..reply.with_region(status, region) }
}

pub(super) fn gemini(reply: &Reply) -> Check {
    static REGION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#",2,1,200,"([A-Z]{3})"#).unwrap());
    let region = capture(&REGION, &reply.body).and_then(country);
    let status = match region.as_deref() {
        Some("CHN" | "RUS" | "BLR" | "CUB" | "IRN" | "PRK" | "SYR") => UnsupportedRegion,
        Some(_) => Available,
        None => Failed,
    };
    reply.with_region(status, region)
}

pub(super) fn netflix_cdn(reply: &Reply) -> Option<Check> {
    if reply.code == 403 {
        return Some(reply.check(Blocked));
    }
    if !reply.success() {
        return None;
    }
    let body: Value = serde_json::from_str(&reply.body).ok()?;
    body.get("targets")?.as_array()?.first()?;
    let client = &body["client"];
    let region = client["location"]["country"].as_str().and_then(country);
    let ip = client["ip"].as_str().and_then(ip_address);
    Some(Check { ip, ..reply.with_region(Available, region) })
}

pub(super) fn netflix_region(url: &Url) -> Option<String> {
    region_in_path(url).filter(|region| region.len() == 2)
}

fn region_in_path(url: &Url) -> Option<String> {
    country(url.path_segments()?.next()?.split('-').next()?)
}

pub(super) fn netflix_titles(first: &Reply, second: &Reply) -> Check {
    match (first.code, second.code) {
        (404, 404) => first.check(OriginalsOnly),
        (403, _) | (_, 403) => first.check(UnsupportedRegion),
        (200 | 301, _) => first.with_region(Available, first.url.as_ref().and_then(netflix_region)),
        (_, 200 | 301) => second.with_region(Available, second.url.as_ref().and_then(netflix_region)),
        _ => reachable(first),
    }
}

fn disney_field(reply: &Reply, key: &str, blocked: bool) -> Result<String, Status> {
    if blocked {
        return Err(Blocked);
    }
    let body = serde_json::from_str::<Value>(&reply.body).ok();
    body.as_ref()
        .and_then(|body| find_field(body, key))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or(Failed)
}

pub(super) fn disney_device(reply: &Reply) -> Result<String, Status> {
    disney_field(reply, "assertion", reply.code == 403)
}

pub(super) fn disney_token(reply: &Reply) -> Result<String, Status> {
    disney_field(reply, "refresh_token", reply.says(&["forbidden-location", "403 error"]))
}

pub(super) fn disney_session(device: &Reply, reply: &Reply) -> Check {
    let Ok(body) = serde_json::from_str::<Value>(&reply.body) else { return reply.check(Failed) };
    if reply.code >= 400 {
        return reply.check(Failed);
    }
    let region = find_field(&body, "countryCode").and_then(Value::as_str).and_then(country);
    let status = match (&region, find_field(&body, "inSupportedLocation").and_then(Value::as_bool)) {
        (None, _) => Unavailable,
        (_, Some(true)) => Available,
        (_, Some(false)) => ComingSoon,
        _ => Failed,
    };
    device.with_region(status, region)
}

pub(super) fn prime_video(reply: &Reply) -> Check {
    static TERRITORY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""currentTerritory":"([^"]+)""#).unwrap());
    let territory = TERRITORY.captures(&reply.body).and_then(|found| found.get(1));
    let restricted = reply.body.find("isServiceRestricted");
    match (restricted, territory) {
        (Some(at), Some(territory)) if at > territory.start() => reply.with_region(Available, country(territory.as_str())),
        (Some(_), _) => reply.check(UnsupportedRegion),
        (None, Some(territory)) => reply.with_region(Available, country(territory.as_str())),
        (None, None) => reply.check(Failed),
    }
}

pub(super) fn spotify(reply: &Reply) -> Check {
    static COUNTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""countryCode"\s*:\s*"([^"]+)""#).unwrap());
    let region = reply.url.as_ref().and_then(region_in_path).filter(|code| code != "API")
        .or_else(|| capture(&COUNTRY, &reply.body).and_then(country));
    let status = if matches!(reply.code, 403 | 451) || reply.says(&["not available in your country"]) {
        UnsupportedRegion
    } else {
        reachable(reply).status
    };
    reply.with_region(status, region)
}

pub(super) fn tiktok(reply: &Reply) -> Check {
    static COUNTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""webapp\.app-context"\s*:\s*\{[^{}]*?"region"\s*:\s*"([^"]*)""#).unwrap());
    let region = capture(&COUNTRY, &reply.body).and_then(country);
    let status = if matches!(reply.code, 403 | 451)
        || reply.says(&["access denied", "not available in your region", "tiktok is not available"])
    {
        UnsupportedRegion
    } else if reply.success() {
        Available
    } else {
        Failed
    };
    reply.with_region(status, region)
}

pub(super) fn discord(reply: &Reply) -> Check {
    let region = serde_json::from_str::<Value>(&reply.body).ok()
        .and_then(|value| value["country_code"].as_str().and_then(country))
        .filter(|_| reply.success());
    reply.with_region(reachable(reply).status, region)
}

pub(super) fn bilibili(mainland: &Reply, regional: Option<&Reply>) -> Check {
    let first = episode(mainland);
    match (first, regional) {
        (Available, _) => mainland.with_region(Available, Some("CN".into())),
        (UnsupportedRegion, Some(reply)) => reply.check(episode(reply)),
        _ => mainland.check(first),
    }
}

pub(super) fn bilibili_ip(reply: &Reply) -> Option<IpAddr> {
    let body: Value = serde_json::from_str(&reply.body).ok()?;
    if !reply.success() || body["code"].as_i64() != Some(0) {
        return None;
    }
    body["data"]["addr"].as_str().and_then(ip_address)
}

fn episode(reply: &Reply) -> Status {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*\{\s*"code"\s*:\s*(-?\d+)"#).unwrap());
    match capture(&CODE, &reply.body) {
        Some("0") => Available,
        Some("-10403") => UnsupportedRegion,
        _ => Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(code: u16, body: &str) -> Reply {
        Reply { code, body: body.into(), latency: Some(Duration::from_millis(42)), ..Reply::default() }
    }

    #[test]
    fn reachability_distinguishes_success_restrictions_and_gateway_failure() {
        assert_eq!(reachable(&reply(204, "")).latency, Some(Duration::from_millis(42)));
        assert_eq!(reachable(&reply(429, "Too many requests")).status, Restricted);
        assert_eq!(reachable(&reply(502, "Bad Gateway")).status, Unavailable);
    }

    #[test]
    fn youtube_premium_reads_country_and_regional_unavailability() {
        let check = youtube(&reply(200, r#"<span id="country-code"> JP </span> YouTube Premium is not available in your country"#));
        assert_eq!(check.status, UnsupportedRegion);
        assert_eq!(check.region.as_deref(), Some("JP"));
        assert_eq!(youtube(&reply(200, "<title>YouTube Premium</title>")).status, Available);
    }

    #[test]
    fn chatgpt_combines_ios_verdict_web_region_and_service_trace() {
        let trace = reply(200, "ip=2001:db8::1\nloc=US\n");
        let ios = reply(403, "Request is not allowed. Please try again later.");
        let check = chatgpt(Some(&ios), Some(&trace), None);
        assert_eq!(check.status, Available);
        assert_eq!(check.region.as_deref(), Some("US"));
        assert_eq!(check.ip, Some("2001:db8::1".parse().unwrap()));
        let web = reply(403, r#"{"error":{"code":"unsupported_country"}}"#);
        assert_eq!(chatgpt(Some(&ios), None, Some(&web)).status, UnsupportedRegion);
        let denied = reply(403, "You may be connected to a disallowed ISP");
        assert_eq!(chatgpt(Some(&denied), None, None).status, DisallowedIsp);
        let blocked = reply(403, "Sorry, you have been blocked");
        assert_eq!(chatgpt(Some(&blocked), None, None).status, Blocked);
    }

    #[test]
    fn claude_reports_trace_ip_and_blocks_unsupported_regions() {
        let check = claude(&reply(200, "ip=192.0.2.10\nloc=HK\n"));
        assert_eq!(check.status, UnsupportedRegion);
        assert_eq!(check.region.as_deref(), Some("HK"));
        assert_eq!(check.ip, Some("192.0.2.10".parse().unwrap()));
        assert_eq!(claude(&reply(200, "ip=invalid\nloc=CA\n")).status, Available);
        assert_eq!(claude(&reply(200, "ip=192.0.2.10\n")).status, Failed);
    }

    #[test]
    fn gemini_uses_the_embedded_country_code() {
        let check = gemini(&reply(200, r#"<script>page=[null,2,1,200,"CHN"]</script>"#));
        assert_eq!(check.status, UnsupportedRegion);
        assert_eq!(check.region.as_deref(), Some("CHN"));
        assert_eq!(gemini(&reply(200, r#"[null,2,1,200,"HKG"]"#)).status, Available);
        assert_eq!(gemini(&reply(200, "<html>Sign in</html>")).status, Failed);
        assert_eq!(gemini(&reply(200, r#",2,1,200,"usa""#)).status, Failed);
    }

    #[test]
    fn netflix_reads_the_client_location_and_distinguishes_limited_catalogs() {
        let cdn = reply(200, r#"{"client":{"ip":"2001:db8::1","location":{"country":"GB"}},"targets":[{"url":"https://example.org/","location":{"country":"NL"}}]}"#);
        let check = netflix_cdn(&cdn).unwrap();
        assert_eq!(check.status, Available);
        assert_eq!(check.region.as_deref(), Some("GB"));
        assert_eq!(check.ip, Some("2001:db8::1".parse().unwrap()));
        let cdn = reply(200, r#"{"targets":[{"location":{"country":"NL"}}]}"#);
        let check = netflix_cdn(&cdn).unwrap();
        assert_eq!((check.region, check.ip), (None, None));
        assert_eq!(netflix_cdn(&reply(403, "")).unwrap().status, Blocked);
        assert!(netflix_cdn(&reply(200, r#"{"targets":[]}"#)).is_none());
        assert_eq!(netflix_titles(&reply(404, ""), &reply(404, "")).status, OriginalsOnly);
        assert_eq!(netflix_titles(&reply(200, ""), &reply(403, "")).status, UnsupportedRegion);
        let mut title = reply(200, "");
        title.url = Url::parse("https://www.netflix.com/gb-en/title/70143836").ok();
        assert_eq!(netflix_titles(&reply(404, ""), &title).region.as_deref(), Some("GB"));
    }

    #[test]
    fn disney_reads_browser_session_region_and_launch_state() {
        let device = reply(200, r#"{"assertion":"sample-assertion"}"#);
        assert_eq!(disney_device(&device), Ok("sample-assertion".into()));
        assert_eq!(disney_token(&reply(400, r#"{"error":"forbidden-location"}"#)), Err(Blocked));
        assert_eq!(disney_token(&reply(200, r#"{"refresh_token":"sample-token"}"#)), Ok("sample-token".into()));
        let session = reply(200, r#"{"extensions":{"location":{"countryCode":"NZ","inSupportedLocation":false}}}"#);
        let check = disney_session(&device, &session);
        assert_eq!(check.status, ComingSoon);
        assert_eq!(check.region.as_deref(), Some("NZ"));
        let session = reply(200, r#"{"extensions":{"location":{"countryCode":"JP","inSupportedLocation":true}}}"#);
        assert_eq!(disney_session(&device, &session).status, Available);
        assert_eq!(disney_session(&device, &reply(200, "{}")).status, Unavailable);
    }

    #[test]
    fn prime_video_distinguishes_territory_from_restriction() {
        let check = prime_video(&reply(200, r#"<script>{"currentTerritory":"CA"}</script><script>{"isServiceRestricted":false}</script>"#));
        assert_eq!(check.status, Available);
        assert_eq!(check.region.as_deref(), Some("CA"));
        let restricted = reply(200, r#"{"isServiceRestricted":true}<script>{"currentTerritory":"CN"}</script>"#);
        assert_eq!(prime_video(&restricted).status, UnsupportedRegion);
        assert_eq!(prime_video(&reply(200, "<html></html>")).status, Failed);
    }

    #[test]
    fn spotify_prefers_the_redirect_country_and_handles_legal_blocks() {
        let mut localized = reply(200, r#"{"countryCode":"US"}"#);
        localized.url = Url::parse("https://www.spotify.com/de-en/api/content/v1/country-selector").ok();
        assert_eq!(spotify(&localized).region.as_deref(), Some("DE"));
        assert_eq!(spotify(&reply(200, r#"{"countryCode":"SE"}"#)).region.as_deref(), Some("SE"));
        assert_eq!(spotify(&reply(451, "")).status, UnsupportedRegion);
    }

    #[test]
    fn tiktok_reports_visitor_country_instead_of_serving_cluster() {
        let check = tiktok(&reply(200, r#"{"cluster":{"region":"EU-TTP2"},"webapp.app-context":{"region":"FR"}}"#));
        assert_eq!(check.status, Available);
        assert_eq!(check.region.as_deref(), Some("FR"));
        assert_eq!(tiktok(&reply(200, "<p>Access denied</p>")).status, UnsupportedRegion);
    }

    #[test]
    fn discord_reads_the_auth_location_metadata() {
        let check = discord(&reply(200, r#"{"country_code":"AU","consent_required":false}"#));
        assert_eq!(check.status, Available);
        assert_eq!(check.region.as_deref(), Some("AU"));
        assert_eq!(discord(&reply(403, "{}")).status, Restricted);
    }

    #[test]
    fn bilibili_uses_the_regional_episode_only_when_the_mainland_title_is_restricted() {
        let cn = reply(200, r#"{"code":0,"result":{"video_info":"#);
        assert_eq!(bilibili(&cn, None).region.as_deref(), Some("CN"));
        let restricted = reply(200, r#"{"code":-10403,"message":"仅限特定地区"}"#);
        assert_eq!(bilibili(&restricted, None).status, UnsupportedRegion);
        let hk_tw = reply(200, r#"{"code":0,"result":{}}"#);
        let check = bilibili(&restricted, Some(&hk_tw));
        assert_eq!(check.status, Available);
        assert_eq!(check.region, None);
        assert_eq!(bilibili(&reply(200, r#"{"code":-404}"#), Some(&hk_tw)).status, Failed);
    }

    #[test]
    fn bilibili_reads_a_valid_client_ip_from_a_successful_zone_reply() {
        let zone = r#"{"code":0,"data":{"addr":"192.0.2.10"}}"#;
        assert_eq!(bilibili_ip(&reply(200, zone)), Some("192.0.2.10".parse().unwrap()));
        assert_eq!(bilibili_ip(&reply(403, zone)), None);
        assert_eq!(bilibili_ip(&reply(200, r#"{"code":-1,"data":{"addr":"192.0.2.10"}}"#)), None);
        assert_eq!(bilibili_ip(&reply(200, r#"{"code":0,"data":{"addr":"invalid"}}"#)), None);
    }
}
