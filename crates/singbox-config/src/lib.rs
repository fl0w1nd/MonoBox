//! The parts of a sing-box config that helperd must rewrite before running it, modeled as serde
//! structs. Everything this crate does not model passes through unchanged in the `rest` maps.
//!
//! Rewrites (see docs/research/macos-lifecycle.md §3.2):
//! - drop the profile's own `api` services and inject the one helperd controls,
//! - inject the inbound the system proxy points at (a loopback mixed inbound on a port helperd
//!   picks), so every profile has one on a stable port,
//! - force `set_system_proxy` off: the core's listener would set the system proxy itself, and
//!   helperd owns it and its journal,
//! - drop `log.output`: the core logs to stderr, which helperd captures,
//! - pin `experimental.cache_file.path` into helperd's data directory.

pub mod outline;

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Tag of the `api` service helperd injects.
pub const API_SERVICE_TAG: &str = "gpui-box-api";

/// Tag of the inbound helperd injects for the system proxy; suffixed when the profile uses it.
pub const SYSTEM_PROXY_TAG: &str = "system-proxy";

/// Port of that inbound unless the user prefers another.
pub const DEFAULT_PROXY_PORT: u16 = 7890;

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
    pub api_port: u16,
    pub api_secret: &'a str,
    /// Port of the injected system proxy inbound, on 127.0.0.1.
    pub proxy_port: u16,
    pub cache_file: &'a Path,
}

/// One change made by [`Config::into_runtime`], reported to the GUI so the user knows why the
/// running config differs from the profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rewrite {
    RemovedApiService { tag: Option<String> },
    DisabledSetSystemProxy { inbound: Option<String> },
    RemovedLogOutput { output: String },
    MovedCacheFile { from: Option<String> },
}

impl std::fmt::Display for Rewrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tag = |tag: &Option<String>| tag.as_deref().map(|t| format!(" \"{t}\"")).unwrap_or_default();
        match self {
            Self::RemovedApiService { tag: t } => write!(f, "已移除 api 服务{}", tag(t)),
            Self::DisabledSetSystemProxy { inbound } => {
                write!(f, "入站{}：已关闭 set_system_proxy", tag(inbound))
            }
            Self::RemovedLogOutput { output } => write!(f, "已忽略 log.output \"{output}\""),
            Self::MovedCacheFile { from } => write!(f, "cache_file{} 已改到应用数据目录", tag(from)),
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

    /// The ports the profile's own inbounds listen on.
    pub fn listen_ports(&self) -> impl Iterator<Item = u16> + '_ {
        self.inbounds.iter().filter_map(|inbound| inbound.rest.get("listen_port")?.as_u64()?.try_into().ok())
    }

    /// Applies the rewrites helperd needs and returns what it changed.
    pub fn into_runtime(mut self, runtime: &Runtime) -> (Self, Vec<Rewrite>) {
        let mut rewrites = Vec::new();

        self.services.retain(|service| {
            let is_api = service.kind == "api";
            if is_api {
                rewrites.push(Rewrite::RemovedApiService { tag: service.tag.clone() });
            }
            !is_api
        });
        self.services.push(api_service(runtime));

        for inbound in &mut self.inbounds {
            if inbound.set_system_proxy.take() == Some(true) {
                rewrites.push(Rewrite::DisabledSetSystemProxy { inbound: inbound.tag.clone() });
            }
        }
        let inbound = proxy_inbound(&self.inbounds, runtime.proxy_port);
        self.inbounds.push(inbound);

        if let Some(output) = self.log.as_mut().and_then(|log| log.output.take()) {
            rewrites.push(Rewrite::RemovedLogOutput { output });
        }

        if let Some(cache_file) = self.experimental.as_mut().and_then(|e| e.cache_file.as_mut()) {
            let pinned = runtime.cache_file.to_string_lossy().into_owned();
            if cache_file.path.as_deref() != Some(pinned.as_str()) {
                rewrites.push(Rewrite::MovedCacheFile { from: cache_file.path.take() });
                cache_file.path = Some(pinned);
            }
        }

        (self, rewrites)
    }
}

