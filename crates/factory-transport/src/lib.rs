pub mod error;
pub mod local;

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use factory_domain::{
    MAX_SAFE_JS_INT, NodeHealth, NodeId, TransportKind, extract_complete_lf_lines,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

pub use error::{TransportError, TransportResult};
pub use local::LocalTransport;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Byte-exact command output for binary/non-UTF-8-safe operations (e.g. git diffs over `NodeTransport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecRawOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageWatchEvent {
    EventsUpdated {
        stage_run_id: String,
    },
    GateRequestFound {
        stage_run_id: String,
        gate_file: String,
    },
    ReconcileTick,
}

/// Handle owning a live per-node stage watcher stream.
/// Dropping the handle stops the underlying OS watcher and reconciliation task cleanly.
pub struct StageWatchHandle {
    pub rx: mpsc::Receiver<StageWatchEvent>,
    _guard: Box<dyn Send + Sync>,
}

/// Strict coordinator-initiated transport seam (RFC-001).
///
/// Invariant: Worker nodes never initiate inbound connections back to the Coordinator.
/// `LocalTransport` (M1) and `SshTransport` (M2) implement this exact trait.
#[async_trait]
pub trait NodeTransport: Send + Sync {
    fn node_id(&self) -> &NodeId;
    fn kind(&self) -> TransportKind;

    /// Verify node reachability and toolchain availability (`git`, multiplexer, harness).
    async fn health_check(&self) -> TransportResult<NodeHealth>;

    /// Execute a bounded command on the node (no shell interpolation).
    async fn exec(
        &self,
        cmd: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> TransportResult<ExecOutput>;

    /// Execute a bounded command on the node preserving raw stdout/stderr bytes (no lossy UTF-8 decoding).
    async fn exec_raw(
        &self,
        cmd: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> TransportResult<ExecRawOutput> {
        let out = self.exec(cmd, cwd, timeout).await?;
        Ok(ExecRawOutput {
            exit_code: out.exit_code,
            stdout: out.stdout.into_bytes(),
            stderr: out.stderr.into_bytes(),
        })
    }

    /// Execute a bounded command on the node with raw bytes piped to stdin.
    async fn exec_with_stdin(
        &self,
        cmd: &[String],
        cwd: Option<&Path>,
        stdin_bytes: &[u8],
        timeout: Duration,
    ) -> TransportResult<ExecOutput>;

    /// Ensure a directory hierarchy exists on the node.
    async fn ensure_dir(&self, remote: &Path) -> TransportResult<()>;

    /// Create or replace a symlink on the node (`link_path` -> `target_path`).
    async fn ensure_symlink(&self, target_path: &Path, link_path: &Path) -> TransportResult<()>;

    /// Check whether a path exists on the node.
    async fn path_exists(&self, remote: &Path) -> TransportResult<bool>;

    /// Push a local file or directory atomically to the node.
    async fn push_path(&self, local: &Path, remote: &Path) -> TransportResult<()>;

    /// Publish a local directory to `remote` strictly create-only (immutable bundle publication).
    /// Returns `Ok(true)` if newly published via atomic rename, or `Ok(false)` if `remote`
    /// already existed (never mutating or overwriting an existing destination).
    async fn push_dir_create_only(&self, local: &Path, remote: &Path) -> TransportResult<bool>;

    /// Pull a remote file or directory to a local destination.
    async fn pull_path(&self, remote: &Path, local: &Path) -> TransportResult<()>;

    /// Write bytes atomically on the node (unique temp file in same dir + rename).
    async fn write_file_atomic(&self, remote: &Path, bytes: &[u8]) -> TransportResult<()>;

    /// Append a single LF-terminated line to a JSONL file (rejects embedded `\r`/`\n`).
    async fn append_line(&self, remote: &Path, line: &str) -> TransportResult<()>;

    /// Read raw bytes from `remote` starting at `offset`, returning `(raw_end_offset, bytes)`.
    /// Returns `(offset, vec![])` if the file does not yet exist or `offset >= len`.
    async fn read_from_offset(&self, remote: &Path, offset: u64)
    -> TransportResult<(u64, Vec<u8>)>;

    /// Safely read at most `max_bytes` from a regular non-symlink file strictly contained under
    /// `root_dir`, returning `Ok(None)` if missing or `Ok(Some((bytes, truncated)))` (P0 #5).
    async fn read_bounded_contained_file(
        &self,
        root_dir: &Path,
        rel_path: &str,
        max_bytes: usize,
    ) -> TransportResult<Option<(Vec<u8>, bool)>>;

    /// List sorted entry names inside a directory (empty Vec if directory does not exist yet).
    async fn list_dir(&self, remote: &Path) -> TransportResult<Vec<String>>;

    /// Open a single multiplexed per-node event/gate watcher stream for all active stages.
    async fn watch_stages(&self, stages_root: &Path) -> TransportResult<StageWatchHandle>;
}

/// Read only complete LF-terminated (`0x0A`) lines starting from `offset`, returning
/// `(new_committed_offset, complete_lines)`.
///
/// Partial trailing lines are NOT consumed and `new_committed_offset` stops strictly at
/// the last `0x0A` byte so torn JSONL writes are never dropped or corrupted.
pub async fn read_complete_lf_lines(
    transport: &dyn NodeTransport,
    remote: &Path,
    offset: u64,
) -> TransportResult<(u64, Vec<Vec<u8>>)> {
    validate_offset(offset)?;
    let (_raw_end, raw_bytes) = transport.read_from_offset(remote, offset).await?;
    if raw_bytes.is_empty() {
        return Ok((offset, Vec::new()));
    }
    let (slices, consumed) = extract_complete_lf_lines(&raw_bytes);
    let new_offset =
        offset
            .checked_add(consumed as u64)
            .ok_or(TransportError::OffsetOutOfRange {
                offset: u64::MAX,
                max: MAX_SAFE_JS_INT,
            })?;
    validate_offset(new_offset)?;
    let lines = slices.into_iter().map(|s| s.to_vec()).collect();
    Ok((new_offset, lines))
}

pub(crate) fn validate_offset(offset: u64) -> TransportResult<()> {
    if offset > MAX_SAFE_JS_INT {
        return Err(TransportError::OffsetOutOfRange {
            offset,
            max: MAX_SAFE_JS_INT,
        });
    }
    Ok(())
}
