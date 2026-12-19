//! Parallel file scanning, grouped by storage device.
//!
//! Decoding is IO bound and one ffmpeg per core is the fastest arrangement on a
//! solid state disk. On a spinning disk it is the slowest: concurrent seeks make
//! the head jump, which VDF measured as a five to ten times slowdown. Files are
//! therefore grouped by the device they live on, and each group gets its own
//! worker count.
//!
//! Results are written by the caller, never by the workers: SQLite has a single
//! writer, and funnelling every result back through one channel keeps the schema
//! code free of locking.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;

use cs_core::{CancelToken, Config, PauseToken, Progress, ProgressSink, Stage};
use cs_media::MediaTools;
use cs_store::FileStatus;
use tracing::{debug, warn};

use crate::error::PipelineError;
use crate::scan::{
    backfill_dense_file, backfill_dense_timestamps_file, backfill_dense_visual_file,
    backfill_visual_file, scan_file, DenseBackfill, DenseTimestampBackfill, DenseVisualBackfill,
    ScannedFile, VisualBackfill,
};
use crate::walker::WalkedFile;

/// A batch of files sharing one device and therefore one concurrency budget.
#[derive(Clone, Debug)]
pub struct DriveGroup {
    /// Root path the files were found under; used for the device decision.
    pub root: PathBuf,
    /// Files that will be scanned on this device.
    pub files: Vec<WalkedFile>,
    /// Files in this group that only need a missing dense AI timeline; every other
    /// file receives a full fingerprint scan.
    pub backfill: HashSet<PathBuf>,
    /// Files that only need the new geometric visual views recomputed.
    pub visual_backfill: HashSet<PathBuf>,
    /// Files whose dense timeline needs real timestamps: path -> (interval, slots).
    pub timestamp_backfill: HashMap<PathBuf, (u32, usize)>,
    /// Files that only need the dense PDQ sequence rebuilt, with stored timestamps.
    pub dense_visual_backfill: HashMap<PathBuf, Vec<u64>>,
    /// Worker count chosen for this device.
    pub concurrency: usize,
}

/// Groups files by the root they were discovered under and assigns workers.
///
/// Every distinct root gets its own group. Grouping by device would be more
/// precise, but two roots on one disk are indistinguishable from two roots on two
/// disks without querying the mount table, and over-parallelising a single disk is
/// the failure mode that hurts most, so the conservative per-root split is used.
#[must_use]
pub fn plan_groups(files: &[WalkedFile], cfg: &Config, roots: &[PathBuf]) -> Vec<DriveGroup> {
    let mut by_root: HashMap<PathBuf, Vec<WalkedFile>> = HashMap::new();
    for f in files {
        let owner = roots
            .iter()
            .filter(|r| f.path.starts_with(r))
            .max_by_key(|r| r.components().count())
            .cloned()
            .unwrap_or_else(|| f.path.parent().map(Path::to_path_buf).unwrap_or_default());
        by_root.entry(owner).or_default().push(f.clone());
    }
    let mut groups: Vec<DriveGroup> = by_root
        .into_iter()
        .map(|(root, files)| {
            let concurrency = cs_media::concurrency_for(&root, &cfg.media);
            DriveGroup {
                root,
                files,
                backfill: HashSet::new(),
                visual_backfill: HashSet::new(),
                timestamp_backfill: HashMap::new(),
                dense_visual_backfill: HashMap::new(),
                concurrency,
            }
        })
        .collect();
    groups.sort_by(|a, b| a.root.cmp(&b.root));
    groups
}

/// Forwards per-file progress from a worker onto the scan message channel.
struct WorkerSink {
    tx: std::sync::mpsc::SyncSender<ScanMessage>,
    index: usize,
}

impl ProgressSink for WorkerSink {
    fn report(&self, progress: Progress) {
        let partial = progress.partial.max(progress.ratio());
        let _ = self.tx.send(ScanMessage::Progress {
            index: self.index,
            stage: progress.stage,
            partial,
        });
    }
}

