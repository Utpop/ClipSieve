//! Errors raised by the pipeline.

use std::path::PathBuf;

/// Failures that stop a scan or a comparison.
#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    /// Media tools could not be discovered.
    #[error("{0}")]
    Media(#[from] cs_media::MediaError),

    /// The database could not be opened or written.
    #[error("{0}")]
    Store(#[from] cs_store::StoreError),

    /// A fingerprint computation failed.
    #[error("{0}")]
    Fingerprint(#[from] cs_fingerprint::FingerprintError),

    /// The embedding model could not be loaded or run.
    #[error("{0}")]
    Ai(#[from] cs_ai::AiError),

    /// Matching failed.
    #[error("{0}")]
    Match(#[from] cs_match::MatchError),

    /// The caller requested cancellation.
    #[error("cancelled")]
    Cancelled,

    /// A file or folder could not be read or written by this crate itself.
    #[error("{0}")]
    Io(#[from] std::io::Error),

    /// A database transaction failed outside the typed store helpers.
    #[error("{0}")]
    Sql(#[from] rusqlite::Error),

    /// A report document could not be serialized.
    #[error("{0}")]
    Json(#[from] serde_json::Error),

    /// A component download failed.
    #[error("下载失败：{0}")]
    Download(String),

    /// A folder could not be walked.
    #[error("cannot read {path}: {detail}")]
    Walk {
        /// Folder that failed.
        path: PathBuf,
        /// Underlying description.
        detail: String,
    },

    /// The AI pass was requested on a library too large for full pairing.
    #[error("too many files without audio for the AI pass: {count} exceeds the limit {limit}; run the scan in batches or enable the audio pass")]
    TooManyVisualCandidates {
        /// Number of audio-less files that would need full pairing.
        count: usize,
        /// Configured limit.
        limit: usize,
    },
}
