//! Profiles (sing-box configs), local or downloaded from a URL, plus the few settings the GUI
//! remembers. Modeled on sing-box for Apple: an ordered index of `{id, name, source}` in
//! `profiles.json`, each profile's content in `profiles/<id>.json`, and remote profiles that
//! update themselves every so many minutes.
//!
//! One built-in profile, [`DEFAULT`] (id [`DEFAULT_ID`]), is always there: it lives in the code,
//! not in a file, so it can be neither edited nor removed. helperd never reads these (it runs as
//! root and must stay out of the user's files, TCC); the GUI sends the content.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
pub use singbox_config::{ApiOverrides, DEFAULT_API_PORT, DEFAULT_PROXY_PORT, DnsMode, Family, Overrides, TunOverrides, is_prefix};
use lifecycle::state_file::SaveError;
use singbox_config::Config;

use crate::subscription::SubscriptionInfo;

/// A profile's id: a random UUID (version 4), written in its hyphenated form, so ids from
/// different machines do not collide and a removed profile's id is never given out again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProfileId(u128);

impl ProfileId {
    /// A new random id.
    pub fn random() -> Self {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("system randomness");
        let bits = u128::from_be_bytes(bytes);
        // Version 4 in bits 76..80, RFC 4122 variant in bits 62..64.
        Self((bits & !(0xf << 76) & !(0b11 << 62)) | (0x4 << 76) | (0b10 << 62))
    }

    #[cfg(test)]
    pub(crate) const fn test(n: u128) -> Self {
        Self(n)
    }
}

impl std::fmt::Display for ProfileId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.0;
        write!(
            f,
            "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
            n >> 96,
            (n >> 80) & 0xffff,
            (n >> 64) & 0xffff,
            (n >> 48) & 0xffff,
            n & 0xffff_ffff_ffff
        )
    }
}

impl std::str::FromStr for ProfileId {
    type Err = String;

    /// Accepts the hyphenated form only, in either case.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || format!("invalid profile ID {s}");
        let bytes = s.as_bytes();
        if bytes.len() != 36 {
            return Err(invalid());
        }
        let mut n = 0u128;
        for (i, &b) in bytes.iter().enumerate() {
            if matches!(i, 8 | 13 | 18 | 23) {
                if b != b'-' {
                    return Err(invalid());
                }
                continue;
            }
            let digit = (b as char).to_digit(16).ok_or_else(invalid)?;
            n = (n << 4) | u128::from(digit);
        }
        Ok(Self(n))
    }
}

impl Serialize for ProfileId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ProfileId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The built-in profile's name and id (the nil UUID).
pub const DEFAULT: &str = "默认配置";
pub const DEFAULT_ID: ProfileId = ProfileId(0);

/// Remote profiles update at most this often, and this often when no interval is set.
pub const MIN_INTERVAL_MINUTES: u32 = 15;
pub const DEFAULT_INTERVAL_MINUTES: u32 = 60;

/// The built-in profile: straight to the internet. It starts without anything imported, is what
/// remains when every other profile is gone, and is what a new local profile starts from. It
/// resolves through the servers the network's DHCP server names, not the system DNS, which points
/// at the tun inbound while that is on.
pub const DEFAULT_CONFIG: &str = r#"{
  "log": { "level": "info" },
  "dns": { "servers": [{ "type": "dhcp", "tag": "dhcp" }] },
  "outbounds": [{ "type": "direct", "tag": "direct" }],
  "route": { "final": "direct", "default_domain_resolver": "dhcp" }
}
"#;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    Invalid(#[from] singbox_config::Error),
    #[error("profile {0} not found")]
    NotFound(ProfileId),
    #[error("the built-in profile cannot be changed")]
    BuiltIn,
    #[error("empty name")]
    EmptyName,
    #[error("no content downloaded from the new URL")]
    MissingDownload,
    #[error("content over {} MiB", helper_api::MAX_CONFIG_BYTES >> 20)]
    TooLarge,
    /// `settings.json` was read but is not a JSON object.
    #[error("{path}: {message}")]
    MalformedSettings { path: PathBuf, message: String },
}

impl From<Error> for crate::Error {
    fn from(error: Error) -> Self {
        use crate::ErrorKind as K;
        let kind = match &error {
            Error::Io { source, .. } => return crate::Error::new(crate::error::io_kind(source), error.to_string()),
            Error::Invalid(_) => K::InvalidProfile,
            Error::NotFound(_) => K::ProfileNotFound,
            Error::BuiltIn => K::BuiltInProfile,
            Error::EmptyName => return K::EmptyName.into(),
            Error::MissingDownload => K::Other,
            Error::TooLarge => return K::TooLarge.into(),
            Error::MalformedSettings { .. } => K::MalformedSettings,
        };
        crate::Error::new(kind, error.to_string())
    }
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |source| Error::Io { path: path.to_owned(), source }
}

/// Each field missing from the file takes its default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The profile a switch starts the core with.
    pub selected_profile_id: Option<ProfileId>,
    /// The local proxy (the inbound helperd adds for the system proxy), the `api` service and the
    /// tun inbound, as every start sets them. Ports 0: the defaults.
    pub overrides: Overrides,
    /// What the macOS menu bar shows beside the icon while the core runs.
    pub menu_bar_rate: MenuBarRate,
    /// The tray menu's outbound group rows show their selected node.
    pub tray_selection: bool,
    /// Windows: Explorer's menu offers to send files with Taildrop.
    pub taildrop_menu: bool,
    /// Events that ended by then (unix ms) have been listed.
    pub events_seen: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            selected_profile_id: None,
            overrides: Overrides::default(),
            menu_bar_rate: MenuBarRate::default(),
            tray_selection: true,
            taildrop_menu: true,
            events_seen: 0,
        }
    }
}

/// Settings as read from `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSettings {
    pub settings: Settings,
    /// The fields whose values could not be read and took their defaults, as paths such as
    /// `overrides.tun.dns_mode`, in the order of [`Settings`].
    pub defaulted: Vec<String>,
}

/// Reads settings field by field. A field that is missing takes its default; one whose value does
/// not parse takes its default and is named; a nested object that is not an object takes its
/// default whole. Unknown fields are ignored.
mod lenient {
    use serde::de::DeserializeOwned;
    use serde_json::{Map, Value};

    use super::{ApiOverrides, LoadedSettings, Overrides, Settings, TunOverrides};

    struct Fields<'a, 'b> {
        object: &'a Map<String, Value>,
        /// The path of `object`, empty at the top.
        prefix: String,
        defaulted: &'b mut Vec<String>,
    }

    impl Fields<'_, '_> {
        fn path(&self, key: &str) -> String {
            if self.prefix.is_empty() { key.to_owned() } else { format!("{}.{key}", self.prefix) }
        }

        fn get<T: DeserializeOwned>(&mut self, key: &str, default: T) -> T {
            let Some(value) = self.object.get(key) else { return default };
            T::deserialize(value).unwrap_or_else(|_| {
                self.defaulted.push(self.path(key));
                default
            })
        }

        fn nested<T>(&mut self, key: &str, default: T, read: impl FnOnce(&mut Fields) -> T) -> T {
            let object = self.object;
            match object.get(key) {
                None => default,
                Some(Value::Object(object)) => read(&mut Fields { object, prefix: self.path(key), defaulted: self.defaulted }),
                Some(_) => {
                    self.defaulted.push(self.path(key));
                    default
                }
            }
        }
    }

    pub(super) fn settings(object: &Map<String, Value>) -> LoadedSettings {
        let mut defaulted = Vec::new();
        let d = Settings::default();
        let f = &mut Fields { object, prefix: String::new(), defaulted: &mut defaulted };
        let settings = Settings {
            selected_profile_id: f.get("selected_profile_id", d.selected_profile_id),
            overrides: f.nested("overrides", d.overrides, overrides),
            menu_bar_rate: f.get("menu_bar_rate", d.menu_bar_rate),
            tray_selection: f.get("tray_selection", d.tray_selection),
            taildrop_menu: f.get("taildrop_menu", d.taildrop_menu),
            events_seen: f.get("events_seen", d.events_seen),
        };
        LoadedSettings { settings, defaulted }
    }

