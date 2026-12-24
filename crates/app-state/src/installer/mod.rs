use std::io;
use std::path::PathBuf;
use std::process::Command;

#[cfg(not(windows))]
mod macos;
#[cfg(not(windows))]
use macos as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

pub use platform::{CORE, HELPER, NOT_SHIPPED, installed_bin, installed_core_dir, installed_logs};
pub(crate) use platform::FILES;

use crate::helper::Requirement;

pub fn bundle_check() -> Option<BundleCheck> {
    gate(std::env::current_exe().ok().and_then(|exe| platform::shipped(&exe)), cfg!(not(debug_assertions)))
}

fn gate(shipped: Option<PathBuf>, release: bool) -> Option<BundleCheck> {
    match shipped {
        Some(dir) if release || dir.is_dir() => Some(BundleCheck { dir: Some(dir) }),
        None if release => Some(BundleCheck { dir: None }),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleCheck {
    dir: Option<PathBuf>,
}

impl BundleCheck {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir: Some(dir) }
    }

    pub fn read(&self) -> Result<Requirement, String> {
        let dir = self.dir.as_deref().ok_or("no shipped helper directory")?;
        let read = |name: &str| {
            let path = dir.join(name);
            helper_api::executable_sha256(&path).map_err(|e| format!("{}: {e}", path.display()))
        };
        Ok(Requirement { helper_sha256: read(HELPER)?, core_sha256: read(CORE)? })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundled {
    dir: PathBuf,
}

impl Bundled {
    pub fn locate() -> Option<Self> {
        Self::at(platform::shipped(&std::env::current_exe().ok()?)?)
    }

    pub fn at(dir: PathBuf) -> Option<Self> {
        FILES.iter().all(|f| dir.join(f).is_file()).then_some(Self { dir })
    }

    pub fn docs(&self) -> crate::docs::Docs {
        crate::docs::Docs::new(self.dir.with_file_name("docs"))
    }

    fn core(&self) -> Command {
        #[allow(unused_mut)]
        let mut command = Command::new(self.dir.join(CORE));
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        command
    }

    pub fn core_version(&self) -> io::Result<String> {
        let output = self.core().arg("version").output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        parse_core_version(&text).ok_or_else(|| io::Error::other(format!("unexpected sing-box version output: {text}")))
    }

    pub fn schema(&self) -> Result<crate::outline::Schema, String> {
        let output = self.core().arg("schema").output().map_err(|e| format!("failed to run sing-box schema: {e}"))?;
        if !output.status.success() {
            return Err(format!("sing-box schema failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        crate::outline::Schema::parse(&String::from_utf8_lossy(&output.stdout)).map_err(|e| format!("invalid sing-box schema: {e}"))
    }

    pub fn check_config(&self, content: &str) -> Result<(), crate::Error> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("monobox-check-{}-{n}", std::process::id()));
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

    pub fn install(&self, prompt: &str) -> Result<String, Error> {
        platform::install(&self.dir, prompt)
    }

    pub fn uninstall(&self, prompt: &str) -> Result<String, Error> {
        platform::uninstall(&self.dir, prompt)
    }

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
        assert_eq!(gate(Some(present.clone()), false), Some(BundleCheck::new(present.clone())));
        assert_eq!(gate(Some(missing.clone()), false), None);
        assert_eq!(gate(None, false), None);
        assert_eq!(gate(Some(missing.clone()), true), Some(BundleCheck::new(missing)));
        assert!(gate(None, true).unwrap().read().is_err());
    }

    #[test]
    fn locate_requires_every_shipped_file() {
        let tmp = tempfile::tempdir().unwrap();
        for f in FILES {
            assert_eq!(Bundled::at(tmp.path().to_owned()), None, "{f} missing");
            std::fs::write(tmp.path().join(f), f).unwrap();
        }
        assert!(Bundled::at(tmp.path().to_owned()).is_some());
    }

    #[test]
    fn docs_are_beside_the_shipped_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (helper, monobox) = (tmp.path().join("helper"), tmp.path().join("docs/monobox"));
        for dir in [&helper, &monobox] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for f in FILES {
            std::fs::write(helper.join(f), f).unwrap();
        }
        std::fs::write(monobox.join("guide.md"), "# Guide\n").unwrap();
        let page = Bundled::at(helper).unwrap().docs().read("monobox/guide.md", None).unwrap();
        assert_eq!(page.content, "# Guide\n");
    }

    #[test]
    fn core_versions() {
        let output = "sing-box version 1.14.3\n\nEnvironment: go1.25.1 darwin/arm64\nTags: with_quic\n";
        assert_eq!(parse_core_version(output).as_deref(), Some("1.14.3"));
        assert_eq!(parse_core_version("sing-box: command not found"), None);
    }
}
