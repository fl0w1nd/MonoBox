use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use chrono::{Datelike, Local, Timelike};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::{Check, Details, Diagnosis, Row};
use crate::format;

const CORE_LOG_FILES: usize = 2;

pub fn report(diagnosis: &Diagnosis, details: &Details, app_version: &str) -> String {
    let Some(reading) = &diagnosis.reading else { return String::new() };
    let heading = |text: &mut String, title: &str| *text += &format!("\n[{title}]\n");
    let rows = |text: &mut String, rows: &[Row]| rows.iter().for_each(|row| *text += &format!("{}: {}\n", row.label, row.text()));
    let mut text = format!(
        "MonoBox 网络诊断\n时间: {}\nMonoBox: {app_version}\n核心: {}\n系统: {} {}\n",
        format::date_time(reading.at),
        reading.monobox.core_version.as_deref().unwrap_or("—"),
        details.os,
        std::env::consts::ARCH,
    );
    heading(&mut text, "状态");
    rows(&mut text, &reading.status());
    heading(&mut text, "连通性");
    for check in Check::ALL {
        let outcome = diagnosis.checks.get(check).map_or_else(|| "未检测".to_owned(), |outcome| outcome.text());
        text += &format!("{}: {outcome}\n", check.title());
    }
    heading(&mut text, "当前网络");
    rows(&mut text, &reading.network());
    heading(&mut text, "MonoBox");
    rows(&mut text, &reading.monobox());
    text
}

pub fn full_report(diagnosis: &Diagnosis, details: &Details, app_version: &str) -> String {
    let mut text = report(diagnosis, details, app_version);
    for section in &details.sections {
        text += &format!("\n===== {} =====\n{}\n", section.title, section.text);
    }
    text
}

pub struct Export {
    pub report: String,
    pub details: Details,
    pub app_logs: PathBuf,
    pub helper_logs: PathBuf,
    pub recent_core_log: Option<String>,
}

impl Export {
    pub fn write(&self, path: &Path) -> io::Result<()> {
        let written = self.write_archive(File::create(path)?);
        if written.is_err() {
            let _ = std::fs::remove_file(path);
        }
        written
    }

    fn write_archive(&self, file: File) -> io::Result<()> {
        let now = Local::now();
        let modified = zip::DateTime::from_date_and_time(now.year() as u16, now.month() as u8, now.day() as u8, now.hour() as u8, now.minute() as u8, now.second() as u8).unwrap_or_default();
        let options = SimpleFileOptions::default().last_modified_time(modified);
        let mut zip = ZipWriter::new(file);
        zip.start_file("report.txt", options)?;
        zip.write_all(self.report.as_bytes())?;
        for section in &self.details.sections {
            zip.start_file(format!("system/{}.txt", section.file), options)?;
            writeln!(zip, "{}", section.text)?;
        }
        for (name, log) in daily(&self.app_logs, "app")? {
            zip.start_file(format!("logs/{name}"), options)?;
            io::copy(&mut File::open(log)?, &mut zip)?;
        }
        let helper = daily(&self.helper_logs, "helper")?;
        for (name, log) in &helper {
            zip.start_file(format!("logs/{name}"), options)?;
            copy_lines(log, &mut zip, |line| !from_core(line))?;
        }
        for name in ["install.log", "helper.stderr.log"] {
            let log = self.helper_logs.join(name);
            if log.metadata().is_ok_and(|m| m.len() > 0) {
                zip.start_file(format!("logs/{name}"), options)?;
                io::copy(&mut File::open(log)?, &mut zip)?;
            }
        }
        if let Some(recent) = &self.recent_core_log {
            let mut left = CORE_LOG_FILES;
            for (name, log) in helper.iter().rev() {
                if left == 0 {
                    break;
                }
                if !contains_core_line(log)? {
                    continue;
                }
                zip.start_file(format!("core/{}", name.replacen("helper", "core", 1)), options)?;
                copy_lines(log, &mut zip, from_core)?;
                left -= 1;
            }
            zip.start_file("core/recent.log", options)?;
            zip.write_all(recent.as_bytes())?;
        }
        zip.finish()?;
        Ok(())
    }
}

fn daily(dir: &Path, prefix: &str) -> io::Result<Vec<(String, PathBuf)>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut logs = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        let date = name.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('.')).and_then(|rest| rest.strip_suffix(".log"));
        if date.is_some_and(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()) {
            logs.push((name, entry.path()));
        }
    }
    logs.sort();
    Ok(logs)
}

fn from_core(line: &[u8]) -> bool {
    line.split(u8::is_ascii_whitespace).filter(|field| !field.is_empty()).nth(2) == Some(b"core:")
}

