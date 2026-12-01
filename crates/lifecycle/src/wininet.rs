//! WinINet connection settings pointed at the mixed inbound helperd injects.

use serde::{Deserialize, Serialize};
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxySpec {
    pub port: u16,
}

impl Setting for WinInet {
    const ENTITY: &'static str = "WinINet";
    const LABEL: &'static str = "system proxy";
    const GROUPS: &'static [&'static [&'static str]] = &[&[FLAGS, SERVER], &[BYPASS]];
    type Spec = ProxySpec;

    fn apply(original: &Dict, spec: &ProxySpec) -> Dict {
        let mut dict = original.clone();
        dict.insert(FLAGS.into(), (DIRECT | PROXY).into());
        dict.insert(SERVER.into(), format!("127.0.0.1:{}", spec.port).into());
        let mut bypass = original.get(BYPASS).and_then(Value::as_str).unwrap_or_default().to_owned();
        for entry in DEFAULT_BYPASS.split(';') {
            if !bypass.split(';').any(|existing| existing.trim().eq_ignore_ascii_case(entry)) {
                if !bypass.is_empty() && !bypass.ends_with(';') {
                    bypass.push(';');
                }
                bypass.push_str(entry);
            }
        }
        dict.insert(BYPASS.into(), bypass.into());
        dict
    }

    fn restore_target(original: &Dict, spec: &ProxySpec) -> Dict {
        let mut target = original.clone();
        let endpoint = format!("127.0.0.1:{}", spec.port);
        let flags = original.get(FLAGS).and_then(Value::as_u64).unwrap_or(0);
        if flags & u64::from(PROXY) != 0
            && original.get(SERVER).and_then(Value::as_str).is_some_and(|server| {
                server.split(';').any(|part| part.trim().rsplit_once('=').map_or(part.trim(), |(_, value)| value.trim()) == endpoint)
            })
        {
            target.insert(FLAGS.into(), (flags & !u64::from(PROXY) | u64::from(DIRECT)).into());
            target.insert(SERVER.into(), "".into());
        }
        target
    }

    fn desired_settings(overrides: &Overrides) -> ProxySpec {
        ProxySpec { port: overrides.proxy_port }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::service_settings::Controller;
    use crate::service_settings::testing::{FakeStore, MemJournal};

    fn machine() -> FakeStore {
        FakeStore::with(&[("", "局域网", json!({
            "flags": 13, "server": "old:8080", "bypass": "intranet;LOCALHOST;10.*;",
            "autoconfig_url": "https://intranet/proxy.pac"
        }))])
    }

    #[test]
    fn apply_merges_bypass_and_disables_automatic_proxy_without_changing_url() {
        let mut store = machine();
        let original = store.dict("");
        let mut journal = MemJournal::default();
        Controller::<WinInet, _, _>::new(&mut store, &mut journal).enable(&ProxySpec { port: 2080 }).unwrap();
        let current = store.dict("");
        assert_eq!(current[FLAGS], 3);
        assert_eq!(current[SERVER], "127.0.0.1:2080");
        assert_eq!(current[AUTOCONFIG_URL], original[AUTOCONFIG_URL]);
        let bypass = current[BYPASS].as_str().unwrap();
        assert!(bypass.starts_with("intranet;LOCALHOST;10.*;127.*;"));
        for entry in DEFAULT_BYPASS.split(';') {
            assert_eq!(bypass.split(';').filter(|value| value.eq_ignore_ascii_case(entry)).count(), 1);
        }
        Controller::<WinInet, _, _>::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(store.dict(""), original);
        assert!(journal.0.is_none());
    }

    #[test]
    fn restore_puts_back_an_endpoint_another_program_changed_and_keeps_its_autoconfig_url() {
        let mut store = machine();
        let original = store.dict("");
        let mut journal = MemJournal::default();
        Controller::<WinInet, _, _>::new(&mut store, &mut journal).enable(&ProxySpec { port: 2080 }).unwrap();
        store.set("", SERVER, "other:8080".into());
        store.set("", AUTOCONFIG_URL, "https://other/proxy.pac".into());
        let report = Controller::<WinInet, _, _>::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(report.restored, ["局域网"]);
        assert_eq!(store.dict("")[FLAGS], original[FLAGS]);
        assert_eq!(store.dict("")[SERVER], original[SERVER]);
        assert_eq!(store.dict("")[BYPASS], original[BYPASS]);
        assert_eq!(store.dict("")[AUTOCONFIG_URL], "https://other/proxy.pac");
        assert!(journal.0.is_none());
    }

    #[test]
    fn restore_puts_back_a_bypass_or_flags_another_program_changed() {
        for (key, value) in [(BYPASS, json!("other")), (FLAGS, json!(DIRECT))] {
            let mut store = machine();
            let original = store.dict("");
            let mut journal = MemJournal::default();
            Controller::<WinInet, _, _>::new(&mut store, &mut journal).enable(&ProxySpec { port: 2080 }).unwrap();
            store.set("", key, value);
            Controller::<WinInet, _, _>::new(&mut store, &mut journal).restore().unwrap();
            assert_eq!(store.dict(""), original, "{key}");
            assert!(journal.0.is_none(), "{key}");
        }
    }

    #[test]
    fn self_proxy_original_restores_to_direct() {
        let mut store = FakeStore::with(&[("", "局域网", json!({"flags":3,"server":"http=127.0.0.1:2080;https=127.0.0.1:2080","bypass":""}))]);
        let mut journal = MemJournal::default();
        Controller::<WinInet, _, _>::new(&mut store, &mut journal).enable(&ProxySpec { port: 2080 }).unwrap();
        Controller::<WinInet, _, _>::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(store.dict("")[FLAGS], DIRECT);
        assert_eq!(store.dict("")[SERVER], "");
        assert!(journal.0.is_none());
    }

    #[test]
    fn self_proxy_original_restores_to_direct_after_another_program_changed_it() {
        let mut store = FakeStore::with(&[("", "局域网", json!({"flags":3,"server":"127.0.0.1:2080","bypass":""}))]);
        let mut journal = MemJournal::default();
        Controller::<WinInet, _, _>::new(&mut store, &mut journal).enable(&ProxySpec { port: 2080 }).unwrap();
        store.set("", BYPASS, "other".into());
        Controller::<WinInet, _, _>::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(store.dict("")[FLAGS], DIRECT);
        assert_eq!(store.dict("")[SERVER], "");
        assert_eq!(store.dict("")[BYPASS], "");
        assert!(journal.0.is_none());
    }

    #[test]
    fn a_self_proxy_switched_to_pac_is_left_as_it_is() {
        let mut store = FakeStore::with(&[("", "局域网", json!({"flags":3,"server":"127.0.0.1:2080","bypass":""}))]);
        let mut journal = MemJournal::default();
        Controller::<WinInet, _, _>::new(&mut store, &mut journal).enable(&ProxySpec { port: 2080 }).unwrap();
        store.set("", FLAGS, json!(5));
        Controller::<WinInet, _, _>::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(store.dict("")[FLAGS], 5);
        assert_eq!(store.dict("")[SERVER], "127.0.0.1:2080");
        assert_eq!(store.dict("")[BYPASS], "");
    }
}
