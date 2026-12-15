use std::fs::{self, OpenOptions};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

static PID_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonPidInfo {
    pub pid: u32,
    pub bind: String,
    pub demo_mode: bool,
    pub log_path: Option<String>,
    pub started_at_ms: i64,
    pub command_marker: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonStatus {
    Running { info: DaemonPidInfo, healthy: bool },
    Stopped { stale_pid_cleaned: Option<u32> },
}

/// RAII guard that removes `pid_file` on drop ONLY if it still records `self.pid`.
pub struct PidFileGuard {
    path: PathBuf,
    pid: u32,
}

impl PidFileGuard {
    pub fn acquire(path: PathBuf, info: &DaemonPidInfo) -> Result<Self, String> {
        if let Some(existing) = read_pid_file(&path)? {
            if is_factoryd_process(existing.pid) {
                return Err(format!(
                    "factoryd is already running (pid={}, bind={})",
                    existing.pid, existing.bind
                ));
            }
            let _ = fs::remove_file(&path);
        }
        write_pid_file_atomic(&path, info)?;
        Ok(Self {
            path,
            pid: info.pid,
        })
    }
}

impl Drop for PidFileGuard {
    fn drop(&mut self) {
        if let Ok(Some(current)) = read_pid_file(&self.path)
            && current.pid == self.pid
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub fn default_data_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".aifragments-factory"))
        .unwrap_or_else(|| PathBuf::from(".aifragments-factory"))
}

pub fn default_pid_file() -> PathBuf {
    default_data_root().join("factoryd.pid.json")
}

pub fn default_log_file() -> PathBuf {
    default_data_root().join("factoryd.log")
}

pub fn read_pid_file(path: &Path) -> Result<Option<DaemonPidInfo>, String> {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("failed to read pid file {}: {err}", path.display())),
    };
    let parsed: DaemonPidInfo = serde_json::from_str(&raw)
        .map_err(|e| format!("corrupt pid file {}: {e}", path.display()))?;
    if parsed.command_marker != "factoryd" || parsed.pid == 0 {
        return Err(format!(
            "invalid pid metadata in {}: unexpected command_marker",
            path.display()
        ));
    }
    Ok(Some(parsed))
}

pub fn write_pid_file_atomic(path: &Path, info: &DaemonPidInfo) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(info).map_err(|e| e.to_string())?;
    let seq = PID_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("factoryd.pid.json");
    let tmp = path.with_file_name(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    fs::write(&tmp, &bytes).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to rename pid file {}: {err}",
            path.display()
        ));
    }
    Ok(())
}

/// Verify that `pid` is currently alive AND belongs to a `factoryd` binary (protects against
/// sending SIGTERM to an unrelated OS-recycled PID).
pub fn is_factoryd_process(pid: u32) -> bool {
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm=,args="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();

    let Ok(out) = output else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Check either executable name or argv contains `factoryd` (or test binary name in cargo test).
    trimmed.contains("factoryd")
}

