//! Installs, updates, restarts and uninstalls GPUI-Box Helper (helperd) from the files shipped with the
//! app: `gpui-box-helper` and sing-box, plus `helper.sh` on macOS.
//!
//! "Outdated" means the installed binaries differ from the bundled ones, byte for byte: during
//! development every build is 0.1.0, so a version string would not notice a rebuilt helperd.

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

/// Which installed binaries differ from the bundled ones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Outdated {
    pub helper: bool,
    pub core: bool,
}

impl Outdated {
    pub fn any(self) -> bool {
        self.helper || self.core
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

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Which installed binaries differ from the bundled ones. A missing installed file counts as
    /// different.
    pub fn compare(&self, installed_bin: &Path) -> io::Result<Outdated> {
        let differs = |name: &str| -> io::Result<bool> {
            let mut bundled = std::fs::File::open(self.dir.join(name))?;
            let mut installed = match std::fs::File::open(installed_bin.join(name)) {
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
        };
        Ok(Outdated { helper: differs(HELPER)?, core: differs(CORE)? })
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
        let output = self.core().arg("schema").output().map_err(|e| format!("生成配置 schema 失败：{e}"))?;
        if !output.status.success() {
            return Err(format!("生成配置 schema 失败：{}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        singbox_config::outline::Schema::parse(&String::from_utf8_lossy(&output.stdout)).map_err(|e| format!("配置 schema 无效：{e}"))
    }

    /// Runs the bundled sing-box's `check` on a profile, as helperd does before starting one, so
    /// a downloaded or edited profile the core would refuse is caught before it is saved.
    /// Blocks; returns the core's complaint.
    pub fn check_config(&self, content: &str) -> Result<(), String> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gpui-box-check-{}-{n}", std::process::id()));
        let path = dir.join("config.json");
        let run = || -> io::Result<std::process::Output> {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&path, content)?;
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
        };
        let output = run();
        let _ = std::fs::remove_dir_all(&dir);
        let output = output.map_err(|e| format!("配置校验失败：{e}"))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(if stderr.is_empty() { String::from_utf8_lossy(&output.stdout).trim().to_owned() } else { stderr })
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
    #[error("已取消")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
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

        assert_eq!(b.compare(&installed).unwrap(), Outdated { helper: true, core: true }, "nothing installed");
        std::fs::write(installed.join(HELPER), HELPER).unwrap();
        std::fs::write(installed.join(CORE), "old").unwrap();
        assert_eq!(b.compare(&installed).unwrap(), Outdated { helper: false, core: true });
        std::fs::write(installed.join(CORE), CORE).unwrap();
        assert!(!b.compare(&installed).unwrap().any());
    }

    #[test]
    fn compare_checks_sizes_and_every_binary_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("bundle");
        let installed = dir.path().join("installed");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::create_dir_all(&installed).unwrap();
        let content = vec![42; 2 * 64 * 1024 + 13];
        for name in [HELPER, CORE] {
            std::fs::write(bundle.join(name), &content).unwrap();
            std::fs::write(installed.join(name), &content).unwrap();
        }
        let bundled = Bundled { dir: bundle };
        assert_eq!(bundled.compare(&installed).unwrap(), Outdated::default());
        for at in [0, 64 * 1024, content.len() - 1] {
            let mut changed = content.clone();
            changed[at] = 43;
            std::fs::write(installed.join(CORE), changed).unwrap();
            assert_eq!(bundled.compare(&installed).unwrap(), Outdated { helper: false, core: true });
        }
        std::fs::write(installed.join(CORE), &content[..content.len() - 1]).unwrap();
        assert!(bundled.compare(&installed).unwrap().core);
        std::fs::write(installed.join(CORE), [content.as_slice(), &[1]].concat()).unwrap();
        assert!(bundled.compare(&installed).unwrap().core);
    }

    #[test]
    fn core_versions() {
        let output = "sing-box version 1.14.3\n\nEnvironment: go1.25.1 darwin/arm64\nTags: with_gvisor\n";
        assert_eq!(parse_core_version(output).as_deref(), Some("1.14.3"));
        assert_eq!(parse_core_version("sing-box: command not found"), None);
    }
}