fn api_service(runtime: &Runtime) -> Service {
    let mut rest = Map::new();
    rest.insert("listen".into(), "127.0.0.1".into());
    rest.insert("listen_port".into(), runtime.api_port.into());
    rest.insert("secret".into(), runtime.api_secret.into());
    Service { kind: "api".into(), tag: Some(API_SERVICE_TAG.into()), rest }
}

fn proxy_inbound(inbounds: &[Inbound], port: u16) -> Inbound {
    let taken = |tag: &str| inbounds.iter().any(|inbound| inbound.tag.as_deref() == Some(tag));
    let tag = (1..)
        .map(|n| if n == 1 { SYSTEM_PROXY_TAG.to_owned() } else { format!("{SYSTEM_PROXY_TAG}-{n}") })
        .find(|tag| !taken(tag))
        .expect("a free tag");
    let mut rest = Map::new();
    rest.insert("listen".into(), "127.0.0.1".into());
    rest.insert("listen_port".into(), port.into());
    Inbound { kind: "mixed".into(), tag: Some(tag), set_system_proxy: None, rest }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn runtime() -> Runtime<'static> {
        Runtime {
            api_port: 40123,
            api_secret: "s3cret",
            proxy_port: 7890,
            cache_file: Path::new("/Library/Application Support/gpui-box/core/cache.db"),
        }
    }

    #[test]
    fn errors_name_the_place() {
        let e = Config::parse("{\n  \"log\": {}\n},").unwrap_err();
        assert_eq!(e.to_string(), "第 3 行第 2 列：trailing characters");
    }

    fn rewrite(profile: &str) -> (Value, Vec<Rewrite>) {
        let (config, rewrites) = Config::parse(profile).unwrap().into_runtime(&runtime());
        (serde_json::from_str(&config.to_json()).unwrap(), rewrites)
    }

    #[test]
    fn minimal_profile_gets_the_api_service_and_the_proxy_inbound() {
        let (out, rewrites) = rewrite(r#"{"outbounds": [{"type": "direct"}]}"#);
        assert_eq!(
            out,
            json!({
                "inbounds": [{"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}],
                "services": [{"type": "api", "tag": "gpui-box-api", "listen": "127.0.0.1", "listen_port": 40123, "secret": "s3cret"}],
                "outbounds": [{"type": "direct"}],
            })
        );
        assert!(rewrites.is_empty());
    }

    #[test]
    fn replaces_profile_api_services_and_keeps_others() {
        let (out, rewrites) = rewrite(
            r#"{"services": [
                {"type": "api", "tag": "remote", "listen": "0.0.0.0", "listen_port": 9090, "dashboard": true},
                {"type": "resolved", "tag": "dns"}
            ]}"#,
        );
        assert_eq!(out["services"][0], json!({"type": "resolved", "tag": "dns"}));
        assert_eq!(out["services"][1]["tag"], "gpui-box-api");
        assert_eq!(out["services"].as_array().unwrap().len(), 2);
        assert_eq!(rewrites, [Rewrite::RemovedApiService { tag: Some("remote".into()) }]);
    }

    #[test]
    fn turns_off_set_system_proxy_and_leaves_the_rest_of_the_inbound() {
        let (out, rewrites) = rewrite(
            r#"{"inbounds": [
                {"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 2080, "set_system_proxy": true},
                {"type": "http", "set_system_proxy": false},
                {"type": "tun", "tag": "tun-in", "address": ["172.19.0.1/30"]}
            ]}"#,
        );
        assert_eq!(
            out["inbounds"],
            json!([
                {"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 2080},
                {"type": "http"},
                {"type": "tun", "tag": "tun-in", "address": ["172.19.0.1/30"]},
                {"type": "mixed", "tag": "system-proxy", "listen": "127.0.0.1", "listen_port": 7890}
            ])
        );
        assert_eq!(rewrites, [Rewrite::DisabledSetSystemProxy { inbound: Some("mixed-in".into()) }]);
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
                Rewrite::MovedCacheFile { from: Some("~/cache.db".into()) },
            ]
        );
    }

    #[test]
    fn cache_file_without_path_is_pinned_too() {
        let (out, rewrites) = rewrite(r#"{"experimental": {"cache_file": {"enabled": true}}}"#);
        assert_eq!(out["experimental"]["cache_file"]["path"], "/Library/Application Support/gpui-box/core/cache.db");
        assert_eq!(rewrites, [Rewrite::MovedCacheFile { from: None }]);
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
