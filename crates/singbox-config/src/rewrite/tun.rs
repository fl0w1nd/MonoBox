//! The tun inbound follows the GUI's switch, not the profile. Off: every tun inbound goes. On:
//! the profile's first tun inbound stays (its tag, and the rules that name it, keep working), or
//! one is added; the others go, since several tun inbounds with `auto_route` replace each other's
//! routes. The kept one gets `auto_route`, the GUI's `strict_route`, `address`, excluded prefixes
//! and DNS mode when set, and loses `interface_name` (macOS only accepts `utunN`), `platform`
//! (system proxy settings are managed outside the core) and `dns_address` (the core only answers DNS on
//! the addresses it derives from `address`).

use std::net::IpAddr;

use serde_json::{Map, Value};

use super::{Context, InboundRef, Report, Rewrite, TunChange, TunFacts, free_tag};
use crate::{APNS_PREFIX, Config, DnsMode, Inbound, TunOverrides};

/// Tag of the tun inbound added to a profile without one; suffixed when the profile uses it.
pub const TUN_TAG: &str = "tun-in";

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let tun = &ctx.overrides.tun;
    let first = config.inbounds.iter().position(|inbound| inbound.kind == "tun").filter(|_| ctx.tun);
    let mut removed = Vec::new();
    for (index, inbound) in config.inbounds.iter().enumerate() {
        if inbound.kind == "tun" && Some(index) != first {
            report.rewrites.push(Rewrite::RemovedTun { inbound: index });
            removed.push(InboundRef { index, tag: inbound.tag.clone() });
        }
    }
    if !ctx.tun {
        config.inbounds.retain(|inbound| inbound.kind != "tun");
        return;
    }

    let kept = match first {
        Some(index) => {
            let changes = set_fields(&mut config.inbounds[index].rest, tun);
            report.rewrites.extend(changes.into_iter().map(|change| Rewrite::TunField { inbound: index, change }));
            index
        }
        None => {
            let tag = free_tag(TUN_TAG, |tag| config.inbounds.iter().any(|inbound| inbound.tag.as_deref() == Some(tag)));
            let mut rest = Map::new();
            set_fields(&mut rest, tun);
            config.inbounds.push(Inbound { kind: "tun".into(), tag: Some(tag), set_system_proxy: None, rest });
            config.inbounds.len() - 1
        }
    };
    let mut index = 0;
    config.inbounds.retain(|inbound| {
        let keep = inbound.kind != "tun" || index == kept;
        index += 1;
        keep
    });
    let inbound = config.inbounds.iter().find(|inbound| inbound.kind == "tun").expect("the kept tun inbound");
    report.facts.tun = Some(TunFacts { removed, local_dns: local_dns(config), ..facts(inbound) });
}

/// A `local` server among `dns.servers`, or no servers at all (the core falls back to `local`).
fn local_dns(config: &Config) -> bool {
    let servers = config.rest.get("dns").and_then(|dns| dns.get("servers")).and_then(Value::as_array);
    match servers {
        Some(servers) if !servers.is_empty() => servers.iter().any(|server| server.get("type").and_then(Value::as_str) == Some("local")),
        _ => true,
    }
}

/// Sets what the kept inbound needs. Returns the changes to values the profile wrote.
fn set_fields(rest: &mut Map<String, Value>, tun: &TunOverrides) -> Vec<TunChange> {
    let mut changes = Vec::new();
    if rest.insert("auto_route".into(), true.into()).is_some_and(|was| was != true) {
        changes.push(TunChange::EnabledAutoRoute);
    }
    if rest.remove("interface_name").is_some() {
        changes.push(TunChange::RemovedInterfaceName);
    }
    if rest.remove("platform").is_some() {
        changes.push(TunChange::RemovedPlatform);
    }
    if rest.remove("dns_address").is_some() {
        changes.push(TunChange::RemovedDnsAddress);
    }
    let was = list(rest.get("address"));
    rest.insert("address".into(), tun.address.clone().into());
    if !was.is_empty() && was != tun.address {
        changes.push(TunChange::ReplacedAddress(tun.address.clone()));
    }
    let mut exclude = list(rest.get("route_exclude_address"));
    for prefix in tun.exclude_address.iter().map(String::as_str).chain(tun.exclude_apns.then_some(APNS_PREFIX)) {
        if !exclude.iter().any(|p| p == prefix) {
            exclude.push(prefix.to_owned());
        }
    }
    if !exclude.is_empty() {
        rest.insert("route_exclude_address".into(), exclude.into());
    }
    if let Some(mode) = tun.dns_mode
        && rest.insert("dns_mode".into(), mode.as_str().into()).is_some_and(|was| was != mode.as_str())
    {
        changes.push(TunChange::ReplacedDnsMode(mode));
    }
    if rest.insert("strict_route".into(), tun.strict_route.into()).is_some_and(|was| was != tun.strict_route) {
        changes.push(TunChange::ReplacedStrictRoute(tun.strict_route));
    }
    changes
}

