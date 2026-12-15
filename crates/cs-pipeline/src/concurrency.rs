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

use cs_core::{CancelToken, Config, PauseToken, Progress, ProgressSink, Stage};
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
    pub outcome: Result<ScannedFile, PipelineError>,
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
            let outcome = scan_file(
                &tools,
                &file.path,
                file.size,
                file.mtime_ns,
                &cfg,
                &sink,
                &cancel,
            );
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

/// True when a file should be skipped because its cached row is current.
///
/// The modification time is part of the check, not just the size: a file that was
/// re-encoded in place can keep its byte count exactly, and comparing size alone
/// would then serve fingerprints of the old content forever. The timestamp is the
/// one the walker already read, so the check costs no extra stat call.
///
/// A failed decode is cached too. Retrying it on every scan would cost a full
/// probe pass over a folder of broken files each time, so retrying is opt in
/// through [crate::ScanRequest]'s configuration.
#[must_use]
pub fn is_cached(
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
}
