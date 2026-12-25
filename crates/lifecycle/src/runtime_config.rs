use singbox_config::rewrite::{self, Context, Output};
use singbox_config::{Config, DnsMode, Overrides};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortKind {
    Proxy,
    Api,
}

impl std::fmt::Display for PortKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PortKind::Proxy => "proxy",
            PortKind::Api => "API",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortUnavailable {
    pub kind: PortKind,
    pub port: u16,
    pub suggested: Option<u16>,
}

pub fn unavailable_ports(config: &Config, overrides: &Overrides, free: impl Fn(u16, bool) -> bool) -> Vec<PortUnavailable> {
    let wanted = [(PortKind::Proxy, overrides.proxy_port, overrides.allow_lan), (PortKind::Api, overrides.api.port, overrides.api.allow_lan)];
    let mut taken: Vec<u16> = config.listen_ports(overrides).collect();
    let mut unavailable = Vec::new();
    for (kind, port, lan) in wanted {
        if taken.contains(&port) || !free(port, lan) {
            let suggested = (port..=u16::MAX)
                .skip(1)
                .find(|p| !taken.contains(p) && !wanted.iter().any(|w| w.1 == *p) && free(*p, lan));
            taken.extend(suggested);
            unavailable.push(PortUnavailable { kind, port, suggested });
        }
        taken.push(port);
    }
    unavailable
}

pub fn generate(config: Config, overrides: &Overrides, tun: bool) -> Result<Output, String> {
    let output = rewrite::apply(config, &Context { overrides, tun });
    if output.report.facts.tun.as_ref().is_some_and(|tun| tun.dns_mode != DnsMode::Disabled && tun.dns_address.is_empty()) {
        return Err("the tun inbound's addresses leave no DNS address".into());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use singbox_config::ApiOverrides;

    use super::*;

    fn overrides(proxy_port: u16, api_port: u16) -> Overrides {
        Overrides { proxy_port, api: ApiOverrides { port: api_port, ..Default::default() }, ..Default::default() }
    }

    fn listening(ports: &[u16]) -> Config {
        let inbounds: Vec<_> = ports.iter().map(|port| serde_json::json!({ "type": "mixed", "listen_port": port })).collect();
        Config::parse(&serde_json::json!({ "inbounds": inbounds }).to_string()).unwrap()
    }

    fn unavailable(overrides: &Overrides, own: &[u16], free: impl Fn(u16, bool) -> bool) -> Vec<PortUnavailable> {
        unavailable_ports(&listening(own), overrides, free)
    }

    fn proxy(port: u16, suggested: Option<u16>) -> PortUnavailable {
        PortUnavailable { kind: PortKind::Proxy, port, suggested }
    }

    fn api(port: u16, suggested: Option<u16>) -> PortUnavailable {
        PortUnavailable { kind: PortKind::Api, port, suggested }
    }

    #[test]
    fn free_ports_are_not_reported() {
        assert!(unavailable(&overrides(7890, 9090), &[], |_, _| true).is_empty());
    }

    #[test]
    fn a_port_that_cannot_be_bound_is_reported_with_the_next_free_one() {
        let busy = [7890, 7891];
        assert_eq!(unavailable(&overrides(7890, 9090), &[], |p, _| !busy.contains(&p)), [proxy(7890, Some(7892))]);
    }

    #[test]
    fn the_lan_setting_of_each_port_is_probed() {
        let lan = Overrides { allow_lan: true, ..overrides(7890, 9090) };
        assert_eq!(unavailable(&lan, &[], |p, lan| !(p == 7890 && lan)), [proxy(7890, Some(7891))]);
    }

    #[test]
    fn suggestions_skip_the_configs_ports_the_wanted_ports_and_each_other() {
        assert_eq!(unavailable(&overrides(7890, 7892), &[7890, 7891], |p, _| p != 7892), [proxy(7890, Some(7893)), api(7892, Some(7894))]);
    }

    #[test]
    fn the_same_port_twice_is_unavailable_the_second_time() {
        assert_eq!(unavailable(&overrides(7890, 7890), &[], |_, _| true), [api(7890, Some(7891))]);
    }

    #[test]
    fn with_no_free_port_up_to_the_last_none_is_suggested() {
        assert_eq!(unavailable(&overrides(u16::MAX, 9090), &[], |p, _| p != u16::MAX), [proxy(u16::MAX, None)]);
        assert_eq!(unavailable(&overrides(65534, 9090), &[], |p, _| p < 65534), [proxy(65534, None)]);
    }
}
