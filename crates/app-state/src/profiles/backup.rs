use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Cursor, Read, Seek, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use super::{Checked, DEFAULT_ID, Entry, Index, ProfileId, Profiles, Settings, Source, read_limited, settings_bytes, write_atomic};
use crate::{Error, ErrorKind};

const FORMAT_VERSION: u64 = 1;
const MANIFEST: &str = "manifest.json";
const SETTINGS: &str = "settings.json";
const INDEX: &str = "profiles.json";

fn content_name(id: ProfileId) -> String {
    format!("profiles/{id}.json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contents {
    pub settings: bool,
    pub profiles: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    format_version: u64,
    pub created_at: i64,
    pub platform: String,
    pub app_version: String,
    pub core_version: Option<String>,
    settings: bool,
    profiles: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedBackup {
    pub path: PathBuf,
    pub size_bytes: u64,
}

#[derive(Deserialize)]
struct Format {
    format_version: u64,
}

impl Profiles {
    pub fn back_up_into(&self, dir: &Path, contents: Contents, app_version: &str, core_version: Option<String>) -> Result<SavedBackup, Error> {
        let path = reserve(dir, &file_stem())?;
        match self.back_up(&path, contents, app_version, core_version) {
            Ok(size_bytes) => Ok(SavedBackup { path, size_bytes }),
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                Err(error)
            }
        }
    }

    pub fn back_up(&self, path: &Path, contents: Contents, app_version: &str, core_version: Option<String>) -> Result<u64, Error> {
        if self.restoring {
            return Err(ErrorKind::Restoring.into());
        }
        let manifest = Manifest {
            format_version: FORMAT_VERSION,
            created_at: crate::format::now_ms(),
            platform: std::env::consts::OS.into(),
            app_version: app_version.into(),
            core_version,
            settings: contents.settings,
            profiles: contents.profiles,
        };
        let mut files = vec![(MANIFEST.to_owned(), serde_json::to_vec_pretty(&manifest).expect("manifest serializes"))];
        if contents.settings {
            files.push((SETTINGS.into(), settings_bytes(&self.settings()?)));
        }
        if contents.profiles {
            files.push((INDEX.into(), self.index.to_bytes()));
            for entry in &self.index.profiles {
                let content = read_limited(&self.content_path(entry.id)).and_then(Checked::new).map_err(|error| {
                    let detail = format!("{}: {}", entry.name, reason(&error));
                    Error::new(Error::from(error).kind().clone(), detail)
                })?;
                files.push((content_name(entry.id), content.as_bytes().to_vec()));
            }
        }
        let archive = pack(&files).map_err(|error| Error::io(path, &error))?;
        let tmp = path.with_added_extension("tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        // Syncing the folder opens it, and for Downloads macOS then asks the user for access.
        lifecycle::state_file::replace(path, &archive, &tmp, &options).map_err(|error| {
            let _ = std::fs::remove_file(&tmp);
            error.into_io()
        })?;
        Ok(archive.len() as u64)
    }
}

pub fn file_stem() -> String {
    format!("MonoBox-{}", crate::format::file_stamp(crate::format::now_ms()))
}

fn reserve(dir: &Path, stem: &str) -> Result<PathBuf, Error> {
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{stem}.zip") } else { format!("{stem} {n}.zip") };
        let path = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(error) => return Err(Error::io(&path, &error)),
        }
    }
}

fn pack(files: &[(String, Vec<u8>)]) -> std::io::Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(name.as_str(), SimpleFileOptions::default())?;
        zip.write_all(bytes)?;
    }
    Ok(zip.finish()?.into_inner())
}

// serde_json quotes the offending value, which can be a credential.
fn position(error: &serde_json::Error) -> String {
    format!("line {} column {}", error.line(), error.column())
}

fn reason(error: &super::Error) -> String {
    match error {
        super::Error::Invalid(singbox_config::Error::Json(json)) => position(json),
        other => other.to_string(),
    }
}

fn invalid(name: &str, reason: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::InvalidBackup, format!("{name}: {reason}"))
}

fn read_entry<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str) -> Result<String, Error> {
    let limit = helper_api::MAX_CONFIG_BYTES;
    let mut bytes = Vec::new();
    zip.by_name(name)
        .map_err(|error| invalid(name, error))?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| invalid(name, error))?;
    if bytes.len() > limit {
        return Err(invalid(name, super::Error::TooLarge));
    }
    String::from_utf8(bytes).map_err(|error| invalid(name, error.utf8_error()))
}

