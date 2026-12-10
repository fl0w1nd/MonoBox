use serde_json::Value;

use crate::service_settings::{Dict, Setting};
use crate::supervisor::Overrides;

pub const APNS_HOST: &str = "push.apple.com";
pub const DEFAULT_BYPASS: [&str; 7] = ["127.0.0.1", "192.168.0.0/16", "10.0.0.0/8", "172.16.0.0/12", "localhost", "*.local", "<local>"];

const HOST: &str = "127.0.0.1";
const PROTOCOLS: [&str; 3] = ["HTTP", "HTTPS", "SOCKS"];

pub struct Proxies;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxySpec {
    pub port: u16,
    pub exceptions: Vec<String>,
}

fn points_at(dict: &Dict, protocol: &str, port: u16) -> bool {
    dict.get(&format!("{protocol}Enable")).and_then(Value::as_i64) == Some(1)
        && dict.get(&format!("{protocol}Proxy")).and_then(Value::as_str) == Some(HOST)
        && dict.get(&format!("{protocol}Port")).and_then(Value::as_u64) == Some(u64::from(port))
}

fn turn_off(dict: &Dict, protocols: impl IntoIterator<Item = &'static str>) -> Dict {
    let mut dict = dict.clone();
    for protocol in protocols {
        dict.insert(format!("{protocol}Enable"), 0.into());
    }
    dict
}

impl Setting for Proxies {
    const ENTITY: &'static str = "Proxies";
    type Spec = ProxySpec;

    fn desired_settings(overrides: &Overrides) -> ProxySpec {
        let mut exceptions: Vec<String> = DEFAULT_BYPASS.iter().map(|&host| host.into()).collect();
        if overrides.tun.exclude_apns {
            exceptions.push(APNS_HOST.into());
        }
        ProxySpec { port: overrides.proxy_port, exceptions }
    }

    fn port(spec: &ProxySpec) -> u16 {
        spec.port
    }

    fn apply(current: &Dict, spec: &ProxySpec) -> Dict {
        let mut dict = current.clone();
        for protocol in PROTOCOLS {
            dict.insert(format!("{protocol}Enable"), 1.into());
            dict.insert(format!("{protocol}Proxy"), HOST.into());
            dict.insert(format!("{protocol}Port"), spec.port.into());
        }
        dict.insert("ExceptionsList".into(), spec.exceptions.clone().into());
        // macOS clients can prefer PAC or auto-discovery over a manual proxy.
        for key in ["ProxyAutoConfigEnable", "ProxyAutoDiscoveryEnable"] {
            if current.get(key).and_then(Value::as_i64) == Some(1) {
                dict.insert(key.into(), 0.into());
            }
        }
        dict
    }

    fn holds(current: &Dict, spec: &ProxySpec) -> bool {
        PROTOCOLS.iter().all(|protocol| points_at(current, protocol, spec.port))
    }

    fn clear(current: &Dict) -> Dict {
        turn_off(current, PROTOCOLS)
    }

    fn clear_leftover(current: &Dict, port: u16) -> Dict {
        turn_off(current, PROTOCOLS.into_iter().filter(|protocol| points_at(current, protocol, port)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn dict(value: Value) -> Dict {
        value.as_object().unwrap().clone()
    }

    fn spec() -> ProxySpec {
        Proxies::desired_settings(&Overrides { proxy_port: 2080, ..Default::default() })
    }

    #[test]
    fn applied_settings_point_every_protocol_at_the_port_turn_off_pac_and_keep_unrelated_keys() {
        let current = dict(json!({
            "ExceptionsList": ["intranet"], "HTTPEnable": 0, "HTTPProxy": "corp", "HTTPPort": 8080,
            "ProxyAutoConfigEnable": 1, "ProxyAutoConfigURLString": "http://wpad/proxy.pac", "FTPEnable": 1
        }));
        let applied = Proxies::apply(&current, &spec());
        for protocol in PROTOCOLS {
            assert!(points_at(&applied, protocol, 2080), "{protocol}");
        }
        assert_eq!(applied["ProxyAutoConfigEnable"], 0);
        assert_eq!((&applied["ProxyAutoConfigURLString"], &applied["FTPEnable"]), (&json!("http://wpad/proxy.pac"), &json!(1)));
        assert_eq!(applied["ExceptionsList"], json!(DEFAULT_BYPASS));
        assert!(!applied.contains_key("ProxyAutoDiscoveryEnable"));
        assert!(Proxies::holds(&applied, &spec()));
    }

    #[test]
    fn the_bound_port_and_apns_only_while_excluded() {
        let mut overrides = Overrides { proxy_port: 7890, ..Default::default() };
        assert_eq!(Proxies::desired_settings(&overrides), ProxySpec { port: 7890, exceptions: DEFAULT_BYPASS.map(String::from).to_vec() });
        overrides.tun.exclude_apns = true;
        assert_eq!(Proxies::desired_settings(&overrides).exceptions.last().map(String::as_str), Some(APNS_HOST));
        let excluded = Proxies::apply(&Dict::new(), &Proxies::desired_settings(&overrides));
        overrides.tun.exclude_apns = false;
        let included = Proxies::apply(&excluded, &Proxies::desired_settings(&overrides));
        assert_eq!(included["ExceptionsList"], json!(DEFAULT_BYPASS));
    }

    #[test]
    fn any_protocol_turned_off_or_moved_no_longer_holds() {
        let applied = Proxies::apply(&Dict::new(), &spec());
        for (key, value) in [("HTTPSEnable", json!(0)), ("SOCKSProxy", json!("10.0.0.1")), ("HTTPPort", json!(2081))] {
            let mut changed = applied.clone();
            changed.insert(key.into(), value);
            assert!(!Proxies::holds(&changed, &spec()), "{key}");
        }
        assert!(!Proxies::holds(&applied, &ProxySpec { port: 2081, ..spec() }));
    }

    #[test]
    fn clearing_turns_off_every_protocol_whoever_set_it() {
        let current = dict(json!({"HTTPEnable": 1, "HTTPProxy": "corp", "HTTPPort": 8080, "SOCKSEnable": 1, "ExceptionsList": ["a"]}));
        let cleared = Proxies::clear(&current);
        assert_eq!((&cleared["HTTPEnable"], &cleared["HTTPSEnable"], &cleared["SOCKSEnable"]), (&json!(0), &json!(0), &json!(0)));
        assert_eq!((&cleared["HTTPProxy"], &cleared["HTTPPort"], &cleared["ExceptionsList"]), (&json!("corp"), &json!(8080), &json!(["a"])));
    }

    #[test]
    fn a_leftover_turns_off_only_protocols_still_at_the_recorded_port() {
        let mut current = Proxies::apply(&Dict::new(), &spec());
        current.insert("HTTPSProxy".into(), "corp".into());
        current.insert("SOCKSPort".into(), 1080.into());
        let cleaned = Proxies::clear_leftover(&current, 2080);
        assert_eq!((&cleaned["HTTPEnable"], &cleaned["HTTPSEnable"], &cleaned["SOCKSEnable"]), (&json!(0), &json!(1), &json!(1)));
        assert_eq!(Proxies::clear_leftover(&current, 2081), current);
        let off = Proxies::clear(&current);
        assert_eq!(Proxies::clear_leftover(&off, 2080), off);
    }
}
