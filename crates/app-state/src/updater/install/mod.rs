use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{Relauncher, Staged, stage};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Installer;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    Installer,
    Replace(PathBuf),
    Save(Unreplaceable),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreplaceable {
    Portable,
    NotABundle,
    Translocated,
    ReadOnlyVolume,
    NotWritable,
}

impl Unreplaceable {
    pub fn text(self) -> &'static str {
        match self {
            Self::Portable => "免安装版",
            Self::NotABundle | Self::Translocated => "当前位置受限",
            Self::ReadOnlyVolume => "所在卷只读",
            Self::NotWritable => "所在目录不可写",
        }
    }
}

impl Method {
    pub fn detect() -> Self {
        #[cfg(target_os = "macos")]
        return macos::method();
        #[cfg(windows)]
        return windows::method();
        #[cfg(not(any(target_os = "macos", windows)))]
        return Self::Save(Unreplaceable::NotABundle);
    }

    pub fn role(&self) -> &'static str {
        match self {
            Self::Installer => "installer",
            Self::Replace(_) | Self::Save(_) => "archive",
        }
    }

    pub fn download_dir(&self) -> PathBuf {
        match self {
            Self::Save(_) => crate::paths::downloads(),
            Self::Installer | Self::Replace(_) => crate::paths::update_dir(),
        }
    }
}

pub fn clear_downloads() {
    let dir = crate::paths::update_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => return tracing::warn!(dir = %dir.display(), %error, "listing update downloads failed"),
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if let Err(error) = std::fs::remove_file(&path) {
            tracing::info!(path = %path.display(), %error, "removing an update download failed");
        }
    }
}
