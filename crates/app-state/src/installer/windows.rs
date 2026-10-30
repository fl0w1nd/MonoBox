//! Windows: the files are in `helper\` next to `gpui-box.exe`.

use std::path::{Path, PathBuf};

use super::Error;

/// Where the installed binaries are.
pub const INSTALLED_BIN: &str = r"C:\Program Files\gpui-box\bin";
/// The core's working directory under helperd's state.
pub const INSTALLED_CORE_DIR: &str = r"C:\ProgramData\gpui-box\state\core";
/// The helper's and the core's logs.
pub const INSTALLED_LOGS: &str = r"C:\ProgramData\gpui-box\Logs";

/// Why there is no [`super::Bundled`].
pub const NOT_SHIPPED: &str = "gpui-box.exe 所在目录没有 helper 目录";

pub const HELPER: &str = "gpui-box-helper.exe";
pub const CORE: &str = "sing-box.exe";
pub const FILES: &[&str] = &[HELPER, CORE];

/// `gpui-box.exe` -> `helper\` beside it.
pub fn shipped(exe: &Path) -> Option<PathBuf> {
    Some(exe.parent()?.join("helper"))
}

pub fn install(_dir: &Path, _prompt: &str) -> Result<String, Error> {
    Err(Error::Failed("Windows 上未实现安装".into()))
}

pub fn uninstall(_dir: &Path, _prompt: &str) -> Result<String, Error> {
    Err(Error::Failed("Windows 上未实现卸载".into()))
}