/// One finished file, tagged with the position it occupied in the plan.
#[derive(Debug)]
pub struct ScanResult {
    /// Position in the flattened plan, used to keep progress monotonic.
    pub index: usize,
    /// The file that was scanned.
    pub path: PathBuf,
    /// Outcome; an error means this one file failed, not the run.
    pub outcome: Result<ScanOutcome, PipelineError>,
}

/// What the worker did for one planned file.
#[derive(Debug)]
pub enum ScanOutcome {
    /// Full visual, audio and (when enabled) AI fingerprint scan.
    Full(Box<ScannedFile>),
    /// Only the missing dense AI embedding timeline was computed for an already
    /// fingerprinted file; its stored visual/audio fingerprints stay untouched.
    AiBackfill(DenseBackfill),
    /// Only the sampled visual hashes were rebuilt with the new geometric views.
    VisualBackfill(VisualBackfill),
    /// Only real timestamps were attached to an existing dense timeline.
    DenseTimestampBackfill(DenseTimestampBackfill),
    /// Only the dense PDQ sequence was rebuilt without AI inference.
    DenseVisualBackfill(DenseVisualBackfill),
}

/// What a worker reports while the scan runs.
///
/// Started and finished travel on one channel rather than two: the order between
/// them is what lets a reader say "this file is decoding now" without a second
/// synchronisation point, and a single bounded channel keeps the back pressure
/// the same for both.
#[derive(Debug)]
pub enum ScanMessage {
    /// A worker began decoding this file.
    Started {
        /// Position in the flattened plan.
        index: usize,
        /// File being read.
        path: PathBuf,
    },
    /// A worker reported partial progress inside one file.
    ///
    /// A file can take minutes to decode, so reporting only whole files left the bar
    /// sitting at zero and then jumping; this carries the fraction of the current
    /// file that is done to the writer.
    Progress {
        /// Position in the flattened plan.
        index: usize,
        /// Stage the worker is in.
        stage: Stage,
        /// Fraction of this file already processed, in 0..1.
        partial: f32,
    },
    /// A worker finished one file.
    ///
    /// Boxed because a finished file carries its decoded samples and word stream:
    /// at several hundred bytes it would set the size of every message on the
    /// channel, including the tiny "started" ones.
    Finished(Box<ScanResult>),
}

/// Scans every group in parallel and delivers results through a bounded channel.
///
/// The bound matters: without it a fast disk fills memory with decoded samples
/// while the single writer falls behind.
pub fn scan_all(
    tools: &MediaTools,
    groups: &[DriveGroup],
    cfg: &Config,
    sink: &dyn ProgressSink,
    cancel: &CancelToken,
    pause: &PauseToken,
) -> std::sync::mpsc::Receiver<ScanMessage> {
    let total: usize = groups.iter().map(|g| g.files.len()).sum();
    let (tx, rx) = sync_channel::<ScanMessage>(64);
    sink.report(cs_core::Progress::new(
        Stage::Hashing,
        0,
        u64::try_from(total).unwrap_or(0),
    ));

    let mut base = 0usize;
    for group in groups {
        let start_index = base;
        base += group.files.len();
        let files = group.files.clone();
        let workers = group.concurrency.max(1);
        let tx = tx.clone();
        let tools = tools.clone();
        let cfg = cfg.clone();
        let cancel = cancel.clone();
        let pause = pause.clone();
        let backfill = std::sync::Arc::new(group.backfill.clone());
        let visual_backfill = std::sync::Arc::new(group.visual_backfill.clone());
        let timestamp_backfill = std::sync::Arc::new(group.timestamp_backfill.clone());
        let dense_visual_backfill = std::sync::Arc::new(group.dense_visual_backfill.clone());
        std::thread::spawn(move || {
            run_group(
                &tools,
                &files,
                start_index,
                workers,
                &cfg,
                &tx,
                &cancel,
                &pause,
                &backfill,
                &visual_backfill,
                &timestamp_backfill,
                &dense_visual_backfill,
            );
        });
    }
    drop(tx);
    rx
}

