use std::net::IpAddr;

use netdev::Interface;
use objc2_core_wlan::{CWChannelBand, CWWiFiClient};
use objc2_foundation::NSString;
use system_configuration::core_foundation::base::{CFType, TCFType, ToVoid};
use system_configuration::core_foundation::dictionary::CFDictionary;
use system_configuration::core_foundation::number::CFNumber;
use system_configuration::core_foundation::propertylist::CFPropertyList;
use system_configuration::core_foundation::string::CFString;
use system_configuration::dynamic_store::{SCDynamicStore, SCDynamicStoreBuilder};

use super::{Dns, LinkInfo, SystemProxy, servers};

fn store() -> SCDynamicStore {
    SCDynamicStoreBuilder::new("monobox-diagnostics").build()
}

fn value(dictionary: &CFDictionary<CFString, CFType>, key: &str) -> Option<CFType> {
    dictionary.find(CFString::new(key)).map(|value| value.clone())
}

fn string(dictionary: &CFDictionary<CFString, CFType>, key: &str) -> Option<String> {
    value(dictionary, key)?.downcast::<CFString>().map(|text| text.to_string())
}

fn number(dictionary: &CFDictionary<CFString, CFType>, key: &str) -> Option<i64> {
    value(dictionary, key)?.downcast::<CFNumber>()?.to_i64()
}

fn primary_name() -> Option<String> {
    let global = store().get("State:/Network/Global/IPv4").and_then(CFPropertyList::downcast_into::<CFDictionary>)?;
    let name = global.find(CFString::new("PrimaryInterface").to_void())?;
    // SAFETY: SystemConfiguration publishes PrimaryInterface as a CFString owned by `global`.
    Some(unsafe { CFString::wrap_under_get_rule((*name).cast()) }.to_string())
}

pub(super) fn primary(candidates: Vec<&Interface>) -> Option<&Interface> {
    let name = primary_name();
    candidates.iter().find(|i| Some(&i.name) == name.as_ref()).or(candidates.first()).copied()
}

pub(super) fn name(interface: &Interface) -> String {
    interface.name.clone()
}

pub(super) fn label(interface: &Interface) -> String {
    match &interface.friendly_name {
        Some(name) if *name != interface.name => format!("{name} ({})", interface.name),
        _ => interface.name.clone(),
    }
}

pub(super) fn link(interface: &Interface) -> Option<LinkInfo> {
    // SAFETY: These are read-only Core WLAN queries on objects retained for this scope.
    let wifi = unsafe {
        CWWiFiClient::sharedWiFiClient().interfaceWithName(Some(&NSString::from_str(&interface.name))).and_then(|wifi| {
            let channel = wifi.wlanChannel()?;
            let band = match channel.channelBand() {
                CWChannelBand::Band2GHz => Some("2.4 GHz"),
                CWChannelBand::Band5GHz => Some("5 GHz"),
                CWChannelBand::Band6GHz => Some("6 GHz"),
                _ => None,
            };
            Some(LinkInfo::Wifi { band, channel: channel.channelNumber() as u32, rssi: wifi.rssiValue() as i32 })
        })
    };
    wifi.or_else(|| interface.transmit_speed.filter(|bits| *bits > 0).map(LinkInfo::Speed))
}

pub(super) fn system_proxy() -> SystemProxy {
    let Some(proxies) = store().get_proxies() else { return SystemProxy::Off };
    let on = |key: &str| number(&proxies, key) == Some(1);
    if on("ProxyAutoConfigEnable") {
        return SystemProxy::Pac(string(&proxies, "ProxyAutoConfigURLString").unwrap_or_default());
    }
    let entries = ["HTTPS", "HTTP", "SOCKS"].into_iter().filter(|protocol| on(&format!("{protocol}Enable"))).filter_map(|protocol| {
        Some((string(&proxies, &format!("{protocol}Proxy"))?, number(&proxies, &format!("{protocol}Port")).unwrap_or_default() as u16))
    });
    let servers = servers(entries);
    if !servers.is_empty() {
        SystemProxy::Servers(servers)
    } else if on("ProxyAutoDiscoveryEnable") {
        SystemProxy::AutoDetect
    } else {
        SystemProxy::Off
    }
}

pub(super) fn dns(_: Option<&Interface>, uplink: Option<&Interface>) -> Dns {
    let output = super::sections::run("/usr/sbin/scutil", &["--dns"]);
    parse_dns(&output, uplink.map(|i| i.index))
}

fn parse_dns(output: &str, uplink: Option<u32>) -> Dns {
    let (global, scoped) = output.split_once("DNS configuration (for scoped queries)").unwrap_or((output, ""));
    let field = |resolver: &str, name: &str| resolver.lines().find_map(|line| line.split_once(':').filter(|(key, _)| key.trim() == name).map(|(_, value)| value.trim().to_owned()));
    let system = global
        .split("resolver #")
        .skip(1)
        .find(|r| field(r, "domain").is_none() && field(r, "options").as_deref() != Some("mdns") && !nameservers(r).is_empty())
        .map(nameservers)
        .unwrap_or_default();
    let uplink = scoped
        .split("resolver #")
        .skip(1)
        .find(|r| field(r, "if_index").and_then(|value| value.split_whitespace().next()?.parse().ok()) == uplink && uplink.is_some())
        .map(nameservers)
        .unwrap_or_default();
    Dns { system, uplink }
}

fn nameservers(resolver: &str) -> Vec<IpAddr> {
    resolver
        .lines()
        .filter(|line| line.trim_start().starts_with("nameserver["))
        .filter_map(|line| line.split_once(" : ")?.1.trim().split('%').next()?.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TUNNELED: &str = "DNS configuration

resolver #1
  nameserver[0] : 172.19.0.2
  flags    : Supplemental, Request A records
  order    : 100000

resolver #2
  nameserver[0] : 192.168.3.1
  order    : 200000

resolver #3
  domain   : local
  options  : mdns

DNS configuration (for scoped queries)

resolver #1
  nameserver[0] : 10.0.0.1
  if_index : 7 (en7)

resolver #2
  search domain[0] : lan
  nameserver[0] : 192.168.3.1
  nameserver[1] : fe80::1%en0
  if_index : 14 (en0)
";

    #[test]
    fn the_first_default_resolver_and_the_uplinks_own_are_read() {
        let dns = parse_dns(TUNNELED, Some(14));
        assert_eq!(dns.system, ["172.19.0.2".parse::<IpAddr>().unwrap()]);
        assert_eq!(dns.uplink, ["192.168.3.1".parse::<IpAddr>().unwrap(), "fe80::1".parse().unwrap()]);
        assert!(parse_dns(TUNNELED, Some(3)).uplink.is_empty());
        assert!(parse_dns(TUNNELED, None).uplink.is_empty());
    }

    #[test]
    fn a_resolver_for_one_domain_is_not_the_systems() {
        let dns = parse_dns("DNS configuration\n\nresolver #1\n  domain   : corp\n  nameserver[0] : 10.0.0.1\n", None);
        assert!(dns.system.is_empty() && dns.uplink.is_empty());
        assert!(parse_dns("No DNS configuration available\n", Some(14)).system.is_empty());
    }
}
