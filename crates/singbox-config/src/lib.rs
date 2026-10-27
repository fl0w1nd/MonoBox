//! The parts of a sing-box config that helperd must rewrite before running it, modeled as serde
//! structs. Everything this crate does not model passes through unchanged in the `rest` maps.
//!
//! Rewrites:
//! - the GUI's API settings over the profile's first `api` service (its other keys, such as
//!   `dashboard`, stay; `tls` goes, the GUI talks plain HTTP/2), or a new `api` service with them,
//! - inject the inbound the system proxy points at (a mixed inbound on the port the GUI prefers,
//!   or the next free one up), so every profile has one,
//! - drop every `tun` inbound,
//! - force `set_system_proxy` off: the core's listener would set the system proxy itself, and
//!   helperd owns it and its journal,
//! - drop `log.output`: the core logs to stderr, which helperd captures,
//! - pin `experimental.cache_file.path` into helperd's data directory.

pub mod outline;

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Tag of the `api` service helperd adds to a profile without one; suffixed when the profile uses it.
pub const API_SERVICE_TAG: &str = "gpui-box-api";

/// Tag of the inbound helperd injects for the system proxy; suffixed when the profile uses it.
pub const SYSTEM_PROXY_TAG: &str = "system-proxy";

/// Port of that inbound unless the user prefers another.
pub const DEFAULT_PROXY_PORT: u16 = 7890;

/// Port of the `api` service unless the user prefers another.
pub const DEFAULT_API_PORT: u16 = 9090;

/// What the GUI sets in every profile it starts: the inbound the system proxy points at, and the
/// `api` service. With the ports preferred (0: the default) in a Start, as bound in a status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overrides {
    pub proxy_port: u16,
    /// Listen on every interface, not only 127.0.0.1.
    pub proxy_lan: bool,
    pub api: ApiOverrides,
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

impl ApiOverrides {
    /// The keys of an `api` service these set; every one of them, so the profile's own go.
    fn keys(&self) -> Map<String, Value> {
        let mut keys = Map::new();
        keys.insert("listen".into(), listen(self.lan).into());
        keys.insert("listen_port".into(), self.port.into());
        keys.insert("secret".into(), self.secret.clone().into());
        if !self.allow_origin.is_empty() {
            keys.insert("access_control_allow_origin".into(), self.allow_origin.clone().into());
        }
        if self.allow_private_network {
            keys.insert("access_control_allow_private_network".into(), true.into());
        }
        keys
    }
}

/// Keys of an `api` service the GUI owns, whether or not it sets them.
const API_KEYS: [&str; 5] = ["listen", "listen_port", "secret", "access_control_allow_origin", "access_control_allow_private_network"];

fn listen(lan: bool) -> &'static str {
    if lan { "0.0.0.0" } else { "127.0.0.1" }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", describe(.0))]
    Json(#[from] serde_json::Error),
}

/// `trailing characters at line 21 column 2` -> `第 21 行第 2 列：trailing characters`.
fn describe(e: &serde_json::Error) -> String {
    let text = e.to_string();
    if e.line() == 0 {
        return format!("配置有误：{text}");
    }
    let message = text.strip_suffix(&format!(" at line {} column {}", e.line(), e.column())).unwrap_or(&text);
    format!("第 {} 行第 {} 列：{message}", e.line(), e.column())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<Log>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inbounds: Vec<Inbound>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<Service>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experimental: Option<Experimental>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Log {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inbound {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_system_proxy: Option<bool>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Service {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Experimental {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_file: Option<CacheFile>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// What helperd decides per process start.
#[derive(Debug, Clone)]
pub struct Runtime<'a> {
    /// With the ports helperd picked and the secret set.
    pub overrides: &'a Overrides,
    pub cache_file: &'a Path,
}

/// One change made by [`Config::into_runtime`], reported to the GUI so the user knows why the
/// running config differs from the profile. Indices are the profile's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rewrite {
    RemovedApiTls { service: usize },
    RemovedTun { inbound: usize },
    DisabledSetSystemProxy { inbound: usize },
    RemovedLogOutput { output: String },
    MovedCacheFile { from: Option<String>, to: String },
}

/// One JSON Patch (RFC 6902) operation per change, at a JSON Pointer into the profile:
/// `remove /inbounds/0`, `replace /experimental/cache_file/path "/…/cache.db"`.
impl std::fmt::Display for Rewrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RemovedApiTls { service } => write!(f, "remove /services/{service}/tls"),
            Self::RemovedTun { inbound } => write!(f, "remove /inbounds/{inbound}"),
            Self::DisabledSetSystemProxy { inbound } => write!(f, "remove /inbounds/{inbound}/set_system_proxy"),
            Self::RemovedLogOutput { .. } => write!(f, "remove /log/output"),
            Self::MovedCacheFile { from, to } => {
                let op = if from.is_some() { "replace" } else { "add" };
                write!(f, "{op} /experimental/cache_file/path {}", Value::from(to.as_str()))
            }
        }
    }
}

