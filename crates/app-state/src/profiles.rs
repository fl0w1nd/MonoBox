use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
pub use singbox_config::{
    ApiOverrides, CACHE_FILE_BUFFER_SIZE_MIB, CACHE_FILE_FLUSH_SECONDS, CacheFileOverrides, ClashApiOverrides, DEFAULT_API_PORT, DEFAULT_PROXY_PORT,
    DNS_CACHE_CAPACITY, DNS_OPTIMISTIC_TIMEOUT_HOURS, DNS_QUERY_LOG_FLUSH_SECONDS, DNS_QUERY_LOG_MEMORY_SIZE, DNS_QUERY_LOG_RETENTION_HOURS,
    DNS_QUERY_LOG_SIZE_MIB, DnsCacheMode, DnsCacheOverrides, DnsMode, DnsQueryLogOverrides, NatBehavior, Overrides, TUN_MTU, TUN_UDP_NAT_MAX,
    TUN_UDP_TIMEOUT_SECONDS, TunOverrides, WEB_DASHBOARD_UPDATE_HOURS, is_api_secret, is_prefix, is_web_dashboard_url, listen_address_port,
};
use lifecycle::state_file::SaveError;
use singbox_config::Config;

use crate::subscription::SubscriptionInfo;
use crate::updater::{Channel, GithubProxy, GithubToken};

pub mod backup;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProfileId(u128);

impl ProfileId {
    pub fn random() -> Self {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("system randomness");
        let bits = u128::from_be_bytes(bytes);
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

pub const DEFAULT: &str = "默认配置";
pub const DEFAULT_ID: ProfileId = ProfileId(0);

pub const MIN_INTERVAL_MINUTES: u32 = 15;
pub const DEFAULT_INTERVAL_MINUTES: u32 = 60;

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
    #[error("a remote profile's content comes from its URL")]
    NotLocal,
    #[error("a local profile has no URL to download")]
    NotRemote,
    #[error("empty name")]
    EmptyName,
    #[error("no content downloaded from the new URL")]
    MissingDownload,
    #[error("content over {} MiB", helper_api::MAX_CONFIG_BYTES >> 20)]
    TooLarge,
    #[error("{path}: {message}")]
    MalformedSettings { path: PathBuf, message: String },
    #[error("a backup is being restored")]
    Restoring,
}

impl From<Error> for crate::Error {
    fn from(error: Error) -> Self {
        use crate::ErrorKind as K;
        let kind = match &error {
            Error::Io { source, .. } => return crate::Error::new(crate::error::io_kind(source), error.to_string()),
            Error::Invalid(_) => K::InvalidProfile,
            Error::NotFound(_) => K::ProfileNotFound,
            Error::BuiltIn => K::BuiltInProfile,
            Error::NotLocal => K::RemoteProfile,
            Error::EmptyName => return K::EmptyName.into(),
            Error::NotRemote => K::LocalProfile,
            Error::MissingDownload => K::Other,
            Error::TooLarge => return K::TooLarge.into(),
            Error::MalformedSettings { .. } => K::MalformedSettings,
            Error::Restoring => return K::Restoring.into(),
        };
        crate::Error::new(kind, error.to_string())
    }
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |source| Error::Io { path: path.to_owned(), source }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub selected_profile_id: Option<ProfileId>,
    pub overrides: Overrides,
    pub system_proxy: bool,
    pub tun: bool,
    pub auto_run: bool,
    pub appearance: Appearance,
    pub menu_bar_rate: MenuBarRate,
    pub tray_groups: TrayGroups,
    pub taildrop_menu: bool,
    pub sidebar_collapsed: bool,
    pub columns: crate::columns::Columns,
    pub group_slots: crate::dashboard::GroupSlots,
    pub auto_check_updates: bool,
    pub auto_download_updates: bool,
    pub update_channel: Channel,
    pub github_proxy: GithubProxy,
    pub github_token: GithubToken,
    pub send_token_to_github_proxy: bool,
    pub ignored_update_version: Option<String>,
    pub services: crate::service_status::Preferences,
    pub agent: crate::agent::Preferences,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            selected_profile_id: None,
            overrides: Overrides::default(),
            system_proxy: false,
            tun: false,
            auto_run: false,
            appearance: Appearance::default(),
            menu_bar_rate: MenuBarRate::default(),
            tray_groups: TrayGroups::default(),
            taildrop_menu: true,
            sidebar_collapsed: false,
            columns: Default::default(),
            group_slots: Default::default(),
            auto_check_updates: true,
            auto_download_updates: true,
            update_channel: Channel::default(),
            github_proxy: GithubProxy::default(),
            github_token: GithubToken::default(),
            send_token_to_github_proxy: false,
            ignored_update_version: None,
            services: Default::default(),
            agent: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MenuBarRate {
    #[default]
    Off,
    Split,
    Total,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayGroups {
    #[default]
    Submenu,
    Inline,
    Off,
}

pub fn new_secret() -> String {
    lifecycle::supervisor::random_secret().expect("system randomness")
}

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
    #[serde(default)]
    pub interval_minutes: u32,
    pub last_updated: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<SubscriptionInfo>,
}

impl Remote {
    pub fn new(url: impl Into<String>, auto_update: bool, interval_minutes: u32, last_updated: i64) -> Self {
        Self { url: url.into(), auto_update, interval_minutes, last_updated, subscription: None }
    }

