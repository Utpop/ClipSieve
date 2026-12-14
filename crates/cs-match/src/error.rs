//! Errors raised while matching.

/// Failures that can occur during matching and confirmation.
#[derive(Debug, thiserror::Error)]
pub enum MatchError {
    /// A configuration value would make the matcher meaningless.
    #[error("invalid match parameter: {0}")]
    Parameter(String),

    /// Frame extraction failed while confirming a pair.
    #[error("media error: {0}")]
    Media(#[from] cs_media::MediaError),
}
