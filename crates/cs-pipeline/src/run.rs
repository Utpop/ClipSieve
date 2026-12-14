//! Whole-run orchestration shared by the command line and the desktop front end.
//!
//! The CLI and the GUI both need the same five operations: walk and fingerprint a
//! set of folders, compare what was stored, load the stored library, export a
//! report and forget files that were removed. Implementing them here rather than
//! twice keeps the ffmpeg and SQLite contact in one crate, which is what lets the
//! GUI crate stay free of both.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use cs_core::types::FileId;
use cs_core::{CancelToken, Config, PauseToken, Progress, ProgressSink, Stage};
use cs_media::MediaTools;
use cs_store::{FileRow, FileStatus};
use tracing::{info, warn};

use crate::compare::{compare_with_confirm, CompareInput};
use crate::concurrency::{count_planned, is_cached, plan_groups, scan_all};
use crate::error::PipelineError;
use crate::report::{build_report, Report};
use crate::walker::{walk, WalkOptions};

/// Progress and results of one run, delivered while the run is still going.
#[derive(Clone, Debug)]
pub enum RunEvent {
    /// A stage of the pipeline started.
    Stage(Stage),
    /// Coarse progress inside the current stage.
    Progress {
        /// Stage the run is in.
        stage: Stage,
        /// Units finished.
        done: u64,
        /// Units expected, zero when unknown.
        total: u64,
    },
    /// The walk finished; scanning is about to start.
    WalkDone {
        /// Media files found on disk.
        found: usize,
        /// Files skipped because the stored row is current.
        cached: usize,
        /// Entries that could not be read.
        unreadable: usize,
        /// Number of drive groups the planner produced.
        groups: usize,
        /// Total worker threads across every group.
        workers: usize,
    },
    /// One file started decoding.
    FileStarted {
        /// Position in the plan, zero based.
        index: usize,
        /// Planned file count.
        total: usize,
        /// File being read.
        path: PathBuf,
    },
    /// One file was fingerprinted and stored.
    FileStored {
        /// Position in the plan, zero based.
        index: usize,
        /// Planned file count.
        total: usize,
        /// Database identity assigned to it.
        id: FileId,
        /// File that was read.
        path: PathBuf,
    },
    /// One file could not be read; the run continues.
    FileFailed {
        /// File that failed.
        path: PathBuf,
        /// Human readable reason.
        error: String,
    },
    /// The scan stage finished.
    ScanFinished {
        /// Summary of what the scan did.
        report: ScanReport,
    },
    /// The compare stage finished.
    CompareFinished {
        /// Summary of what the comparison found.
        report: CompareReport,
    },
}

/// Outcome of one scan run.
#[derive(Clone, Debug, Default)]
pub struct ScanReport {
    /// Folders that were walked.
    pub roots: Vec<PathBuf>,
    /// Media files found on disk.
    pub found: usize,
    /// Files skipped because the stored row was current.
    pub cached: usize,
    /// Files newly fingerprinted and stored.
    pub scanned: usize,
    /// Files that could not be decoded.
    pub failed: usize,
    /// Directory entries that could not be read.
    pub unreadable: usize,
    /// Drive groups the planner produced.
    pub groups: usize,
    /// Worker threads used in total.
    pub workers: usize,
    /// Wall clock duration of the run.
    pub elapsed: Duration,
}

/// Outcome of one comparison run.
#[derive(Clone, Debug, Default)]
pub struct CompareReport {
    /// Files that took part in the comparison.
    pub files: usize,
    /// Confirmed pairs.
    pub pairs: usize,
    /// Duplicate groups.
    pub groups: usize,
    /// Bytes that could be reclaimed by keeping only the sources.
    pub reclaimable_bytes: u64,
    /// Wall clock duration of the run.
    pub elapsed: Duration,
}

/// Everything the stored database currently holds, in typed form.
#[derive(Clone, Debug, Default)]
pub struct Library {
    /// Every known file row.
    pub files: Vec<FileRow>,
    /// Every stored pair.
    pub pairs: Vec<cs_core::PairMatch>,
    /// Every stored group.
    pub groups: Vec<cs_core::Group>,
}

/// A scan request: which folders, and with which configuration.
#[derive(Clone, Debug)]
pub struct ScanRequest {
    /// Folders to walk.
    pub roots: Vec<PathBuf>,
    /// Configuration to scan with.
    pub cfg: Config,
}