fn run_group(
    tools: &MediaTools,
    files: &[WalkedFile],
    base_index: usize,
    workers: usize,
    cfg: &Config,
    tx: &std::sync::mpsc::SyncSender<ScanMessage>,
    cancel: &CancelToken,
    pause: &PauseToken,
    backfill: &std::sync::Arc<HashSet<PathBuf>>,
    visual_backfill: &std::sync::Arc<HashSet<PathBuf>>,
    timestamp_backfill: &std::sync::Arc<HashMap<PathBuf, (u32, usize)>>,
    dense_visual_backfill: &std::sync::Arc<HashMap<PathBuf, Vec<u64>>>,
) {
    // A tiny work queue keeps the workers busy without spawning one thread per
    // file: on a library of thousands of files that would be thousands of stacks.
    if files.is_empty() {
        return;
    }
    let next = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // The file list is shared rather than cloned per worker: a group of ten thousand files
    // with six workers copied the whole vector six times before the first decode.
    let files = std::sync::Arc::new(files.to_vec());
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers.min(files.len()) {
        let next = std::sync::Arc::clone(&next);
        let files = std::sync::Arc::clone(&files);
        let tools = tools.clone();
        let cfg = cfg.clone();
        let cancel = cancel.clone();
        let tx = tx.clone();
        let pause = pause.clone();
        let backfill = std::sync::Arc::clone(backfill);
        let visual_backfill = std::sync::Arc::clone(visual_backfill);
        let timestamp_backfill = std::sync::Arc::clone(timestamp_backfill);
        let dense_visual_backfill = std::sync::Arc::clone(dense_visual_backfill);
        handles.push(std::thread::spawn(move || loop {
            if cancel.is_cancelled() {
                return;
            }
            // Pausing is checked here, before the next file is taken. Relying on the
            // bounded result channel to stall the workers only stopped them once the
            // buffer filled, so a pause took effect up to sixty four files late.
            if !pause.wait() {
                return;
            }
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if i >= files.len() {
                return;
            }
            let file = &files[i];
            // The started message goes out before the decode so the interface can
            // name the file that is being read right now rather than the one that
            // finished a moment ago.
            if tx
                .send(ScanMessage::Started {
                    index: base_index + i,
                    path: file.path.clone(),
                })
                .is_err()
            {
                return;
            }
            // Per-file progress goes onto the same channel as the results: the writer
            // thread owns the run's progress counters, and this keeps the order of
            // "progress" and "finished" messages for one file.
            let sink = WorkerSink {
                tx: tx.clone(),
                index: base_index + i,
            };
            let outcome = if visual_backfill.contains(&file.path) {
                backfill_visual_file(&tools, &file.path, &cfg, &sink, &cancel)
                    .map(ScanOutcome::VisualBackfill)
            } else if let Some(&(interval_ms, frame_count)) = timestamp_backfill.get(&file.path) {
                backfill_dense_timestamps_file(
                    &tools,
                    &file.path,
                    interval_ms,
                    frame_count,
                    &sink,
                    &cancel,
                )
                .map(ScanOutcome::DenseTimestampBackfill)
            } else if let Some(timestamps) = dense_visual_backfill.get(&file.path) {
                backfill_dense_visual_file(
                    &tools,
                    &file.path,
                    &cfg,
                    Some(timestamps),
                    &sink,
                    &cancel,
                )
                .map(ScanOutcome::DenseVisualBackfill)
            } else if backfill.contains(&file.path) {
                backfill_dense_file(&tools, &file.path, &cfg, &sink, &cancel)
                    .map(ScanOutcome::AiBackfill)
            } else {
                scan_file(
                    &tools,
                    &file.path,
                    file.size,
                    file.mtime_ns,
                    &cfg,
                    &sink,
                    &cancel,
                )
                .map(|scanned| ScanOutcome::Full(Box::new(scanned)))
            };
            debug!(path = %file.path.display(), "worker finished");
            if tx
                .send(ScanMessage::Finished(Box::new(ScanResult {
                    index: base_index + i,
                    path: file.path.clone(),
                    outcome,
                })))
                .is_err()
            {
                return;
            }
        }));
    }
    for h in handles {
        if h.join().is_err() {
            warn!("a scan worker panicked");
        }
    }
}

