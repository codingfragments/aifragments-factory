use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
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
    /// Exact executable basename recorded at startup (e.g. "factoryd").
    #[serde(default = "default_exe_name")]
    pub exe_name: String,
    /// OS-observed process start timestamp (`ps -o lstart=`) recorded at startup to detect PID reuse.
    #[serde(default)]
    pub os_start_time: Option<String>,
}

fn default_exe_name() -> String {
    "factoryd".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonStatus {
    Running { info: DaemonPidInfo, healthy: bool },
    Stopped { stale_pid_cleaned: Option<u32> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessProbe {
    Alive {
        comm_basename: String,
        lstart: String,
    },
    NotRunning,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessIdentity {
    Matches,
    NotRunning,
    Mismatch(String),
    Unknown(String),
}

/// Exclusive OS-backed daemon ownership guard (`<pid_file>.lock` held via stdlib `File::try_lock`).
///
/// The sibling lock file provides true mutual exclusion across concurrent `start`/`run` calls
/// and protects stale cleanup, while `pid_file` itself is published atomically via temp+rename.
pub struct DaemonLock {
    lock_file: File,
    pid_file: PathBuf,
    published_pid: Option<u32>,
}

impl DaemonLock {
    /// Acquire exclusive ownership BEFORE opening live state or binding ports (P0 #2 & P1 #4).
    pub fn acquire(pid_file: PathBuf) -> Result<Self, String> {
        let lock_path = sibling_lock_path(&pid_file);
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("failed to open lock file {}: {e}", lock_path.display()))?;

        match lock_file.try_lock() {
            Ok(()) => Ok(Self {
                lock_file,
                pid_file,
                published_pid: None,
            }),
            Err(fs::TryLockError::WouldBlock) => {
                if let Ok(Some(existing)) = read_pid_file(&pid_file) {
                    Err(format!(
                        "factoryd is already running (pid={}, bind={})",
                        existing.pid, existing.bind
                    ))
                } else {
                    Err(format!(
                        "another factoryd instance is currently starting or holding {}",
                        lock_path.display()
                    ))
                }
            }
            Err(fs::TryLockError::Error(err)) => {
                Err(format!("failed to lock {}: {err}", lock_path.display()))
            }
        }
    }

    /// Atomically publish ready PID metadata after listener bind and startup initialization succeed.
    pub fn publish(&mut self, info: &DaemonPidInfo) -> Result<(), String> {
        write_pid_file_atomic(&self.pid_file, info)?;
        self.published_pid = Some(info.pid);
        Ok(())
    }
}

impl Drop for DaemonLock {
    fn drop(&mut self) {
        if let Some(my_pid) = self.published_pid
            && let Ok(Some(current)) = read_pid_file(&self.pid_file)
            && current.pid == my_pid
        {
            let _ = fs::remove_file(&self.pid_file);
        }
        let _ = self.lock_file.unlock();
    }
}

pub fn sibling_lock_path(pid_file: &Path) -> PathBuf {
    let mut os = pid_file.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

pub fn default_data_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".aifragments-factory"))
        .unwrap_or_else(|| PathBuf::from(".aifragments-factory"))
}

/// Resolve the active local config/data directory: explicit `--config-dir`, else
/// non-empty `FACTORY_CONFIG_DIR`, else `~/.aifragments-factory`.
/// Relative paths are resolved against the current working directory so detached
/// background daemons always receive an unambiguous absolute path.
pub fn resolve_data_root(config_dir: Option<&Path>) -> PathBuf {
    let raw = if let Some(dir) = config_dir {
        dir.to_path_buf()
    } else if let Some(env_dir) = std::env::var_os("FACTORY_CONFIG_DIR")
        && !env_dir.is_empty()
    {
        PathBuf::from(env_dir)
    } else {
        default_data_root()
    };
    if raw.is_absolute() {
        raw
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&raw))
            .unwrap_or(raw)
    }
}

pub fn default_pid_file_in(data_root: &Path) -> PathBuf {
    data_root.join("factoryd.pid.json")
}

pub fn default_log_file_in(data_root: &Path) -> PathBuf {
    data_root.join("factoryd.log")
}

