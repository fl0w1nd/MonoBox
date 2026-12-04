use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{Relauncher, replace};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Installer;

/// How this copy of the app takes an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// Installed by the Windows installer: the new installer replaces it.
    Installer,
    /// The macOS app bundle at this path is replaced in place.
    Replace(PathBuf),
    /// The archive is saved for the user.
    Save(Unreplaceable),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreplaceable {
    /// A Windows copy unpacked from the ZIP archive.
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

    /// The asset role this method takes from the manifest.
    pub fn role(&self) -> &'static str {
        match self {
            Self::Installer => "installer",
            Self::Replace(_) | Self::Save(_) => "archive",
        }
    }

    /// Saved archives go to the Downloads folder; others to a temporary folder that
    /// [`clear_downloads`] empties.
    pub fn download_dir(&self) -> PathBuf {
        match self {
            Self::Save(_) => crate::paths::downloads(),
            Self::Installer | Self::Replace(_) => downloads(),
        }
    }
}

fn downloads() -> PathBuf {
    std::env::temp_dir().join("gpui-box-update")
}

/// Removes earlier installers and archives. A file in use, such as a running installer, stays.
pub fn clear_downloads() {
    let dir = downloads();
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
