//! Errors raised by the fingerprinting crate.

/// Failures that can occur while hashing frames or audio.
#[derive(Debug, thiserror::Error)]
pub enum FingerprintError {
    /// A frame had the wrong size for the requested hash.
    #[error("frame size mismatch: expected {expected} bytes, got {got}")]
    FrameSize {
        /// Bytes the hash function requires.
        expected: usize,
        /// Bytes that were supplied.
        got: usize,
    },

    /// The analysis window was too short to produce any word.
    #[error("audio window too short: {samples} samples for frame size {frame_size}")]
    ShortWindow {
        /// Samples supplied.
        samples: usize,
        /// Window length the extractor needs.
        frame_size: usize,
    },

    /// A configuration value would make the calculation meaningless.
    #[error("invalid parameter: {0}")]
    Parameter(String),
}