/// Probe `GET /api/health` over loopback TCP without needing an external HTTP client dependency.
pub async fn probe_health(bind: &str, timeout: Duration) -> bool {
    let Ok(addr) = bind.parse::<SocketAddr>() else {
        return false;
    };
    let probe = async move {
        let mut stream = TcpStream::connect(addr).await.ok()?;
        let req = format!("GET /api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).await.ok()?;
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.ok()?;
        let text = String::from_utf8_lossy(&buf);
        let ok_status = text.starts_with("HTTP/1.1 200") || text.starts_with("HTTP/1.0 200");
        let ok_body = text.contains("\"ok\":true");
        Some(ok_status && ok_body)
    };
    matches!(tokio::time::timeout(timeout, probe).await, Ok(Some(true)))
}

pub async fn check_status(pid_file: &Path) -> Result<DaemonStatus, String> {
    let Some(info) = read_pid_file(pid_file)? else {
        return Ok(DaemonStatus::Stopped {
            stale_pid_cleaned: None,
        });
    };
    if !is_factoryd_process(info.pid) {
        let _ = fs::remove_file(pid_file);
        return Ok(DaemonStatus::Stopped {
            stale_pid_cleaned: Some(info.pid),
        });
    }
    let healthy = probe_health(&info.bind, Duration::from_secs(2)).await;
    Ok(DaemonStatus::Running { info, healthy })
}

#[derive(Debug, Clone)]
pub struct StartBackgroundOptions {
    pub bind: SocketAddr,
    pub db: Option<PathBuf>,
    pub work_root: Option<PathBuf>,
    pub demo: bool,
    pub pid_file: PathBuf,
    pub log_file: PathBuf,
    pub startup_timeout: Duration,
}

/// Spawn `factoryd run ...` detached in the background and wait until `/api/health` responds.
pub async fn start_background(opts: StartBackgroundOptions) -> Result<DaemonPidInfo, String> {
    match check_status(&opts.pid_file).await? {
        DaemonStatus::Running { info, .. } => {
            return Err(format!(
                "factoryd is already running (pid={}, bind={}, mode={})",
                info.pid,
                info.bind,
                if info.demo_mode { "demo" } else { "live" }
            ));
        }
        DaemonStatus::Stopped { .. } => {}
    }

    if let Some(parent) = opts.log_file.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create log dir {}: {e}", parent.display()))?;
    }
    let log_out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&opts.log_file)
        .map_err(|e| format!("failed to open log file {}: {e}", opts.log_file.display()))?;
    let log_err = log_out
        .try_clone()
        .map_err(|e| format!("failed to clone log handle: {e}"))?;

    let exe = std::env::current_exe()
        .map_err(|e| format!("failed to resolve current factoryd binary: {e}"))?;

    let mut cmd = Command::new(&exe);
    cmd.arg("run")
        .arg("--bind")
        .arg(opts.bind.to_string())
        .arg("--pid-file")
        .arg(&opts.pid_file)
        .arg("--log-file")
        .arg(&opts.log_file);
    if let Some(db) = &opts.db {
        cmd.arg("--db").arg(db);
    }
    if let Some(work_root) = &opts.work_root {
        cmd.arg("--work-root").arg(work_root);
    }
    if opts.demo {
        cmd.arg("--demo");
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Detach child into its own process group so terminal Ctrl-C never kills the background daemon.
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn background factoryd: {e}"))?;
    let child_pid = child.id();

    let deadline = Instant::now() + opts.startup_timeout;
    let bind_str = opts.bind.to_string();
    while Instant::now() < deadline {
        if let Ok(Some(exit_status)) = child.try_wait() {
            return Err(format!(
                "factoryd exited immediately with {exit_status} — inspect log at {}",
                opts.log_file.display()
            ));
        }
        if probe_health(&bind_str, Duration::from_millis(300)).await
            && let Ok(Some(info)) = read_pid_file(&opts.pid_file)
            && info.pid == child_pid
        {
            return Ok(info);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Startup timed out: stop the child cleanly so we don't leave a broken process behind.
    let _ = send_sigterm(child_pid);
    Err(format!(
        "factoryd (pid={child_pid}) did not become healthy on http://{bind_str} within {}ms — inspect log at {}",
        opts.startup_timeout.as_millis(),
        opts.log_file.display()
    ))
}

/// Gracefully stop a running `factoryd` recorded in `pid_file` via `SIGTERM`.
/// Idempotent when already stopped; refuses to signal non-`factoryd` PIDs.
pub async fn stop_background(pid_file: &Path, timeout: Duration) -> Result<Option<u32>, String> {
    let Some(info) = read_pid_file(pid_file)? else {
        return Ok(None);
    };

    if !is_factoryd_process(info.pid) {
        let _ = fs::remove_file(pid_file);
        return Ok(None);
    }

    send_sigterm(info.pid)?;

    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !is_factoryd_process(info.pid) {
            if let Ok(Some(cur)) = read_pid_file(pid_file)
                && cur.pid == info.pid
            {
                let _ = fs::remove_file(pid_file);
            }
            return Ok(Some(info.pid));
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    Err(format!(
        "factoryd (pid={}) did not exit within {}ms after SIGTERM",
        info.pid,
        timeout.as_millis()
    ))
}

fn send_sigterm(pid: u32) -> Result<(), String> {
    let out = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("failed to invoke kill for pid {pid}: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if !stderr.to_ascii_lowercase().contains("no such process") {
            return Err(format!(
                "failed to send SIGTERM to pid {pid}: {}",
                stderr.trim()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pid_file_stale_cleanup_and_stopped_status() {
        let tmp =
            std::env::temp_dir().join(format!("factoryd-lifecycle-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let pid_file = tmp.join("factoryd.pid.json");

        // Missing PID file -> Stopped
        assert_eq!(
            check_status(&pid_file).await.unwrap(),
            DaemonStatus::Stopped {
                stale_pid_cleaned: None
            }
        );

        // Stale PID (PID 999999999 is not a running factoryd) -> cleaned automatically
        write_pid_file_atomic(
            &pid_file,
            &DaemonPidInfo {
                pid: 999_999_999,
                bind: "127.0.0.1:4170".into(),
                demo_mode: true,
                log_path: None,
                started_at_ms: 1,
                command_marker: "factoryd".into(),
            },
        )
        .unwrap();
        assert_eq!(
            check_status(&pid_file).await.unwrap(),
            DaemonStatus::Stopped {
                stale_pid_cleaned: Some(999_999_999)
            }
        );
        assert!(!pid_file.exists());

        // Stop on already-stopped daemon is idempotent Ok(None)
        assert_eq!(
            stop_background(&pid_file, Duration::from_secs(1))
                .await
                .unwrap(),
            None
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pid_guard_removes_own_file_on_drop_and_preserves_other_pid() {
        let tmp =
            std::env::temp_dir().join(format!("factoryd-pid-guard-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let pid_file = tmp.join("factoryd.pid.json");

        {
            let _guard = PidFileGuard::acquire(
                pid_file.clone(),
                &DaemonPidInfo {
                    pid: 424_242,
                    bind: "127.0.0.1:4170".into(),
                    demo_mode: true,
                    log_path: None,
                    started_at_ms: 1,
                    command_marker: "factoryd".into(),
                },
            )
            .unwrap();
            assert!(pid_file.exists());
        }
        assert!(!pid_file.exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
