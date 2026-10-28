use std::net::IpAddr;

use serde::{Deserialize, Serialize};

/// Port of the system proxy inbound unless the user prefers another.
pub const DEFAULT_PROXY_PORT: u16 = 7890;

/// Port of the `api` service unless the user prefers another.
pub const DEFAULT_API_PORT: u16 = 9090;

/// What the GUI sets in every profile it starts: the inbound the system proxy points at, the
/// `api` service and the tun inbound. With the ports preferred (0: the default) in a Start, as
/// bound in a status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overrides {
    pub proxy_port: u16,
    /// Listen on every interface, not only 127.0.0.1.
    pub proxy_lan: bool,
    pub api: ApiOverrides,
    #[serde(default)]
    pub tun: TunOverrides,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiOverrides {
    pub port: u16,
    /// Empty: helperd makes one up.
    pub secret: String,
    pub lan: bool,
    pub allow_origin: Vec<String>,
    pub allow_private_network: bool,
}

/// The tun inbound's settings. `address` replaces the profile's value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TunOverrides {
    /// Off: the runtime config has no tun inbound, whatever the profile says.
    pub enabled: bool,
    /// The inbound's `address`: prefixes, at least one.
    pub address: Vec<String>,
    /// Prefixes added to `route_exclude_address`.
    pub exclude_address: Vec<String>,
    /// Adds [`APNS_PREFIX`] to `route_exclude_address`.
    pub exclude_apns: bool,
    /// Replaces the profile's `dns_mode` when set; unset, the inbound keeps its own (or none).
    pub dns_mode: Option<DnsMode>,
}

impl Default for TunOverrides {
    fn default() -> Self {
        Self {
            enabled: false,
            address: DEFAULT_TUN_ADDRESS.map(str::to_owned).to_vec(),
            exclude_address: Vec::new(),
            exclude_apns: false,
            dns_mode: None,
        }
    }
}

/// The tun inbound's `address` unless the user sets another.
pub const DEFAULT_TUN_ADDRESS: [&str; 2] = ["172.19.0.1/30", "fdfe:dcba:9876::1/126"];

/// Apple Push Notification service.
pub const APNS_PREFIX: &str = "17.0.0.0/8";

/// The tun inbound's `dns_mode`.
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

/// `address/length`, IPv4 or IPv6, as sing-box accepts in `route_exclude_address`.
pub fn is_prefix(text: &str) -> bool {
    let Some((address, length)) = text.split_once('/') else { return false };
    let (Ok(address), Ok(length)) = (address.parse::<IpAddr>(), length.parse::<u8>()) else { return false };
    length <= if address.is_ipv4() { 32 } else { 128 }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let overrides: Overrides = serde_json::from_str(r#"{"proxy_port": 0, "proxy_lan": false, "api": {"port": 0, "secret": "", "lan": false, "allow_origin": [], "allow_private_network": false}}"#).unwrap();
        assert_eq!(overrides.tun, TunOverrides::default());
    }
}
