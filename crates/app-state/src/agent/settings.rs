use std::num::NonZeroU16;
use std::ops::RangeInclusive;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use utoipa::ToSchema;

use super::api::{Api, Failure};
use super::changes::{Object, Request, change, filled, present};
use super::spec;
use crate::profiles::{
    self, Applied, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB,
    DnsMode, Settings,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
pub struct SettingsEdit {
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    auto_run: Option<bool>,
    #[serde(default, deserialize_with = "filled")]
    #[schema(nullable = false)]
    overrides: Option<OverridesEdit>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
struct OverridesEdit {
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = u16, required = false, minimum = 1, maximum = 65535)]
    proxy_port: Option<NonZeroU16>,
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    allow_lan: Option<bool>,
    #[serde(default, deserialize_with = "filled")]
    #[schema(nullable = false)]
    api: Option<ApiEdit>,
    #[serde(default, deserialize_with = "filled")]
    #[schema(nullable = false)]
    tun: Option<TunEdit>,
    #[serde(default, deserialize_with = "filled")]
    #[schema(nullable = false)]
    dns_query_log: Option<DnsQueryLogEdit>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
struct ApiEdit {
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = u16, required = false, minimum = 1, maximum = 65535)]
    port: Option<NonZeroU16>,
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    allow_lan: Option<bool>,
    /// Not empty and without commas.
    #[serde(default, deserialize_with = "origins")]
    #[schema(nullable = false)]
    allow_origin: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    allow_private_network: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    web_dashboard: Option<Option<bool>>,
    /// http or https.
    #[serde(default, deserialize_with = "web_dashboard_url")]
    #[schema(nullable = false)]
    web_dashboard_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
struct TunEdit {
    /// One IPv4 prefix, one IPv6 prefix, or one of each.
    #[serde(default, deserialize_with = "tun_address")]
    #[schema(nullable = false)]
    address: Option<Vec<String>>,
    /// Prefixes added to the exclusions of the profile.
    #[serde(default, deserialize_with = "prefixes")]
    #[schema(nullable = false)]
    route_exclude_address: Option<Vec<String>>,
    /// Also exclude 17.0.0.0/8.
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    exclude_apns: Option<bool>,
    /// Only has an effect on Windows.
    #[serde(default, deserialize_with = "nullable")]
    strict_route: Option<Option<bool>>,
    #[serde(default, deserialize_with = "dns_mode")]
    #[schema(schema_with = spec::dns_mode, required = false)]
    dns_mode: Option<Option<DnsMode>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
struct DnsQueryLogEdit {
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    enabled: Option<bool>,
    /// The settings for storage on disk have no effect while true.
    #[serde(default, deserialize_with = "present")]
    #[schema(nullable = false)]
    memory_only: Option<bool>,
    #[serde(default, deserialize_with = "memory_size")]
    #[schema(schema_with = spec::memory_size, required = false)]
    memory_size: Option<u32>,
    #[serde(default, deserialize_with = "retention_hours")]
    #[schema(schema_with = spec::retention_hours, required = false)]
    retention_hours: Option<u32>,
    #[serde(default, deserialize_with = "max_size_mib")]
    #[schema(schema_with = spec::max_size_mib, required = false)]
    max_size_mib: Option<u32>,
    #[serde(default, deserialize_with = "flush_interval_seconds")]
    #[schema(schema_with = spec::flush_interval_seconds, required = false)]
    flush_interval_seconds: Option<u32>,
}

fn nullable<'de, T: Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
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

#[utoipa::path(
    patch,
    path = "/settings",
    summary = "Change auto run and overrides",
    description = "Only the given fields change, and lists are replaced as a whole. Null, an empty list or an empty text removes an override and leaves the value to the profile. While the core is starting or running, overrides are locked, except allow_lan of the proxy once it runs, which restarts it.",
    operation_id = "edit_settings",
    request_body = SettingsEdit,
    responses((status = 200, body = Applied))
)]
pub(super) async fn edit(State(api): State<Api>, body: Result<Json<Object<SettingsEdit>>, JsonRejection>) -> Result<Json<Applied>, Failure> {
    let Json(Object(edit)) = body?;
    if edit == SettingsEdit::default() {
        return Err(Failure::new(StatusCode::BAD_REQUEST, "nothing to change"));
    }
    change(&api, |reply| Request::EditSettings { edit, reply }).await.map(Json)
}
