use std::io;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, WIN32_ERROR};
use windows_sys::Win32::System::Registry::*;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn check(error: WIN32_ERROR) -> io::Result<()> {
    if error == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(error as i32)) }
}

pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle came from RegCreateKeyExW and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// Opens or creates `path` under `HKEY_CURRENT_USER` for writing.
pub fn create(path: &str) -> io::Result<Key> {
    let path = wide(path);
    let mut key = null_mut();
    // SAFETY: path is NUL-terminated; the handle is written to `key` and owned by the result.
    check(unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, null(), &mut key, null_mut()) })?;
    Ok(Key(key))
}

/// An empty `name` is the key's default value.
pub fn set_string(key: &Key, name: &str, value: &str) -> io::Result<()> {
    let (name, value) = (wide(name), wide(value));
    // SAFETY: both buffers are NUL-terminated and `value` holds the given number of bytes.
    check(unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) })
}

/// `None` when the key or the value does not exist.
fn read(root: HKEY, path: &str, name: &str, flags: REG_ROUTINE_FLAGS) -> io::Result<Option<Vec<u8>>> {
    let (path, name) = (wide(path), wide(name));
    let mut buffer = vec![0u8; 512];
    loop {
        let mut bytes = buffer.len() as u32;
        // SAFETY: path and name are NUL-terminated; `buffer` holds `bytes` writable bytes.
        let error = unsafe { RegGetValueW(root, path.as_ptr(), name.as_ptr(), flags, null_mut(), buffer.as_mut_ptr().cast(), &mut bytes) };
        match error {
            0 => {
                buffer.truncate(bytes as usize);
                return Ok(Some(buffer));
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA => buffer.resize(bytes as usize, 0),
            error => return Err(io::Error::from_raw_os_error(error as i32)),
        }
    }
}

/// An empty `name` is the key's default value.
pub fn read_string(path: &str, name: &str) -> io::Result<Option<String>> {
    string(read(HKEY_CURRENT_USER, path, name, RRF_RT_REG_SZ)?)
}

/// Reads `HKEY_LOCAL_MACHINE` in its 64-bit view, where 64-bit installers write.
pub fn read_machine_string(path: &str, name: &str) -> io::Result<Option<String>> {
    string(read(HKEY_LOCAL_MACHINE, path, name, RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY)?)
}

fn string(bytes: Option<Vec<u8>>) -> io::Result<Option<String>> {
    let Some(bytes) = bytes else { return Ok(None) };
    let text: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    String::from_utf16(&text[..end]).map(Some).map_err(io::Error::other)
}

pub fn read_binary(path: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
    read(HKEY_CURRENT_USER, path, name, RRF_RT_REG_BINARY)
}

/// Returns whether the value existed.
pub fn delete_value(path: &str, name: &str) -> io::Result<bool> {
    let (path, name) = (wide(path), wide(name));
    // SAFETY: path and name are NUL-terminated.
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(false),
        error => check(error).map(|()| true),
    }
}

/// Returns whether the key existed.
pub fn delete_tree(path: &str) -> io::Result<bool> {
    let path = wide(path);
    // SAFETY: path is NUL-terminated.
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(false),
        error => check(error).map(|()| true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip_and_delete() {
        let root = format!(r"Software\gpui-box-test-registry-{}", std::process::id());
        let path = format!(r"{root}\key");
        assert_eq!(read_string(&path, "").unwrap(), None);
        assert_eq!(read_binary(&path, "bin").unwrap(), None);
        assert!(!delete_value(&path, "text").unwrap());
        let key = create(&path).unwrap();
        set_string(&key, "", "default").unwrap();
        let long = "x".repeat(600);
        set_string(&key, "text", &long).unwrap();
        drop(key);
        assert_eq!(read_string(&path, "").unwrap().as_deref(), Some("default"));
        assert_eq!(read_string(&path, "text").unwrap(), Some(long));
        assert!(read_binary(&path, "text").is_err(), "a string value is not read as binary");
        assert!(delete_value(&path, "text").unwrap());
        assert_eq!(read_string(&path, "text").unwrap(), None);
        assert!(!delete_value(&path, "text").unwrap());
        assert!(delete_tree(&root).unwrap());
        assert!(!delete_tree(&root).unwrap());
    }
}
