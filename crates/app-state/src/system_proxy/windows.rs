//! WinINet's per-user LAN and RAS connection settings.

use std::io;
use std::mem::size_of;
use std::ptr::{null, null_mut};

use lifecycle::service_settings::{Dict, NetworkService, SettingsStore, StoreError};
use lifecycle::wininet::{AUTOCONFIG_URL, BYPASS, FLAGS, SERVER};
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::NetworkManagement::Rras::{ERROR_BUFFER_TOO_SMALL, RASENTRYNAMEW, RasEnumEntriesW};
use windows_sys::Win32::Networking::WinInet::*;

pub(super) struct WinInetStore;

impl SettingsStore for WinInetStore {
    fn services(&self) -> Result<Vec<NetworkService>, StoreError> {
        let mut services = vec![NetworkService { id: String::new(), name: "局域网".into() }];
        let mut entries = vec![RASENTRYNAMEW { dwSize: size_of::<RASENTRYNAMEW>() as u32, ..Default::default() }];
        loop {
            let mut bytes = (entries.len() * size_of::<RASENTRYNAMEW>()) as u32;
            let mut count = 0;
            // SAFETY: entries is an aligned, initialized buffer of `bytes` bytes; output pointers
            // are valid, and NULL selects the current user's default phone books.
            let error = unsafe { RasEnumEntriesW(null(), null(), entries.as_mut_ptr(), &mut bytes, &mut count) };
            if error == ERROR_BUFFER_TOO_SMALL {
                entries.resize((bytes as usize).div_ceil(size_of::<RASENTRYNAMEW>()), RASENTRYNAMEW::default());
                continue;
            }
            if error != 0 {
                return Err(format!("RasEnumEntriesW failed: {}", io::Error::from_raw_os_error(error as i32)).into());
            }
            for entry in entries.iter().take(count as usize) {
                let end = entry.szEntryName.iter().position(|c| *c == 0).unwrap_or(entry.szEntryName.len());
                let name = String::from_utf16(&entry.szEntryName[..end])?;
                if !services.iter().any(|service| service.id == name) {
                    services.push(NetworkService { id: name.clone(), name });
                }
            }
            return Ok(services);
        }
    }

    fn read(&self, _: &str, id: &str) -> Result<Option<Dict>, StoreError> {
        if !id.is_empty() && !self.services()?.iter().any(|service| service.id == id) {
            return Ok(None);
        }
        query(id, INTERNET_PER_CONN_FLAGS_UI).or_else(|_| query(id, INTERNET_PER_CONN_FLAGS)).map(Some)
    }

    fn write(&mut self, _: &str, changes: &[(String, Dict)]) -> Result<(), StoreError> {
        for (id, dict) in changes {
            let mut connection = wide(id)?;
            let mut server = wide(dict.get(SERVER).and_then(|v| v.as_str()).ok_or("invalid proxy server value")?)?;
            let mut bypass = wide(dict.get(BYPASS).and_then(|v| v.as_str()).ok_or("invalid proxy bypass value")?)?;
            let flags = dict.get(FLAGS).and_then(|v| v.as_u64()).and_then(|v| u32::try_from(v).ok()).ok_or("invalid proxy flags value")?;
            let mut options = [
                INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN_FLAGS, Value: INTERNET_PER_CONN_OPTIONW_0 { dwValue: flags } },
                INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN_PROXY_SERVER, Value: INTERNET_PER_CONN_OPTIONW_0 { pszValue: server.as_mut_ptr() } },
                INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN_PROXY_BYPASS, Value: INTERNET_PER_CONN_OPTIONW_0 { pszValue: bypass.as_mut_ptr() } },
            ];
            let mut list = option_list(id, &mut connection, &mut options);
            // SAFETY: list, options, and their NUL-terminated string buffers outlive the call.
            if unsafe { InternetSetOptionW(null_mut(), INTERNET_OPTION_PER_CONNECTION_OPTION, (&mut list as *mut INTERNET_PER_CONN_OPTION_LISTW).cast(), size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32) } == 0 {
                return Err(wininet_error("InternetSetOptionW"));
            }
        }
        for option in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
            // SAFETY: these notification options take no buffer and apply to the current user.
            if unsafe { InternetSetOptionW(null_mut(), option, null(), 0) } == 0 {
                return Err(wininet_error("InternetSetOptionW"));
            }
        }
        Ok(())
    }
}

fn wide(value: &str) -> Result<Vec<u16>, StoreError> {
    if value.contains('\0') {
        return Err("proxy setting contains a NUL character".into());
    }
    Ok(value.encode_utf16().chain([0]).collect())
}

