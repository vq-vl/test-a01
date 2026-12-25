use thiserror::Error;

pub type Result<T> = std::result::Result<T, CommonError>;

#[derive(Debug, Error)]
pub enum CommonError {
    #[error("I/O error ({context}): {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid path {path:?}: {reason}")]
    InvalidPath { path: String, reason: &'static str },

    #[error("path escapes root boundary: {path:?}")]
    PathEscape { path: String },

    #[error("unsafe archive entry {path:?}: {reason}")]
    UnsafeArchiveEntry { path: String, reason: String },

    #[error("archive size limit exceeded (limit {limit_bytes} bytes)")]
    ArchiveLimitExceeded { limit_bytes: u64 },

    #[error("archive error: {0}")]
    Archive(String),

    #[error("invalid installer trailer: {0}")]
    InvalidTrailer(String),

    #[error("integrity verification failed: {0}")]
    IntegrityMismatch(String),

    #[error("crypto error: {0}")]
    Crypto(String),

    #[error("process error: {0}")]
    Process(String),

    #[error("process timed out after {timeout_ms}ms")]
    ProcessTimeout { timeout_ms: u64 },

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("validation error ({field}): {message}")]
    Validation { field: String, message: String },

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

impl CommonError {
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "IO_ERROR",
            Self::InvalidPath { .. } => "INVALID_PATH",
            Self::PathEscape { .. } => "PATH_ESCAPE",
            Self::UnsafeArchiveEntry { .. } => "UNSAFE_ARCHIVE_ENTRY",
            Self::ArchiveLimitExceeded { .. } => "ARCHIVE_LIMIT_EXCEEDED",
            Self::Archive(_) => "ARCHIVE_ERROR",
            Self::InvalidTrailer(_) => "INVALID_TRAILER",
            Self::IntegrityMismatch(_) => "INTEGRITY_MISMATCH",
            Self::Crypto(_) => "CRYPTO_ERROR",
            Self::Process(_) => "PROCESS_ERROR",
            Self::ProcessTimeout { .. } => "PROCESS_TIMEOUT",
            Self::InvalidArgument(_) => "INVALID_ARGUMENT",
            Self::Validation { .. } => "VALIDATION_ERROR",
            Self::Json(_) => "JSON_ERROR",
        }
    }
}