    fn overrides(f: &mut Fields) -> Overrides {
        let d = Overrides::default();
        Overrides {
            proxy_port: f.get("proxy_port", d.proxy_port),
            allow_lan: f.get("allow_lan", d.allow_lan),
            api: f.nested("api", d.api, api),
            tun: f.nested("tun", d.tun, tun),
        }
    }

    fn api(f: &mut Fields) -> ApiOverrides {
        let d = ApiOverrides::default();
        ApiOverrides {
            port: f.get("port", d.port),
            secret: f.get("secret", d.secret),
            allow_lan: f.get("allow_lan", d.allow_lan),
            allow_origin: f.get("allow_origin", d.allow_origin),
            allow_private_network: f.get("allow_private_network", d.allow_private_network),
        }
    }

    fn tun(f: &mut Fields) -> TunOverrides {
        let d = TunOverrides::default();
        TunOverrides {
            address: f.get("address", d.address),
            route_exclude_address: f.get("route_exclude_address", d.route_exclude_address),
            exclude_apns: f.get("exclude_apns", d.exclude_apns),
            strict_route: f.get("strict_route", d.strict_route),
            dns_mode: f.get("dns_mode", d.dns_mode),
        }
    }
}

/// The rate beside the menu bar icon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MenuBarRate {
    /// The icon alone.
    #[default]
    Off,
    /// Upload above download.
    Split,
    /// Upload plus download on one line.
    Total,
}

/// A secret for the `api` service, as helperd makes one up.
pub fn new_secret() -> String {
    lifecycle::supervisor::random_secret().expect("system randomness")
}

/// Where a profile's content comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Source {
    Local,
    Remote(Remote),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remote {
    pub url: String,
    pub auto_update: bool,
    /// Minutes between automatic updates; 0 means [`DEFAULT_INTERVAL_MINUTES`].
    #[serde(default)]
    pub interval_minutes: u32,
    /// Unix ms of the last successful download. A remote profile only exists once downloaded.
    pub last_updated: i64,
    /// What the last download's `subscription-userinfo` reported for this URL; None when it
    /// reported nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<SubscriptionInfo>,
}

impl Remote {
    pub fn new(url: impl Into<String>, auto_update: bool, interval_minutes: u32, last_updated: i64) -> Self {
        Self { url: url.into(), auto_update, interval_minutes, last_updated, subscription: None }
    }

    /// The interval automatic updates actually use, in minutes.
    pub fn interval(&self) -> u32 {
        match self.interval_minutes {
            0 => DEFAULT_INTERVAL_MINUTES,
            n => n.max(MIN_INTERVAL_MINUTES),
        }
    }

    /// Whether an automatic update is due at `now_ms`: an interval after the last download, or
    /// after the last failed attempt, so a broken URL is not fetched every minute.
    pub fn due(&self, now_ms: i64, last_failure_ms: Option<i64>) -> bool {
        self.next_update(last_failure_ms).is_some_and(|at| now_ms >= at)
    }

    /// When the next automatic update is due, in Unix ms; None when automatic updates are off.
    pub fn next_update(&self, last_failure_ms: Option<i64>) -> Option<i64> {
        if !self.auto_update {
            return None;
        }
        let since = last_failure_ms.map_or(self.last_updated, |failed| failed.max(self.last_updated));
        Some(since + i64::from(self.interval()) * 60_000)
    }
}

