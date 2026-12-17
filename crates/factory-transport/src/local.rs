use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use factory_domain::{NodeHealth, NodeId, NodeStatus, TransportKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::{
    ExecOutput, ExecRawOutput, NodeTransport, StageWatchEvent, StageWatchHandle, TransportError,
    TransportResult, validate_offset,
};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Single-node local implementation of `NodeTransport` (M1).
pub struct LocalTransport {
    node_id: NodeId,
    reconcile_interval: Duration,
}

impl LocalTransport {
    pub fn new(node_id: NodeId) -> Self {
        Self {
            node_id,
            reconcile_interval: Duration::from_secs(2),
        }
    }

    pub fn local() -> Self {
        Self::new(NodeId::local())
    }

    pub fn with_reconcile_interval(mut self, interval: Duration) -> Self {
        self.reconcile_interval = interval;
        self
    }

    async fn check_binary(&self, bin: &str) -> bool {
        let cmd = vec!["which".to_string(), bin.to_string()];
        matches!(
            self.exec(&cmd, None, Duration::from_secs(3)).await,
            Ok(out) if out.exit_code == 0
        )
    }
}

struct LocalWatchGuard {
    _watcher: RecommendedWatcher,
    reconcile_task: JoinHandle<()>,
}

impl Drop for LocalWatchGuard {
    fn drop(&mut self) {
        self.reconcile_task.abort();
    }
}

#[async_trait]
impl NodeTransport for LocalTransport {
    fn node_id(&self) -> &NodeId {
        &self.node_id
    }

    fn kind(&self) -> TransportKind {
        TransportKind::Local
    }

    async fn health_check(&self) -> TransportResult<NodeHealth> {
        let (git_available, mux_available, harness_available) = tokio::join!(
            self.check_binary("git"),
            self.check_binary("rex"),
            self.check_binary("pi"),
        );
        let status = if git_available && mux_available && harness_available {
            NodeStatus::Online
        } else {
            NodeStatus::Offline
        };
        let message = Some(format!(
            "git={git_available}, rex={mux_available}, pi={harness_available}"
        ));
        Ok(NodeHealth {
            status,
            message,
            git_available,
            mux_available,
            harness_available,
            checked_at_ms: chrono::Utc::now().timestamp_millis(),
        })
    }

    async fn exec(
        &self,
        cmd: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> TransportResult<ExecOutput> {
        self.exec_internal(cmd, cwd, None, timeout).await
    }

    async fn exec_raw(
        &self,
        cmd: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> TransportResult<ExecRawOutput> {
        self.exec_raw_internal(cmd, cwd, None, timeout).await
    }

    async fn exec_with_stdin(
        &self,
        cmd: &[String],
        cwd: Option<&Path>,
        stdin_bytes: &[u8],
        timeout: Duration,
    ) -> TransportResult<ExecOutput> {
        self.exec_internal(cmd, cwd, Some(stdin_bytes), timeout)
            .await
    }

    async fn ensure_dir(&self, remote: &Path) -> TransportResult<()> {
        fs::create_dir_all(remote).await?;
        Ok(())
    }

    async fn ensure_symlink(&self, target_path: &Path, link_path: &Path) -> TransportResult<()> {
        if let Some(parent) = link_path.parent() {
            fs::create_dir_all(parent).await?;
        }
        // Replace existing symlink atomically using a unique temp symlink + rename.
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_link = temp_sibling_path(link_path, "symlink", seq);
        let target_owned = target_path.to_path_buf();
        let tmp_owned = tmp_link.clone();
        tokio::task::spawn_blocking(move || create_symlink_platform(&target_owned, &tmp_owned))
            .await
            .map_err(|e| TransportError::SymlinkFailed(e.to_string()))??;
        if let Err(err) = fs::rename(&tmp_link, link_path).await {
            let _ = fs::remove_file(&tmp_link).await;
            return Err(TransportError::Io(err));
        }
        Ok(())
    }

    async fn path_exists(&self, remote: &Path) -> TransportResult<bool> {
        Ok(fs::try_exists(remote).await?)
    }

    async fn push_path(&self, local: &Path, remote: &Path) -> TransportResult<()> {
        copy_path_atomic(local, remote).await
    }

    async fn push_dir_create_only(&self, local: &Path, remote: &Path) -> TransportResult<bool> {
        publish_dir_create_only(local, remote).await
    }

    async fn pull_path(&self, remote: &Path, local: &Path) -> TransportResult<()> {
        copy_path_atomic(remote, local).await
    }

    async fn write_file_atomic(&self, remote: &Path, bytes: &[u8]) -> TransportResult<()> {
        if let Some(parent) = remote.parent() {
            fs::create_dir_all(parent).await?;
        }
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = temp_sibling_path(remote, "tmp", seq);
        let write_result: TransportResult<()> = async {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .await?;
            file.write_all(bytes).await?;
            file.sync_all().await?;
            Ok(())
        }
        .await;

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path).await;
            return Err(err);
        }

        if let Err(err) = fs::rename(&tmp_path, remote).await {
            let _ = fs::remove_file(&tmp_path).await;
            return Err(TransportError::Io(err));
        }
        Ok(())
    }

    async fn append_line(&self, remote: &Path, line: &str) -> TransportResult<()> {
        if line.contains('\n') || line.contains('\r') {
            return Err(TransportError::LineContainsNewline);
        }
        if let Some(parent) = remote.parent() {
            fs::create_dir_all(parent).await?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(remote)
            .await?;
        let mut buf = Vec::with_capacity(line.len() + 1);
        buf.extend_from_slice(line.as_bytes());
        buf.push(b'\n');
        file.write_all(&buf).await?;
        file.flush().await?;
        Ok(())
    }

    async fn read_from_offset(
        &self,
        remote: &Path,
        offset: u64,
    ) -> TransportResult<(u64, Vec<u8>)> {
        validate_offset(offset)?;
        let mut file = match fs::File::open(remote).await {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((offset, vec![])),
            Err(err) => return Err(TransportError::Io(err)),
        };
        let meta = file.metadata().await?;
        if offset >= meta.len() {
            return Ok((offset, Vec::new()));
        }
        file.seek(std::io::SeekFrom::Start(offset)).await?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).await?;
        let end = offset + bytes.len() as u64;
        validate_offset(end)?;
        Ok((end, bytes))
    }

    async fn read_bounded_contained_file(
        &self,
        root_dir: &Path,
        rel_path: &str,
        max_bytes: usize,
    ) -> TransportResult<Option<(Vec<u8>, bool)>> {
        if rel_path.is_empty()
            || rel_path != rel_path.trim()
            || rel_path.starts_with('/')
            || rel_path.starts_with('\\')
        {
            return Err(TransportError::SymlinkNotAllowed(rel_path.to_string()));
        }
        let segments: Vec<&str> = rel_path.split(['/', '\\']).collect();
        if segments
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
        {
            return Err(TransportError::SymlinkNotAllowed(rel_path.to_string()));
        }

        let root_meta = match fs::symlink_metadata(root_dir).await {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(TransportError::Io(err)),
        };
        if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
            return Err(TransportError::SymlinkNotAllowed(
                root_dir.to_string_lossy().into_owned(),
            ));
        }
        let canonical_root = fs::canonicalize(root_dir).await?;

        let mut cur = canonical_root.clone();
        for (idx, seg) in segments.iter().enumerate() {
            cur.push(seg);
            let meta = match fs::symlink_metadata(&cur).await {
                Ok(m) => m,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(TransportError::Io(err)),
            };
            if meta.file_type().is_symlink() {
                return Err(TransportError::SymlinkNotAllowed(
                    cur.to_string_lossy().into_owned(),
                ));
            }
            let is_last = idx == segments.len() - 1;
            if !is_last && !meta.is_dir() {
                return Err(TransportError::SymlinkNotAllowed(
                    cur.to_string_lossy().into_owned(),
                ));
            }
            if is_last && !meta.is_file() {
                return Err(TransportError::SymlinkNotAllowed(
                    cur.to_string_lossy().into_owned(),
                ));
            }
        }

        let canonical_file = fs::canonicalize(&cur).await?;
        if !canonical_file.starts_with(&canonical_root) {
            return Err(TransportError::SymlinkNotAllowed(
                cur.to_string_lossy().into_owned(),
            ));
        }

        let file = fs::File::open(&canonical_file).await?;
        let file_len = file.metadata().await?.len();
        let truncated = file_len > max_bytes as u64;
        let to_read = (max_bytes as u64).min(file_len);
        let mut buf = Vec::with_capacity((to_read as usize).min(64 * 1024));
        file.take(to_read).read_to_end(&mut buf).await?;
        Ok(Some((buf, truncated)))
    }

    async fn list_dir(&self, remote: &Path) -> TransportResult<Vec<String>> {
        let mut rd = match fs::read_dir(remote).await {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(TransportError::Io(err)),
        };
        let mut names = Vec::new();
        while let Some(entry) = rd.next_entry().await? {
            if let Some(name) = entry.file_name().to_str() {
                names.push(name.to_string());
            }
        }
        names.sort();
        Ok(names)
    }

    async fn watch_stages(&self, stages_root: &Path) -> TransportResult<StageWatchHandle> {
        fs::create_dir_all(stages_root).await?;
        let canonical_root = fs::canonicalize(stages_root)
            .await
            .unwrap_or_else(|_| stages_root.to_path_buf());
        let (tx, rx) = mpsc::channel(256);

        let tx_fs = tx.clone();
        let root_for_cb = canonical_root.clone();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else { return };
            if !matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Any
            ) {
                return;
            }
            for path in event.paths {
                if let Some(watch_evt) = classify_stage_path(&root_for_cb, &path) {
                    let _ = tx_fs.try_send(watch_evt);
                }
            }
        })
        .map_err(|e| TransportError::Watcher(e.to_string()))?;

        watcher
            .watch(&canonical_root, RecursiveMode::Recursive)
            .map_err(|e| TransportError::Watcher(e.to_string()))?;

        let interval = self.reconcile_interval;
        let reconcile_task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Skip immediate tick so caller gets OS events first.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                if tx.send(StageWatchEvent::ReconcileTick).await.is_err() {
                    break;
                }
            }
        });

        Ok(StageWatchHandle {
            rx,
            _guard: Box::new(LocalWatchGuard {
                _watcher: watcher,
                reconcile_task,
            }),
        })
    }
}

