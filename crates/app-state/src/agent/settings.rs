use std::num::NonZeroU16;
use std::ops::RangeInclusive;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};

use super::api::{Api, Failure};
use super::changes::{Applied, Object, Request, change, filled, present};
use crate::profiles::{
    self, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB,
    DnsMode, Settings,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SettingsEdit {
    #[serde(deserialize_with = "present")]
    auto_run: Option<bool>,
    #[serde(deserialize_with = "filled")]
    overrides: Option<OverridesEdit>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct OverridesEdit {
    #[serde(deserialize_with = "present")]
    proxy_port: Option<NonZeroU16>,
    #[serde(deserialize_with = "present")]
    allow_lan: Option<bool>,
    #[serde(deserialize_with = "filled")]
    api: Option<ApiEdit>,
    #[serde(deserialize_with = "filled")]
    tun: Option<TunEdit>,
    #[serde(deserialize_with = "filled")]
    dns_query_log: Option<DnsQueryLogEdit>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ApiEdit {
    #[serde(deserialize_with = "present")]
    port: Option<NonZeroU16>,
    #[serde(deserialize_with = "present")]
    allow_lan: Option<bool>,
    #[serde(deserialize_with = "origins")]
    allow_origin: Option<Vec<String>>,
    #[serde(deserialize_with = "present")]
    allow_private_network: Option<bool>,
    #[serde(deserialize_with = "present")]
    web_dashboard: Option<bool>,
    #[serde(deserialize_with = "web_dashboard_url")]
    web_dashboard_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct TunEdit {
    #[serde(deserialize_with = "tun_address")]
    address: Option<Vec<String>>,
    #[serde(deserialize_with = "prefixes")]
    route_exclude_address: Option<Vec<String>>,
    #[serde(deserialize_with = "present")]
    exclude_apns: Option<bool>,
    #[serde(deserialize_with = "present")]
    strict_route: Option<bool>,
    #[serde(deserialize_with = "dns_mode")]
    dns_mode: Option<Option<DnsMode>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DnsQueryLogEdit {
    #[serde(deserialize_with = "present")]
    enabled: Option<bool>,
    #[serde(deserialize_with = "present")]
    memory_only: Option<bool>,
    #[serde(deserialize_with = "memory_size")]
    memory_size: Option<u32>,
    #[serde(deserialize_with = "retention_hours")]
    retention_hours: Option<u32>,
    #[serde(deserialize_with = "max_size_mib")]
    max_size_mib: Option<u32>,
    #[serde(deserialize_with = "flush_interval_seconds")]
    flush_interval_seconds: Option<u32>,
}

fn trimmed<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let list = Vec::<String>::deserialize(deserializer)?;
    Ok(list.iter().map(|text| text.trim().to_owned()).collect())
}

fn origins<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<String>>, D::Error> {
    let origins = trimmed(deserializer)?;
    match origins.iter().find(|origin| origin.is_empty() || origin.contains(',')) {
        Some(origin) => Err(D::Error::custom(format!("invalid origin {origin:?}"))),
        None => Ok(Some(origins)),
    }
}

fn prefixes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<String>>, D::Error> {
    let prefixes = trimmed(deserializer)?;
    match prefixes.iter().find(|prefix| !profiles::is_prefix(prefix)) {
        Some(prefix) => Err(D::Error::custom(format!("invalid prefix {prefix:?}"))),
        None => Ok(Some(prefixes)),
    }
}

fn tun_address<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<String>>, D::Error> {
    let address = profiles::tun_addresses(&trimmed(deserializer)?);
    address.map(Some).ok_or_else(|| D::Error::custom("expected one IPv4 prefix, one IPv6 prefix, or one of each"))
}

fn web_dashboard_url<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let url = String::deserialize(deserializer)?.trim().to_owned();
    if profiles::is_web_dashboard_url(&url) { Ok(Some(url)) } else { Err(D::Error::custom(format!("invalid URL {url:?}"))) }
}

fn dns_mode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<DnsMode>>, D::Error> {
    let Some(text) = Option::<String>::deserialize(deserializer)? else { return Ok(Some(None)) };
    let mode = DnsMode::parse(&text).ok_or_else(|| D::Error::custom(format!("invalid DNS mode {text:?}")))?;
    Ok(Some(Some(mode)))
}

fn within<'de, D: Deserializer<'de>>(deserializer: D, range: RangeInclusive<u32>) -> Result<Option<u32>, D::Error> {
    let value = u32::deserialize(deserializer)?;
    if range.contains(&value) { Ok(Some(value)) } else { Err(D::Error::custom(format!("expected {} to {}, got {value}", range.start(), range.end()))) }
}

fn memory_size<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    within(deserializer, DNS_QUERY_LOG_MEMORY_SIZE)
}

fn retention_hours<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    within(deserializer, DNS_QUERY_LOG_RETENTION_HOURS)
}

fn max_size_mib<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    within(deserializer, DNS_QUERY_LOG_SIZE_MIB)
}

