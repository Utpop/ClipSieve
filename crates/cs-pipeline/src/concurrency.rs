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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;

use cs_core::{CancelToken, Config, ProgressSink, Stage};
use cs_media::MediaTools;
use cs_store::FileStatus;
use tracing::{debug, warn};

use crate::error::PipelineError;
use crate::scan::{scan_file, ScannedFile};
use crate::walker::WalkedFile;

/// A batch of files sharing one device and therefore one concurrency budget.
#[derive(Clone, Debug)]
pub struct DriveGroup {
    /// Root path the files were found under; used for the device decision.
    pub root: PathBuf,
    /// Files that will be scanned on this device.
    pub files: Vec<WalkedFile>,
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
                concurrency,
            }
        })
        .collect();
    groups.sort_by(|a, b| a.root.cmp(&b.root));
    groups
}

/// One finished file, tagged with the position it occupied in the plan.
pub struct ScanResult {
    /// Position in the flattened plan, used to keep progress monotonic.
    pub index: usize,
    /// The file that was scanned.
    pub path: PathBuf,
    /// Outcome; an error means this one file failed, not the run.
    pub outcome: Result<ScannedFile, PipelineError>,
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
) -> std::sync::mpsc::Receiver<ScanResult> {
    let total: usize = groups.iter().map(|g| g.files.len()).sum();
    let (tx, rx) = sync_channel::<ScanResult>(64);
    sink.report(cs_core::Progress::new(
        Stage::Probing,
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
        std::thread::spawn(move || {
            run_group(&tools, &files, start_index, workers, &cfg, &tx, &cancel);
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
    tx: &std::sync::mpsc::SyncSender<ScanResult>,
    cancel: &CancelToken,
) {
    // A tiny work queue keeps the workers busy without spawning one thread per
    // file: on a library of thousands of files that would be thousands of stacks.
    let next = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers.min(files.len().max(1)) {
        let next = std::sync::Arc::clone(&next);
        let files = files.to_vec();
        let tools = tools.clone();
        let cfg = cfg.clone();
        let cancel = cancel.clone();
        let tx = tx.clone();
        handles.push(std::thread::spawn(move || loop {
            if cancel.is_cancelled() {
                return;
            }
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if i >= files.len() {
                return;
            }
            let file = &files[i];
            let outcome = scan_file(
                &tools,
                &file.path,
                file.size,
                &cfg,
                &cs_core::NoopSink,
                &cancel,
            );
            debug!(path = %file.path.display(), "worker finished");
            if tx
                .send(ScanResult {
                    index: base_index + i,
                    path: file.path.clone(),
                    outcome,
                })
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

/// True when a file should be skipped because its cached row is current.
#[must_use]
pub fn is_cached(row: &cs_store::FileRow, size: u64, key: &str) -> bool {
    row.size == size
        && row.fingerprint_key.as_deref() == Some(key)
        && row.status != FileStatus::DecodeFailed
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn walked(name: &str, size: u64) -> WalkedFile {
        WalkedFile {
            path: PathBuf::from(name),
            size,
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
    fn cache_requires_the_same_key_and_size() {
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
        assert!(is_cached(&row, 100, "key"));
        assert!(!is_cached(&row, 101, "key"), "a changed size invalidates");
        assert!(!is_cached(&row, 100, "other"), "a changed key invalidates");
        row.status = FileStatus::DecodeFailed;
        assert!(!is_cached(&row, 100, "key"), "a failed file is retried");
    }
}
