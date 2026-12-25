use std::net::IpAddr;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

pub const DEFAULT_PROXY_PORT: u16 = 7890;
pub const DEFAULT_API_PORT: u16 = 9090;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overrides {
    pub proxy_port: u16,
    pub allow_lan: bool,
    pub api: ApiOverrides,
    pub tun: TunOverrides,
    pub dns_cache: DnsCacheOverrides,
    pub cache_file: CacheFileOverrides,
    pub unified_delay: Option<bool>,
    pub clash_api: ClashApiOverrides,
    pub dns_query_log: DnsQueryLogOverrides,
}

impl Default for Overrides {
    fn default() -> Self {
        Self {
            proxy_port: 0,
            allow_lan: false,
            api: ApiOverrides::default(),
            tun: TunOverrides::default(),
            dns_cache: DnsCacheOverrides::default(),
            cache_file: CacheFileOverrides::default(),
            unified_delay: Some(true),
            clash_api: ClashApiOverrides::default(),
            dns_query_log: DnsQueryLogOverrides::default(),
        }
    }
}

impl Overrides {
    pub fn with_default_ports(mut self) -> Self {
        if self.proxy_port == 0 {
            self.proxy_port = DEFAULT_PROXY_PORT;
        }
        if self.api.port == 0 {
            self.api.port = DEFAULT_API_PORT;
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiOverrides {
    pub port: u16,
    pub secret: String,
    pub allow_lan: bool,
    pub allow_origin: Vec<String>,
    pub allow_private_network: Option<bool>,
    pub web_dashboard: Option<bool>,
    pub web_dashboard_url: String,
    pub web_dashboard_update_hours: Option<u32>,
    pub web_dashboard_http_client: String,
}

impl Default for ApiOverrides {
    fn default() -> Self {
        Self {
            port: 0,
            secret: String::new(),
            allow_lan: false,
            allow_origin: Vec::new(),
            allow_private_network: None,
            web_dashboard: Some(true),
            web_dashboard_url: String::new(),
            web_dashboard_update_hours: None,
            web_dashboard_http_client: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TunOverrides {
    pub address: Vec<String>,
    pub route_exclude_address: Vec<String>,
    pub exclude_apns: bool,
    pub strict_route: Option<bool>,
    pub dns_mode: Option<DnsMode>,
    pub route_address: Vec<String>,
    pub route_address_set: Vec<String>,
    pub route_exclude_address_set: Vec<String>,
    pub mtu: Option<u32>,
    pub udp_timeout_seconds: Option<u32>,
    pub udp_mapping: Option<NatBehavior>,
    pub udp_filtering: Option<NatBehavior>,
    pub udp_nat_max: Option<u32>,
}

impl Default for TunOverrides {
    fn default() -> Self {
        Self {
            address: DEFAULT_TUN_ADDRESS.map(str::to_owned).to_vec(),
            route_exclude_address: Vec::new(),
            exclude_apns: false,
            strict_route: Some(true),
            dns_mode: None,
            route_address: Vec::new(),
            route_address_set: Vec::new(),
            route_exclude_address_set: Vec::new(),
            mtu: None,
            udp_timeout_seconds: None,
            udp_mapping: None,
            udp_filtering: None,
            udp_nat_max: None,
        }
    }
}

pub const DEFAULT_TUN_ADDRESS: [&str; 2] = ["172.19.0.1/30", "fdfe:dcba:9876::1/126"];
pub const APNS_PREFIX: &str = "17.0.0.0/8";

macro_rules! named {
    ($name:ident { $($variant:ident = $text:literal,)* }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant,)*
        }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant,)*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)*
                }
            }

            pub fn parse(text: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|value| value.as_str() == text)
            }
        }
    };
}

named!(DnsMode {
    Disabled = "disabled",
    Native = "native",
    Hijack = "hijack",
});

named!(NatBehavior {
    EndpointIndependent = "endpoint_independent",
    AddressDependent = "address_dependent",
    AddressAndPortDependent = "address_and_port_dependent",
});

