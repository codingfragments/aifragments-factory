use factory_domain::WorkspaceError;
use factory_mux::MuxError;
use factory_transport::TransportError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HarnessError {
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),

    #[error("multiplexer error: {0}")]
    Mux(#[from] MuxError),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid workspace: {0}")]
    Workspace(#[from] WorkspaceError),

    #[error("persona `{0}` has no models configured")]
    NoModelsConfigured(String),

    #[error("invalid command sequence `{seq}` (must be 1..=2^53-1)")]
    InvalidCommandSeq { seq: u64 },

    #[error("invalid resource path `{0}` (must be a safe relative path without `..`)")]
    InvalidResourcePath(String),

    #[error("command `{0}` is not supported by PTY fallback harness")]
    UnsupportedInPtyMode(&'static str),

    #[error(
        "harness profile `{profile_id}` uses kind `{kind}` which is not yet executable by PiHarnessAdapter"
    )]
    UnsupportedHarnessKind { profile_id: String, kind: String },
}

pub type HarnessResult<T> = Result<T, HarnessError>;
