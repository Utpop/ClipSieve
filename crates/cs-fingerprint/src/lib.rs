//! Perceptual video and audio fingerprinting for ClipSieve.
//!
//! This crate is pure computation: it never spawns a process and never touches
//! the filesystem. Frames and PCM arrive from cs-media, hashes and word streams
//! leave towards cs-index and cs-match.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod align;
pub mod border;
pub mod chroma;
pub mod error;
pub mod pdq;
pub mod visual;

pub use align::{dense_timestamps, normalize_rate, sample_times, snap_to_frame};
pub use border::{crop_to_gray32, BorderDetector};
pub use chroma::{classify, ChromaWordStream};
pub use error::FingerprintError;
pub use pdq::{pdq_from_flipped, pdq_from_gray32, quality_of};
pub use visual::{
    build_samples, build_samples_with_aspect, count_matches, dense_visual_from_rgb224,
    plan_sample_times, MatchCounts,
};