impl Config {
    /// Parses a profile. Comments are accepted, as sing-box itself accepts them.
    pub fn parse(text: &str) -> Result<Self, Error> {
        Ok(serde_json::from_reader(json_comments::StripComments::new(text.as_bytes()))?)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("config serializes")
    }

    /// `text` re-indented, keys in their order; comments are dropped.
    pub fn pretty(text: &str) -> Result<String, Error> {
        let value: Value = serde_json::from_reader(json_comments::StripComments::new(text.as_bytes()))?;
        Ok(serde_json::to_string_pretty(&value).expect("value serializes") + "\n")
    }

    /// The ports the profile's own inbounds and services listen on, except the `api` service the
    /// GUI's settings go over.
    pub fn listen_ports(&self) -> impl Iterator<Item = u16> + '_ {
        let overridden = self.services.iter().position(|s| s.kind == "api");
        let services = self.services.iter().enumerate().filter(move |(i, _)| Some(*i) != overridden).map(|(_, s)| &s.rest);
        self.inbounds.iter().map(|inbound| &inbound.rest).chain(services).filter_map(|rest| rest.get("listen_port")?.as_u64()?.try_into().ok())
    }

    /// Applies the rewrites helperd needs and returns what it changed.
    pub fn into_runtime(mut self, runtime: &Runtime) -> (Self, Vec<Rewrite>) {
        let mut rewrites = Vec::new();

        let api = runtime.overrides.api.keys();
        match self.services.iter_mut().enumerate().find(|(_, service)| service.kind == "api") {
            Some((index, service)) => {
                for key in API_KEYS {
                    service.rest.remove(key);
                }
                if service.rest.remove("tls").is_some() {
                    rewrites.push(Rewrite::RemovedApiTls { service: index });
                }
                service.rest.extend(api);
            }
            None => {
                let tag = free_tag(API_SERVICE_TAG, |tag| self.services.iter().any(|s| s.tag.as_deref() == Some(tag)));
                self.services.push(Service { kind: "api".into(), tag: Some(tag), rest: api });
            }
        }

        for (index, inbound) in self.inbounds.iter_mut().enumerate() {
            if inbound.kind == "tun" {
                rewrites.push(Rewrite::RemovedTun { inbound: index });
            } else if inbound.set_system_proxy.take() == Some(true) {
                rewrites.push(Rewrite::DisabledSetSystemProxy { inbound: index });
            }
        }
        self.inbounds.retain(|inbound| inbound.kind != "tun");
        let inbound = proxy_inbound(&self.inbounds, runtime.overrides);
        self.inbounds.push(inbound);

        if let Some(output) = self.log.as_mut().and_then(|log| log.output.take()) {
            rewrites.push(Rewrite::RemovedLogOutput { output });
        }

        if let Some(cache_file) = self.experimental.as_mut().and_then(|e| e.cache_file.as_mut()) {
            let pinned = runtime.cache_file.to_string_lossy().into_owned();
            if cache_file.path.as_deref() != Some(pinned.as_str()) {
                rewrites.push(Rewrite::MovedCacheFile { from: cache_file.path.take(), to: pinned.clone() });
                cache_file.path = Some(pinned);
            }
        }

        (self, rewrites)
    }
}

/// `base`, or `base-2`, `base-3`… if taken.
fn free_tag(base: &str, taken: impl Fn(&str) -> bool) -> String {
    (1..).map(|n| if n == 1 { base.to_owned() } else { format!("{base}-{n}") }).find(|tag| !taken(tag)).expect("a free tag")
}

