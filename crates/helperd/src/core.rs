//! The real core: the pinned sing-box binary as a child of helperd.
//!
//! On macOS the child stays in helperd's process group (no setsid / process_group), so launchd
//! kills it together with helperd. On Windows it runs in a job object of its own with
//! KILL_ON_JOB_CLOSE, which helperd holds: the system ends the core when helperd's handle closes,
//! however helperd exits. Its stderr is kept as a short tail for exit reports; the full log goes
//! through `tracing` and, once running, the API.

use std::collections::VecDeque;
#[cfg(target_os = "macos")]
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lifecycle::supervisor::{ApiEndpoint, CoreLauncher, CoreProcess, ExitInfo};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

const STDERR_TAIL_LINES: usize = 20;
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
        let file = options.open(&path).map_err(|e| format!("写入失败：{}：{e}", path.display()))?;
        let mut file = tokio::fs::File::from_std(file);
        tokio::io::AsyncWriteExt::write_all(&mut file, config.as_bytes())
            .await
            .map_err(|e| format!("写入失败：{}：{e}", path.display()))?;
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

    async fn check(&self, runtime_config: &str) -> Result<(), String> {
        let _file = CheckFile(self.work_dir.join("check.json"));
        let path = self.write_config("check.json", runtime_config).await?;
        let output = self.command("check", &path).stdout(Stdio::piped()).stderr(Stdio::piped()).output();
        let output = tokio::time::timeout(CHECK_TIMEOUT, output)
            .await
            .map_err(|_| "配置校验超时".to_owned())?
            .map_err(|e| format!("执行失败：{}：{e}", self.binary.display()))?;
        if output.status.success() {
            return Ok(());
        }
        let mut message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if message.is_empty() {
            message = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        }
        Err(message)
    }

    async fn spawn(&self, runtime_config: &str) -> Result<SingBoxProcess, String> {
        let path = self.write_config("running.json", runtime_config).await?;
        let mut child = self
            .command("run", &path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("启动失败：{}：{e}", self.binary.display()))?;
        let pid = child.id().ok_or("核心已退出")?;
        #[cfg(windows)]
        let job = match job::Job::bind(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.start_kill();
                return Err(format!("核心放入 job object 失败：{error}"));
            }
        };
        let tail = Arc::new(Mutex::new(VecDeque::new()));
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

/// Forwards core output to tracing and keeps the last lines.
async fn read_lines(stream: impl AsyncRead + Unpin, pid: u32, tail: Arc<Mutex<VecDeque<String>>>) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        tracing::info!(target: "core", pid, "{line}");
        let mut tail = tail.lock().unwrap();
        if tail.len() == STDERR_TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(line);
    }
}

pub struct SingBoxProcess {
    child: Child,
    pid: u32,
    tail: Arc<Mutex<VecDeque<String>>>,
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
        let tail = self.tail.lock().unwrap().iter().cloned().collect::<Vec<_>>().join("\n");
        let exit = match status {
            Ok(status) => {
                #[cfg(target_os = "macos")]
                let signal = std::os::unix::process::ExitStatusExt::signal(&status);
                #[cfg(windows)]
                let signal = None;
                ExitInfo { code: status.code(), signal, stderr_tail: tail }
            }
            Err(e) => ExitInfo { code: None, signal: None, stderr_tail: format!("核心退出状态获取失败：{e}\n{tail}") },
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
        let helper = std::env::current_exe().map_err(|e| format!("获取程序路径失败：{e}"))?;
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
            .map_err(|_| "发送 Ctrl+Break 超时".to_owned())?
            .map_err(|e| format!("执行 ctrl-break 失败：{e}"))?;
        if !output.status.success() {
            return Err(format!("ctrl-break 退出状态 {}：{}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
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
            let process = child.raw_handle().ok_or_else(|| io::Error::other("核心已退出"))?;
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
        let task = tokio::spawn(async move { core.check("{\"secret\":\"private\"}").await });
        ready(dir.path()).await;
        tokio::time::pause();
        tokio::time::advance(CHECK_TIMEOUT).await;
        assert_eq!(task.await.unwrap(), Err("配置校验超时".into()));
        assert!(!dir.path().join("check.json").exists());
    }

    #[tokio::test]
    async fn cancelled_check_removes_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let core = slow_checker(dir.path());
        let task = tokio::spawn(async move { core.check("{\"secret\":\"private\"}").await });
        ready(dir.path()).await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(!dir.path().join("check.json").exists());
    }

    #[tokio::test]
    async fn failed_check_execution_removes_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let core = SingBox { binary: dir.path().join("missing"), work_dir: dir.path().to_owned() };
        assert!(core.check("{}").await.unwrap_err().starts_with("执行失败："));
        assert!(!dir.path().join("check.json").exists());
    }
}
