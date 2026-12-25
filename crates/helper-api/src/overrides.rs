use std::ops::RangeInclusive;

use singbox_config::{
    ApiOverrides, CACHE_FILE_BUFFER_SIZE_MIB, CACHE_FILE_FLUSH_SECONDS, CacheFileOverrides, ClashApiOverrides, DEFAULT_TUN_ADDRESS, DNS_CACHE_CAPACITY,
    DNS_OPTIMISTIC_TIMEOUT_HOURS, DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS, DNS_QUERY_LOG_SIZE_MIB, DnsCacheMode,
    DnsCacheOverrides, DnsMode, DnsQueryLogOverrides, NatBehavior, Overrides, TUN_MTU, TUN_UDP_NAT_MAX, TUN_UDP_TIMEOUT_SECONDS, TunOverrides,
    WEB_DASHBOARD_UPDATE_HOURS, is_api_secret, is_prefix, is_web_dashboard_url, listen_address_port,
};

use crate::proto;

macro_rules! mirrored {
    ($name:ident, $from_proto:ident { $($variant:ident,)* }) => {
        impl From<$name> for proto::$name {
            fn from(value: $name) -> Self {
                match value {
                    $($name::$variant => Self::$variant,)*
                }
            }
        }

        fn $from_proto(value: i32) -> Result<Option<$name>, String> {
            match proto::$name::try_from(value) {
                Ok(proto::$name::Unset) => Ok(None),
                $(Ok(proto::$name::$variant) => Ok(Some($name::$variant)),)*
                Err(_) => Err(format!("invalid {} {value}", stringify!($name))),
            }
        }
    };
}

mirrored!(DnsMode, dns_mode { Disabled, Native, Hijack, });
mirrored!(NatBehavior, nat_behavior { EndpointIndependent, AddressDependent, AddressAndPortDependent, });
mirrored!(DnsCacheMode, dns_cache_mode { Normal, Optimistic, NeverExpire, Disabled, });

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
            api_web_dashboard_update_hours: o.api.web_dashboard_update_hours,
            api_web_dashboard_http_client: o.api.web_dashboard_http_client.clone(),
            tun: Some(proto::TunOverrides {
                address: o.tun.address.clone(),
                route_exclude_address: o.tun.route_exclude_address.clone(),
                exclude_apns: o.tun.exclude_apns,
                strict_route: o.tun.strict_route,
                dns_mode: o.tun.dns_mode.map_or(proto::DnsMode::Unset, Into::into).into(),
                route_address: o.tun.route_address.clone(),
                route_address_set: o.tun.route_address_set.clone(),
                route_exclude_address_set: o.tun.route_exclude_address_set.clone(),
                mtu: o.tun.mtu,
                udp_timeout_seconds: o.tun.udp_timeout_seconds,
                udp_mapping: o.tun.udp_mapping.map_or(proto::NatBehavior::Unset, Into::into).into(),
                udp_filtering: o.tun.udp_filtering.map_or(proto::NatBehavior::Unset, Into::into).into(),
                udp_nat_max: o.tun.udp_nat_max,
            }),
            dns_cache: Some(proto::DnsCacheOverrides {
                mode: o.dns_cache.mode.map_or(proto::DnsCacheMode::Unset, Into::into).into(),
                optimistic_timeout_hours: o.dns_cache.optimistic_timeout_hours,
                capacity: o.dns_cache.capacity,
            }),
            cache_file: Some(proto::CacheFileOverrides {
                path: o.cache_file.path.clone(),
                store_dns: o.cache_file.store_dns,
                store_fakeip: o.cache_file.store_fakeip,
                buffer_size_mib: o.cache_file.buffer_size_mib,
                flush_interval_seconds: o.cache_file.flush_interval_seconds,
            }),
            unified_delay: o.unified_delay,
            clash_api: Some(proto::ClashApiOverrides {
                external_controller: o.clash_api.external_controller.clone(),
                secret: o.clash_api.secret.clone(),
                default_mode: o.clash_api.default_mode.clone(),
                allow_origin: o.clash_api.allow_origin.clone(),
                allow_private_network: o.clash_api.allow_private_network,
                external_ui: o.clash_api.external_ui.clone(),
                external_ui_download_url: o.clash_api.external_ui_download_url.clone(),
                external_ui_download_detour: o.clash_api.external_ui_download_detour.clone(),
            }),
            dns_query_log: Some(proto::DnsQueryLogOverrides {
                enabled: o.dns_query_log.enabled,
                memory_only: o.dns_query_log.memory_only,
                memory_size: o.dns_query_log.memory_size,
                retention_hours: o.dns_query_log.retention_hours,
                max_size_mib: o.dns_query_log.max_size_mib,
                flush_interval_seconds: o.dns_query_log.flush_interval_seconds,
            }),
        }
    }
}

