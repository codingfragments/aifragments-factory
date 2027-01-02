use factory_domain::{GateStatus, GateValidationError, WorkspaceError};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("ephemeral tasks cannot be archived; delete the finished run instead")]
    EphemeralArchive,

    #[error("invalid workspace: {0}")]
    WorkspaceInvalid(#[from] WorkspaceError),

    #[error("invalid gate payload: {0}")]
    GateInvalid(#[from] GateValidationError),

    #[error("record not found: {entity} `{id}`")]
    NotFound { entity: &'static str, id: String },

    #[error("invalid stored enum value `{value}` for {field}")]
    InvalidEnum { field: &'static str, value: String },

    #[error("byte offset `{offset}` exceeds JSON-safe integer limit `{max}`")]
    OffsetOutOfRange { offset: u64, max: u64 },

    #[error("cannot ingest `{event_count}` event(s) with zero consumed bytes")]
    ZeroByteEventBatch { event_count: usize },

    #[error(
        "stale event offset for attempt `{attempt_id}`: expected `{expected}`, stored `{actual}`"
    )]
    StaleOffset {
        attempt_id: String,
        expected: u64,
        actual: u64,
    },

    #[error("gate `{gate_id}` conflict: {reason}")]
    GateConflict { gate_id: String, reason: String },

    #[error("gate `{gate_id}` is already closed with status `{status:?}`")]
    GateAlreadyClosed { gate_id: String, status: GateStatus },

    #[error("artifact `{artifact_id}` has invalid sha256 digest `{sha256}`")]
    InvalidArtifactDigest { artifact_id: String, sha256: String },

    #[error("memory search limit `{requested}` exceeds maximum `{max}`")]
    SearchLimitOutOfRange { requested: usize, max: usize },

    #[error("transition conflict: {0}")]
    TransitionConflict(String),

    #[error("corrupt stored record: {0}")]
    CorruptRecord(String),
}

pub type StoreResult<T> = Result<T, StoreError>;
