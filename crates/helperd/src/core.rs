//! The real core: the pinned sing-box binary as a child of helperd.
//!
//! On macOS the child stays in helperd's process group (no setsid / process_group), so launchd
//! kills it together with helperd. On Windows it runs in a job object of its own with
//! KILL_ON_JOB_CLOSE, which helperd holds: the system ends the core when helperd's handle closes,
//! however helperd exits. Its output is kept as a short tail for exit reports, or from the Go
//! runtime's crash header on once one appears; the full log goes through `tracing` and, once
//! running, the API.

use std::collections::VecDeque;
#[cfg(target_os = "macos")]
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lifecycle::supervisor::{ApiEndpoint, CoreLauncher, CoreProcess, ExitInfo};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const TAIL_LINES: usize = 20;
/// Cap on what is kept from a crash header on: the message and the crashing goroutine come first.
const CRASH_BYTES: usize = 16 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

pub struct SingBox {
    /// The installed, root-owned binary.
    pub binary: PathBuf,
    /// Core working directory; runtime configs are written here too (root-only in production).
    pub work_dir: PathBuf,
}

struct CheckFile(PathBuf);

impl Drop for CheckFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl SingBox {
    async fn write_config(&self, name: &str, config: &str) -> Result<PathBuf, String> {
        let path = self.work_dir.join(name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(target_os = "macos")]
        options.mode(0o600);
        let file = options.open(&path).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        let mut file = tokio::fs::File::from_std(file);
        // The write is done once flushed, before the core reads the file.
        let written = async {
            tokio::io::AsyncWriteExt::write_all(&mut file, config.as_bytes()).await?;
            tokio::io::AsyncWriteExt::flush(&mut file).await
        };
        written.await.map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        Ok(path)
    }

    fn command(&self, subcommand: &str, config: &PathBuf) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .arg(subcommand)
            .arg("-c")
            .arg(config)
            .arg("-D")
            .arg(&self.work_dir)
            .arg("--disable-color")
            .current_dir(&self.work_dir)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
            command.creation_flags(if subcommand == "run" { CREATE_NEW_PROCESS_GROUP } else { CREATE_NO_WINDOW });
        }
        command
    }
}

impl CoreLauncher for SingBox {
    type Process = SingBoxProcess;

    async fn check(&self, runtime_config: &str, stop: oneshot::Receiver<()>) -> Result<(), String> {
        let _file = CheckFile(self.work_dir.join("check.json"));
        let path = self.write_config("check.json", runtime_config).await?;
        let failed = |e: std::io::Error| format!("failed to run {}: {e}", self.binary.display());
        let mut child = self.command("check", &path).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(failed)?;
        let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let output = async {
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            let (status, _, _) = tokio::try_join!(child.wait(), out.read_to_end(&mut stdout), err.read_to_end(&mut stderr))?;
            Ok(std::process::Output { status, stdout, stderr })
        };
        let ended = tokio::select! {
            output = tokio::time::timeout(CHECK_TIMEOUT, output) => match output {
                Ok(output) => output.map_err(failed),
                Err(_) => Err("timed out".to_owned()),
            },
            _ = stop => Err("stopped".to_owned()),
        };
        let output = match ended {
            Ok(output) => output,
            Err(message) => {
                // Waits for the exit, so the process no longer holds its files.
                let _ = child.kill().await;
                return Err(message);
            }
        };
        if output.status.success() {
            return Ok(());
        }
        Err(singbox_config::check_error(&output))
    }

    async fn spawn(&self, runtime_config: &str) -> Result<SingBoxProcess, String> {
        let path = self.write_config("config.json", runtime_config).await?;
        let mut child = self
            .command("run", &path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to start {}: {e}", self.binary.display()))?;
        let pid = child.id().ok_or("the core exited")?;
        #[cfg(windows)]
        let job = match job::Job::bind(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.start_kill();
                return Err(format!("failed to add the core to a job object: {error}"));
            }
        };
        let tail = Arc::new(Mutex::new(Tail::default()));
        let readers = [
            child.stdout.take().map(|out| tokio::spawn(read_lines(out, pid, tail.clone()))),
            child.stderr.take().map(|err| tokio::spawn(read_lines(err, pid, tail.clone()))),
        ];
        tracing::info!(pid, "core started");
        Ok(SingBoxProcess {
            child,
            pid,
            tail,
            readers,
            exit: None,
            #[cfg(windows)]
            _job: job,
        })
    }

