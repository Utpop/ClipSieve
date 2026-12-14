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

    /// The caller cancelled while confirming a pair.
    ///
    /// A separate variant rather than a `Parameter` string: the pipeline maps this
    /// back onto its own cancellation error, and a caller that asked to stop should not
    /// see a message about an invalid parameter.
    #[error("cancelled")]
    Cancelled,
}
