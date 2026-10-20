//! The real core: the pinned sing-box binary as a child of helperd.
//!
//! The child stays in helperd's process group (no setsid / process_group), so launchd kills it
//! together with helperd (docs/research/macos-experiments.md §3). Its stderr is kept as a short
//! tail for exit reports; the full log goes through `tracing` and, once running, the API.

use std::collections::VecDeque;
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

impl SingBox {
    async fn write_config(&self, name: &str, config: &str) -> Result<PathBuf, String> {
        let path = self.work_dir.join(name);
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true).mode(0o600);
        let mut file = options.open(&path).await.map_err(|e| format!("write {}: {e}", path.display()))?;
        tokio::io::AsyncWriteExt::write_all(&mut file, config.as_bytes())
            .await
            .map_err(|e| format!("write {}: {e}", path.display()))?;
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
        command
    }
}

impl CoreLauncher for SingBox {
    type Process = SingBoxProcess;

    async fn check(&self, runtime_config: &str) -> Result<(), String> {
        let path = self.write_config("check.json", runtime_config).await?;
        let output = self.command("check", &path).stdout(Stdio::piped()).stderr(Stdio::piped()).output();
        let output = tokio::time::timeout(CHECK_TIMEOUT, output)
            .await
            .map_err(|_| "sing-box check timed out".to_owned())?
            .map_err(|e| format!("run {}: {e}", self.binary.display()))?;
        let _ = tokio::fs::remove_file(&path).await;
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
            .map_err(|e| format!("spawn {}: {e}", self.binary.display()))?;
        let pid = child.id().ok_or("child exited immediately")?;
        let tail = Arc::new(Mutex::new(VecDeque::new()));
        let readers = [
            child.stdout.take().map(|out| tokio::spawn(read_lines(out, pid, tail.clone()))),
            child.stderr.take().map(|err| tokio::spawn(read_lines(err, pid, tail.clone()))),
        ];
        tracing::info!(pid, "core started");
        Ok(SingBoxProcess { child, pid, tail, readers, exit: None })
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
                use std::os::unix::process::ExitStatusExt;
                ExitInfo { code: status.code(), signal: status.signal(), stderr_tail: tail }
            }
            Err(e) => ExitInfo { code: None, signal: None, stderr_tail: format!("wait failed: {e}\n{tail}") },
        };
        tracing::info!(pid = self.pid, ?exit.code, ?exit.signal, "core exited");
        self.exit = Some(exit.clone());
        exit
    }

    fn terminate(&mut self) {
        if self.exit.is_none() {
            // SAFETY: plain kill(2) on our own unreaped child, so the PID cannot be reused yet.
            unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGTERM) };
        }
    }

    fn kill(&mut self) {
        let _ = self.child.start_kill();
    }
}