    async fn probe(&self, endpoint: &ApiEndpoint) -> Result<String, String> {
        let version = core_client::version(endpoint.port, &endpoint.secret, PROBE_TIMEOUT)
            .await
            .map_err(|e| e.to_string())?;
        Ok(version.version)
    }
}

/// Forwards core output to tracing and keeps its tail.
async fn read_lines(stream: impl AsyncRead + Unpin, pid: u32, tail: Arc<Mutex<Tail>>) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        tracing::info!(target: "core", pid, "{line}");
        tail.lock().unwrap().push(line);
    }
}

/// The last lines of core output. From a Go runtime crash header on, the lines stop rolling and
/// everything after the header is kept up to [`CRASH_BYTES`], so the panic message survives the
/// stack that follows it.
#[derive(Default)]
struct Tail {
    lines: VecDeque<String>,
    /// Bytes kept from the crash header on; `None` before one.
    crash: Option<usize>,
}

impl Tail {
    fn push(&mut self, line: String) {
        match &mut self.crash {
            None if crash_header(&line) => self.crash = Some(line.len()),
            None if self.lines.len() == TAIL_LINES => _ = self.lines.pop_front(),
            None => {}
            Some(bytes) if *bytes >= CRASH_BYTES => return,
            Some(bytes) => *bytes += line.len() + 1,
        }
        self.lines.push_back(line);
    }

    fn text(&self) -> String {
        self.lines.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
    }
}

/// The first line of a Go runtime crash report: `panic: …`, `fatal error: …`, or a signal the
/// runtime does not turn into a panic (`SIGSEGV: segmentation violation`).
fn crash_header(line: &str) -> bool {
    if line.starts_with("panic: ") || line.starts_with("fatal error: ") {
        return true;
    }
    line.strip_prefix("SIG")
        .and_then(|rest| rest.split_once(": "))
        .is_some_and(|(name, _)| !name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase()))
}

pub struct SingBoxProcess {
    child: Child,
    pid: u32,
    tail: Arc<Mutex<Tail>>,
    readers: [Option<JoinHandle<()>>; 2],
    exit: Option<ExitInfo>,
    #[cfg(windows)]
    _job: job::Job,
}

impl CoreProcess for SingBoxProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    async fn wait(&mut self) -> ExitInfo {
        if let Some(exit) = &self.exit {
            return exit.clone();
        }
        // Child::wait is cancel-safe; everything after it runs to completion in one poll chain.
        let status = self.child.wait().await;
        // Let the readers drain what the core printed last.
        for reader in self.readers.iter_mut().filter_map(Option::take) {
            let _ = tokio::time::timeout(Duration::from_millis(500), reader).await;
        }
        let tail = self.tail.lock().unwrap().text();
        let exit = match status {
            Ok(status) => {
                #[cfg(target_os = "macos")]
                let signal = std::os::unix::process::ExitStatusExt::signal(&status);
                #[cfg(windows)]
                let signal = None;
                ExitInfo { code: status.code(), signal, process_output_excerpt: tail }
            }
            Err(e) => ExitInfo { code: None, signal: None, process_output_excerpt: format!("failed to get the core's exit status: {e}\n{tail}") },
        };
        tracing::info!(pid = self.pid, ?exit.code, ?exit.signal, "core exited");
        self.exit = Some(exit.clone());
        exit
    }

    /// SIGTERM on macOS; a separate helper sends Ctrl+Break on Windows.
    fn terminate(&mut self) {
        #[cfg(target_os = "macos")]
        if self.exit.is_none() {
            // SAFETY: plain kill(2) on our own unreaped child, so the PID cannot be reused yet.
            unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGTERM) };
        }
        #[cfg(windows)]
        if self.exit.is_none() {
            tokio::spawn(request_ctrl_break(self.pid));
        }
    }

    fn kill(&mut self) {
        let _ = self.child.start_kill();
    }
}