impl LocalTransport {
    async fn exec_internal(
        &self,
        cmd: &[String],
        cwd: Option<&Path>,
        stdin_bytes: Option<&[u8]>,
        timeout: Duration,
    ) -> TransportResult<ExecOutput> {
        let raw = self
            .exec_raw_internal(cmd, cwd, stdin_bytes, timeout)
            .await?;
        Ok(ExecOutput {
            exit_code: raw.exit_code,
            stdout: String::from_utf8_lossy(&raw.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&raw.stderr).into_owned(),
        })
    }

    async fn exec_raw_internal(
        &self,
        cmd: &[String],
        cwd: Option<&Path>,
        stdin_bytes: Option<&[u8]>,
        timeout: Duration,
    ) -> TransportResult<ExecRawOutput> {
        let Some((program, args)) = cmd.split_first() else {
            return Err(TransportError::EmptyCommand);
        };

        let mut command = Command::new(program);
        command
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if stdin_bytes.is_some() {
            command.stdin(Stdio::piped());
        } else {
            command.stdin(Stdio::null());
        }
        if let Some(dir) = cwd {
            command.current_dir(dir);
        }

        let mut child = command.spawn()?;
        let stdin_owned = stdin_bytes.map(|b| b.to_vec());

        // Run stdin delivery and stdout/stderr draining concurrently inside ONE timeout
        // so large/unread stdin can never hang or deadlock against full output pipes.
        let interaction = async move {
            let mut stdin_handle = child.stdin.take();
            let write_fut = async move {
                if let (Some(bytes), Some(mut stdin)) = (stdin_owned, stdin_handle.take()) {
                    if let Err(err) = stdin.write_all(&bytes).await
                        && err.kind() != std::io::ErrorKind::BrokenPipe
                    {
                        return Err(err);
                    }
                    let _ = stdin.shutdown().await;
                }
                Ok::<(), std::io::Error>(())
            };
            let wait_fut = child.wait_with_output();
            let (write_res, wait_res) = tokio::join!(write_fut, wait_fut);
            let output = wait_res?;
            write_res?;
            Ok::<std::process::Output, std::io::Error>(output)
        };

        let output = tokio::time::timeout(timeout, interaction)
            .await
            .map_err(|_| TransportError::Timeout {
                command: program.clone(),
                timeout_ms: timeout.as_millis() as u64,
            })??;

        Ok(ExecRawOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

fn classify_stage_path(stages_root: &Path, changed: &Path) -> Option<StageWatchEvent> {
    let rel = changed.strip_prefix(stages_root).ok()?;
    let mut comps = rel.components();
    let stage_run_id = comps.next()?.as_os_str().to_str()?.to_string();
    let second = comps.next()?.as_os_str().to_str()?;

    if second == "events.jsonl" && comps.next().is_none() {
        return Some(StageWatchEvent::EventsUpdated { stage_run_id });
    }
    if second == "gates" {
        let file = comps.next()?.as_os_str().to_str()?;
        if file.ends_with(".req.json") && comps.next().is_none() {
            return Some(StageWatchEvent::GateRequestFound {
                stage_run_id,
                gate_file: file.to_string(),
            });
        }
    }
    None
}

fn temp_sibling_path(target: &Path, tag: &str, seq: u64) -> PathBuf {
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("entry");
    let pid = std::process::id();
    let tmp_name = format!(".{file_name}.{tag}.{pid}.{seq}");
    match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    }
}

/// Publish a directory strictly create-only for immutable content-addressed bundles (P1 #5).
/// Never invokes mutable in-place directory sync on an existing destination.
async fn publish_dir_create_only(src: &Path, dst: &Path) -> TransportResult<bool> {
    let meta = fs::symlink_metadata(src).await?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(TransportError::SymlinkNotAllowed(
            src.to_string_lossy().into_owned(),
        ));
    }
    if fs::try_exists(dst).await? {
        return Ok(false);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).await?;
    }
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_dir = temp_sibling_path(dst, "imm", seq);
    let src_owned = src.to_path_buf();
    let tmp_owned = tmp_dir.clone();
    let copy_res =
        tokio::task::spawn_blocking(move || copy_dir_recursive_no_symlinks(&src_owned, &tmp_owned))
            .await
            .map_err(|e| TransportError::Io(std::io::Error::other(e.to_string())))?;
    if let Err(err) = copy_res {
        let _ = fs::remove_dir_all(&tmp_dir).await;
        return Err(err);
    }

