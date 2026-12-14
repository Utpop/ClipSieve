//! Errors raised while building or querying indexes.

/// Failures that can occur in the index layer.
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    /// A track was registered twice with different contents.
    #[error("duplicate track id {0}")]
    DuplicateTrack(u64),

    /// The index was queried before any track was added.
    #[error("index is empty")]
    Empty,
}
