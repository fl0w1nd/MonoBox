use std::net::IpAddr;

use serde::{Deserialize, Serialize};

pub const DEFAULT_PROXY_PORT: u16 = 7890;
pub const DEFAULT_API_PORT: u16 = 9090;

/// Ports are preferred values (0 = default) in Apply and bound values in Status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overrides {
    pub proxy_port: u16,
    pub allow_lan: bool,
    pub api: ApiOverrides,
    pub tun: TunOverrides,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiOverrides {
    pub port: u16,
    /// Empty: helperd makes one up.
    pub secret: String,
    pub allow_lan: bool,
    pub allow_origin: Vec<String>,
    pub allow_private_network: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TunOverrides {
    pub address: Vec<String>,
    pub route_exclude_address: Vec<String>,
    pub exclude_apns: bool,
    pub strict_route: bool,
    pub dns_mode: Option<DnsMode>,
}

impl Default for TunOverrides {
    fn default() -> Self {
        Self {
            address: DEFAULT_TUN_ADDRESS.map(str::to_owned).to_vec(),
            route_exclude_address: Vec::new(),
            exclude_apns: false,
            strict_route: true,
            dns_mode: None,
        }
    }
}

impl TunOverrides {
    pub fn address_of(&self, family: Family) -> Option<&str> {
        self.address.iter().map(String::as_str).find(|prefix| prefix_family(prefix) == Some(family))
    }

    /// Returns false if `text` is invalid for `family` or would leave no address.
    pub fn set_address_of(&mut self, family: Family, text: &str) -> bool {
        let text = text.trim();
        if !text.is_empty() && prefix_family(text) != Some(family) {
            return false;
        }
        let address: Vec<String> = [Family::V4, Family::V6]
            .into_iter()
            .filter_map(|f| if f == family { (!text.is_empty()).then(|| text.to_owned()) } else { self.address_of(f).map(str::to_owned) })
            .collect();
        if address.is_empty() {
            return false;
        }
        self.address = address;
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    V4,
    V6,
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

pub fn is_prefix(text: &str) -> bool {
    prefix_family(text).is_some()
}

pub fn prefix_family(text: &str) -> Option<Family> {
    let (address, length) = text.split_once('/')?;
    let (address, length) = (address.parse::<IpAddr>().ok()?, length.parse::<u8>().ok()?);
    let (family, max) = if address.is_ipv4() { (Family::V4, 32) } else { (Family::V6, 128) };
    (length <= max).then_some(family)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_route_defaults_to_true_and_preserves_false() {
        assert!(TunOverrides::default().strict_route);
        assert!(serde_json::from_str::<TunOverrides>(r#"{}"#).unwrap().strict_route);
        let tun = TunOverrides { strict_route: false, ..Default::default() };
        assert_eq!(serde_json::from_str::<TunOverrides>(&serde_json::to_string(&tun).unwrap()).unwrap(), tun);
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
    fn the_tun_address_is_set_one_family_at_a_time() {
        let mut tun = TunOverrides::default();
        assert_eq!((tun.address_of(Family::V4), tun.address_of(Family::V6)), (Some("172.19.0.1/30"), Some("fdfe:dcba:9876::1/126")));
        assert!(tun.set_address_of(Family::V6, " fd00::1/126 "));
        assert_eq!(tun.address, ["172.19.0.1/30", "fd00::1/126"]);
        assert!(tun.set_address_of(Family::V4, ""));
        assert_eq!(tun.address, ["fd00::1/126"]);
        assert!(!tun.set_address_of(Family::V6, ""), "one has to remain");
        assert!(!tun.set_address_of(Family::V4, "fd00::1/126"), "the other family");
        assert!(!tun.set_address_of(Family::V4, "10.0.0.1"));
        assert!(tun.set_address_of(Family::V4, "10.0.0.1/30"));
        assert_eq!(tun.address, ["10.0.0.1/30", "fd00::1/126"]);
    }

    #[test]
    fn settings_without_tun_read_as_off() {
        let overrides: Overrides = serde_json::from_str(r#"{"proxy_port": 0, "allow_lan": false, "api": {"port": 0, "secret": "", "allow_lan": false, "allow_origin": [], "allow_private_network": false}}"#).unwrap();
        assert_eq!(overrides.tun, TunOverrides::default());
    }
}
