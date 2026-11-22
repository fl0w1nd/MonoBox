//! Crash-safe JSON files for durable state (journal, helper settings).
//! A save is write-to-temp, fsync, rename, fsync-directory, so a reader sees the old or the new
//! content, never a torn file. On Windows, where a directory cannot be synced, the rename is
//! write-through (`MOVEFILE_WRITE_THROUGH`) and a clear is not synced.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::service_settings::{JOURNAL_VERSION, Journal, JournalStore, StoreError};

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

    pub fn save(&self, value: &T) -> io::Result<()> {
        let tmp = self.path.with_extension("tmp");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        write_atomic(&self.path, &serde_json::to_vec_pretty(value).map_err(io::Error::other)?, &tmp, &options, |_, error| error)
    }

    pub fn remove(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Ok(()) => sync_dir(&self.path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// Writes and syncs `tmp`, replaces `path`, then syncs its parent directory on Unix.
/// `options` sets the temporary file's creation permissions; `error` receives the failing path.
pub fn write_atomic<E>(path: &Path, bytes: &[u8], tmp: &Path, options: &OpenOptions, error: impl Fn(&Path, io::Error) -> E) -> Result<(), E> {
    let mut file = options.open(tmp).map_err(|e| error(tmp, e))?;
    file.write_all(bytes).map_err(|e| error(tmp, e))?;
    file.sync_all().map_err(|e| error(tmp, e))?;
    drop(file);
    rename(tmp, path).map_err(|e| error(path, e))?;
    sync_dir(path).map_err(|e| error(path.parent().unwrap_or(path), e))
}

#[cfg(unix)]
fn sync_dir(path: &Path) -> io::Result<()> {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => fs::File::open(dir)?.sync_all(),
        _ => Ok(()),
    }
}

#[cfg(windows)]
fn sync_dir(_: &Path) -> io::Result<()> {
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
    fn save(&mut self, journal: &Journal<Spec>) -> Result<(), StoreError> {
        Ok(JsonFile::save(self, journal)?)
    }
    fn clear(&mut self) -> Result<(), StoreError> {
        Ok(JsonFile::remove(self)?)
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
        use crate::service_settings::{Controller, Error, testing::FakeStore};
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
            assert!(matches!(controller.enable(&spec), Err(Error::Journal { .. })));
            assert!(matches!(controller.reconcile(&spec), Err(Error::Journal { .. })));
            assert!(matches!(controller.restore(), Err(Error::Journal { .. })));
            assert!(matches!(controller.release(), Err(Error::Journal { .. })));
            assert!(matches!(controller.uninstall(), Err(Error::Journal { .. })));
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(store.dict("wifi"), settings);
            assert_eq!(store.writes, writes);
        }
    }
}