/// Opens the database for this configuration.
///
/// The per-drive mode needs a media root, so the first folder of a scan is passed
/// in; commands that only read an existing library pass None and get the user
/// data directory.
pub fn open_database(
    cfg: &Config,
    first_root: Option<&Path>,
) -> Result<rusqlite::Connection, PipelineError> {
    let path = match &cfg.store.db_path {
        Some(explicit) => explicit.clone(),
        None if cfg.store.per_drive => {
            let root = first_root.ok_or_else(|| PipelineError::Walk {
                path: PathBuf::from("."),
                detail: "per-drive storage needs at least one media folder".into(),
            })?;
            cs_store::per_drive_db(root)
        }
        None => cs_store::DataDirs::platform_default().ensure()?,
    };
    Ok(cs_store::open(&path, cfg.store.wal)?)
}

/// Path of the database the configuration resolves to, without opening it.
pub fn database_path(cfg: &Config, first_root: Option<&Path>) -> PathBuf {
    match &cfg.store.db_path {
        Some(explicit) => explicit.clone(),
        None if cfg.store.per_drive => first_root.map_or_else(
            || cs_store::DataDirs::platform_default().db_path(),
            cs_store::per_drive_db,
        ),
        None => cs_store::DataDirs::platform_default().db_path(),
    }
}

/// Walks the roots, fingerprints every uncached file and stores the result.
///
/// Events are sent on the channel throughout; a closed receiver stops the run
/// early because there is nobody left to report to. Cancellation is cooperative
/// and is checked between files.
pub fn run_scan(
    req: &ScanRequest,
    tx: &Sender<RunEvent>,
    cancel: &CancelToken,
    pause: &PauseToken,
) -> Result<ScanReport, PipelineError> {
    let started = Instant::now();
    let cfg = &req.cfg;
    let tools = MediaTools::discover(&cfg.media)?;
    let mut conn = open_database(cfg, req.roots.first().map(PathBuf::as_path))?;
    let key = cs_store::fingerprint_key(cfg, &tools.version().key());

    send(tx, RunEvent::Stage(Stage::Probing));
    let opts = WalkOptions::new(req.roots.clone());
    let mut unreadable = 0usize;
    let found = walk(&opts, cancel, |path, err| {
        unreadable += 1;
        warn!(path = %path.display(), error = %err, "cannot read entry");
    });
    cancel.check().map_err(|_| PipelineError::Cancelled)?;

    let mut todo: Vec<crate::walker::WalkedFile> = Vec::with_capacity(found.len());
    let mut cached = 0usize;
    for f in found {
        match cs_store::find_file(&conn, &f.path)? {
            Some(row) if is_cached(&row, f.size, &key) => cached += 1,
            _ => todo.push(f),
        }
    }

    let groups = plan_groups(&todo, cfg, &req.roots);
    let workers: usize = groups.iter().map(|g| g.concurrency).sum();
    let total = count_planned(&groups);
    info!(
        total,
        cached,
        unreadable,
        groups = groups.len(),
        "scan planned"
    );
    send(
        tx,
        RunEvent::WalkDone {
            found: total + cached,
            cached,
            unreadable,
            groups: groups.len(),
            workers,
        },
    );

    let mut scanned = 0usize;
    let mut failed = 0usize;
    if total > 0 {
        send(tx, RunEvent::Stage(Stage::Hashing));
        let sink = ForwardSink { tx };
        let rx = scan_all(&tools, &groups, cfg, &sink, cancel);
        // The plan order, not the arrival order, drives the reported progress: a
        // worker finishing early must not move the bar backwards.
        let mut done = 0usize;
        loop {
            // Pausing here stops the run without touching the workers. The result
            // channel is bounded, so a paused run blocks the workers once its
            // buffer fills: memory stays flat and no fingerprint is thrown away,
            // which is exactly what makes resuming cheap.
            if !pause.wait() {
                break;
            }
            let result = match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(r) => r,
                // Every worker has dropped its sender, so nothing more is coming.
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if cancel.is_cancelled() {
                        break;
                    }
                    continue;
                }
            };
            done += 1;
            if cancel.is_cancelled() {
                break;
            }
            match result.outcome {
                Ok(scanned_file) => {
                    let mut row = scanned_file.row;
                    row.fingerprint_key = Some(key.clone());
                    let id = cs_store::upsert_file(&conn, &row)?;
                    cs_store::put_visual_samples(&mut conn, id, &scanned_file.samples)?;
                    cs_store::put_audio(&conn, id, &scanned_file.audio)?;
                    if let Some(dense) = scanned_file.dense {
                        cs_store::put_dense(&mut conn, id, scanned_file.dense_interval_ms, &dense)?;
                    }
                    scanned += 1;
                    if scanned_file.audio.state == cs_core::AudioState::Failed {
                        failed += 1;
                    }
                    send(
                        tx,
                        RunEvent::FileStored {
                            index: done - 1,
                            total,
                            id,
                            path: result.path,
                        },
                    );
                }
                Err(PipelineError::Cancelled) => break,
                Err(e) => {
                    failed += 1;
                    send(
                        tx,
                        RunEvent::FileFailed {
                            path: result.path,
                            error: e.to_string(),
                        },
                    );
                }
            }
            send(
                tx,
                RunEvent::Progress {
                    stage: Stage::Hashing,
                    done: u64::try_from(done).unwrap_or(0),
                    total: u64::try_from(total).unwrap_or(0),
                },
            );
        }
    }
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");

    let report = ScanReport {
        roots: req.roots.clone(),
        found: total + cached,
        cached,
        scanned,
        failed,
        unreadable,
        groups: groups.len(),
        workers,
        elapsed: started.elapsed(),
    };
    send(
        tx,
        RunEvent::ScanFinished {
            report: report.clone(),
        },
    );
    Ok(report)
}

