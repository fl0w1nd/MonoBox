//! User directories, paths shown in the file manager, and the interface addresses.

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

/// The user's home directory.
pub fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_default()
}

/// Profiles and settings: `~/Library/Application Support/gpui-box`, `%APPDATA%\gpui-box` on
/// Windows. `GPUI_BOX_DATA_DIR` overrides the directory.
pub fn data_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("GPUI_BOX_DATA_DIR") {
        return path.into();
    }
    #[cfg(windows)]
    return known("APPDATA", r"AppData\Roaming").join("gpui-box");
    #[cfg(not(windows))]
    return home().join("Library/Application Support/gpui-box");
}

/// The GUI's logs: `~/Library/Logs/gpui-box`, `%LOCALAPPDATA%\gpui-box\Logs` on Windows.
pub fn log_dir() -> PathBuf {
    #[cfg(windows)]
    return known("LOCALAPPDATA", r"AppData\Local").join(r"gpui-box\Logs");
    #[cfg(not(windows))]
    return home().join("Library/Logs/gpui-box");
}

#[cfg(windows)]
fn known(var: &str, under_home: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| home().join(under_home))
}

/// `~/Downloads`, or the home directory without one.
pub fn downloads() -> PathBuf {
    let downloads = home().join("Downloads");
    if downloads.is_dir() { downloads } else { home() }
}

/// A new, empty folder for a received file opened with its app: under
/// `<temp>/gpui-box-taildrop`, which the first call of each run clears.
pub fn create_taildrop_temp_dir() -> std::io::Result<PathBuf> {
    static CLEARED: std::sync::Once = std::sync::Once::new();
    let root = std::env::temp_dir().join("gpui-box-taildrop");
    CLEARED.call_once(|| {
        let _ = std::fs::remove_dir_all(&root);
    });
    fresh_dir(&root)
}

/// A folder under `root` that did not exist before.
fn fresh_dir(root: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    loop {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
        let dir = root.join(bytes.iter().map(|b| format!("{b:02x}")).collect::<String>());
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

/// `path` as shown in the UI: under the home directory as `~/…` on macOS, in full on Windows.
pub fn display_path(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if cfg!(not(windows)) && !home().as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// Opens a directory in Finder or Explorer. The child exits once the file manager has the request.
pub fn open(dir: &Path) -> std::io::Result<Child> {
    #[cfg(windows)]
    return Command::new("explorer.exe").arg(dir).spawn();
    #[cfg(not(windows))]
    return Command::new("/usr/bin/open").arg(dir).spawn();
}

/// Shows a file selected in its directory in Finder or Explorer.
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

/// An IPv4 address of an interface, with the interface's name as the system shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceAddress {
    /// The network service's name on macOS ("Wi-Fi"), else the BSD name ("vnic0"); the adapter's
    /// friendly name on Windows.
    pub name: String,
    pub ip: Ipv4Addr,
}

/// The IPv4 addresses of the interfaces that are up, other than loopback and link-local ones, in
/// the system's order; none when they cannot be listed.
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

/// The network services' interface names by BSD name.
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

/// The `addresses` other devices can reach this computer at: all but the running tun inbound's
/// own, `tunnel` being its prefixes.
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
        let first = fresh_dir(root.path()).unwrap();
        std::fs::write(first.join("report.txt"), "edited").unwrap();
        let second = fresh_dir(root.path()).unwrap();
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
        let path = home().join("Library/Logs/gpui-box");
        if cfg!(windows) {
            assert_eq!(display_path(&path), path.display().to_string());
        } else {
            assert_eq!(display_path(&path), "~/Library/Logs/gpui-box");
        }
        assert_eq!(display_path(Path::new("/Library/Logs/gpui-box")), "/Library/Logs/gpui-box");
    }
}
