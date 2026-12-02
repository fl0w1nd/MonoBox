//! Crash-safe JSON files for durable state (journal, helper settings).
//! A save is write-to-temp, fsync, rename, fsync-directory, so a reader sees the old or the new
//! content, never a torn file. On Windows, where a directory cannot be synced, the rename is
//! write-through (`MOVEFILE_WRITE_THROUGH`) and a clear is not synced.
//! A failure says which one readers see: [`SaveError::Unchanged`] before the rename,
//! [`SaveError::Unsynced`] after it.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::service_settings::{JOURNAL_VERSION, Journal, JournalStore, StoreError};

/// A save or removal that failed, by what readers see after it.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// The file as it was. `path` is the file that failed.
    #[error("{}: {error}", path.display())]
    Unchanged { path: PathBuf, error: io::Error },
    /// The new content, or no file after a removal; syncing `path`, its directory, failed, so a
    /// crash may bring back the old.
    #[error("{} not synced: {error}", path.display())]
    Unsynced { path: PathBuf, error: io::Error },
}

impl SaveError {
    pub fn into_io(self) -> io::Error {
        let kind = match &self {
            Self::Unchanged { error, .. } | Self::Unsynced { error, .. } => error.kind(),
        };
        io::Error::new(kind, self)
    }
}

pub struct JsonFile<T> {
    path: PathBuf,
    _type: PhantomData<T>,
}

impl<T: Serialize + DeserializeOwned> JsonFile<T> {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), _type: PhantomData }
    }

    pub fn load(&self) -> io::Result<Option<T>> {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, value: &T) -> Result<(), SaveError> {
        let tmp = self.path.with_extension("tmp");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let bytes = serde_json::to_vec_pretty(value).map_err(|e| SaveError::Unchanged { path: self.path.clone(), error: io::Error::other(e) })?;
        write_atomic(&self.path, &bytes, &tmp, &options)
    }

    pub fn remove(&self) -> Result<(), SaveError> {
        match fs::remove_file(&self.path) {
            Ok(()) => sync_dir(&self.path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(SaveError::Unchanged { path: self.path.clone(), error }),
        }
    }
}

/// Writes and syncs `tmp`, replaces `path`, then syncs its parent directory on Unix.
/// `options` sets the temporary file's creation permissions.
pub fn write_atomic(path: &Path, bytes: &[u8], tmp: &Path, options: &OpenOptions) -> Result<(), SaveError> {
    fn unchanged(at: &Path) -> impl FnOnce(io::Error) -> SaveError + '_ {
        move |error| SaveError::Unchanged { path: at.to_owned(), error }
    }
    let mut file = options.open(tmp).map_err(unchanged(tmp))?;
    file.write_all(bytes).map_err(unchanged(tmp))?;
    file.sync_all().map_err(unchanged(tmp))?;
    drop(file);
    rename(tmp, path).map_err(unchanged(path))?;
    sync_dir(path)
}

/// Syncs the directory holding `path`, after it was replaced or removed.
#[cfg(unix)]
fn sync_dir(path: &Path) -> Result<(), SaveError> {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => {
            fs::File::open(dir).and_then(|dir| dir.sync_all()).map_err(|error| SaveError::Unsynced { path: dir.to_owned(), error })
        }
        _ => Ok(()),
    }
}

#[cfg(windows)]
fn sync_dir(_: &Path) -> Result<(), SaveError> {
    Ok(())
}

