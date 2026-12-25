mod api;
mod dns_query_log;
mod inbounds;
mod log;
mod route;
mod tun;

use serde_json::Value;

use crate::{Config, DnsMode, Overrides};

#[derive(Debug, Clone)]
pub struct Context<'a> {
    pub overrides: &'a Overrides,
    pub tun: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub rewrites: Vec<Rewrite>,
    pub facts: Facts,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub tun: Option<TunFacts>,
    pub web_dashboard: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunFacts {
    pub address: Vec<String>,
    pub dns_mode: DnsMode,
    pub dns_address: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub config: Config,
    pub report: Report,
}

type Rule = fn(&mut Config, &Context, &mut Report);

// With preserve_order enabled, serde_json's Map::remove swaps in the last entry.
const RULES: [Rule; 6] = [api::apply, inbounds::apply, tun::apply, route::apply, log::apply, dns_query_log::apply];

pub fn apply(mut config: Config, ctx: &Context) -> Output {
    let mut report = Report::default();
    for rule in RULES {
        rule(&mut config, ctx, &mut report);
    }
    Output { config, report }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rewrite {
    RemovedApiTls { service: usize },
    ApiField { service: usize, change: ApiChange },
    RemovedTun { inbound: usize },
    TunField { inbound: usize, change: TunChange },
    EnabledAutoDetectInterface,
    DisabledSetSystemProxy { inbound: usize },
    RemovedLogOutput,
    RemovedLogTimestamp,
    ReplacedDnsQueryLog(Value),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiChange {
    ReplacedListen(String),
    ReplacedListenPort(u16),
    ReplacedSecret,
    ReplacedAllowOrigin(Vec<String>),
    RemovedAllowOrigin,
    EnabledAllowPrivateNetwork,
    RemovedAllowPrivateNetwork,
    ReplacedDashboard(Value),
    EnabledDashboard,
    ReplacedDashboardDownloadUrl(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunChange {
    EnabledAutoRoute,
    RemovedInterfaceName,
    ReplacedAddress(Vec<String>),
    ReplacedDnsMode(DnsMode),
    ReplacedStrictRoute(bool),
    RemovedDnsAddress,
    ReplacedRouteExcludeAddress(Vec<String>),
}

impl std::fmt::Display for Rewrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RemovedApiTls { service } => write!(f, "remove /services/{service}/tls"),
            Self::ApiField { service, change } => match change {
                ApiChange::ReplacedListen(listen) => write!(f, "replace /services/{service}/listen {}", Value::from(listen.as_str())),
                ApiChange::ReplacedListenPort(port) => write!(f, "replace /services/{service}/listen_port {port}"),
                ApiChange::ReplacedSecret => write!(f, "replace /services/{service}/secret"),
                ApiChange::ReplacedAllowOrigin(origins) => {
                    write!(f, "replace /services/{service}/access_control_allow_origin {}", Value::from(origins.clone()))
                }
                ApiChange::RemovedAllowOrigin => write!(f, "remove /services/{service}/access_control_allow_origin"),
                ApiChange::EnabledAllowPrivateNetwork => write!(f, "replace /services/{service}/access_control_allow_private_network true"),
                ApiChange::RemovedAllowPrivateNetwork => write!(f, "remove /services/{service}/access_control_allow_private_network"),
                ApiChange::ReplacedDashboard(value) => write!(f, "replace /services/{service}/dashboard {value}"),
                ApiChange::EnabledDashboard => write!(f, "replace /services/{service}/dashboard/enabled true"),
                ApiChange::ReplacedDashboardDownloadUrl(url) => {
                    write!(f, "replace /services/{service}/dashboard/download_url {}", Value::from(url.as_str()))
                }
            },
            Self::RemovedTun { inbound } => write!(f, "remove /inbounds/{inbound}"),
            Self::TunField { inbound, change } => match change {
                TunChange::EnabledAutoRoute => write!(f, "replace /inbounds/{inbound}/auto_route true"),
                TunChange::RemovedInterfaceName => write!(f, "remove /inbounds/{inbound}/interface_name"),
                TunChange::ReplacedAddress(address) => write!(f, "replace /inbounds/{inbound}/address {}", Value::from(address.clone())),
                TunChange::ReplacedDnsMode(mode) => write!(f, "replace /inbounds/{inbound}/dns_mode \"{}\"", mode.as_str()),
                TunChange::ReplacedStrictRoute(value) => write!(f, "replace /inbounds/{inbound}/strict_route {value}"),
                TunChange::ReplacedRouteExcludeAddress(prefixes) => {
                    write!(f, "replace /inbounds/{inbound}/route_exclude_address {}", Value::from(prefixes.clone()))
                }
                TunChange::RemovedDnsAddress => write!(f, "remove /inbounds/{inbound}/dns_address"),
            },
            Self::EnabledAutoDetectInterface => write!(f, "replace /route/auto_detect_interface true"),
            Self::DisabledSetSystemProxy { inbound } => write!(f, "remove /inbounds/{inbound}/set_system_proxy"),
            Self::RemovedLogOutput => write!(f, "remove /log/output"),
            Self::RemovedLogTimestamp => write!(f, "remove /log/timestamp"),
            Self::ReplacedDnsQueryLog(options) => write!(f, "replace /experimental/dns_query_log {options}"),
        }
    }
}

fn free_tag(base: &str, taken: impl Fn(&str) -> bool) -> String {
    (1..).map(|n| if n == 1 { base.to_owned() } else { format!("{base}-{n}") }).find(|tag| !taken(tag)).expect("a free tag")
}

fn listen(lan: bool) -> &'static str {
    if lan { "0.0.0.0" } else { "127.0.0.1" }
}

