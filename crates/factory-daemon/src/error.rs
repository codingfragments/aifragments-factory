use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use factory_engine::EngineError;
use factory_harness::HarnessError;
use factory_memory::MemoryError;
use factory_mux::MuxError;
use factory_store::StoreError;
use factory_transport::TransportError;
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("bad request: {0}")]
    BadRequest(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("store error: {0}")]
    Store(#[from] StoreError),

    #[error("engine error: {0}")]
    Engine(#[from] EngineError),

    #[error("memory error: {0}")]
    Memory(#[from] MemoryError),

    #[error("transport error: {0}")]
    Transport(#[from] TransportError),

    #[error("multiplexer error: {0}")]
    Mux(#[from] MuxError),

    #[error("harness error: {0}")]
    Harness(#[from] HarnessError),

    #[error("internal error: {0}")]
    Internal(String),
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
    code: &'static str,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            Self::Unauthorized(_) => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            Self::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            Self::Store(StoreError::NotFound { .. }) => (StatusCode::NOT_FOUND, "not_found"),
            Self::Store(
                StoreError::GateConflict { .. }
                | StoreError::GateAlreadyClosed { .. }
                | StoreError::StaleOffset { .. }
                | StoreError::TransitionConflict(_),
            ) => (StatusCode::CONFLICT, "conflict"),
            Self::Store(
                StoreError::EphemeralArchive
                | StoreError::WorkspaceInvalid(_)
                | StoreError::GateInvalid(_)
                | StoreError::OffsetOutOfRange { .. }
                | StoreError::ZeroByteEventBatch { .. }
                | StoreError::InvalidArtifactDigest { .. }
                | StoreError::SearchLimitOutOfRange { .. },
            ) => (StatusCode::BAD_REQUEST, "invalid_input"),
            Self::Store(_) => (StatusCode::INTERNAL_SERVER_ERROR, "store_error"),
            Self::Engine(EngineError::NotFound { .. }) => (StatusCode::NOT_FOUND, "not_found"),
            Self::Engine(
                EngineError::BundleIntegrityConflict { .. }
                | EngineError::Store(
                    StoreError::TransitionConflict(_)
                    | StoreError::GateConflict { .. }
                    | StoreError::GateAlreadyClosed { .. },
                ),
            ) => (StatusCode::CONFLICT, "conflict"),
            Self::Engine(
                EngineError::InvalidWorkflow { .. }
                | EngineError::InvalidIdentifier { .. }
                | EngineError::InvalidBundleResource { .. }
                | EngineError::Workspace(_)
                | EngineError::InvalidPlanYaml(_)
                | EngineError::InvalidArtifactSchema { .. }
                | EngineError::InvalidState(_),
            ) => (StatusCode::BAD_REQUEST, "invalid_engine_input"),
            Self::Engine(_) => (StatusCode::INTERNAL_SERVER_ERROR, "engine_error"),
            Self::Memory(MemoryError::AlreadyExists { .. }) => (StatusCode::CONFLICT, "conflict"),
            Self::Memory(
                MemoryError::UnsafePath { .. }
                | MemoryError::SymlinkNotAllowed(_)
                | MemoryError::InvalidPromotion { .. }
                | MemoryError::FileTooLarge { .. }
                | MemoryError::Yaml { .. }
                | MemoryError::InvalidTopology { .. },
            ) => (StatusCode::BAD_REQUEST, "invalid_memory_input"),
            Self::Memory(_) => (StatusCode::INTERNAL_SERVER_ERROR, "memory_error"),
            Self::Harness(
                HarnessError::Workspace(_)
                | HarnessError::NoModelsConfigured(_)
                | HarnessError::InvalidCommandSeq { .. }
                | HarnessError::InvalidResourcePath(_),
            ) => (StatusCode::BAD_REQUEST, "invalid_harness_input"),
            Self::Harness(_) => (StatusCode::INTERNAL_SERVER_ERROR, "harness_error"),
            Self::Mux(
                MuxError::EmptyCommand
                | MuxError::ForbiddenSecretEnv { .. }
                | MuxError::InvalidEnvKey { .. },
            ) => (StatusCode::BAD_REQUEST, "invalid_mux_input"),
            Self::Mux(_) => (StatusCode::BAD_GATEWAY, "mux_error"),
            Self::Transport(_) => (StatusCode::INTERNAL_SERVER_ERROR, "transport_error"),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
        };

        let body = ErrorBody {
            error: self.to_string(),
            code,
        };
        (status, Json(body)).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
