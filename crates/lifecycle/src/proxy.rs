//! The system proxy: every service's `Proxies` pointed at the inbound helperd injects.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::service_settings::{Dict, Setting};
use crate::supervisor::Status;

/// Host that APNs exclusion adds to the bypass list.
pub const APNS_HOST: &str = "push.apple.com";

pub struct Proxies;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
}

/// What "system proxy on" means: HTTP (used for HTTP and HTTPS) and/or SOCKS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxySpec {
    pub http: Option<Endpoint>,
    pub socks: Option<Endpoint>,
    /// Added to the bypass list, after the entries it has.
    #[serde(default)]
    pub exceptions: Vec<String>,
}

impl ProxySpec {
    /// HTTP, HTTPS and SOCKS all on the mixed inbound at 127.0.0.1:`port`.
    pub fn mixed(port: u16) -> Self {
        let endpoint = Endpoint { host: "127.0.0.1".into(), port };
        Self { http: Some(endpoint.clone()), socks: Some(endpoint), exceptions: Vec::new() }
    }
}

impl Setting for Proxies {
    const ENTITY: &'static str = "Proxies";
    const LABEL: &'static str = "系统代理";
    /// An endpoint is only meaningful with its enable flag.
    const GROUPS: &'static [&'static [&'static str]] = &[
        &["HTTPEnable", "HTTPProxy", "HTTPPort"],
        &["HTTPSEnable", "HTTPSProxy", "HTTPSPort"],
        &["SOCKSEnable", "SOCKSProxy", "SOCKSPort"],
        &["ProxyAutoConfigEnable"],
        &["ProxyAutoDiscoveryEnable"],
        &["ExceptionsList"],
    ];
    type Spec = ProxySpec;

    fn apply(original: &Dict, spec: &ProxySpec) -> Dict {
        let mut dict = original.clone();
        let mut set = |key: &str, value: Value| {
            dict.insert(key.to_owned(), value);
        };
        if let Some(http) = &spec.http {
            for prefix in ["HTTP", "HTTPS"] {
                set(&format!("{prefix}Enable"), 1.into());
                set(&format!("{prefix}Proxy"), http.host.clone().into());
                set(&format!("{prefix}Port"), http.port.into());
            }
        }
        if let Some(socks) = &spec.socks {
            set("SOCKSEnable", 1.into());
            set("SOCKSProxy", socks.host.clone().into());
            set("SOCKSPort", socks.port.into());
        }
        let mut exceptions: Vec<Value> = original.get("ExceptionsList").and_then(Value::as_array).cloned().unwrap_or_default();
        let missing: Vec<&String> = spec.exceptions.iter().filter(|e| !exceptions.iter().any(|x| x.as_str() == Some(e.as_str()))).collect();
        if !missing.is_empty() {
            exceptions.extend(missing.into_iter().map(|e| Value::from(e.as_str())));
            set("ExceptionsList", exceptions.into());
        }
        // PAC and auto-discovery would take precedence over the manual proxy.
        for key in ["ProxyAutoConfigEnable", "ProxyAutoDiscoveryEnable"] {
            if original.get(key).and_then(Value::as_i64) == Some(1) {
                set(key, 0.into());
            }
        }
        dict
    }

    fn restore_target(original: &Dict, spec: &ProxySpec) -> Dict {
        let mut target = original.clone();
        let ports: Vec<_> = [&spec.http, &spec.socks].into_iter().flatten().map(|e| u64::from(e.port)).collect();
        for prefix in ["HTTP", "HTTPS", "SOCKS"] {
            if original.get(&format!("{prefix}Proxy")).and_then(Value::as_str) == Some("127.0.0.1")
                && original.get(&format!("{prefix}Port")).and_then(Value::as_u64).is_some_and(|p| ports.contains(&p))
            {
                target.insert(format!("{prefix}Enable"), 0.into());
            }
        }
        target
    }

    /// The switch on and the core's proxy inbound bound; APNs bypass the proxy when excluded.
    fn desired_settings(status: &Status) -> Option<ProxySpec> {
        let overrides = status.overrides.as_ref().filter(|_| status.desired_switches.enable_system_proxy)?;
        let mut spec = ProxySpec::mixed(overrides.proxy_port);
        if overrides.tun.exclude_apns {
            spec.exceptions.push(APNS_HOST.into());
        }
        Some(spec)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::service_settings::testing::{FakeStore, MemJournal};
    use crate::service_settings::Controller;

    fn spec() -> ProxySpec {
        ProxySpec::mixed(2080)
    }

    /// Wi-Fi as macOS 27 leaves it untouched; Ethernet with leftovers from another client and PAC on.
    fn machine() -> FakeStore {
        FakeStore::with(&[
            ("wifi", "Wi-Fi", json!({"ExceptionsList": [""]})),
            (
                "eth",
                "Ethernet",
                json!({
                    "ExceptionsList": ["*.local"], "HTTPEnable": 0, "HTTPProxy": "127.0.0.1", "HTTPPort": 7890,
                    "ProxyAutoConfigEnable": 1, "ProxyAutoConfigURLString": "http://wpad/proxy.pac"
                }),
            ),
        ])
    }

    #[test]
    fn applied_settings_turn_off_pac_and_keep_unrelated_keys() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Controller::<Proxies, _, _>::new(&mut store, &mut journal).enable(&spec()).unwrap();
        let eth = store.dict("eth");
        assert_eq!(eth["HTTPEnable"], 1);
        assert_eq!(eth["HTTPPort"], 2080);
        assert_eq!(eth["HTTPSProxy"], "127.0.0.1");
        assert_eq!(eth["SOCKSEnable"], 1);
        assert_eq!(eth["ProxyAutoConfigEnable"], 0);
        assert_eq!(eth["ProxyAutoConfigURLString"], "http://wpad/proxy.pac");
        assert_eq!(eth["ExceptionsList"], json!(["*.local"]));
    }

    #[test]
    fn exceptions_join_and_restore_the_bypass_list() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        let spec = ProxySpec { exceptions: vec!["*.local".into(), APNS_HOST.into()], ..spec() };
        Controller::<Proxies, _, _>::new(&mut store, &mut journal).enable(&spec).unwrap();
        assert_eq!(store.dict("eth")["ExceptionsList"], json!(["*.local", "push.apple.com"]));
        assert_eq!(store.dict("wifi")["ExceptionsList"], json!(["", "*.local", "push.apple.com"]));
        Controller::<Proxies, _, _>::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(store.dict("eth")["ExceptionsList"], json!(["*.local"]));
        assert_eq!(store.dict("wifi")["ExceptionsList"], json!([""]));
    }

    #[test]
    fn wanted_with_the_switch_on_and_a_bound_port() {
        let mut status = crate::supervisor::testing::status(crate::supervisor::CoreState::Running, 1, Some(7890));
        assert_eq!(Proxies::desired_settings(&status), None);
        status.desired_switches.enable_system_proxy = true;
        assert_eq!(Proxies::desired_settings(&status), Some(ProxySpec::mixed(7890)));
        status.overrides.as_mut().unwrap().tun.exclude_apns = true;
        assert_eq!(Proxies::desired_settings(&status).unwrap().exceptions, [APNS_HOST]);
        status.overrides = None;
        assert_eq!(Proxies::desired_settings(&status), None);
    }
}
