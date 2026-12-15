use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("command `{command}` timed out after {timeout_ms}ms")]
    Timeout { command: String, timeout_ms: u64 },

    #[error("empty command argv")]
    EmptyCommand,

    #[error("line appended to JSONL file must not contain embedded CR or LF characters")]
    LineContainsNewline,

    #[error("byte offset `{offset}` exceeds JSON-safe integer limit `{max}`")]
    OffsetOutOfRange { offset: u64, max: u64 },

    #[error("symlink creation failed: {0}")]
    SymlinkFailed(String),

    #[error("refusing to copy symlink or non-regular entry at `{0}`")]
    SymlinkNotAllowed(String),

    #[error("filesystem watcher error: {0}")]
    Watcher(String),
}

pub type TransportResult<T> = Result<T, TransportError>;
