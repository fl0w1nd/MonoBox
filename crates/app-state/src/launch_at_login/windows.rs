use std::io;
use std::path::Path;

use crate::registry::{create, delete_value, read_binary, read_string, set_string};

pub const ARGUMENT: &str = "--at-login";

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// The longest command line a Run value may hold.
const RUN_LIMIT: usize = 260;
/// Task Manager and Settings record a startup app turned off here, by the Run value's name, and
/// skip it at login while the record says so. The format is undocumented: they write `02` (on) or
/// `03` (off) as the first of 12 bytes; other writers use `06`/`07` and `00`/`01`, so the low bit
/// is read as "off". No record means on; an empty one is read as off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NAME: &str = "gpui-box";

pub fn launched_at_login() -> bool {
    std::env::args_os().skip(1).any(|arg| arg == ARGUMENT)
}

fn command(exe: &Path) -> String {
    format!("\"{}\" {ARGUMENT}", exe.display())
}

pub fn enabled() -> io::Result<bool> {
    read(RUN, APPROVED, &std::env::current_exe()?)
}

pub fn set(on: bool) -> io::Result<()> {
    apply(RUN, APPROVED, &std::env::current_exe()?, on)
}

/// The program in a value `command` wrote.
fn program(line: &str) -> Option<&Path> {
    let path = line.strip_prefix('"')?.strip_suffix(ARGUMENT)?.strip_suffix("\" ")?;
    (!path.contains('"')).then_some(Path::new(path))
}

/// On only when the value starts this program and is not turned off in Task Manager or Settings.
/// The paths are compared as files: one program has other spellings (letter case, 8.3 names).
fn read(run: &str, approved: &str, exe: &Path) -> io::Result<bool> {
    let Some(line) = read_string(run, NAME)? else { return Ok(false) };
    let exe = std::fs::canonicalize(exe)?;
    if program(&line).is_none_or(|program| std::fs::canonicalize(program).ok().is_none_or(|program| program != exe)) {
        return Ok(false);
    }
    Ok(!read_binary(approved, NAME)?.is_some_and(|record| record.first().is_none_or(|flags| flags & 1 == 1)))
}

/// Points an existing value at this program when the program it names is gone (moved or
/// renamed). A value naming another existing copy is left to that copy; the record in
/// `StartupApproved` is kept, so an entry turned off stays off. Returns whether it was rewritten.
pub fn repair() -> io::Result<bool> {
    repair_in(RUN, &std::env::current_exe()?)
}

fn repair_in(run: &str, exe: &Path) -> io::Result<bool> {
    let Some(line) = read_string(run, NAME)? else { return Ok(false) };
    let Some(program) = program(&line) else { return Ok(false) };
    if program.try_exists()? {
        return Ok(false);
    }
    write(run, exe)?;
    Ok(true)
}

fn write(run: &str, exe: &Path) -> io::Result<()> {
    let command = command(exe);
    let length = command.encode_utf16().count();
    if length > RUN_LIMIT {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("启动命令 {length} 个字符，超过 {RUN_LIMIT}：{command}")));
    }
    set_string(&create(run)?, NAME, &command)
}