    match fs::rename(&tmp_dir, dst).await {
        Ok(()) => Ok(true),
        Err(err) => {
            let _ = fs::remove_dir_all(&tmp_dir).await;
            if fs::try_exists(dst).await.unwrap_or(false) {
                Ok(false)
            } else {
                Err(TransportError::Io(err))
            }
        }
    }
}

/// Copy a file or directory safely without ever following symlinks or leaving `dst` absent.
///
/// - Rejects symlinks and non-regular entries using `symlink_metadata` (prevents escaping source tree).
/// - Single file: atomic temp-file + rename.
/// - New directory (e.g. content-addressed bundle): stages completely into sibling temp dir, then
///   single atomic `rename` (never partially visible).
/// - Existing directory: atomically replaces files in-place via per-file temp+rename and prunes
///   stale entries without ever unlinking/removing `dst` itself.
async fn copy_path_atomic(src: &Path, dst: &Path) -> TransportResult<()> {
    let meta = fs::symlink_metadata(src).await?;
    if meta.file_type().is_symlink() || (!meta.is_file() && !meta.is_dir()) {
        return Err(TransportError::SymlinkNotAllowed(
            src.to_string_lossy().into_owned(),
        ));
    }
    if meta.is_file() {
        let bytes = fs::read(src).await?;
        let local = LocalTransport::local();
        return local.write_file_atomic(dst, &bytes).await;
    }

    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).await?;
    }

    if !fs::try_exists(dst).await? {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_dir = temp_sibling_path(dst, "dir", seq);
        let src_owned = src.to_path_buf();
        let tmp_owned = tmp_dir.clone();

        let copy_res = tokio::task::spawn_blocking(move || {
            copy_dir_recursive_no_symlinks(&src_owned, &tmp_owned)
        })
        .await
        .map_err(|e| TransportError::Io(std::io::Error::other(e.to_string())))?;
        if let Err(err) = copy_res {
            let _ = fs::remove_dir_all(&tmp_dir).await;
            return Err(err);
        }

        if let Err(err) = fs::rename(&tmp_dir, dst).await {
            let _ = fs::remove_dir_all(&tmp_dir).await;
            // Another writer may have published the immutable directory concurrently.
            if fs::try_exists(dst).await.unwrap_or(false) {
                return Ok(());
            }
            return Err(TransportError::Io(err));
        }
        return Ok(());
    }

    let dst_meta = fs::symlink_metadata(dst).await?;
    if dst_meta.file_type().is_symlink() || !dst_meta.is_dir() {
        return Err(TransportError::SymlinkNotAllowed(
            dst.to_string_lossy().into_owned(),
        ));
    }

    let src_owned = src.to_path_buf();
    let dst_owned = dst.to_path_buf();
    tokio::task::spawn_blocking(move || sync_dir_in_place_no_symlinks(&src_owned, &dst_owned))
        .await
        .map_err(|e| TransportError::Io(std::io::Error::other(e.to_string())))??;
    Ok(())
}

