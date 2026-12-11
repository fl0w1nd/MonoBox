use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use super::{Method, Unreplaceable};
use crate::updater::Version;
use crate::{Error, ErrorKind};

const ARCHIVED_APP: &str = "MonoBox.app";

pub(super) fn method() -> Method {
    let Some(app) = std::env::current_exe().and_then(|exe| exe.canonicalize()).ok().and_then(|exe| bundle_of(&exe)) else {
        return Method::Save(Unreplaceable::NotABundle);
    };
    match replaceable(&app) {
        Ok(()) => Method::Replace(app),
        Err(reason) => Method::Save(reason),
    }
}

fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent().filter(|dir| dir.file_name().is_some_and(|name| name == "MacOS"))?;
    let contents = macos.parent().filter(|dir| dir.file_name().is_some_and(|name| name == "Contents"))?;
    let app = contents.parent().filter(|dir| dir.extension().is_some_and(|ext| ext == "app"))?;
    Some(app.to_owned())
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)
}

fn replaceable(app: &Path) -> Result<(), Unreplaceable> {
    // Gatekeeper can run a downloaded app from a randomized read-only AppTranslocation mount.
    if app.components().any(|part| part.as_os_str() == "AppTranslocation") {
        return Err(Unreplaceable::Translocated);
    }
    let path = c_path(app).map_err(|_| Unreplaceable::NotWritable)?;
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and `stat` is a writable statfs.
    if unsafe { libc::statfs(path.as_ptr(), &mut stat) } == 0 && stat.f_flags & libc::MNT_RDONLY as u32 != 0 {
        return Err(Unreplaceable::ReadOnlyVolume);
    }
    // macOS can require write access to the directory itself when renaming it.
    let parent = app.parent().ok_or(Unreplaceable::NotWritable)?;
    let writable = |path: &Path| {
        // SAFETY: the pointer is a NUL-terminated path for the duration of the call.
        c_path(path).is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
    };
    if !writable(parent) || !writable(app) {
        return Err(Unreplaceable::NotWritable);
    }
    Ok(())
}

pub struct Staged {
    app: PathBuf,
    stage: PathBuf,
    keep: bool,
}

pub fn stage(app: &Path, archive: &Path, version: Version) -> Result<Staged, Error> {
    let parent = app.parent().ok_or_else(|| Error::other(format!("{} has no parent folder", app.display())))?;
    let stage = crate::paths::fresh_dir(parent, ".monobox-update-").map_err(|e| Error::io(parent, &e))?;
    let staged = Staged { app: app.to_owned(), stage, keep: false };
    run(Command::new("/usr/bin/tar").arg("-xzf").arg(archive).arg("-C").arg(&staged.stage))?;
    check(&staged.new_app(), app, version)?;
    Ok(staged)
}

impl Staged {
    fn new_app(&self) -> PathBuf {
        self.stage.join(ARCHIVED_APP)
    }

    fn aside(&self) -> PathBuf {
        self.stage.join("previous.app")
    }

    pub fn swap(self) -> Result<(), Error> {
        self.swap_with(swap)
    }

    fn swap_with(mut self, swap: impl FnOnce(&Path, &Path, &Path) -> io::Result<()>) -> Result<(), Error> {
        let result = swap(&self.new_app(), &self.app, &self.aside()).map_err(|e| Error::io(&self.app, &e));
        self.keep = result.is_err() && self.aside().exists();
        result
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if let Err(error) = std::fs::remove_dir_all(&self.stage) {
            tracing::warn!(path = %self.stage.display(), %error, "removing the update folder failed");
        }
    }
}

