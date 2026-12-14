//! Candidate generation for ClipSieve.
//!
//! Two indexes live here: a duration sorter that finds plausible re-encodes, and
//! an inverted word index that finds shared audio. Neither decides anything; they
//! only narrow the pairs that the matcher then confirms.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod buckets;
pub mod error;
pub mod inverted;

pub use buckets::{containment_pairs, duration_pairs, PairCandidate, TimedFile};
pub use error::IndexError;
pub use inverted::{AudioIndex, Posting};
