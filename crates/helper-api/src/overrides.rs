use singbox_config::{ApiOverrides, DEFAULT_TUN_ADDRESS, DnsMode, Overrides, TunOverrides, is_api_secret, is_prefix, is_web_dashboard_url};

use crate::proto;

impl From<&Overrides> for proto::Overrides {
    fn from(o: &Overrides) -> Self {
        Self {
            proxy_port: o.proxy_port.into(),
            allow_lan: o.allow_lan,
            api_port: o.api.port.into(),
            api_secret: o.api.secret.clone(),
            api_allow_lan: o.api.allow_lan,
            api_allow_origin: o.api.allow_origin.clone(),
            api_allow_private_network: o.api.allow_private_network,
            api_web_dashboard: o.api.web_dashboard,
            api_web_dashboard_url: o.api.web_dashboard_url.clone(),
            tun: Some(proto::TunOverrides {
                address: o.tun.address.clone(),
                route_exclude_address: o.tun.route_exclude_address.clone(),
                exclude_apns: o.tun.exclude_apns,
                strict_route: o.tun.strict_route,
                dns_mode: o.tun.dns_mode.map_or(proto::DnsMode::Unset, proto::DnsMode::from).into(),
            }),
        }
    }
}

impl TryFrom<proto::Overrides> for Overrides {
    type Error = String;

    fn try_from(o: proto::Overrides) -> Result<Self, String> {
        let port = |port: u32| u16::try_from(port).map_err(|_| format!("port {port} out of range"));
        let tun = match o.tun {
            None => TunOverrides::default(),
            Some(tun) => {
                let prefixes = |what: &str, list: &[String]| match list.iter().find(|prefix| !is_prefix(prefix)) {
                    Some(bad) => Err(format!("invalid {what} {bad}")),
                    None => Ok(()),
                };
                prefixes("tun address", &tun.address)?;
                prefixes("route_exclude_address", &tun.route_exclude_address)?;
                let dns_mode = match proto::DnsMode::try_from(tun.dns_mode) {
                    Ok(mode) => dns_mode(mode),
                    Err(_) => return Err(format!("invalid DNS mode {}", tun.dns_mode)),
                };
                TunOverrides {
                    address: if tun.address.is_empty() { DEFAULT_TUN_ADDRESS.map(str::to_owned).to_vec() } else { tun.address },
                    route_exclude_address: tun.route_exclude_address,
                    exclude_apns: tun.exclude_apns,
                    strict_route: tun.strict_route,
                    dns_mode,
                }
            }
        };
        if !is_api_secret(&o.api_secret) {
            return Err("invalid API secret".into());
        }
        if !is_web_dashboard_url(&o.api_web_dashboard_url) {
            return Err(format!("invalid web dashboard URL {}", o.api_web_dashboard_url));
        }
        Ok(Self {
            proxy_port: port(o.proxy_port)?,
            allow_lan: o.allow_lan,
            api: ApiOverrides {
                port: port(o.api_port)?,
                secret: o.api_secret,
                allow_lan: o.api_allow_lan,
                allow_origin: o.api_allow_origin,
                allow_private_network: o.api_allow_private_network,
                web_dashboard: o.api_web_dashboard,
                web_dashboard_url: o.api_web_dashboard_url,
            },
            tun,
        })
    }
}

impl From<DnsMode> for proto::DnsMode {
    fn from(mode: DnsMode) -> Self {
        match mode {
            DnsMode::Disabled => Self::Disabled,
            DnsMode::Native => Self::Native,
            DnsMode::Hijack => Self::Hijack,
        }
    }
}

pub fn dns_mode(mode: proto::DnsMode) -> Option<DnsMode> {
    match mode {
        proto::DnsMode::Unset => None,
        proto::DnsMode::Disabled => Some(DnsMode::Disabled),
        proto::DnsMode::Native => Some(DnsMode::Native),
        proto::DnsMode::Hijack => Some(DnsMode::Hijack),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut overrides = Overrides { proxy_port: 7890, ..Default::default() };
        overrides.api.web_dashboard = true;
        overrides.api.web_dashboard_url = "https://dashboard.example/download.zip".into();
        overrides.tun = TunOverrides {
            address: vec!["10.10.0.1/30".into()],
            route_exclude_address: vec!["10.0.0.0/8".into(), "fd00::/8".into()],
            exclude_apns: true,
            strict_route: true,
            dns_mode: Some(DnsMode::Native),
        };
        assert_eq!(Overrides::try_from(proto::Overrides::from(&overrides)).unwrap(), overrides);
        overrides.tun.dns_mode = None;
        overrides.tun.strict_route = false;
        assert_eq!(Overrides::try_from(proto::Overrides::from(&overrides)).unwrap(), overrides);
    }

    #[test]
    fn a_start_without_tun_settings_has_the_defaults() {
        assert_eq!(Overrides::try_from(proto::Overrides::default()).unwrap().tun, TunOverrides::default());
    }

    #[test]
    fn invalid_values_are_named() {
        let tun = |tun: proto::TunOverrides| Overrides::try_from(proto::Overrides { tun: Some(tun), ..Default::default() }).unwrap_err();
        let exclude = |prefix: &str| vec![prefix.to_owned()];
        assert_eq!(tun(proto::TunOverrides { address: exclude("172.19.0.1"), ..Default::default() }), "invalid tun address 172.19.0.1");
        assert_eq!(tun(proto::TunOverrides { route_exclude_address: exclude("10.0.0.0/33"), ..Default::default() }), "invalid route_exclude_address 10.0.0.0/33");
        assert_eq!(tun(proto::TunOverrides { dns_mode: 9, ..Default::default() }), "invalid DNS mode 9");
        let secret = Overrides::try_from(proto::Overrides { api_secret: "密钥".into(), ..Default::default() }).unwrap_err();
        assert_eq!(secret, "invalid API secret");
        let port = Overrides::try_from(proto::Overrides { proxy_port: 70000, ..Default::default() }).unwrap_err();
        assert_eq!(port, "port 70000 out of range");
        for url in ["ftp://host/dashboard.zip", "dashboard.zip", "https://", "http:/host/file", "https:///file", " https://host/file "] {
            let overrides = proto::Overrides { api_web_dashboard_url: url.into(), ..Default::default() };
            assert_eq!(Overrides::try_from(overrides).unwrap_err(), format!("invalid web dashboard URL {url}"));
        }
    }
}
