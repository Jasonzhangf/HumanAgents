//! Explicit fail-fast error types for `mini-store`.

use std::path::PathBuf;
use thiserror::Error;

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("JSON error at {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("invalid identifier for {label}: {value:?}")]
    InvalidId { label: &'static str, value: String },

    #[error("invalid path {path}: {reason}")]
    InvalidPath { path: PathBuf, reason: String },

    #[error("lease CAS conflict for {entity_id}: expected epoch {expected_epoch}, actual {actual_epoch}")]
    LeaseConflict {
        entity_id: String,
        expected_epoch: u64,
        actual_epoch: u64,
    },

    #[error("immutable version directory already exists: {path}")]
    VersionExists { path: PathBuf },

    #[error("record not found: {kind} {id}")]
    NotFound { kind: String, id: String },

    #[error("corrupt archive entry at {path}: {reason}")]
    ArchiveCorrupt { path: PathBuf, reason: String },

    #[error("unsupported entity operation: {0}")]
    UnsupportedEntity(String),
}

impl StoreError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    pub fn json(path: impl Into<PathBuf>, source: serde_json::Error) -> Self {
        Self::Json {
            path: path.into(),
            source,
        }
    }
}