pub fn default_pid_file() -> PathBuf {
    default_pid_file_in(&resolve_data_root(None))
}

pub fn default_log_file() -> PathBuf {
    default_log_file_in(&resolve_data_root(None))
}

pub fn current_exe_basename() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(default_exe_name)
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

/// Inspect exact executable basename (`comm=`, never command-line args) and OS start timestamp
/// (`lstart=`) for `pid` (P0 #1).
pub fn inspect_process(pid: u32) -> ProcessProbe {
    // Query lstart and comm separately so spaces inside lstart never split ambiguously.
    let comm_out = match Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
    {
        Ok(o) => o,
        Err(err) => return ProcessProbe::Unknown(format!("failed to run ps: {err}")),
    };

    if !comm_out.status.success() {
        let stderr = String::from_utf8_lossy(&comm_out.stderr);
        if stderr.trim().is_empty() {
            return ProcessProbe::NotRunning;
        }
        return ProcessProbe::Unknown(format!("ps failed: {}", stderr.trim()));
    }

    let comm_raw = String::from_utf8_lossy(&comm_out.stdout).trim().to_string();
    if comm_raw.is_empty() {
        return ProcessProbe::NotRunning;
    }
    let comm_basename = Path::new(&comm_raw)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(comm_raw);

    let lstart_out = match Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
    {
        Ok(o) => o,
        Err(err) => return ProcessProbe::Unknown(format!("failed to run ps lstart: {err}")),
    };
    if !lstart_out.status.success() {
        let stderr = String::from_utf8_lossy(&lstart_out.stderr);
        if stderr.trim().is_empty() {
            return ProcessProbe::NotRunning;
        }
        return ProcessProbe::Unknown(format!("ps lstart failed: {}", stderr.trim()));
    }
    let lstart = String::from_utf8_lossy(&lstart_out.stdout)
        .trim()
        .to_string();
    if lstart.is_empty() {
        return ProcessProbe::NotRunning;
    }

    ProcessProbe::Alive {
        comm_basename,
        lstart,
    }
}

/// Observe the exact OS-reported `(comm_basename, lstart)` for the current process.
/// Required before publishing PID metadata so `status`/`stop` can always verify identity
/// cleanly (including Linux's 15-char `comm` truncation).
pub fn current_process_identity() -> Result<(String, String), String> {
    match inspect_process(std::process::id()) {
        ProcessProbe::Alive {
            comm_basename,
            lstart,
        } => Ok((comm_basename, lstart)),
        ProcessProbe::NotRunning => {
            Err("current process not visible to ps during startup".to_string())
        }
        ProcessProbe::Unknown(reason) => Err(format!(
            "failed to observe current process identity via ps: {reason}"
        )),
    }
}

/// Strictly verify that the live OS process at `info.pid` is the exact `factoryd` instance
/// that wrote `info` (exact executable basename AND matching OS `lstart` timestamp).
pub fn verify_daemon_identity(info: &DaemonPidInfo) -> ProcessIdentity {
    match inspect_process(info.pid) {
        ProcessProbe::NotRunning => ProcessIdentity::NotRunning,
        ProcessProbe::Unknown(reason) => ProcessIdentity::Unknown(reason),
        ProcessProbe::Alive {
            comm_basename,
            lstart,
        } => {
            if comm_basename != info.exe_name {
                return ProcessIdentity::Mismatch(format!(
                    "pid {} is `{comm_basename}`, expected `{}`",
                    info.pid, info.exe_name
                ));
            }
            match &info.os_start_time {
                Some(expected_lstart) if expected_lstart == &lstart => ProcessIdentity::Matches,
                Some(expected_lstart) => ProcessIdentity::Mismatch(format!(
                    "pid {} start time `{lstart}` does not match recorded `{expected_lstart}` (PID reused)",
                    info.pid
                )),
                None => ProcessIdentity::Mismatch(format!(
                    "pid {} record lacks os_start_time; refusing to signal unverified PID",
                    info.pid
                )),
            }
        }
    }
}

