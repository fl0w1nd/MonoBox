//! Profiles (sing-box configs), local or downloaded from a URL, plus the few settings the GUI
//! remembers. Modeled on sing-box for Apple: an ordered index of `{id, name, source}` in
//! `profiles.json`, each profile's content in `profiles/<id>.json`, and remote profiles that
//! update themselves every so many minutes.
//!
//! One built-in profile, [`DEFAULT`] (id [`DEFAULT_ID`]), is always there: it lives in the code,
//! not in a file, so it can be neither edited nor removed. helperd never reads these (it runs as
//! root and must stay out of the user's files, TCC); the GUI sends the content.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
pub use singbox_config::{ProxyInbound, ProxyKind};
use singbox_config::Config;

pub type ProfileId = u64;

/// The built-in profile's name and id.
pub const DEFAULT: &str = "默认配置";
pub const DEFAULT_ID: ProfileId = 0;

/// Remote profiles update at most this often, and this often when no interval is set
/// (`ProfileUpdateTask` in the official client).
pub const MIN_INTERVAL_MINUTES: u32 = 15;
pub const DEFAULT_INTERVAL_MINUTES: u32 = 60;

/// The built-in profile: a local mixed proxy straight to the internet. It starts without anything
/// imported, is what remains when every other profile is gone, and is what a new local profile
/// starts from.
pub const DEFAULT_CONFIG: &str = r#"{
  "log": { "level": "info" },
  "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7890 }],
  "outbounds": [{ "type": "direct", "tag": "direct" }],
  "route": { "final": "direct" }
}
"#;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{0}")]
    Invalid(#[from] singbox_config::Error),
    #[error("找不到这个配置")]
    NotFound(ProfileId),
    #[error("内置配置不能修改或删除")]
    BuiltIn,
    #[error("名称不能为空")]
    EmptyName,
    #[error("{0}: {1}")]
    Index(PathBuf, serde_json::Error),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |source| Error::Io { path: path.to_owned(), source }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Profile started by Start.
    pub selected: Option<ProfileId>,
    /// The user's system proxy switch; the GUI holds a lease while it is on.
    #[serde(default)]
    pub system_proxy: bool,
    /// The proxy group shown on the overview, per profile.
    #[serde(default)]
    pub pinned_groups: BTreeMap<ProfileId, String>,
    /// No alerts about deprecated features after starting (core page).
    #[serde(default)]
    pub disable_deprecated_warnings: bool,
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
    /// Unix ms of the last successful download.
    #[serde(default)]
    pub last_updated: Option<i64>,
}