#[cfg(unix)]
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Replaces `to`, returning once the rename is on disk.
#[cfg(windows)]
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both are NUL-terminated UTF-16 strings that outlive the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl<Spec: Serialize + DeserializeOwned> JournalStore<Spec> for JsonFile<Journal<Spec>> {
    fn load(&self) -> Result<Option<Journal<Spec>>, StoreError> {
        let journal: Option<Journal<Spec>> = JsonFile::load(self)?;
        if let Some(journal) = &journal
            && journal.version != JOURNAL_VERSION
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unsupported journal version {}", journal.version)).into());
        }
        Ok(journal)
    }
    /// Both failures are errors: a journal must be on disk before the settings it covers change.
    fn save(&mut self, journal: &Journal<Spec>) -> Result<(), StoreError> {
        Ok(JsonFile::save(self, journal)?)
    }
    /// A removal that is not synced is done: a journal a crash brings back is restored again, to
    /// the originals already in place.
    fn clear(&mut self) -> Result<(), StoreError> {
        match JsonFile::remove(self) {
            Err(error @ SaveError::Unsynced { .. }) => {
                tracing::warn!(%error, "journal removed");
                Ok(())
            }
            result => Ok(result?),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_load_remove() {
        let dir = tempfile::tempdir().unwrap();
        let file = JsonFile::<Vec<u32>>::new(dir.path().join("state.json"));
        assert_eq!(file.load().unwrap(), None);
        file.save(&vec![1, 2]).unwrap();
        file.save(&vec![3]).unwrap();
        assert_eq!(file.load().unwrap(), Some(vec![3]));
        assert!(!dir.path().join("state.tmp").exists());
        file.remove().unwrap();
        file.remove().unwrap();
        assert_eq!(file.load().unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = JsonFile::<u8>::new(dir.path().join("journal.json"));
        file.save(&1).unwrap();
        assert_eq!(fs::metadata(&file.path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    /// Makes `dir` writable but not readable until dropped, so a rename in it succeeds and syncing
    /// it fails; `None` where that does not hold (root).
    #[cfg(unix)]
    struct Unreadable(PathBuf);

    #[cfg(unix)]
    impl Unreadable {
        fn dir(dir: &Path) -> Option<Self> {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o300)).unwrap();
            let guard = Self(dir.to_owned());
            fs::File::open(dir).is_err().then_some(guard)
        }
    }

    #[cfg(unix)]
    impl Drop for Unreadable {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failure_says_whether_readers_see_the_new_content() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = JsonFile::<u8>::new(dir.path().join("state.json"));
        file.save(&1).unwrap();

        // Not writable: the temporary file cannot be made.
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let unchanged = file.save(&2);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(unchanged, Err(SaveError::Unchanged { .. })), "{unchanged:?}");
        assert_eq!(file.load().unwrap(), Some(1));

        let Some(guard) = Unreadable::dir(dir.path()) else { return };
        assert!(matches!(file.save(&3), Err(SaveError::Unsynced { .. })));
        assert_eq!(file.load().unwrap(), Some(3));
        assert!(matches!(file.remove(), Err(SaveError::Unsynced { .. })));
        assert_eq!(file.load().unwrap(), None);
        drop(guard);
    }

    #[cfg(unix)]
    #[test]
    fn a_journal_not_synced_blocks_the_write_and_one_removed_is_gone() {
        use crate::proxy::{Proxies, ProxySpec};
        use crate::service_settings::{Controller, EnableError, Error, testing::FakeStore};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        let mut store = FakeStore::with(&[("wifi", "Wi-Fi", json!({}))]);
        let spec = ProxySpec::mixed(2080);
        let Some(guard) = Unreadable::dir(dir.path()) else { return };
        assert!(matches!(Controller::<Proxies, _, _>::new(&mut store, JsonFile::new(&path)).enable(&spec), Err(EnableError { error: Error::Journal { .. }, rollback: Some(Ok(_)) })));
        // The failed enable restored: nothing was written, and its removal of the journal counts.
        assert_eq!((store.writes, store.dict("wifi")), (0, json!({})));
        assert!(!path.exists());

        // A restore journals the originals before writing them: not synced, nothing is written.
        drop(guard);
        Controller::<Proxies, _, _>::new(&mut store, JsonFile::new(&path)).enable(&spec).unwrap();
        let taken = store.dict("wifi");
        let guard = Unreadable::dir(dir.path()).unwrap();
        assert!(matches!(Controller::<Proxies, _, _>::new(&mut store, JsonFile::new(&path)).restore(), Err(Error::Journal { .. })));
        assert_eq!(store.dict("wifi"), taken);
        drop(guard);
        Controller::<Proxies, _, _>::new(&mut store, JsonFile::new(&path)).restore().unwrap();
        assert_eq!(store.dict("wifi"), json!({}));
        assert!(!path.exists());

        // Back at the originals already, a restore only removes the journal; not synced, it is done.
        Controller::<Proxies, _, _>::new(&mut store, JsonFile::new(&path)).enable(&spec).unwrap();
        store.services.get_mut("wifi").unwrap().1.clear();
        let guard = Unreadable::dir(dir.path()).unwrap();
        Controller::<Proxies, _, _>::new(&mut store, JsonFile::new(&path)).restore().unwrap();
        drop(guard);
        assert!(!path.exists());
    }

    #[test]
    fn corrupt_file_is_an_error_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        fs::write(&path, b"{not json").unwrap();
        assert!(JsonFile::<Journal<crate::proxy::ProxySpec>>::new(path).load().is_err());
    }

    #[test]
    fn unsupported_journal_version_is_retained_and_blocks_settings_changes() {
        use crate::proxy::{Proxies, ProxySpec};
        use crate::service_settings::{Controller, EnableError, Error, testing::FakeStore};
        use serde_json::json;

        for version in [0, JOURNAL_VERSION + 1] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("journal.json");
            let file = JsonFile::new(&path);
            let mut store = FakeStore::with(&[("wifi", "Wi-Fi", json!({}))]);
            let spec = ProxySpec::mixed(2080);
            Controller::<Proxies, _, _>::new(&mut store, JsonFile::new(&path)).enable(&spec).unwrap();
            let mut journal: Journal<ProxySpec> = JsonFile::load(&file).unwrap().unwrap();
            journal.version = version;
            file.save(&journal).unwrap();
            let bytes = fs::read(&path).unwrap();
            let settings = store.dict("wifi");
            let writes = store.writes;
            let mut controller = Controller::<Proxies, _, _>::new(&mut store, file);
            assert!(controller.owning());
            assert!(matches!(controller.enable(&spec), Err(EnableError { error: Error::Journal { .. }, rollback: None })));
            assert!(matches!(controller.reconcile(&spec), Err(Error::Journal { .. })));
            assert!(matches!(controller.restore(), Err(Error::Journal { .. })));
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(store.dict("wifi"), settings);
            assert_eq!(store.writes, writes);
        }
    }
}
