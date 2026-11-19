//! The Explorer verb that sends the selected files with Taildrop, registered for the current user
//! only. Explorer starts the GUI once per selected file with `--taildrop-send=<path>`; the files
//! gather in an [`Outbox`] until they are sent or dropped.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

#[cfg(windows)]
mod registry;
#[cfg(windows)]
pub use registry::apply;

/// The verb's argument; the path follows the `=`.
pub const SEND_ARGUMENT: &str = "--taildrop-send=";

/// The verb's name in Explorer's menu.
pub const VERB: &str = "使用 Taildrop 发送";

/// The paths of the `--taildrop-send=<path>` arguments, relative ones resolved against `cwd`.
pub fn send_paths(args: impl IntoIterator<Item = OsString>, cwd: &Path) -> Vec<PathBuf> {
    args.into_iter()
        .filter_map(|arg| {
            let path = arg.as_encoded_bytes().strip_prefix(SEND_ARGUMENT.as_bytes())?;
            // SAFETY: the bytes come from an `OsStr` and are split right after an ASCII prefix.
            let path = unsafe { OsStr::from_encoded_bytes_unchecked(path) };
            (!path.is_empty()).then(|| cwd.join(path))
        })
        .collect()
}

/// The verb's command line for `exe`; `%1` is the selected file.
pub fn command(exe: &Path) -> String {
    format!("\"{}\" {SEND_ARGUMENT}\"%1\"", exe.display())
}

/// A file waiting to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingFile {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
}

/// The files sent from Explorer, in the order they arrived.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Outbox {
    files: Vec<OutgoingFile>,
}

impl Outbox {
    /// Adds the regular files among `paths` not added before.
    pub fn add(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for path in paths {
            if self.files.iter().any(|f| f.path == path) {
                continue;
            }
            let Some(size) = std::fs::metadata(&path).ok().filter(|m| m.is_file()).map(|m| m.len()) else { continue };
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            self.files.push(OutgoingFile { path, name, size });
        }
    }

    pub fn files(&self) -> &[OutgoingFile] {
        &self.files
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Empties the outbox, returning the paths it held.
    pub fn take(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.files).into_iter().map(|f| f.path).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_paths_takes_only_the_verb_arguments_and_resolves_relative_paths() {
        let cwd = Path::new("/work");
        let args = ["--taildrop-send=/a/b.txt", "--other", "--taildrop-send=c d.txt", "--taildrop-send=", "plain"].map(OsString::from);
        assert_eq!(send_paths(args, cwd), vec![PathBuf::from("/a/b.txt"), PathBuf::from("/work/c d.txt")]);
    }

    #[test]
    fn command_quotes_the_program_and_the_file() {
        assert_eq!(command(Path::new("/Apps/gpui box/gpui-box.exe")), "\"/Apps/gpui box/gpui-box.exe\" --taildrop-send=\"%1\"");
    }

    #[test]
    fn outbox_keeps_regular_files_once_in_arrival_order() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.bin"));
        std::fs::write(&a, b"abc").unwrap();
        std::fs::write(&b, b"12345").unwrap();
        let mut outbox = Outbox::default();
        outbox.add([b.clone(), dir.path().to_owned(), dir.path().join("missing")]);
        outbox.add([a.clone(), b.clone()]);
        let names: Vec<_> = outbox.files().iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["b.bin", "a.txt"]);
        assert_eq!(outbox.total_size(), 8);
        assert_eq!(outbox.take(), vec![b, a]);
        assert!(outbox.is_empty());
    }
}
