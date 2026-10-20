//! Installs, updates and uninstalls helperd from the app bundle. The bundle carries helperd,
//! sing-box and `helperd.sh` under `Contents/Resources/helperd/`; the script runs as root through
//! macOS's administrator password dialog (`osascript … with administrator privileges`).
//!
//! "Outdated" means the installed binaries differ from the bundled ones, byte for byte: during
//! development every build is 0.1.0, so a version string would not notice a rebuilt helperd.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where `helperd.sh install` puts the binaries.
pub const INSTALLED_BIN: &str = "/Library/Application Support/gpui-box/bin";

const FILES: [&str; 3] = ["helperd", "sing-box", "helperd.sh"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundled {
    dir: PathBuf,
}

impl Bundled {
    /// The bundle's helperd directory, if this executable runs from a complete bundle.
    pub fn locate() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        // Contents/MacOS/gpui-box -> Contents/Resources/helperd
        Self::at(exe.parent()?.parent()?.join("Resources/helperd"))
    }

    pub fn at(dir: PathBuf) -> Option<Self> {
        FILES.iter().all(|f| dir.join(f).is_file()).then_some(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether the installed helperd or sing-box differs from the bundled one. A missing
    /// installed file counts as different.
    pub fn differs_from(&self, installed_bin: &Path) -> io::Result<bool> {
        for name in ["helperd", "sing-box"] {
            let bundled = std::fs::read(self.dir.join(name))?;
            match std::fs::read(installed_bin.join(name)) {
                Ok(installed) if installed == bundled => {}
                Ok(_) => return Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
                Err(e) => return Err(e),
            }
        }
        Ok(false)
    }

    /// The root shell command installing (or replacing) helperd for `owner_uid`.
    pub fn install_command(&self, owner_uid: u32) -> String {
        let file = |name| sh_quote(&self.dir.join(name).to_string_lossy());
        format!("/bin/bash {} install {} {} {owner_uid}", file("helperd.sh"), file("helperd"), file("sing-box"))
    }

    /// The root shell command uninstalling helperd; state and logs stay unless `purge`.
    pub fn uninstall_command(&self, purge: bool) -> String {
        let script = sh_quote(&self.dir.join("helperd.sh").to_string_lossy());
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
        .map_err(|e| Error::Failed(format!("osascript: {e}")))?;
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
        let b = Bundled { dir: "/Apps/gpui box.app/Contents/Resources/helperd".into() };
        assert_eq!(
            b.install_command(501),
            "/bin/bash '/Apps/gpui box.app/Contents/Resources/helperd/helperd.sh' install \
             '/Apps/gpui box.app/Contents/Resources/helperd/helperd' \
             '/Apps/gpui box.app/Contents/Resources/helperd/sing-box' 501"
        );
        assert!(b.uninstall_command(true).ends_with("helperd.sh' uninstall --purge"));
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
        for f in ["helperd", "sing-box"] {
            std::fs::write(bundle.join(f), f).unwrap();
        }
        assert_eq!(Bundled::at(bundle.clone()), None, "helperd.sh missing");
        std::fs::write(bundle.join("helperd.sh"), "").unwrap();
        let b = Bundled::at(bundle).unwrap();

        assert!(b.differs_from(&installed).unwrap(), "nothing installed");
        std::fs::write(installed.join("helperd"), "helperd").unwrap();
        std::fs::write(installed.join("sing-box"), "old").unwrap();
        assert!(b.differs_from(&installed).unwrap());
        std::fs::write(installed.join("sing-box"), "sing-box").unwrap();
        assert!(!b.differs_from(&installed).unwrap());
    }

    /// Runs the real dialog; cancel it to check the mapping.
    #[test]
    #[ignore]
    fn admin_dialog() {
        assert_eq!(run_as_admin("id -u", "gpui-box 测试（点取消）"), Err(Error::Cancelled));
    }
}