/// Where [`Profiles::reorder_profile`] puts a profile: next to another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReorderPosition {
    Before(ProfileId),
    After(ProfileId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: ProfileId,
    pub name: String,
    /// [`DEFAULT`]: read-only, always listed first.
    pub builtin: bool,
    pub source: Source,
    /// Its content's size and last change; the built-in one has no file and no change time.
    pub file_metadata: Option<FileMetadata>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileMetadata {
    pub size: u64,
    /// Unix milliseconds.
    pub modified: Option<i64>,
}

impl Profile {
    pub fn remote(&self) -> Option<&Remote> {
        match &self.source {
            Source::Remote(remote) => Some(remote),
            Source::Local => None,
        }
    }

    /// Its content can be changed in the editor: local and not built in. Remote content comes
    /// from its URL.
    pub fn editable(&self) -> bool {
        !self.builtin && self.source == Source::Local
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    id: ProfileId,
    name: String,
    source: Source,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Index {
    profiles: Vec<Entry>,
}

#[derive(Clone)]
pub struct Profiles {
    /// e.g. `~/Library/Application Support/gpui-box`.
    data_dir: PathBuf,
    index: Index,
}

impl Profiles {
    /// Opens the profiles in `data_dir`; none yet is an empty list.
    pub fn open(data_dir: &Path) -> Result<Self, Error> {
        let dir = data_dir.join("profiles");
        std::fs::create_dir_all(&dir).map_err(io(&dir))?;
        let mut profiles = Self { data_dir: data_dir.to_owned(), index: Index::default() };
        let path = profiles.index_path();
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(index) => profiles.index = index,
                Err(error) => {
                    let bad = path.with_extension("json.bad");
                    std::fs::rename(&path, &bad).map_err(io(&path))?;
                    tracing::warn!(path = %path.display(), backup = %bad.display(), %error, "invalid profile index, using an empty index");
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(&path)(e)),
        }
        Ok(profiles)
    }

    /// The built-in profile first, then the others in their order.
    pub fn list(&self) -> Vec<Profile> {
        let builtin = Profile {
            id: DEFAULT_ID,
            name: DEFAULT.into(),
            builtin: true,
            source: Source::Local,
            file_metadata: Some(FileMetadata { size: DEFAULT_CONFIG.len() as u64, modified: None }),
        };
        let others = self.index.profiles.iter().map(|entry| Profile {
            id: entry.id,
            name: entry.name.clone(),
            builtin: false,
            source: entry.source.clone(),
            file_metadata: std::fs::metadata(self.content_path(entry.id)).ok().map(|meta| FileMetadata {
                size: meta.len(),
                modified: meta
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64),
            }),
        });
        std::iter::once(builtin).chain(others).collect()
    }

    pub fn get(&self, id: ProfileId) -> Option<Profile> {
        self.list().into_iter().find(|p| p.id == id)
    }

    /// Adds a profile. A name already taken gets " 2", " 3"… added. Returns the id.
    pub fn create(&mut self, name: &str, source: Source, content: &Checked) -> Result<ProfileId, Error> {
        self.insert(self.index.profiles.len(), name, source, content)
    }

    /// [`Self::create`] at index position `at`, with one save of the index; nothing is left when
    /// that save fails.
    fn insert(&mut self, at: usize, name: &str, source: Source, content: &Checked) -> Result<ProfileId, Error> {
        let name = self.unique_name(name, None)?;
        let id = ProfileId::random();
        let path = self.content_path(id);
        if let Err(error) = replace(&path, content.as_bytes()) {
            // Not synced, a crash could take it back from under the index: it goes.
            if matches!(error, SaveError::Unsynced { .. }) {
                let _ = std::fs::remove_file(&path);
            }
            return Err(save_error(error));
        }
        self.index.profiles.insert(at, Entry { id, name, source });
        if let Err(error) = self.save_index() {
            self.index.profiles.remove(at);
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        Ok(id)
    }

    /// Adds a file read by [`read_import`] as a local profile named after the file, unless `name`
    /// is given.
    pub fn import(&mut self, import: &Import, name: Option<&str>) -> Result<ProfileId, Error> {
        let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&import.stem);
        self.create(if name.trim().is_empty() { "配置" } else { name }, Source::Local, &import.content)
    }

    pub fn read(&self, id: ProfileId) -> Result<String, Error> {
        if id == DEFAULT_ID {
            return Ok(DEFAULT_CONFIG.into());
        }
        self.entry(id)?;
        let path = self.content_path(id);
        std::fs::read_to_string(&path).map_err(io(&path))
    }

    /// Replaces a local profile's content.
    pub fn write(&mut self, id: ProfileId, content: &Checked) -> Result<(), Error> {
        let entry = self.entry(id)?;
        if entry.source != Source::Local {
            return Err(Error::BuiltIn);
        }
        write_atomic(&self.content_path(id), content.as_bytes())
    }

    /// Renames a profile and changes its source settings. The type cannot change. A new URL
    /// comes with `download`, its content, and `source` carries the download's
    /// time and subscription; otherwise a remote profile keeps its content, last update time and
    /// subscription. Returns the name it got.
    pub fn edit(&mut self, id: ProfileId, name: &str, source: Source, download: Option<&Checked>) -> Result<String, Error> {
        let name = self.unique_name(name, Some(id))?;
        let (source, download) = match (&self.entry(id)?.source, source) {
            (Source::Local, _) => (Source::Local, None),
            (Source::Remote(old), Source::Remote(new)) if old.url == new.url => (Source::Remote(Remote { last_updated: old.last_updated, subscription: old.subscription.clone(), ..new }), None),
            (Source::Remote(_), Source::Remote(new)) => {
                let content = download.ok_or(Error::MissingDownload)?;
                (Source::Remote(new), Some(content))
            }
            (Source::Remote(old), Source::Local) => (Source::Remote(old.clone()), None),
        };
        // The new URL's content goes in with the index, or not at all.
        let path = self.content_path(id);
        let replaced = match download {
            Some(content) => {
                let old = std::fs::read(&path).map_err(io(&path))?;
                if let Err(error) = replace(&path, content.as_bytes()) {
                    // Not synced, a crash could pair the new URL with the old content.
                    if matches!(error, SaveError::Unsynced { .. }) {
                        let _ = write_atomic(&path, &old);
                    }
                    return Err(save_error(error));
                }
                Some(old)
            }
            None => None,
        };
        let entry = self.entry_mut(id)?;
        let previous = std::mem::replace(entry, Entry { id, name: name.clone(), source });
        if let Err(error) = self.save_index() {
            *self.entry_mut(id)? = previous;
            if let Some(old) = replaced {
                let _ = write_atomic(&path, &old);
            }
            return Err(error);
        }
        Ok(name)
    }

    /// Replaces a remote profile's content with a fresh download. Returns whether the content
    /// changed.
    pub fn store_download(&mut self, id: ProfileId, content: &Checked) -> Result<bool, Error> {
        if !matches!(self.entry(id)?.source, Source::Remote(_)) {
            return Err(Error::BuiltIn);
        }
        let path = self.content_path(id);
        let changed = std::fs::read_to_string(&path).ok().as_deref() != Some(content);
        if changed {
            write_atomic(&path, content.as_bytes())?;
        }
        Ok(changed)
    }

    /// Sets a remote profile's update time and the subscription its download reported, then saves
    /// the index. They stay set when the save fails.
    pub fn record_download(&mut self, id: ProfileId, subscription: Option<SubscriptionInfo>, now_ms: i64) -> Result<(), Error> {
        let Source::Remote(remote) = &mut self.entry_mut(id)?.source else {
            return Err(Error::BuiltIn);
        };
        remote.last_updated = now_ms;
        remote.subscription = subscription;
        self.save_index()
    }

    /// Copies any profile, the built-in one included, into a new local one right after it.
    pub fn duplicate(&mut self, id: ProfileId) -> Result<ProfileId, Error> {
        let content = Checked::new(self.read(id)?)?;
        let name = self.get(id).ok_or(Error::NotFound(id))?.name;
        let after = if id == DEFAULT_ID { 0 } else { self.position(id)? + 1 };
        self.insert(after, &format!("{name} 副本"), Source::Local, &content)
    }

    /// Moves a profile next to another; the built-in one stays first.
    pub fn reorder_profile(&mut self, id: ProfileId, place: ReorderPosition) -> Result<(), Error> {
        let from = self.position(id)?;
        let (ReorderPosition::Before(target) | ReorderPosition::After(target)) = place;
        if target == id {
            return Ok(());
        }
        let entry = self.index.profiles.remove(from);
        let to = match place {
            _ if target == DEFAULT_ID => Ok(0),
            ReorderPosition::Before(target) => self.position(target),
            ReorderPosition::After(target) => self.position(target).map(|at| at + 1),
        };
        match to {
            Ok(to) => {
                self.index.profiles.insert(to, entry);
                let saved = self.save_index();
                if saved.is_err() {
                    let entry = self.index.profiles.remove(to);
                    self.index.profiles.insert(from, entry);
                }
                saved
            }
            Err(error) => {
                self.index.profiles.insert(from, entry);
                Err(error)
            }
        }
    }

    pub fn remove(&mut self, id: ProfileId) -> Result<(), Error> {
        let at = self.position(id)?;
        let entry = self.index.profiles.remove(at);
        match replace(&self.index_path(), &self.index_bytes()) {
            Ok(()) => {}
            // Removed, but a crash could bring back an index that lists it: its content stays.
            Err(error @ SaveError::Unsynced { .. }) => {
                tracing::warn!(%error, "profile index written; the removed profile's content kept");
                return Ok(());
            }
            Err(error) => {
                self.index.profiles.insert(at, entry);
                return Err(save_error(error));
            }
        }
        let path = self.content_path(id);
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&path)(e)),
            _ => Ok(()),
        }
    }

    /// The file holding a profile's content; the built-in one has none.
    pub fn content_path(&self, id: ProfileId) -> PathBuf {
        self.data_dir.join("profiles").join(format!("{id}.json"))
    }

    /// The profile a switch starts the core with: the selected one, or the built-in profile when
    /// none is selected or the selected one is gone.
    pub fn selected_profile_id(&self, settings: &Settings) -> ProfileId {
        settings.selected_profile_id.filter(|&id| self.entry(id).is_ok()).unwrap_or(DEFAULT_ID)
    }

    /// Whether `id` is in use and cannot be removed: the profile the core runs (`running`), or
    /// the selected one while a core is up or on its way (`starting_or_running`), which may be a
    /// replacement still being checked.
    pub fn in_use(&self, id: ProfileId, settings: &Settings, running: Option<ProfileId>, starting_or_running: bool) -> bool {
        running == Some(id) || (starting_or_running && self.selected_profile_id(settings) == id)
    }

    /// What a switch turned on runs: the selected profile's content as it is on disk now, with
    /// the overrides of `settings`.
    pub fn run_config(&self, settings: &Settings) -> Result<crate::helper::RunConfig, Error> {
        let profile_id = self.selected_profile_id(settings);
        let config_json = self.read(profile_id)?;
        Ok(crate::helper::RunConfig { config_json, overrides: settings.overrides.clone(), profile_id })
    }

    /// The saved settings; the defaults when there are none. A file that cannot be read
    /// ([`Error::Io`]) or is not a JSON object ([`Error::MalformedSettings`]) is an error, and is
    /// left as it is. In an object, unknown fields are ignored and a field whose value cannot be
    /// read takes its default, named in [`LoadedSettings::defaulted`].
    pub fn settings(&self) -> Result<LoadedSettings, Error> {
        let path = self.settings_path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LoadedSettings { settings: Settings::default(), defaulted: Vec::new() }),
            Err(e) => return Err(io(&path)(e)),
        };
        let malformed = |message: String| Error::MalformedSettings { path: path.clone(), message };
        match serde_json::from_slice(&bytes).map_err(|e| malformed(e.to_string()))? {
            serde_json::Value::Object(object) => Ok(lenient::settings(&object)),
            _ => Err(malformed("not a JSON object".into())),
        }
    }

    /// `settings` with `change` made, once saved; `None` when `change` changes nothing.
    pub fn update_settings(&self, settings: &Settings, change: impl FnOnce(&mut Settings)) -> Result<Option<Settings>, Error> {
        let mut changed = settings.clone();
        change(&mut changed);
        if changed == *settings {
            return Ok(None);
        }
        let bytes = serde_json::to_vec_pretty(&changed).expect("settings serialize");
        write_atomic(&self.settings_path(), &bytes)?;
        Ok(Some(changed))
    }

    fn entry(&self, id: ProfileId) -> Result<&Entry, Error> {
        if id == DEFAULT_ID {
            return Err(Error::BuiltIn);
        }
        self.index.profiles.iter().find(|e| e.id == id).ok_or(Error::NotFound(id))
    }

    fn entry_mut(&mut self, id: ProfileId) -> Result<&mut Entry, Error> {
        if id == DEFAULT_ID {
            return Err(Error::BuiltIn);
        }
        self.index.profiles.iter_mut().find(|e| e.id == id).ok_or(Error::NotFound(id))
    }

    fn position(&self, id: ProfileId) -> Result<usize, Error> {
        self.entry(id)?;
        Ok(self.index.profiles.iter().position(|e| e.id == id).expect("entry exists"))
    }

    /// `name` trimmed, with " 2", " 3"… added while another profile (not `except`) has it.
    fn unique_name(&self, name: &str, except: Option<ProfileId>) -> Result<String, Error> {
        let stem: String = name.trim().chars().filter(|c| !c.is_control()).collect();
        if stem.is_empty() {
            return Err(Error::EmptyName);
        }
        let taken = |candidate: &str| {
            candidate == DEFAULT || self.index.profiles.iter().any(|e| Some(e.id) != except && e.name == candidate)
        };
        let mut name = stem.clone();
        let mut n = 1;
        while taken(&name) {
            n += 1;
            name = format!("{stem} {n}");
        }
        Ok(name)
    }

    fn save_index(&self) -> Result<(), Error> {
        write_atomic(&self.index_path(), &self.index_bytes())
    }

    fn index_bytes(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(&self.index).expect("index serializes")
    }

    fn index_path(&self) -> PathBuf {
        self.data_dir.join("profiles.json")
    }

    fn settings_path(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }
}