/// Counts the files a walk would scan, used for the progress total.
#[must_use]
pub fn count_planned(groups: &[DriveGroup]) -> usize {
    groups.iter().map(|g| g.files.len()).sum()
}

/// How a walked file relates to its stored row under the current scan settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheStatus {
    /// Base visual/audio fingerprints are missing, stale or invalidated.
    Miss,
    /// The row is fully current. With AI enabled this also means a dense timeline
    /// is already stored.
    Cached,
    /// Base fingerprints are current, but AI is enabled and this file has no dense
    /// embedding timeline yet; only that missing pass should run.
    AiBackfill,
}

/// True when size, mtime and fingerprint key make the base row reusable.
///
/// The modification time is part of the check, not just the size: a file that was
/// re-encoded in place can keep its byte count exactly, and comparing size alone
/// would then serve fingerprints of the old content forever.
///
/// A failed decode is cached too unless retry_failed asks for another attempt.
fn base_cache_valid(
    row: &cs_store::FileRow,
    file: &WalkedFile,
    key: &str,
    retry_failed: bool,
) -> bool {
    if row.status == FileStatus::DecodeFailed {
        return !retry_failed && row.size == file.size && row.mtime_ns == file.mtime_ns;
    }
    row.size == file.size
        && row.mtime_ns == file.mtime_ns
        && row.fingerprint_key.as_deref() == Some(key)
}

/// Decides between skipping, full scanning, or running only the missing AI pass.
///
/// AI enablement is intentionally absent from the base fingerprint key. Turning AI
/// on therefore keeps a valid visual/audio row and asks for [CacheStatus::AiBackfill]
/// only when no dense timeline is present. DecodeFailed rows are never backfilled,
/// and turning AI off never discards previously stored dense data.
#[must_use]
pub fn cache_status(
    row: &cs_store::FileRow,
    file: &WalkedFile,
    key: &str,
    retry_failed: bool,
    ai_enabled: bool,
    has_dense: bool,
) -> CacheStatus {
    if !base_cache_valid(row, file, key, retry_failed) {
        return CacheStatus::Miss;
    }
    if ai_enabled && row.status != FileStatus::DecodeFailed && !has_dense {
        return CacheStatus::AiBackfill;
    }
    CacheStatus::Cached
}

