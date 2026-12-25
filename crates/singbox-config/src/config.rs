use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Overrides, listen_address_port};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Json(#[from] serde_json::Error),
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Experimental {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_query_log: Option<Value>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, Error> {
        Ok(serde_json::from_reader(json_comments::StripComments::new(text.as_bytes()))?)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("config serializes")
    }

    pub fn overridden_api_service(&self) -> Option<usize> {
        self.services.iter().position(|service| service.kind == "api")
    }

    pub fn listen_ports(&self, overrides: &Overrides) -> impl Iterator<Item = u16> + '_ {
        let overridden = self.overridden_api_service();
        let services = self.services.iter().enumerate().filter(move |(i, _)| Some(*i) != overridden).map(|(_, s)| &s.rest);
        let own = |api: &str, key: &str| self.experimental.as_ref()?.rest.get(api)?.get(key)?.as_str();
        let controller = Some(overrides.clash_api.external_controller.as_str()).filter(|address| !address.is_empty());
        let experimental = [controller.or_else(|| own("clash_api", "external_controller")), own("v2ray_api", "listen")];
        let experimental = experimental.map(|address| address.and_then(listen_address_port)).into_iter().flatten();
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
        assert_eq!(e.to_string(), "trailing characters at line 3 column 2");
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
        assert_eq!(config.listen_ports(&Overrides::default()).collect::<Vec<_>>(), [2080]);
    }

    #[test]
    fn listen_ports_skip_the_api_service_the_settings_replace() {
        let config = Config::parse(
            r#"{"services": [{"type": "api", "listen_port": 7990}, {"type": "api", "listen_port": 7991}, {"type": "resolved", "listen_port": 53}]}"#,
        )
        .unwrap();
        assert_eq!(config.listen_ports(&Overrides::default()).collect::<Vec<_>>(), [7991, 53]);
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
                config.listen_ports(&Overrides::default()).collect::<Vec<_>>(),
                [2080, 9090, 8080]
            );
        }
    }

    #[test]
    fn listen_ports_take_the_controller_of_the_settings_over_the_profiles() {
        let mut overrides = Overrides::default();
        overrides.clash_api.external_controller = "127.0.0.1:9191".into();
        for profile in ["{}", r#"{"experimental": {"clash_api": {"external_controller": "127.0.0.1:9090"}}}"#] {
            assert_eq!(Config::parse(profile).unwrap().listen_ports(&overrides).collect::<Vec<_>>(), [9191]);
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
            assert!(config.listen_ports(&Overrides::default()).next().is_none(), "{address}");
        }
    }
}