fn run(command: &mut Command) -> Result<String, Error> {
    let output = command.stdin(Stdio::null()).output().map_err(|e| Error::other(format!("{:?}: {e}", command.get_program())))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::other(format!("{:?} {}: {}", command.get_program(), output.status, stderr.trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn plist_value(app: &Path, key: &str) -> Result<String, Error> {
    let plist = app.join("Contents/Info.plist");
    run(Command::new("/usr/bin/plutil").args(["-extract", key, "raw", "-n", "-o", "-"]).arg(&plist))
}

fn check(new: &Path, app: &Path, version: Version) -> Result<(), Error> {
    let invalid = |detail: String| Error::new(ErrorKind::ChecksumMismatch, detail);
    if !new.join("Contents/MacOS").is_dir() {
        return Err(invalid(format!("no {ARCHIVED_APP} in the archive")));
    }
    let (id, current_id) = (plist_value(new, "CFBundleIdentifier")?, plist_value(app, "CFBundleIdentifier")?);
    if id != current_id {
        return Err(invalid(format!("bundle identifier {id}, expected {current_id}")));
    }
    let found = plist_value(new, "CFBundleShortVersionString")?;
    if found != version.to_string() {
        return Err(invalid(format!("bundle version {found}, expected {version}")));
    }
    run(Command::new("/usr/bin/codesign").args(["--verify", "--strict", "--deep"]).arg(new))?;
    Ok(())
}

fn swap(new: &Path, app: &Path, aside: &Path) -> io::Result<()> {
    let (from, to) = (c_path(new)?, c_path(app)?);
    // SAFETY: both paths are NUL-terminated.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if !matches!(error.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL)) {
        return Err(error);
    }
    tracing::info!(%error, "swapping the app bundle is not supported; renaming it aside");
    swap_by_renames(new, app, aside, |from, to| std::fs::rename(from, to))
}

fn swap_by_renames(new: &Path, app: &Path, aside: &Path, rename: impl Fn(&Path, &Path) -> io::Result<()>) -> io::Result<()> {
    rename(app, aside)?;
    if let Err(error) = rename(new, app) {
        if let Err(restore) = rename(aside, app) {
            tracing::error!(%restore, from = %aside.display(), to = %app.display(), "restoring the app bundle failed");
            return Err(io::Error::new(error.kind(), format!("{error}; the previous app is at {}: {restore}", aside.display())));
        }
        return Err(error);
    }
    Ok(())
}

pub struct Relauncher(Option<Child>);

impl Relauncher {
    pub fn start(app: &Path) -> Result<Self, Error> {
        const SCRIPT: &str = r#"i=0
while /bin/kill -0 "$1" 2>/dev/null; do
  i=$((i + 1)); [ "$i" -le 300 ] || exit 1
  /bin/sleep 0.2
done
exec /usr/bin/open "$2""#;
        Command::new("/bin/sh")
            .args(["-c", SCRIPT, "sh", &std::process::id().to_string()])
            .arg(app)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(|child| Self(Some(child)))
            .map_err(|e| Error::other(format!("/bin/sh: {e}")))
    }

    pub fn release(mut self) {
        self.0 = None;
    }
}

impl Drop for Relauncher {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(dir: &Path, name: &str, marker: &str) -> PathBuf {
        let app = dir.join(name);
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/marker"), marker).unwrap();
        app
    }

    fn marker(app: &Path) -> String {
        std::fs::read_to_string(app.join("Contents/MacOS/marker")).unwrap()
    }

    #[test]
    fn bundles_are_found_from_their_executable() {
        assert_eq!(bundle_of(Path::new("/Applications/MonoBox.app/Contents/MacOS/monobox")), Some("/Applications/MonoBox.app".into()));
        assert_eq!(bundle_of(Path::new("/Users/a/x/my box.app/Contents/MacOS/monobox")), Some("/Users/a/x/my box.app".into()));
        for exe in ["/Users/a/target/debug/monobox", "/Applications/monobox/Contents/MacOS/monobox", "/x.app/MacOS/monobox", "monobox"] {
            assert_eq!(bundle_of(Path::new(exe)), None, "{exe}");
        }
    }

    #[test]
    fn translocated_read_only_and_unwritable_bundles_are_not_replaced() {
        assert_eq!(replaceable(Path::new("/private/var/folders/x/AppTranslocation/1234/d/MonoBox.app")), Err(Unreplaceable::Translocated));
        assert_eq!(replaceable(Path::new("/System/Applications/Calculator.app")), Err(Unreplaceable::ReadOnlyVolume));
        let dir = tempfile::tempdir().unwrap();
        let app = bundle(dir.path(), "MonoBox.app", "old");
        assert_eq!(replaceable(&app), Ok(()));
        let mode = <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode;
        std::fs::set_permissions(dir.path(), mode(0o555)).unwrap();
        assert_eq!(replaceable(&app), Err(Unreplaceable::NotWritable));
        std::fs::set_permissions(dir.path(), mode(0o755)).unwrap();
        std::fs::set_permissions(&app, mode(0o555)).unwrap();
        assert_eq!(replaceable(&app), Err(Unreplaceable::NotWritable));
        std::fs::set_permissions(&app, mode(0o755)).unwrap();
    }

    fn signed_bundle(dir: &Path, name: &str, id: &str, version: &str) -> PathBuf {
        let app = dir.join(name);
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::copy("/usr/bin/true", app.join("Contents/MacOS/monobox")).unwrap();
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleExecutable</key><string>monobox</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
"#
        );
        std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();
        run(Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(&app)).unwrap();
        app
    }

    fn archive(dir: &Path, app: &Path) -> PathBuf {
        let archive = dir.join("update.tar.gz");
        run(Command::new("/usr/bin/tar").arg("-czf").arg(&archive).arg("-C").arg(app.parent().unwrap()).arg(app.file_name().unwrap())).unwrap();
        archive
    }

    fn version(app: &Path) -> String {
        plist_value(app, "CFBundleShortVersionString").unwrap()
    }

    fn only_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn an_update_archive_replaces_the_bundle_in_place() {
        let (build, install) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let next = signed_bundle(build.path(), ARCHIVED_APP, "dev.monobox.app", "1.3.0");
        let archive = archive(build.path(), &next);
        let app = signed_bundle(install.path(), "My Box.app", "dev.monobox.app", "1.2.0");
        stage(&app, &archive, "1.3.0".parse().unwrap()).unwrap().swap().unwrap();
        assert_eq!(version(&app), "1.3.0");
        run(Command::new("/usr/bin/codesign").args(["--verify", "--strict", "--deep"]).arg(&app)).unwrap();
        assert_eq!(only_entries(install.path()), ["My Box.app"], "no update folder or old bundle is left");
    }

    #[test]
    fn a_staged_update_dropped_before_the_swap_leaves_the_app_as_it_was() {
        let (build, install) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let next = signed_bundle(build.path(), ARCHIVED_APP, "dev.monobox.app", "1.3.0");
        let app = signed_bundle(install.path(), "MonoBox.app", "dev.monobox.app", "1.2.0");
        let staged = stage(&app, &archive(build.path(), &next), "1.3.0".parse().unwrap()).unwrap();
        assert_eq!(version(&staged.new_app()), "1.3.0");
        assert_eq!(version(&app), "1.2.0");
        drop(staged);
        assert_eq!(version(&app), "1.2.0");
        assert_eq!(only_entries(install.path()), ["MonoBox.app"]);
    }

    #[test]
    fn a_swap_that_fails_before_moving_anything_removes_the_update_folder() {
        let (build, install) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let next = signed_bundle(build.path(), ARCHIVED_APP, "dev.monobox.app", "1.3.0");
        let app = signed_bundle(install.path(), "MonoBox.app", "dev.monobox.app", "1.2.0");
        let staged = stage(&app, &archive(build.path(), &next), "1.3.0".parse().unwrap()).unwrap();
        let error = staged.swap_with(|_, _, _| Err(io::Error::from(io::ErrorKind::PermissionDenied))).unwrap_err();
        assert!(error.to_string().contains(&app.display().to_string()), "{error}");
        assert_eq!(version(&app), "1.2.0");
        assert_eq!(only_entries(install.path()), ["MonoBox.app"]);
    }

    #[test]
    fn a_bundle_that_does_not_check_out_leaves_the_app_as_it_was() {
        let (build, install) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let app = signed_bundle(install.path(), "MonoBox.app", "dev.monobox.app", "1.2.0");
        let cases: [(&str, &str, &str, bool); 4] = [
            ("wrong version", "dev.monobox.app", "1.3.1", false),
            ("other app", "com.example.other", "1.3.0", false),
            ("modified after signing", "dev.monobox.app", "1.3.0", true),
            ("archive without the bundle", "", "", false),
        ];
        for (case, id, bundle_version, tamper) in cases {
            let source = tempfile::tempdir_in(build.path()).unwrap();
            let next = if id.is_empty() {
                let other = source.path().join("other.app");
                std::fs::create_dir_all(other.join("Contents/MacOS")).unwrap();
                other
            } else {
                signed_bundle(source.path(), ARCHIVED_APP, id, bundle_version)
            };
            if tamper {
                std::fs::write(next.join("Contents/MacOS/monobox"), "#!/bin/sh\n").unwrap();
            }
            let error = stage(&app, &archive(source.path(), &next), "1.3.0".parse().unwrap()).err().expect(case);
            assert_eq!(version(&app), "1.2.0", "{case}: {error}");
            assert_eq!(only_entries(install.path()), ["MonoBox.app"], "{case}");
        }
        let error = stage(&app, &build.path().join("missing.tar.gz"), "1.3.0".parse().unwrap()).err().unwrap();
        assert!(error.to_string().contains("tar"), "{error}");
        assert_eq!(only_entries(install.path()), ["MonoBox.app"]);
    }

    #[test]
    fn a_swap_exchanges_the_bundles() {
        let dir = tempfile::tempdir().unwrap();
        let app = bundle(dir.path(), "MonoBox.app", "old");
        let stage = dir.path().join(".monobox-update-1");
        let new = bundle(&stage, ARCHIVED_APP, "new");
        swap(&new, &app, &stage.join("previous.app")).unwrap();
        assert_eq!((marker(&app), marker(&new)), ("new".into(), "old".into()));
    }

    #[test]
    fn a_failed_rename_puts_the_old_bundle_back() {
        let dir = tempfile::tempdir().unwrap();
        let app = bundle(dir.path(), "MonoBox.app", "old");
        let stage = dir.path().join(".stage");
        let new = bundle(&stage, ARCHIVED_APP, "new");
        let aside = stage.join("previous.app");
        let calls = std::cell::Cell::new(0);
        let failing_second = |from: &Path, to: &Path| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 { Err(io::Error::from(io::ErrorKind::PermissionDenied)) } else { std::fs::rename(from, to) }
        };
        let error = swap_by_renames(&new, &app, &aside, failing_second).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!((marker(&app), marker(&new)), ("old".into(), "new".into()));
        assert!(!aside.exists());

        swap_by_renames(&new, &app, &aside, |from, to| std::fs::rename(from, to)).unwrap();
        assert_eq!((marker(&app), marker(&aside)), ("new".into(), "old".into()));
    }

    #[test]
    fn a_failed_restore_keeps_the_old_bundle_where_the_error_says() {
        let (build, install) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let next = signed_bundle(build.path(), ARCHIVED_APP, "dev.monobox.app", "1.3.0");
        let app = signed_bundle(install.path(), "MonoBox.app", "dev.monobox.app", "1.2.0");
        let calls = std::cell::Cell::new(0);
        let only_first = |from: &Path, to: &Path| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 { std::fs::rename(from, to) } else { Err(io::Error::from(io::ErrorKind::PermissionDenied)) }
        };
        let staged = stage(&app, &archive(build.path(), &next), "1.3.0".parse().unwrap()).unwrap();
        let error = staged.swap_with(|new, app, aside| swap_by_renames(new, app, aside, only_first)).unwrap_err();
        let stage = install.path().join(only_entries(install.path()).into_iter().find(|name| name.starts_with(".monobox-update-")).expect("the update folder is kept"));
        assert!(error.to_string().contains(&stage.join("previous.app").display().to_string()), "{error}");
        assert_eq!(version(&stage.join("previous.app")), "1.2.0");
        assert!(!app.exists());
    }

    fn alive(pid: u32) -> bool {
        // SAFETY: Signal 0 checks process existence and permissions without delivering a signal.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    #[test]
    fn a_relauncher_dropped_before_release_is_killed() {
        let relauncher = Relauncher::start(Path::new("/nonexistent/MonoBox.app")).unwrap();
        let pid = relauncher.0.as_ref().unwrap().id();
        assert!(alive(pid), "it waits for this process");
        drop(relauncher);
        assert!(!alive(pid));
    }

    #[test]
    fn a_released_relauncher_keeps_waiting() {
        let relauncher = Relauncher::start(Path::new("/nonexistent/MonoBox.app")).unwrap();
        let pid = relauncher.0.as_ref().unwrap().id();
        relauncher.release();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(alive(pid));
        // SAFETY: This test's child is unreaped, so its PID cannot be reused.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    }

    #[test]
    fn a_failed_restore_says_where_the_old_bundle_is() {
        let dir = tempfile::tempdir().unwrap();
        let app = bundle(dir.path(), "MonoBox.app", "old");
        let aside = dir.path().join("previous.app");
        let calls = std::cell::Cell::new(0);
        let only_first = |from: &Path, to: &Path| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 { std::fs::rename(from, to) } else { Err(io::Error::from(io::ErrorKind::PermissionDenied)) }
        };
        let error = swap_by_renames(&dir.path().join("missing.app"), &app, &aside, only_first).unwrap_err();
        assert!(error.to_string().contains(&aside.display().to_string()), "{error}");
        assert_eq!(marker(&aside), "old");
    }
}
