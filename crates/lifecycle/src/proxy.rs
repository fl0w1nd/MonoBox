//! System proxy ownership with a write-ahead journal (docs/research/macos-lifecycle.md §4).
//!
//! Before changing any network service, the original `Proxies` dictionary is journaled. Restore
//! compares each settings group three ways: still equal to what we applied → put the original
//! back; already equal to the original → nothing to do; anything else → someone else changed it,
//! leave it and report a conflict. This makes restore idempotent and safe to replay after a crash,
//! whether or not the crash happened before or after the settings were written.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use singbox_config::{ProxyInbound, ProxyKind};

/// A network service's raw `Proxies` dictionary (SystemConfiguration keys such as `HTTPEnable`).
/// An empty map means the service has no proxy settings at all.
pub type ProxyDict = Map<String, Value>;

pub type StoreError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkService {
    /// Stable SystemConfiguration service ID.
    pub id: String,
    pub name: String,
}

/// The OS proxy settings. One implementation per platform; tests use an in-memory one.
pub trait ProxyStore {
    /// Enabled services of the current network location.
    fn services(&self) -> Result<Vec<NetworkService>, StoreError>;
    /// `None` when the service no longer exists.
    fn read(&self, id: &str) -> Result<Option<ProxyDict>, StoreError>;
    /// Replaces the dictionaries of several services in one locked commit.
    fn write(&mut self, changes: &[(String, ProxyDict)]) -> Result<(), StoreError>;
}

/// Durable storage for the journal (root-only file in production).
pub trait JournalStore {
    fn load(&self) -> Result<Option<Journal>, StoreError>;
    fn save(&mut self, journal: &Journal) -> Result<(), StoreError>;
    fn clear(&mut self) -> Result<(), StoreError>;
}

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
    /// Replaces the bypass list when set; the original list is kept otherwise.
    pub exceptions: Option<Vec<String>>,
}