impl Remote {
    pub fn new(url: impl Into<String>, auto_update: bool, interval_minutes: u32) -> Self {
        Self { url: url.into(), auto_update, interval_minutes, last_updated: None }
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
        if !self.auto_update {
            return false;
        }
        let since = self.last_updated.into_iter().chain(last_failure_ms).max();
        since.is_none_or(|at| now_ms - at >= i64::from(self.interval()) * 60_000)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: ProfileId,
    pub name: String,
    /// [`DEFAULT`]: read-only, always listed first.
    pub builtin: bool,
    pub source: Source,
    /// Where the system proxy would point.
    pub proxy_inbound: Option<ProxyInbound>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Index {
    next_id: ProfileId,
    profiles: Vec<Entry>,
}

impl Default for Index {
    fn default() -> Self {
        Self { next_id: DEFAULT_ID + 1, profiles: Vec::new() }
    }
}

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
            Ok(bytes) => profiles.index = serde_json::from_slice(&bytes).map_err(|e| Error::Index(path, e))?,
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
            proxy_inbound: proxy_inbound(DEFAULT_CONFIG),
        };
        let others = self.index.profiles.iter().map(|entry| Profile {
            id: entry.id,
            name: entry.name.clone(),
            builtin: false,
            source: entry.source.clone(),
            // A file edited into something invalid still shows up; Start reports why.
            proxy_inbound: std::fs::read_to_string(self.content_path(entry.id)).ok().and_then(|t| proxy_inbound(&t)),
        });
        std::iter::once(builtin).chain(others).collect()
    }

    pub fn get(&self, id: ProfileId) -> Option<Profile> {
        self.list().into_iter().find(|p| p.id == id)
    }

    /// Adds a profile after checking that its content parses. A name already taken gets " 2",
    /// " 3"… added. Returns the id.
    pub fn create(&mut self, name: &str, source: Source, content: &str) -> Result<ProfileId, Error> {
        Config::parse(content)?;
        let name = self.unique_name(name, None)?;
        let id = self.index.next_id;
        let path = self.content_path(id);
        write_atomic(&path, content.as_bytes())?;
        self.index.next_id += 1;
        self.index.profiles.push(Entry { id, name, source });
        if let Err(error) = self.save_index() {
            self.index.profiles.pop();
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        Ok(id)
    }

    /// Imports a JSON file as a local profile named after the file, unless `name` is given.
    pub fn import(&mut self, source: &Path, name: Option<&str>) -> Result<ProfileId, Error> {
        let text = std::fs::read_to_string(source).map_err(io(source))?;
        let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&stem);
        self.create(if name.trim().is_empty() { "配置" } else { name }, Source::Local, &text)
    }

    pub fn read(&self, id: ProfileId) -> Result<String, Error> {
        if id == DEFAULT_ID {
            return Ok(DEFAULT_CONFIG.into());
        }
        self.entry(id)?;
        let path = self.content_path(id);
        std::fs::read_to_string(&path).map_err(io(&path))
    }

    /// Replaces a local profile's content after checking that it parses.
    pub fn write(&mut self, id: ProfileId, content: &str) -> Result<(), Error> {
        let entry = self.entry(id)?;
        if entry.source != Source::Local {
            return Err(Error::BuiltIn);
        }
        Config::parse(content)?;
        write_atomic(&self.content_path(id), content.as_bytes())
    }

    /// Renames a profile and changes its source settings. The type cannot change; a remote
    /// profile keeps its last update time. Returns the name it got.
    pub fn edit(&mut self, id: ProfileId, name: &str, source: Source) -> Result<String, Error> {
        let name = self.unique_name(name, Some(id))?;
        let entry = self.entry_mut(id)?;
        let source = match (&entry.source, source) {
            (Source::Local, _) => Source::Local,
            (Source::Remote(old), Source::Remote(new)) => {
                // A new URL means the content is no longer what it points at.
                let last_updated = if old.url == new.url { old.last_updated } else { None };
                Source::Remote(Remote { last_updated, ..new })
            }
            (Source::Remote(old), Source::Local) => Source::Remote(old.clone()),
        };
        let previous = std::mem::replace(entry, Entry { id, name: name.clone(), source });
        if let Err(error) = self.save_index() {
            *self.entry_mut(id)? = previous;
            return Err(error);
        }
        Ok(name)
    }

    /// Stores a remote profile's freshly downloaded content (after checking that it parses) and
    /// the time. Returns whether the content changed.
    pub fn store_download(&mut self, id: ProfileId, content: &str, now_ms: i64) -> Result<bool, Error> {
        if !matches!(self.entry(id)?.source, Source::Remote(_)) {
            return Err(Error::BuiltIn);
        }
        Config::parse(content)?;
        let path = self.content_path(id);
        let changed = std::fs::read_to_string(&path).ok().as_deref() != Some(content);
        if changed {
            write_atomic(&path, content.as_bytes())?;
        }
        if let Source::Remote(remote) = &mut self.entry_mut(id)?.source {
            remote.last_updated = Some(now_ms);
        }
        self.save_index()?;
        Ok(changed)
    }

    /// Copies any profile, the built-in one included, into a new local one right after it.
    pub fn duplicate(&mut self, id: ProfileId) -> Result<ProfileId, Error> {
        let content = self.read(id)?;
        let name = self.get(id).ok_or(Error::NotFound(id))?.name;
        let copy = self.create(&format!("{name} 副本"), Source::Local, &content)?;
        let after = if id == DEFAULT_ID { 0 } else { self.position(id)? + 1 };
        let entry = self.index.profiles.pop().expect("just created");
        self.index.profiles.insert(after, entry);
        self.save_index()?;
        Ok(copy)
    }

    /// Moves a profile `delta` places up (negative) or down; the built-in one stays first.
    pub fn shift(&mut self, id: ProfileId, delta: isize) -> Result<(), Error> {
        let from = self.position(id)?;
        let to = from.saturating_add_signed(delta).min(self.index.profiles.len() - 1);
        if from == to {
            return Ok(());
        }
        let entry = self.index.profiles.remove(from);
        self.index.profiles.insert(to, entry);
        self.save_index()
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

    /// The file holding a profile's content; the built-in one has none.
    pub fn content_path(&self, id: ProfileId) -> PathBuf {
        self.data_dir.join("profiles").join(format!("{id}.json"))
    }

    pub fn settings(&self) -> Settings {
        let path = self.settings_path();
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!(%error, "unreadable settings, using defaults");
                Settings::default()
            }),
            Err(_) => Settings::default(),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), Error> {
        let bytes = serde_json::to_vec_pretty(settings).expect("settings serialize");
        write_atomic(&self.settings_path(), &bytes)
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
        let bytes = serde_json::to_vec_pretty(&self.index).expect("index serializes");
        write_atomic(&self.index_path(), &bytes)
    }

    fn index_path(&self) -> PathBuf {
        self.data_dir.join("profiles.json")
    }

    fn settings_path(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }
}

