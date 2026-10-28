//! Ownership of one settings entity of the network services (`Proxies`, `DNS`) with a
//! write-ahead journal.
//!
//! Before changing any network service, the original dictionary is journaled. Restore compares
//! each settings group three ways: still equal to what we applied → put the original back;
//! already equal to the original → nothing to do; anything else → someone else changed it, leave
//! it and report a conflict. This makes restore idempotent and safe to replay after a crash,
//! whether or not the crash happened before or after the settings were written.

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::marker::PhantomData;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::supervisor::Status;

/// A network service's raw dictionary of one entity (SystemConfiguration keys such as
/// `HTTPEnable`, `ServerAddresses`). An empty map means the service has none of it.
pub type Dict = Map<String, Value>;

pub type StoreError = Box<dyn std::error::Error + Send + Sync>;

/// One settings entity helperd owns while the core runs.
pub trait Setting: Send + 'static {
    /// The entity's key under a network service.
    const ENTITY: &'static str;
    /// What messages call it: `系统代理`.
    const LABEL: &'static str;
    /// What messages call one service's settings of it: `代理设置`.
    const NOUN: &'static str;
    /// Keys compared and restored together.
    const GROUPS: &'static [&'static [&'static str]];
    type Spec: Clone + Debug + PartialEq + Serialize + DeserializeOwned + Send + 'static;

    /// The dictionary with `spec` applied on top of `original`.
    fn apply(original: &Dict, spec: &Self::Spec) -> Dict;
    /// What the core of `status` needs in place; `None`: nothing.
    fn want(status: &Status) -> Option<Self::Spec>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkService {
    /// Stable SystemConfiguration service ID.
    pub id: String,
    pub name: String,
}

/// The OS network settings. One implementation per platform; tests use an in-memory one.
pub trait SettingsStore {
    /// Enabled services of the current network location.
    fn services(&self) -> Result<Vec<NetworkService>, StoreError>;
    /// `None` when the service no longer exists.
    fn read(&self, entity: &str, id: &str) -> Result<Option<Dict>, StoreError>;
    /// Replaces the dictionaries of several services in one locked commit.
    fn write(&mut self, entity: &str, changes: &[(String, Dict)]) -> Result<(), StoreError>;
}

/// Durable storage for the journal (root-only file in production).
pub trait JournalStore<Spec> {
    fn load(&self) -> Result<Option<Journal<Spec>>, StoreError>;
    fn save(&mut self, journal: &Journal<Spec>) -> Result<(), StoreError>;
    fn clear(&mut self) -> Result<(), StoreError>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Journal<Spec> {
    pub version: u32,
    pub spec: Spec,
    pub entries: Vec<JournalEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub service_id: String,
    pub service_name: String,
    pub original: Dict,
    pub applied: Dict,
}

pub const JOURNAL_VERSION: u32 = 1;

#[derive(Debug)]
pub enum Error {
    RecoveryPending { label: &'static str },
    Store { label: &'static str, error: StoreError },
    Journal { label: &'static str, error: StoreError },
    NotApplied { label: &'static str, services: Vec<String> },
    Unverified { label: &'static str, service: String },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RecoveryPending { label } => write!(f, "{}", spaced(label, "未恢复完成")),
            Self::Store { label, error } => write!(f, "{}{error}", spaced(label, "设置错误：")),
            Self::Journal { label, error } => write!(f, "{}{error}", spaced(label, "恢复记录错误：")),
            Self::NotApplied { label, services } => write!(f, "{}{}，已还原", spaced(label, "未生效："), services.join("、")),
            Self::Unverified { label, service } => write!(f, "{}{service}", spaced(label, "恢复校验失败：")),
        }
    }
}

impl std::error::Error for Error {}

/// `label` and `text`, with a space where Latin meets CJK: `系统 DNS 未恢复完成`, `Wi-Fi 的 DNS 设置`.
pub fn spaced(label: &str, text: &str) -> String {
    let (Some(end), Some(start)) = (label.chars().last(), text.chars().next()) else { return format!("{label}{text}") };
    let meet = (end.is_ascii_alphanumeric() && !start.is_ascii()) || (!end.is_ascii() && start.is_ascii_alphanumeric());
    if meet { format!("{label} {text}") } else { format!("{label}{text}") }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub restored: Vec<String>,
    /// Service name and the first key of each group someone else changed; left as they are.
    pub conflicts: Vec<(String, Vec<String>)>,
    /// Services that disappeared; never recreated.
    pub gone: Vec<String>,
}

pub struct Controller<T, S, J> {
    store: S,
    journal: J,
    setting: PhantomData<T>,
}

impl<T: Setting, S: SettingsStore, J: JournalStore<T::Spec>> Controller<T, S, J> {
    pub fn new(store: S, journal: J) -> Self {
        Self { store, journal, setting: PhantomData }
    }

    fn store_error(error: StoreError) -> Error {
        Error::Store { label: T::LABEL, error }
    }

    fn journal_error(error: StoreError) -> Error {
        Error::Journal { label: T::LABEL, error }
    }

    fn read(&self, id: &str) -> Result<Option<Dict>, Error> {
        self.store.read(T::ENTITY, id).map_err(Self::store_error)
    }

    /// Applies `spec` to every enabled service. Refuses while an earlier change is unrestored, so
    /// our own stale values are never journaled as someone's "original".
    pub fn enable(&mut self, spec: &T::Spec) -> Result<Vec<String>, Error> {
        if self.journal.load().map_err(Self::journal_error)?.is_some() {
            return Err(Error::RecoveryPending { label: T::LABEL });
        }
        let mut journal = Journal { version: JOURNAL_VERSION, spec: spec.clone(), entries: Vec::new() };
        // Owned from here on even with no services yet, so services that appear later are covered.
        self.journal.save(&journal).map_err(Self::journal_error)?;
        self.add_services(&mut journal)
    }

    /// A journal is left (or unreadable): settings of ours may be in place, and the next
    /// [`restore`](Self::restore) has work to do.
    pub fn owning(&self) -> bool {
        !matches!(self.journal.load(), Ok(None))
    }

    /// While owned, extends the settings to services that appeared since (network changes).
    pub fn cover_new_services(&mut self) -> Result<Vec<String>, Error> {
        match self.journal.load().map_err(Self::journal_error)? {
            Some(mut journal) => self.add_services(&mut journal),
            None => Ok(Vec::new()),
        }
    }

    fn add_services(&mut self, journal: &mut Journal<T::Spec>) -> Result<Vec<String>, Error> {
        let known: BTreeSet<String> = journal.entries.iter().map(|e| e.service_id.clone()).collect();
        let mut added = Vec::new();
        for service in self.store.services().map_err(Self::store_error)? {
            if known.contains(&service.id) {
                continue;
            }
            let Some(original) = self.read(&service.id)? else {
                continue;
            };
            let applied = T::apply(&original, &journal.spec);
            added.push(JournalEntry { service_id: service.id, service_name: service.name, original, applied });
        }
        if added.is_empty() {
            return Ok(Vec::new());
        }

        // Write-ahead: the originals are durable before anything changes.
        journal.entries.extend(added.iter().cloned());
        self.journal.save(journal).map_err(Self::journal_error)?;

        let changes: Vec<_> = added.iter().map(|e| (e.service_id.clone(), e.applied.clone())).collect();
        if let Err(error) = self.store.write(T::ENTITY, &changes) {
            let _ = self.restore();
            return Err(Self::store_error(error));
        }

        let mut not_applied = Vec::new();
        for entry in &added {
            if self.read(&entry.service_id)?.is_some_and(|current| differs::<T>(entry, &current)) {
                not_applied.push(entry.service_name.clone());
            }
        }
        if !not_applied.is_empty() {
            self.restore()?;
            return Err(Error::NotApplied { label: T::LABEL, services: not_applied });
        }
        Ok(added.into_iter().map(|e| e.service_name).collect())
    }

    /// Puts back the original settings we still own. Idempotent; a no-op without a journal.
    pub fn restore(&mut self) -> Result<RestoreReport, Error> {
        let Some(journal) = self.journal.load().map_err(Self::journal_error)? else {
            return Ok(RestoreReport::default());
        };
        let mut report = RestoreReport::default();
        let mut changes = Vec::new();
        for entry in &journal.entries {
            let Some(current) = self.read(&entry.service_id)? else {
                report.gone.push(entry.service_name.clone());
                continue;
            };
            let mut target = current.clone();
            let mut conflicts = Vec::new();
            for keys in changed_groups::<T>(&entry.original, &entry.applied) {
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
            self.store.write(T::ENTITY, &changes).map_err(Self::store_error)?;
            for (id, expected) in &changes {
                if self.read(id)?.as_ref().is_some_and(|current| current != expected) {
                    // Keep the journal: the next restore retries with the same originals.
                    return Err(Error::Unverified { label: T::LABEL, service: id.clone() });
                }
            }
        }
        self.journal.clear().map_err(Self::journal_error)?;
        Ok(report)
    }
}

/// Whether a group we changed no longer holds what we applied.
fn differs<T: Setting>(entry: &JournalEntry, current: &Dict) -> bool {
    changed_groups::<T>(&entry.original, &entry.applied).any(|keys| group(current, keys) != group(&entry.applied, keys))
}

fn group<'a>(dict: &'a Dict, keys: &[&str]) -> Vec<Option<&'a Value>> {
    keys.iter().map(|key| dict.get(*key)).collect()
}

fn changed_groups<'a, T: Setting>(original: &'a Dict, applied: &'a Dict) -> impl Iterator<Item = &'static [&'static str]> + 'a {
    T::GROUPS.iter().copied().filter(move |keys| group(original, keys) != group(applied, keys))
}

#[cfg(test)]
pub(crate) mod testing {
    use std::collections::BTreeMap;

    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::Value;

    use super::*;

    #[derive(Default)]
    pub struct FakeStore {
        pub services: BTreeMap<String, (String, Dict)>,
        pub fail_writes: bool,
        /// Simulates settings that silently do not stick (e.g. a profile-managed service).
        pub ignore_writes_to: Option<String>,
        /// The next write commits, then this and every later write fails (process died).
        pub die_after_next_write: bool,
        pub writes: usize,
    }

    impl FakeStore {
        pub fn with(services: &[(&str, &str, Value)]) -> Self {
            let services = services
                .iter()
                .map(|(id, name, dict)| (id.to_string(), (name.to_string(), dict.as_object().unwrap().clone())))
                .collect();
            Self { services, ..Default::default() }
        }
        pub fn dict(&self, id: &str) -> Value {
            Value::Object(self.services[id].1.clone())
        }
        pub fn set(&mut self, id: &str, key: &str, value: Value) {
            self.services.get_mut(id).unwrap().1.insert(key.into(), value);
        }
    }

    impl SettingsStore for &mut FakeStore {
        fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
            Ok(self.services.iter().map(|(id, (name, _))| NetworkService { id: id.clone(), name: name.clone() }).collect())
        }
        fn read(&self, _: &str, id: &str) -> Result<Option<Dict>, StoreError> {
            Ok(self.services.get(id).map(|(_, dict)| dict.clone()))
        }
        fn write(&mut self, _: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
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

    pub struct MemJournal<Spec>(pub Option<Journal<Spec>>);

    impl<Spec> Default for MemJournal<Spec> {
        fn default() -> Self {
            Self(None)
        }
    }

    impl<Spec: Clone + Serialize + DeserializeOwned> JournalStore<Spec> for &mut MemJournal<Spec> {
        fn load(&self) -> Result<Option<Journal<Spec>>, StoreError> {
            // Round-trip through JSON like the file store does.
            Ok(self.0.as_ref().map(|j| serde_json::from_str(&serde_json::to_string(j).unwrap()).unwrap()))
        }
        fn save(&mut self, journal: &Journal<Spec>) -> Result<(), StoreError> {
            self.0 = Some(journal.clone());
            Ok(())
        }
        fn clear(&mut self) -> Result<(), StoreError> {
            self.0 = None;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::testing::{FakeStore, MemJournal};
    use super::*;
    use crate::proxy::{Proxies, ProxySpec};

    fn spec() -> ProxySpec {
        ProxySpec::mixed(2080)
    }

    type Proxy<'a> = Controller<Proxies, &'a mut FakeStore, &'a mut MemJournal<ProxySpec>>;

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
        let mut proxy = Proxy::new(&mut store, &mut journal);

        assert_eq!(proxy.enable(&spec()).unwrap(), ["Ethernet", "Wi-Fi"]);

        let report = proxy.restore().unwrap();
        assert_eq!(report.restored, ["Ethernet", "Wi-Fi"]);
        assert!(report.conflicts.is_empty());
        assert!(journal.0.is_none());
        // Keys we added (HTTPSProxy, SOCKSPort, ...) are removed again, not left behind as "off".
        assert_eq!((store.dict("wifi"), store.dict("eth")), before);
    }

    #[test]
    fn journal_is_written_before_the_settings() {
        // The commit lands, then helperd "dies" before it can confirm or roll back.
        let mut store = machine();
        let before = (store.dict("wifi"), store.dict("eth"));
        store.die_after_next_write = true;
        let mut journal = MemJournal::default();
        assert!(Proxy::new(&mut store, &mut journal).enable(&spec()).is_err());
        assert_eq!(store.dict("eth")["HTTPPort"], 2080, "settings were changed");
        assert!(journal.0.is_some(), "and the originals are on disk");

        // Next helperd start: recovery puts everything back from the journal.
        store.fail_writes = false;
        store.die_after_next_write = false;
        Proxy::new(&mut store, &mut journal).restore().unwrap();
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
                    applied: Proxies::apply(&original, &spec()),
                    original,
                }
            })
            .collect();
        journal.0 = Some(Journal { version: JOURNAL_VERSION, spec: spec(), entries });

        let mut proxy = Proxy::new(&mut store, &mut journal);
        assert!(matches!(proxy.enable(&spec()), Err(Error::RecoveryPending { .. })));
        let report = proxy.restore().unwrap();
        assert!(report.restored.is_empty() && report.conflicts.is_empty());
        assert!(journal.0.is_none());
        assert_eq!(store.dict("eth"), before);
        assert_eq!(store.writes, 0);
    }

    #[test]
    fn restore_leaves_groups_another_program_changed() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        // Another client takes over SOCKS on Wi-Fi.
        store.set("wifi", "SOCKSProxy", "10.0.0.1".into());

        let report = Proxy::new(&mut store, &mut journal).restore().unwrap();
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
        let mut proxy = Proxy::new(&mut store, &mut journal);
        proxy.enable(&spec()).unwrap();
        proxy.restore().unwrap();
        assert_eq!(proxy.restore().unwrap(), RestoreReport::default());
    }

    #[test]
    fn removed_service_is_reported_not_recreated() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.services.remove("eth");
        let report = Proxy::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(report.gone, ["Ethernet"]);
        assert!(!store.services.contains_key("eth"));
    }

    #[test]
    fn new_service_is_covered_and_restored() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.services.insert("usb".into(), ("USB LAN".into(), Dict::new()));

        let mut proxy = Proxy::new(&mut store, &mut journal);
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
        let mut proxy = Proxy::new(&mut store, &mut journal);
        assert!(matches!(proxy.enable(&spec()), Err(Error::NotApplied { services, .. }) if services == ["Ethernet"]));
        assert!(journal.0.is_none());
        assert_eq!(store.dict("wifi"), json!({"ExceptionsList": [""]}));
    }

    #[test]
    fn messages_read_as_text() {
        let error = Error::NotApplied { label: "系统 DNS", services: vec!["Wi-Fi".into(), "以太网".into()] };
        assert_eq!(error.to_string(), "系统 DNS 未生效：Wi-Fi、以太网，已还原");
        assert_eq!(spaced("系统代理", "未恢复完成"), "系统代理未恢复完成");
        assert_eq!(spaced("Wi-Fi 的", "DNS 设置"), "Wi-Fi 的 DNS 设置");
        assert_eq!(spaced("以太网的", "代理设置"), "以太网的代理设置");
    }
}