impl TryFrom<proto::Overrides> for Overrides {
    type Error = String;

    fn try_from(o: proto::Overrides) -> Result<Self, String> {
        Ok(Self {
            proxy_port: port(o.proxy_port)?,
            allow_lan: o.allow_lan,
            api: ApiOverrides {
                port: port(o.api_port)?,
                secret: secret("API secret", o.api_secret)?,
                allow_lan: o.api_allow_lan,
                allow_origin: o.api_allow_origin,
                allow_private_network: o.api_allow_private_network,
                web_dashboard: o.api_web_dashboard,
                web_dashboard_url: url("web dashboard URL", o.api_web_dashboard_url)?,
                web_dashboard_update_hours: optional("web dashboard update interval", o.api_web_dashboard_update_hours, WEB_DASHBOARD_UPDATE_HOURS)?,
                web_dashboard_http_client: o.api_web_dashboard_http_client,
            },
            tun: o.tun.map_or_else(|| Ok(TunOverrides::default()), tun)?,
            dns_cache: o.dns_cache.map_or_else(|| Ok(DnsCacheOverrides::default()), dns_cache)?,
            cache_file: o.cache_file.map_or_else(|| Ok(CacheFileOverrides::default()), cache_file)?,
            unified_delay: o.unified_delay,
            clash_api: o.clash_api.map_or_else(|| Ok(ClashApiOverrides::default()), clash_api)?,
            dns_query_log: o.dns_query_log.map_or_else(|| Ok(DnsQueryLogOverrides::default()), dns_query_log)?,
        })
    }
}

fn port(port: u32) -> Result<u16, String> {
    u16::try_from(port).map_err(|_| format!("port {port} out of range"))
}

fn secret(name: &str, secret: String) -> Result<String, String> {
    if is_api_secret(&secret) { Ok(secret) } else { Err(format!("invalid {name}")) }
}

fn url(name: &str, url: String) -> Result<String, String> {
    if is_web_dashboard_url(&url) { Ok(url) } else { Err(format!("invalid {name} {url}")) }
}

fn within(name: &str, value: u32, range: RangeInclusive<u32>) -> Result<u32, String> {
    if range.contains(&value) { Ok(value) } else { Err(format!("{name} {value} out of range")) }
}

fn optional(name: &str, value: Option<u32>, range: RangeInclusive<u32>) -> Result<Option<u32>, String> {
    value.map(|value| within(name, value, range)).transpose()
}

fn tun(tun: proto::TunOverrides) -> Result<TunOverrides, String> {
    let prefixes = |name: &str, list: Vec<String>| match list.iter().find(|prefix| !is_prefix(prefix)) {
        Some(bad) => Err(format!("invalid {name} {bad}")),
        None => Ok(list),
    };
    let address = prefixes("tun address", tun.address)?;
    Ok(TunOverrides {
        address: if address.is_empty() { DEFAULT_TUN_ADDRESS.map(str::to_owned).to_vec() } else { address },
        route_exclude_address: prefixes("route_exclude_address", tun.route_exclude_address)?,
        exclude_apns: tun.exclude_apns,
        strict_route: tun.strict_route,
        dns_mode: dns_mode(tun.dns_mode)?,
        route_address: prefixes("route_address", tun.route_address)?,
        route_address_set: tun.route_address_set,
        route_exclude_address_set: tun.route_exclude_address_set,
        mtu: optional("MTU", tun.mtu, TUN_MTU)?,
        udp_timeout_seconds: optional("UDP timeout", tun.udp_timeout_seconds, TUN_UDP_TIMEOUT_SECONDS)?,
        udp_mapping: nat_behavior(tun.udp_mapping)?,
        udp_filtering: nat_behavior(tun.udp_filtering)?,
        udp_nat_max: optional("UDP NAT limit", tun.udp_nat_max, TUN_UDP_NAT_MAX)?,
    })
}

fn dns_cache(cache: proto::DnsCacheOverrides) -> Result<DnsCacheOverrides, String> {
    Ok(DnsCacheOverrides {
        mode: dns_cache_mode(cache.mode)?,
        optimistic_timeout_hours: within("optimistic DNS cache timeout", cache.optimistic_timeout_hours, DNS_OPTIMISTIC_TIMEOUT_HOURS)?,
        capacity: optional("DNS cache capacity", cache.capacity, DNS_CACHE_CAPACITY)?,
    })
}

