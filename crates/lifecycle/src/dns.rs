//! The system DNS while the tun inbound is up: the core does not set its DNS on macOS, and
//! resolvers on the LAN have a more specific route than the tun, so every service's
//! `ServerAddresses` is pointed at the address the core answers DNS on.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::service_settings::{Dict, Setting};
use crate::supervisor::{DnsMode, Status};

pub struct Dns;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsSpec {
    pub servers: Vec<String>,
}

impl Setting for Dns {
    const ENTITY: &'static str = "DNS";
    const LABEL: &'static str = "系统 DNS";
    const NOUN: &'static str = "DNS 设置";
    const GROUPS: &'static [&'static [&'static str]] = &[&["ServerAddresses"]];
    type Spec = DnsSpec;

    fn apply(original: &Dict, spec: &DnsSpec) -> Dict {
        let mut dict = original.clone();
        dict.insert("ServerAddresses".into(), spec.servers.iter().map(|s| Value::from(s.as_str())).collect());
        dict
    }

    /// The core's tun inbound up with a DNS mode other than `disabled`; there is no switch of its own.
    fn want(status: &Status, _: bool) -> Option<DnsSpec> {
        let tun = status.tun.as_ref().filter(|tun| tun.dns_mode != DnsMode::Disabled && !tun.dns_address.is_empty())?;
        Some(DnsSpec { servers: tun.dns_address.clone() })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::service_settings::testing::{FakeStore, MemJournal};
    use crate::service_settings::{Controller, Error};
    use crate::supervisor::testing::status;
    use crate::supervisor::{CoreState, TunFacts};

    type DnsController<'a> = Controller<Dns, &'a mut FakeStore, &'a mut MemJournal<DnsSpec>>;

    fn spec() -> DnsSpec {
        DnsSpec { servers: vec!["172.19.0.2".into(), "fdfe:dcba:9876::2".into()] }
    }

    fn machine() -> FakeStore {
        FakeStore::with(&[
            ("wifi", "Wi-Fi", json!({})),
            ("eth", "Ethernet", json!({"ServerAddresses": ["192.168.1.1"], "SearchDomains": ["lan"]})),
        ])
    }

    #[test]
    fn takes_over_and_gives_back_the_exact_original() {
        let mut store = machine();
        let before = (store.dict("wifi"), store.dict("eth"));
        let mut journal = MemJournal::default();
        let mut dns = DnsController::new(&mut store, &mut journal);
        assert_eq!(dns.enable(&spec()).unwrap(), ["Ethernet", "Wi-Fi"]);
        assert_eq!(store.dict("eth"), json!({"ServerAddresses": ["172.19.0.2", "fdfe:dcba:9876::2"], "SearchDomains": ["lan"]}));
        assert_eq!(store.dict("wifi"), json!({"ServerAddresses": ["172.19.0.2", "fdfe:dcba:9876::2"]}));

        DnsController::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!((store.dict("wifi"), store.dict("eth")), before);
    }

    #[test]
    fn a_leftover_takeover_is_restored_on_the_next_start() {
        let mut store = machine();
        store.die_after_next_write = true;
        let mut journal = MemJournal::default();
        assert!(DnsController::new(&mut store, &mut journal).enable(&spec()).is_err());
        store.fail_writes = false;
        store.die_after_next_write = false;
        let mut dns = DnsController::new(&mut store, &mut journal);
        assert!(matches!(dns.enable(&spec()), Err(Error::RecoveryPending { label: "系统 DNS" })));
        dns.restore().unwrap();
        assert_eq!(store.dict("eth")["ServerAddresses"], json!(["192.168.1.1"]));
    }

    #[test]
    fn servers_another_program_set_are_left_alone() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        DnsController::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.set("eth", "ServerAddresses", json!(["9.9.9.9"]));
        let report = DnsController::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(report.conflicts, [("Ethernet".to_string(), vec!["ServerAddresses".to_string()])]);
        assert_eq!(store.dict("eth")["ServerAddresses"], json!(["9.9.9.9"]));
        assert_eq!(store.dict("wifi"), json!({}));
    }

    #[test]
    fn wanted_while_the_tun_inbound_handles_dns() {
        let mut status = status(CoreState::Started, 1, Some(7890));
        assert_eq!(Dns::want(&status, true), None, "no tun inbound");
        let facts = TunFacts { tag: None, address: vec!["172.19.0.1/30".into()], dns_mode: DnsMode::Hijack, dns_address: vec!["172.19.0.2".into()], removed: Vec::new(), local_dns: false };
        status.tun = Some(facts.clone());
        assert_eq!(Dns::want(&status, false), Some(DnsSpec { servers: vec!["172.19.0.2".into()] }));
        status.tun = Some(TunFacts { dns_mode: DnsMode::Native, ..facts.clone() });
        assert!(Dns::want(&status, true).is_some());
        status.tun = Some(TunFacts { dns_mode: DnsMode::Disabled, ..facts.clone() });
        assert_eq!(Dns::want(&status, true), None);
        status.tun = Some(TunFacts { dns_address: Vec::new(), ..facts });
        assert_eq!(Dns::want(&status, true), None);
    }
}
