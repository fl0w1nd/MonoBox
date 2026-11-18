//! User directories, paths shown in the file manager, and the default-route interface address.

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
pub fn taildrop_open_dir() -> std::io::Result<PathBuf> {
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
pub fn shown(path: &Path) -> String {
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

/// This computer's address on the network the default route goes through. Connecting a UDP socket
/// sends nothing; it only picks the interface.
pub fn lan_ip() -> Option<std::net::IpAddr> {
    lan_ip_to("192.0.2.1:9")
}

fn lan_ip_to(destination: &str) -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(destination).ok()?;
    Some(socket.local_addr().ok()?.ip()).filter(|ip| !ip.is_unspecified())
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
    fn lan_probe_returns_interface_address_without_sending_a_datagram() {
        let listener = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(lan_ip_to(&listener.local_addr().unwrap().to_string()), Some(std::net::Ipv4Addr::LOCALHOST.into()));
        assert_eq!(listener.recv_from(&mut [0; 1]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    #[test]
    fn shown_abbreviates_the_home_directory_on_macos() {
        let path = home().join("Library/Logs/gpui-box");
        if cfg!(windows) {
            assert_eq!(shown(&path), path.display().to_string());
        } else {
            assert_eq!(shown(&path), "~/Library/Logs/gpui-box");
        }
        assert_eq!(shown(Path::new("/Library/Logs/gpui-box")), "/Library/Logs/gpui-box");
    }
}
