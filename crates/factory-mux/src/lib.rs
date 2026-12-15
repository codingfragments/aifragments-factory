pub mod error;
pub mod rex;

use async_trait::async_trait;
use factory_domain::{CaptureFormat, FocusOutcome, MuxClientInfo, MuxHandle, MuxKind, SpawnSpec};
use serde::{Deserialize, Serialize};

pub use error::{MuxError, MuxResult};
pub use rex::{RexAdapter, RexRunner, TokioRexRunner, validate_non_secret_env};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MuxHealth {
    pub kind: MuxKind,
    pub available: bool,
    pub version: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockStatus {
    Running,
    Exited { exit_code: Option<i32> },
    Missing,
}

/// Multiplexer lifecycle seam (RFC-001).
///
/// Implementations:
/// - `RexAdapter` (M1 primary, local and `ssh://HOST`)
/// - `HerderAdapter` (M2 fallback implementing the exact same 7 core primitives)
/// - `TmuxAdapter` (optional POSIX reference fallback)
#[async_trait]
pub trait MultiplexerAdapter: Send + Sync {
    fn kind(&self) -> MuxKind;

    async fn check_available(&self) -> MuxResult<MuxHealth>;

    async fn ensure_session(&self, label: &str, cwd: &str) -> MuxResult<String>;

    async fn spawn_block(&self, session_id: &str, spec: SpawnSpec) -> MuxResult<MuxHandle>;

    async fn block_status(&self, handle: &MuxHandle) -> MuxResult<BlockStatus>;

    async fn capture(
        &self,
        handle: &MuxHandle,
        format: CaptureFormat,
        trim: bool,
    ) -> MuxResult<String>;

    async fn send_input(&self, handle: &MuxHandle, text: &str, submit: bool) -> MuxResult<()>;

    async fn send_key(&self, handle: &MuxHandle, key: &str) -> MuxResult<()>;

    async fn kill_block(&self, handle: &MuxHandle) -> MuxResult<()>;

    async fn kill_session(&self, session_id: &str) -> MuxResult<()>;

    async fn list_clients(&self) -> MuxResult<Vec<MuxClientInfo>> {
        Ok(Vec::new())
    }

    async fn focus_client(
        &self,
        client_id: Option<&str>,
        handle: &MuxHandle,
    ) -> MuxResult<FocusOutcome>;
}