fn flush_interval_seconds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    within(deserializer, DNS_QUERY_LOG_FLUSH_SECONDS)
}

fn set<T: Clone>(to: &mut T, value: &Option<T>) {
    if let Some(value) = value {
        to.clone_from(value);
    }
}

fn set_port(to: &mut u16, default: u16, value: Option<NonZeroU16>) {
    if let Some(port) = value.map(NonZeroU16::get)
        && !(*to == 0 && port == default)
    {
        *to = port;
    }
}

impl SettingsEdit {
    pub fn apply(&self, settings: &mut Settings) {
        let Self { auto_run, overrides } = self;
        set(&mut settings.auto_run, auto_run);
        if let Some(OverridesEdit { proxy_port, allow_lan, api, tun, dns_query_log }) = overrides {
            let to = &mut settings.overrides;
            set_port(&mut to.proxy_port, DEFAULT_PROXY_PORT, *proxy_port);
            set(&mut to.allow_lan, allow_lan);
            if let Some(ApiEdit { port, allow_lan, allow_origin, allow_private_network, web_dashboard, web_dashboard_url }) = api {
                set_port(&mut to.api.port, DEFAULT_API_PORT, *port);
                set(&mut to.api.allow_lan, allow_lan);
                set(&mut to.api.allow_origin, allow_origin);
                set(&mut to.api.allow_private_network, allow_private_network);
                set(&mut to.api.web_dashboard, web_dashboard);
                set(&mut to.api.web_dashboard_url, web_dashboard_url);
            }
            if let Some(TunEdit { address, route_exclude_address, exclude_apns, strict_route, dns_mode }) = tun {
                set(&mut to.tun.address, address);
                set(&mut to.tun.route_exclude_address, route_exclude_address);
                set(&mut to.tun.exclude_apns, exclude_apns);
                set(&mut to.tun.strict_route, strict_route);
                set(&mut to.tun.dns_mode, dns_mode);
            }
            if let Some(DnsQueryLogEdit { enabled, memory_only, memory_size, retention_hours, max_size_mib, flush_interval_seconds }) = dns_query_log {
                let to = &mut to.dns_query_log;
                set(&mut to.enabled, enabled);
                set(&mut to.memory_only, memory_only);
                set(&mut to.memory_size, memory_size);
                set(&mut to.retention_hours, retention_hours);
                set(&mut to.max_size_mib, max_size_mib);
                set(&mut to.flush_interval_seconds, flush_interval_seconds);
            }
        }
    }
}

pub(super) async fn edit(State(api): State<Api>, body: Result<Json<Object<SettingsEdit>>, JsonRejection>) -> Result<Json<Applied>, Failure> {
    let Json(Object(edit)) = body?;
    if edit == SettingsEdit::default() {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "nothing to change"));
    }
    change(&api, |reply| Request::EditSettings { edit, reply }).await.map(Json)
}