/// Remove a stale PID file ONLY while holding the exclusive sibling lock so concurrent `start`
/// cannot lose a newly published record (P0 #2).
fn cleanup_stale_pid_under_lock(pid_file: &Path, expected_stale_pid: u32) -> bool {
    let Ok(guard) = DaemonLock::acquire(pid_file.to_path_buf()) else {
        // Another daemon holds the lock right now — do not touch the PID file!
        return false;
    };
    let removed = if let Ok(Some(cur)) = read_pid_file(pid_file)
        && cur.pid == expected_stale_pid
    {
        fs::remove_file(pid_file).is_ok()
    } else {
        false
    };
    drop(guard);
    removed
}

/// Probe `GET /api/health` over loopback TCP without needing an external HTTP client dependency.
pub async fn probe_health(bind: &str, timeout: Duration) -> bool {
    let Ok(addr) = bind.parse::<SocketAddr>() else {
        return false;
    };
    if addr.port() == 0 {
        return false;
    }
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
    match verify_daemon_identity(&info) {
        ProcessIdentity::Matches => {
            let healthy = probe_health(&info.bind, Duration::from_secs(2)).await;
            Ok(DaemonStatus::Running { info, healthy })
        }
        ProcessIdentity::NotRunning | ProcessIdentity::Mismatch(_) => {
            let cleaned = if cleanup_stale_pid_under_lock(pid_file, info.pid) {
                Some(info.pid)
            } else {
                None
            };
            Ok(DaemonStatus::Stopped {
                stale_pid_cleaned: cleaned,
            })
        }
        ProcessIdentity::Unknown(reason) => {
            Err(format!("cannot verify factoryd pid {}: {reason}", info.pid))
        }
    }
}

#[derive(Debug, Clone)]
pub struct StartBackgroundOptions {
    pub bind: SocketAddr,
    pub config_dir: Option<PathBuf>,
    pub db: Option<PathBuf>,
    pub work_root: Option<PathBuf>,
    pub web_dir: Option<PathBuf>,
    pub pr_plugin: Option<String>,
    pub pr_plugin_args: Vec<String>,
    pub pr_plugin_id: Option<String>,
    pub demo: bool,
    pub pid_file: PathBuf,
    pub log_file: PathBuf,
    /// Optional leading subcommand(s) before `run` (e.g. `["daemon"]` for unified `factory` CLI).
    pub subcommand_prefix: Vec<String>,
    pub startup_timeout: Duration,
}

/// Construct deterministic child argv for `start_background` (independently testable).
/// Uses equals form (`--pr-plugin-arg=<val>`) so hyphen-prefixed plugin arguments like
/// `--no-warnings` or values containing spaces always round-trip intact (P1 #2).
pub fn build_background_args(opts: &StartBackgroundOptions) -> Vec<OsString> {
    let mut args = Vec::new();
    for seg in &opts.subcommand_prefix {
        args.push(OsString::from(seg));
    }
    args.push(OsString::from("run"));
    args.push(OsString::from("--bind"));
    args.push(OsString::from(opts.bind.to_string()));
    if let Some(config_dir) = &opts.config_dir {
        args.push(OsString::from("--config-dir"));
        args.push(config_dir.as_os_str().to_os_string());
    }
    args.push(OsString::from("--pid-file"));
    args.push(opts.pid_file.as_os_str().to_os_string());
    args.push(OsString::from("--log-file"));
    args.push(opts.log_file.as_os_str().to_os_string());
    if let Some(db) = &opts.db {
        args.push(OsString::from("--db"));
        args.push(db.as_os_str().to_os_string());
    }
    if let Some(work_root) = &opts.work_root {
        args.push(OsString::from("--work-root"));
        args.push(work_root.as_os_str().to_os_string());
    }
    if let Some(web_dir) = &opts.web_dir {
        args.push(OsString::from("--web-dir"));
        args.push(web_dir.as_os_str().to_os_string());
    }
    if let Some(pr_plugin) = &opts.pr_plugin {
        args.push(OsString::from("--pr-plugin"));
        args.push(OsString::from(pr_plugin));
        for arg in &opts.pr_plugin_args {
            let mut kv = OsString::from("--pr-plugin-arg=");
            kv.push(arg);
            args.push(kv);
        }
        if let Some(id) = &opts.pr_plugin_id {
            args.push(OsString::from("--pr-plugin-id"));
            args.push(OsString::from(id));
        }
    }
    if opts.demo {
        args.push(OsString::from("--demo"));
    }
    args
}

