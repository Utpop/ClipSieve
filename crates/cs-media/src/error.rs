//! Errors raised while driving external media tools.

use std::path::PathBuf;

/// Everything that can go wrong while talking to ffmpeg or ffprobe.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    /// The binary could not be found; the message carries a fix hint.
    #[error("missing {program}: {hint}")]
    ProgramNotFound {
        /// Binary name that was searched for.
        program: String,
        /// Actionable suggestion for the user.
        hint: String,
    },

    /// The binary exists but reported no usable version.
    #[error("{program} version not recognised: {detail}")]
    BadVersion {
        /// Binary that was probed.
        program: String,
        /// First line of its output.
        detail: String,
    },

    /// Spawning or talking to the child process failed.
    #[error("process io error: {0}")]
    Io(#[from] std::io::Error),

    /// The child produced no output for longer than the read timeout.
    #[error("external process timed out after {secs} s")]
    Timeout {
        /// Timeout that fired, in seconds.
        secs: u64,
    },

    /// The caller cancelled the operation.
    #[error("operation cancelled")]
    Cancelled,

    /// The child exited with a non zero status.
    #[error("{program} exited with {code:?}: {stderr}")]
    Exit {
        /// Binary that failed.
        program: String,
        /// Exit code, when the platform reported one.
        code: Option<i32>,
        /// Captured standard error, trimmed.
        stderr: String,
    },

    /// ffprobe returned JSON that does not match the expected shape.
    #[error("probe failed for {path}: {detail}")]
    Probe {
        /// File that was probed.
        path: PathBuf,
        /// What was missing or malformed.
        detail: String,
    },

    /// A frame or PCM chunk could not be decoded.
    #[error("decode failed for {path}: {detail}")]
    Decode {
        /// File that was decoded.
        path: PathBuf,
        /// Description of the failure.
        detail: String,
    },
}