    pub fn interval(&self) -> u32 {
        match self.interval_minutes {
            0 => DEFAULT_INTERVAL_MINUTES,
            n => n.max(MIN_INTERVAL_MINUTES),
        }
    }

    pub fn due(&self, now_ms: i64, last_failure_ms: Option<i64>) -> bool {
        self.next_update(last_failure_ms).is_some_and(|at| now_ms >= at)
    }

    pub fn next_update(&self, last_failure_ms: Option<i64>) -> Option<i64> {
        if !self.auto_update {
            return None;
        }
        let since = last_failure_ms.map_or(self.last_updated, |failed| failed.max(self.last_updated));
        Some(since + i64::from(self.interval()) * 60_000)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSettings {
    pub url: String,
    pub auto_update: bool,
    pub interval_minutes: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edit {
    pub name: Option<String>,
    pub url: Option<String>,
    pub auto_update: Option<bool>,
    pub interval_minutes: Option<u32>,
}

impl Edit {
    pub fn changes(old: &Profile, name: String, remote: Option<RemoteSettings>) -> Self {
        let mut edit = Self { name: Some(name).filter(|name| *name != old.name), ..Self::default() };
        if let (Some(old), Some(new)) = (old.remote(), remote) {
            edit.url = Some(new.url).filter(|url| *url != old.url);
            edit.auto_update = Some(new.auto_update).filter(|on| *on != old.auto_update);
            edit.interval_minutes = Some(new.interval_minutes).filter(|minutes| *minutes != old.interval());
        }
        edit
    }

    fn is_local(&self) -> bool {
        self.url.is_none() && self.auto_update.is_none() && self.interval_minutes.is_none()
    }
}

pub struct Fetched {
    pub content: Checked,
    pub subscription: Option<SubscriptionInfo>,
    pub at: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct Applied {
    pub changed: bool,
    /// A start with the change was requested. /status has the outcome.
    pub restart_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Updated {
    #[serde(flatten)]
    pub applied: Applied,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReorderPosition {
    Before(ProfileId),
    After(ProfileId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: ProfileId,
    pub name: String,
    pub builtin: bool,
    pub source: Source,
    pub file_metadata: Option<FileMetadata>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileMetadata {
    pub size: u64,
    pub modified: Option<i64>,
}

impl Profile {
    pub fn remote(&self) -> Option<&Remote> {
        match &self.source {
            Source::Remote(remote) => Some(remote),
            Source::Local => None,
        }
    }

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

impl Index {
    fn unique_name(&self, name: &str, except: Option<ProfileId>) -> Result<String, Error> {
        let stem: String = name.trim().chars().filter(|c| !c.is_control()).collect();
        if stem.is_empty() {
            return Err(Error::EmptyName);
        }
        let taken = |candidate: &str| {
            candidate == DEFAULT || self.profiles.iter().any(|e| Some(e.id) != except && e.name == candidate)
        };
        let mut name = stem.clone();
        let mut n = 1;
        while taken(&name) {
            n += 1;
            name = format!("{stem} {n}");
        }
        Ok(name)
    }

    fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).expect("index serializes")
    }
}

#[derive(Clone)]
pub struct Profiles {
    data_dir: PathBuf,
    index: Index,
    restoring: bool,
}

impl Profiles {
    pub fn open(data_dir: &Path) -> Result<Self, Error> {
        let dir = data_dir.join("profiles");
        std::fs::create_dir_all(&dir).map_err(io(&dir))?;
        let mut profiles = Self { data_dir: data_dir.to_owned(), index: Index::default(), restoring: false };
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

    pub fn create(&mut self, name: &str, source: Source, content: &Checked) -> Result<ProfileId, Error> {
        self.insert(self.index.profiles.len(), name, source, content)
    }

    fn insert(&mut self, at: usize, name: &str, source: Source, content: &Checked) -> Result<ProfileId, Error> {
        let name = self.index.unique_name(name, None)?;
        let id = ProfileId::random();
        let path = self.content_path(id);
        self.store(&path, content.as_bytes())?;
        self.index.profiles.insert(at, Entry { id, name, source });
        if let Err(error) = self.save_index() {
            self.index.profiles.remove(at);
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        Ok(id)
    }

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

    pub fn ensure_local(&self, id: ProfileId) -> Result<(), Error> {
        match self.entry(id)?.source {
            Source::Local => Ok(()),
            Source::Remote(_) => Err(Error::NotLocal),
        }
    }

    pub fn write(&mut self, id: ProfileId, content: &Checked) -> Result<bool, Error> {
        self.ensure_local(id)?;
        let path = self.content_path(id);
        let changed = std::fs::read_to_string(&path).ok().as_deref() != Some(content);
        if changed {
            self.store(&path, content.as_bytes())?;
        }
        Ok(changed)
    }

    pub fn edit(&mut self, id: ProfileId, edit: &Edit, fetched: Option<&Fetched>) -> Result<bool, Error> {
        let mut entry = self.entry(id)?.clone();
        if let Some(name) = &edit.name {
            entry.name = self.index.unique_name(name, Some(id))?;
        }
        let mut content = None;
        match &mut entry.source {
            Source::Local if edit.is_local() => {}
            Source::Local => return Err(Error::NotRemote),
            Source::Remote(remote) => {
                if let Some(url) = edit.url.as_ref().filter(|url| **url != remote.url) {
                    let fetched = fetched.ok_or(Error::MissingDownload)?;
                    remote.url.clone_from(url);
                    remote.last_updated = fetched.at;
                    remote.subscription.clone_from(&fetched.subscription);
                    content = Some(&fetched.content);
                }
                remote.auto_update = edit.auto_update.unwrap_or(remote.auto_update);
                remote.interval_minutes = edit.interval_minutes.unwrap_or(remote.interval_minutes);
            }
        }
        let path = self.content_path(id);
        let mut replaced = None;
        if let Some(content) = content {
            let old = std::fs::read(&path).map_err(io(&path))?;
            if old != content.as_bytes() {
                self.store(&path, content.as_bytes())?;
                replaced = Some(old);
            }
        }
        let previous = std::mem::replace(self.entry_mut(id)?, entry);
        if let Err(error) = self.save_index() {
            *self.entry_mut(id)? = previous;
            if let Some(old) = replaced {
                let _ = self.store(&path, &old);
            }
            return Err(error);
        }
        Ok(replaced.is_some())
    }

    pub fn store_download(&mut self, id: ProfileId, content: &Checked) -> Result<bool, Error> {
        if !matches!(self.entry(id)?.source, Source::Remote(_)) {
            return Err(Error::NotRemote);
        }
        let path = self.content_path(id);
        let changed = std::fs::read_to_string(&path).ok().as_deref() != Some(content);
        if changed {
            self.store(&path, content.as_bytes())?;
        }
        Ok(changed)
    }

    pub fn record_download(&mut self, id: ProfileId, subscription: Option<SubscriptionInfo>, now_ms: i64) -> Result<(), Error> {
        let Source::Remote(remote) = &mut self.entry_mut(id)?.source else {
            return Err(Error::NotRemote);
        };
        remote.last_updated = now_ms;
        remote.subscription = subscription;
        self.save_index()
    }

    pub fn duplicate(&mut self, id: ProfileId) -> Result<ProfileId, Error> {
        let content = Checked::new(self.read(id)?)?;
        let name = self.get(id).ok_or(Error::NotFound(id))?.name;
        let after = if id == DEFAULT_ID { 0 } else { self.position(id)? + 1 };
        self.insert(after, &format!("{name} 副本"), Source::Local, &content)
    }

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
        if let Err(error) = self.save_index() {
            self.index.profiles.insert(at, entry);
            return Err(error);
        }
        let path = self.content_path(id);
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&path)(e)),
            _ => Ok(()),
        }
    }

    pub fn content_path(&self, id: ProfileId) -> PathBuf {
        self.data_dir.join("profiles").join(format!("{id}.json"))
    }

    pub fn selected_profile_id(&self, settings: &Settings) -> ProfileId {
        settings.selected_profile_id.filter(|&id| self.entry(id).is_ok()).unwrap_or(DEFAULT_ID)
    }

    pub fn in_use(&self, id: ProfileId, settings: &Settings, running: Option<ProfileId>, starting_or_running: bool) -> bool {
        running == Some(id) || (starting_or_running && self.selected_profile_id(settings) == id)
    }

    pub fn run_config(&self, settings: &Settings) -> Result<crate::helper::RunConfig, Error> {
        let profile_id = self.selected_profile_id(settings);
        let config_json = self.read(profile_id)?;
        Ok(crate::helper::RunConfig { config_json, overrides: settings.overrides.clone(), profile_id })
    }

    pub fn settings(&self) -> Result<Settings, Error> {
        let path = self.settings_path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
            Err(e) => return Err(io(&path)(e)),
        };
        serde_json::from_slice(&bytes).map_err(|e| Error::MalformedSettings { path, message: e.to_string() })
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), Error> {
        self.store(&self.settings_path(), &settings_bytes(settings))
    }

    pub fn reset_settings(&self) -> Result<Settings, Error> {
        let settings = Settings::default();
        self.save_settings(&settings)?;
        Ok(settings)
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

    fn save_index(&self) -> Result<(), Error> {
        self.store(&self.index_path(), &self.index.to_bytes())
    }

    fn store(&self, path: &Path, bytes: &[u8]) -> Result<(), Error> {
        if self.restoring {
            return Err(Error::Restoring);
        }
        write_atomic(path, bytes)
    }

    fn index_path(&self) -> PathBuf {
        self.data_dir.join("profiles.json")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }
}

pub struct Import {
    content: Checked,
    stem: String,
}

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

pub fn problem(text: &str) -> Option<String> {
    let error = validate(text).err()?;
    let Error::Invalid(singbox_config::Error::Json(json)) = &error else { return Some(crate::Error::from(error).text()) };
    let (line, column, message) = (json.line(), json.column(), json.to_string());
    if line == 0 {
        return Some(message);
    }
    let reason = message.strip_suffix(&format!(" at line {line} column {column}")).unwrap_or(&message);
    Some(format!("第 {line} 行第 {column} 列：{reason}"))
}

pub fn validate(text: &str) -> Result<(), Error> {
    if text.len() > helper_api::MAX_CONFIG_BYTES {
        return Err(Error::TooLarge);
    }
    Config::parse(text).map(drop).map_err(Error::from)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked(String);

impl Checked {
    pub fn new(text: String) -> Result<Self, Error> {
        validate(&text)?;
        Ok(Self(text))
    }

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

pub fn pretty(text: &str) -> Result<String, Error> {
    let value: serde_json::Value = serde_json::from_reader(json_comments::StripComments::new(text.as_bytes())).map_err(singbox_config::Error::from)?;
    Ok(serde_json::to_string_pretty(&value).expect("value serializes") + "\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    V4,
    V6,
}

fn prefix_family(text: &str) -> Option<Family> {
    let address: std::net::IpAddr = text.split_once('/')?.0.parse().ok()?;
    is_prefix(text).then_some(if address.is_ipv4() { Family::V4 } else { Family::V6 })
}

pub fn tun_address(tun: &TunOverrides, family: Family) -> Option<&str> {
    tun.address.iter().map(String::as_str).find(|prefix| prefix_family(prefix) == Some(family))
}

pub fn set_tun_address(tun: &mut TunOverrides, family: Family, text: &str) -> bool {
    let text = text.trim();
    if !text.is_empty() && prefix_family(text) != Some(family) {
        return false;
    }
    let address: Vec<String> = [Family::V4, Family::V6]
        .into_iter()
        .filter_map(|f| if f == family { (!text.is_empty()).then(|| text.to_owned()) } else { tun_address(tun, f).map(str::to_owned) })
        .collect();
    if address.is_empty() {
        return false;
    }
    tun.address = address;
    true
}

pub fn tun_addresses(list: &[String]) -> Option<Vec<String>> {
    let mut tun = TunOverrides { address: Vec::new(), ..Default::default() };
    for text in list {
        let family = prefix_family(text)?;
        if tun_address(&tun, family).is_some() {
            return None;
        }
        set_tun_address(&mut tun, family, text);
    }
    (!tun.address.is_empty()).then_some(tun.address)
}

fn settings_bytes(settings: &Settings) -> Vec<u8> {
    serde_json::to_vec_pretty(settings).expect("settings serialize")
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let tmp = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    match lifecycle::state_file::write_atomic(path, bytes, &tmp, &options) {
        Ok(()) => Ok(()),
        Err(error @ SaveError::Unsynced { .. }) => {
            tracing::warn!(%error, "profile data written");
            Ok(())
        }
        Err(SaveError::Unchanged { path, error }) => Err(Error::Io { path, source: error }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(text: &str) -> Checked {
        Checked::new(text.into()).unwrap()
    }

    fn named(name: &str) -> Edit {
        Edit { name: Some(name.into()), ..Edit::default() }
    }

    fn fetched(content: &str, at: i64) -> Fetched {
        Fetched { content: c(content), subscription: None, at }
    }

    #[test]
    fn the_tun_address_is_set_one_family_at_a_time() {
        let mut tun = TunOverrides::default();
        assert_eq!((tun_address(&tun, Family::V4), tun_address(&tun, Family::V6)), (Some("172.19.0.1/30"), Some("fdfe:dcba:9876::1/126")));
        assert!(set_tun_address(&mut tun, Family::V6, " fd00::1/126 "));
        assert_eq!(tun.address, ["172.19.0.1/30", "fd00::1/126"]);
        assert!(set_tun_address(&mut tun, Family::V4, ""));
        assert_eq!(tun.address, ["fd00::1/126"]);
        assert!(!set_tun_address(&mut tun, Family::V6, ""), "one has to remain");
        assert!(!set_tun_address(&mut tun, Family::V4, "fd00::1/126"), "the other family");
        assert!(!set_tun_address(&mut tun, Family::V4, "10.0.0.1"));
        assert!(!set_tun_address(&mut tun, Family::V4, "10.0.0.1/33"));
        assert!(set_tun_address(&mut tun, Family::V4, "10.0.0.1/30"));
        assert_eq!(tun.address, ["10.0.0.1/30", "fd00::1/126"]);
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
    fn a_problem_starts_with_its_line_and_column() {
        assert_eq!(problem("{}"), None);
        assert_eq!(problem("// note\n{\n  \"log\": }").as_deref(), Some("第 3 行第 10 列：expected value"));
        assert_eq!(problem("").as_deref(), Some("第 1 行第 0 列：EOF while parsing a value"));
        let mismatch = problem("{\"inbounds\": 5}").unwrap();
        assert!(mismatch.starts_with("第 1 行第 "), "{mismatch}");
        assert!(!mismatch.contains(" at line "), "{mismatch}");
        assert_eq!(problem(&" ".repeat(helper_api::MAX_CONFIG_BYTES + 1)), Some(crate::Error::from(Error::TooLarge).text()));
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
        profiles.save_settings(&Settings { auto_run: true, ..Settings::default() }).unwrap();

        for path in [profiles.index_path(), profiles.content_path(id), profiles.settings_path()] {
            assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, mode);
        }
    }

    #[test]
    fn a_write_says_whether_the_content_changed() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let id = profiles.create("local", Source::Local, &c("{}")).unwrap();
        assert!(!profiles.write(id, &c("{}")).unwrap());
        assert!(profiles.write(id, &c(r#"{"log": {}}"#)).unwrap());
        assert_eq!(profiles.read(id).unwrap(), r#"{"log": {}}"#);
        std::fs::remove_file(profiles.content_path(id)).unwrap();
        assert!(profiles.write(id, &c("{}")).unwrap(), "a missing file is written");
        assert_eq!(profiles.read(id).unwrap(), "{}");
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
        profiles.save_settings(&Settings { selected_profile_id: Some(id), ..Settings::default() }).unwrap();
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
        let in_use = |id, running, on_its_way| profiles.in_use(id, &selected_b, running, on_its_way);
        assert_eq!([a, b, c].map(|id| in_use(id, Some(a), true)), [true, true, false]);
        assert_eq!([a, b, c].map(|id| in_use(id, Some(b), true)), [false, true, false]);
        assert_eq!([a, b, c].map(|id| in_use(id, None, false)), [false, false, false]);
    }

    #[test]
    fn the_run_config_is_the_selected_profiles_content_on_disk_now() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let id = profiles.create("a", Source::Local, &c("{}")).unwrap();
        let settings = Settings { selected_profile_id: Some(id), ..Settings::default() };
        assert_eq!(profiles.run_config(&settings).unwrap().config_json, "{}");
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
        assert_eq!(names(&Profiles::open(data.path()).unwrap()), [DEFAULT, "home"]);
    }

    #[test]
    fn imports_and_copies_check_what_they_read() {
        let (src, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut profiles = Profiles::open(data.path()).unwrap();
        let list = write(src.path(), "list.json", "[]");
        assert!(matches!(read_import(&list), Err(Error::Invalid(_))));
        assert_eq!(Checked::content("[]".into()).unwrap_err().kind(), &crate::ErrorKind::NotAProfile);
        let named = write(src.path(), "named.json", "{}");
        let file = read_import(&named).unwrap();
        let [blank, given] = [Some(" "), Some("given")].map(|name| profiles.import(&file, name).unwrap());
        assert_eq!([profiles.get(blank).unwrap().name, profiles.get(given).unwrap().name], ["named", "given"]);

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
        assert!(matches!(profiles.edit(DEFAULT_ID, &named("x"), None), Err(Error::BuiltIn)));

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
    fn an_edit_holds_only_what_differs_from_the_profile() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let local = profiles.create("a", Source::Local, &c("{}")).unwrap();
        let remote = profiles.create("b", Source::Remote(Remote::new("https://a", true, 5, 0)), &c("{}")).unwrap();
        let (local, remote) = (profiles.get(local).unwrap(), profiles.get(remote).unwrap());
        let shown = RemoteSettings { url: "https://a".into(), auto_update: true, interval_minutes: 15 };
        assert_eq!(Edit::changes(&local, "a".into(), Some(shown.clone())), Edit::default());
        assert_eq!(Edit::changes(&local, "".into(), None), named(""));
        assert_eq!(Edit::changes(&remote, "b".into(), Some(shown.clone())), Edit::default());
        for (settings, expected) in [
            (RemoteSettings { url: "https://b".into(), ..shown.clone() }, Edit { url: Some("https://b".into()), ..Edit::default() }),
            (RemoteSettings { auto_update: false, ..shown.clone() }, Edit { auto_update: Some(false), ..Edit::default() }),
            (RemoteSettings { interval_minutes: 0, ..shown }, Edit { interval_minutes: Some(0), ..Edit::default() }),
        ] {
            assert_eq!(Edit::changes(&remote, "b".into(), Some(settings.clone())), expected);
            assert_eq!(Edit::changes(&remote, "c".into(), Some(settings)), Edit { name: Some("c".into()), ..expected });
        }
    }

    #[test]
    fn edit_rename_and_remote_settings() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let a = profiles.create("a", Source::Local, &c("{}")).unwrap();
        let remote = Source::Remote(Remote::new("https://example.com/sub", true, 60, 500));
        let b = profiles.create("b", remote, &c("{}")).unwrap();

        let mut rename = |name: &str| profiles.edit(a, &named(name), None).map(|changed| (changed, profiles.get(a).unwrap().name));
        assert!(matches!(rename("  "), Err(Error::EmptyName)));
        assert_eq!(rename("b").unwrap(), (false, "b 2".into()));
        assert_eq!(rename("b 2").unwrap(), (false, "b 2".into()));
        assert!(matches!(profiles.edit(a, &Edit { auto_update: Some(true), ..named("c") }, None), Err(Error::NotRemote)));
        assert_eq!(profiles.get(a).unwrap().name, "b 2");

        let used = |download| SubscriptionInfo::from_counts(0, download, 100, 0);
        assert!(profiles.store_download(b, &c("{\"outbounds\": []}")).unwrap());
        assert!(!profiles.store_download(b, &c("{\"outbounds\": []}")).unwrap());
        assert!(matches!(Checked::new("not json".into()), Err(Error::Invalid(_))));
        assert!(matches!(profiles.store_download(a, &c("{}")), Err(Error::NotRemote)));
        profiles.record_download(b, used(10), 1_000).unwrap();
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().subscription, used(10));
        profiles.record_download(b, None, 1_500).unwrap();
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().subscription, None);
        profiles.record_download(b, used(20), 2_000).unwrap();
        assert!(matches!(profiles.record_download(a, None, 3_000), Err(Error::NotRemote)));
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().last_updated, 2_000);
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().subscription, used(20));
        assert!(matches!(profiles.write(b, &c("{}")), Err(Error::NotLocal)));

        let same = Edit { url: Some("https://example.com/sub".into()), auto_update: Some(false), ..Edit::default() };
        assert!(!profiles.edit(b, &same, Some(&fetched("{}", 9_000))).unwrap());
        profiles.edit(b, &Edit { interval_minutes: Some(30), ..Edit::default() }, None).unwrap();
        let r = profiles.get(b).unwrap().remote().cloned().unwrap();
        assert_eq!((r.auto_update, r.interval_minutes, r.last_updated, r.subscription.clone()), (false, 30, 2_000, used(20)));
        assert_eq!(profiles.read(b).unwrap(), "{\"outbounds\": []}");

        let moved = Edit { url: Some("https://example.com/other".into()), ..named("moved") };
        let before = profiles.get(b);
        assert!(matches!(profiles.edit(b, &moved, None), Err(Error::MissingDownload)));
        assert_eq!(profiles.get(b), before);
        assert!(!profiles.edit(b, &moved, Some(&fetched("{\"outbounds\": []}", 3_000))).unwrap());
        assert_eq!(profiles.get(b).unwrap().source, Source::Remote(Remote::new("https://example.com/other", false, 30, 3_000)));
        assert_eq!(profiles.get(b).unwrap().name, "moved");
        let back = Edit { url: Some("https://example.com/sub".into()), ..Edit::default() };
        assert!(profiles.edit(b, &back, Some(&fetched("{\"log\": {}}", 4_000))).unwrap());
        assert_eq!(profiles.read(b).unwrap(), "{\"log\": {}}");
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
        profiles.reorder_profile(a, ReorderPosition::Before(c)).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "a", "c", "b"]);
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
            r#"{"selected":"x","overrides":{"proxy_port":2080,"proxy_lan":true,"api":{"port":9091,"secret":"s","lan":true},"tun":{"strict_route":false},"dns_query_log":{"memory_only":false}},"tray_groups":"inline","tray_selection":false}"#,
        )
        .unwrap();
        let mut expected = Settings { tray_groups: TrayGroups::Inline, ..Settings::default() };
        expected.overrides.proxy_port = 2080;
        expected.overrides.api.port = 9091;
        expected.overrides.api.secret = "s".into();
        expected.overrides.tun.strict_route = Some(false);
        expected.overrides.dns_query_log.memory_only = false;
        assert_eq!(settings, expected);
    }

    #[test]
    fn settings_without_strict_route_or_a_dns_query_log_enable_them() {
        let settings: Settings = serde_json::from_str(
            r#"{"overrides":{"proxy_port":0,"allow_lan":false,"api":{"port":0,"secret":"","allow_lan":false,"allow_origin":[],"allow_private_network":false},"tun":{"exclude_apns":true}}}"#,
        )
        .unwrap();
        assert_eq!(settings.overrides.tun.strict_route, Some(true));
        assert!(settings.overrides.tun.exclude_apns);
        assert_eq!(settings.overrides.dns_query_log, DnsQueryLogOverrides::default());
        assert_eq!(settings.tray_groups, TrayGroups::Submenu);
    }

    #[test]
    fn settings_round_trip_and_default() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        assert_eq!(profiles.settings().unwrap(), Settings::default());
        assert_eq!(profiles.settings().unwrap().overrides.tun.strict_route, Some(true));
        let mut overrides = Overrides { proxy_port: 2080, allow_lan: true, api: ApiOverrides { secret: new_secret(), ..Default::default() }, ..Default::default() };
        overrides.tun.strict_route = Some(false);
        let mut columns = crate::columns::Columns::default();
        columns.resize(crate::columns::Table::Ranking, &[0, 1, 2], 456.0, 0, 100.0);
        let settings = Settings { selected_profile_id: Some(ProfileId::random()), overrides, system_proxy: true, tun: true, auto_run: true, appearance: Appearance::Dark, menu_bar_rate: MenuBarRate::Split, tray_groups: TrayGroups::Inline, taildrop_menu: false, sidebar_collapsed: true, columns, group_slots: [None, Some("流媒体".into()), None],
            auto_check_updates: false,
            auto_download_updates: false,
            update_channel: Channel::Beta,
            github_proxy: GithubProxy::parse("https://ghfast.top").unwrap(),
            github_token: GithubToken::parse("ghp_saved").unwrap(),
            send_token_to_github_proxy: true,
            ignored_update_version: Some("1.2.0".into()),
            services: Default::default(),
            agent: crate::agent::Preferences { port: 18500, allow_lan: true, key: crate::agent::Key::random(), access: crate::agent::Access::Full, confirm_start: false },
        };
        profiles.save_settings(&settings).unwrap();
        assert_eq!(Profiles::open(data.path()).unwrap().settings().unwrap(), settings);
        let text = std::fs::read_to_string(data.path().join("settings.json")).unwrap();
        assert!(text.contains(r#""appearance": "dark""#), "{text}");
        assert!(text.contains(r#""menu_bar_rate": "split""#), "{text}");
        assert!(text.contains(r#""tray_groups": "inline""#), "{text}");
        assert!(text.contains(r#""github_token": "ghp_saved""#), "{text}");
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

    #[cfg(unix)]
    #[test]
    fn an_index_saved_but_not_synced_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let a = profiles.create("a", Source::Local, &c("{}")).unwrap();
        std::fs::set_permissions(data.path(), std::fs::Permissions::from_mode(0o300)).unwrap();
        // Privileged processes can open this directory despite its mode bits.
        if std::fs::File::open(data.path()).is_ok() {
            return;
        }
        let created = profiles.create("b", Source::Local, &c("{}"));
        let copied = profiles.duplicate(a);
        let removed = profiles.remove(a);
        std::fs::set_permissions(data.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (b, copy) = (created.unwrap(), copied.unwrap());
        removed.unwrap();
        assert!(!profiles.content_path(a).exists());
        assert_eq!(names(&profiles), [DEFAULT, "a 副本", "b"]);
        let reopened = Profiles::open(data.path()).unwrap();
        assert_eq!(names(&reopened), names(&profiles));
        assert_eq!((reopened.read(b).unwrap(), reopened.read(copy).unwrap()), ("{}".to_owned(), "{}".to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn content_saved_but_not_synced_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let contents = data.path().join("profiles");
        let mut profiles = Profiles::open(data.path()).unwrap();
        let remote = profiles.create("r", Source::Remote(Remote::new("https://a", true, 0, 0)), &c("{}")).unwrap();
        std::fs::set_permissions(&contents, std::fs::Permissions::from_mode(0o300)).unwrap();
        if std::fs::File::open(&contents).is_ok() {
            return;
        }
        let created = profiles.create("new", Source::Local, &c("{}"));
        let edited = profiles.edit(remote, &Edit { url: Some("https://b".into()), ..Edit::default() }, Some(&fetched(r#"{"log":{}}"#, 0)));
        std::fs::set_permissions(&contents, std::fs::Permissions::from_mode(0o700)).unwrap();
        let created = created.unwrap();
        edited.unwrap();
        let reopened = Profiles::open(data.path()).unwrap();
        assert_eq!(names(&reopened), [DEFAULT, "r", "new"]);
        assert_eq!((reopened.read(created).unwrap(), reopened.read(remote).unwrap()), ("{}".to_owned(), r#"{"log":{}}"#.to_owned()));
        assert_eq!(reopened.get(remote).unwrap().remote().unwrap().url, "https://b");
    }

    #[test]
    fn a_setting_that_cannot_be_saved_leaves_the_saved_settings() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        let saved = Settings { auto_run: true, ..Settings::default() };
        profiles.save_settings(&saved).unwrap();
        #[cfg(windows)]
        let held = std::os::windows::fs::OpenOptionsExt::share_mode(std::fs::OpenOptions::new().read(true), 0).open(profiles.settings_path()).unwrap();
        #[cfg(not(windows))]
        std::fs::create_dir(profiles.settings_path().with_extension("json.tmp")).unwrap();
        assert!(matches!(profiles.save_settings(&Settings { tun: true, ..saved.clone() }), Err(Error::Io { .. })));
        #[cfg(windows)]
        drop(held);
        assert_eq!(profiles.settings().unwrap(), saved);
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
        assert_eq!(profiles.settings().unwrap(), Settings::default());
        assert!(!profiles.settings_path().exists());
    }

    #[test]
    fn settings_that_cannot_be_parsed_are_an_error_and_left_as_they_are() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        for text in ["{broken", r#""text""#, "123", "null", "", r#"{"tray_groups": "yes"}"#, r#"{"overrides": {"proxy_port": 70000}}"#, r#"{"github_proxy": "http://ghfast.top"}"#] {
            write(data.path(), "settings.json", text);
            assert!(matches!(profiles.settings(), Err(Error::MalformedSettings { .. })), "{text}");
            assert_eq!(std::fs::read(profiles.settings_path()).unwrap(), text.as_bytes());
        }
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

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::remove_dir(profiles.settings_path()).unwrap();
            let path = write(data.path(), "settings.json", r#"{"auto_run": true}"#);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::read(&path).is_err() {
                assert!(matches!(profiles.settings(), Err(Error::Io { .. })));
            }
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"auto_run": true}"#);
        }
    }

    #[test]
    fn unreadable_settings_reset_to_the_defaults() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        write(data.path(), "settings.json", "[1, 2");
        assert!(profiles.settings().is_err());
        assert_eq!(profiles.reset_settings().unwrap(), Settings::default());
        assert_eq!(profiles.settings().unwrap(), Settings::default());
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
        let mut overrides = Overrides { proxy_port: 2080, api: ApiOverrides { secret: "kept".into(), ..Default::default() }, ..Default::default() };
        overrides.tun.strict_route = Some(false);
        assert_eq!(loaded, Settings { menu_bar_rate: MenuBarRate::Split, overrides, ..Settings::default() });
    }

    #[test]
    fn settings_written_by_this_version_read_back_whole() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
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
      "allow_private_network": true,
      "web_dashboard": true,
      "web_dashboard_url": "http://dashboard.example/download.zip",
      "web_dashboard_update_hours": 12,
      "web_dashboard_http_client": "client"
    },
    "tun": {
      "address": ["172.20.0.1/30"],
      "route_exclude_address": ["10.0.0.0/8"],
      "exclude_apns": true,
      "strict_route": false,
      "dns_mode": "hijack",
      "route_address": ["0.0.0.0/1"],
      "route_address_set": ["in"],
      "route_exclude_address_set": ["out"],
      "mtu": 1500,
      "udp_timeout_seconds": 60,
      "udp_mapping": "endpoint_independent",
      "udp_filtering": "address_and_port_dependent",
      "udp_nat_max": 4096
    },
    "dns_cache": {
      "mode": "never_expire",
      "optimistic_timeout_hours": 24,
      "capacity": 2048
    },
    "cache_file": {
      "path": "own.db",
      "store_dns": null,
      "store_fakeip": true,
      "buffer_size_mib": 2,
      "flush_interval_seconds": 30
    },
    "unified_delay": null,
    "clash_api": {
      "external_controller": "127.0.0.1:9091",
      "secret": "clash",
      "default_mode": "Global",
      "allow_origin": ["*"],
      "allow_private_network": false,
      "external_ui": "ui",
      "external_ui_download_url": "https://example.com/ui.zip",
      "external_ui_download_detour": "direct"
    },
    "dns_query_log": {
      "enabled": false,
      "memory_only": false,
      "memory_size": 500,
      "retention_hours": 48,
      "max_size_mib": 128,
      "flush_interval_seconds": 10
    }
  },
  "system_proxy": true,
  "tun": true,
  "auto_run": true,
  "appearance": "light",
  "menu_bar_rate": "total",
  "tray_groups": "inline",
  "taildrop_menu": false,
  "sidebar_collapsed": true,
  "columns": {
    "ranking": [400, 100, 500]
  },
  "group_slots": [null, "流媒体", null],
  "auto_check_updates": false,
  "auto_download_updates": false,
  "update_channel": "beta",
  "github_proxy": "https://ghfast.top",
  "github_token": "ghp_0123456789",
  "send_token_to_github_proxy": true,
  "ignored_update_version": "1.2.0",
  "services": {
    "order": ["netflix", "disney-plus"],
    "disabled": ["tiktok"]
  },
  "agent": {
    "port": 18500,
    "allow_lan": true,
    "key": "fedcba9876543210fedcba9876543210fedcba9876543210",
    "access": "full",
    "confirm_start": false
  }
}"#;
        write(data.path(), "settings.json", text);
        let sample: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_value(profiles.settings().unwrap()).unwrap(), sample);
    }
}