/// Spawn `<current_exe> [prefix...] run ...` detached in the background and wait until its published
/// bound address responds healthy on `/api/health` (supports ephemeral `--bind 127.0.0.1:0`, P1 #5).
pub async fn start_background(opts: StartBackgroundOptions) -> Result<DaemonPidInfo, String> {
    if let Some(ref plugin) = opts.pr_plugin
        && plugin.trim().is_empty()
    {
        return Err("--pr-plugin command must not be empty or whitespace".into());
    }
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
    cmd.args(build_background_args(&opts));

    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn background factoryd: {e}"))?;
    let child_pid = child.id();

    let deadline = Instant::now() + opts.startup_timeout;
    while Instant::now() < deadline {
        if let Ok(Some(exit_status)) = child.try_wait() {
            return Err(format!(
                "factoryd exited immediately with {exit_status} — inspect log at {}",
                opts.log_file.display()
            ));
        }
        // Read child's published PID metadata first so ephemeral port 0 resolves to its real bound port!
        if let Ok(Some(info)) = read_pid_file(&opts.pid_file)
            && info.pid == child_pid
            && probe_health(&info.bind, Duration::from_millis(300)).await
        {
            return Ok(info);
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    // Timeout cleanup: terminate, escalate to SIGKILL if needed, reap the owned child, and clean metadata.
    let _ = send_sigterm(child_pid);
    let kill_deadline = Instant::now() + Duration::from_secs(1);
    let mut reaped = false;
    while Instant::now() < kill_deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            reaped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if !reaped {
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = cleanup_stale_pid_under_lock(&opts.pid_file, child_pid);

    Err(format!(
        "factoryd (pid={child_pid}) did not become healthy within {}ms — inspect log at {}",
        opts.startup_timeout.as_millis(),
        opts.log_file.display()
    ))
}

/// Gracefully stop a verified `factoryd` recorded in `pid_file` via `SIGTERM`.
/// Refuses to signal unrelated or PID-reused processes; idempotent when already stopped.
pub async fn stop_background(pid_file: &Path, timeout: Duration) -> Result<Option<u32>, String> {
    let Some(info) = read_pid_file(pid_file)? else {
        return Ok(None);
    };

    match verify_daemon_identity(&info) {
        ProcessIdentity::NotRunning => {
            let _ = cleanup_stale_pid_under_lock(pid_file, info.pid);
            return Ok(None);
        }
        ProcessIdentity::Mismatch(reason) => {
            // Never signal an unrelated or recycled PID; clean stale metadata safely under lock.
            let _ = cleanup_stale_pid_under_lock(pid_file, info.pid);
            return Err(format!("refusing to signal stale pid file ({reason})"));
        }
        ProcessIdentity::Unknown(reason) => {
            return Err(format!(
                "cannot verify process identity for pid {}; refusing to signal ({reason})",
                info.pid
            ));
        }
        ProcessIdentity::Matches => {}
    }

    send_sigterm(info.pid)?;

    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match verify_daemon_identity(&info) {
            ProcessIdentity::NotRunning | ProcessIdentity::Mismatch(_) => {
                let _ = cleanup_stale_pid_under_lock(pid_file, info.pid);
                return Ok(Some(info.pid));
            }
            ProcessIdentity::Matches | ProcessIdentity::Unknown(_) => {
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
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

        assert_eq!(
            check_status(&pid_file).await.unwrap(),
            DaemonStatus::Stopped {
                stale_pid_cleaned: None
            }
        );

        // Spawn a short-lived process and wait for it to exit to obtain a genuine dead OS PID
        let mut short = Command::new("sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let dead_pid = short.id();
        let _ = short.wait();

        write_pid_file_atomic(
            &pid_file,
            &DaemonPidInfo {
                pid: dead_pid,
                bind: "127.0.0.1:4170".into(),
                demo_mode: true,
                log_path: None,
                started_at_ms: 1,
                command_marker: "factoryd".into(),
                exe_name: "factoryd".into(),
                os_start_time: Some("Mon Jan  1 00:00:00 2025".into()),
            },
        )
        .unwrap();
        assert_eq!(
            check_status(&pid_file).await.unwrap(),
            DaemonStatus::Stopped {
                stale_pid_cleaned: Some(dead_pid)
            }
        );
        assert!(!pid_file.exists());

        assert_eq!(
            stop_background(&pid_file, Duration::from_secs(1))
                .await
                .unwrap(),
            None
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn stop_refuses_to_signal_unrelated_process_with_factoryd_in_args_or_wrong_lstart() {
        let tmp =
            std::env::temp_dir().join(format!("factoryd-pid-reuse-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let pid_file = tmp.join("factoryd.pid.json");

        // Spawn an unrelated `sh -c` process whose argv mentions "factoryd"
        let mut unrelated = Command::new("sh")
            .args(["-c", "sleep 10 # factoryd"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let unrelated_pid = unrelated.id();

        write_pid_file_atomic(
            &pid_file,
            &DaemonPidInfo {
                pid: unrelated_pid,
                bind: "127.0.0.1:4170".into(),
                demo_mode: true,
                log_path: None,
                started_at_ms: 1,
                command_marker: "factoryd".into(),
                exe_name: "factoryd".into(),
                os_start_time: Some("Mon Jan  1 00:00:00 2025".into()),
            },
        )
        .unwrap();

        let err = stop_background(&pid_file, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(err.contains("refusing to signal"));
        // Verify the unrelated process is still alive (was NEVER signaled!)
        assert!(unrelated.try_wait().unwrap().is_none());

        // Also verify mismatched lstart on current process refuses to signal (portable across macOS & Linux)
        let (observed_comm, _) = current_process_identity().unwrap();
        write_pid_file_atomic(
            &pid_file,
            &DaemonPidInfo {
                pid: std::process::id(),
                bind: "127.0.0.1:4170".into(),
                demo_mode: true,
                log_path: None,
                started_at_ms: 1,
                command_marker: "factoryd".into(),
                exe_name: observed_comm,
                os_start_time: Some("Thu Jan  1 00:00:00 1970".into()),
            },
        )
        .unwrap();
        let err2 = stop_background(&pid_file, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(err2.contains("PID reused") || err2.contains("does not match"));

        let _ = unrelated.kill();
        let _ = unrelated.wait();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn daemon_lock_enforces_exclusive_ownership_and_preserves_other_pid_on_drop() {
        let tmp = std::env::temp_dir().join(format!("factoryd-lock-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let pid_file = tmp.join("factoryd.pid.json");

        let mut lock1 = DaemonLock::acquire(pid_file.clone()).unwrap();
        lock1
            .publish(&DaemonPidInfo {
                pid: 424_242,
                bind: "127.0.0.1:4170".into(),
                demo_mode: true,
                log_path: None,
                started_at_ms: 1,
                command_marker: "factoryd".into(),
                exe_name: "factoryd".into(),
                os_start_time: Some("now".into()),
            })
            .unwrap();

        // Second concurrent acquire MUST fail with WouldBlock / already running!
        assert!(DaemonLock::acquire(pid_file.clone()).is_err());

        // Stale cleanup MUST NOT delete PID file while lock1 is held!
        assert!(!cleanup_stale_pid_under_lock(&pid_file, 424_242));
        assert!(pid_file.exists());

        // If another record replaced pid_file, dropping lock1 preserves the other PID
        write_pid_file_atomic(
            &pid_file,
            &DaemonPidInfo {
                pid: 999_111,
                bind: "127.0.0.1:4171".into(),
                demo_mode: false,
                log_path: None,
                started_at_ms: 2,
                command_marker: "factoryd".into(),
                exe_name: "factoryd".into(),
                os_start_time: Some("later".into()),
            },
        )
        .unwrap();
        drop(lock1);
        assert_eq!(read_pid_file(&pid_file).unwrap().unwrap().pid, 999_111);

        let _ = fs::remove_dir_all(&tmp);
    }
}
