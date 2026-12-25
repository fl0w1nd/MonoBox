mod api;
mod dns;
mod dns_query_log;
mod experimental;
mod inbounds;
mod log;
mod route;
mod tun;

use serde_json::{Map, Value};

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
const RULES: [Rule; 8] =
    [api::apply, inbounds::apply, tun::apply, route::apply, dns::apply, log::apply, dns_query_log::apply, experimental::apply];

pub fn apply(mut config: Config, ctx: &Context) -> Output {
    let mut report = Report::default();
    for rule in RULES {
        rule(&mut config, ctx, &mut report);
    }
    Output { config, report }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewrite {
    pub pointer: String,
    pub change: Change,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Replaced(Value),
    ReplacedSecret,
    Removed,
}

impl Rewrite {
    fn replaced(pointer: impl Into<String>, value: impl Into<Value>) -> Self {
        Self { pointer: pointer.into(), change: Change::Replaced(value.into()) }
    }

    fn removed(pointer: impl Into<String>) -> Self {
        Self { pointer: pointer.into(), change: Change::Removed }
    }
}

impl std::fmt::Display for Rewrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pointer = &self.pointer;
        match &self.change {
            Change::Replaced(value) => write!(f, "replace {pointer} {value}"),
            Change::ReplacedSecret => write!(f, "replace {pointer}"),
            Change::Removed => write!(f, "remove {pointer}"),
        }
    }
}

struct Object<'a> {
    fields: &'a mut Map<String, Value>,
    pointer: String,
    rewrites: &'a mut Vec<Rewrite>,
}

impl Object<'_> {
    fn set(&mut self, key: &str, value: impl Into<Value>) {
        let value = value.into();
        if self.write(key, value.clone()) {
            self.rewrites.push(Rewrite::replaced(self.pointer_to(key), value));
        }
    }

    fn set_secret(&mut self, key: &str, value: &str) {
        if self.write(key, value.into()) {
            self.rewrites.push(Rewrite { pointer: self.pointer_to(key), change: Change::ReplacedSecret });
        }
    }

    fn remove(&mut self, key: &str) {
        if self.fields.shift_remove(key).is_some() {
            self.rewrites.push(Rewrite::removed(self.pointer_to(key)));
        }
    }

    fn write(&mut self, key: &str, value: Value) -> bool {
        let same = |was: &Value| if value.is_array() { list(Some(was)) == list(Some(&value)) } else { *was == value };
        let replaces = self.fields.get(key).is_some_and(|was| is_set(was) && !same(was));
        self.fields.insert(key.to_owned(), value);
        replaces
    }

    fn pointer_to(&self, key: &str) -> String {
        format!("{}/{key}", self.pointer)
    }
}

fn is_set(value: &Value) -> bool {
    !value.is_null() && value.as_array().is_none_or(|items| !items.is_empty())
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
                "services": [{"type": "api", "tag": "monobox-api", "listen": "127.0.0.1", "listen_port": 9090, "secret": "s3cret", "dashboard": {"enabled": true}}],
                "outbounds": [{"type": "direct"}],
                "experimental": {"dns_query_log": {"enabled": true, "memory_only": true, "memory_size": 1000}, "cache_file": {"enabled": true, "store_dns": true}, "unified_delay": {"enabled": true}},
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
            "experimental": {"cache_file": {"enabled": true, "path": "~/cache.db", "store_dns": true}}
        });
        let (out, rewrites) = rewrite(&profile.to_string());
        assert!(rewrites.is_empty());
        for key in ["dns", "route", "outbounds"] {
            assert_eq!(out[key], profile[key], "{key}");
        }
        assert_eq!(out["experimental"]["cache_file"], profile["experimental"]["cache_file"]);
    }
}