fn option_list(id: &str, connection: &mut [u16], options: &mut [INTERNET_PER_CONN_OPTIONW]) -> INTERNET_PER_CONN_OPTION_LISTW {
    INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
        pszConnection: if id.is_empty() { null_mut() } else { connection.as_mut_ptr() },
        dwOptionCount: options.len() as u32,
        pOptions: options.as_mut_ptr(),
        ..Default::default()
    }
}

struct QueryOptions([INTERNET_PER_CONN_OPTIONW; 4]);

impl Drop for QueryOptions {
    fn drop(&mut self) {
        for option in &self.0[1..] {
            // SAFETY: these three options contain only NULL or strings allocated by WinINet.
            // GlobalFree accepts NULL; every returned allocation is freed once, including errors.
            unsafe { GlobalFree(option.Value.pszValue.cast()) };
        }
    }
}

fn query(id: &str, flags_option: u32) -> Result<Dict, StoreError> {
    let mut connection = wide(id)?;
    let mut options = QueryOptions([flags_option, INTERNET_PER_CONN_PROXY_SERVER, INTERNET_PER_CONN_PROXY_BYPASS, INTERNET_PER_CONN_AUTOCONFIG_URL].map(|option| INTERNET_PER_CONN_OPTIONW { dwOption: option, ..Default::default() }));
    let mut list = option_list(id, &mut connection, &mut options.0);
    let mut size = size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32;
    // SAFETY: list and options are initialized and writable, and connection outlives the call.
    if unsafe { InternetQueryOptionW(null_mut(), INTERNET_OPTION_PER_CONNECTION_OPTION, (&mut list as *mut INTERNET_PER_CONN_OPTION_LISTW).cast(), &mut size) } == 0 {
        return Err(wininet_error("InternetQueryOptionW"));
    }
    let mut dict = Dict::new();
    // SAFETY: the first option was requested as a DWORD flag value.
    dict.insert(FLAGS.into(), unsafe { options.0[0].Value.dwValue }.into());
    for (key, option) in [SERVER, BYPASS, AUTOCONFIG_URL].into_iter().zip(&options.0[1..]) {
        // SAFETY: WinINet returned either NULL or a NUL-terminated UTF-16 string for this option;
        // QueryOptions owns its allocation until after the copy.
        let value = unsafe {
            let ptr = option.Value.pszValue;
            if ptr.is_null() {
                String::new()
            } else {
                let mut len = 0;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                String::from_utf16(std::slice::from_raw_parts(ptr, len))?
            }
        };
        dict.insert(key.into(), value.into());
    }
    Ok(dict)
}

fn wininet_error(function: &str) -> StoreError {
    format!("{function} failed: {}", io::Error::last_os_error()).into()
}

#[cfg(test)]
mod tests {
    use lifecycle::service_settings::{Controller, Setting};
    use lifecycle::state_file::JsonFile;
    use lifecycle::wininet::{ProxySpec, WinInet};

    use super::*;

    struct Restore {
        originals: Vec<(String, Dict)>,
        armed: bool,
    }

    impl Drop for Restore {
        fn drop(&mut self) {
            if !self.armed {
                return;
            }
            WinInetStore.write(WinInet::ENTITY, &self.originals).expect("restore original WinINet settings");
            for (id, original) in &self.originals {
                assert_eq!(WinInetStore.read(WinInet::ENTITY, id).unwrap().as_ref(), Some(original));
            }
        }
    }

    #[test]
    #[ignore = "writes the current user's WinINet settings and restores them"]
    fn wininet_round_trip() {
        let originals = WinInetStore.services().unwrap().into_iter().map(|service| {
            let original = WinInetStore.read(WinInet::ENTITY, &service.id).unwrap().unwrap();
            (service.id, original)
        }).collect();
        let mut restore = Restore { originals, armed: true };
        let dir = tempfile::tempdir().unwrap();
        let mut controller = Controller::<WinInet, _, _>::new(WinInetStore, JsonFile::new(dir.path().join("proxy-journal.json")));
        controller.enable(&ProxySpec { port: 17890 }).unwrap();
        for (id, original) in &restore.originals {
            assert_eq!(WinInetStore.read(WinInet::ENTITY, id).unwrap().unwrap(), WinInet::apply(original, &ProxySpec { port: 17890 }));
        }
        assert!(controller.restore().unwrap().conflicts.is_empty());
        for (id, original) in &restore.originals {
            assert_eq!(WinInetStore.read(WinInet::ENTITY, id).unwrap().as_ref(), Some(original));
        }
        restore.armed = false;
    }
}
