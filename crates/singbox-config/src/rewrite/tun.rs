use std::net::IpAddr;

use serde_json::{Map, Value};

use super::{Context, Report, Rewrite, TunChange, TunFacts, free_tag, list};
use crate::{APNS_PREFIX, Config, DnsMode, Inbound, TunOverrides};

const TUN_TAG: &str = "tun-in";

pub(super) fn apply(config: &mut Config, ctx: &Context, report: &mut Report) {
    let tun = &ctx.overrides.tun;
    let first = config.inbounds.iter().position(|inbound| inbound.kind == "tun").filter(|_| ctx.tun);
    for (index, inbound) in config.inbounds.iter().enumerate() {
        if inbound.kind == "tun" && Some(index) != first {
            report.rewrites.push(Rewrite::RemovedTun { inbound: index });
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
    report.facts.tun = Some(facts(inbound));
}

fn set_fields(rest: &mut Map<String, Value>, tun: &TunOverrides) -> Vec<TunChange> {
    let mut changes = Vec::new();
    if rest.insert("auto_route".into(), true.into()).is_some_and(|was| was != true) {
        changes.push(TunChange::EnabledAutoRoute);
    }
    // On macOS, sing-tun requires an explicit TUN name to use the utunN form.
    if rest.shift_remove("interface_name").is_some() {
        changes.push(TunChange::RemovedInterfaceName);
    }
    if rest.shift_remove("dns_address").is_some() {
        changes.push(TunChange::RemovedDnsAddress);
    }
    let was = list(rest.get("address"));
    rest.insert("address".into(), tun.address.clone().into());
    if !was.is_empty() && was != tun.address {
        changes.push(TunChange::ReplacedAddress(tun.address.clone()));
    }
    let was = list(rest.get("route_exclude_address"));
    let peers = peer_addresses(&tun.address);
    let mut exclude = keep_routed(&was, &peers);
    if exclude != was {
        changes.push(TunChange::ReplacedRouteExcludeAddress(exclude.clone()));
    }
    let added: Vec<String> = tun.route_exclude_address.iter().cloned().chain(tun.exclude_apns.then(|| APNS_PREFIX.to_owned())).collect();
    for prefix in keep_routed(&added, &peers) {
        if !exclude.contains(&prefix) {
            exclude.push(prefix);
        }
    }
    if exclude.is_empty() {
        rest.shift_remove("route_exclude_address");
    } else {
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
    // With auto_route enabled, sing-box defaults an unset dns_mode to hijack.
    let dns_mode = inbound.rest.get("dns_mode").and_then(Value::as_str).and_then(DnsMode::parse).unwrap_or(DnsMode::Hijack);
    let dns_address = if dns_mode == DnsMode::Disabled { Vec::new() } else { peer_addresses(&address).iter().map(IpAddr::to_string).collect() };
    TunFacts { address, dns_mode, dns_address }
}

// sing-tun answers DNS on the successor of the first address of each family and its system stack replies to it, if it fits the prefix.
fn peer_addresses(address: &[String]) -> Vec<IpAddr> {
    let prefixes: Vec<(IpAddr, u32)> = address.iter().filter_map(|text| prefix(text)).collect();
    let first = |v4: bool| prefixes.iter().find(|(address, _)| address.is_ipv4() == v4);
    [first(true), first(false)].into_iter().flatten().filter_map(|&(address, length)| next_in(address, length)).collect()
}

fn keep_routed(excluded: &[String], addresses: &[IpAddr]) -> Vec<String> {
    addresses.iter().fold(excluded.to_vec(), |prefixes, &address| prefixes.iter().flat_map(|text| without(text, address)).collect())
}

fn without(text: &str, hole: IpAddr) -> Vec<String> {
    match prefix(text) {
        Some((address, length)) if same_network(address, hole, length) => {
            let (bits, width) = bits(hole);
            (length + 1..=width).map(|length| format!("{}/{length}", address_of(((bits >> (width - length)) ^ 1) << (width - length), width))).collect()
        }
        _ => vec![text.to_owned()],
    }
}

fn prefix(text: &str) -> Option<(IpAddr, u32)> {
    let (address, length) = text.split_once('/')?;
    Some((address.parse().ok()?, length.parse().ok()?))
}

fn next_in(address: IpAddr, length: u32) -> Option<IpAddr> {
    let (bits, width) = bits(address);
    let next = bits.checked_add(1).filter(|next| next.checked_shr(width).unwrap_or(0) == 0)?;
    Some(address_of(next, width)).filter(|&next| same_network(address, next, length))
}

fn same_network(a: IpAddr, b: IpAddr, length: u32) -> bool {
    let ((a, width), (b, other)) = (bits(a), bits(b));
    width == other && width.checked_sub(length).is_some_and(|host| (a ^ b).checked_shr(host).unwrap_or(0) == 0)
}

fn bits(address: IpAddr) -> (u128, u32) {
    match address {
        IpAddr::V4(v4) => (u32::from(v4).into(), 32),
        IpAddr::V6(v6) => (v6.into(), 128),
    }
}

fn address_of(bits: u128, width: u32) -> IpAddr {
    if width == 32 { IpAddr::V4((bits as u32).into()) } else { IpAddr::V6(bits.into()) }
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
            json!({"type": "tun", "auto_route": true, "platform": {"http_proxy": {"enabled": true}}, "address": ["10.10.0.1/30"], "dns_mode": "native", "strict_route": true})
        );
        assert_eq!(
            rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "replace /inbounds/0/auto_route true",
                "remove /inbounds/0/interface_name",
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
        overrides.tun.route_exclude_address = vec!["192.168.0.0/16".into(), "10.0.0.0/8".into()];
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
    fn no_dns_address_with_dns_disabled() {
        let mut overrides = overrides();
        overrides.tun.dns_mode = Some(DnsMode::Disabled);
        let output = output(r#"{"inbounds": [{"type": "tun"}]}"#, &overrides);
        assert!(output.report.facts.tun.unwrap().dns_address.is_empty());
    }

    #[test]
    fn no_dns_address_where_the_prefix_has_no_room() {
        let dns = |address: &[&str]| peer_addresses(&address.iter().map(ToString::to_string).collect::<Vec<_>>()).iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(dns(&["172.19.0.3/30", "fd00::1/128", "fd01::1/64"]), Vec::<String>::new());
        assert_eq!(dns(&["255.255.255.255/0", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/0"]), Vec::<String>::new());
        assert_eq!(dns(&["fd01::1/64", "10.0.0.1/24"]), ["10.0.0.2", "fd01::2"]);
        assert_eq!(dns(&["172.19.0.1/32", "fd01::1/64"]), ["fd01::2"]);
    }

    fn contains(prefixes: &Value, address: &str) -> bool {
        let address = address.parse().unwrap();
        list(Some(prefixes)).iter().any(|text| prefix(text).is_some_and(|(net, length)| same_network(net, address, length)))
    }

    #[test]
    fn excluded_prefixes_leave_the_tun_peer_addresses_routed() {
        let mut overrides = overrides();
        overrides.tun.route_exclude_address = ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7"].map(str::to_owned).to_vec();
        let (out, rewrites) = rewrite_with(r#"{"inbounds": [{"type": "tun"}]}"#, &overrides);
        let excluded = &out["inbounds"][0]["route_exclude_address"];
        for routed in ["172.19.0.2", "fdfe:dcba:9876::2", "172.15.255.255", "172.32.0.0", "fbff::1", "fe00::1"] {
            assert!(!contains(excluded, routed), "{routed}");
        }
        for direct in ["10.0.0.1", "192.168.1.1", "172.16.0.0", "172.19.0.0", "172.19.0.1", "172.19.0.3", "172.31.255.255", "fc00::", "fdfe:dcba:9876::3", "fdff:ffff::1"] {
            assert!(contains(excluded, direct), "{direct}");
        }
        assert_eq!(excluded.as_array().unwrap().len(), 2 + 20 + 121);
        assert!(rewrites.is_empty());
    }

    #[test]
    fn a_profile_prefix_over_the_tun_peer_address_is_recorded() {
        let mut overrides = overrides();
        overrides.tun.address = vec!["10.0.0.1/30".into()];
        let profile = r#"{"inbounds": [{"type": "tun", "address": ["10.0.0.1/30"], "route_exclude_address": ["10.0.0.0/30", "172.16.0.0/12"]}]}"#;
        let (out, rewrites) = rewrite_with(profile, &overrides);
        let kept = ["10.0.0.0/31", "10.0.0.3/32", "172.16.0.0/12"].map(str::to_owned).to_vec();
        assert_eq!(out["inbounds"][0]["route_exclude_address"], json!(kept));
        assert_eq!(rewrites, [Rewrite::TunField { inbound: 0, change: TunChange::ReplacedRouteExcludeAddress(kept) }]);

        let (out, _) = rewrite_with(r#"{"inbounds": [{"type": "tun", "route_exclude_address": "10.0.0.2/32"}]}"#, &overrides);
        assert_eq!(out["inbounds"][0].get("route_exclude_address"), None);
    }
}
