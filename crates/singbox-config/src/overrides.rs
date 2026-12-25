use std::net::IpAddr;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

pub const DEFAULT_PROXY_PORT: u16 = 7890;
pub const DEFAULT_API_PORT: u16 = 9090;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overrides {
    pub proxy_port: u16,
    pub allow_lan: bool,
    pub api: ApiOverrides,
    pub tun: TunOverrides,
    pub dns_query_log: DnsQueryLogOverrides,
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
}

impl Default for TunOverrides {
    fn default() -> Self {
        Self {
            address: DEFAULT_TUN_ADDRESS.map(str::to_owned).to_vec(),
            route_exclude_address: Vec::new(),
            exclude_apns: false,
            strict_route: Some(true),
            dns_mode: None,
        }
    }
}

pub const DEFAULT_TUN_ADDRESS: [&str; 2] = ["172.19.0.1/30", "fdfe:dcba:9876::1/126"];
pub const APNS_PREFIX: &str = "17.0.0.0/8";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DnsMode {
    Disabled,
    Native,
    Hijack,
}

impl DnsMode {
    pub const ALL: [Self; 3] = [Self::Disabled, Self::Native, Self::Hijack];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Native => "native",
            Self::Hijack => "hijack",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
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

pub fn is_prefix(text: &str) -> bool {
    let Some((address, length)) = text.split_once('/') else { return false };
    let (Ok(address), Ok(length)) = (address.parse::<IpAddr>(), length.parse::<u8>()) else { return false };
    length <= if address.is_ipv4() { 32 } else { 128 }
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
        for removed in [None, Some(false)] {
            let mut overrides = Overrides::default();
            overrides.tun.strict_route = removed;
            overrides.api.web_dashboard = removed;
            assert_eq!(read(&serde_json::to_string(&overrides).unwrap()), overrides);
        }
    }

    #[test]
    fn prefixes_need_an_address_and_a_length_in_range() {
        assert!(is_prefix("10.0.0.0/8"));
        assert!(is_prefix("fd00::/8"));
        assert!(is_prefix("::/128"));
        for text in ["10.0.0.0", "10.0.0.0/33", "fd00::/129", "example.com/8", "10.0.0.0/x", ""] {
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