fn read_json<T: DeserializeOwned, R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str) -> Result<T, Error> {
    serde_json::from_str(&read_entry(zip, name)?).map_err(|error| invalid(name, position(&error)))
}

#[derive(Debug)]
struct Saved {
    entry: Entry,
    content: Checked,
    in_library: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: ProfileId,
    pub name: String,
    pub remote: bool,
}

#[derive(Debug)]
pub struct Backup {
    pub manifest: Manifest,
    settings: Option<Settings>,
    profiles: Option<Vec<Saved>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileChoice {
    Merge(HashSet<ProfileId>),
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub settings: bool,
    pub profiles: Option<ProfileChoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Merge { added: usize, copied: usize, skipped: usize },
    Replace { restored: usize, removed: usize },
}

impl Outcome {
    pub fn changes(self) -> bool {
        match self {
            Self::Merge { added, copied, .. } => added + copied > 0,
            Self::Replace { restored, removed } => restored + removed > 0,
        }
    }
}

struct Library<'a> {
    index: Index,
    contents: Vec<(ProfileId, &'a Checked)>,
    ids: HashMap<ProfileId, ProfileId>,
    outcome: Outcome,
}

impl Backup {
    pub fn open(path: &Path, current: &Profiles) -> Result<Self, Error> {
        let file = File::open(path).map_err(|error| Error::io(path, &error))?;
        let mut zip = ZipArchive::new(file).map_err(|error| Error::new(ErrorKind::InvalidBackup, error.to_string()))?;
        let Format { format_version } = read_json(&mut zip, MANIFEST)?;
        if format_version != FORMAT_VERSION {
            return Err(ErrorKind::UnsupportedBackup(format_version).into());
        }
        let manifest: Manifest = read_json(&mut zip, MANIFEST)?;
        let settings = manifest.settings.then(|| read_json(&mut zip, SETTINGS)).transpose()?;
        let profiles = manifest.profiles.then(|| read_profiles(&mut zip, current)).transpose()?;
        Ok(Self { manifest, settings, profiles })
    }

    pub fn contents(&self) -> Contents {
        Contents { settings: self.settings.is_some(), profiles: self.profiles.is_some() }
    }

    pub fn profiles(&self) -> impl Iterator<Item = Listed> + '_ {
        self.saved().iter().map(|Saved { entry, .. }| Listed { id: entry.id, name: entry.name.clone(), remote: matches!(entry.source, Source::Remote(_)) })
    }

    pub fn preview(&self, choice: &ProfileChoice, current: &Profiles) -> Outcome {
        self.library(choice, &current.index).outcome
    }

    fn saved(&self) -> &[Saved] {
        self.profiles.as_deref().unwrap_or_default()
    }

    fn library(&self, choice: &ProfileChoice, current: &Index) -> Library<'_> {
        match choice {
            ProfileChoice::Merge(picked) => self.merge(picked, current.clone()),
            ProfileChoice::Replace => {
                let index = Index { profiles: self.saved().iter().map(|saved| saved.entry.clone()).collect() };
                let removed = current.profiles.iter().filter(|old| index.profiles.iter().all(|new| new.id != old.id)).count();
                Library {
                    contents: self.saved().iter().map(|saved| (saved.entry.id, &saved.content)).collect(),
                    ids: HashMap::new(),
                    outcome: Outcome::Replace { restored: index.profiles.len(), removed },
                    index,
                }
            }
        }
    }

    fn merge(&self, picked: &HashSet<ProfileId>, mut index: Index) -> Library<'_> {
        let (mut contents, mut ids) = (Vec::new(), HashMap::new());
        let (mut added, mut copied, mut skipped) = (0, 0, 0);
        for Saved { entry, content, in_library } in self.saved().iter().filter(|saved| picked.contains(&saved.entry.id)) {
            let existing = match &entry.source {
                Source::Remote(remote) => index
                    .profiles
                    .iter()
                    .filter(|e| matches!(&e.source, Source::Remote(r) if r.url == remote.url))
                    .min_by_key(|e| e.id != entry.id)
                    .map(|e| e.id),
                Source::Local => in_library.then_some(entry.id),
            };
            if let Some(existing) = existing {
                ids.insert(entry.id, existing);
                skipped += 1;
                continue;
            }
            let mut restored = entry.clone();
            if index.profiles.iter().any(|e| e.id == entry.id) {
                restored.id = ProfileId::random();
                restored.name = index.unique_name(&format!("{}（恢复）", entry.name), None).expect("the suffix is not empty");
                copied += 1;
            } else {
                added += 1;
            }
            ids.insert(entry.id, restored.id);
            contents.push((restored.id, content));
            index.profiles.push(restored);
        }
        Library { index, contents, ids, outcome: Outcome::Merge { added, copied, skipped } }
    }
}

