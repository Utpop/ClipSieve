//! Errors raised by the storage layer.

/// Failures that can occur while opening or writing the database.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The SQLite driver reported an error.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// The path of the database could not be created.
    #[error("database io error: {0}")]
    Io(#[from] std::io::Error),

    /// The on disk schema is newer than this build understands.
    #[error("schema version {found} is newer than the supported {supported}")]
    FutureSchema {
        /// Version found in the database.
        found: u32,
        /// Highest version this build supports.
        supported: u32,
    },

    /// A stored fingerprint was produced by a different algorithm version.
    #[error("fingerprint key mismatch: stored {stored}, current {current}")]
    FingerprintKeyMismatch {
        /// Key recorded in the database.
        stored: String,
        /// Key computed from the current configuration.
        current: String,
    },

    /// A row could not be decoded back into a typed value.
    #[error("corrupt row in {table}: {detail}")]
    Corrupt {
        /// Table that produced the bad row.
        table: &'static str,
        /// What was wrong with it.
        detail: String,
    },
}
