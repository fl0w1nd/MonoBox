//! Daily logs shared by the GUI and helperd, reopened when the output path disappears.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use time::{OffsetDateTime, macros::format_description};
use tracing_appender::rolling::{Builder, RollingFileAppender, Rotation};
use tracing_subscriber::fmt::MakeWriter;

/// UTC daily rotation with seven files retained, using `<prefix>.YYYY-MM-DD.log`.
pub struct Daily {
    state: Mutex<State>,
}

struct State {
    dir: PathBuf,
    prefix: String,
    rotation: Rotation,
    appender: Option<RollingFileAppender>,
    opened_path: Option<PathBuf>,
}

impl Daily {
    pub fn new(dir: impl AsRef<Path>, prefix: &str) -> io::Result<Self> {
        Self::with_rotation(dir.as_ref(), prefix, Rotation::DAILY)
    }

    fn with_rotation(dir: &Path, prefix: &str, rotation: Rotation) -> io::Result<Self> {
        let mut state = State {
            dir: dir.to_owned(),
            prefix: prefix.to_owned(),
            rotation,
            appender: None,
            opened_path: None,
        };
        state.open()?;
        Ok(Self { state: Mutex::new(state) })
    }
}

impl State {
    fn open(&mut self) -> io::Result<()> {
        // Close the deleted handle before recreating its path on Windows.
        self.appender = None;
        std::fs::create_dir_all(&self.dir)?;
        self.appender = Some(
            Builder::new()
                .rotation(self.rotation.clone())
                .filename_prefix(&self.prefix)
                .filename_suffix("log")
                .build(&self.dir)
                .map_err(io::Error::other)?,
        );
        if let Err(error) = self.prune() {
            eprintln!("failed to prune old log files: {error}");
        }
        self.opened_path = Some(self.path());
        Ok(())
    }

    fn prune(&self) -> io::Result<()> {
        let prefix = format!("{}.", self.prefix);
        let mut logs = Vec::new();
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(date) = name.to_str().and_then(|name| name.strip_prefix(&prefix)).and_then(|name| name.strip_suffix(".log")) else { continue };
            let dated = if self.rotation == Rotation::MINUTELY {
                date.len() == 16 && time::PrimitiveDateTime::parse(date, format_description!("[year]-[month]-[day]-[hour]-[minute]")).is_ok()
            } else {
                date.len() == 10 && time::Date::parse(date, format_description!("[year]-[month]-[day]")).is_ok()
            };
            if dated && entry.file_type()?.is_file() {
                logs.push(entry.path());
            }
        }
        logs.sort();
        let excess = logs.len().saturating_sub(7);
        for path in logs.into_iter().take(excess) {
            std::fs::remove_file(path)?;
        }
        Ok(())
    }

    fn path(&self) -> PathBuf {
        let format = if self.rotation == Rotation::MINUTELY {
            format_description!("[year]-[month]-[day]-[hour]-[minute]")
        } else {
            format_description!("[year]-[month]-[day]")
        };
        let date = OffsetDateTime::now_utc().format(format).expect("log date format");
        self.dir.join(format!("{}.{date}.log", self.prefix))
    }
}

/// Holds the output lock for one tracing event.
pub struct Writer<'a>(MutexGuard<'a, State>);

