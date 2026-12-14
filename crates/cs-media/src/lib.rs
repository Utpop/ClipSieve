//! External process boundary for ClipSieve.
//!
//! Nothing above this crate may build a ffmpeg command line; every decode,
//! probe and audio extraction goes through [MediaTools].
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod args;
pub mod error;
pub mod probe;
pub mod proc;
pub mod tools;
pub mod version;

pub use args::SampleKind;
pub use error::MediaError;
pub use proc::{run_capture, run_streaming, watchdog_window, Output, SpawnSpec};
pub use tools::{concurrency_for, Frame, MediaTools};
pub use version::FfmpegVersion;
