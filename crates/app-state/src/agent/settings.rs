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
    self, Applied, CACHE_FILE_BUFFER_SIZE_MIB, CACHE_FILE_FLUSH_SECONDS, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DNS_CACHE_CAPACITY,
    DNS_OPTIMISTIC_TIMEOUT_HOURS, DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB, DnsCacheMode,
    DnsMode, NatBehavior, Settings, TUN_MTU, TUN_UDP_NAT_MAX, TUN_UDP_TIMEOUT_SECONDS, WEB_DASHBOARD_UPDATE_HOURS,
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
    dns_cache: Option<DnsCacheEdit>,
    #[serde(default, deserialize_with = "filled")]
    #[schema(nullable = false)]
    cache_file: Option<CacheFileEdit>,
    /// Delay tests leave out the time to set up the connection.
    #[serde(default, deserialize_with = "nullable")]
    unified_delay: Option<Option<bool>>,
    #[serde(default, deserialize_with = "filled")]
    #[schema(nullable = false)]
    clash_api: Option<ClashApiEdit>,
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
    #[serde(default, deserialize_with = "names")]
    #[schema(nullable = false)]
    allow_origin: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    allow_private_network: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    web_dashboard: Option<Option<bool>>,
    /// http or https.
    #[serde(default, deserialize_with = "url")]
    #[schema(nullable = false)]
    web_dashboard_url: Option<String>,
    #[serde(default, deserialize_with = "web_dashboard_update_hours")]
    #[schema(schema_with = spec::web_dashboard_update_hours, required = false)]
    web_dashboard_update_hours: Option<Option<u32>>,
    /// Tag of an HTTP client in the profile.
    #[serde(default, deserialize_with = "text")]
    #[schema(nullable = false)]
    web_dashboard_http_client: Option<String>,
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
    /// Route only these prefixes to the TUN, for each IP version that has any.
    #[serde(default, deserialize_with = "prefixes")]
    #[schema(nullable = false)]
    route_address: Option<Vec<String>>,
    /// Tags of rule sets in the profile, whose IP prefixes join route_address.
    #[serde(default, deserialize_with = "names")]
    #[schema(nullable = false)]
    route_address_set: Option<Vec<String>>,
    /// Tags of rule sets in the profile, whose IP prefixes join route_exclude_address.
    #[serde(default, deserialize_with = "names")]
    #[schema(nullable = false)]
    route_exclude_address_set: Option<Vec<String>>,
    #[serde(default, deserialize_with = "mtu")]
    #[schema(schema_with = spec::mtu, required = false)]
    mtu: Option<Option<u32>>,
    #[serde(default, deserialize_with = "udp_timeout_seconds")]
    #[schema(schema_with = spec::udp_timeout_seconds, required = false)]
    udp_timeout_seconds: Option<Option<u32>>,
    #[serde(default, deserialize_with = "nat_behavior")]
    #[schema(schema_with = spec::nat_behavior, required = false)]
    udp_mapping: Option<Option<NatBehavior>>,
    #[serde(default, deserialize_with = "nat_behavior")]
    #[schema(schema_with = spec::nat_behavior, required = false)]
    udp_filtering: Option<Option<NatBehavior>>,
    #[serde(default, deserialize_with = "udp_nat_max")]
    #[schema(schema_with = spec::udp_nat_max, required = false)]
    udp_nat_max: Option<Option<u32>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
