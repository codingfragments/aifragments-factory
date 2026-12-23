use factory_domain::WorkspaceError;
use factory_harness::HarnessError;
use factory_memory::MemoryError;
use factory_mux::MuxError;
use factory_plugins::PluginError;
use factory_store::StoreError;
use factory_transport::TransportError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("store error: {0}")]
    Store(#[from] StoreError),

    #[error("memory error: {0}")]
    Memory(#[from] MemoryError),

    #[error("transport error: {0}")]
    Transport(#[from] TransportError),

    #[error("multiplexer error: {0}")]
    Mux(#[from] MuxError),

    #[error("harness error: {0}")]
    Harness(#[from] HarnessError),

    #[error("plugin error: {0}")]
    Plugin(#[from] PluginError),

    #[error("workspace error: {0}")]
    Workspace(#[from] WorkspaceError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid workflow `{workflow_id}`: {reason}")]
    InvalidWorkflow { workflow_id: String, reason: String },

    #[error("invalid identifier `{field}` (`{value}`): {reason}")]
    InvalidIdentifier {
        field: &'static str,
        value: String,
        reason: String,
    },

    #[error("stage attempt `{attempt_id}` lost its admission reservation before spawn")]
    ReservationLost { attempt_id: String },

    #[error("git command failed in `{repo}`: {message}")]
    GitFailed { repo: String, message: String },

    #[error("invalid bundle resource `{path}`: {reason}")]
    InvalidBundleResource { path: String, reason: String },

    #[error("immutable bundle integrity conflict at `{path}`: {reason}")]
    BundleIntegrityConflict { path: String, reason: String },

    #[error("not found: {entity} `{id}`")]
    NotFound { entity: &'static str, id: String },

    #[error("invalid plan.yaml: {0}")]
    InvalidPlanYaml(String),

    #[error("malformed {artifact}: {reason}")]
    InvalidArtifactSchema {
        artifact: &'static str,
        reason: String,
    },

    #[error("invalid engine state: {0}")]
    InvalidState(String),
}

pub type EngineResult<T> = Result<T, EngineError>;
