//! Orchestration for ClipSieve: walking, scanning, comparing and reporting.
//!
//! Both front ends use this crate and nothing below it: the CLI drives the
//! functions directly, the GUI runs them on a worker thread and reads the event
//! channel. Keeping the orchestration here is what lets the GUI stay free of
//! ffmpeg and ONNX types.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod compare;
pub mod components;
pub mod concurrency;
pub mod error;
pub mod events;
pub mod report;
pub mod run;
pub mod scan;
pub mod walker;

pub use compare::{
    compare, compare_with_confirm, compare_with_progress, CompareInput, CompareOutput,
};
pub use components::{download, installed, ComponentKind, ComponentPaths, DownloadProgress};
pub use concurrency::{
    cache_status, count_planned, is_cached, plan_groups, scan_all, CacheStatus, DriveGroup,
    ScanMessage, ScanOutcome, ScanResult,
};
pub use cs_ai::{grid_intervals, match_timelines, VoteConfig};
pub use error::PipelineError;
pub use events::{channel, drain, short_path, ChannelSink, EngineEvent};
pub use run::{
    database_path, export_report, forget_files, load_full_library, load_library, media_tool_status,
    open_database, preview_frame, preview_thumbnail, run_compare, run_scan, stored_report,
    CompareReport, FullLibrary, Library, Previewer, RunEvent, ScanReport, ScanRequest, ToolStatus,
};
pub use scan::{backfill_dense_file, scan_file, DenseBackfill, ScannedFile};
pub use walker::{
    is_same_or_inside, mtime_ns, mtime_of, walk, WalkOptions, WalkedFile, VIDEO_EXTENSIONS,
};
