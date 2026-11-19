//! The verb under `HKCU\Software\Classes\*\shell`. Its key name differs from the Tailscale
//! client's `Taildrop`, which the current user's classes would otherwise merge with.

use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};

use super::{VERB, command};

const KEY: &str = r"Software\Classes\*\shell\gpui-box.taildrop";

/// The verb's command line, if it is registered.
fn registered() -> io::Result<Option<String>> {
    read(KEY)
}

/// With `on`, registers the verb to start `exe` unless its command does already; without,
/// removes the verb's key with all it holds.
pub fn apply(exe: &Path, on: bool) -> io::Result<()> {
    let changed = if on {
        let current = registered()?.is_some_and(|line| line == command(exe));
        if !current {
            write(KEY, exe)?;
        }
        !current
    } else {
        delete(KEY)?
    };
    if changed {
        notify();
    }
    Ok(())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn check(error: WIN32_ERROR) -> io::Result<()> {
    if error == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(error as i32)) }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle came from RegCreateKeyExW and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn create(path: &str) -> io::Result<Key> {
    let path = wide(path);
    let mut key = null_mut();
    // SAFETY: path is NUL-terminated; the handle is written to `key` and owned by the result.
    check(unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, null(), &mut key, null_mut()) })?;
    Ok(Key(key))
}

/// Sets string value `name` of `key`; `""` is the default value.
fn set(key: &Key, name: &str, value: &str) -> io::Result<()> {
    let (name, value) = (wide(name), wide(value));
    // SAFETY: both buffers are NUL-terminated and `value` holds the given number of bytes.
    check(unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) })
}

fn write(path: &str, exe: &Path) -> io::Result<()> {
    let verb = create(path)?;
    set(&verb, "", VERB)?;
    set(&verb, "Icon", &format!("{},0", exe.display()))?;
    // One process per selected file.
    set(&verb, "MultiSelectModel", "Player")?;
    set(&create(&format!(r"{path}\command"))?, "", &command(exe))
}

fn read(path: &str) -> io::Result<Option<String>> {
    let path = wide(&format!(r"{path}\command"));
    let mut buffer = vec![0u16; 1024];
    loop {
        let mut bytes = (buffer.len() * 2) as u32;
        // SAFETY: path is NUL-terminated; `buffer` holds `bytes` writable bytes.
        let error = unsafe { RegGetValueW(HKEY_CURRENT_USER, path.as_ptr(), null(), RRF_RT_REG_SZ, null_mut(), buffer.as_mut_ptr().cast(), &mut bytes) };
        match error {
            0 => {
                let text = &buffer[..bytes as usize / 2];
                let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
                return String::from_utf16(&text[..end]).map(Some).map_err(io::Error::other);
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            windows_sys::Win32::Foundation::ERROR_MORE_DATA => buffer.resize((bytes as usize).div_ceil(2), 0),
            error => return Err(io::Error::from_raw_os_error(error as i32)),
        }
    }
}

/// Deletes `path` with its subkeys; returns whether it existed.
fn delete(path: &str) -> io::Result<bool> {
    let path = wide(path);
    // SAFETY: path is NUL-terminated.
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(false),
        error => check(error).map(|()| true),
    }
}

fn notify() {
    // SAFETY: SHCNE_ASSOCCHANGED takes no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_read_and_delete_a_verb() {
        let path = format!(r"Software\gpui-box-test-{}\shell\verb", std::process::id());
        let exe = Path::new(r"C:\Apps\gpui box\gpui-box.exe");
        assert_eq!(read(&path).unwrap(), None);
        write(&path, exe).unwrap();
        assert_eq!(read(&path).unwrap().as_deref(), Some(r#""C:\Apps\gpui box\gpui-box.exe" --taildrop-send="%1""#));
        assert!(delete(&path).unwrap());
        assert_eq!(read(&path).unwrap(), None);
        assert!(!delete(&path).unwrap());
        // A key left without its command is removed too.
        drop(create(&path).unwrap());
        assert_eq!(read(&path).unwrap(), None);
        assert!(delete(&path).unwrap());
        assert!(delete(&format!(r"Software\gpui-box-test-{}", std::process::id())).unwrap());
    }
}
