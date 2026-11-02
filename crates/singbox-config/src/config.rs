use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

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
    pub route: Option<Route>,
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Route {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_interface: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_detect_interface: Option<bool>,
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

    /// The profile's listener ports, except the first `api` service's overridden port.
    pub fn listen_ports(&self) -> impl Iterator<Item = u16> + '_ {
        let overridden = self.services.iter().position(|s| s.kind == "api");
        let services = self.services.iter().enumerate().filter(move |(i, _)| Some(*i) != overridden).map(|(_, s)| &s.rest);
        let experimental = [("clash_api", "external_controller"), ("v2ray_api", "listen")].into_iter().filter_map(|(api, key)| {
            let address = self.experimental.as_ref()?.rest.get(api)?.get(key)?.as_str()?;
            if let Ok(address) = address.parse::<std::net::SocketAddr>() {
                return Some(address.port());
            }
            let (host, port) = address.rsplit_once(':')?;
            if host.contains([':', '[', ']']) {
                return None;
            }
            port.parse().ok()
        });
        self.inbounds.iter().map(|inbound| &inbound.rest).chain(services)
            .filter_map(|rest| rest.get("listen_port")?.as_u64()?.try_into().ok())
            .chain(experimental)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_place() {
        let e = Config::parse("{\n  \"log\": {}\n},").unwrap_err();
        assert_eq!(e.to_string(), "第 3 行第 2 列：trailing characters");
    }

    #[test]
    fn rejects_non_object_and_broken_json() {
        assert!(Config::parse("[]").is_err());
        assert!(Config::parse("{\"inbounds\": [").is_err());
        assert!(Config::parse(r#"{"inbounds": [{"tag": "no type"}]}"#).is_err());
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
    fn listen_ports_include_experimental_api_addresses() {
        for (clash, v2ray) in [
            ("127.0.0.1:9090", "[::1]:8080"),
            ("localhost:9090", "[2001:db8::1]:8080"),
            (":9090", "0.0.0.0:8080"),
        ] {
            let config = Config::parse(
                &serde_json::json!({
                    "inbounds": [{"type": "mixed", "listen_port": 2080}],
                    "experimental": {
                        "clash_api": {"external_controller": clash},
                        "v2ray_api": {"listen": v2ray},
                    },
                })
                .to_string(),
            )
            .unwrap();
            assert_eq!(
                config.listen_ports().collect::<Vec<_>>(),
                [2080, 9090, 8080]
            );
        }
    }

    #[test]
    fn listen_ports_ignore_invalid_experimental_api_addresses() {
        for address in [serde_json::json!(null), serde_json::json!(9090)]
            .into_iter()
            .chain(
                [
                    "",
                    "localhost",
                    "localhost:abc",
                    "localhost:65536",
                    "::1:9090",
                    "[::1]",
                    "[invalid]:9090",
                ]
                .into_iter()
                .map(serde_json::Value::from),
            )
        {
            let config = Config::parse(
                &serde_json::json!({
                    "experimental": {
                        "clash_api": {"external_controller": address},
                        "v2ray_api": {"listen": address},
                    },
                })
                .to_string(),
            )
            .unwrap();
            assert!(config.listen_ports().next().is_none(), "{address}");
        }
    }
}