named!(DnsCacheMode {
    Normal = "normal",
    Optimistic = "optimistic",
    NeverExpire = "never_expire",
    Disabled = "disabled",
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DnsCacheOverrides {
    pub mode: Option<DnsCacheMode>,
    pub optimistic_timeout_hours: u32,
    pub capacity: Option<u32>,
}

impl Default for DnsCacheOverrides {
    fn default() -> Self {
        Self { mode: None, optimistic_timeout_hours: 72, capacity: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheFileOverrides {
    pub path: String,
    pub store_dns: Option<bool>,
    pub store_fakeip: Option<bool>,
    pub buffer_size_mib: Option<u32>,
    pub flush_interval_seconds: Option<u32>,
}

impl Default for CacheFileOverrides {
    fn default() -> Self {
        Self { path: String::new(), store_dns: Some(true), store_fakeip: None, buffer_size_mib: None, flush_interval_seconds: None }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClashApiOverrides {
    pub external_controller: String,
    pub secret: String,
    pub default_mode: String,
    pub allow_origin: Vec<String>,
    pub allow_private_network: Option<bool>,
    pub external_ui: String,
    pub external_ui_download_url: String,
    pub external_ui_download_detour: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DnsQueryLogOverrides {
    pub enabled: bool,
    pub memory_only: bool,
    pub memory_size: u32,
    pub retention_hours: u32,
    pub max_size_mib: u32,
    pub flush_interval_seconds: u32,
}

impl Default for DnsQueryLogOverrides {
    fn default() -> Self {
        Self { enabled: true, memory_only: true, memory_size: 1000, retention_hours: 24, max_size_mib: 64, flush_interval_seconds: 30 }
    }
}

// sing-box allocates memory_size entries of about 320 bytes when it starts.
pub const DNS_QUERY_LOG_MEMORY_SIZE: RangeInclusive<u32> = 1..=100_000;
pub const DNS_QUERY_LOG_RETENTION_HOURS: RangeInclusive<u32> = 1..=8760;
pub const DNS_QUERY_LOG_SIZE_MIB: RangeInclusive<u32> = 1..=u32::MAX;
pub const DNS_QUERY_LOG_FLUSH_SECONDS: RangeInclusive<u32> = 1..=u32::MAX;

pub const WEB_DASHBOARD_UPDATE_HOURS: RangeInclusive<u32> = 1..=8760;
pub const TUN_MTU: RangeInclusive<u32> = 1280..=65535;
pub const TUN_UDP_TIMEOUT_SECONDS: RangeInclusive<u32> = 1..=86_400;
pub const TUN_UDP_NAT_MAX: RangeInclusive<u32> = 1..=1_000_000;
pub const DNS_OPTIMISTIC_TIMEOUT_HOURS: RangeInclusive<u32> = 1..=8760;
// sing-box allocates the whole cache when it starts and raises smaller capacities to 1024.
pub const DNS_CACHE_CAPACITY: RangeInclusive<u32> = 1024..=1_000_000;
pub const CACHE_FILE_BUFFER_SIZE_MIB: RangeInclusive<u32> = 1..=1024;
pub const CACHE_FILE_FLUSH_SECONDS: RangeInclusive<u32> = 1..=86_400;

pub fn listen_address_port(text: &str) -> Option<u16> {
    let port = match text.parse::<std::net::SocketAddr>() {
        Ok(address) => address.port(),
        Err(_) => {
            let (host, port) = text.rsplit_once(':')?;
            if host.contains([':', '[', ']']) || host.contains(char::is_whitespace) {
                return None;
            }
            port.parse().ok()?
        }
    };
    (port != 0).then_some(port)
}

pub fn is_prefix(text: &str) -> bool {
    let Some((address, length)) = text.split_once('/') else { return false };
    let (Ok(address), Ok(bits)) = (address.parse::<IpAddr>(), length.parse::<u8>()) else { return false };
    // sing-box rejects a sign or a leading zero.
    bits.to_string() == length && bits <= if address.is_ipv4() { 32 } else { 128 }
}

pub fn is_api_secret(text: &str) -> bool {
    text.bytes().all(|b| (0x20..0x7f).contains(&b))
}

pub fn is_web_dashboard_url(text: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    let Some((_, rest)) = text.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // The url crate can infer a host after extra slashes that Go's URL parser leaves in the path.
    text == text.trim() && !authority.is_empty() && !authority.contains(['\\', '\t', '\n', '\r'])
        && url::Url::parse(text).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_default_stays_removed() {
        let read = |text: &str| serde_json::from_str::<Overrides>(text).unwrap();
        let defaults = read("{}");
        assert_eq!((defaults.tun.strict_route, defaults.api.web_dashboard), (Some(true), Some(true)));
        assert_eq!((defaults.cache_file.store_dns, defaults.unified_delay), (Some(true), Some(true)));
        for removed in [None, Some(false)] {
            let mut overrides = Overrides::default();
            overrides.tun.strict_route = removed;
            overrides.api.web_dashboard = removed;
            overrides.cache_file.store_dns = removed;
            overrides.unified_delay = removed;
            assert_eq!(read(&serde_json::to_string(&overrides).unwrap()), overrides);
        }
    }

    #[test]
    fn listen_addresses_need_a_port() {
        for (text, port) in [("127.0.0.1:9090", 9090), ("[::1]:8080", 8080), ("localhost:1", 1), (":65535", 65535)] {
            assert_eq!(listen_address_port(text), Some(port), "{text}");
        }
        for text in ["", "localhost", "127.0.0.1", ":0", "127.0.0.1:0", "localhost:65536", "localhost:x", "::1:9090", "[::1]", "[x]:9090", "a b:9090"] {
            assert_eq!(listen_address_port(text), None, "{text}");
        }
    }

    #[test]
    fn prefixes_need_an_address_and_a_length_in_range() {
        assert!(is_prefix("10.0.0.0/8"));
        assert!(is_prefix("fd00::/8"));
        assert!(is_prefix("::/128"));
        for text in ["10.0.0.0", "10.0.0.0/33", "10.0.0.0/08", "10.0.0.0/+8", "fd00::/129", "example.com/8", "10.0.0.0/x", ""] {
            assert!(!is_prefix(text), "{text}");
        }
    }

    #[test]
    fn settings_without_tun_read_as_off() {
        let overrides: Overrides = serde_json::from_str(r#"{"proxy_port": 0, "allow_lan": false, "api": {"port": 0, "secret": "", "allow_lan": false, "allow_origin": [], "allow_private_network": false}}"#).unwrap();
        assert_eq!(overrides.tun, TunOverrides::default());
        assert_eq!(overrides.dns_query_log, DnsQueryLogOverrides::default());
    }
}