/// Checks that a profile's content parses (JSON with comments, the parts helperd rewrites in
/// shape). `sing-box check` does the rest.
pub fn validate(text: &str) -> Result<(), Error> {
    Config::parse(text).map(drop).map_err(Error::from)
}

/// A profile's content re-indented (comments dropped), for the editor's Format.
pub fn pretty(text: &str) -> Result<String, Error> {
    Config::pretty(text).map_err(Error::from)
}

fn proxy_inbound(text: &str) -> Option<ProxyInbound> {
    Config::parse(text).ok().as_ref().and_then(Config::proxy_inbound)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(io(&tmp))?;
    std::fs::rename(&tmp, path).map_err(io(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn names(profiles: &Profiles) -> Vec<String> {
        profiles.list().into_iter().map(|p| p.name).collect()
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
        let home = profiles.import(&good, None).unwrap();
        let home2 = profiles.import(&good, None).unwrap();
        let bad = write(src.path(), "bad.json", "{");
        assert!(matches!(profiles.import(&bad, None), Err(Error::Invalid(_))));
        assert_eq!(names(&profiles), [DEFAULT, "home", "home 2"]);

        let list = profiles.list();
        let inbound = list[1].proxy_inbound.as_ref().unwrap();
        assert_eq!((inbound.kind, inbound.host.as_str(), inbound.port), (ProxyKind::Mixed, "127.0.0.1", 7890));
        assert!(profiles.read(home).unwrap().contains("comments are fine"));

        profiles.remove(home2).unwrap();
        assert!(matches!(profiles.read(home2), Err(Error::NotFound(_))));
        assert!(!profiles.content_path(home2).exists());
        // Survives a reopen.
        assert_eq!(names(&Profiles::open(data.path()).unwrap()), [DEFAULT, "home"]);
    }

    #[test]
    fn default_profile_is_built_in() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let list = profiles.list();
        assert_eq!(list.len(), 1);
        assert!(list[0].builtin && list[0].name == DEFAULT && list[0].id == DEFAULT_ID && !list[0].editable());
        assert_eq!(list[0].proxy_inbound.as_ref().map(|p| p.port), Some(7890));
        Config::parse(&profiles.read(DEFAULT_ID).unwrap()).unwrap();
        assert!(matches!(profiles.remove(DEFAULT_ID), Err(Error::BuiltIn)));
        assert!(matches!(profiles.write(DEFAULT_ID, "{}"), Err(Error::BuiltIn)));
        assert!(matches!(profiles.edit(DEFAULT_ID, "x", Source::Local), Err(Error::BuiltIn)));

        // Its name is never given away, and it can be copied.
        let copy = profiles.create(DEFAULT, Source::Local, "{}").unwrap();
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
        let a = profiles.create("a", Source::Local, "{}").unwrap();
        let remote = Source::Remote(Remote::new("https://example.com/sub", true, 60));
        let b = profiles.create("b", remote, "{}").unwrap();

        assert!(matches!(profiles.edit(a, "  ", Source::Local), Err(Error::EmptyName)));
        assert_eq!(profiles.edit(a, "b", Source::Local).unwrap(), "b 2");
        // Keeping its own name is not a clash.
        assert_eq!(profiles.edit(a, "b 2", Source::Local).unwrap(), "b 2");
        // A local profile stays local.
        profiles.edit(a, "b 2", Source::Remote(Remote::new("https://x", true, 0))).unwrap();
        assert_eq!(profiles.get(a).unwrap().source, Source::Local);

        assert!(profiles.store_download(b, "{\"outbounds\": []}", 1_000).unwrap());
        assert!(!profiles.store_download(b, "{\"outbounds\": []}", 2_000).unwrap());
        assert!(matches!(profiles.store_download(b, "not json", 3_000), Err(Error::Invalid(_))));
        assert!(matches!(profiles.store_download(a, "{}", 3_000), Err(Error::BuiltIn)));
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().last_updated, Some(2_000));
        assert!(matches!(profiles.write(b, "{}"), Err(Error::BuiltIn)));

        // Same URL keeps the update time; a new URL clears it.
        profiles.edit(b, "b", Source::Remote(Remote::new("https://example.com/sub", false, 30))).unwrap();
        let r = profiles.get(b).unwrap().remote().cloned().unwrap();
        assert_eq!((r.auto_update, r.interval_minutes, r.last_updated), (false, 30, Some(2_000)));
        profiles.edit(b, "b", Source::Remote(Remote::new("https://example.com/other", true, 30))).unwrap();
        assert_eq!(profiles.get(b).unwrap().remote().unwrap().last_updated, None);
        assert_eq!(Profiles::open(data.path()).unwrap().list(), profiles.list());
    }

    #[test]
    fn shift_reorders_after_the_built_in_one() {
        let data = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|n| profiles.create(n, Source::Local, "{}").unwrap());
        profiles.shift(c, -1).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "a", "c", "b"]);
        profiles.shift(a, -5).unwrap();
        profiles.shift(b, 5).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "a", "c", "b"]);
        profiles.shift(a, 2).unwrap();
        assert_eq!(names(&profiles), [DEFAULT, "c", "b", "a"]);
        assert!(matches!(profiles.shift(DEFAULT_ID, 1), Err(Error::BuiltIn)));
    }

    #[test]
    fn auto_update_due() {
        let minute = 60_000;
        let mut remote = Remote::new("https://x", true, 0);
        assert!(remote.due(0, None), "never downloaded");
        remote.last_updated = Some(0);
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
    fn settings_round_trip_and_default() {
        let data = tempfile::tempdir().unwrap();
        let profiles = Profiles::open(data.path()).unwrap();
        assert_eq!(profiles.settings(), Settings::default());
        let settings = Settings { selected: Some(3), system_proxy: true, pinned_groups: [(3, "proxy".into())].into(), disable_deprecated_warnings: true };
        profiles.save_settings(&settings).unwrap();
        assert_eq!(Profiles::open(data.path()).unwrap().settings(), settings);
    }
}