fn read_profiles<R: Read + Seek>(zip: &mut ZipArchive<R>, current: &Profiles) -> Result<Vec<Saved>, Error> {
    let index: Index = read_json(zip, INDEX)?;
    let mut seen = HashSet::new();
    let mut profiles = Vec::with_capacity(index.profiles.len());
    for entry in index.profiles.into_iter().filter(|entry| entry.id != DEFAULT_ID) {
        if !seen.insert(entry.id) {
            return Err(invalid(INDEX, format!("duplicate ID {}", entry.id)));
        }
        let name = content_name(entry.id);
        let content = Checked::new(read_entry(zip, &name)?).map_err(|error| invalid(&format!("{} ({name})", entry.name), reason(&error)))?;
        let in_library = matches!(entry.source, Source::Local) && current.entry(entry.id).is_ok_and(|e| *e == entry) && current.read(entry.id).is_ok_and(|text| text == *content);
        profiles.push(Saved { entry, content, in_library });
    }
    Ok(profiles)
}

pub struct Restorer(Profiles);

impl Profiles {
    pub fn begin_restore(&mut self) -> Restorer {
        let restorer = Restorer(self.clone());
        self.restoring = true;
        restorer
    }

    pub fn abandon_restore(&mut self) {
        self.restoring = false;
    }

    pub fn is_restoring(&self) -> bool {
        self.restoring
    }
}

struct Replacement {
    label: String,
    path: PathBuf,
    bytes: Vec<u8>,
}

impl Restorer {
    pub fn restore(&self, backup: &Backup, selection: &Selection) -> Result<Option<Outcome>, Error> {
        let Self(current) = self;
        let library = selection.profiles.as_ref().map(|choice| backup.library(choice, &current.index));
        let mut writes = Vec::new();
        if let Some(library) = &library {
            for (id, content) in &library.contents {
                let name = library.index.profiles.iter().find(|e| e.id == *id).map(|e| e.name.as_str()).unwrap_or_default();
                writes.push(Replacement { label: format!("配置 {name}"), path: current.content_path(*id), bytes: content.as_bytes().to_vec() });
            }
            writes.push(Replacement { label: "配置列表".into(), path: current.index_path(), bytes: library.index.to_bytes() });
        }
        if let Some(settings) = backup.settings.as_ref().filter(|_| selection.settings) {
            let selected = settings.selected_profile_id;
            let settings = Settings {
                system_proxy: false,
                tun: false,
                selected_profile_id: selected.map(|id| library.as_ref().and_then(|library| library.ids.get(&id).copied()).unwrap_or(id)),
                ..settings.clone()
            };
            writes.push(Replacement { label: "应用选项".into(), path: current.settings_path(), bytes: settings_bytes(&settings) });
        }
        replace_all(&writes)?;
        if let Some(library) = &library {
            for old in current.index.profiles.iter().filter(|old| library.index.profiles.iter().all(|new| new.id != old.id)) {
                let path = current.content_path(old.id);
                if let Err(error) = std::fs::remove_file(&path) {
                    tracing::warn!(path = %path.display(), %error, "removing a replaced profile");
                }
            }
        }
        Ok(library.map(|library| library.outcome))
    }
}

fn replace_all(writes: &[Replacement]) -> Result<(), Error> {
    let mut replaced: Vec<(&Path, Option<Vec<u8>>)> = Vec::new();
    for Replacement { label, path, bytes } in writes {
        let result = previous(path).and_then(|old| {
            write_atomic(path, bytes)?;
            Ok(old)
        });
        match result {
            Ok(old) => replaced.push((path, old)),
            Err(error) => {
                let error = Error::from(error);
                let mut detail = format!("{label}: {error}");
                for (path, old) in replaced.into_iter().rev() {
                    if let Err(error) = put_back(path, old) {
                        tracing::error!(%error, "putting a file back after a failed restore");
                        detail += &format!("\n{error}");
                    }
                }
                return Err(Error::new(error.kind().clone(), detail));
            }
        }
    }
    Ok(())
}