/// The Run value is written before the record is removed and removed before the record, so a
/// failure part way leaves the entry off.
fn apply(run: &str, approved: &str, exe: &Path, on: bool) -> io::Result<()> {
    if on {
        write(run, exe)?;
    } else {
        delete_value(run, NAME)?;
    }
    delete_value(approved, NAME).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(test: &str) -> (String, String, String) {
        let root = format!(r"Software\gpui-box-test-login-{}-{test}", std::process::id());
        (format!(r"{root}\Run"), format!(r"{root}\StartupApproved\Run"), root)
    }

    fn record(path: &str, bytes: &[u8]) {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_BINARY, RegSetKeyValueW};
        drop(create(path).unwrap());
        let (path, name): (Vec<u16>, Vec<u16>) = (path.encode_utf16().chain([0]).collect(), NAME.encode_utf16().chain([0]).collect());
        // SAFETY: path and name are NUL-terminated; `bytes` holds the given number of bytes.
        let error = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr(), REG_BINARY, bytes.as_ptr().cast(), bytes.len() as u32) };
        assert_eq!(error, 0);
    }

    #[test]
    fn command_quotes_the_program() {
        assert_eq!(command(Path::new(r"C:\Apps\gpui box\gpui-box.exe")), r#""C:\Apps\gpui box\gpui-box.exe" --at-login"#);
    }

    /// A program file in a directory whose name has an 8.3 alias.
    fn program_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("gpui box program folder").join("gpui-box.exe");
        std::fs::create_dir(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        (dir, exe)
    }

    fn short_path(path: &Path) -> std::path::PathBuf {
        use std::os::windows::process::CommandExt;
        // `arg` would escape the quotes as `\"`, which cmd does not read.
        let output = std::process::Command::new("cmd").raw_arg(format!(r#"/c for %I in ("{}") do @echo %~sI"#, path.display())).output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    #[test]
    fn the_program_is_read_back_only_from_a_command_in_this_form() {
        assert_eq!(program(&command(Path::new(r"C:\Apps\gpui box\gpui-box.exe"))), Some(Path::new(r"C:\Apps\gpui box\gpui-box.exe")));
        for line in [r"C:\gpui-box.exe --at-login", r#""C:\gpui-box.exe""#, r#""C:\gpui-box.exe" --at-login --x"#, r#""C:\a" "C:\gpui-box.exe" --at-login"#] {
            assert_eq!(program(line), None, "{line}");
        }
    }

    #[test]
    fn on_only_for_this_program_and_not_turned_off_elsewhere() {
        let (run, approved, root) = keys("state");
        let (_dir, exe) = program_file();
        let exe = exe.as_path();
        assert!(!read(&run, &approved, exe).unwrap());

        apply(&run, &approved, exe, true).unwrap();
        assert!(read(&run, &approved, exe).unwrap());
        assert_eq!(read_string(&run, NAME).unwrap(), Some(command(exe)));
        // The same program under other spellings.
        let upper = std::path::PathBuf::from(exe.to_str().unwrap().to_uppercase());
        assert_ne!(upper, exe);
        assert!(read(&run, &approved, &upper).unwrap());
        let short = short_path(exe);
        assert_ne!(short, exe, "8.3 names are not generated on this volume");
        assert!(read(&run, &approved, &short).unwrap());
        // Another copy, or the registered program moved away.
        let (_other_dir, other) = program_file();
        assert!(!read(&run, &approved, &other).unwrap());
        apply(&run, &approved, &other, true).unwrap();
        assert!(!read(&run, &approved, exe).unwrap());
        std::fs::remove_file(&other).unwrap();
        assert!(!read(&run, &approved, exe).unwrap());
        apply(&run, &approved, exe, true).unwrap();
        let mut off = [0u8; 12];
        off[0] = 3;
        off[4..].copy_from_slice(&0x01DB_0000_0000_0000u64.to_le_bytes());
        record(&approved, &off);
        assert!(!read(&run, &approved, exe).unwrap());
        for flags in [0, 2, 6] {
            record(&approved, &[flags, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            assert!(read(&run, &approved, exe).unwrap(), "{flags:#04x}");
        }
        for flags in [1, 7] {
            record(&approved, &[flags, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            assert!(!read(&run, &approved, exe).unwrap(), "{flags:#04x}");
        }
        record(&approved, &[]);
        assert!(!read(&run, &approved, exe).unwrap(), "an empty record");

        // Turning on again clears a record that says off.
        apply(&run, &approved, exe, true).unwrap();
        assert!(read(&run, &approved, exe).unwrap());
        assert_eq!(read_binary(&approved, NAME).unwrap(), None);

        record(&approved, &off);
        apply(&run, &approved, exe, false).unwrap();
        assert_eq!(read_string(&run, NAME).unwrap(), None);
        assert_eq!(read_binary(&approved, NAME).unwrap(), None);
        assert!(!read(&run, &approved, exe).unwrap());
        // Turning off twice is not an error.
        apply(&run, &approved, exe, false).unwrap();

        assert!(crate::registry::delete_tree(&root).unwrap());
    }

    #[test]
    fn a_value_naming_a_missing_program_is_pointed_here_and_keeps_its_record() {
        let (run, approved, root) = keys("repair");
        let (_dir, exe) = program_file();
        assert!(!repair_in(&run, &exe).unwrap(), "no value: left off");

        let (_other_dir, other) = program_file();
        apply(&run, &approved, &other, true).unwrap();
        assert!(!repair_in(&run, &exe).unwrap(), "another existing copy is not taken over");
        assert_eq!(read_string(&run, NAME).unwrap(), Some(command(&other)));

        let off = [3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        record(&approved, &off);
        std::fs::remove_file(&other).unwrap();
        assert!(repair_in(&run, &exe).unwrap());
        assert_eq!(read_string(&run, NAME).unwrap(), Some(command(&exe)));
        assert_eq!(read_binary(&approved, NAME).unwrap().as_deref(), Some(&off[..]));
        assert!(!read(&run, &approved, &exe).unwrap(), "turned off in Task Manager stays off");
        assert!(!repair_in(&run, &exe).unwrap(), "already here");

        set_string(&create(&run).unwrap(), NAME, r"C:\missing\gpui-box.exe").unwrap();
        assert!(!repair_in(&run, &exe).unwrap(), "a value not in this form is left alone");
        assert!(crate::registry::delete_tree(&root).unwrap());
    }

    #[test]
    fn a_command_over_the_run_limit_is_not_written() {
        let (run, approved, root) = keys("limit");
        // `"` + path + `" --at-login` is 260 characters at a 247-character path.
        let fits = format!(r"C:\{}.exe", "a".repeat(247 - 7));
        let over = format!(r"C:\{}.exe", "a".repeat(248 - 7));
        assert_eq!(command(Path::new(&fits)).len(), RUN_LIMIT);
        apply(&run, &approved, Path::new(&over), true).unwrap_err();
        assert_eq!(read_string(&run, NAME).unwrap(), None);
        apply(&run, &approved, Path::new(&fits), true).unwrap();
        assert_eq!(read_string(&run, NAME).unwrap(), Some(command(Path::new(&fits))));
        assert!(crate::registry::delete_tree(&root).unwrap());
    }
}