struct DnsCacheEdit {
    #[serde(default, deserialize_with = "dns_cache_mode")]
    #[schema(schema_with = spec::dns_cache_mode, required = false)]
    mode: Option<Option<DnsCacheMode>>,
    /// How long an expired record can still be answered in the optimistic mode.
    #[serde(default, deserialize_with = "optimistic_timeout_hours")]
    #[schema(schema_with = spec::optimistic_timeout_hours, required = false)]
    optimistic_timeout_hours: Option<u32>,
    /// Records kept in memory. Not used while the DNS cache is stored in the cache file.
    #[serde(default, deserialize_with = "dns_cache_capacity")]
    #[schema(schema_with = spec::dns_cache_capacity, required = false)]
    capacity: Option<Option<u32>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
struct CacheFileEdit {
    /// Relative to the working directory of the core.
    #[serde(default, deserialize_with = "text")]
    #[schema(nullable = false)]
    path: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    store_dns: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    store_fakeip: Option<Option<bool>>,
    #[serde(default, deserialize_with = "buffer_size_mib")]
    #[schema(schema_with = spec::buffer_size_mib, required = false)]
    buffer_size_mib: Option<Option<u32>>,
    #[serde(default, deserialize_with = "cache_file_flush_interval_seconds")]
    #[schema(schema_with = spec::cache_file_flush_interval_seconds, required = false)]
    flush_interval_seconds: Option<Option<u32>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(min_properties = 1)]
struct ClashApiEdit {
    /// host:port.
    #[serde(default, deserialize_with = "listen_address")]
    #[schema(nullable = false)]
    external_controller: Option<String>,
    #[serde(default, deserialize_with = "text")]
    #[schema(nullable = false)]
    default_mode: Option<String>,
    /// Not empty and without commas.
    #[serde(default, deserialize_with = "names")]
    #[schema(nullable = false)]
    allow_origin: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    allow_private_network: Option<Option<bool>>,
    /// Directory of the web panel, relative to the working directory of the core.
    #[serde(default, deserialize_with = "text")]
    #[schema(nullable = false)]
    external_ui: Option<String>,
    /// http or https.
    #[serde(default, deserialize_with = "url")]
    #[schema(nullable = false)]
    external_ui_download_url: Option<String>,
    /// Tag of an outbound in the profile.
    #[serde(default, deserialize_with = "text")]
    #[schema(nullable = false)]
    external_ui_download_detour: Option<String>,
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

fn names<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<String>>, D::Error> {
    let names = trimmed(deserializer)?;
    match names.iter().find(|name| name.is_empty() || name.contains(',')) {
        Some(name) => Err(D::Error::custom(format!("invalid item {name:?}"))),
        None => Ok(Some(names)),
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

fn text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(Some(String::deserialize(deserializer)?.trim().to_owned()))
}

fn listen_address<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let address = String::deserialize(deserializer)?.trim().to_owned();
    if address.is_empty() || profiles::listen_address_port(&address).is_some() {
        Ok(Some(address))
    } else {
        Err(D::Error::custom(format!("invalid address {address:?}")))
    }
}

fn url<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let url = String::deserialize(deserializer)?.trim().to_owned();
    if profiles::is_web_dashboard_url(&url) { Ok(Some(url)) } else { Err(D::Error::custom(format!("invalid URL {url:?}"))) }
}

fn name<'de, T, D: Deserializer<'de>>(deserializer: D, parse: fn(&str) -> Option<T>) -> Result<Option<Option<T>>, D::Error> {
    let Some(text) = Option::<String>::deserialize(deserializer)? else { return Ok(Some(None)) };
    parse(&text).map(|value| Some(Some(value))).ok_or_else(|| D::Error::custom(format!("invalid value {text:?}")))
}

fn dns_mode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<DnsMode>>, D::Error> {
    name(deserializer, DnsMode::parse)
}

fn nat_behavior<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<NatBehavior>>, D::Error> {
    name(deserializer, NatBehavior::parse)
}

fn dns_cache_mode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<DnsCacheMode>>, D::Error> {
    name(deserializer, DnsCacheMode::parse)
}

fn checked<E: serde::de::Error>(value: u32, range: RangeInclusive<u32>) -> Result<u32, E> {
    if range.contains(&value) { Ok(value) } else { Err(E::custom(format!("expected {} to {}, got {value}", range.start(), range.end()))) }
}

macro_rules! ranges {
    ($($name:ident: $range:ident,)*) => {
        $(fn $name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
            checked(u32::deserialize(deserializer)?, $range).map(Some)
        })*
    };
}

macro_rules! nullable_ranges {
    ($($name:ident: $range:ident,)*) => {
        $(fn $name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<u32>>, D::Error> {
            Option::<u32>::deserialize(deserializer)?.map(|value| checked(value, $range)).transpose().map(Some)
        })*
    };
}

ranges! {
    memory_size: DNS_QUERY_LOG_MEMORY_SIZE,
    retention_hours: DNS_QUERY_LOG_RETENTION_HOURS,
    max_size_mib: DNS_QUERY_LOG_SIZE_MIB,
    flush_interval_seconds: DNS_QUERY_LOG_FLUSH_SECONDS,
    optimistic_timeout_hours: DNS_OPTIMISTIC_TIMEOUT_HOURS,
}

