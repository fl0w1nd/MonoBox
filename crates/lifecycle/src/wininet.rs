use serde_json::Value;

use crate::service_settings::{Dict, Setting};
use crate::supervisor::Overrides;

pub const FLAGS: &str = "flags";
pub const SERVER: &str = "server";
pub const BYPASS: &str = "bypass";
pub const AUTOCONFIG_URL: &str = "autoconfig_url";

pub const DIRECT: u32 = 1;
pub const PROXY: u32 = 2;
pub const DEFAULT_BYPASS: &str = "localhost;127.*;192.168.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;172.20.*;172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;172.27.*;172.28.*;172.29.*;172.30.*;172.31.*;*.local;<local>";

pub struct WinInet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxySpec {
    pub port: u16,
}

fn server(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

fn points_at(dict: &Dict, port: u16) -> bool {
    dict.get(FLAGS).and_then(Value::as_u64).is_some_and(|flags| flags & u64::from(PROXY) != 0)
        && dict.get(SERVER).and_then(Value::as_str) == Some(server(port).as_str())
}

impl Setting for WinInet {
    const ENTITY: &'static str = "WinINet";
    type Spec = ProxySpec;

    fn desired_settings(overrides: &Overrides) -> ProxySpec {
        ProxySpec { port: overrides.proxy_port }
    }

    fn port(spec: &ProxySpec) -> u16 {
        spec.port
    }

    fn apply(current: &Dict, spec: &ProxySpec) -> Dict {
        let mut dict = current.clone();
        dict.insert(FLAGS.into(), (DIRECT | PROXY).into());
        dict.insert(SERVER.into(), server(spec.port).into());
        dict.insert(BYPASS.into(), DEFAULT_BYPASS.into());
        dict
    }

    fn holds(current: &Dict, spec: &ProxySpec) -> bool {
        points_at(current, spec.port)
    }

    fn clear(current: &Dict) -> Dict {
        let mut dict = current.clone();
        dict.insert(FLAGS.into(), DIRECT.into());
        dict
    }

    fn clear_leftover(current: &Dict, port: u16) -> Dict {
        if points_at(current, port) { Self::clear(current) } else { current.clone() }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn lan() -> Dict {
        json!({"flags": 13, "server": "old:8080", "bypass": "intranet", "autoconfig_url": "https://intranet/proxy.pac"}).as_object().unwrap().clone()
    }

    #[test]
    fn apply_writes_the_manual_proxy_and_own_bypass_and_turns_off_automatic_proxy_without_changing_the_url() {
        let applied = WinInet::apply(&lan(), &ProxySpec { port: 2080 });
        assert_eq!((&applied[FLAGS], &applied[SERVER], &applied[BYPASS]), (&json!(3), &json!("127.0.0.1:2080"), &json!(DEFAULT_BYPASS)));
        assert_eq!(applied[AUTOCONFIG_URL], lan()[AUTOCONFIG_URL]);
        assert!(WinInet::holds(&applied, &ProxySpec { port: 2080 }));
    }

    #[test]
    fn a_proxy_turned_off_or_moved_no_longer_holds() {
        let applied = WinInet::apply(&lan(), &ProxySpec { port: 2080 });
        for (key, value) in [(FLAGS, json!(5)), (SERVER, json!("127.0.0.1:2081")), (SERVER, json!("http=127.0.0.1:2080"))] {
            let mut changed = applied.clone();
            changed.insert(key.into(), value);
            assert!(!WinInet::holds(&changed, &ProxySpec { port: 2080 }), "{changed:?}");
        }
    }

    #[test]
    fn clearing_sets_direct_and_keeps_the_other_fields() {
        let cleared = WinInet::clear(&WinInet::apply(&lan(), &ProxySpec { port: 2080 }));
        assert_eq!((&cleared[FLAGS], &cleared[SERVER], &cleared[BYPASS]), (&json!(DIRECT), &json!("127.0.0.1:2080"), &json!(DEFAULT_BYPASS)));
        assert_eq!(WinInet::clear(&lan())[FLAGS], DIRECT);
    }

    #[test]
    fn a_leftover_is_cleared_only_while_the_proxy_still_points_at_the_recorded_port() {
        let applied = WinInet::apply(&lan(), &ProxySpec { port: 2080 });
        assert_eq!(WinInet::clear_leftover(&applied, 2080)[FLAGS], DIRECT);
        assert_eq!(WinInet::clear_leftover(&applied, 2081), applied);
        let mut pac = applied.clone();
        pac.insert(FLAGS.into(), 5.into());
        assert_eq!(WinInet::clear_leftover(&pac, 2080), pac);
    }
}