/// A sink that forwards pipeline progress onto the run channel.
struct ForwardSink<'a> {
    tx: &'a Sender<RunEvent>,
}

impl ProgressSink for ForwardSink<'_> {
    fn report(&self, progress: Progress) {
        send(
            self.tx,
            RunEvent::Progress {
                stage: progress.stage,
                done: progress.done,
                total: progress.total,
            },
        );
    }
}

fn send(tx: &Sender<RunEvent>, event: RunEvent) {
    let _ = tx.send(event);
}

/// Loads every stored file, pair and group.
pub fn load_library(cfg: &Config) -> Result<Library, PipelineError> {
    let conn = open_database(cfg, None)?;
    Ok(Library {
        files: cs_store::list_files(&conn)?,
        pairs: cs_store::list_pairs(&conn)?,
        groups: cs_store::list_groups(&conn)?,
    })
}

/// Loads the files, compares them and stores pairs and groups.
pub fn run_compare(
    cfg: &Config,
    tx: &Sender<RunEvent>,
    cancel: &CancelToken,
) -> Result<CompareReport, PipelineError> {
    let started = Instant::now();
    let tools = MediaTools::discover(&cfg.media)?;
    let mut conn = open_database(cfg, None)?;
    let key = cs_store::settings_key(cfg);
    let files = cs_store::list_files(&conn)?;
    let mut inputs: Vec<CompareInput> = Vec::with_capacity(files.len());

    send(tx, RunEvent::Stage(Stage::AudioMatch));
    for row in &files {
        if row.status == FileStatus::DecodeFailed || row.duration_ms.is_none() {
            continue;
        }
        let samples = cs_store::get_visual_samples(&conn, row.id)?;
        let audio = cs_store::get_audio(&conn, row.id)?;
        let dense = cs_store::get_dense(&conn, row.id)?;
        let (words, wps, usable) = match &audio {
            Some(a) => (a.words.clone(), a.words_per_sec, a.state.is_usable()),
            None => (Vec::new(), cfg.audio.words_per_sec(), false),
        };
        // The recorded interval is authoritative: recomputing it from the
        // duration can land on a different grid and shift every offset.
        let interval = cs_store::get_dense_interval(&conn, row.id)?.unwrap_or_else(|| {
            u32::try_from(
                cs_ai::grid_intervals(
                    row.duration_ms.unwrap_or(0),
                    cfg.ai.max_frames_per_file,
                    cfg.ai.base_interval_secs,
                )
                .0,
            )
            .unwrap_or(5000)
        });
        inputs.push(CompareInput {
            id: row.id,
            path: row.path.clone(),
            duration_ms: row.duration_ms.unwrap_or(0),
            size: row.size,
            fps: row.fps,
            samples,
            words,
            words_per_sec: wps,
            audio_usable: usable,
            dense,
            dense_interval_ms: interval,
        });
    }
    cancel.check().map_err(|_| PipelineError::Cancelled)?;

    send(tx, RunEvent::Stage(Stage::AiMatch));
    let files_len = inputs.len();
    let out = compare_with_confirm(&inputs, cfg, Some(&tools), cancel)?;
    cancel.check().map_err(|_| PipelineError::Cancelled)?;

    send(tx, RunEvent::Stage(Stage::Saving));
    cs_store::replace_pairs(&mut conn, &out.pairs, &key)?;
    cs_store::replace_groups(&mut conn, &out.groups)?;

    let sizes = file_facts(&files);
    let report = build_report(&out.pairs, &out.groups, &sizes);
    let summary = CompareReport {
        files: files_len,
        pairs: out.pairs.len(),
        groups: out.groups.len(),
        reclaimable_bytes: report.reclaimable_bytes,
        elapsed: started.elapsed(),
    };
    send(
        tx,
        RunEvent::CompareFinished {
            report: summary.clone(),
        },
    );
    Ok(summary)
}

