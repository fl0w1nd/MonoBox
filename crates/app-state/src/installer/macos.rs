//! macOS: the files are in the app bundle's `Contents/Resources/helper/`; `helper.sh` runs as
//! root through the administrator password dialog (`osascript … with administrator privileges`).

use std::path::{Path, PathBuf};
use std::process::Command;

use super::Error;

/// Where `helper.sh install` puts the binaries.
pub fn installed_bin() -> PathBuf {
    "/Library/Application Support/gpui-box/bin".into()
}

/// The core's working directory under helperd's state (`helper.sh` passes `state`).
pub fn installed_core_dir() -> PathBuf {
    "/Library/Application Support/gpui-box/state/core".into()
}

/// The helper's and the core's logs.
pub fn installed_logs() -> PathBuf {
    "/Library/Logs/gpui-box".into()
}

/// Why there is no [`super::Bundled`].
pub const NOT_SHIPPED: &str = "未从 gpui-box.app 启动";

pub const HELPER: &str = "gpui-box-helper";
pub const CORE: &str = "sing-box";
const SCRIPT: &str = "helper.sh";
pub const FILES: &[&str] = &[HELPER, CORE, SCRIPT];

/// `Contents/MacOS/gpui-box` -> `Contents/Resources/helper`.
pub fn shipped(exe: &Path) -> Option<PathBuf> {
    Some(exe.parent()?.parent()?.join("Resources/helper"))
}

pub fn install(dir: &Path, prompt: &str) -> Result<String, Error> {
    run_as_admin(&install_command(dir, current_uid()), prompt)
}

pub fn uninstall(dir: &Path, prompt: &str) -> Result<String, Error> {
    run_as_admin(&uninstall_command(dir), prompt)
}

pub fn restart(dir: &Path, prompt: &str) -> Result<String, Error> {
    run_as_admin(&restart_command(dir), prompt)
}

fn restart_command(dir: &Path) -> String {
    format!("/bin/bash {} restart", sh_quote(&dir.join(SCRIPT).to_string_lossy()))
}

/// The root shell command installing (or replacing) the helper for `owner_uid`.
fn install_command(dir: &Path, owner_uid: u32) -> String {
    let file = |name| sh_quote(&dir.join(name).to_string_lossy());
    format!("/bin/bash {} install {} {} {owner_uid}", file(SCRIPT), file(HELPER), file(CORE))
}

/// The root shell command uninstalling the helper; state and logs stay.
fn uninstall_command(dir: &Path) -> String {
    format!("/bin/bash {} uninstall", sh_quote(&dir.join(SCRIPT).to_string_lossy()))
}

/// Runs `command` through `/bin/sh` as root after the system's administrator password dialog.
/// Blocks until it finishes; returns its stdout. On failure AppleScript reports its stderr.
fn run_as_admin(command: &str, prompt: &str) -> Result<String, Error> {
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
fn current_uid() -> u32 {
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
        let dir = Path::new("/Apps/gpui box.app/Contents/Resources/helper");
        assert_eq!(
            install_command(dir, 501),
            "/bin/bash '/Apps/gpui box.app/Contents/Resources/helper/helper.sh' install \
             '/Apps/gpui box.app/Contents/Resources/helper/gpui-box-helper' \
             '/Apps/gpui box.app/Contents/Resources/helper/sing-box' 501"
        );
        assert!(uninstall_command(dir).ends_with("helper.sh' uninstall"));
        assert_eq!(restart_command(dir), "/bin/bash '/Apps/gpui box.app/Contents/Resources/helper/helper.sh' restart");
    }

    #[test]
    fn osascript_errors() {
        assert_eq!(
            osascript_message("0:120: execution error: error: owner uid missing or root; pass it explicitly (1)\n"),
            "error: owner uid missing or root; pass it explicitly"
        );
        assert_eq!(osascript_message("weird"), "weird");
    }

    /// Runs the real dialog; cancel it to check the mapping.
    #[test]
    #[ignore]
    fn admin_dialog() {
        assert_eq!(run_as_admin("id -u", "gpui-box 测试（点取消）"), Err(Error::Cancelled));
    }
}
