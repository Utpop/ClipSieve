//! Matching and confirmation for ClipSieve.
//!
//! Three stages live here: audio segment search, dense embedding offset voting
//! (delegated to cs-ai), and burst frame confirmation. The crate also owns the
//! grouping pass that turns pairs into user facing groups.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod audio;
pub mod cluster;
pub mod error;
pub mod verify;

pub use audio::{
    bit_similarity, find_shared_audio, find_shared_audio_with_progress, passes_share_filter,
    passes_similarity_filter, segments_to_ranges, Segment, Track, TrackMatch,
};
pub use cluster::{clip_side, cluster, ClusterConfig, FileFacts};
pub use error::MatchError;
pub use verify::{burst_times, is_dark, verify_pair, VisualVerdict};
