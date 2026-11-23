//! Write-ahead ownership of network settings, compared per whole service.
//!
//! A value is journaled as pending before it is written, and recorded as applied once the write
//! succeeded and the service reads back holding it. A service holding the applied value or a
//! pending one is ours. External changes are retained with a persisted mark until released; a
//! release forgets every service once ours are back. Core replacement keeps settings.

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::marker::PhantomData;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::supervisor::Overrides;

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
    /// What a core running with `overrides` needs in place while the switch is on.
    fn desired_settings(overrides: &Overrides) -> Self::Spec;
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
    pub entries: Vec<JournalEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub service_id: String,
    pub service_name: String,
    pub original: Dict,
    /// What the last confirmed write put in place; the original before the first.
    pub applied: Dict,
    /// Values written, or about to be, since the last confirmed write.
    pub pending: Vec<Dict>,
    pub overwritten: bool,
}

pub const JOURNAL_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{label} settings store")]
    Store { label: &'static str, #[source] error: StoreError },
    #[error("{label} journal")]
    Journal { label: &'static str, #[source] error: StoreError },
    #[error("{label} settings did not take effect on {}", services.join(", "))]
    NotApplied { label: &'static str, services: Vec<String> },
    #[error("{label} settings on {service} differ from the original after restoring")]
    Unverified { label: &'static str, service: String },
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub restored: Vec<String>,
    /// Newly marked services and the first key of each changed group; left as they are.
    pub conflicts: Vec<(String, Vec<String>)>,
    /// Services that disappeared; never recreated.
    pub missing_services: Vec<String>,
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

    /// Takes over unmarked services, preserving the journaled originals of those still ours; one
    /// no longer ours is taken over again from its settings now. Restores everything if that
    /// fails. The journal is kept even with no services, so services that appear later are covered.
    pub fn enable(&mut self, spec: &T::Spec) -> Result<Vec<String>, Error> {
        let mut journal = self.journal.load().map_err(Self::journal_error)?.unwrap_or(Journal { version: JOURNAL_VERSION, spec: spec.clone(), entries: Vec::new() });
        journal.spec = spec.clone();
        let mut changes = Vec::new();
        let mut retaken = BTreeSet::new();
        for entry in &mut journal.entries {
            if entry.overwritten {
                continue;
            }
            let Some(current) = self.read(&entry.service_id)? else {
                continue;
            };
            if !ours::<T>(entry, &current) {
                retaken.insert(entry.service_id.clone());
                continue;
            }
            let value = value::<T>(entry, &current, spec);
            let dict = target::<T>(entry, &current, &value);
            changes.push((entry.service_id.clone(), value, dict));
        }
        journal.entries.retain(|entry| !retaken.contains(&entry.service_id));
        let result = self.commit(&mut journal, changes).and_then(|()| self.add_services(&mut journal));
        if result.is_err() {
            let _ = self.restore();
        }
        result?;
        Ok(journal.entries.iter().filter(|e| !e.overwritten).map(|e| e.service_name.clone()).collect())
    }

    /// Journals the value of each `(service, value, dictionary)` as pending, writes the
    /// dictionaries, and records a value as applied once the write succeeded and the service
    /// reads back holding it.
    fn commit(&mut self, journal: &mut Journal<T::Spec>, changes: Vec<(String, Dict, Dict)>) -> Result<(), Error> {
        for (id, value, _) in &changes {
            let entry = entry(journal, id);
            if !entry.pending.contains(value) {
                entry.pending.push(value.clone());
            }
        }
        self.journal.save(journal).map_err(Self::journal_error)?;
        if changes.is_empty() {
            return Ok(());
        }
        let dicts: Vec<_> = changes.iter().map(|(id, _, dict)| (id.clone(), dict.clone())).collect();
        self.store.write(T::ENTITY, &dicts).map_err(Self::store_error)?;
        let (mut services, mut confirmed) = (Vec::new(), false);
        for (id, value, _) in changes {
            let Some(current) = self.read(&id)? else {
                continue;
            };
            let entry = entry(journal, &id);
            if holds::<T>(entry, &value, &current) {
                entry.applied = value;
                entry.pending.clear();
                confirmed = true;
            } else {
                services.push(entry.service_name.clone());
            }
        }
        if confirmed {
            self.journal.save(journal).map_err(Self::journal_error)?;
        }
        if !services.is_empty() {
            return Err(Error::NotApplied { label: T::LABEL, services });
        }
        Ok(())
    }

    /// Observes ownership, then writes the specification to owned services that do not have it
    /// applied and covers new services. A failure is reported and leaves ownership as observed.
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
            entry.overwritten = !ours::<T>(entry, &current);
            if entry.overwritten {
                continue;
            }
            let value = value::<T>(entry, &current, spec);
            if entry.applied != value || !entry.pending.is_empty() {
                let dict = target::<T>(entry, &current, &value);
                changes.push((entry.service_id.clone(), value, dict));
            }
        }
        journal.spec = spec.clone();
        if !changes.is_empty() || journal != previous {
            self.commit(&mut journal, changes)?;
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

    /// Takes over the services not in the journal, their originals journaled first.
    fn add_services(&mut self, journal: &mut Journal<T::Spec>) -> Result<(), Error> {
        let known: BTreeSet<String> = journal.entries.iter().map(|e| e.service_id.clone()).collect();
        let mut changes = Vec::new();
        for service in self.store.services().map_err(Self::store_error)? {
            if known.contains(&service.id) {
                continue;
            }
            let Some(original) = self.read(&service.id)? else {
                continue;
            };
            let value = T::apply(&original, &journal.spec);
            changes.push((service.id.clone(), value.clone(), value));
            journal.entries.push(JournalEntry { service_id: service.id, service_name: service.name, applied: original.clone(), original, pending: Vec::new(), overwritten: false });
        }
        if changes.is_empty() {
            return Ok(());
        }
        self.commit(journal, changes)
    }

    /// Puts back owned originals and keeps foreign services marked. Idempotent; a no-op without a
    /// journal.
    pub fn restore(&mut self) -> Result<RestoreReport, Error> {
        self.restore_settings(false)
    }

    /// Puts back owned originals and forgets every service once they are back.
    pub fn release(&mut self) -> Result<RestoreReport, Error> {
        self.restore_settings(true)
    }

    /// The original is journaled as pending before it is written, and a service holding a pending
    /// original is written again. A service leaves the journal once it is gone, back at its
    /// original without a write pending, restored and read back, or, on `release`, foreign; the
    /// others stay for the next restore.
    fn restore_settings(&mut self, release: bool) -> Result<RestoreReport, Error> {
        let Some(mut journal) = self.journal.load().map_err(Self::journal_error)? else {
            return Ok(RestoreReport::default());
        };
        let mut saved = journal.clone();
        let mut report = RestoreReport::default();
        let mut changes = Vec::new();
        let mut forget = BTreeSet::new();
        for entry in &mut journal.entries {
            let Some(current) = self.read(&entry.service_id)? else {
                report.missing_services.push(entry.service_name.clone());
                forget.insert(entry.service_id.clone());
                continue;
            };
            if entry.overwritten {
                if release {
                    forget.insert(entry.service_id.clone());
                }
                continue;
            }
            if !ours::<T>(entry, &current) {
                let back = touched::<T>(entry).all(|keys| group(&current, keys) == group(&entry.original, keys));
                if back || release {
                    forget.insert(entry.service_id.clone());
                } else {
                    let keys = touched::<T>(entry)
                        .filter(|keys| group(&current, keys) != group(&entry.applied, keys))
                        .map(|keys| keys[0].to_owned()).collect();
                    report.conflicts.push((entry.service_name.clone(), keys));
                    entry.overwritten = true;
                }
                continue;
            }
            let untouched: Vec<_> = T::GROUPS.iter().copied().filter(|keys| !touched::<T>(entry).any(|t| t == *keys)).collect();
            rebase(entry, &current, &untouched);
            let original = T::restore_target(&entry.original, &journal.spec);
            let target = target::<T>(entry, &current, &original);
            let pending = entry.pending.contains(&original);
            if target == current && !pending {
                forget.insert(entry.service_id.clone());
                continue;
            }
            if !pending {
                entry.pending.push(original);
            }
            changes.push((entry.service_id.clone(), target));
            report.restored.push(entry.service_name.clone());
        }
        journal.entries.retain(|entry| !forget.contains(&entry.service_id));

        let mut failure = None;
        if !changes.is_empty() {
            if journal != saved {
                self.journal.save(&journal).map_err(Self::journal_error)?;
                saved = journal.clone();
            }
            self.store.write(T::ENTITY, &changes).map_err(Self::store_error)?;
            for (id, expected) in &changes {
                if self.read(id)?.as_ref().is_some_and(|current| current != expected) {
                    failure.get_or_insert_with(|| Error::Unverified { label: T::LABEL, service: id.clone() });
                } else {
                    journal.entries.retain(|entry| &entry.service_id != id);
                }
            }
        }
        if journal.entries.is_empty() {
            self.journal.clear().map_err(Self::journal_error)?;
        } else if journal != saved {
            self.journal.save(&journal).map_err(Self::journal_error)?;
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(report),
        }
    }
}

/// The entry's value for `spec`. A group it changes that the entry does not touch yet starts from
/// what `current` holds, so a group's original is what it held right before its first write.
fn value<T: Setting>(entry: &mut JournalEntry, current: &Dict, spec: &T::Spec) -> Dict {
    let value = T::apply(&entry.original, spec);
    let touched: Vec<_> = touched::<T>(entry).collect();
    let first: Vec<_> = T::GROUPS.iter().copied().filter(|keys| !touched.contains(keys) && group(&value, keys) != group(&entry.original, keys)).collect();
    if first.is_empty() {
        return value;
    }
    rebase(entry, current, &first);
    T::apply(&entry.original, spec)
}

/// Sets `groups` to what `current` holds in the original, the applied value and each pending one.
fn rebase(entry: &mut JournalEntry, current: &Dict, groups: &[&[&str]]) {
    for dict in std::iter::once(&mut entry.original).chain(std::iter::once(&mut entry.applied)).chain(&mut entry.pending) {
        *dict = overlay(dict, current, groups.iter().copied());
    }
}

/// `current` with `value` in the groups the entry touches and those where `value` differs from the
/// original; other groups keep what they hold now.
fn target<T: Setting>(entry: &JournalEntry, current: &Dict, value: &Dict) -> Dict {
    let touched: Vec<_> = touched::<T>(entry).collect();
    let groups = T::GROUPS.iter().copied().filter(|keys| touched.contains(keys) || group(value, keys) != group(&entry.original, keys));
    overlay(current, value, groups)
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

fn entry<'a, Spec>(journal: &'a mut Journal<Spec>, id: &str) -> &'a mut JournalEntry {
    journal.entries.iter_mut().find(|e| e.service_id == id).expect("journaled service")
}

/// The groups the applied value or a pending one changes from the original.
fn touched<T: Setting>(entry: &JournalEntry) -> impl Iterator<Item = &'static [&'static str]> + '_ {
    T::GROUPS.iter().copied().filter(move |keys| {
        let original = group(&entry.original, keys);
        std::iter::once(&entry.applied).chain(&entry.pending).any(|value| group(value, keys) != original)
    })
}