fn cache_file(file: proto::CacheFileOverrides) -> Result<CacheFileOverrides, String> {
    Ok(CacheFileOverrides {
        path: file.path,
        store_dns: file.store_dns,
        store_fakeip: file.store_fakeip,
        buffer_size_mib: optional("cache file buffer size", file.buffer_size_mib, CACHE_FILE_BUFFER_SIZE_MIB)?,
        flush_interval_seconds: optional("cache file flush interval", file.flush_interval_seconds, CACHE_FILE_FLUSH_SECONDS)?,
    })
}

fn clash_api(api: proto::ClashApiOverrides) -> Result<ClashApiOverrides, String> {
    if !api.external_controller.is_empty() && listen_address_port(&api.external_controller).is_none() {
        return Err(format!("invalid Clash API address {}", api.external_controller));
    }
    Ok(ClashApiOverrides {
        external_controller: api.external_controller,
        secret: secret("Clash API secret", api.secret)?,
        default_mode: api.default_mode,
        allow_origin: api.allow_origin,
        allow_private_network: api.allow_private_network,
        external_ui: api.external_ui,
        external_ui_download_url: url("Clash API panel URL", api.external_ui_download_url)?,
        external_ui_download_detour: api.external_ui_download_detour,
    })
}

fn dns_query_log(log: proto::DnsQueryLogOverrides) -> Result<DnsQueryLogOverrides, String> {
    Ok(DnsQueryLogOverrides {
        enabled: log.enabled,
        memory_only: log.memory_only,
        memory_size: within("DNS query log memory size", log.memory_size, DNS_QUERY_LOG_MEMORY_SIZE)?,
        retention_hours: within("DNS query log retention", log.retention_hours, DNS_QUERY_LOG_RETENTION_HOURS)?,
        max_size_mib: within("DNS query log size limit", log.max_size_mib, DNS_QUERY_LOG_SIZE_MIB)?,
        flush_interval_seconds: within("DNS query log flush interval", log.flush_interval_seconds, DNS_QUERY_LOG_FLUSH_SECONDS)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut overrides = Overrides { proxy_port: 7890, ..Default::default() };
        overrides.api.web_dashboard = Some(true);
        overrides.api.allow_private_network = Some(false);
        overrides.api.web_dashboard_url = "https://dashboard.example/download.zip".into();
        overrides.tun = TunOverrides {
            address: vec!["10.10.0.1/30".into()],
            route_exclude_address: vec!["10.0.0.0/8".into(), "fd00::/8".into()],
            exclude_apns: true,
            strict_route: Some(true),
            dns_mode: Some(DnsMode::Native),
            route_address: vec!["0.0.0.0/1".into()],
            route_address_set: vec!["in".into()],
            route_exclude_address_set: vec!["out".into()],
            mtu: Some(1500),
            udp_timeout_seconds: Some(60),
            udp_mapping: Some(NatBehavior::AddressDependent),
            udp_filtering: Some(NatBehavior::AddressAndPortDependent),
            udp_nat_max: Some(4096),
        };
        overrides.api.web_dashboard_update_hours = Some(12);
        overrides.api.web_dashboard_http_client = "client".into();
        overrides.dns_cache = DnsCacheOverrides { mode: Some(DnsCacheMode::Optimistic), optimistic_timeout_hours: 1, capacity: Some(2048) };
        overrides.cache_file =
            CacheFileOverrides { path: "own.db".into(), store_dns: Some(false), store_fakeip: Some(true), buffer_size_mib: Some(2), flush_interval_seconds: Some(3) };
        overrides.unified_delay = Some(false);
        overrides.clash_api = ClashApiOverrides {
            external_controller: "127.0.0.1:9091".into(),
            secret: "clash".into(),
            default_mode: "Global".into(),
            allow_origin: vec!["*".into()],
            allow_private_network: Some(false),
            external_ui: "ui".into(),
            external_ui_download_url: "https://example.com/ui.zip".into(),
            external_ui_download_detour: "direct".into(),
        };
        overrides.dns_query_log = DnsQueryLogOverrides {
            enabled: false,
            memory_only: false,
            memory_size: 2,
            retention_hours: 3,
            max_size_mib: 4,
            flush_interval_seconds: 5,
        };
        assert_eq!(Overrides::try_from(proto::Overrides::from(&overrides)).unwrap(), overrides);
        assert_eq!(Overrides::try_from(proto::Overrides::from(&Overrides::default())).unwrap(), Overrides::default());
        let removed = Overrides {
            api: ApiOverrides { web_dashboard: None, ..Default::default() },
            tun: TunOverrides { strict_route: None, ..Default::default() },
            cache_file: CacheFileOverrides { store_dns: None, ..Default::default() },
            unified_delay: None,
            ..Default::default()
        };
        assert_eq!(Overrides::try_from(proto::Overrides::from(&removed)).unwrap(), removed);
    }

    #[test]
    fn a_start_without_tun_or_dns_query_log_settings_has_the_defaults() {
        let overrides = Overrides::try_from(proto::Overrides::default()).unwrap();
        assert_eq!((overrides.tun, overrides.dns_query_log), (TunOverrides::default(), DnsQueryLogOverrides::default()));
    }

    #[test]
    fn invalid_values_are_named() {
        let tun = |tun: proto::TunOverrides| Overrides::try_from(proto::Overrides { tun: Some(tun), ..Default::default() }).unwrap_err();
        let exclude = |prefix: &str| vec![prefix.to_owned()];
        assert_eq!(tun(proto::TunOverrides { address: exclude("172.19.0.1"), ..Default::default() }), "invalid tun address 172.19.0.1");
        assert_eq!(tun(proto::TunOverrides { route_exclude_address: exclude("10.0.0.0/33"), ..Default::default() }), "invalid route_exclude_address 10.0.0.0/33");
        assert_eq!(tun(proto::TunOverrides { dns_mode: 9, ..Default::default() }), "invalid DnsMode 9");
        let secret = Overrides::try_from(proto::Overrides { api_secret: "密钥".into(), ..Default::default() }).unwrap_err();
        assert_eq!(secret, "invalid API secret");
        let port = Overrides::try_from(proto::Overrides { proxy_port: 70000, ..Default::default() }).unwrap_err();
        assert_eq!(port, "port 70000 out of range");
        for (name, change) in [
            ("memory size 0", (|log| log.memory_size = 0) as fn(&mut proto::DnsQueryLogOverrides)),
            ("memory size 100001", |log| log.memory_size = 100_001),
            ("retention 0", |log| log.retention_hours = 0),
            ("retention 8761", |log| log.retention_hours = 8761),
            ("size limit 0", |log| log.max_size_mib = 0),
            ("flush interval 0", |log| log.flush_interval_seconds = 0),
        ] {
            let mut overrides = proto::Overrides::from(&Overrides::default());
            change(overrides.dns_query_log.as_mut().unwrap());
            assert_eq!(Overrides::try_from(overrides).unwrap_err(), format!("DNS query log {name} out of range"));
        }
        for (message, change) in [
            ("web dashboard update interval 0 out of range", (|o| o.api_web_dashboard_update_hours = Some(0)) as fn(&mut proto::Overrides)),
            ("invalid route_address x", |o| o.tun.as_mut().unwrap().route_address = vec!["x".into()]),
            ("MTU 1279 out of range", |o| o.tun.as_mut().unwrap().mtu = Some(1279)),
            ("MTU 65536 out of range", |o| o.tun.as_mut().unwrap().mtu = Some(65536)),
            ("UDP timeout 0 out of range", |o| o.tun.as_mut().unwrap().udp_timeout_seconds = Some(0)),
            ("invalid NatBehavior 4", |o| o.tun.as_mut().unwrap().udp_mapping = 4),
            ("UDP NAT limit 0 out of range", |o| o.tun.as_mut().unwrap().udp_nat_max = Some(0)),
            ("invalid DnsCacheMode 5", |o| o.dns_cache.as_mut().unwrap().mode = 5),
            ("optimistic DNS cache timeout 0 out of range", |o| o.dns_cache.as_mut().unwrap().optimistic_timeout_hours = 0),
            ("DNS cache capacity 1023 out of range", |o| o.dns_cache.as_mut().unwrap().capacity = Some(1023)),
            ("cache file buffer size 1025 out of range", |o| o.cache_file.as_mut().unwrap().buffer_size_mib = Some(1025)),
            ("cache file flush interval 0 out of range", |o| o.cache_file.as_mut().unwrap().flush_interval_seconds = Some(0)),
            ("invalid Clash API address 127.0.0.1", |o| o.clash_api.as_mut().unwrap().external_controller = "127.0.0.1".into()),
            ("invalid Clash API secret", |o| o.clash_api.as_mut().unwrap().secret = "密钥".into()),
            ("invalid Clash API panel URL ui.zip", |o| o.clash_api.as_mut().unwrap().external_ui_download_url = "ui.zip".into()),
        ] {
            let mut overrides = proto::Overrides::from(&Overrides::default());
            change(&mut overrides);
            assert_eq!(Overrides::try_from(overrides).unwrap_err(), message);
        }
        for url in ["ftp://host/dashboard.zip", "dashboard.zip", "https://", "http:/host/file", "https:///file", " https://host/file "] {
            let overrides = proto::Overrides { api_web_dashboard_url: url.into(), ..Default::default() };
            assert_eq!(Overrides::try_from(overrides).unwrap_err(), format!("invalid web dashboard URL {url}"));
        }
    }
}
