//! SQLite persistence for ClipSieve.
//!
//! The schema, its migrations, the cache version keys and the typed row helpers
//! all live here so that nothing else in the workspace depends on rusqlite.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod error;
pub mod keys;
pub mod paths;
pub mod repo;
pub mod schema;

pub use error::StoreError;
pub use keys::{combined_key, fingerprint_key, fingerprint_key_legacy_ai_enabled, settings_key};
pub use paths::{per_drive_db, DataDirs};
pub use repo::{
    clear_results, dense_frame_count, find_file, fingerprint_stats, get_audio, get_dense,
    get_dense_interval, get_dense_timestamps, get_dense_visual, get_dense_with_times,
    get_visual_samples, has_dense_timeline, has_dense_visual, list_files, list_groups, list_pairs,
    needs_dense_timestamp_backfill, needs_visual_backfill, put_audio, put_dense, put_dense_timed,
    put_dense_visual, put_visual_samples, remember_settings_key, replace_groups, replace_pairs,
    stored_settings_key, update_dense_timestamps, upsert_file, FileRow, FileStatus,
    FingerprintStat,
};
pub use schema::{meta_get, meta_set, migrate, open, open_memory, CURRENT_VERSION};