impl From<&ProxyInbound> for ProxySpec {
    fn from(inbound: &ProxyInbound) -> Self {
        let endpoint = Endpoint { host: inbound.host.clone(), port: inbound.port };
        let (http, socks) = match inbound.kind {
            ProxyKind::Mixed => (Some(endpoint.clone()), Some(endpoint)),
            ProxyKind::Http => (Some(endpoint), None),
            ProxyKind::Socks => (None, Some(endpoint)),
        };
        Self { http, socks, exceptions: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    pub version: u32,
    pub spec: ProxySpec,
    pub entries: Vec<JournalEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub service_id: String,
    pub service_name: String,
    pub original: ProxyDict,
    pub applied: ProxyDict,
}

const JOURNAL_VERSION: u32 = 1;

/// Keys compared and restored together: an endpoint is only meaningful with its enable flag.
const GROUPS: &[&[&str]] = &[
    &["HTTPEnable", "HTTPProxy", "HTTPPort"],
    &["HTTPSEnable", "HTTPSProxy", "HTTPSPort"],
    &["SOCKSEnable", "SOCKSProxy", "SOCKSPort"],
    &["ProxyAutoConfigEnable"],
    &["ProxyAutoDiscoveryEnable"],
    &["ExceptionsList"],
];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("a previous proxy change has not been restored yet")]
    RecoveryPending,
    #[error("proxy settings: {0}")]
    Store(StoreError),
    #[error("proxy journal: {0}")]
    Journal(StoreError),
    #[error("settings did not take effect on {services:?}; restored")]
    NotApplied { services: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyStatus {
    Off,
    /// Our settings are in place on these services.
    Owned { services: Vec<String> },
    /// We own settings on these services, but another program changed them since.
    Conflicted { services: Vec<String> },
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub restored: Vec<String>,
    /// Service name and the first key of each group someone else changed; left as they are.
    pub conflicts: Vec<(String, Vec<String>)>,
    /// Services that disappeared; never recreated.
    pub gone: Vec<String>,
}

pub struct ProxyController<S, J> {
    store: S,
    journal: J,
}

impl<S: ProxyStore, J: JournalStore> ProxyController<S, J> {
    pub fn new(store: S, journal: J) -> Self {
        Self { store, journal }
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn status(&self) -> Result<ProxyStatus, Error> {
        let Some(journal) = self.journal.load().map_err(Error::Journal)? else {
            return Ok(ProxyStatus::Off);
        };
        let (mut owned, mut conflicted) = (Vec::new(), Vec::new());
        for entry in &journal.entries {
            let Some(current) = self.store.read(&entry.service_id).map_err(Error::Store)? else {
                continue;
            };
            let changed_elsewhere = changed_groups(&entry.original, &entry.applied)
                .any(|g| group(&current, g) != group(&entry.applied, g));
            if changed_elsewhere {
                conflicted.push(entry.service_name.clone());
            } else {
                owned.push(entry.service_name.clone());
            }
        }
        Ok(if !conflicted.is_empty() {
            ProxyStatus::Conflicted { services: conflicted }
        } else {
            ProxyStatus::Owned { services: owned }
        })
    }

    /// Points every enabled service at `spec`. Refuses while an earlier change is unrestored, so
    /// our own stale values are never journaled as someone's "original".
    pub fn enable(&mut self, spec: &ProxySpec) -> Result<Vec<String>, Error> {
        if self.journal.load().map_err(Error::Journal)?.is_some() {
            return Err(Error::RecoveryPending);
        }
        let mut journal = Journal { version: JOURNAL_VERSION, spec: spec.clone(), entries: Vec::new() };
        self.add_services(&mut journal)
    }

    /// While owned, extends the settings to services that appeared since (network changes).
    pub fn cover_new_services(&mut self) -> Result<Vec<String>, Error> {
        match self.journal.load().map_err(Error::Journal)? {
            Some(mut journal) => self.add_services(&mut journal),
            None => Ok(Vec::new()),
        }
    }

    fn add_services(&mut self, journal: &mut Journal) -> Result<Vec<String>, Error> {
        let known: BTreeSet<String> = journal.entries.iter().map(|e| e.service_id.clone()).collect();
        let mut added = Vec::new();
        for service in self.store.services().map_err(Error::Store)? {
            if known.contains(&service.id) {
                continue;
            }
            let Some(original) = self.store.read(&service.id).map_err(Error::Store)? else {
                continue;
            };
            let applied = apply(&original, &journal.spec);
            added.push(JournalEntry { service_id: service.id, service_name: service.name, original, applied });
        }
        if added.is_empty() {
            return Ok(Vec::new());
        }

        // Write-ahead: the originals are durable before anything changes.
        journal.entries.extend(added.iter().cloned());
        self.journal.save(journal).map_err(Error::Journal)?;

        let changes: Vec<_> = added.iter().map(|e| (e.service_id.clone(), e.applied.clone())).collect();
        if let Err(error) = self.store.write(&changes) {
            let _ = self.restore();
            return Err(Error::Store(error));
        }

        let mut not_applied = Vec::new();
        for entry in &added {
            let current = self.store.read(&entry.service_id).map_err(Error::Store)?;
            if current.is_some_and(|c| changed_groups(&entry.original, &entry.applied).any(|g| group(&c, g) != group(&entry.applied, g))) {
                not_applied.push(entry.service_name.clone());
            }
        }
        if !not_applied.is_empty() {
            self.restore()?;
            return Err(Error::NotApplied { services: not_applied });
        }
        Ok(added.into_iter().map(|e| e.service_name).collect())
    }

    /// Puts back the original settings we still own. Idempotent; a no-op without a journal.
    pub fn restore(&mut self) -> Result<RestoreReport, Error> {
        let Some(journal) = self.journal.load().map_err(Error::Journal)? else {
            return Ok(RestoreReport::default());
        };
        let mut report = RestoreReport::default();
        let mut changes = Vec::new();
        for entry in &journal.entries {
            let Some(current) = self.store.read(&entry.service_id).map_err(Error::Store)? else {
                report.gone.push(entry.service_name.clone());
                continue;
            };
            let mut target = current.clone();
            let mut conflicts = Vec::new();
            for keys in changed_groups(&entry.original, &entry.applied) {
                let now = group(&current, keys);
                if now == group(&entry.original, keys) {
                    continue;
                }
                if now == group(&entry.applied, keys) {
                    for key in keys.iter() {
                        match entry.original.get(*key) {
                            Some(value) => target.insert((*key).to_owned(), value.clone()),
                            None => target.remove(*key),
                        };
                    }
                } else {
                    conflicts.push(keys[0].to_owned());
                }
            }
            if !conflicts.is_empty() {
                report.conflicts.push((entry.service_name.clone(), conflicts));
            }
            if target != current {
                changes.push((entry.service_id.clone(), target));
                report.restored.push(entry.service_name.clone());
            }
        }

        if !changes.is_empty() {
            self.store.write(&changes).map_err(Error::Store)?;
            for (id, expected) in &changes {
                let current = self.store.read(id).map_err(Error::Store)?;
                if current.as_ref().is_some_and(|c| c != expected) {
                    // Keep the journal: the next restore retries with the same originals.
                    return Err(Error::Store(format!("restore of {id} did not read back").into()));
                }
            }
        }
        self.journal.clear().map_err(Error::Journal)?;
        Ok(report)
    }
}

/// The dictionary with `spec` applied on top of `original`.
fn apply(original: &ProxyDict, spec: &ProxySpec) -> ProxyDict {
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
    if let Some(exceptions) = &spec.exceptions {
        set("ExceptionsList", exceptions.clone().into());
    }
    // PAC and auto-discovery would take precedence over the manual proxy.
    for key in ["ProxyAutoConfigEnable", "ProxyAutoDiscoveryEnable"] {
        if original.get(key).and_then(Value::as_i64) == Some(1) {
            set(key, 0.into());
        }
    }
    dict
}

fn group<'a>(dict: &'a ProxyDict, keys: &[&str]) -> Vec<Option<&'a Value>> {
    keys.iter().map(|key| dict.get(*key)).collect()
}

fn changed_groups<'a>(original: &'a ProxyDict, applied: &'a ProxyDict) -> impl Iterator<Item = &'static [&'static str]> + 'a {
    GROUPS.iter().copied().filter(move |keys| group(original, keys) != group(applied, keys))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct FakeStore {
        services: BTreeMap<String, (String, ProxyDict)>,
        fail_writes: bool,
        /// Simulates settings that silently do not stick (e.g. a profile-managed service).
        ignore_writes_to: Option<String>,
        /// The next write commits, then this and every later write fails (process died).
        die_after_next_write: bool,
        writes: usize,
    }

    impl FakeStore {
        fn with(services: &[(&str, &str, Value)]) -> Self {
            let services = services
                .iter()
                .map(|(id, name, dict)| (id.to_string(), (name.to_string(), dict.as_object().unwrap().clone())))
                .collect();
            Self { services, ..Default::default() }
        }
        fn dict(&self, id: &str) -> Value {
            Value::Object(self.services[id].1.clone())
        }
        fn set(&mut self, id: &str, key: &str, value: Value) {
            self.services.get_mut(id).unwrap().1.insert(key.into(), value);
        }
    }

    impl ProxyStore for &mut FakeStore {
        fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
            Ok(self.services.iter().map(|(id, (name, _))| NetworkService { id: id.clone(), name: name.clone() }).collect())
        }
        fn read(&self, id: &str) -> Result<Option<ProxyDict>, StoreError> {
            Ok(self.services.get(id).map(|(_, dict)| dict.clone()))
        }
        fn write(&mut self, changes: &[(String, ProxyDict)]) -> Result<(), StoreError> {
            if self.fail_writes {
                return Err("commit failed".into());
            }
            self.writes += 1;
            for (id, dict) in changes {
                if self.ignore_writes_to.as_deref() == Some(id) {
                    continue;
                }
                if let Some(service) = self.services.get_mut(id) {
                    service.1 = dict.clone();
                }
            }
            if self.die_after_next_write {
                self.fail_writes = true;
                return Err("died after commit".into());
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct MemJournal(Option<Journal>);

    impl JournalStore for &mut MemJournal {
        fn load(&self) -> Result<Option<Journal>, StoreError> {
            // Round-trip through JSON like the file store does.
            Ok(self.0.as_ref().map(|j| serde_json::from_str(&serde_json::to_string(j).unwrap()).unwrap()))
        }
        fn save(&mut self, journal: &Journal) -> Result<(), StoreError> {
            self.0 = Some(journal.clone());
            Ok(())
        }
        fn clear(&mut self) -> Result<(), StoreError> {
            self.0 = None;
            Ok(())
        }
    }

    fn spec() -> ProxySpec {
        ProxySpec {
            http: Some(Endpoint { host: "127.0.0.1".into(), port: 2080 }),
            socks: Some(Endpoint { host: "127.0.0.1".into(), port: 2080 }),
            exceptions: None,
        }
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
    fn enable_then_restore_gives_back_the_exact_original() {
        let mut store = machine();
        let before = (store.dict("wifi"), store.dict("eth"));
        let mut journal = MemJournal::default();
        let mut proxy = ProxyController::new(&mut store, &mut journal);

        assert_eq!(proxy.enable(&spec()).unwrap(), ["Ethernet", "Wi-Fi"]);
        assert_eq!(proxy.status().unwrap(), ProxyStatus::Owned { services: vec!["Ethernet".into(), "Wi-Fi".into()] });

        let report = proxy.restore().unwrap();
        assert_eq!(report.restored, ["Ethernet", "Wi-Fi"]);
        assert!(report.conflicts.is_empty());
        assert_eq!(proxy.status().unwrap(), ProxyStatus::Off);
        // Keys we added (HTTPSProxy, SOCKSPort, ...) are removed again, not left behind as "off".
        assert_eq!((store.dict("wifi"), store.dict("eth")), before);
    }

    #[test]
    fn applied_settings_turn_off_pac_and_keep_unrelated_keys() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        ProxyController::new(&mut store, &mut journal).enable(&spec()).unwrap();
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
    fn journal_is_written_before_the_settings() {
        // The commit lands, then helperd "dies" before it can confirm or roll back.
        let mut store = machine();
        let before = (store.dict("wifi"), store.dict("eth"));
        store.die_after_next_write = true;
        let mut journal = MemJournal::default();
        assert!(ProxyController::new(&mut store, &mut journal).enable(&spec()).is_err());
        assert_eq!(store.dict("eth")["HTTPPort"], 2080, "settings were changed");
        assert!(journal.0.is_some(), "and the originals are on disk");

        // Next helperd start: recovery puts everything back from the journal.
        store.fail_writes = false;
        store.die_after_next_write = false;
        ProxyController::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!((store.dict("wifi"), store.dict("eth")), before);
    }

    #[test]
    fn crash_after_journal_before_write_recovers_cleanly() {
        let mut store = machine();
        let before = store.dict("eth");
        let mut journal = MemJournal::default();
        // Prepare the journal as enable() would, then "crash" before writing the settings.
        let entries = ["wifi", "eth"]
            .iter()
            .map(|id| {
                let original = store.services[*id].1.clone();
                JournalEntry {
                    service_id: id.to_string(),
                    service_name: store.services[*id].0.clone(),
                    applied: apply(&original, &spec()),
                    original,
                }
            })
            .collect();
        journal.0 = Some(Journal { version: JOURNAL_VERSION, spec: spec(), entries });

        let mut proxy = ProxyController::new(&mut store, &mut journal);
        assert!(matches!(proxy.enable(&spec()), Err(Error::RecoveryPending)));
        let report = proxy.restore().unwrap();
        assert!(report.restored.is_empty() && report.conflicts.is_empty());
        assert_eq!(proxy.status().unwrap(), ProxyStatus::Off);
        assert_eq!(store.dict("eth"), before);
        assert_eq!(store.writes, 0);
    }

    #[test]
    fn restore_leaves_groups_another_program_changed() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        ProxyController::new(&mut store, &mut journal).enable(&spec()).unwrap();
        // Another client takes over SOCKS on Wi-Fi.
        store.set("wifi", "SOCKSProxy", "10.0.0.1".into());

        let mut proxy = ProxyController::new(&mut store, &mut journal);
        assert_eq!(proxy.status().unwrap(), ProxyStatus::Conflicted { services: vec!["Wi-Fi".into()] });
        let report = proxy.restore().unwrap();
        assert_eq!(report.conflicts, [("Wi-Fi".to_string(), vec!["SOCKSEnable".to_string()])]);
        let wifi = store.dict("wifi");
        assert_eq!(wifi["SOCKSProxy"], "10.0.0.1");
        assert_eq!(wifi["SOCKSEnable"], 1);
        assert!(wifi.get("HTTPEnable").is_none(), "our HTTP group is still removed");
        assert!(journal.0.is_none());
    }

    #[test]
    fn restore_is_idempotent() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        let mut proxy = ProxyController::new(&mut store, &mut journal);
        proxy.enable(&spec()).unwrap();
        proxy.restore().unwrap();
        assert_eq!(proxy.restore().unwrap(), RestoreReport::default());
    }

    #[test]
    fn removed_service_is_reported_not_recreated() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        ProxyController::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.services.remove("eth");
        let report = ProxyController::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(report.gone, ["Ethernet"]);
        assert!(!store.services.contains_key("eth"));
    }

    #[test]
    fn new_service_is_covered_and_restored() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        ProxyController::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.services.insert("usb".into(), ("USB LAN".into(), Map::new()));

        let mut proxy = ProxyController::new(&mut store, &mut journal);
        assert_eq!(proxy.cover_new_services().unwrap(), ["USB LAN"]);
        assert!(proxy.cover_new_services().unwrap().is_empty());
        proxy.restore().unwrap();
        assert_eq!(store.dict("usb"), json!({}));
    }

    #[test]
    fn settings_that_do_not_stick_are_rolled_back() {
        let mut store = machine();
        store.ignore_writes_to = Some("eth".into());
        let mut journal = MemJournal::default();
        let mut proxy = ProxyController::new(&mut store, &mut journal);
        assert!(matches!(proxy.enable(&spec()), Err(Error::NotApplied { services }) if services == ["Ethernet"]));
        assert_eq!(proxy.status().unwrap(), ProxyStatus::Off);
        assert_eq!(store.dict("wifi"), json!({"ExceptionsList": [""]}));
    }

    #[test]
    fn exceptions_replace_and_restore_the_bypass_list() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        let spec = ProxySpec { exceptions: Some(vec!["localhost".into(), "*.lan".into()]), ..spec() };
        ProxyController::new(&mut store, &mut journal).enable(&spec).unwrap();
        assert_eq!(store.dict("eth")["ExceptionsList"], json!(["localhost", "*.lan"]));
        ProxyController::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(store.dict("eth")["ExceptionsList"], json!(["*.local"]));
    }
}
