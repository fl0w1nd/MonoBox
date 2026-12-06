use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

pub fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_default()
}

pub fn data_dir() -> PathBuf {
    if let Some(path) = non_empty_env("MONOBOX_DATA_DIR") {
        return path;
    }
    #[cfg(windows)]
    return known("APPDATA", r"AppData\Roaming").join("monobox");
    #[cfg(not(windows))]
    return home().join("Library/Application Support/monobox");
}

pub fn log_dir() -> PathBuf {
    if let Some(path) = non_empty_env("MONOBOX_LOG_DIR") {
        return path;
    }
    #[cfg(windows)]
    return known("LOCALAPPDATA", r"AppData\Local").join(r"monobox\logs");
    #[cfg(not(windows))]
    return home().join("Library/Logs/monobox");
}

/// `MONOBOX_SANDBOX`: settings the GUI itself writes to the system (system proxy, login item,
/// Explorer verb) are kept in memory or skipped.
pub fn sandboxed() -> bool {
    std::env::var_os("MONOBOX_SANDBOX").is_some_and(|v| !v.is_empty() && v != "0")
}

fn non_empty_env(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|value| !value.is_empty()).map(PathBuf::from)
}

#[cfg(windows)]
fn known(var: &str, under_home: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| home().join(under_home))
}

/// Where updates are downloaded before installing. Not the temporary folder: macOS removes files
/// there after a few days, while a downloaded update may wait longer.
pub fn update_dir() -> PathBuf {
    #[cfg(windows)]
    return known("LOCALAPPDATA", r"AppData\Local").join(r"monobox\update");
    #[cfg(not(windows))]
    return home().join("Library/Caches/monobox/update");
}

pub fn downloads() -> PathBuf {
    let downloads = home().join("Downloads");
    if downloads.is_dir() { downloads } else { home() }
}

/// A new, empty folder for a received file opened with its app: under
/// `<temp>/monobox-taildrop`, which the first call of each run clears.
pub fn create_taildrop_temp_dir() -> std::io::Result<PathBuf> {
    static CLEARED: std::sync::Once = std::sync::Once::new();
    let root = std::env::temp_dir().join("monobox-taildrop");
    CLEARED.call_once(|| {
        let _ = std::fs::remove_dir_all(&root);
    });
    fresh_dir(&root, "")
}

/// A new, empty folder `<prefix><random hex>` in `root`.
pub(crate) fn fresh_dir(root: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    loop {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
        let dir = root.join(format!("{prefix}{}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

pub fn display_path(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if cfg!(not(windows)) && !home().as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

pub fn open(dir: &Path) -> std::io::Result<Child> {
    #[cfg(windows)]
    return Command::new("explorer.exe").arg(dir).spawn();
    #[cfg(not(windows))]
    return Command::new("/usr/bin/open").arg(dir).spawn();
}

pub fn reveal(file: &Path) -> std::io::Result<Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut arg = std::ffi::OsString::from("/select,\"");
        arg.push(file);
        arg.push("\"");
        Command::new("explorer.exe").raw_arg(arg).spawn()
    }
    #[cfg(not(windows))]
    {
        Command::new("/usr/bin/open").arg("-R").arg(file).spawn()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceAddress {
    pub name: String,
    pub ip: Ipv4Addr,
}

pub fn interface_addresses() -> Vec<InterfaceAddress> {
    let interfaces = match if_addrs::get_if_addrs() {
        Ok(interfaces) => interfaces,
        Err(error) => {
            tracing::warn!(%error, "listing the interface addresses");
            return Vec::new();
        }
    };
    let names = display_names();
    interfaces
        .into_iter()
        .filter(|interface| interface.is_oper_up())
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => {
                let name = names.get(&interface.name).cloned().unwrap_or(interface.name);
                Some(InterfaceAddress { name, ip })
            }
            _ => None,
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn display_names() -> std::collections::HashMap<String, String> {
    system_configuration::network_configuration::get_interfaces()
        .iter()
        .filter_map(|interface| Some((interface.bsd_name()?.to_string(), interface.display_name()?.to_string())))
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn display_names() -> std::collections::HashMap<String, String> {
    std::collections::HashMap::new()
}

pub fn lan_addresses(addresses: &[InterfaceAddress], tunnel: &[String]) -> Vec<InterfaceAddress> {
    let own = |ip: Ipv4Addr| tunnel.iter().any(|prefix| prefix.split_once('/').is_some_and(|(address, _)| address.parse() == Ok(ip)));
    addresses.iter().filter(|address| !own(address.ip)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_open_gets_a_folder_of_its_own() {
        let root = tempfile::tempdir().unwrap();
        let first = fresh_dir(root.path(), "").unwrap();
        std::fs::write(first.join("report.txt"), "edited").unwrap();
        let second = fresh_dir(root.path(), "").unwrap();
        assert_ne!(first, second);
        assert!(std::fs::read_dir(&second).unwrap().next().is_none());
        assert_eq!(std::fs::read_to_string(first.join("report.txt")).unwrap(), "edited");
    }

    #[test]
    fn interface_addresses_leave_out_loopback_and_link_local() {
        assert!(interface_addresses().iter().all(|a| !a.ip.is_loopback() && !a.ip.is_link_local() && !a.name.is_empty()));
    }

    #[test]
    fn lan_addresses_are_all_but_the_tunnels_own() {
        let address = |name: &str, ip: &str| InterfaceAddress { name: name.into(), ip: ip.parse().unwrap() };
        let wifi = address("Wi-Fi", "10.1.2.3");
        let vm = address("vnic0", "10.211.55.2");
        let tun = address("utun4", "10.200.0.1");
        let tunnel = ["10.200.0.1/8".to_owned(), "fdfe:dcba:9876::1/126".to_owned()];
        // Inside the tunnel's prefix, yet another interface's.
        assert_eq!(lan_addresses(&[wifi.clone(), tun.clone(), vm.clone()], &tunnel), [wifi.clone(), vm.clone()]);
        assert_eq!(lan_addresses(&[wifi.clone(), tun.clone()], &[]), [wifi, tun]);
    }

    #[test]
    fn display_path_abbreviates_the_home_directory_on_macos() {
        let path = home().join("Library/Logs/monobox");
        if cfg!(windows) {
            assert_eq!(display_path(&path), path.display().to_string());
        } else {
            assert_eq!(display_path(&path), "~/Library/Logs/monobox");
        }
        assert_eq!(display_path(Path::new("/Library/Logs/monobox")), "/Library/Logs/monobox");
    }
}