nullable_ranges! {
    web_dashboard_update_hours: WEB_DASHBOARD_UPDATE_HOURS,
    mtu: TUN_MTU,
    udp_timeout_seconds: TUN_UDP_TIMEOUT_SECONDS,
    udp_nat_max: TUN_UDP_NAT_MAX,
    dns_cache_capacity: DNS_CACHE_CAPACITY,
    buffer_size_mib: CACHE_FILE_BUFFER_SIZE_MIB,
    cache_file_flush_interval_seconds: CACHE_FILE_FLUSH_SECONDS,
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
        if let Some(OverridesEdit { proxy_port, allow_lan, api, tun, dns_cache, cache_file, unified_delay, clash_api, dns_query_log }) = overrides {
            let to = &mut settings.overrides;
            set_port(&mut to.proxy_port, DEFAULT_PROXY_PORT, *proxy_port);
            set(&mut to.allow_lan, allow_lan);
            if let Some(api) = api {
                let ApiEdit {
                    port,
                    allow_lan,
                    allow_origin,
                    allow_private_network,
                    web_dashboard,
                    web_dashboard_url,
                    web_dashboard_update_hours,
                    web_dashboard_http_client,
                } = api;
                set_port(&mut to.api.port, DEFAULT_API_PORT, *port);
                set(&mut to.api.allow_lan, allow_lan);
                set(&mut to.api.allow_origin, allow_origin);
                set(&mut to.api.allow_private_network, allow_private_network);
                set(&mut to.api.web_dashboard, web_dashboard);
                set(&mut to.api.web_dashboard_url, web_dashboard_url);
                set(&mut to.api.web_dashboard_update_hours, web_dashboard_update_hours);
                set(&mut to.api.web_dashboard_http_client, web_dashboard_http_client);
            }
            if let Some(tun) = tun {
                let TunEdit {
                    address,
                    route_exclude_address,
                    exclude_apns,
                    strict_route,
                    dns_mode,
                    route_address,
                    route_address_set,
                    route_exclude_address_set,
                    mtu,
                    udp_timeout_seconds,
                    udp_mapping,
                    udp_filtering,
                    udp_nat_max,
                } = tun;
                set(&mut to.tun.address, address);
                set(&mut to.tun.route_exclude_address, route_exclude_address);
                set(&mut to.tun.exclude_apns, exclude_apns);
                set(&mut to.tun.strict_route, strict_route);
                set(&mut to.tun.dns_mode, dns_mode);
                set(&mut to.tun.route_address, route_address);
                set(&mut to.tun.route_address_set, route_address_set);
                set(&mut to.tun.route_exclude_address_set, route_exclude_address_set);
                set(&mut to.tun.mtu, mtu);
                set(&mut to.tun.udp_timeout_seconds, udp_timeout_seconds);
                set(&mut to.tun.udp_mapping, udp_mapping);
                set(&mut to.tun.udp_filtering, udp_filtering);
                set(&mut to.tun.udp_nat_max, udp_nat_max);
            }
            if let Some(DnsCacheEdit { mode, optimistic_timeout_hours, capacity }) = dns_cache {
                set(&mut to.dns_cache.mode, mode);
                set(&mut to.dns_cache.optimistic_timeout_hours, optimistic_timeout_hours);
                set(&mut to.dns_cache.capacity, capacity);
            }
            if let Some(CacheFileEdit { path, store_dns, store_fakeip, buffer_size_mib, flush_interval_seconds }) = cache_file {
                let to = &mut to.cache_file;
                set(&mut to.path, path);
                set(&mut to.store_dns, store_dns);
                set(&mut to.store_fakeip, store_fakeip);
                set(&mut to.buffer_size_mib, buffer_size_mib);
                set(&mut to.flush_interval_seconds, flush_interval_seconds);
            }
            set(&mut to.unified_delay, unified_delay);
            if let Some(clash_api) = clash_api {
                let ClashApiEdit {
                    external_controller,
                    default_mode,
                    allow_origin,
                    allow_private_network,
                    external_ui,
                    external_ui_download_url,
                    external_ui_download_detour,
                } = clash_api;
                let to = &mut to.clash_api;
                set(&mut to.external_controller, external_controller);
                set(&mut to.default_mode, default_mode);
                set(&mut to.allow_origin, allow_origin);
                set(&mut to.allow_private_network, allow_private_network);
                set(&mut to.external_ui, external_ui);
                set(&mut to.external_ui_download_url, external_ui_download_url);
                set(&mut to.external_ui_download_detour, external_ui_download_detour);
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