/// Renders the stored report document.
pub fn stored_report(cfg: &Config) -> Result<Report, PipelineError> {
    let conn = open_database(cfg, None)?;
    let files = cs_store::list_files(&conn)?;
    let pairs = cs_store::list_pairs(&conn)?;
    let groups = cs_store::list_groups(&conn)?;
    Ok(build_report(&pairs, &groups, &file_facts(&files)))
}

/// Writes the stored report to a file as JSON.
pub fn export_report(cfg: &Config, path: &Path) -> Result<Report, PipelineError> {
    let report = stored_report(cfg)?;
    let text = serde_json::to_string_pretty(&report)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, text)?;
    Ok(report)
}

/// Drops files from the database after their bytes were removed elsewhere.
///
/// The pairs and groups that referenced them are cleared as well; leaving them
/// would make the next report quote files that no longer exist.
pub fn forget_files(cfg: &Config, ids: &[FileId]) -> Result<usize, PipelineError> {
    let mut conn = open_database(cfg, None)?;
    let tx = conn.transaction()?;
    let mut removed = 0usize;
    for id in ids {
        let n = tx.execute(
            "DELETE FROM files WHERE id = ?1",
            [i64::try_from(id.0).unwrap_or(0)],
        )?;
        removed += n;
    }
    tx.execute("DELETE FROM pairs", [])?;
    tx.execute("DELETE FROM groups", [])?;
    tx.commit()?;
    Ok(removed)
}

/// Everything the database holds plus the per-file fingerprint counters.
#[derive(Clone, Debug, Default)]
pub struct FullLibrary {
    /// Files, pairs and groups.
    pub library: Library,
    /// Fingerprint counters keyed by file.
    pub stats: HashMap<FileId, cs_store::FingerprintStat>,
}

/// Loads the library together with the per-file fingerprint counters.
pub fn load_full_library(cfg: &Config) -> Result<FullLibrary, PipelineError> {
    let conn = open_database(cfg, None)?;
    Ok(FullLibrary {
        library: Library {
            files: cs_store::list_files(&conn)?,
            pairs: cs_store::list_pairs(&conn)?,
            groups: cs_store::list_groups(&conn)?,
        },
        stats: cs_store::fingerprint_stats(&conn)?,
    })
}

/// Renders one RGB preview frame, discarding a decode failure as None.
///
/// The desktop front end calls this when the selection changes, so a file that
/// cannot be decoded at the requested timestamp shows an empty preview instead of
/// interrupting the user with an error dialog.
pub fn preview_frame(
    cfg: &Config,
    path: &Path,
    ts_ms: u64,
    width: u32,
    height: u32,
    cancel: &CancelToken,
) -> Option<Vec<u8>> {
    let tools = MediaTools::discover(&cfg.media).ok()?;
    tools.preview_rgb(path, ts_ms, width, height, cancel).ok()
}

/// Renders one JPEG thumbnail, or None when the file cannot be decoded.
pub fn preview_thumbnail(
    cfg: &Config,
    path: &Path,
    ts_ms: u64,
    width: u32,
    height: u32,
    cancel: &CancelToken,
) -> Option<Vec<u8>> {
    let tools = MediaTools::discover(&cfg.media).ok()?;
    tools
        .thumbnail_jpeg(path, ts_ms, width, height, cancel)
        .ok()
}

fn file_facts(files: &[FileRow]) -> HashMap<FileId, (String, u64, u64)> {
    let mut map = HashMap::with_capacity(files.len());
    for row in files {
        map.insert(
            row.id,
            (
                row.path.display().to_string(),
                row.size,
                row.duration_ms.unwrap_or(0),
            ),
        );
    }
    map
}