fn facts(inbound: &Inbound) -> TunFacts {
    let address = list(inbound.rest.get("address"));
    // Unset, the core runs `hijack`.
    let dns_mode = inbound.rest.get("dns_mode").and_then(Value::as_str).and_then(DnsMode::parse).unwrap_or(DnsMode::Hijack);
    let dns_address = if dns_mode == DnsMode::Disabled { Vec::new() } else { dns_address(&address) };
    TunFacts { tag: inbound.tag.clone(), address, dns_mode, dns_address, removed: Vec::new(), local_dns: false }
}

/// The address after the first IPv4 and after the first IPv6 address, where the prefix has room
/// for it: the addresses the core answers DNS on.
pub fn dns_address(address: &[String]) -> Vec<String> {
    let prefixes: Vec<(IpAddr, u8)> = address.iter().filter_map(|text| prefix(text)).collect();
    let first = |v4: bool| prefixes.iter().find(|(address, _)| address.is_ipv4() == v4);
    [first(true), first(false)].into_iter().flatten().filter_map(|&(address, length)| next_in(address, length)).map(|a| a.to_string()).collect()
}

fn prefix(text: &str) -> Option<(IpAddr, u8)> {
    let (address, length) = text.split_once('/')?;
    Some((address.parse().ok()?, length.parse().ok()?))
}

fn next_in(address: IpAddr, length: u8) -> Option<IpAddr> {
    match address {
        IpAddr::V4(v4) => {
            let (bits, next) = (u32::from(v4), u32::from(v4).checked_add(1)?);
            let mask = u32::MAX.checked_shl(32 - u32::from(length.min(32))).unwrap_or(0);
            (next & mask == bits & mask).then(|| IpAddr::V4(next.into()))
        }
        IpAddr::V6(v6) => {
            let (bits, next) = (u128::from(v6), u128::from(v6).checked_add(1)?);
            let mask = u128::MAX.checked_shl(128 - u32::from(length.min(128))).unwrap_or(0);
            (next & mask == bits & mask).then(|| IpAddr::V6(next.into()))
        }
    }
}