/// Reads `path` as UTF-8 text, stopping once it is over the size limit.
/// A file to import as a local profile, read by [`read_import`].
pub struct Import {
    content: Checked,
    /// The file's name without its extension.
    stem: String,
}

/// Reads and checks a JSON file to import with [`Profiles::import`].
pub fn read_import(source: &Path) -> Result<Import, Error> {
    let content = Checked::new(read_limited(source)?)?;
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(Import { content, stem })
}

fn read_limited(path: &Path) -> Result<String, Error> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let limit = helper_api::MAX_CONFIG_BYTES as u64 + 1;
    std::fs::File::open(path).and_then(|file| file.take(limit).read_to_end(&mut bytes)).map_err(io(path))?;
    if bytes.len() > helper_api::MAX_CONFIG_BYTES {
        return Err(Error::TooLarge);
    }
    String::from_utf8(bytes).map_err(|e| io(path)(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
}

/// Checks that a profile's content fits in a request to helperd and parses (JSON with comments,
/// the parts helperd rewrites in shape). `sing-box check` does the rest.
pub fn validate(text: &str) -> Result<(), Error> {
    if text.len() > helper_api::MAX_CONFIG_BYTES {
        return Err(Error::TooLarge);
    }
    Config::parse(text).map(drop).map_err(Error::from)
}

/// Profile content that fits in a request to helperd and parses: made only by [`Checked::new`]
/// and [`Checked::content`], which run [`validate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked(String);

impl Checked {
    /// `text` once [`validate`] accepts it.
    pub fn new(text: String) -> Result<Self, Error> {
        validate(&text)?;
        Ok(Self(text))
    }

    /// `text` once [`check_content`] accepts it, with its errors.
    pub fn content(text: String) -> Result<Self, crate::Error> {
        check_content(&text)?;
        Ok(Self(text))
    }
}

impl std::ops::Deref for Checked {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

/// Parses content, preserving parse errors for objects and identifying other input.
pub fn check_content(text: &str) -> Result<(), crate::Error> {
    use std::io::{BufReader, Read};

    validate(text).map_err(|error| {
        if matches!(error, Error::TooLarge) {
            return error.into();
        }
        let first = BufReader::new(json_comments::StripComments::new(text.as_bytes())).bytes().find(|byte| !byte.as_ref().is_ok_and(u8::is_ascii_whitespace));
        if matches!(first, Some(Ok(b'{'))) { error.into() } else { crate::ErrorKind::NotAProfile.into() }
    })
}

/// A profile's content re-indented (comments dropped), for the editor's Format.
pub fn pretty(text: &str) -> Result<String, Error> {
    Config::pretty(text).map_err(Error::from)
}

/// Replaces `path` with `bytes`; an error leaves it as it was. Replaced but with its directory not
/// synced, readers see the new content and so does this: it is logged, not an error.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    match replace(path, bytes) {
        Ok(()) => Ok(()),
        Err(error @ SaveError::Unsynced { .. }) => {
            tracing::warn!(%error, "profile data written");
            Ok(())
        }
        Err(error) => Err(save_error(error)),
    }
}

/// Replaces `path` with `bytes` and syncs its directory; [`SaveError::Unsynced`] when only that
/// sync failed, `path` replaced.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), SaveError> {
    let tmp = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    lifecycle::state_file::write_atomic(path, bytes, &tmp, &options)
}