/// True when a file should be skipped because its cached base row is current.
///
/// This does not consider missing AI embeddings; callers that can backfill should
/// use [cache_status] so enabling AI schedules the dense-only pass.
#[must_use]
pub fn is_cached(
    row: &cs_store::FileRow,
    file: &WalkedFile,
    key: &str,
    retry_failed: bool,
) -> bool {
    base_cache_valid(row, file, key, retry_failed)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn walked(name: &str, size: u64) -> WalkedFile {
        WalkedFile {
            path: PathBuf::from(name),
            size,
            mtime_ns: 1,
        }
    }

    #[test]
    fn files_are_grouped_under_their_deepest_root() {
        let roots = vec![PathBuf::from(r"D:\media"), PathBuf::from(r"D:\media\tv")];
        let files = vec![
            walked(r"D:\media\a.mp4", 1),
            walked(r"D:\media\tv\b.mp4", 1),
        ];
        let groups = plan_groups(&files, &Config::default(), &roots);
        assert_eq!(groups.len(), 2, "two roots produce two groups");
        let tv = groups.iter().find(|g| g.root.ends_with("tv")).unwrap();
        assert_eq!(tv.files.len(), 1);
        assert!(tv.files[0].path.ends_with("b.mp4"));
    }

    #[test]
    fn every_group_gets_at_least_one_worker() {
        let cfg = Config::default();
        let groups = plan_groups(
            &[walked(r"D:\media\a.mp4", 1)],
            &cfg,
            &[PathBuf::from(r"D:\media")],
        );
        assert_eq!(groups.len(), 1);
        assert!(groups[0].concurrency >= 1);
    }

    #[test]
    fn planned_count_matches_the_files() {
        let cfg = Config::default();
        let files = vec![walked(r"D:\a.mp4", 1), walked(r"D:\b.mp4", 1)];
        let groups = plan_groups(&files, &cfg, &[PathBuf::from(r"D:\")]);
        assert_eq!(count_planned(&groups), 2);
    }

    #[test]
    fn cache_requires_the_same_key_size_and_timestamp() {
        let mut row = cs_store::FileRow {
            id: cs_core::FileId(1),
            path: PathBuf::from("a.mp4"),
            size: 100,
            mtime_ns: 1,
            duration_ms: Some(1000),
            width: Some(640),
            height: Some(360),
            fps: None,
            codec: None,
            bitrate: None,
            status: FileStatus::Ok,
            audio_state: None,
            fingerprint_key: Some("key".into()),
            indexed_at: Some(1),
        };
        let file = walked("a.mp4", 100);
        assert!(is_cached(&row, &file, "key", false));
        assert!(
            !is_cached(&row, &walked("a.mp4", 101), "key", false),
            "a changed size invalidates"
        );
        let touched = WalkedFile {
            path: PathBuf::from("a.mp4"),
            size: 100,
            mtime_ns: 2,
        };
        assert!(
            !is_cached(&row, &touched, "key", false),
            "a same-size rewrite is caught by the timestamp"
        );
        assert!(
            !is_cached(&row, &file, "other", false),
            "a changed key invalidates"
        );
        row.status = FileStatus::DecodeFailed;
        assert!(
            is_cached(&row, &file, "key", false),
            "a failed file stays cached by default"
        );
        assert!(
            !is_cached(&row, &file, "key", true),
            "retry_failed asks for a retry"
        );
        assert!(
            !is_cached(&row, &touched, "key", false),
            "a rewritten failed file is retried even without the flag"
        );
    }
    #[test]
    fn enabling_ai_schedules_only_missing_dense_data_for_current_rows() {
        let mut row = cs_store::FileRow {
            id: cs_core::FileId(7),
            path: PathBuf::from("a.mp4"),
            size: 100,
            mtime_ns: 1,
            duration_ms: Some(1000),
            width: Some(640),
            height: Some(360),
            fps: None,
            codec: None,
            bitrate: None,
            status: FileStatus::Ok,
            audio_state: None,
            fingerprint_key: Some("base-key".into()),
            indexed_at: Some(1),
        };
        let file = walked("a.mp4", 100);
        // AI off: no dense timeline is fine, file is fully cached.
        assert_eq!(
            cache_status(&row, &file, "base-key", false, false, false),
            CacheStatus::Cached
        );
        // AI on: same base fingerprints, missing dense data => only AI pass.
        assert_eq!(
            cache_status(&row, &file, "base-key", false, true, false),
            CacheStatus::AiBackfill
        );
        // Existing dense data: nothing to do even with AI on.
        assert_eq!(
            cache_status(&row, &file, "base-key", false, true, true),
            CacheStatus::Cached
        );
        // AI off with previously stored dense data keeps everything cached.
        assert_eq!(
            cache_status(&row, &file, "base-key", false, false, true),
            CacheStatus::Cached
        );
        // Changed file/key or changed file timestamp still requires a full scan.
        assert_eq!(
            cache_status(&row, &walked("a.mp4", 101), "base-key", false, true, false),
            CacheStatus::Miss
        );
        assert_eq!(
            cache_status(&row, &file, "other-key", false, true, false),
            CacheStatus::Miss
        );
        row.status = FileStatus::DecodeFailed;
        assert_eq!(
            cache_status(&row, &file, "base-key", false, true, false),
            CacheStatus::Cached,
            "a cached decode failure must not spin retrying AI inference"
        );
    }
}