/// Whether `current` holds `value` in every group the entry touches.
fn holds<T: Setting>(entry: &JournalEntry, value: &Dict, current: &Dict) -> bool {
    touched::<T>(entry).all(|keys| group(current, keys) == group(value, keys))
}

/// Whether `current` holds the applied value or a pending one.
fn ours<T: Setting>(entry: &JournalEntry, current: &Dict) -> bool {
    std::iter::once(&entry.applied).chain(&entry.pending).any(|value| holds::<T>(entry, value, current))
}

fn group<'a>(dict: &'a Dict, keys: &[&str]) -> Vec<Option<&'a Value>> {
    keys.iter().map(|key| dict.get(*key)).collect()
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
        /// Writes stop with a failure after this service.
        pub fail_after_writing: Option<String>,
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
                if self.fail_after_writing.as_ref() == Some(id) {
                    return Err("write cut short".into());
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
                    applied: original.clone(),
                    pending: vec![Proxies::apply(&original, &spec())],
                    original,
                    overwritten: false,
                }
            })
            .collect();
        journal.0 = Some(Journal { version: JOURNAL_VERSION, spec: spec(), entries });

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
    fn a_release_forgets_every_service_and_the_next_takeover_starts_from_the_settings_then() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.set("wifi", "HTTPPort", json!(9999));
        assert!(Proxy::new(&mut store, &mut journal).release().unwrap().conflicts.is_empty());
        assert!(journal.0.is_none());

        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        assert_eq!(store.dict("wifi")["HTTPPort"], 2080);
        Proxy::new(&mut store, &mut journal).restore().unwrap();
        let wifi = store.dict("wifi");
        assert_eq!((&wifi["HTTPEnable"], &wifi["HTTPPort"]), (&json!(1), &json!(9999)));
        // What was left of ours when released is turned off, not taken as another program's.
        assert_eq!((&wifi["HTTPSEnable"], &wifi["SOCKSEnable"]), (&json!(0), &json!(0)));
    }

    #[test]
    fn a_marked_service_is_forgotten_on_release() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.set("wifi", "HTTPPort", json!(9999));
        Proxy::new(&mut store, &mut journal).restore().unwrap();
        assert!(journal.0.as_ref().unwrap().entries[0].overwritten);
        Proxy::new(&mut store, &mut journal).release().unwrap();
        assert!(journal.0.is_none());
    }

    #[test]
    fn a_restore_that_failed_is_written_again_even_where_it_landed() {
        for cut_short in [false, true] {
            let mut store = machine();
            let originals = (store.dict("wifi"), store.dict("eth"));
            let mut journal = MemJournal::default();
            Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
            // Cut short after Ethernet, or written whole but failing to take effect.
            if cut_short {
                store.fail_after_writing = Some("eth".into());
            } else {
                store.die_after_next_write = true;
            }
            assert!(matches!(Proxy::new(&mut store, &mut journal).restore(), Err(Error::Store { .. })));
            assert_eq!(store.dict("eth"), originals.1);
            assert_eq!(journal.0.as_ref().unwrap().entries.len(), 2);

            store.fail_after_writing = None;
            store.fail_writes = false;
            store.die_after_next_write = false;
            let writes = store.writes;
            let report = Proxy::new(&mut store, &mut journal).restore().unwrap();
            assert_eq!(report.restored, ["Ethernet", "Wi-Fi"]);
            assert_eq!(store.writes, writes + 1);
            assert_eq!((store.dict("wifi"), store.dict("eth")), originals);
            assert!(journal.0.is_none());
        }
    }

    #[test]
    fn a_service_no_longer_ours_is_taken_over_from_its_settings_then() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        // A release restores Ethernet and is cut short; the user then edits Ethernet.
        store.fail_after_writing = Some("eth".into());
        assert!(Proxy::new(&mut store, &mut journal).release().is_err());
        store.fail_after_writing = None;
        store.set("eth", "HTTPPort", json!(9999));
        let edited = store.dict("eth");

        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        assert_eq!(store.dict("eth")["HTTPPort"], 2080);
        Proxy::new(&mut store, &mut journal).release().unwrap();
        assert_eq!(store.dict("eth"), edited);
        assert!(journal.0.is_none());
    }

    #[test]
    fn a_port_change_cut_short_before_or_after_the_write_is_still_ours() {
        for written in [false, true] {
            let mut store = machine();
            let originals = (store.dict("wifi"), store.dict("eth"));
            let mut journal = MemJournal::default();
            Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
            // helperd dies with the new port journaled as pending, before or after writing it.
            if written {
                store.die_after_next_write = true;
            } else {
                store.fail_writes = true;
            }
            assert!(Proxy::new(&mut store, &mut journal).reconcile(&ProxySpec::mixed(2081)).is_err());
            assert_eq!(store.dict("wifi")["HTTPPort"], if written { 2081 } else { 2080 });
            assert!(journal.0.as_ref().unwrap().entries.iter().all(|e| e.applied["HTTPPort"] == 2080 && e.pending[0]["HTTPPort"] == 2081));
            store.fail_writes = false;
            store.die_after_next_write = false;

            let report = Proxy::new(&mut store, &mut journal).restore().unwrap();
            assert!(report.conflicts.is_empty());
            assert_eq!((store.dict("wifi"), store.dict("eth")), originals);
            assert!(journal.0.is_none());
        }
    }

    #[test]
    fn a_new_service_that_fails_is_tried_again_without_giving_up_the_others() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.services.insert("usb".into(), ("USB LAN".into(), Dict::new()));
        store.ignore_writes_to = Some("usb".into());
        let error = Proxy::new(&mut store, &mut journal).reconcile(&spec()).unwrap_err();
        assert_eq!(error.to_string(), "system proxy settings did not take effect on USB LAN");
        assert_eq!(store.dict("wifi")["HTTPPort"], 2080);
        assert_eq!(journal.0.as_ref().unwrap().entries.len(), 3);

        store.ignore_writes_to = None;
        let (applied, overwritten) = Proxy::new(&mut store, &mut journal).reconcile(&spec()).unwrap();
        assert_eq!(applied, ["Ethernet", "Wi-Fi", "USB LAN"]);
        assert!(overwritten.is_empty());
        assert_eq!(store.dict("usb")["HTTPPort"], 2080);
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
        assert_eq!(report.missing_services, ["Ethernet"]);
        assert!(!store.services.contains_key("eth"));
    }

    #[test]
    fn new_service_is_covered_and_restored() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.services.insert("usb".into(), ("USB LAN".into(), Dict::new()));

        let mut proxy = Proxy::new(&mut store, &mut journal);
        let (applied, overwritten) = proxy.reconcile(&spec()).unwrap();
        assert_eq!(applied, ["Ethernet", "Wi-Fi", "USB LAN"]);
        assert!(overwritten.is_empty());
        assert_eq!(proxy.reconcile(&spec()).unwrap(), (applied, overwritten));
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
            store.fail_writes = true;
            assert!(Proxy::new(&mut store, &mut journal).reconcile(&ProxySpec::mixed(2081)).is_err());
            let wifi = journal.0.as_ref().unwrap().entries.iter().find(|e| e.service_id == "wifi").unwrap().clone();
            assert_eq!((&wifi.applied["HTTPPort"], wifi.pending.len(), wifi.overwritten), (&json!(2080), 1, false));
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
            store.ignore_writes_to = Some("wifi".into());
            let next = ProxySpec::mixed(2081);
            let error = Proxy::new(&mut store, &mut journal).reconcile(&next).unwrap_err();
            assert!(matches!(error, Error::NotApplied { .. }));
            assert_eq!(error.to_string(), "system proxy settings did not take effect on Wi-Fi");
            let saved = journal.0.as_ref().unwrap();
            assert_eq!(saved.spec, next);
            let wifi = saved.entries.iter().find(|e| e.service_id == "wifi").unwrap();
            assert_eq!((&wifi.applied["HTTPPort"], &wifi.pending[0]["HTTPPort"]), (&json!(2080), &json!(2081)));
            let eth = saved.entries.iter().find(|e| e.service_id == "eth").unwrap();
            assert_eq!((&eth.applied["HTTPPort"], eth.pending.is_empty()), (&json!(2081), true));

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
    fn a_write_reporting_failure_after_it_landed_is_written_again() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        // Committed, then applying the changes failed: the value reads back, but is not confirmed.
        store.die_after_next_write = true;
        let next = ProxySpec::mixed(2081);
        assert!(Proxy::new(&mut store, &mut journal).reconcile(&next).is_err());
        assert_eq!(store.dict("wifi")["HTTPPort"], 2081);
        assert!(journal.0.as_ref().unwrap().entries.iter().all(|e| !e.overwritten && e.applied["HTTPPort"] == 2080));
        store.fail_writes = false;
        store.die_after_next_write = false;
        let writes = store.writes;
        Proxy::new(&mut store, &mut journal).reconcile(&next).unwrap();
        assert_eq!(store.writes, writes + 1);
        assert!(journal.0.as_ref().unwrap().entries.iter().all(|e| e.applied["HTTPPort"] == 2081 && e.pending.is_empty()));
        Proxy::new(&mut store, &mut journal).restore().unwrap();
        assert!(journal.0.is_none());
    }

    #[test]
    fn going_back_to_the_applied_port_writes_over_one_still_pending() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.die_after_next_write = true;
        assert!(Proxy::new(&mut store, &mut journal).reconcile(&ProxySpec::mixed(2081)).is_err());
        store.fail_writes = false;
        store.die_after_next_write = false;
        assert_eq!(store.dict("wifi")["HTTPPort"], 2081);
        Proxy::new(&mut store, &mut journal).reconcile(&spec()).unwrap();
        assert_eq!(store.dict("wifi")["HTTPPort"], 2080);
        assert!(journal.0.as_ref().unwrap().entries.iter().all(|e| e.pending.is_empty()));
    }

    #[test]
    fn a_group_never_written_keeps_what_it_holds_now() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.set("eth", "ExceptionsList", json!(["*.local", "corp.example"]));
        Proxy::new(&mut store, &mut journal).reconcile(&ProxySpec::mixed(2081)).unwrap();
        assert_eq!(store.dict("eth")["HTTPPort"], 2081);
        assert_eq!(store.dict("eth")["ExceptionsList"], json!(["*.local", "corp.example"]));
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        assert_eq!(store.dict("eth")["HTTPPort"], 2080);
        assert_eq!(store.dict("eth")["ExceptionsList"], json!(["*.local", "corp.example"]));
    }

    #[test]
    fn a_group_first_written_starts_from_what_it_holds_then() {
        for fail in [false, true] {
            let mut store = machine();
            let mut journal = MemJournal::default();
            Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
            store.set("eth", "ExceptionsList", json!(["*.local", "corp.example"]));
            let mut next = spec();
            next.exceptions.push(crate::proxy::APNS_HOST.into());
            store.fail_writes = fail;
            let _ = Proxy::new(&mut store, &mut journal).reconcile(&next);
            store.fail_writes = false;
            if !fail {
                assert_eq!(store.dict("eth")["ExceptionsList"], json!(["*.local", "corp.example", crate::proxy::APNS_HOST]));
            }
            let (applied, overwritten) = Proxy::new(&mut store, &mut journal).reconcile(&next).unwrap();
            assert!(overwritten.is_empty(), "fail={fail}: {overwritten:?}");
            assert!(applied.contains(&"Ethernet".to_owned()));
        }
    }

    #[test]
    fn a_group_never_written_is_left_to_whoever_changes_it() {
        let mut store = machine();
        let mut journal = MemJournal::default();
        Proxy::new(&mut store, &mut journal).enable(&spec()).unwrap();
        store.set("wifi", "ProxyAutoConfigEnable", json!(1));
        let writes = store.writes;
        let (_, overwritten) = Proxy::new(&mut store, &mut journal).reconcile(&spec()).unwrap();
        assert!(overwritten.is_empty());
        assert_eq!(store.writes, writes);
        Proxy::new(&mut store, &mut journal).reconcile(&ProxySpec::mixed(2081)).unwrap();
        assert_eq!(store.dict("wifi")["HTTPPort"], 2081);
        assert_eq!(store.dict("wifi")["ProxyAutoConfigEnable"], 1);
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
}
