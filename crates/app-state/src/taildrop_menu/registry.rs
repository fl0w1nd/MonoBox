//! The verb under `HKCU\Software\Classes\*\shell`. Its key name differs from the Tailscale
//! client's `Taildrop`, which the current user's classes would otherwise merge with.

use std::io;
use std::path::Path;
use std::ptr::null;

use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};

use super::{VERB, command};
use crate::registry::{create, delete_tree, read_string, set_string};

const KEY: &str = r"Software\Classes\*\shell\gpui-box.taildrop";

pub fn apply(exe: &Path, on: bool) -> io::Result<()> {
    let changed = if on {
        let current = read(KEY)?.is_some_and(|line| line == command(exe));
        if !current {
            write(KEY, exe)?;
        }
        !current
    } else {
        delete_tree(KEY)?
    };
    if changed {
        notify();
    }
    Ok(())
}

fn write(path: &str, exe: &Path) -> io::Result<()> {
    let verb = create(path)?;
    set_string(&verb, "", VERB)?;
    set_string(&verb, "Icon", &format!("{},0", exe.display()))?;
    // One process per selected file.
    set_string(&verb, "MultiSelectModel", "Player")?;
    set_string(&create(&format!(r"{path}\command"))?, "", &command(exe))
}

fn read(path: &str) -> io::Result<Option<String>> {
    read_string(&format!(r"{path}\command"), "")
}

fn notify() {
    // SAFETY: SHCNE_ASSOCCHANGED takes no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_read_and_delete_a_verb() {
        let path = format!(r"Software\gpui-box-test-{}\shell\verb", std::process::id());
        let exe = Path::new(r"C:\Apps\gpui box\gpui-box.exe");
        assert_eq!(read(&path).unwrap(), None);
        write(&path, exe).unwrap();
        assert_eq!(read(&path).unwrap().as_deref(), Some(r#""C:\Apps\gpui box\gpui-box.exe" --taildrop-send="%1""#));
        assert!(delete_tree(&path).unwrap());
        assert_eq!(read(&path).unwrap(), None);
        assert!(!delete_tree(&path).unwrap());
        // A key left without its command is removed too.
        drop(create(&path).unwrap());
        assert_eq!(read(&path).unwrap(), None);
        assert!(delete_tree(&path).unwrap());
        assert!(delete_tree(&format!(r"Software\gpui-box-test-{}", std::process::id())).unwrap());
    }
}