impl<'a> MakeWriter<'a> for Daily {
    type Writer = Writer<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        Writer(self.state.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl Write for Writer<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let path = self.0.path();
        if self.0.appender.is_none() || self.0.opened_path.as_ref() != Some(&path) || !path.try_exists().unwrap_or(false) {
            self.0.open()?;
        }
        self.0.appender.as_mut().expect("opened log").write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.0.appender.as_mut() {
            Some(appender) => appender.flush(),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use super::*;

    fn path(log: &Daily) -> PathBuf {
        log.state.lock().unwrap().path()
    }

    fn write(log: &Daily, text: &str) {
        log.make_writer().write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn deleted_logs_are_recreated_on_the_next_write() {
        for prefix in ["app", "helper"] {
            let dir = tempfile::tempdir().unwrap();
            let log = Daily::new(dir.path(), prefix).unwrap();
            write(&log, "before\n");
            let file = path(&log);
            fs::remove_file(&file).unwrap();
            write(&log, "after\n");
            write(&log, "continued\n");
            assert_eq!(fs::read_to_string(file).unwrap(), "after\ncontinued\n");
        }
    }

    #[test]
    fn moved_logs_are_recreated_without_writing_to_the_moved_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = Daily::new(dir.path().join("logs"), "helper").unwrap();
        write(&log, "before\n");
        let file = path(&log);
        let moved = dir.path().join("moved.log");
        fs::rename(&file, &moved).unwrap();
        write(&log, "after\n");
        assert_eq!(fs::read_to_string(file).unwrap(), "after\n");
        assert_eq!(fs::read_to_string(moved).unwrap(), "before\n");
    }

    #[test]
    fn existing_logs_are_appended() {
        let dir = tempfile::tempdir().unwrap();
        let log = Daily::new(dir.path(), "app").unwrap();
        let file = path(&log);
        assert!(file.file_name().unwrap().to_str().unwrap().starts_with("app.20"));
        assert_eq!(file.file_name().unwrap().len(), "app.2026-10-30.log".len());
        write(&log, "first\n");
        drop(log);
        let log = Daily::new(dir.path(), "app").unwrap();
        write(&log, "second\n");
        assert_eq!(fs::read_to_string(file).unwrap(), "first\nsecond\n");
    }

    #[test]
    fn reopening_keeps_seven_daily_logs_and_preserves_stderr() {
        let dir = tempfile::tempdir().unwrap();
        for day in 1..=8 {
            fs::write(dir.path().join(format!("helper.2000-01-{day:02}.log")), "old\n").unwrap();
        }
        let others = ["helper.stderr.log", "helper.invalid.log", "helper.2000-99-99.log", "install.log", "last-panic.txt", "app.2000-01-01.log"];
        for file in others {
            fs::write(dir.path().join(file), file).unwrap();
        }
        let log = Daily::new(dir.path(), "helper").unwrap();
        let count = || {
            fs::read_dir(dir.path())
                .unwrap()
                .count()
        };
        assert_eq!(count(), 7 + others.len());
        assert!(!dir.path().join("helper.2000-01-01.log").exists());
        assert!(!dir.path().join("helper.2000-01-02.log").exists());
        for day in 3..=8 {
            assert_eq!(fs::read_to_string(dir.path().join(format!("helper.2000-01-{day:02}.log"))).unwrap(), "old\n");
        }
        fs::remove_file(path(&log)).unwrap();
        write(&log, "after\n");
        assert_eq!(count(), 7 + others.len());
        for file in others {
            assert_eq!(fs::read_to_string(dir.path().join(file)).unwrap(), file);
        }
    }

    #[test]
    fn a_failed_path_check_is_retried() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let log = Daily::new(&logs, "app").unwrap();
        let file = path(&log);
        fs::remove_file(&file).unwrap();
        let moved = dir.path().join("moved");
        fs::rename(&logs, &moved).unwrap();
        fs::write(&logs, "blocked").unwrap();
        assert!(log.make_writer().write_all(b"failed\n").is_err());
        fs::remove_file(&logs).unwrap();
        fs::rename(&moved, &logs).unwrap();
        write(&log, "recovered\n");
        assert_eq!(fs::read_to_string(file).unwrap(), "recovered\n");
    }

    #[test]
    #[ignore = "waits for the next minute boundary"]
    fn rotation_keeps_seven_logs_after_reopening() {
        let dir = tempfile::tempdir().unwrap();
        for minute in 0..6 {
            fs::write(dir.path().join(format!("app.2000-01-01-00-{minute:02}.log")), "old\n").unwrap();
        }
        let log = Daily::with_rotation(dir.path(), "app", Rotation::MINUTELY).unwrap();
        let before = path(&log);
        fs::remove_file(&before).unwrap();
        write(&log, "reopened\n");
        let start = Instant::now();
        while path(&log) == before {
            assert!(start.elapsed() < Duration::from_secs(65), "log rotation boundary");
            std::thread::sleep(Duration::from_millis(50));
        }
        write(&log, "rotated\n");
        assert_eq!(fs::read_to_string(before).unwrap(), "reopened\n");
        assert_eq!(fs::read_to_string(path(&log)).unwrap(), "rotated\n");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 7);
    }
}
