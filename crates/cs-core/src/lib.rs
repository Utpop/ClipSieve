//! Shared domain model, configuration, error and progress types for ClipSieve.
//!
//! Every other crate in the workspace depends on this crate; it performs no I/O,
//! spawns no threads and holds no runtime dependency beyond serde/toml.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod config;
pub mod error;
pub mod fingerprint;
pub mod fsx;
pub mod progress;
pub mod result;
pub mod time;
pub mod types;
pub mod version;

pub use config::{
    AiConfig, AudioConfig, Config, MatchConfig, MediaConfig, NetworkConfig, ProxyMode, StoreConfig,
    VisualConfig,
};
pub use error::CoreError;
pub use fingerprint::{AudioFingerprint, AudioState, Border, DenseTimeline, VisualSample};
pub use progress::{CancelToken, Cancelled, NoopSink, PauseToken, Progress, ProgressSink, Stage};
pub use result::{
    AlgorithmFlags, Group, GroupMember, MatchEvidence, MemberRole, PairMatch, RelationKind, Side,
};
pub use types::{
    AudioWord, FileId, Gray32, Gray64, MediaInfo, PdqHash, QuantEmbedding, Rgb224, TimeRange,
};