#[cfg(windows)]
async fn request_ctrl_break(pid: u32) {
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let result = async {
        let helper = std::env::current_exe().map_err(|e| format!("failed to get the executable path: {e}"))?;
        let output = Command::new(helper)
            .arg("ctrl-break")
            .arg(pid.to_string())
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(2), output)
            .await
            .map_err(|_| "ctrl-break timed out".to_owned())?
            .map_err(|e| format!("failed to run ctrl-break: {e}"))?;
        if !output.status.success() {
            return Err(format!("ctrl-break exited with {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(pid, %error, "Ctrl+Break request failed");
    }
}

#[cfg(windows)]
mod job {
    use std::io;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    /// A job holding one core; closing it ends the core.
    pub struct Job(HANDLE);

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for Job {}

    impl Job {
        pub fn bind(child: &tokio::process::Child) -> io::Result<Self> {
            let process = child.raw_handle().ok_or_else(|| io::Error::other("the core exited"))?;
            // SAFETY: plain kernel32 calls on handles this process owns; the job handle is closed
            // by Drop and the process handle stays with `child`.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Self(job);
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const _,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                ) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                if AssignProcessToJobObject(job.0, process as HANDLE) == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(job)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateJobObjectW and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tail_tests {
    use super::*;

    fn tail(lines: impl IntoIterator<Item = String>) -> String {
        let mut tail = Tail::default();
        lines.into_iter().for_each(|line| tail.push(line));
        tail.text()
    }

    #[test]
    fn rolls_the_last_lines() {
        let text = tail((0..30).map(|i| format!("line {i}")));
        assert_eq!(text.lines().count(), TAIL_LINES);
        assert!(text.starts_with("line 10\n") && text.ends_with("line 29"));
    }

    #[test]
    fn keeps_a_panic_message_ahead_of_its_stack() {
        let log = (0..25).map(|i| format!("log {i}"));
        let report = ["panic: runtime error: index out of range [3] with length 3".to_owned(), String::new()]
            .into_iter()
            .chain((0..60).map(|i| format!("\tframe {i}")));
        let text = tail(log.chain(report));
        assert!(text.starts_with("log 5\n"), "the lines before the header stay as context");
        assert!(text.contains("\npanic: runtime error"));
        assert!(text.ends_with("\tframe 59"));
    }

    #[test]
    fn caps_a_long_report_at_its_start() {
        let header = std::iter::once("fatal error: concurrent map writes".to_owned());
        let report = header.chain((0..10_000).map(|i| format!("goroutine {i} [select]:")));
        let text = tail(report);
        assert!(text.starts_with("fatal error: concurrent map writes\n"));
        assert!(text.len() <= CRASH_BYTES + 64);
        assert!(text.contains("goroutine 0 ") && !text.contains("goroutine 9999 "));
    }

    #[test]
    fn recognizes_crash_headers() {
        assert!(crash_header("panic: boom"));
        assert!(crash_header("fatal error: out of memory"));
        assert!(crash_header("SIGSEGV: segmentation violation"));
        assert!(crash_header("SIGABRT: abort"));
        assert!(!crash_header("[signal SIGSEGV: segmentation violation code=0x2 addr=0x0 pc=0x0]"));
        assert!(!crash_header("+0800 2026-01-01 00:00:00 ERROR panic: recovered"));
        assert!(!crash_header("SIG: nothing"));
        assert!(!crash_header("SIGNAL received: hup"));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn slow_checker(dir: &std::path::Path) -> SingBox {
        let binary = dir.join("checker");
        std::fs::write(&binary, "#!/bin/sh\n: > \"$5/ready\"\nexec /bin/sleep 60\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        SingBox { binary, work_dir: dir.to_owned() }
    }

    async fn ready(dir: &std::path::Path) {
        tokio::time::timeout(Duration::from_secs(3), async {
            while !dir.join("ready").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.unwrap();
        assert!(dir.join("check.json").exists());
    }

    #[tokio::test]
    async fn timed_out_check_removes_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let core = slow_checker(dir.path());
        let (_stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move { core.check("{\"secret\":\"private\"}", stopped).await });
        ready(dir.path()).await;
        tokio::time::pause();
        tokio::time::advance(CHECK_TIMEOUT).await;
        assert_eq!(task.await.unwrap(), Err("timed out".into()));
        assert!(!dir.path().join("check.json").exists());
    }

    #[tokio::test]
    async fn stopped_check_ends_and_removes_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let core = slow_checker(dir.path());
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move { core.check("{\"secret\":\"private\"}", stopped).await });
        ready(dir.path()).await;
        stop.send(()).unwrap();
        assert_eq!(task.await.unwrap(), Err("stopped".into()));
        assert!(!dir.path().join("check.json").exists());
    }

    #[tokio::test]
    async fn cancelled_check_removes_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let core = slow_checker(dir.path());
        let (_stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move { core.check("{\"secret\":\"private\"}", stopped).await });
        ready(dir.path()).await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(!dir.path().join("check.json").exists());
    }

    #[tokio::test]
    async fn failed_check_execution_removes_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let core = SingBox { binary: dir.path().join("missing"), work_dir: dir.path().to_owned() };
        let (_stop, stopped) = oneshot::channel();
        assert!(core.check("{}", stopped).await.unwrap_err().starts_with("failed to run "));
        assert!(!dir.path().join("check.json").exists());
    }
}