/// A sing-box listable: one string or an array of them.
fn list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(one)) => vec![one.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testing::{overrides, rewrite, tun_output as output, tun_rewrite_with as rewrite_with};
    use super::*;
    use crate::{DEFAULT_TUN_ADDRESS, DnsMode};

    #[test]
    fn drops_every_tun_inbound_while_tun_is_off() {
        let (out, rewrites) = rewrite(
            r#"{"inbounds": [
                {"type": "tun", "tag": "tun-in", "address": ["172.19.0.1/30"], "auto_route": true},
                {"type": "mixed", "tag": "mixed-in", "listen_port": 2080},
                {"type": "tun", "address": ["172.20.0.1/30"]}
            ],
            "route": {"rules": [{"inbound": ["tun-in"], "action": "hijack-dns"}]}}"#,
        );
        assert_eq!(
            out["inbounds"],
            json!([
                {"type": "mixed", "tag": "mixed-in", "listen_port": 2080},
                {"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}
            ])
        );
        assert_eq!(out["route"], json!({"rules": [{"inbound": ["tun-in"], "action": "hijack-dns"}]}));
        assert_eq!(rewrites, [Rewrite::RemovedTun { inbound: 0 }, Rewrite::RemovedTun { inbound: 2 }]);
        assert_eq!(rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(), ["remove /inbounds/0", "remove /inbounds/2"]);
    }

    #[test]
    fn keeps_the_first_tun_inbound_and_removes_the_others() {
        let profile = r#"{"inbounds": [
            {"type": "mixed", "tag": "mixed-in", "set_system_proxy": true},
            {"type": "tun", "tag": "tun-a", "address": ["10.10.0.1/30"], "auto_route": true, "mtu": 9000, "stack": "gvisor"},
            {"type": "tun", "tag": "tun-b"},
            {"type": "tun", "tag": "tun-c"}
        ]}"#;
        let output = output(profile, &overrides());
        let out: Value = serde_json::from_str(&output.config.to_json()).unwrap();
        assert_eq!(
            out["inbounds"],
            json!([
                {"type": "mixed", "tag": "mixed-in"},
                {"type": "tun", "tag": "tun-a", "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"], "auto_route": true, "strict_route": true, "mtu": 9000, "stack": "gvisor"},
                {"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}
            ])
        );
        assert_eq!(
            output.report.rewrites,
            [
                Rewrite::DisabledSetSystemProxy { inbound: 0 },
                Rewrite::RemovedTun { inbound: 2 },
                Rewrite::RemovedTun { inbound: 3 },
                Rewrite::TunField { inbound: 1, change: TunChange::ReplacedAddress(DEFAULT_TUN_ADDRESS.map(str::to_owned).to_vec()) },
            ]
        );
        assert_eq!(output.report.rewrites[3].to_string(), r#"replace /inbounds/1/address ["172.19.0.1/30","fdfe:dcba:9876::1/126"]"#);
        let facts = output.report.facts.tun.unwrap();
        assert_eq!(facts.tag.as_deref(), Some("tun-a"));
        assert_eq!(facts.removed, [InboundRef { index: 2, tag: Some("tun-b".into()) }, InboundRef { index: 3, tag: Some("tun-c".into()) }]);
        assert_eq!(facts.address, DEFAULT_TUN_ADDRESS);
        assert_eq!(facts.dns_mode, DnsMode::Hijack);
        assert_eq!(facts.dns_address, ["172.19.0.2", "fdfe:dcba:9876::2"]);
    }

    #[test]
    fn adds_a_tun_inbound_to_a_profile_without_one() {
        let output = output(r#"{"inbounds": [{"type": "http", "tag": "tun-in"}]}"#, &overrides());
        let out: Value = serde_json::from_str(&output.config.to_json()).unwrap();
        assert_eq!(
            out["inbounds"][2],
            json!({"type": "tun", "tag": "tun-in-2", "auto_route": true, "strict_route": true, "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"]})
        );
        assert!(output.report.rewrites.is_empty());
        let facts = output.report.facts.tun.unwrap();
        assert_eq!(facts.dns_address, ["172.19.0.2", "fdfe:dcba:9876::2"]);
    }

    #[test]
    fn records_the_values_of_the_profile_it_replaces() {
        let mut overrides = overrides();
        overrides.tun.dns_mode = Some(DnsMode::Native);
        overrides.tun.address = vec!["10.10.0.1/30".into()];
        let (out, rewrites) = rewrite_with(
            r#"{"inbounds": [{"type": "tun", "auto_route": false, "interface_name": "tun0", "platform": {"http_proxy": {"enabled": true}}, "address": "172.18.0.1/30", "dns_mode": "hijack"}]}"#,
            &overrides,
        );
        assert_eq!(
            out["inbounds"][0],
            json!({"type": "tun", "auto_route": true, "address": ["10.10.0.1/30"], "dns_mode": "native", "strict_route": true})
        );
        assert_eq!(
            rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "replace /inbounds/0/auto_route true",
                "remove /inbounds/0/interface_name",
                "remove /inbounds/0/platform",
                "replace /inbounds/0/address [\"10.10.0.1/30\"]",
                "replace /inbounds/0/dns_mode \"native\"",
            ]
        );
    }

    #[test]
    fn values_the_profile_already_has_are_not_rewrites() {
        let mut overrides = overrides();
        overrides.tun.dns_mode = Some(DnsMode::Disabled);
        let output = output(
            r#"{"inbounds": [{"type": "tun", "auto_route": true, "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"], "dns_mode": "disabled"}]}"#,
            &overrides,
        );
        assert!(output.report.rewrites.is_empty());
        assert_eq!(output.report.facts.tun.unwrap().dns_mode, DnsMode::Disabled);
    }

    #[test]
    fn strict_route_replaces_the_profiles_value_and_only_records_changes() {
        for strict in [true, false] {
            let mut overrides = overrides();
            overrides.tun.strict_route = strict;
            for previous in [None, Some(strict), Some(!strict)] {
                let mut profile = json!({"inbounds": [{"type": "tun"}]});
                if let Some(previous) = previous {
                    profile["inbounds"][0]["strict_route"] = previous.into();
                }
                let (out, rewrites) = rewrite_with(&profile.to_string(), &overrides);
                assert_eq!(out["inbounds"][0]["strict_route"], strict);
                if previous == Some(!strict) {
                    assert_eq!(rewrites, [Rewrite::TunField { inbound: 0, change: TunChange::ReplacedStrictRoute(strict) }]);
                    assert_eq!(rewrites[0].to_string(), format!("replace /inbounds/0/strict_route {strict}"));
                } else {
                    assert!(rewrites.is_empty());
                }
            }
        }
    }

    #[test]
    fn excluded_prefixes_join_the_profiles_own_once() {
        let mut overrides = overrides();
        overrides.tun.exclude_address = vec!["192.168.0.0/16".into(), "10.0.0.0/8".into()];
        overrides.tun.exclude_apns = true;
        let (out, rewrites) = rewrite_with(r#"{"inbounds": [{"type": "tun", "route_exclude_address": "10.0.0.0/8"}]}"#, &overrides);
        assert_eq!(out["inbounds"][0]["route_exclude_address"], json!(["10.0.0.0/8", "192.168.0.0/16", "17.0.0.0/8"]));
        assert!(rewrites.is_empty());
    }

    #[test]
    fn the_profiles_dns_address_goes() {
        let output = output(r#"{"inbounds": [{"type": "tun", "dns_address": ["1.1.1.1"]}]}"#, &overrides());
        let out: Value = serde_json::from_str(&output.config.to_json()).unwrap();
        assert_eq!(out["inbounds"][0].get("dns_address"), None);
        assert_eq!(output.report.rewrites, [Rewrite::TunField { inbound: 0, change: TunChange::RemovedDnsAddress }]);
        assert_eq!(output.report.rewrites[0].to_string(), "remove /inbounds/0/dns_address");
        assert_eq!(output.report.facts.tun.unwrap().dns_address, ["172.19.0.2", "fdfe:dcba:9876::2"]);
    }

    #[test]
    fn notes_a_local_dns_server() {
        let local = |profile: &str| output(profile, &overrides()).report.facts.tun.unwrap().local_dns;
        assert!(local("{}"));
        assert!(local(r#"{"dns": {"servers": []}}"#));
        assert!(local(r#"{"dns": {"servers": [{"type": "https", "server": "1.1.1.1"}, {"type": "local"}]}}"#));
        assert!(!local(r#"{"dns": {"servers": [{"type": "dhcp"}]}}"#));
    }

    #[test]
    fn no_dns_address_with_dns_disabled() {
        let mut overrides = overrides();
        overrides.tun.dns_mode = Some(DnsMode::Disabled);
        let output = output(r#"{"inbounds": [{"type": "tun"}]}"#, &overrides);
        assert!(output.report.facts.tun.unwrap().dns_address.is_empty());
    }

    #[test]
    fn no_dns_address_where_the_prefix_has_no_room() {
        assert_eq!(dns_address(&["172.19.0.3/30".into(), "fd00::1/128".into(), "fd01::1/64".into()]), Vec::<String>::new());
        assert_eq!(dns_address(&["fd01::1/64".into(), "10.0.0.1/24".into()]), ["10.0.0.2", "fd01::2"]);
        assert_eq!(dns_address(&["172.19.0.1/32".into(), "fd01::1/64".into()]), ["fd01::2"]);
    }
}
