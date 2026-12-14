//! Algorithm and schema version constants.
//!
//! Bumping any of these invalidates cached data; see the version-key helpers in
//! cs-store.

/// Version of the emitted fingerprint format (hashes, words, embeddings).
pub const ALGORITHM_VERSION: u32 = 1;

/// Version of the SQLite schema (see cs-store schema migrations).
pub const SCHEMA_VERSION: u32 = 1;

/// Version of the pairwise comparison semantics.
pub const SETTINGS_VERSION: u32 = 1;