fn previous(path: &Path) -> Result<Option<Vec<u8>>, super::Error> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(super::io(path)(error)),
    }
}

fn put_back(path: &Path, old: Option<Vec<u8>>) -> Result<(), super::Error> {
    match old {
        Some(bytes) => write_atomic(path, &bytes),
        None => std::fs::remove_file(path).map_err(super::io(path)),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DEFAULT, Remote, SubscriptionInfo};
    use super::*;

    const A: &str = "// note\n{\n  \"log\": {} // kept\n}\n";
    const ALL: Contents = Contents { settings: true, profiles: true };

    struct Fixture {
        data: tempfile::TempDir,
        profiles: Profiles,
    }

    impl Fixture {
        fn new() -> Self {
            let data = tempfile::tempdir().unwrap();
            let profiles = Profiles::open(data.path()).unwrap();
            Self { data, profiles }
        }

        fn with(entries: &[(u128, &str, Source, &str)]) -> Self {
            let mut fixture = Self::new();
            for (id, name, source, content) in entries {
                fixture.put(*id, name, source.clone(), content);
            }
            fixture
        }

        fn put(&mut self, id: u128, name: &str, source: Source, content: &str) {
            let id = ProfileId::test(id);
            self.profiles.index.profiles.retain(|e| e.id != id);
            self.profiles.index.profiles.push(Entry { id, name: name.into(), source });
            std::fs::write(self.profiles.content_path(id), content).unwrap();
            self.profiles.save_index().unwrap();
        }

        fn set(&self, change: impl FnOnce(&mut Settings)) {
            let mut settings = self.profiles.settings().unwrap();
            change(&mut settings);
            self.profiles.save_settings(&settings).unwrap();
        }

        fn back_up(&self, contents: Contents) -> tempfile::TempPath {
            let path = tempfile::NamedTempFile::new().unwrap().into_temp_path();
            self.profiles.back_up(&path, contents, "0.0.6", Some("1.14.0".into())).unwrap();
            path
        }

        fn open(&self, path: &Path) -> Backup {
            Backup::open(path, &self.profiles).unwrap()
        }

        fn restore(&mut self, path: &Path, selection: Selection) -> Option<Outcome> {
            let backup = self.open(path);
            let previewed = selection.profiles.as_ref().map(|choice| backup.preview(choice, &self.profiles));
            let outcome = self.profiles.begin_restore().restore(&backup, &selection).unwrap();
            assert_eq!(outcome, previewed);
            self.profiles = Profiles::open(self.data.path()).unwrap();
            outcome
        }

        fn library(&self) -> Vec<(ProfileId, String, Source, String)> {
            self.profiles.index.profiles.iter().map(|e| (e.id, e.name.clone(), e.source.clone(), self.profiles.read(e.id).unwrap())).collect()
        }

        fn names(&self) -> Vec<String> {
            self.library().into_iter().map(|(_, name, ..)| name).collect()
        }

        fn files(&self) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
            let list = |dir: &Path| std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_file()).collect::<Vec<_>>();
            [list(self.data.path()), list(&self.data.path().join("profiles"))].concat().into_iter().map(|p| (p.clone(), std::fs::read(p).unwrap())).collect()
        }
    }

    fn remote(url: &str, last_updated: i64) -> Source {
        let mut remote = Remote::new(url, true, 30, last_updated);
        remote.subscription = SubscriptionInfo::from_counts(1, 2, 100, 0);
        Source::Remote(remote)
    }

    fn merge(backup: &[u128]) -> Option<ProfileChoice> {
        Some(ProfileChoice::Merge(backup.iter().map(|id| ProfileId::test(*id)).collect()))
    }

    fn only(profiles: Option<ProfileChoice>) -> Selection {
        Selection { settings: false, profiles }
    }

    fn archive(files: &[(&str, &str)]) -> tempfile::TempPath {
        let path = tempfile::NamedTempFile::new().unwrap().into_temp_path();
        let files: Vec<_> = files.iter().map(|(name, text)| ((*name).to_owned(), text.as_bytes().to_vec())).collect();
        std::fs::write(&path, pack(&files).unwrap()).unwrap();
        path
    }

    fn names_in(path: &Path) -> Vec<String> {
        let mut names: Vec<String> = {
            let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
            (0..zip.len()).map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned()).collect()
        };
        names.sort();
        names
    }

    #[test]
    fn an_archive_holds_only_the_chosen_contents() {
        let source = Fixture::with(&[(1, "a", Source::Local, A)]);
        let content = content_name(ProfileId::test(1));
        assert_eq!(names_in(&source.back_up(Contents { settings: true, profiles: false })), [MANIFEST, SETTINGS]);
        assert_eq!(names_in(&source.back_up(Contents { settings: false, profiles: true })), [MANIFEST, INDEX, content.as_str()]);
        let both = source.back_up(ALL);
        assert_eq!(names_in(&both), [MANIFEST, INDEX, content.as_str(), SETTINGS]);

        let empty = Fixture::new();
        let backup = empty.open(&empty.back_up(Contents { settings: false, profiles: true }));
        assert_eq!((backup.contents(), backup.profiles().count()), (Contents { settings: false, profiles: true }, 0));
        assert_eq!((backup.manifest.app_version.as_str(), backup.manifest.core_version.as_deref()), ("0.0.6", Some("1.14.0")));
    }

    #[test]
    fn an_empty_library_gets_everything_back() {
        for choice in [merge(&[1, 2]), Some(ProfileChoice::Replace)] {
            let source = Fixture::with(&[(2, "远程", remote("https://a/sub", 7), "{}"), (1, "本地", Source::Local, A)]);
            source.set(|s| {
                s.selected_profile_id = Some(ProfileId::test(2));
                s.overrides.proxy_port = 2080;
                (s.system_proxy, s.tun, s.auto_run) = (true, true, true);
            });
            let mut target = Fixture::new();
            target.restore(&source.back_up(ALL), Selection { settings: true, profiles: choice });
            assert_eq!(target.library(), source.library());
            let expected = Settings { system_proxy: false, tun: false, ..source.profiles.settings().unwrap() };
            assert!(expected.auto_run);
            assert_eq!(target.profiles.settings().unwrap(), expected);
        }
    }

    #[test]
    fn merging_appends_what_the_library_lacks_and_copies_what_differs() {
        let backup = Fixture::with(&[(1, "A", Source::Local, A), (2, "B", Source::Local, "{}"), (4, "D", Source::Local, "{}")]).back_up(ALL);
        let current = || Fixture::with(&[(1, "A", Source::Local, A), (2, "B", Source::Local, r#"{"log":{}}"#), (3, "C", Source::Local, "{}")]);

        let mut all = current();
        let before = all.library();
        assert_eq!(all.restore(&backup, only(merge(&[1, 2, 4]))), Some(Outcome::Merge { added: 1, copied: 1, skipped: 1 }));
        assert_eq!(all.names(), ["A", "B", "C", "B（恢复）", "D"]);
        let after = all.library();
        assert_eq!(after[..3], before);
        assert_eq!((after[3].3.as_str(), after[4].0), ("{}", ProfileId::test(4)));
        assert!(before.iter().all(|(id, ..)| *id != after[3].0));

        all.restore(&backup, only(merge(&[1, 2, 4])));
        assert_eq!(all.names(), ["A", "B", "C", "B（恢复）", "D", "B（恢复） 2"]);

        let mut one = current();
        assert_eq!(one.restore(&backup, only(merge(&[4]))), Some(Outcome::Merge { added: 1, copied: 0, skipped: 0 }));
        assert_eq!(one.names(), ["A", "B", "C", "D"]);

        let mut replaced = current();
        assert_eq!(replaced.restore(&backup, only(Some(ProfileChoice::Replace))), Some(Outcome::Replace { restored: 3, removed: 1 }));
        assert_eq!(replaced.names(), ["A", "B", "D"]);
        assert_eq!(replaced.profiles.read(ProfileId::test(2)).unwrap(), "{}");
        assert!(!replaced.profiles.content_path(ProfileId::test(3)).exists());
    }

    #[test]
    fn a_renamed_local_profile_is_copied_and_a_shared_name_is_not_a_conflict() {
        let backup = Fixture::with(&[(1, "旧名", Source::Local, "{}"), (2, "同名", Source::Local, "{}")]).back_up(ALL);
        let mut current = Fixture::with(&[(1, "新名", Source::Local, "{}"), (3, "同名", Source::Local, "{}")]);
        current.restore(&backup, only(merge(&[1, 2])));
        assert_eq!(current.names(), ["新名", "同名", "旧名（恢复）", "同名"]);
        assert_eq!(current.library()[3].0, ProfileId::test(2));
    }

    #[test]
    fn a_remote_profile_is_identified_by_its_url_alone() {
        let backup = Fixture::with(&[(1, "订阅", remote("https://a/sub", 1), "{}"), (2, "另一个", remote("https://b/sub", 1), "{}"), (5, "再一个", remote("https://b/sub", 1), "{}")]).back_up(ALL);
        let mut manual = Remote::new("https://a/sub", false, 90, 9_000);
        manual.subscription = None;
        let mut current = Fixture::with(&[(9, "改过名", Source::Remote(manual), r#"{"log":{}}"#), (2, "别的", remote("https://c/sub", 1), "{}")]);
        let before = current.library();
        assert_eq!(current.restore(&backup, only(merge(&[1, 2, 5]))), Some(Outcome::Merge { added: 0, copied: 1, skipped: 2 }));
        let after = current.library();
        assert_eq!(after[..2], before);
        assert_eq!((after.len(), after[2].1.as_str(), &after[2].2), (3, "另一个（恢复）", &remote("https://b/sub", 1)));

        current.restore(&backup, only(Some(ProfileChoice::Replace)));
        assert_eq!(current.names(), ["订阅", "另一个", "再一个"]);
        assert_eq!(current.library()[0].2, remote("https://a/sub", 1));
    }

    #[test]
    fn the_selection_follows_a_profile_to_the_one_that_stands_for_it() {
        let entries = [(1, "订阅", remote("https://a/sub", 1), "{}"), (2, "本地", Source::Local, "{}")];
        let selecting = |id| {
            let source = Fixture::with(&entries);
            source.set(|s| s.selected_profile_id = Some(ProfileId::test(id)));
            source.back_up(ALL)
        };
        let current = || Fixture::with(&[(7, "同一订阅", remote("https://a/sub", 5), "{}"), (2, "本地", Source::Local, r#"{"log":{}}"#)]);
        let selected = |fixture: &Fixture| fixture.profiles.selected_profile_id(&fixture.profiles.settings().unwrap());

        let mut same_url = current();
        same_url.restore(&selecting(1), Selection { settings: true, profiles: merge(&[1, 2]) });
        assert_eq!(selected(&same_url), ProfileId::test(7));

        let mut copied = current();
        copied.restore(&selecting(2), Selection { settings: true, profiles: merge(&[1, 2]) });
        assert_eq!(selected(&copied), copied.library()[2].0);
        assert_eq!(copied.names()[2], "本地（恢复）");

        let mut settings_only = current();
        settings_only.restore(&selecting(1), Selection { settings: true, profiles: None });
        assert_eq!((selected(&settings_only), settings_only.names().len()), (DEFAULT_ID, 2));

        let mut profiles_only = current();
        profiles_only.set(|s| s.overrides.proxy_port = 2080);
        let before = profiles_only.profiles.settings().unwrap();
        profiles_only.restore(&selecting(1), only(merge(&[1, 2])));
        assert_eq!(profiles_only.profiles.settings().unwrap(), before);
    }

    #[test]
    fn malformed_settings_are_not_backed_up_and_can_be_restored_over() {
        let source = Fixture::new();
        source.set(|s| s.overrides.proxy_port = 2080);
        let backup = source.back_up(Contents { settings: true, profiles: false });
        let mut broken = Fixture::new();
        std::fs::write(broken.profiles.settings_path(), "{").unwrap();
        let path = broken.data.path().join("backup.zip");
        assert_eq!(broken.profiles.back_up(&path, ALL, "0", None).unwrap_err().kind(), &ErrorKind::MalformedSettings);
        assert!(!path.exists());
        broken.restore(&backup, Selection { settings: true, profiles: None });
        assert_eq!(broken.profiles.settings().unwrap().overrides.proxy_port, 2080);
    }

    #[test]
    fn settings_backed_up_without_a_dns_query_log_restore_its_defaults() {
        let manifest = r#"{"format_version":1,"created_at":0,"platform":"macos","app_version":"0","core_version":null,"settings":true,"profiles":false}"#;
        let old = archive(&[(MANIFEST, manifest), (SETTINGS, r#"{"overrides":{"proxy_port":2080}}"#)]);
        let mut current = Fixture::new();
        current.set(|s| s.overrides.dns_query_log.enabled = false);
        current.restore(&old, Selection { settings: true, profiles: None });
        let overrides = current.profiles.settings().unwrap().overrides;
        assert_eq!((overrides.proxy_port, overrides.dns_query_log), (2080, Default::default()));

        current.set(|s| (s.overrides.dns_query_log.memory_only, s.overrides.dns_query_log.retention_hours) = (false, 48));
        let saved = current.profiles.settings().unwrap().overrides;
        let backup = current.back_up(Contents { settings: true, profiles: false });
        let mut other = Fixture::new();
        other.restore(&backup, Selection { settings: true, profiles: None });
        assert_eq!(other.profiles.settings().unwrap().overrides.dns_query_log, saved.dns_query_log);
    }

    #[test]
    fn backups_into_a_folder_never_replace_a_file() {
        let source = Fixture::with(&[(1, "a", Source::Local, A)]);
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = std::thread::scope(|scope| {
            let saves: Vec<_> = (0..8).map(|_| scope.spawn(|| source.profiles.back_up_into(dir.path(), ALL, "0", None).unwrap())).collect();
            saves.into_iter().map(|save| save.join().unwrap()).collect()
        });
        let distinct: HashSet<_> = paths.iter().map(|saved| &saved.path).collect();
        assert_eq!((distinct.len(), std::fs::read_dir(dir.path()).unwrap().count()), (8, 8));
        for SavedBackup { path, size_bytes } in &paths {
            assert_eq!(std::fs::metadata(path).unwrap().len(), *size_bytes);
            assert_eq!(source.open(path).contents(), ALL);
        }

        std::fs::write(dir.path().join("taken.zip"), "kept").unwrap();
        assert_eq!(reserve(dir.path(), "taken").unwrap(), dir.path().join("taken 2.zip"));
        assert_eq!(std::fs::read(dir.path().join("taken.zip")).unwrap(), b"kept");
    }

    #[test]
    fn a_failed_backup_into_a_folder_leaves_no_file() {
        let mut source = Fixture::with(&[(1, "a", Source::Local, A)]);
        let dir = tempfile::tempdir().unwrap();
        let back_up = |source: &Fixture| source.profiles.back_up_into(dir.path(), ALL, "0", None).unwrap_err();
        std::fs::remove_file(source.profiles.content_path(ProfileId::test(1))).unwrap();
        assert_eq!(back_up(&source).kind(), &ErrorKind::FileNotFound);
        source.profiles.begin_restore();
        assert_eq!(back_up(&source).kind(), &ErrorKind::Restoring);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(source.profiles.back_up_into(&dir.path().join("absent"), ALL, "0", None).is_err());
    }

    #[test]
    fn a_backup_that_cannot_be_written_keeps_the_file_it_would_replace() {
        let source = Fixture::with(&[(1, "a", Source::Local, "{}")]);
        let path = source.data.path().join("backup.zip");
        std::fs::write(&path, "previous").unwrap();
        std::fs::write(source.profiles.content_path(ProfileId::test(1)), r#"{"inbounds": "secret-value"}"#).unwrap();
        let error = source.profiles.back_up(&path, ALL, "0", None).unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::InvalidProfile);
        assert!(error.text().contains("a: line 1") && !error.text().contains("secret-value"), "{}", error.text());
        assert_eq!(std::fs::read(&path).unwrap(), b"previous");

        let directory = source.data.path().join("directory.zip");
        std::fs::create_dir(&directory).unwrap();
        assert!(source.profiles.back_up(&directory, Contents { settings: true, profiles: false }, "0", None).is_err());
        assert!(directory.is_dir() && !source.data.path().join("directory.zip.tmp").exists());
    }

    #[test]
    fn an_unusable_backup_is_refused() {
        let id = ProfileId::test(1);
        let manifest = r#"{"format_version":1,"created_at":0,"platform":"macos","app_version":"0","core_version":null,"settings":false,"profiles":true}"#;
        let settings = manifest.replace(r#""settings":false,"profiles":true"#, r#""settings":true,"profiles":false"#);
        let entry = format!(r#"{{"id":"{id}","name":"a","source":{{"type":"local"}}}}"#);
        let index = format!(r#"{{"profiles":[{entry}]}}"#);
        let twice = format!(r#"{{"profiles":[{entry},{entry}]}}"#);
        let content = content_name(id);
        let over = " ".repeat(helper_api::MAX_CONFIG_BYTES + 1);
        let fixture = Fixture::new();
        let refused = |files: &[(&str, &str)]| Backup::open(&archive(files), &fixture.profiles).unwrap_err();

        assert_eq!(refused(&[(MANIFEST, r#"{"format_version":2}"#)]).kind(), &ErrorKind::UnsupportedBackup(2));
        for (files, part) in [
            (vec![("other.txt", "")], MANIFEST),
            (vec![(MANIFEST, manifest)], INDEX),
            (vec![(MANIFEST, settings.as_str())], SETTINGS),
            (vec![(MANIFEST, settings.as_str()), (SETTINGS, r#"{"tun":"ghp_secret"}"#)], "settings.json: line 1"),
            (vec![(MANIFEST, manifest), (INDEX, index.as_str())], content.as_str()),
            (vec![(MANIFEST, manifest), (INDEX, twice.as_str()), (content.as_str(), "{}")], "duplicate ID"),
            (vec![(MANIFEST, manifest), (INDEX, r#"{"profiles":[{"id":"../../x","name":"a","source":{"type":"local"}}]}"#)], INDEX),
            (vec![(MANIFEST, manifest), (INDEX, index.as_str()), (content.as_str(), r#"{"inbounds":"ghp_secret"}"#)], "a (profiles/"),
            (vec![(MANIFEST, manifest), (INDEX, index.as_str()), (content.as_str(), over.as_str())], "16 MiB"),
        ] {
            let error = refused(&files);
            assert_eq!(error.kind(), &ErrorKind::InvalidBackup);
            assert!(error.text().contains(part) && !error.text().contains("ghp_secret"), "{part}: {}", error.text());
        }

        let path = Fixture::with(&[(1, "a", Source::Local, A)]).back_up(ALL);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        assert_eq!(Backup::open(&path, &fixture.profiles).unwrap_err().kind(), &ErrorKind::InvalidBackup);
    }

    #[test]
    fn the_built_in_profile_in_a_backup_is_left_out() {
        let backup = Fixture::with(&[(0, DEFAULT, Source::Local, "{}"), (1, "a", Source::Local, "{}")]).back_up(ALL);
        for choice in [merge(&[0, 1]), Some(ProfileChoice::Replace)] {
            let mut current = Fixture::new();
            current.restore(&backup, only(choice));
            assert_eq!(current.names(), ["a"]);
        }
    }

    #[test]
    fn a_failed_write_puts_every_file_back() {
        let source = Fixture::with(&[(1, "A", Source::Local, "{}"), (4, "D", Source::Local, "{}")]);
        source.set(|s| s.overrides.proxy_port = 2080);
        let backup = source.back_up(ALL);
        let selection = Selection { settings: true, profiles: Some(ProfileChoice::Replace) };
        for (blocked, label) in [("profiles/00000000-0000-0000-0000-000000000004.json", "配置 D"), (INDEX, "配置列表"), (SETTINGS, "应用选项")] {
            let mut current = Fixture::with(&[(1, "A", Source::Local, A), (3, "C", Source::Local, "{}")]);
            current.set(|s| s.overrides.proxy_port = 1080);
            let before = current.files();
            std::fs::create_dir(current.data.path().join(blocked).with_extension("json.tmp")).unwrap();
            let opened = current.open(&backup);
            let error = current.profiles.begin_restore().restore(&opened, &selection).unwrap_err();
            assert!(error.text().contains(label), "{}", error.text());
            assert_eq!(current.files(), before, "{blocked}");
        }
    }

    #[test]
    fn nothing_else_is_written_during_a_restore() {
        let mut fixture = Fixture::with(&[(1, "a", Source::Local, "{}"), (2, "b", remote("https://b", 1), "{}")]);
        let before = fixture.files();
        let (a, b) = (ProfileId::test(1), ProfileId::test(2));
        let content = Checked::new(A.into()).unwrap();
        fixture.profiles.begin_restore();
        let profiles = &mut fixture.profiles;
        let refused = [
            profiles.create("c", Source::Local, &content).map(drop),
            profiles.write(a, &content).map(drop),
            profiles.edit(a, &crate::profiles::Edit { name: Some("x".into()), ..Default::default() }, None).map(drop),
            profiles.store_download(b, &content).map(drop),
            profiles.record_download(b, None, 9),
            profiles.duplicate(a).map(drop),
            profiles.remove(a),
            profiles.save_settings(&Settings { tun: true, ..Settings::default() }),
            profiles.reset_settings().map(drop),
        ];
        assert!(refused.iter().all(|result| matches!(result, Err(super::super::Error::Restoring))), "{refused:?}");
        assert_eq!(fixture.files(), before);
        fixture.profiles.abandon_restore();
        fixture.profiles.write(a, &content).unwrap();
    }
}
