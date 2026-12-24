use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;


#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("{}: {error}", path.display())]
    Unchanged { path: PathBuf, error: io::Error },
    // A crash can undo the rename or removal until the parent directory is synced.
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

pub fn write_atomic(path: &Path, bytes: &[u8], tmp: &Path, options: &OpenOptions) -> Result<(), SaveError> {
    replace(path, bytes, tmp, options)?;
    sync_dir(path)
}

pub fn replace(path: &Path, bytes: &[u8], tmp: &Path, options: &OpenOptions) -> Result<(), SaveError> {
    fn unchanged(at: &Path) -> impl FnOnce(io::Error) -> SaveError + '_ {
        move |error| SaveError::Unchanged { path: at.to_owned(), error }
    }
    let mut file = options.open(tmp).map_err(unchanged(tmp))?;
    file.write_all(bytes).map_err(unchanged(tmp))?;
    file.sync_all().map_err(unchanged(tmp))?;
    drop(file);
    rename(tmp, path).map_err(unchanged(path))
}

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
    // Win32 does not document support for flushing directory handles with FlushFileBuffers.
    Ok(())
}

#[cfg(unix)]
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

#[cfg(windows)]
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (from, to) = (wide(from), wide(to));
    // Antivirus and indexing services briefly hold files they scan, failing the replace with access denied or a sharing violation.
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        // SAFETY: both are NUL-terminated UTF-16 strings that outlive the call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        let held = matches!(error.raw_os_error(), Some(code) if code == ERROR_ACCESS_DENIED as i32 || code == ERROR_SHARING_VIOLATION as i32);
        if !held || Instant::now() >= deadline {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(50));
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
        let file = JsonFile::<u8>::new(dir.path().join("file.json"));
        file.save(&1).unwrap();
        assert_eq!(fs::metadata(&file.path).unwrap().permissions().mode() & 0o777, 0o600);
    }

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

    #[cfg(windows)]
    #[test]
    fn a_replace_waits_for_a_brief_hold_on_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let (target, tmp) = (dir.path().join("state.json"), dir.path().join("state.json.tmp"));
        fs::write(&target, "1").unwrap();
        fs::write(&tmp, "2").unwrap();
        let held = std::os::windows::fs::OpenOptionsExt::share_mode(OpenOptions::new().read(true), 0).open(&target).unwrap();
        let start = std::time::Instant::now();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(held);
        });
        rename(&tmp, &target).unwrap();
        assert!(start.elapsed() >= std::time::Duration::from_millis(150));
        release.join().unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "2");
        assert!(!tmp.exists());
    }

    #[test]
    fn corrupt_file_is_an_error_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.json");
        fs::write(&path, b"{not json").unwrap();
        assert!(JsonFile::<u16>::new(path).load().is_err());
    }
}
