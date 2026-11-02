//! Write-ahead ownership of network settings, compared per whole service.
//!
//! External changes are retained with a persisted mark until released. Released journals
//! keep originals unmarked across restores for the next takeover. Core replacement keeps settings.

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::marker::PhantomData;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::supervisor::Status;

/// A service's raw dictionary of one settings entity (platform keys such as `HTTPEnable`,
/// `ServerAddresses`, `flags`). An empty map means the service has none of it.
pub type Dict = Map<String, Value>;

pub type StoreError = Box<dyn std::error::Error + Send + Sync>;

/// One settings entity owned while the core runs.
pub trait Setting: Send + 'static {
    /// The settings entity's identifier.
    const ENTITY: &'static str;
    /// What messages call it: `系统代理`.
    const LABEL: &'static str;
    /// Keys compared and restored together.
    const GROUPS: &'static [&'static [&'static str]];
    type Spec: Clone + Debug + PartialEq + Serialize + DeserializeOwned + Send + 'static;

    /// The dictionary with `spec` applied on top of `original`.
    fn apply(original: &Dict, spec: &Self::Spec) -> Dict;
    /// The original with proxies pointing at our own port turned off.
    fn restore_target(original: &Dict, spec: &Self::Spec) -> Dict;
    /// What the core of `status` needs in place; `None`: nothing.
    fn want(status: &Status) -> Option<Self::Spec>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkService {
    /// Platform service ID.
    pub id: String,
    pub name: String,
}

/// The OS network settings. One implementation per platform; tests use an in-memory one.
pub trait SettingsStore {
    /// Services covered by this store.
    fn services(&self) -> Result<Vec<NetworkService>, StoreError>;
    /// `None` when the service no longer exists.
    fn read(&self, entity: &str, id: &str) -> Result<Option<Dict>, StoreError>;
    /// Writes the dictionaries of the listed services.
    fn write(&mut self, entity: &str, changes: &[(String, Dict)]) -> Result<(), StoreError>;
}

/// Durable storage for the journal.
pub trait JournalStore<Spec> {
    fn load(&self) -> Result<Option<Journal<Spec>>, StoreError>;
    fn save(&mut self, journal: &Journal<Spec>) -> Result<(), StoreError>;
    fn clear(&mut self) -> Result<(), StoreError>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Journal<Spec> {
    pub version: u32,
    pub spec: Spec,
    pub released: bool,
    pub entries: Vec<JournalEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub service_id: String,
    pub service_name: String,
    pub original: Dict,
    pub applied: Dict,
    pub overwritten: bool,
}

pub const JOURNAL_VERSION: u32 = 1;

#[derive(Debug)]
pub enum Error {
    Store { label: &'static str, error: StoreError },
    Journal { label: &'static str, error: StoreError },
    NotApplied { label: &'static str, services: Vec<String> },
    Unverified { label: &'static str, service: String },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store { label, error } => write!(f, "{}{error}", spaced(label, "设置错误：")),
            Self::Journal { label, error } => write!(f, "{}{error}", spaced(label, "恢复记录错误：")),
            Self::NotApplied { label, services } => write!(f, "{}{}", spaced(label, "未生效："), services.join("、")),
            Self::Unverified { label, service } => write!(f, "{}{service}", spaced(label, "恢复校验失败：")),
        }
    }
}

impl std::error::Error for Error {}

/// `label` and `text`, with a space where Latin meets CJK: `系统代理未恢复完成`, `Wi-Fi 的代理设置`.
pub fn spaced(label: &str, text: &str) -> String {
    let (Some(end), Some(start)) = (label.chars().last(), text.chars().next()) else { return format!("{label}{text}") };
    let meet = (end.is_ascii_alphanumeric() && !start.is_ascii()) || (!end.is_ascii() && start.is_ascii_alphanumeric());
    if meet { format!("{label} {text}") } else { format!("{label}{text}") }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub restored: Vec<String>,
    /// Newly marked services and the first key of each changed group; left as they are.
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

    /// Takes over unmarked services, preserving previously journaled originals.
    pub fn enable(&mut self, spec: &T::Spec) -> Result<Vec<String>, Error> {
        let mut journal = self.journal.load().map_err(Self::journal_error)?.unwrap_or(Journal { version: JOURNAL_VERSION, spec: spec.clone(), released: false, entries: Vec::new() });
        journal.spec = spec.clone();
        journal.released = false;
        let mut changes = Vec::new();
        for entry in &mut journal.entries {
            if entry.overwritten {
                continue;
            }
            if self.read(&entry.service_id)?.is_none() {
                continue;
            }
            entry.applied = T::apply(&entry.original, spec);
            changes.push((entry.service_id.clone(), entry.applied.clone()));
        }
        self.journal.save(&journal).map_err(Self::journal_error)?;
        self.write_verified(&changes, &journal)?;
        self.add_services(&mut journal)?;
        Ok(journal.entries.iter().filter(|e| !e.overwritten).map(|e| e.service_name.clone()).collect())
    }

    fn write_verified(&mut self, changes: &[(String, Dict)], journal: &Journal<T::Spec>) -> Result<(), Error> {
        if changes.is_empty() {
            return Ok(());
        }
        if let Err(error) = self.store.write(T::ENTITY, changes) {
            let _ = self.restore();
            return Err(Self::store_error(error));
        }
        let mut services = Vec::new();
        for (id, _) in changes {
            let entry = journal.entries.iter().find(|e| &e.service_id == id).unwrap();
            if self.read(id)?.is_some_and(|current| differs::<T>(entry, &current)) {
                services.push(entry.service_name.clone());
            }
        }
        if !services.is_empty() {
            self.restore()?;
            return Err(Error::NotApplied { label: T::LABEL, services });
        }
        Ok(())
    }

    /// Observes ownership before changing the specification or covering new services.
    pub fn reconcile(&mut self, spec: &T::Spec) -> Result<(Vec<String>, Vec<String>), Error> {
        let Some(mut journal) = self.journal.load().map_err(Self::journal_error)? else {
            return Ok((Vec::new(), Vec::new()));
        };
        let previous = journal.clone();
        let mut changes = Vec::new();
        for entry in &mut journal.entries {
            let Some(current) = self.read(&entry.service_id)? else {
                continue;
            };
            entry.overwritten = differs::<T>(entry, &current);
            if !entry.overwritten && entry.applied != T::apply(&entry.original, spec) {
                let applied = T::apply(&entry.original, spec);
                let target = overlay(&current, &applied, T::GROUPS.iter().copied());
                entry.applied = applied;
                changes.push((entry.service_id.clone(), target));
            }
        }
        journal.spec = spec.clone();
        self.journal.save(&journal).map_err(Self::journal_error)?;
        if !changes.is_empty() {
            let written = self.store.write(T::ENTITY, &changes);
            let mut services = Vec::new();
            if written.is_ok() {
                for (id, _) in &changes {
                    let entry = journal.entries.iter().find(|e| &e.service_id == id).unwrap();
                    if self.read(id)?.is_some_and(|current| differs::<T>(entry, &current)) {
                        services.push(entry.service_name.clone());
                    }
                }
            }
            if written.is_err() || !services.is_empty() {
                for entry in &mut journal.entries {
                    if !changes.iter().any(|(id, _)| id == &entry.service_id) {
                        continue;
                    }
                    let old = previous.entries.iter().find(|e| e.service_id == entry.service_id).unwrap();
                    if self.read(&entry.service_id)?.is_some_and(|current| !differs::<T>(old, &current)) {
                        entry.applied = old.applied.clone();
                        journal.spec = previous.spec.clone();
                    }
                }
                self.journal.save(&journal).map_err(Self::journal_error)?;
                if let Err(error) = written {
                    tracing::warn!(setting = T::ENTITY, %error, "updating settings failed; retained observed ownership");
                    return Err(Self::store_error(error));
                }
                return Err(Error::NotApplied { label: T::LABEL, services });
            }
        }
        self.add_services(&mut journal)?;
        let mut applied = Vec::new();
        let mut overwritten = Vec::new();
        for entry in &journal.entries {
            if self.read(&entry.service_id)?.is_none() {
                continue;
            }
            if entry.overwritten {
                overwritten.push(entry.service_name.clone());
            } else {
                applied.push(entry.service_name.clone());
            }
        }
        Ok((applied, overwritten))
    }

    /// Uninstall leaves externally owned services alone and discards their originals.
    pub fn uninstall(&mut self) -> Result<RestoreReport, Error> {
        let report = self.restore()?;
        self.journal.clear().map_err(Self::journal_error)?;
        Ok(report)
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
            added.push(JournalEntry { service_id: service.id, service_name: service.name, original, applied, overwritten: false });
        }
        if added.is_empty() {
            return Ok(Vec::new());
        }

        // Write-ahead: the originals are durable before anything changes.
        journal.entries.extend(added.iter().cloned());
        self.journal.save(journal).map_err(Self::journal_error)?;

        let changes: Vec<_> = added.iter().map(|e| (e.service_id.clone(), e.applied.clone())).collect();
        self.write_verified(&changes, journal)?;
        Ok(added.into_iter().map(|e| e.service_name).collect())
    }

    /// Puts back owned originals, marking foreign services unless the journal was released.
    /// Idempotent; a no-op without a journal.
    pub fn restore(&mut self) -> Result<RestoreReport, Error> {
        self.restore_settings(true)
    }

    /// Restores owned settings and keeps external changes unmarked across restores
    /// for the next takeover, preserving the first originals.
    pub fn release(&mut self) -> Result<RestoreReport, Error> {
        self.restore_settings(false)
    }

    fn restore_settings(&mut self, mark_foreign: bool) -> Result<RestoreReport, Error> {
        let Some(mut journal) = self.journal.load().map_err(Self::journal_error)? else {
            return Ok(RestoreReport::default());
        };
        let previous = journal.clone();
        journal.released |= !mark_foreign;
        let mark_foreign = mark_foreign && !journal.released;
        let mut report = RestoreReport::default();
        let mut changes = Vec::new();
        let mut retained = Vec::new();
        for mut entry in journal.entries.drain(..) {
            let Some(current) = self.read(&entry.service_id)? else {
                report.gone.push(entry.service_name.clone());
                continue;
            };
            if entry.overwritten {
                entry.overwritten = mark_foreign;
                retained.push(entry);
                continue;
            }
            let foreign = differs::<T>(&entry, &current);
            if foreign && changed_groups::<T>(&entry.original, &entry.applied)
                .all(|keys| group(&current, keys) == group(&entry.original, keys))
            {
                continue;
            }
            if foreign {
                if mark_foreign {
                    let keys = changed_groups::<T>(&entry.original, &entry.applied)
                        .filter(|keys| group(&current, keys) != group(&entry.applied, keys))
                        .map(|keys| keys[0].to_owned()).collect();
                    report.conflicts.push((entry.service_name.clone(), keys));
                }
                entry.overwritten = mark_foreign;
                retained.push(entry);
                continue;
            }
            let original = T::restore_target(&entry.original, &journal.spec);
            let groups = T::GROUPS.iter().copied().filter(|keys| {
                group(&entry.original, keys) != group(&entry.applied, keys) || group(&original, keys) != group(&entry.original, keys)
            });
            let target = overlay(&current, &original, groups);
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
        journal.entries = retained;
        if journal.entries.is_empty() {
            self.journal.clear().map_err(Self::journal_error)?;
        } else if journal != previous {
            self.journal.save(&journal).map_err(Self::journal_error)?;
        }
        Ok(report)
    }
}

/// Overlays the selected groups, removing keys absent from `src`.
fn overlay<'a>(current: &Dict, src: &Dict, groups: impl IntoIterator<Item = &'a [&'a str]>) -> Dict {
    let mut target = current.clone();
    for keys in groups {
        for key in keys {
            match src.get(*key) {
                Some(value) => { target.insert((*key).into(), value.clone()); }
                None => { target.remove(*key); }
            }
        }
    }
    target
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

    pub struct MemJournal<Spec>(pub Option<Journal<Spec>>, pub usize);

    impl<Spec> Default for MemJournal<Spec> {
        fn default() -> Self {
            Self(None, 0)
        }
    }

    impl<Spec: Clone + Serialize + DeserializeOwned> JournalStore<Spec> for &mut MemJournal<Spec> {
        fn load(&self) -> Result<Option<Journal<Spec>>, StoreError> {
            // Round-trip through JSON like the file store does.
            Ok(self.0.as_ref().map(|j| serde_json::from_str(&serde_json::to_string(j).unwrap()).unwrap()))
        }
        fn save(&mut self, journal: &Journal<Spec>) -> Result<(), StoreError> {
            self.1 += 1;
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
                    overwritten: false,
                }
            })
            .collect();
        journal.0 = Some(Journal { version: JOURNAL_VERSION, spec: spec(), released: false, entries });

        let mut proxy = Proxy::new(&mut store, &mut journal);
        let report = proxy.restore().unwrap();
        assert!(report.restored.is_empty());
        assert!(report.conflicts.is_empty());
        assert!(journal.0.is_none());
        assert_eq!(store.dict("eth"), before);
        assert_eq!(store.writes, 0);
    }

    #[test]
    fn restore_leaves_entire_services_another_program_changed() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        // Another client takes over SOCKS on Wi-Fi.
        store.set("wifi", "SOCKSProxy", "10.0.0.1".into());

        assert!(!journal.0.as_ref().unwrap().released);
        assert!(!journal.0.as_ref().unwrap().entries.iter().any(|e| e.overwritten));
        let report = Proxy::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(report.conflicts, [("Wi-Fi".to_string(), vec!["SOCKSEnable".to_string()])]);
        let wifi = store.dict("wifi");
        assert_eq!(wifi["SOCKSProxy"], "10.0.0.1");
        assert_eq!(wifi["SOCKSEnable"], 1);
        assert_eq!(wifi["HTTPEnable"], 1, "the entire service is left alone");
        assert!(journal.0.as_ref().unwrap().entries[0].overwritten);
    }

    #[test]
    fn released_services_survive_recovery_and_use_the_first_original_on_takeover() {
        let mut store = machine();
        let original = store.services["wifi"].1.clone();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.set("wifi", "HTTPPort", json!(9999));
        assert!(Proxy::new(&mut store, &mut journal).release().unwrap().conflicts.is_empty());
        let released = journal.0.clone().unwrap();
        assert!(released.released);
        assert_eq!(released.entries.len(), 1);
        assert!(!released.entries[0].overwritten);
        let saves = journal.1;
        let writes = store.writes;

        for _ in 0..3 {
            let mut restarted = Proxy::new(&mut store, &mut journal);
            assert_eq!(restarted.restore().unwrap(), RestoreReport::default());
            assert_eq!(restarted.release().unwrap(), RestoreReport::default());
        }
        assert_eq!(journal.0.as_ref(), Some(&released));
        assert_eq!(journal.1, saves);
        assert_eq!(store.writes, writes);
        assert_eq!(store.dict("wifi")["HTTPPort"], 9999);

        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        assert_eq!(store.dict("wifi")["HTTPPort"], 2080);
        let journal = journal.0.unwrap();
        assert!(!journal.released);
        let wifi = journal.entries.iter().find(|e| e.service_id == "wifi").unwrap();
        assert_eq!(wifi.original, original);
        assert!(!wifi.overwritten);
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
    fn failed_write_recovery_allows_a_fresh_enable() {
        let mut store = machine();
        store.fail_writes = true;
        let mut journal = MemJournal::default();
        assert!(Proxy::new(&mut store, &mut journal).enable(&spec()).is_err());
        let report = Proxy::new(&mut store, &mut journal).restore().unwrap();
        assert!(report.conflicts.is_empty());
        assert!(journal.0.is_none());
        store.fail_writes = false;
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        assert_eq!(store.dict("wifi")["HTTPPort"], 2080);
    }

    #[test]
    fn restore_filters_self_ports_and_uninstall_discards_conflicts() {
        let mut store = FakeStore::with(&[("wifi", "Wi-Fi", json!({"HTTPEnable":1,"HTTPProxy":"127.0.0.1","HTTPPort":2080}))]);
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        Proxy::new(&mut store, &mut journal).restore().unwrap();
        assert_eq!(store.dict("wifi")["HTTPEnable"], 0);
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.set("wifi", "HTTPPort", json!(9999));
        let before = store.dict("wifi");
        Proxy::new(&mut store, &mut journal).uninstall().unwrap();
        assert_eq!(store.dict("wifi"), before);
        assert!(journal.0.is_none());
    }

    #[test]
    fn failed_spec_write_keeps_old_ownership_for_restore_and_retry() {
        for restore in [true, false] {
            let mut store = machine();
            let before = store.dict("wifi");
            let mut journal = MemJournal::default();
            Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
            let old = journal.0.clone().unwrap();
            store.fail_writes = true;
            assert!(Proxy::new(&mut store, &mut journal).reconcile(&ProxySpec::mixed(2081)).is_err());
            assert_eq!(journal.0, Some(old));
            store.fail_writes = false;
            if restore {
                Proxy::new(&mut store, &mut journal).restore().unwrap();
                assert_eq!(store.dict("wifi"), before);
                assert!(journal.0.is_none());
            } else {
                Proxy::new(&mut store, &mut journal).reconcile(&ProxySpec::mixed(2081)).unwrap();
                assert_eq!(store.dict("wifi")["HTTPPort"], 2081);
            }
        }
    }

    #[test]
    fn failed_spec_readback_keeps_old_ownership_for_retry_and_restore() {
        for retry in [false, true] {
            let mut store = machine();
            let originals = (store.dict("wifi"), store.dict("eth"));
            let mut journal = MemJournal::default();
            Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
            let previous = journal.0.clone().unwrap();
            store.ignore_writes_to = Some("wifi".into());
            let next = ProxySpec::mixed(2081);
            let error = Proxy::new(&mut store, &mut journal).reconcile(&next).unwrap_err();
            assert!(matches!(error, Error::NotApplied { .. }));
            assert_eq!(error.to_string(), "系统代理未生效：Wi-Fi");
            let saved = journal.0.as_ref().unwrap();
            assert_eq!(saved.spec, previous.spec);
            assert_eq!(saved.entries.iter().find(|e| e.service_id == "wifi").unwrap().applied["HTTPPort"], 2080);
            assert_eq!(saved.entries.iter().find(|e| e.service_id == "eth").unwrap().applied["HTTPPort"], 2081);

            assert!(Proxy::new(&mut store, &mut journal).reconcile(&next).is_err());
            assert!(journal.0.as_ref().unwrap().entries.iter().all(|e| !e.overwritten));
            store.ignore_writes_to = None;
            if retry {
                let (applied, overwritten) = Proxy::new(&mut store, &mut journal).reconcile(&next).unwrap();
                assert_eq!(applied.len(), 2);
                assert!(overwritten.is_empty());
                assert_eq!(store.dict("wifi")["HTTPPort"], 2081);
            }
            let report = Proxy::new(&mut store, &mut journal).restore().unwrap();
            assert!(report.conflicts.is_empty());
            assert_eq!((store.dict("wifi"), store.dict("eth")), originals);
            assert!(journal.0.is_none());
        }
    }

    #[test]
    fn restore_disables_self_ports_even_when_original_equals_applied() {
        let original = Proxies::apply(&Dict::new(), &spec());
        let mut store = FakeStore::with(&[("wifi", "Wi-Fi", Value::Object(original))]);
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        Proxy::new(&mut store, &mut journal).restore().unwrap();
        for key in ["HTTPEnable", "HTTPSEnable", "SOCKSEnable"] {
            assert_eq!(store.dict("wifi")[key], 0);
        }
        assert!(journal.0.is_none());
    }

    #[test]
    fn committed_spec_write_reporting_failure_keeps_new_ownership() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.die_after_next_write = true;
        let next = ProxySpec::mixed(2081);
        assert!(Proxy::new(&mut store, &mut journal).reconcile(&next).is_err());
        assert_eq!(journal.0.as_ref().unwrap().spec, next);
        assert!(journal.0.as_ref().unwrap().entries.iter().all(|e| !e.overwritten && e.applied["HTTPPort"] == 2081));
        store.fail_writes = false;
        store.die_after_next_write = false;
        Proxy::new(&mut store, &mut journal).restore().unwrap();
        assert!(journal.0.is_none());
    }

    #[test]
    fn unchanged_specs_do_not_write_and_only_owned_services_get_new_specs() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        let writes = store.writes;
        Proxy::new(&mut store, &mut journal).reconcile(&spec()).unwrap();
        assert_eq!(store.writes, writes);
        store.set("wifi", "HTTPPort", json!(9999));
        let external = store.dict("wifi");
        let mut next = ProxySpec::mixed(2081);
        next.exceptions.push(crate::proxy::APNS_HOST.into());
        let (_, overwritten) = Proxy::new(&mut store, &mut journal).reconcile(&next).unwrap();
        assert_eq!(overwritten, ["Wi-Fi"]);
        assert_eq!(store.dict("wifi"), external);
        assert_eq!(store.dict("eth")["HTTPPort"], 2081);
        assert_eq!(store.dict("eth")["ExceptionsList"], json!(["*.local", "push.apple.com"]));
    }

    #[test]
    fn messages_read_as_text() {
        let error = Error::NotApplied { label: "系统代理", services: vec!["Wi-Fi".into(), "以太网".into()] };
        assert_eq!(error.to_string(), "系统代理未生效：Wi-Fi、以太网");
        assert_eq!(spaced("系统代理", "未恢复完成"), "系统代理未恢复完成");
        assert_eq!(spaced("Wi-Fi 的", "代理设置"), "Wi-Fi 的代理设置");
        assert_eq!(spaced("以太网的", "代理设置"), "以太网的代理设置");
    }
}
