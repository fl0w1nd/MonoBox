//! Installs, updates, restarts and uninstalls GPUI-Box Helper (helperd) from the files shipped with the
//! app: `gpui-box-helper` and sing-box, plus `helper.sh` on macOS.
//!
//! The helper is matched by its build identity (`helper_api::executable_sha256`), at connection.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(not(windows))]
mod macos;
#[cfg(not(windows))]
use macos as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

pub use platform::{NOT_SHIPPED, installed_bin, installed_core_dir, installed_logs};
use platform::{CORE, FILES, HELPER};

/// The helperd executable the GUI connects only to the build of: the shipped one. `None` only for
/// a debug build run without a shipped helper directory. A release build always has one; when
/// its own path is unknown, an empty path, which cannot be read.
pub fn bundled_helper() -> Option<PathBuf> {
    gate(std::env::current_exe().ok().and_then(|exe| platform::shipped(&exe)), cfg!(not(debug_assertions)))
}

fn gate(shipped: Option<PathBuf>, release: bool) -> Option<PathBuf> {
    match shipped {
        Some(dir) if release || dir.is_dir() => Some(dir.join(HELPER)),
        None if release => Some(PathBuf::new()),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundled {
    dir: PathBuf,
}

impl Bundled {
    /// The shipped helper directory, if this executable runs from a complete installation.
    pub fn locate() -> Option<Self> {
        Self::at(platform::shipped(&std::env::current_exe().ok()?)?)
    }

    pub fn at(dir: PathBuf) -> Option<Self> {
        FILES.iter().all(|f| dir.join(f).is_file()).then_some(Self { dir })
    }

    /// Whether the installed sing-box differs from the bundled one; a missing installed file
    /// counts as different.
    pub fn core_differs(&self, installed_bin: &Path) -> io::Result<bool> {
        let mut bundled = std::fs::File::open(self.dir.join(CORE))?;
        let mut installed = match std::fs::File::open(installed_bin.join(CORE)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(e),
        };
        if bundled.metadata()?.len() != installed.metadata()?.len() {
            return Ok(true);
        }
        let (mut left, mut right) = ([0; 64 * 1024], [0; 64 * 1024]);
        loop {
            let n = bundled.read(&mut left)?;
            if n == 0 {
                return Ok(installed.read(&mut right[..1])? != 0);
            }
            installed.read_exact(&mut right[..n])?;
            if left[..n] != right[..n] {
                return Ok(true);
            }
        }
    }

    /// The bundled sing-box, without a console window on Windows.
    fn core(&self) -> Command {
        #[allow(unused_mut)]
        let mut command = Command::new(self.dir.join(CORE));
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
        command
    }

    /// The bundled sing-box's version (`1.14.3`). Runs it.
    pub fn core_version(&self) -> io::Result<String> {
        let output = self.core().arg("version").output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        parse_core_version(&text).ok_or_else(|| io::Error::other(format!("unexpected sing-box version output: {text}")))
    }

    /// The configuration schema of the bundled sing-box's build (`sing-box schema`). Runs it.
    pub fn schema(&self) -> Result<singbox_config::outline::Schema, String> {
        let output = self.core().arg("schema").output().map_err(|e| format!("failed to run sing-box schema: {e}"))?;
        if !output.status.success() {
            return Err(format!("sing-box schema failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        singbox_config::outline::Schema::parse(&String::from_utf8_lossy(&output.stdout)).map_err(|e| format!("invalid sing-box schema: {e}"))
    }

    /// Runs the bundled sing-box's `check` on a profile, as helperd does before starting one, so
    /// a downloaded or edited profile the core would refuse is caught before it is saved.
    /// Blocks; a refusal is `CheckFailed` with the core's complaint.
    pub fn check_config(&self, content: &str) -> Result<(), crate::Error> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gpui-box-check-{}-{n}", std::process::id()));
        let path = dir.join("config.json");
        let run = || -> Result<std::process::Output, crate::Error> {
            std::fs::create_dir_all(&dir).map_err(|e| crate::Error::io(&dir, &e))?;
            std::fs::write(&path, content).map_err(|e| crate::Error::io(&path, &e))?;
            let core = self.dir.join(CORE);
            self.core()
                .arg("check")
                .arg("-c")
                .arg(&path)
                .arg("-D")
                .arg(&dir)
                .arg("--disable-color")
                .current_dir(&dir)
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| crate::Error::io(&core, &e))
        };
        let output = run();
        let _ = std::fs::remove_dir_all(&dir);
        let output = output?;
        if output.status.success() {
            return Ok(());
        }
        Err(crate::Error::new(crate::ErrorKind::CheckFailed, singbox_config::check_error(&output)))
    }

    /// Installs (or replaces) the helper for the current user, after the system's administrator
    /// prompt. Blocks until it finishes; returns its output.
    pub fn install(&self, prompt: &str) -> Result<String, Error> {
        platform::install(&self.dir, prompt)
    }

    /// Uninstalls the helper, after the system's administrator prompt; state and logs stay.
    pub fn uninstall(&self, prompt: &str) -> Result<String, Error> {
        platform::uninstall(&self.dir, prompt)
    }

    /// Restarts the system service after the system's administrator prompt.
    pub fn restart(&self, prompt: &str) -> Result<String, Error> {
        platform::restart(&self.dir, prompt)
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

impl From<Error> for crate::Error {
    fn from(error: Error) -> Self {
        Self::other(error.to_string())
    }
}

/// `sing-box version 1.14.3\n\nEnvironment: …` -> `1.14.3`.
fn parse_core_version(output: &str) -> Option<String> {
    let version = output.lines().next()?.strip_prefix("sing-box version ")?.trim();
    (!version.is_empty()).then(|| version.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_is_off_only_for_a_debug_build_without_a_shipped_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let (present, missing) = (tmp.path().to_owned(), tmp.path().join("missing"));
        assert_eq!(gate(Some(present.clone()), false), Some(present.join(HELPER)));
        assert_eq!(gate(Some(missing.clone()), false), None);
        assert_eq!(gate(None, false), None);
        // A damaged or incomplete release bundle still gates, and fails to read.
        assert_eq!(gate(Some(missing.clone()), true), Some(missing.join(HELPER)));
        assert_eq!(gate(None, true), Some(PathBuf::new()));
    }

    #[test]
    fn locate_and_compare() {
        let tmp = tempfile::tempdir().unwrap();
        let (bundle, installed) = (tmp.path().join("bundle"), tmp.path().join("bin"));
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::create_dir_all(&installed).unwrap();
        for f in [HELPER, CORE] {
            std::fs::write(bundle.join(f), f).unwrap();
        }
        for f in FILES.iter().filter(|f| ![HELPER, CORE].contains(f)) {
            assert_eq!(Bundled::at(bundle.clone()), None, "{f} missing");
            std::fs::write(bundle.join(f), "").unwrap();
        }
        let b = Bundled::at(bundle).unwrap();

        assert!(b.core_differs(&installed).unwrap(), "nothing installed");
        std::fs::write(installed.join(CORE), "old").unwrap();
        assert!(b.core_differs(&installed).unwrap());
        std::fs::write(installed.join(CORE), CORE).unwrap();
        assert!(!b.core_differs(&installed).unwrap());
    }

    #[test]
    fn compare_checks_sizes_and_every_binary_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("bundle");
        let installed = dir.path().join("installed");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::create_dir_all(&installed).unwrap();
        let content = vec![42; 2 * 64 * 1024 + 13];
        std::fs::write(bundle.join(CORE), &content).unwrap();
        std::fs::write(installed.join(CORE), &content).unwrap();
        let bundled = Bundled { dir: bundle };
        assert!(!bundled.core_differs(&installed).unwrap());
        for at in [0, 64 * 1024, content.len() - 1] {
            let mut changed = content.clone();
            changed[at] = 43;
            std::fs::write(installed.join(CORE), changed).unwrap();
            assert!(bundled.core_differs(&installed).unwrap());
        }
        std::fs::write(installed.join(CORE), &content[..content.len() - 1]).unwrap();
        assert!(bundled.core_differs(&installed).unwrap());
        std::fs::write(installed.join(CORE), [content.as_slice(), &[1]].concat()).unwrap();
        assert!(bundled.core_differs(&installed).unwrap());
    }

    #[test]
    fn core_versions() {
        let output = "sing-box version 1.14.3\n\nEnvironment: go1.25.1 darwin/arm64\nTags: with_gvisor\n";
        assert_eq!(parse_core_version(output).as_deref(), Some("1.14.3"));
        assert_eq!(parse_core_version("sing-box: command not found"), None);
    }
}
