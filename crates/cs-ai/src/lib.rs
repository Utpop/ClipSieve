//! Dense embedding sub-clip detection.
//!
//! The crate splits in two halves that can be used independently:
//!
//! - arithmetic over quantized embeddings ( [embedding] ) and offset voting over
//!   timelines ( [vote] ), which are pure and always available;
//! - the ONNX Runtime backed embedder ( [onnx] ), compiled only with the onnx
//!   feature so that the rest of the workspace builds without the runtime.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod embedding;
pub mod error;
pub mod shared;
pub mod vote;

#[cfg(feature = "onnx")]
pub mod onnx;

pub use embedding::{
    cosine, hamming, l2_normalize, quantize, sign_signature, signature_bound, SIGN_WORDS,
};
pub use error::AiError;
pub use vote::{
    adaptive_min_hits, grid_intervals, match_timeline_parts, match_timeline_parts_timed,
    match_timelines, meets_min_duration, PartialMatch, VoteConfig,
};

#[cfg(feature = "onnx")]
pub use onnx::{default_model_path, Embedder};
pub use shared::{embed_batch, with_embedder};