fn proxy_inbound(inbounds: &[Inbound], overrides: &Overrides) -> Inbound {
    let tag = free_tag(SYSTEM_PROXY_TAG, |tag| inbounds.iter().any(|inbound| inbound.tag.as_deref() == Some(tag)));
    let mut rest = Map::new();
    rest.insert("listen".into(), listen(overrides.proxy_lan).into());
    rest.insert("listen_port".into(), overrides.proxy_port.into());
    Inbound { kind: "mixed".into(), tag: Some(tag), set_system_proxy: None, rest }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn overrides() -> Overrides {
        Overrides { proxy_port: 7890, api: ApiOverrides { port: 9090, secret: "s3cret".into(), ..Default::default() }, ..Default::default() }
    }

    fn rewrite_with(profile: &str, overrides: &Overrides) -> (Value, Vec<Rewrite>) {
        let runtime = Runtime { overrides, cache_file: Path::new("/Library/Application Support/gpui-box/core/cache.db") };
        let (config, rewrites) = Config::parse(profile).unwrap().into_runtime(&runtime);
        (serde_json::from_str(&config.to_json()).unwrap(), rewrites)
    }

    #[test]
    fn errors_name_the_place() {
        let e = Config::parse("{\n  \"log\": {}\n},").unwrap_err();
        assert_eq!(e.to_string(), "第 3 行第 2 列：trailing characters");
    }

    fn rewrite(profile: &str) -> (Value, Vec<Rewrite>) {
        rewrite_with(profile, &overrides())
    }

    #[test]
    fn minimal_profile_gets_the_api_service_and_the_proxy_inbound() {
        let (out, rewrites) = rewrite(r#"{"outbounds": [{"type": "direct"}]}"#);
        assert_eq!(
            out,
            json!({
                "inbounds": [{"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}],
                "services": [{"type": "api", "tag": "gpui-box-api", "listen": "127.0.0.1", "listen_port": 9090, "secret": "s3cret"}],
                "outbounds": [{"type": "direct"}],
            })
        );
        assert!(rewrites.is_empty());
    }

    #[test]
    fn settings_go_over_the_first_api_service_and_keep_the_rest_of_it() {
        let (out, rewrites) = rewrite(
            r#"{"services": [
                {"type": "resolved", "tag": "dns"},
                {"type": "api", "tag": "remote", "listen": "0.0.0.0", "listen_port": 7990, "secret": "mine",
                 "access_control_allow_origin": ["*"], "tls": {"enabled": true}, "dashboard": {"enabled": true}},
                {"type": "api", "tag": "second", "listen_port": 7991}
            ]}"#,
        );
        assert_eq!(
            out["services"],
            json!([
                {"type": "resolved", "tag": "dns"},
                {"type": "api", "tag": "remote", "listen": "127.0.0.1", "listen_port": 9090, "secret": "s3cret", "dashboard": {"enabled": true}},
                {"type": "api", "tag": "second", "listen_port": 7991}
            ])
        );
        assert_eq!(rewrites, [Rewrite::RemovedApiTls { service: 1 }]);
        assert_eq!(rewrites[0].to_string(), "remove /services/1/tls");
    }

    #[test]
    fn lan_and_access_settings_reach_both_listeners() {
        let mut overrides = overrides();
        overrides.proxy_lan = true;
        overrides.api.lan = true;
        overrides.api.allow_origin = vec!["*".into()];
        overrides.api.allow_private_network = true;
        let (out, _) = rewrite_with(r#"{"services": [{"type": "resolved", "tag": "gpui-box-api"}]}"#, &overrides);
        assert_eq!(out["inbounds"][0]["listen"], "0.0.0.0");
        assert_eq!(
            out["services"][1],
            json!({"type": "api", "tag": "gpui-box-api-2", "listen": "0.0.0.0", "listen_port": 9090, "secret": "s3cret",
                   "access_control_allow_origin": ["*"], "access_control_allow_private_network": true})
        );
    }

    #[test]
    fn turns_off_set_system_proxy_and_leaves_the_rest_of_the_inbound() {
        let (out, rewrites) = rewrite(
            r#"{"inbounds": [
                {"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 2080, "set_system_proxy": true},
                {"type": "http", "set_system_proxy": false}
            ]}"#,
        );
        assert_eq!(
            out["inbounds"],
            json!([
                {"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 2080},
                {"type": "http"},
                {"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}
            ])
        );
        assert_eq!(rewrites, [Rewrite::DisabledSetSystemProxy { inbound: 0 }]);
        assert_eq!(rewrites[0].to_string(), "remove /inbounds/0/set_system_proxy");
    }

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
    fn drops_log_output_and_pins_cache_file() {
        let (out, rewrites) = rewrite(
            r#"{
                "log": {"level": "info", "output": "box.log", "timestamp": true},
                "experimental": {"cache_file": {"enabled": true, "path": "~/cache.db"}, "clash_api": {"external_controller": "127.0.0.1:9090"}}
            }"#,
        );
        assert_eq!(out["log"], json!({"level": "info", "timestamp": true}));
        assert_eq!(
            out["experimental"],
            json!({
                "cache_file": {"path": "/Library/Application Support/gpui-box/core/cache.db", "enabled": true},
                "clash_api": {"external_controller": "127.0.0.1:9090"}
            })
        );
        assert_eq!(
            rewrites,
            [
                Rewrite::RemovedLogOutput { output: "box.log".into() },
                Rewrite::MovedCacheFile { from: Some("~/cache.db".into()), to: "/Library/Application Support/gpui-box/core/cache.db".into() },
            ]
        );
        assert_eq!(
            rewrites.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["remove /log/output", "replace /experimental/cache_file/path \"/Library/Application Support/gpui-box/core/cache.db\""]
        );
    }

    #[test]
    fn cache_file_without_path_is_pinned_too() {
        let (out, rewrites) = rewrite(r#"{"experimental": {"cache_file": {"enabled": true}}}"#);
        assert_eq!(out["experimental"]["cache_file"]["path"], "/Library/Application Support/gpui-box/core/cache.db");
        assert_eq!(rewrites, [Rewrite::MovedCacheFile { from: None, to: "/Library/Application Support/gpui-box/core/cache.db".into() }]);
        assert_eq!(rewrites[0].to_string(), "add /experimental/cache_file/path \"/Library/Application Support/gpui-box/core/cache.db\"");
    }

    #[test]
    fn proxy_inbound_tag_steps_around_the_profiles_own() {
        let (out, _) = rewrite(r#"{"inbounds": [{"type": "http", "tag": "system-proxy"}, {"type": "socks", "tag": "system-proxy-2"}]}"#);
        assert_eq!(out["inbounds"][2]["tag"], "system-proxy-3");
    }

    #[test]
    fn listen_ports_are_the_profiles_own() {
        let config = Config::parse(r#"{"inbounds": [{"type": "tun"}, {"type": "mixed", "listen_port": 2080}, {"type": "http", "listen_port": "x"}]}"#).unwrap();
        assert_eq!(config.listen_ports().collect::<Vec<_>>(), [2080]);
    }

    #[test]
    fn listen_ports_skip_the_api_service_the_settings_replace() {
        let config = Config::parse(
            r#"{"services": [{"type": "api", "listen_port": 7990}, {"type": "api", "listen_port": 7991}, {"type": "resolved", "listen_port": 53}]}"#,
        )
        .unwrap();
        assert_eq!(config.listen_ports().collect::<Vec<_>>(), [7991, 53]);
    }

    #[test]
    fn accepts_comments_like_sing_box() {
        let (out, _) = rewrite(
            "{\n  // line comment\n  \"route\": {\"final\": \"direct\" /* block */}\n}",
        );
        assert_eq!(out["route"], json!({"final": "direct"}));
    }

    #[test]
    fn rejects_non_object_and_broken_json() {
        assert!(Config::parse("[]").is_err());
        assert!(Config::parse("{\"inbounds\": [").is_err());
        assert!(Config::parse(r#"{"inbounds": [{"tag": "no type"}]}"#).is_err());
    }

    #[test]
    fn unknown_sections_round_trip_unchanged() {
        let profile = json!({
            "dns": {"servers": [{"type": "local", "tag": "local"}], "strategy": "prefer_ipv4"},
            "route": {"rules": [{"action": "sniff"}, {"protocol": "dns", "action": "hijack-dns"}], "auto_detect_interface": true},
            "outbounds": [{"type": "selector", "tag": "proxy", "outbounds": ["a", "b"]}]
        });
        let (out, _) = rewrite(&profile.to_string());
        for key in ["dns", "route", "outbounds"] {
            assert_eq!(out[key], profile[key], "{key}");
        }
    }
}