fn save_error(error: SaveError) -> Error {
    match error {
        SaveError::Unchanged { path, error } | SaveError::Unsynced { path, error } => Error::Io { path, source: error },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(text: &str) -> Checked {
        Checked::new(text.into()).unwrap()
    }

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn names(profiles: &Profiles) -> Vec<String> {
        profiles.list().into_iter().map(|p| p.name).collect()
    }

    #[test]
    fn content_check_accepts_leading_comments() {
        for text in ["// subscription\n{}", " /* profile */ \n // local\n{}", "{}"] {
            assert_eq!(check_content(text), Ok(()));
        }
    }

    #[test]
    fn content_check_identifies_non_configuration_input() {
        for text in ["<html>error</html>", "// error\n<html>error</html>", "/* error */ []", ""] {
            assert_eq!(check_content(text), Err(crate::ErrorKind::NotAProfile.into()));
        }
    }

    #[test]
    fn content_check_keeps_object_parse_errors() {
        for text in ["{", "/* config */ {\"inbounds\": false}"] {
            assert_eq!(check_content(text), Err(validate(text).unwrap_err().into()));
        }
    }

    #[test]
    fn content_over_the_request_limit_is_not_written() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let fits = format!("{{\"log\": {{}}}}{}", " ".repeat(helper_api::MAX_CONFIG_BYTES - 11));
        let id = profiles.create("a", Source::Local, &c(&fits)).unwrap();
        let over = format!("{fits} ");
        assert_eq!(check_content(&over), Err(crate::ErrorKind::TooLarge.into()));
        assert!(matches!(Checked::new(over.clone()), Err(Error::TooLarge)));
        let file = data.path().join("over.json");
        std::fs::write(&file, &over).unwrap();
        assert!(matches!(read_import(&file), Err(Error::TooLarge)));
        // The limit falls inside a character.
        std::fs::write(&file, format!("{fits}é")).unwrap();
        assert!(matches!(read_import(&file), Err(Error::TooLarge)));
        assert_eq!(profiles.read(id).unwrap(), fits);
        assert_eq!(profiles.list().len(), 2, "the default and the one that fits");
    }

    #[cfg(unix)]
    #[test]
    fn profile_files_keep_default_creation_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let data = tempfile::tempdir().unwrap();
        let reference = write(data.path(), "reference", "");
        let mode = std::fs::metadata(reference).unwrap().permissions().mode() & 0o777;
        let mut profiles = Profiles::open(data.path()).unwrap();
        let id = profiles.create("local", Source::Local, &c("{}")).unwrap();
        profiles.write(id, &c(DEFAULT_CONFIG)).unwrap();
        profiles.update_settings(&Settings::default(), |s| s.events_seen = 1).unwrap();

        for path in [profiles.index_path(), profiles.content_path(id), profiles.settings_path()] {
            assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, mode);
        }
    }

    #[test]
    fn ids_are_random_version_4_uuids() {
        let id = ProfileId::random();
        let text = id.to_string();
        assert_eq!(text.len(), 36);
        assert_eq!(&text[14..15], "4");
        assert!(matches!(&text[19..20], "8" | "9" | "a" | "b"), "{text}");
        assert_eq!(text.parse::<ProfileId>(), Ok(id));
        assert_eq!(text.to_uppercase().parse::<ProfileId>(), Ok(id));
        assert_ne!(ProfileId::random(), id);
        assert_eq!(DEFAULT_ID.to_string(), "00000000-0000-0000-0000-000000000000");
        let fixed = ProfileId::test(0x0123_4567_89ab_4def_8123_4567_89ab_cdef);
        assert_eq!(fixed.to_string(), "01234567-89ab-4def-8123-456789abcdef");
        assert_eq!("01234567-89AB-4DEF-8123-456789ABCDEF".parse::<ProfileId>(), Ok(fixed));
        for bad in [
            "",
            "1",
            "00000000000000000000000000000000",
            "00000000-0000-0000-0000-00000000000g",
            "00000000_0000-0000-0000-000000000000",
            "0000000é-0000-0000-0000-00000000000",
            "00000000-0000-0000-0000-0000000000é",
        ] {
            assert!(bad.parse::<ProfileId>().is_err(), "{bad}");
        }
    }

    #[test]
    fn index_and_files_use_the_uuid() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let id = profiles.create("a", Source::Local, &c("{\"log\": {}}")).unwrap();
        assert_eq!(profiles.content_path(id), data.path().join("profiles").join(format!("{id}.json")));
        assert_eq!(std::fs::read_to_string(data.path().join("profiles").join(format!("{id}.json"))).unwrap(), "{\"log\": {}}");
        let index: serde_json::Value = serde_json::from_slice(&std::fs::read(profiles.index_path()).unwrap()).unwrap();
        assert_eq!(index, serde_json::json!({"profiles": [{"id": id.to_string(), "name": "a", "source": {"type": "local"}}]}));
        profiles.update_settings(&Settings::default(), |s| s.selected_profile_id = Some(id)).unwrap();
        let text = std::fs::read_to_string(profiles.settings_path()).unwrap();
        assert!(text.contains(&format!(r#""selected_profile_id": "{id}""#)), "{text}");
    }

    #[test]
    fn corrupt_index_is_kept_and_replaced_with_an_empty_index() {
        let data = tempfile::tempdir().unwrap();
        write(data.path(), "profiles.json.bad", "older backup");
        write(data.path(), "profiles.json", "{broken");

        let mut profiles = Profiles::open(data.path()).unwrap();
        assert_eq!(names(&profiles), [DEFAULT]);
        assert_eq!(std::fs::read_to_string(data.path().join("profiles.json.bad")).unwrap(), "{broken");
        profiles.create("new", Source::Local, &c("{}")).unwrap();
        assert_eq!(names(&Profiles::open(data.path()).unwrap()), [DEFAULT, "new"]);
        assert_eq!(std::fs::read_to_string(data.path().join("profiles.json.bad")).unwrap(), "{broken");
    }

    #[test]
    fn the_running_profile_and_a_selected_one_on_its_way_are_in_use() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let (a, b, c) = (profiles.create("a", Source::Local, &c("{}")).unwrap(), profiles.create("b", Source::Local, &c("{}")).unwrap(), profiles.create("c", Source::Local, &c("{}")).unwrap());
        let selected_b = Settings { selected_profile_id: Some(b), ..Settings::default() };
        // a runs while b, selected, is checked.
        let in_use = |id, running, on_its_way| profiles.in_use(id, &selected_b, running, on_its_way);
        assert_eq!([a, b, c].map(|id| in_use(id, Some(a), true)), [true, true, false]);
        // b runs.
        assert_eq!([a, b, c].map(|id| in_use(id, Some(b), true)), [false, true, false]);
        // Stopped or failed: no process, nothing on its way.
        assert_eq!([a, b, c].map(|id| in_use(id, None, false)), [false, false, false]);
    }

    #[test]
    fn the_run_config_is_the_selected_profiles_content_on_disk_now() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let id = profiles.create("a", Source::Local, &c("{}")).unwrap();
        let settings = Settings { selected_profile_id: Some(id), ..Settings::default() };
        assert_eq!(profiles.run_config(&settings).unwrap().config_json, "{}");
        // Edited by another program.
        std::fs::write(profiles.content_path(id), r#"{"log": {}}"#).unwrap();
        let run = profiles.run_config(&settings).unwrap();
        assert_eq!((run.config_json.as_str(), &run.overrides, run.profile_id), (r#"{"log": {}}"#, &settings.overrides, id));
        std::fs::remove_file(profiles.content_path(id)).unwrap();
        assert!(profiles.run_config(&settings).is_err());
    }

    #[test]
    fn create_after_corrupt_index_preserves_existing_content() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let old = profiles.create("old", Source::Local, &c(DEFAULT_CONFIG)).unwrap();
        let path = profiles.content_path(old);
        let orphan = write(&data.path().join("profiles"), "orphan.json", "orphaned content");
        write(data.path(), "profiles.json", "{broken");

        let mut profiles = Profiles::open(data.path()).unwrap();
        let new = profiles.create("new", Source::Local, &c("{}")).unwrap();
        assert_ne!(new, old);
        assert_eq!(std::fs::read_to_string(path).unwrap(), DEFAULT_CONFIG);
        assert_eq!(std::fs::read_to_string(orphan).unwrap(), "orphaned content");
        assert_eq!(profiles.read(new).unwrap(), "{}");
        assert_eq!(Profiles::open(data.path()).unwrap().read(new).unwrap(), "{}");
    }

    #[test]
    fn import_checks_names_and_summarizes() {
        let data = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let good = write(
            src.path(),
            "home.json",
            r#"{
                // comments are fine, like in sing-box
                "inbounds": [{"type": "mixed", "listen": "::", "listen_port": 7890}],
                "outbounds": [{"type": "direct"}]
            }"#,
        );
        let home = profiles.import(&read_import(&good).unwrap(), None).unwrap();
        let home2 = profiles.import(&read_import(&good).unwrap(), None).unwrap();
        let bad = write(src.path(), "bad.json", "{");
        assert!(matches!(read_import(&bad), Err(Error::Invalid(_))));
        assert_eq!(names(&profiles), [DEFAULT, "home", "home 2"]);

        assert!(profiles.read(home).unwrap().contains("comments are fine"));

        profiles.remove(home2).unwrap();
        assert!(matches!(profiles.read(home2), Err(Error::NotFound(_))));
        assert!(!profiles.content_path(home2).exists());
        // Survives a reopen.
        assert_eq!(names(&Profiles::open(data.path()).unwrap()), [DEFAULT, "home"]);
    }

    #[test]
    fn imports_and_copies_check_what_they_read() {
        let (src, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut profiles = Profiles::open(data.path()).unwrap();
        // An import reports a parse error as such, where a download says it is not a profile.
        let list = write(src.path(), "list.json", "[]");
        assert!(matches!(read_import(&list), Err(Error::Invalid(_))));
        assert_eq!(Checked::content("[]".into()).unwrap_err().kind(), &crate::ErrorKind::NotAProfile);
        let named = write(src.path(), "named.json", "{}");
        let file = read_import(&named).unwrap();
        let [blank, given] = [Some(" "), Some("given")].map(|name| profiles.import(&file, name).unwrap());
        assert_eq!([profiles.get(blank).unwrap().name, profiles.get(given).unwrap().name], ["named", "given"]);

        // A copy reads the file again: content broken on disk is not copied.
        std::fs::write(profiles.content_path(given), "{").unwrap();
        assert!(matches!(profiles.duplicate(given), Err(Error::Invalid(_))));
        assert_eq!(names(&profiles), [DEFAULT, "named", "given"]);
    }

    #[test]
    fn default_profile_is_built_in() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let list = profiles.list();
        assert_eq!(list.len(), 1);
        assert!(list[0].builtin && list[0].name == DEFAULT && list[0].id == DEFAULT_ID && !list[0].editable());
        Config::parse(&profiles.read(DEFAULT_ID).unwrap()).unwrap();
        assert!(matches!(profiles.remove(DEFAULT_ID), Err(Error::BuiltIn)));
        assert!(matches!(profiles.write(DEFAULT_ID, &c("{}")), Err(Error::BuiltIn)));
        assert!(matches!(profiles.edit(DEFAULT_ID, "x", Source::Local, None), Err(Error::BuiltIn)));

        // Its name is never given away, and it can be copied.
        let copy = profiles.create(DEFAULT, Source::Local, &c("{}")).unwrap();
        assert_eq!(profiles.get(copy).unwrap().name, format!("{DEFAULT} 2"));
        let dup = profiles.duplicate(DEFAULT_ID).unwrap();
        assert_eq!(profiles.read(dup).unwrap(), DEFAULT_CONFIG);
        assert_eq!(names(&profiles), [DEFAULT, &format!("{DEFAULT} 副本"), &format!("{DEFAULT} 2")]);
        let dup2 = profiles.duplicate(copy).unwrap();
        assert_eq!(profiles.list()[3].id, dup2);
        assert_eq!(profiles.list()[3].name, format!("{DEFAULT} 2 副本"));
    }

    #[test]
    fn edit_rename_and_remote_settings() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let a = profiles.create("a", Source::Local, &c("{}")).unwrap();
        let remote = Source::Remote(Remote::new("https://example.com/sub", true, 60, 500));
        let b = profiles.create("b", remote, &c("{}")).unwrap();

        assert!(matches!(profiles.edit(a, "  ", Source::Local, None), Err(Error::EmptyName)));
        assert_eq!(profiles.edit(a, "b", Source::Local, None).unwrap(), "b 2");
        // Keeping its own name is not a clash.
        assert_eq!(profiles.edit(a, "b 2", Source::Local, None).unwrap(), "b 2");
        // A local profile stays local.
        profiles.edit(a, "b 2", Source::Remote(Remote::new("https://x", true, 0, 0)), None).unwrap();
        assert_eq!(profiles.get(a).unwrap().source, Source::Local);

        let used = |download| SubscriptionInfo::from_counts(0, download, 100, 0);
        assert!(profiles.store_download(b, &c("{\"outbounds\": []}")).unwrap());
        assert!(!profiles.store_download(b, &c("{\"outbounds\": []}")).unwrap());
        assert!(matches!(Checked::new("not json".into()), Err(Error::Invalid(_))));
        assert!(matches!(profiles.store_download(a, &c("{}")), Err(Error::BuiltIn)));
        profiles.record_download(b, used(10), 1_000).unwrap();
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().subscription, used(10));
        // A download without the header drops the previous report.
        profiles.record_download(b, None, 1_500).unwrap();
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().subscription, None);
        profiles.record_download(b, used(20), 2_000).unwrap();
        assert!(matches!(profiles.record_download(a, None, 3_000), Err(Error::BuiltIn)));
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().last_updated, 2_000);
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().subscription, used(20));
        assert!(matches!(profiles.write(b, &c("{}")), Err(Error::BuiltIn)));

        // Same URL keeps the content and update time; a new URL only comes with its content.
        profiles.edit(b, "b", Source::Remote(Remote::new("https://example.com/sub", false, 30, 9_000)), None).unwrap();
        let r = profiles.get(b).unwrap().remote().cloned().unwrap();
        assert_eq!((r.auto_update, r.interval_minutes, r.last_updated, r.subscription.clone()), (false, 30, 2_000, used(20)));
        let other = Source::Remote(Remote::new("https://example.com/other", true, 30, 3_000));
        assert!(matches!(profiles.edit(b, "b", other.clone(), None), Err(Error::MissingDownload)));
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().url, "https://example.com/sub");
        profiles.edit(b, "b", other.clone(), Some(&c("{\"outbounds\": [{\"type\": \"direct\"}]}"))).unwrap();
        assert_eq!(profiles.get(b).unwrap().source, other);
        assert!(profiles.read(b).unwrap().contains("direct"));
        profiles.remove(b).unwrap();
        assert_eq!(Profiles::open(data.path()).unwrap().list(), profiles.list());
    }

    #[test]
    fn reorder_profile_next_to_another_after_the_built_in_one() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|n| profiles.create(n, Source::Local, &c("{}")).unwrap());
        profiles.reorder_profile(c, ReorderPosition::Before(b)).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "a", "c", "b"]);
        profiles.reorder_profile(a, ReorderPosition::After(b)).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "c", "b", "a"]);
        // Past one in between, as when the selected one is not listed.
        profiles.reorder_profile(a, ReorderPosition::Before(c)).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "a", "c", "b"]);
        // Before or after the built-in one: first after it.
        profiles.reorder_profile(b, ReorderPosition::Before(DEFAULT_ID)).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "b", "a", "c"]);
        profiles.reorder_profile(c, ReorderPosition::After(DEFAULT_ID)).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "c", "b", "a"]);
        profiles.reorder_profile(c, ReorderPosition::After(c)).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "c", "b", "a"]);
        assert_eq!(Profiles::open(data.path()).unwrap().list(), profiles.list());
        assert!(matches!(profiles.reorder_profile(DEFAULT_ID, ReorderPosition::After(a)), Err(Error::BuiltIn)));
        let missing = ProfileId::random();
        assert!(matches!(profiles.reorder_profile(a, ReorderPosition::After(missing)), Err(Error::NotFound(id)) if id == missing));
        assert_eq!(names(&profiles), [DEFAULT, "c", "b", "a"]);
    }

    #[test]
    fn auto_update_due() {
        let minute = 60_000;
        let mut remote = Remote::new("https://x", true, 0, 0);
        assert!(!remote.due(59 * minute, None));
        assert!(remote.due(60 * minute, None), "default interval");
        remote.interval_minutes = 5;
        assert_eq!(remote.interval(), MIN_INTERVAL_MINUTES);
        assert!(!remote.due(14 * minute, None));
        assert!(remote.due(15 * minute, None));
        assert!(!remote.due(15 * minute, Some(10 * minute)), "failed recently");
        remote.auto_update = false;
        assert!(!remote.due(100 * minute, None));
    }

    #[test]
    fn next_update_matches_due_and_failure_backoff() {
        let minute = 60_000;
        for (interval, effective) in [(0, 60), (5, 15), (90, 90)] {
            let mut remote = Remote::new("https://example.com", true, interval, 20 * minute);
            for (failure, since) in [(None, 20), (Some(10 * minute), 20), (Some(30 * minute), 30)] {
                let next = (since + effective) * minute;
                assert_eq!(remote.next_update(failure), Some(next));
                assert!(!remote.due(next - 1, failure));
                assert!(remote.due(next, failure));
            }
            remote.auto_update = false;
            assert_eq!(remote.next_update(None), None);
            assert_eq!(remote.next_update(Some(30 * minute)), None);
        }
    }

    #[test]
    fn settings_missing_fields_take_their_defaults_and_keep_the_rest() {
        let settings: Settings = serde_json::from_str(
            r#"{"selected":"x","overrides":{"proxy_port":2080,"proxy_lan":true,"api":{"port":9091,"secret":"s","lan":true},"tun":{"strict_route":false}},"tray_selection":false}"#,
        )
        .unwrap();
        let mut expected = Settings { tray_selection: false, ..Settings::default() };
        expected.overrides.proxy_port = 2080;
        expected.overrides.api.port = 9091;
        expected.overrides.api.secret = "s".into();
        expected.overrides.tun.strict_route = false;
        assert_eq!(settings, expected);
    }

    #[test]
    fn settings_without_strict_route_enable_it() {
        let settings: Settings = serde_json::from_str(
            r#"{"overrides":{"proxy_port":0,"allow_lan":false,"api":{"port":0,"secret":"","allow_lan":false,"allow_origin":[],"allow_private_network":false},"tun":{"exclude_apns":true}}}"#,
        )
        .unwrap();
        assert!(settings.overrides.tun.strict_route);
        assert!(settings.overrides.tun.exclude_apns);
        assert!(settings.tray_selection);
    }

    #[test]
    fn settings_round_trip_and_default() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        assert_eq!(profiles.settings().unwrap().settings, Settings::default());
        assert!(profiles.settings().unwrap().settings.overrides.tun.strict_route);
        let mut overrides = Overrides { proxy_port: 2080, allow_lan: true, api: ApiOverrides { secret: new_secret(), ..Default::default() }, ..Default::default() };
        overrides.tun.strict_route = false;
        let settings = Settings { selected_profile_id: Some(ProfileId::random()), overrides, menu_bar_rate: MenuBarRate::Split, tray_selection: false, taildrop_menu: false, events_seen: 42 };
        let saved = profiles.update_settings(&Settings::default(), |s| *s = settings.clone()).unwrap();
        assert_eq!(saved.as_ref(), Some(&settings));
        assert_eq!(Profiles::open(data.path()).unwrap().settings().unwrap().settings, settings);
        let text = std::fs::read_to_string(data.path().join("settings.json")).unwrap();
        assert!(text.contains(r#""menu_bar_rate": "split""#), "{text}");
        assert!(text.contains(r#""tray_selection": false"#), "{text}");
    }

    #[test]
    fn an_unchanged_setting_is_not_saved() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        assert_eq!(profiles.update_settings(&Settings::default(), |s| s.tray_selection = true).unwrap(), None);
        assert!(!profiles.settings_path().exists());
    }

    #[test]
    fn a_copy_or_move_whose_index_cannot_be_saved_leaves_the_list() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let a = profiles.create("a", Source::Local, &c("{}")).unwrap();
        let b = profiles.create("b", Source::Local, &c("{}")).unwrap();
        profiles.create("c", Source::Local, &c("{}")).unwrap();
        let copy = profiles.duplicate(a).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "a", "a 副本", "b", "c"]);
        assert_eq!(names(&Profiles::open(data.path()).unwrap()), names(&profiles));
        profiles.remove(copy).unwrap();
        let contents = || std::fs::read_dir(data.path().join("profiles")).unwrap().count();
        let before = contents();

        // Windows: another process holds the file, so replacing it fails. Elsewhere: the temporary
        // file cannot be created.
        #[cfg(windows)]
        let held = std::os::windows::fs::OpenOptionsExt::share_mode(std::fs::OpenOptions::new().read(true), 0).open(profiles.index_path()).unwrap();
        #[cfg(not(windows))]
        std::fs::create_dir(profiles.index_path().with_extension("json.tmp")).unwrap();
        assert!(matches!(profiles.duplicate(a), Err(Error::Io { .. })));
        assert!(matches!(profiles.reorder_profile(b, ReorderPosition::Before(a)), Err(Error::Io { .. })));
        assert_eq!(names(&profiles), [DEFAULT, "a", "b", "c"]);
        assert_eq!(contents(), before);
        #[cfg(windows)]
        drop(held);
        assert_eq!(names(&Profiles::open(data.path()).unwrap()), [DEFAULT, "a", "b", "c"]);
    }

    /// An index saved where the directory cannot be synced afterwards is what the list shows, and
    /// the content it points to stays.
    #[cfg(unix)]
    #[test]
    fn an_index_saved_but_not_synced_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let a = profiles.create("a", Source::Local, &c("{}")).unwrap();
        std::fs::set_permissions(data.path(), std::fs::Permissions::from_mode(0o300)).unwrap();
        if std::fs::File::open(data.path()).is_ok() {
            return; // root reads it anyway
        }
        let created = profiles.create("b", Source::Local, &c("{}"));
        let copied = profiles.duplicate(a);
        std::fs::set_permissions(data.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (b, copy) = (created.unwrap(), copied.unwrap());
        assert_eq!(names(&profiles), [DEFAULT, "a", "a 副本", "b"]);
        let reopened = Profiles::open(data.path()).unwrap();
        assert_eq!(names(&reopened), names(&profiles));
        assert_eq!((reopened.read(b).unwrap(), reopened.read(copy).unwrap()), ("{}".to_owned(), "{}".to_owned()));
    }

    /// Content an index is to point to must be synced first; an index that drops a profile but is
    /// not synced keeps its content.
    #[cfg(unix)]
    #[test]
    fn content_the_index_depends_on_is_synced_first() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let contents = data.path().join("profiles");
        let mut profiles = Profiles::open(data.path()).unwrap();
        let remote = profiles.create("r", Source::Remote(Remote::new("https://a", true, 0, 0)), &c("{}")).unwrap();
        let gone = profiles.create("gone", Source::Local, &c("{}")).unwrap();
        let unreadable = |dir: &Path| {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o300)).unwrap();
            std::fs::File::open(dir).is_err()
        };
        let readable = |dir: &Path| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let files = || std::fs::read_dir(&contents).unwrap().count();

        if !unreadable(&contents) {
            return; // root reads it anyway
        }
        let created = profiles.create("new", Source::Local, &c("{}"));
        let edited = profiles.edit(remote, "r", Source::Remote(Remote::new("https://b", true, 0, 0)), Some(&c(r#"{"log":{}}"#)));
        readable(&contents);
        assert!(matches!(created, Err(Error::Io { .. })), "{created:?}");
        assert!(matches!(edited, Err(Error::Io { .. })), "{edited:?}");
        assert_eq!((names(&profiles), files()), (vec![DEFAULT.to_owned(), "r".into(), "gone".into()], 2));
        assert_eq!(profiles.read(remote).unwrap(), "{}");
        assert_eq!(profiles.get(remote).unwrap().remote().unwrap().url, "https://a");

        assert!(unreadable(data.path()));
        let removed = profiles.remove(gone);
        readable(data.path());
        removed.unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "r"]);
        assert_eq!(names(&Profiles::open(data.path()).unwrap()), [DEFAULT, "r"]);
        assert!(profiles.content_path(gone).exists(), "kept for an index a crash brings back");
    }

    #[test]
    fn a_setting_that_cannot_be_saved_leaves_the_saved_settings() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        let saved = profiles.update_settings(&Settings::default(), |s| s.events_seen = 1).unwrap().unwrap();
        // Windows: another process holds the file, so replacing it fails. Elsewhere: the temporary
        // file cannot be created.
        #[cfg(windows)]
        let held = std::os::windows::fs::OpenOptionsExt::share_mode(std::fs::OpenOptions::new().read(true), 0).open(profiles.settings_path()).unwrap();
        #[cfg(not(windows))]
        std::fs::create_dir(profiles.settings_path().with_extension("json.tmp")).unwrap();
        assert!(matches!(profiles.update_settings(&saved, |s| s.events_seen = 2), Err(Error::Io { .. })));
        #[cfg(windows)]
        drop(held);
        assert_eq!(profiles.settings().unwrap().settings, saved);
    }

    #[test]
    fn a_missing_selection_is_the_built_in_profile() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let id = profiles.create("a", Source::Local, &c("{}")).unwrap();
        let selected = |id| Settings { selected_profile_id: id, ..Settings::default() };
        assert_eq!(profiles.selected_profile_id(&selected(None)), DEFAULT_ID);
        assert_eq!(profiles.selected_profile_id(&selected(Some(DEFAULT_ID))), DEFAULT_ID);
        assert_eq!(profiles.selected_profile_id(&selected(Some(id))), id);
        profiles.remove(id).unwrap();
        assert_eq!(profiles.selected_profile_id(&selected(Some(id))), DEFAULT_ID);
    }

    #[test]
    fn missing_settings_are_the_defaults() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        assert_eq!(profiles.settings().unwrap(), LoadedSettings { settings: Settings::default(), defaulted: Vec::new() });
        assert!(!profiles.settings_path().exists());
    }

    #[test]
    fn settings_that_are_not_a_json_object_are_an_error_and_left_as_they_are() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        for text in ["{broken", "[]", r#""text""#, "123", "null", ""] {
            write(data.path(), "settings.json", text);
            assert!(matches!(profiles.settings(), Err(Error::MalformedSettings { .. })), "{text}");
            assert_eq!(std::fs::read(profiles.settings_path()).unwrap(), text.as_bytes());
        }
        // Named with the file and the parser's words.
        write(data.path(), "settings.json", "{broken");
        let error = profiles.settings().unwrap_err();
        let text = error.to_string();
        assert!(text.starts_with(&profiles.settings_path().display().to_string()) && text.contains("line 1"), "{text}");
        assert_eq!(crate::Error::from(error).kind(), &crate::ErrorKind::MalformedSettings);
    }

    #[test]
    fn unreadable_settings_are_an_error_and_left_as_they_are() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        std::fs::create_dir(profiles.settings_path()).unwrap();
        assert!(matches!(profiles.settings(), Err(Error::Io { ref path, .. }) if *path == profiles.settings_path()));
        assert!(profiles.settings_path().is_dir());

        // A file the user cannot read; skipped where permissions do not stop reading (root).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::remove_dir(profiles.settings_path()).unwrap();
            let path = write(data.path(), "settings.json", r#"{"events_seen": 1}"#);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::read(&path).is_err() {
                assert!(matches!(profiles.settings(), Err(Error::Io { .. })));
            }
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"events_seen": 1}"#);
        }
    }

    #[test]
    fn unknown_settings_fields_are_ignored() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        let text = r#"{
            "future": 1,
            "menu_bar_rate": "split",
            "overrides": {
                "proxy_port": 2080,
                "new": true,
                "api": { "secret": "kept", "other": [] },
                "tun": { "strict_route": false, "later": "x" }
            }
        }"#;
        write(data.path(), "settings.json", text);
        let loaded = profiles.settings().unwrap();
        assert_eq!(loaded.defaulted, Vec::<String>::new());
        let mut overrides = Overrides { proxy_port: 2080, api: ApiOverrides { secret: "kept".into(), ..Default::default() }, ..Default::default() };
        overrides.tun.strict_route = false;
        assert_eq!(loaded.settings, Settings { menu_bar_rate: MenuBarRate::Split, overrides, ..Settings::default() });
    }

    #[test]
    fn a_top_level_setting_that_cannot_be_read_takes_its_default_alone() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        let text = r#"{
            "selected_profile_id": "not-an-id",
            "menu_bar_rate": "sideways",
            "tray_selection": "yes",
            "taildrop_menu": false,
            "events_seen": 7,
            "overrides": { "proxy_port": 2080, "api": { "secret": "kept" } }
        }"#;
        write(data.path(), "settings.json", text);
        let loaded = profiles.settings().unwrap();
        assert_eq!(loaded.defaulted, ["selected_profile_id", "menu_bar_rate", "tray_selection"]);
        let overrides = Overrides { proxy_port: 2080, api: ApiOverrides { secret: "kept".into(), ..Default::default() }, ..Default::default() };
        assert_eq!(loaded.settings, Settings { taildrop_menu: false, events_seen: 7, overrides, ..Settings::default() });
        assert_eq!(std::fs::read_to_string(profiles.settings_path()).unwrap(), text, "not rewritten");
    }

    #[test]
    fn a_nested_setting_that_cannot_be_read_takes_its_default_alone() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        write(
            data.path(),
            "settings.json",
            r#"{
                "tray_selection": false,
                "overrides": {
                    "proxy_port": 70000,
                    "allow_lan": true,
                    "api": { "port": 9091, "secret": "kept", "allow_origin": "*" },
                    "tun": { "address": ["10.0.0.1/30"], "strict_route": false, "dns_mode": "fake-ip" }
                }
            }"#,
        );
        let loaded = profiles.settings().unwrap();
        assert_eq!(loaded.defaulted, ["overrides.proxy_port", "overrides.api.allow_origin", "overrides.tun.dns_mode"]);
        let overrides = &loaded.settings.overrides;
        assert_eq!((overrides.proxy_port, overrides.allow_lan, loaded.settings.tray_selection), (0, true, false));
        assert_eq!(overrides.api, ApiOverrides { port: 9091, secret: "kept".into(), ..Default::default() });
        assert_eq!(overrides.tun, TunOverrides { address: vec!["10.0.0.1/30".into()], strict_route: false, ..Default::default() });

        // A nested value that is not an object takes its default whole.
        write(data.path(), "settings.json", r#"{"overrides": {"proxy_port": 2080, "api": {"secret": "kept"}, "tun": [1]}}"#);
        let loaded = profiles.settings().unwrap();
        assert_eq!(loaded.defaulted, ["overrides.tun"]);
        let overrides = &loaded.settings.overrides;
        assert_eq!((overrides.proxy_port, overrides.api.secret.as_str(), &overrides.tun), (2080, "kept", &TunOverrides::default()));
        write(data.path(), "settings.json", r#"{"tray_selection": false, "overrides": "none"}"#);
        let loaded = profiles.settings().unwrap();
        assert_eq!(loaded.defaulted, ["overrides"]);
        assert_eq!(loaded.settings, Settings { tray_selection: false, ..Settings::default() });
    }

    #[test]
    fn settings_written_by_this_version_read_back_whole() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        // Every field set away from its default, as `update_settings` writes it.
        let text = r#"{
  "selected_profile_id": "3f2504e0-4f89-41d3-9a0c-0305e82c3301",
  "overrides": {
    "proxy_port": 2080,
    "allow_lan": true,
    "api": {
      "port": 9091,
      "secret": "0123456789abcdef0123456789abcdef0123456789abcdef",
      "allow_lan": true,
      "allow_origin": ["https://dashboard.example"],
      "allow_private_network": true
    },
    "tun": {
      "address": ["172.20.0.1/30"],
      "route_exclude_address": ["10.0.0.0/8"],
      "exclude_apns": true,
      "strict_route": false,
      "dns_mode": "hijack"
    }
  },
  "menu_bar_rate": "total",
  "tray_selection": false,
  "taildrop_menu": false,
  "events_seen": 1700000000000
}"#;
        write(data.path(), "settings.json", text);
        let loaded = profiles.settings().unwrap();
        assert_eq!(loaded.defaulted, Vec::<String>::new());
        // Each field is read: written back, it is the same document.
        let sample: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_value(&loaded.settings).unwrap(), sample);
        assert_eq!(loaded.settings, serde_json::from_str::<Settings>(text).unwrap());
    }
}
