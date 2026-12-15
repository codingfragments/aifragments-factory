use thiserror::Error;

#[derive(Debug, Error)]
pub enum MuxError {
    #[error("multiplexer command `{command}` failed (exit {exit_code}): {stderr}")]
    CommandFailed {
        command: String,
        exit_code: i32,
        stderr: String,
    },

    #[error("multiplexer command `{command}` timed out after {timeout_ms}ms")]
    Timeout { command: String, timeout_ms: u64 },

    #[error("failed to parse multiplexer JSON output for `{command}`: {message}")]
    InvalidJson { command: String, message: String },

    #[error("spawn spec command must not be empty")]
    EmptyCommand,

    #[error("refusing to pass potential secret env var `{key}` via multiplexer `--env`")]
    ForbiddenSecretEnv { key: String },

    #[error("invalid env key `{key}`")]
    InvalidEnvKey { key: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type MuxResult<T> = Result<T, MuxError>;
