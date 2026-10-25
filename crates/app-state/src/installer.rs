//! Installs, updates and uninstalls GPUI-Box Helper (helperd) from the app bundle. The bundle
//! carries `gpui-box-helper`, sing-box and `helper.sh` under `Contents/Resources/helper/`; the
//! script runs as root through macOS's administrator password dialog (`osascript … with
//! administrator privileges`).
//!
//! "Outdated" means the installed binaries differ from the bundled ones, byte for byte: during
//! development every build is 0.1.0, so a version string would not notice a rebuilt helperd.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where `helper.sh install` puts the binaries.
pub const INSTALLED_BIN: &str = "/Library/Application Support/gpui-box/bin";
/// The core's working directory under helperd's state (`helper.sh` passes `state`).
pub const INSTALLED_CORE_DIR: &str = "/Library/Application Support/gpui-box/state/core";
/// The helper's and the core's logs (the app's own are in the user's `~/Library/Logs/gpui-box`).
pub const INSTALLED_LOGS: &str = "/Library/Logs/gpui-box";

const HELPER: &str = "gpui-box-helper";
const CORE: &str = "sing-box";
const SCRIPT: &str = "helper.sh";
const FILES: [&str; 3] = [HELPER, CORE, SCRIPT];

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
    /// The bundle's helper directory, if this executable runs from a complete bundle.
    pub fn locate() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        // Contents/MacOS/gpui-box -> Contents/Resources/helper
        Self::at(exe.parent()?.parent()?.join("Resources/helper"))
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
            let bundled = std::fs::read(self.dir.join(name))?;
            match std::fs::read(installed_bin.join(name)) {
                Ok(installed) => Ok(installed != bundled),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
                Err(e) => Err(e),
            }
        };
        Ok(Outdated { helper: differs(HELPER)?, core: differs(CORE)? })
    }

    /// The bundled sing-box's version (`1.14.3`). Runs it.
    pub fn core_version(&self) -> io::Result<String> {
        let output = Command::new(self.dir.join(CORE)).arg("version").output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        parse_core_version(&text).ok_or_else(|| io::Error::other(format!("unexpected sing-box version output: {text}")))
    }

    /// The configuration schema of the bundled sing-box's build (`sing-box schema`). Runs it.
    pub fn schema(&self) -> Result<singbox_config::outline::Schema, String> {
        let output = Command::new(self.dir.join(CORE)).arg("schema").output().map_err(|e| format!("生成配置 schema 失败：{e}"))?;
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
            Command::new(self.dir.join(CORE))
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

    /// The root shell command installing (or replacing) the helper for `owner_uid`.
    pub fn install_command(&self, owner_uid: u32) -> String {
        let file = |name| sh_quote(&self.dir.join(name).to_string_lossy());
        format!("/bin/bash {} install {} {} {owner_uid}", file(SCRIPT), file(HELPER), file(CORE))
    }

    /// The root shell command uninstalling the helper; state and logs stay unless `purge`.
    pub fn uninstall_command(&self, purge: bool) -> String {
        let script = sh_quote(&self.dir.join(SCRIPT).to_string_lossy());
        if purge { format!("/bin/bash {script} uninstall --purge") } else { format!("/bin/bash {script} uninstall") }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("已取消")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

/// Runs `command` through `/bin/sh` as root after the system's administrator password dialog.
/// Blocks until it finishes; returns its stdout. On failure AppleScript reports its stderr.
pub fn run_as_admin(command: &str, prompt: &str) -> Result<String, Error> {
    let script = format!(
        "do shell script {} with prompt {} with administrator privileges",
        applescript_string(command),
        applescript_string(prompt),
    );
    let output = Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .output()
        .map_err(|e| Error::Failed(format!("管理员授权失败：{e}")))?;
    if output.status.success() {
        // AppleScript turns the output's line breaks into carriage returns.
        return Ok(String::from_utf8_lossy(&output.stdout).replace('\r', "\n").trim().to_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    // "execution error: User canceled. (-128)"
    if stderr.contains("(-128)") {
        return Err(Error::Cancelled);
    }
    Err(Error::Failed(osascript_message(&stderr)))
}

/// `osascript: … execution error: <script output> (<code>)` -> the script output.
fn osascript_message(stderr: &str) -> String {
    let stderr = stderr.trim();
    let message = stderr.split_once("execution error: ").map_or(stderr, |(_, m)| m);
    let message = match message.rfind(" (") {
        Some(i) if message.ends_with(')') => &message[..i],
        _ => message,
    };
    message.replace('\r', "\n").trim().to_owned()
}

/// The user the GUI runs as: helperd's socket owner.
pub fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// `sing-box version 1.14.3\n\nEnvironment: …` -> `1.14.3`.
fn parse_core_version(output: &str) -> Option<String> {
    let version = output.lines().next()?.strip_prefix("sing-box version ")?.trim();
    (!version.is_empty()).then(|| version.to_owned())
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn applescript_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', r"\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("/a b/it's"), r"'/a b/it'\''s'");
        assert_eq!(applescript_string(r#"say "hi" \o/"#), r#""say \"hi\" \\o/""#);
    }

    #[test]
    fn commands_quote_paths_with_spaces() {
        let b = Bundled { dir: "/Apps/gpui box.app/Contents/Resources/helper".into() };
        assert_eq!(
            b.install_command(501),
            "/bin/bash '/Apps/gpui box.app/Contents/Resources/helper/helper.sh' install \
             '/Apps/gpui box.app/Contents/Resources/helper/gpui-box-helper' \
             '/Apps/gpui box.app/Contents/Resources/helper/sing-box' 501"
        );
        assert!(b.uninstall_command(true).ends_with("helper.sh' uninstall --purge"));
    }

    #[test]
    fn osascript_errors() {
        assert_eq!(
            osascript_message("0:120: execution error: error: owner uid missing or root; pass it explicitly (1)\n"),
            "error: owner uid missing or root; pass it explicitly"
        );
        assert_eq!(osascript_message("weird"), "weird");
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
        assert_eq!(Bundled::at(bundle.clone()), None, "helper.sh missing");
        std::fs::write(bundle.join(SCRIPT), "").unwrap();
        let b = Bundled::at(bundle).unwrap();

        assert_eq!(b.compare(&installed).unwrap(), Outdated { helper: true, core: true }, "nothing installed");
        std::fs::write(installed.join(HELPER), HELPER).unwrap();
        std::fs::write(installed.join(CORE), "old").unwrap();
        assert_eq!(b.compare(&installed).unwrap(), Outdated { helper: false, core: true });
        std::fs::write(installed.join(CORE), CORE).unwrap();
        assert!(!b.compare(&installed).unwrap().any());
    }

    #[test]
    fn core_versions() {
        let output = "sing-box version 1.14.3\n\nEnvironment: go1.25.1 darwin/arm64\nTags: with_gvisor\n";
        assert_eq!(parse_core_version(output).as_deref(), Some("1.14.3"));
        assert_eq!(parse_core_version("sing-box: command not found"), None);
    }

    /// Runs the real dialog; cancel it to check the mapping.
    #[test]
    #[ignore]
    fn admin_dialog() {
        assert_eq!(run_as_admin("id -u", "gpui-box 测试（点取消）"), Err(Error::Cancelled));
    }
}