fn copy_dir_recursive_no_symlinks(src: &Path, dst: &Path) -> TransportResult<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let meta = std::fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() || (!meta.is_dir() && !meta.is_file()) {
            return Err(TransportError::SymlinkNotAllowed(
                src_path.to_string_lossy().into_owned(),
            ));
        }
        let dst_path = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_recursive_no_symlinks(&src_path, &dst_path)?;
        } else {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn sync_dir_in_place_no_symlinks(src: &Path, dst: &Path) -> TransportResult<()> {
    std::fs::create_dir_all(dst)?;
    let mut keep_names = std::collections::BTreeSet::new();

    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let meta = std::fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() || (!meta.is_dir() && !meta.is_file()) {
            return Err(TransportError::SymlinkNotAllowed(
                src_path.to_string_lossy().into_owned(),
            ));
        }
        let name = entry.file_name();
        keep_names.insert(name.clone());
        let dst_path = dst.join(&name);

        if meta.is_dir() {
            if let Ok(existing) = std::fs::symlink_metadata(&dst_path)
                && (existing.file_type().is_symlink() || !existing.is_dir())
            {
                std::fs::remove_file(&dst_path)?;
            }
            sync_dir_in_place_no_symlinks(&src_path, &dst_path)?;
        } else {
            if let Ok(existing) = std::fs::symlink_metadata(&dst_path) {
                if existing.file_type().is_symlink() {
                    std::fs::remove_file(&dst_path)?;
                } else if existing.is_dir() {
                    std::fs::remove_dir_all(&dst_path)?;
                }
            }
            let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let tmp = temp_sibling_path(&dst_path, "sync", seq);
            std::fs::copy(&src_path, &tmp)?;
            if let Err(err) = std::fs::rename(&tmp, &dst_path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(TransportError::Io(err));
            }
        }
    }

    for entry in std::fs::read_dir(dst)? {
        let entry = entry?;
        if !keep_names.contains(&entry.file_name()) {
            let p = entry.path();
            let meta = std::fs::symlink_metadata(&p)?;
            if meta.is_dir() {
                std::fs::remove_dir_all(&p)?;
            } else {
                std::fs::remove_file(&p)?;
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn create_symlink_platform(target: &Path, link: &Path) -> TransportResult<()> {
    std::os::unix::fs::symlink(target, link)
        .map_err(|e| TransportError::SymlinkFailed(e.to_string()))
}

#[cfg(not(unix))]
fn create_symlink_platform(_target: &Path, _link: &Path) -> TransportResult<()> {
    Err(TransportError::SymlinkFailed(
        "symlink unsupported on non-unix target".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read_complete_lf_lines;

    fn make_tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aifragments-transport-{name}-{}-{}",
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create tmp dir");
        dir
    }

    #[tokio::test]
    async fn atomic_write_append_and_lf_framed_offset_reads() {
        let dir = make_tmp_dir("lf");
        let transport = LocalTransport::local();
        let events_path = dir.join("events.jsonl");

        // Missing file returns empty at same offset
        let (off0, lines0) = read_complete_lf_lines(&transport, &events_path, 0)
            .await
            .expect("missing file read");
        assert_eq!(off0, 0);
        assert!(lines0.is_empty());

        // Reject embedded newline on append_line
        assert!(matches!(
            transport.append_line(&events_path, "a\nb").await,
            Err(TransportError::LineContainsNewline)
        ));

        // Append complete line + write trailing partial line directly
        transport
            .append_line(&events_path, r#"{"kind":"agent_started","ts_ms":1}"#)
            .await
            .expect("append line");
        {
            let mut f = OpenOptions::new()
                .append(true)
                .open(&events_path)
                .await
                .unwrap();
            f.write_all(br#"{"kind":"turn_end","partial":true"#)
                .await
                .unwrap();
        }

        // Only complete LF-terminated line is consumed
        let (off1, lines1) = read_complete_lf_lines(&transport, &events_path, 0)
            .await
            .expect("first read");
        assert_eq!(lines1.len(), 1);
        assert_eq!(lines1[0], br#"{"kind":"agent_started","ts_ms":1}"#);
        assert_eq!(off1, (lines1[0].len() + 1) as u64);

        // Complete the partial line and read from `off1`
        {
            let mut f = OpenOptions::new()
                .append(true)
                .open(&events_path)
                .await
                .unwrap();
            f.write_all(b"}\n").await.unwrap();
        }
        let (off2, lines2) = read_complete_lf_lines(&transport, &events_path, off1)
            .await
            .expect("second read");
        assert_eq!(lines2.len(), 1);
        assert_eq!(lines2[0], br#"{"kind":"turn_end","partial":true}"#);
        assert!(off2 > off1);

        // Atomic write replaces content cleanly
        let gate_path = dir.join("gates/g1.res.json");
        transport
            .write_file_atomic(&gate_path, br#"{"ok":true}"#)
            .await
            .expect("atomic write");
        assert_eq!(fs::read(&gate_path).await.unwrap(), br#"{"ok":true}"#);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn watch_stages_detects_events_and_gate_requests() {
        let dir = make_tmp_dir("watch");
        let stages_root = dir.join("stages");
        let transport = LocalTransport::local().with_reconcile_interval(Duration::from_millis(150));

        let mut handle = transport
            .watch_stages(&stages_root)
            .await
            .expect("start watcher");

        let stage_dir = stages_root.join("stage-01");
        transport
            .append_line(
                &stage_dir.join("events.jsonl"),
                r#"{"kind":"agent_started","ts_ms":1}"#,
            )
            .await
            .expect("write events");
        transport
            .write_file_atomic(&stage_dir.join("gates/g-1.req.json"), br#"{"type":"ask"}"#)
            .await
            .expect("write gate req");

        let mut saw_events = false;
        let mut saw_gate = false;
        let mut saw_tick = false;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline && !(saw_events && saw_gate && saw_tick) {
            if let Ok(Some(evt)) =
                tokio::time::timeout(Duration::from_millis(400), handle.rx.recv()).await
            {
                match evt {
                    StageWatchEvent::EventsUpdated { stage_run_id }
                        if stage_run_id == "stage-01" =>
                    {
                        saw_events = true;
                    }
                    StageWatchEvent::GateRequestFound {
                        stage_run_id,
                        gate_file,
                    } if stage_run_id == "stage-01" && gate_file == "g-1.req.json" => {
                        saw_gate = true;
                    }
                    StageWatchEvent::ReconcileTick => {
                        saw_tick = true;
                    }
                    _ => {}
                }
            }
        }

        assert!(saw_tick, "expected reconcile tick");
        assert!(
            saw_events || saw_gate,
            "expected at least one OS fs-watch notification for stage-01"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn exec_supports_stdin_and_enforces_timeout() {
        let transport = LocalTransport::local();
        let out = transport
            .exec_with_stdin(
                &["cat".into()],
                None,
                b"hello-stdin",
                Duration::from_secs(3),
            )
            .await
            .expect("cat stdin");
        assert_eq!(out.exit_code, 0);
        assert_eq!(out.stdout, "hello-stdin");

        let err = transport
            .exec(
                &["sleep".into(), "5".into()],
                None,
                Duration::from_millis(80),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, TransportError::Timeout { .. }));

        // Large stdin to a child that never reads stdin MUST still honor timeout (P1-5)
        let big_stdin = vec![b'x'; 256 * 1024];
        let stdin_timeout = transport
            .exec_with_stdin(
                &["sleep".into(), "5".into()],
                None,
                &big_stdin,
                Duration::from_millis(120),
            )
            .await
            .unwrap_err();
        assert!(matches!(stdin_timeout, TransportError::Timeout { .. }));
    }

    #[tokio::test]
    async fn push_path_rejects_symlinks_in_checkpoint_tree_and_updates_in_place() {
        let dir = make_tmp_dir("symlink-copy");
        let transport = LocalTransport::local();

        let outside = dir.join("secret-outside.txt");
        std::fs::write(&outside, "top-secret").unwrap();

        let src_dir = dir.join("src-artifacts");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("plan.md"), "v1").unwrap();
        let dst_dir = dir.join("dst-artifacts");

        // Initial clean copy succeeds
        transport.push_path(&src_dir, &dst_dir).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dst_dir.join("plan.md")).unwrap(),
            "v1"
        );

        // In-place update replaces content cleanly, including dir <-> file transitions
        std::fs::write(src_dir.join("plan.md"), "v2").unwrap();
        std::fs::create_dir_all(src_dir.join("entry")).unwrap();
        std::fs::write(src_dir.join("entry/nested.txt"), "inside-dir").unwrap();
        transport.push_path(&src_dir, &dst_dir).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dst_dir.join("plan.md")).unwrap(),
            "v2"
        );
        assert_eq!(
            std::fs::read_to_string(dst_dir.join("entry/nested.txt")).unwrap(),
            "inside-dir"
        );

        // Flip directory -> regular file
        std::fs::remove_dir_all(src_dir.join("entry")).unwrap();
        std::fs::write(src_dir.join("entry"), "now-a-file").unwrap();
        transport.push_path(&src_dir, &dst_dir).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dst_dir.join("entry")).unwrap(),
            "now-a-file"
        );

        // Flip regular file -> directory
        std::fs::remove_file(src_dir.join("entry")).unwrap();
        std::fs::create_dir_all(src_dir.join("entry")).unwrap();
        std::fs::write(src_dir.join("entry/again.txt"), "dir-again").unwrap();
        transport.push_path(&src_dir, &dst_dir).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dst_dir.join("entry/again.txt")).unwrap(),
            "dir-again"
        );

        // Adding a symlink inside source tree MUST be rejected without copying target
        transport
            .ensure_symlink(&outside, &src_dir.join("escape.txt"))
            .await
            .unwrap();
        let dst2 = dir.join("dst-escape");
        let err = transport.push_path(&src_dir, &dst2).await.unwrap_err();
        assert!(matches!(err, TransportError::SymlinkNotAllowed(_)));
        assert!(!dst2.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
