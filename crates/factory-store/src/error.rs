use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("record not found: {entity} `{id}`")]
    NotFound { entity: &'static str, id: String },

    #[error("invalid stored enum value `{value}` for {field}")]
    InvalidEnum { field: &'static str, value: String },
}

pub type StoreResult<T> = Result<T, StoreError>;
