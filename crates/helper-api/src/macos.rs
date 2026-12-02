//! The installed macOS layout shared by the GUI and helperd.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    pub bin: PathBuf,
    pub state: PathBuf,
    pub core: PathBuf,
    pub logs: PathBuf,
}

impl Dirs {
    pub fn get() -> Self {
        let root = PathBuf::from("/Library/Application Support/gpui-box");
        let state = root.join("state");
        Self {
            bin: root.join("bin"),
            core: crate::core_dir(&state),
            state,
            logs: "/Library/Logs/gpui-box".into(),
        }
    }
}