fn list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(one)) => vec![one.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use serde_json::Value;

    use super::{Context, Output, Rewrite, apply};
    use crate::{ApiOverrides, Config, Overrides};

    pub fn overrides() -> Overrides {
        Overrides { proxy_port: 7890, api: ApiOverrides { port: 9090, secret: "s3cret".into(), ..Default::default() }, ..Default::default() }
    }

    pub fn output(profile: &str, overrides: &Overrides) -> Output {
        apply(Config::parse(profile).unwrap(), &Context { overrides, tun: false })
    }

    pub fn tun_output(profile: &str, overrides: &Overrides) -> Output {
        apply(Config::parse(profile).unwrap(), &Context { overrides, tun: true })
    }

    pub fn rewrite_with(profile: &str, overrides: &Overrides) -> (Value, Vec<Rewrite>) {
        split(output(profile, overrides))
    }

    pub fn tun_rewrite_with(profile: &str, overrides: &Overrides) -> (Value, Vec<Rewrite>) {
        split(tun_output(profile, overrides))
    }

    fn split(output: Output) -> (Value, Vec<Rewrite>) {
        (serde_json::from_str(&output.config.to_json()).unwrap(), output.report.rewrites)
    }

    pub fn rewrite(profile: &str) -> (Value, Vec<Rewrite>) {
        rewrite_with(profile, &overrides())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::testing::rewrite;

    #[test]
    fn minimal_profile_gets_the_api_service_and_the_proxy_inbound() {
        let (out, rewrites) = rewrite(r#"{"outbounds": [{"type": "direct"}]}"#);
        assert_eq!(
            out,
            json!({
                "inbounds": [{"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}],
                "services": [{"type": "api", "tag": "monobox-api", "listen": "127.0.0.1", "listen_port": 9090, "secret": "s3cret"}],
                "outbounds": [{"type": "direct"}],
                "experimental": {"dns_query_log": {"enabled": true, "memory_only": true, "memory_size": 1000}},
            })
        );
        assert!(rewrites.is_empty());
    }

    #[test]
    fn accepts_comments_like_sing_box() {
        let (out, _) = rewrite("{\n  // line comment\n  \"route\": {\"final\": \"direct\" /* block */}\n}");
        assert_eq!(out["route"], json!({"final": "direct"}));
    }

    #[test]
    fn unknown_sections_round_trip_unchanged() {
        let profile = json!({
            "dns": {"servers": [{"type": "local", "tag": "local"}], "strategy": "prefer_ipv4"},
            "route": {"rules": [{"action": "sniff"}, {"protocol": "dns", "action": "hijack-dns"}], "auto_detect_interface": true},
            "outbounds": [{"type": "selector", "tag": "proxy", "outbounds": ["a", "b"]}],
            "experimental": {"cache_file": {"enabled": true, "path": "~/cache.db"}}
        });
        let (out, rewrites) = rewrite(&profile.to_string());
        assert!(rewrites.is_empty());
        for key in ["dns", "route", "outbounds"] {
            assert_eq!(out[key], profile[key], "{key}");
        }
        assert_eq!(out["experimental"]["cache_file"], profile["experimental"]["cache_file"]);
    }
}