fn contains_core_line(log: &Path) -> io::Result<bool> {
    for line in BufReader::new(File::open(log)?).split(b'\n') {
        if from_core(&line?) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn copy_lines(log: &Path, to: &mut impl Write, keep: impl Fn(&[u8]) -> bool) -> io::Result<()> {
    let mut lines = BufReader::new(File::open(log)?);
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line)? > 0 {
        if keep(&line) {
            to.write_all(&line)?;
        }
        line.clear();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Read;

    use super::*;
    use crate::diagnostics::{MonoBox, Outcome, Reading, Section, System};

    const HELPER: &str = "2026-12-11T15:37:54.648084Z  INFO helperd: core: started\n";
    const CORE: &str = "2026-12-11T15:37:54.648084Z  INFO core: INFO[0000] dns: exchanged example.com pid=7\n";
    const PANIC: &str = "2026-12-11T15:37:55.000000Z ERROR helperd: panic\n   0: std::backtrace\n";

    fn export(app: &Path, helper: &Path, recent: Option<&str>) -> Export {
        let details = Details { os: "macOS".into(), sections: vec![Section { title: "路由表", file: "routes", text: "default".into() }] };
        Export { report: "report".into(), details, app_logs: app.into(), helper_logs: helper.into(), recent_core_log: recent.map(str::to_owned) }
    }

    fn unpack(path: &Path) -> BTreeMap<String, String> {
        let mut zip = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut file = zip.by_index(i).unwrap();
                let mut text = String::new();
                file.read_to_string(&mut text).unwrap();
                (file.name().unwrap().into_owned(), text)
            })
            .collect()
    }

    #[test]
    fn core_output_leaves_the_helper_log_and_is_added_only_on_request() {
        let (app, helper, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let write = |dir: &tempfile::TempDir, name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        write(&app, "app.2026-12-11.log", "app\n");
        write(&app, "last-panic.txt", "panic");
        write(&app, "app.latest.log", "other");
        for day in ["09", "10", "11"] {
            write(&helper, &format!("helper.2026-12-{day}.log"), &[HELPER, CORE, PANIC].concat());
        }
        write(&helper, "helper.2026-12-12.log", HELPER);
        write(&helper, "helper.stderr.log", "");
        write(&helper, "install.log", "installed\n");

        let path = out.path().join("without.zip");
        export(app.path(), helper.path(), None).write(&path).unwrap();
        let files = unpack(&path);
        let names: Vec<&str> = files.keys().map(String::as_str).collect();
        assert_eq!(names, [
            "logs/app.2026-12-11.log", "logs/helper.2026-12-09.log", "logs/helper.2026-12-10.log", "logs/helper.2026-12-11.log",
            "logs/helper.2026-12-12.log", "logs/install.log", "report.txt", "system/routes.txt",
        ]);
        assert_eq!(files["logs/helper.2026-12-11.log"], [HELPER, PANIC].concat());
        assert!(files.values().all(|text| !text.contains("example.com")));

        let path = out.path().join("with.zip");
        export(app.path(), helper.path(), Some("recent example.com\n")).write(&path).unwrap();
        let files = unpack(&path);
        let core: Vec<&str> = files.keys().map(String::as_str).filter(|name| name.starts_with("core/")).collect();
        assert_eq!(core, ["core/core.2026-12-10.log", "core/core.2026-12-11.log", "core/recent.log"]);
        assert_eq!(files["core/core.2026-12-11.log"], CORE);
    }

    #[test]
    fn missing_logs_are_left_out_and_an_unwritable_target_is_not_removed() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let path = dir.path().join("diagnostics.zip");
        export(&missing, &missing, None).write(&path).unwrap();
        assert_eq!(unpack(&path).keys().collect::<Vec<_>>(), ["report.txt", "system/routes.txt"]);

        let directory = dir.path().join("directory.zip");
        std::fs::create_dir(&directory).unwrap();
        assert!(export(&missing, &missing, None).write(&directory).is_err());
        assert!(directory.is_dir());
    }

    #[test]
    fn a_failed_export_leaves_no_partial_archive() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(logs.join("helper.2026-12-11.log")).unwrap();
        let path = dir.path().join("diagnostics.zip");
        assert!(export(&logs, &logs, None).write(&path).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn the_report_covers_every_group() {
        let details = Details { os: "macOS 27.0".into(), sections: vec![Section { title: "路由表", file: "routes", text: "default".into() }] };
        let mut diagnosis = Diagnosis { reading: Some(Reading { at: 0, monobox: MonoBox { core_version: Some("1.14.0".into()), ..Default::default() }, system: System::default() }), ..Default::default() };
        diagnosis.checks.set(Check::Direct, Outcome::Timeout);
        diagnosis.checks.set(Check::Proxy, Outcome::Unavailable);
        let text = full_report(&diagnosis, &details, "0.0.6");
        for part in ["MonoBox: 0.0.6", "核心: 1.14.0", "macOS 27.0", "系统代理: 未设置", "网关: 未检测", "直连: 超时\n代理: —\n", "[MonoBox]\n核心: —\n", "虚拟网卡: —", "===== 路由表 =====\ndefault"] {
            assert!(text.contains(part), "{part}\n{text}");
        }
    }
}
