//! Whole-run orchestration shared by the command line and the desktop front end.
//!
//! The CLI and the GUI both need the same five operations: walk and fingerprint a
//! set of folders, compare what was stored, load the stored library, export a
//! report and forget files that were removed. Implementing them here rather than
//! twice keeps the ffmpeg and SQLite contact in one crate, which is what lets the
//! GUI crate stay free of both.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use cs_core::types::FileId;
use cs_core::{CancelToken, Config, PauseToken, Progress, ProgressSink, Stage};
use cs_media::MediaTools;
use cs_store::{FileRow, FileStatus};
use tracing::{info, warn};

use crate::compare::CompareInput;
use crate::concurrency::{
    cache_status, count_planned, plan_groups, scan_all, CacheStatus, ScanMessage, ScanOutcome,
};
use crate::error::PipelineError;
use crate::report::{build_report, Report};
use crate::walker::{is_same_or_inside, walk, WalkOptions};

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
        /// File the progress belongs to, when the stage knows one.
        current: Option<PathBuf>,
        /// Fraction of the current unit already done, in 0..1.
        partial: f32,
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
    /// Folders whose subtrees are skipped.
    pub excludes: Vec<PathBuf>,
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
    // AI scanning is on by default, but a fresh install may not have the model and
    // runtime yet. Skip only the AI pass in that case: audio/visual scanning still
    // works, and once components are installed the next scan backfills missing dense
    // timelines for stored files.
    let mut effective_cfg = req.cfg.clone();
    if effective_cfg.ai.enabled {
        let runtime_ready = effective_cfg
            .ai
            .runtime_path
            .as_ref()
            .is_some_and(|p| p.is_file())
            || crate::components::installed(crate::components::ComponentKind::OnnxRuntime);
        let model_ready = effective_cfg
            .ai
            .model_path
            .as_ref()
            .is_some_and(|p| p.is_file())
            || crate::components::installed(crate::components::ComponentKind::Model);
        if !(runtime_ready && model_ready) {
            warn!("AI scanning is enabled by default but ONNX Runtime / DINOv2 model are missing; skipping the AI pass for this scan");
            effective_cfg.ai.enabled = false;
        }
    }
    let cfg = &effective_cfg;
    let tools = MediaTools::discover(&cfg.media)?;
    let mut conn = open_database(cfg, req.roots.first().map(PathBuf::as_path))?;
    if !req.excludes.is_empty() {
        let excluded_ids: Vec<FileId> = cs_store::list_files(&conn)?
            .into_iter()
            .filter(|row| {
                req.excludes
                    .iter()
                    .any(|exclude| is_same_or_inside(&row.path, exclude))
            })
            .map(|row| row.id)
            .collect();
        if !excluded_ids.is_empty() {
            let removed = forget_stored_files(&mut conn, &excluded_ids)?;
            info!(removed, "removed excluded folders' files from the library");
        }
    }
    let key = cs_store::fingerprint_key(cfg, &tools.version().key());
    let legacy_ai_key = cs_store::fingerprint_key_legacy_ai_enabled(cfg, &tools.version().key());

    send(tx, RunEvent::Stage(Stage::Probing));
    let mut opts = WalkOptions::new(req.roots.clone());
    opts.excludes.clone_from(&req.excludes);
    let mut unreadable = 0usize;
    let mut walk_errors: Vec<PathBuf> = Vec::new();
    let found = walk(&opts, cancel, |path, err| {
        unreadable += 1;
        walk_errors.push(path.to_path_buf());
        warn!(path = %path.display(), error = %err, "cannot read entry");
    });
    cancel.check().map_err(|_| PipelineError::Cancelled)?;

    // The walk only upserts files it still sees. Rows left behind by files that
    // were moved or deleted outside ClipSieve otherwise keep participating in
    // comparisons and show paths that no longer exist. Limit removal to roots
    // whose walk completed without errors: an unplugged drive or an unreadable
    // folder must never wipe its stored fingerprints.
    let completed_roots: Vec<PathBuf> = req
        .roots
        .iter()
        .filter(|root| {
            !walk_errors
                .iter()
                .any(|failed| is_same_or_inside(failed, root))
        })
        .cloned()
        .collect();
    if !completed_roots.is_empty() {
        let removed = forget_missing_files(&mut conn, &completed_roots)?;
        if removed > 0 {
            info!(
                removed,
                "removed stored files that no longer exist under scanned roots"
            );
        }
    }

    let mut todo: Vec<crate::walker::WalkedFile> = Vec::with_capacity(found.len());
    let mut backfill_paths: HashSet<PathBuf> = HashSet::new();
    let mut visual_paths: HashSet<PathBuf> = HashSet::new();
    let mut timestamp_paths: HashMap<PathBuf, (u32, usize)> = HashMap::new();
    let mut dense_visual_paths: HashMap<PathBuf, Vec<u64>> = HashMap::new();
    let mut cached = 0usize;
    for f in found {
        let Some(row) = cs_store::find_file(&conn, &f.path)? else {
            todo.push(f);
            continue;
        };
        let has_dense = if cfg.ai.enabled {
            cs_store::has_dense_timeline(&conn, row.id)?
        } else {
            false
        };
        // Rows written by older versions with AI enabled carry the legacy key.
        // They describe exactly the same base fingerprints, so accept them once and
        // rewrite the key canonically instead of forcing a full visual/audio rescan.
        let legacy_match = row.fingerprint_key.as_deref() == Some(legacy_ai_key.as_str());
        let row_for_check = if legacy_match {
            let mut normalized = row.clone();
            normalized.fingerprint_key = Some(key.clone());
            normalized
        } else {
            row.clone()
        };
        let status = cache_status(
            &row_for_check,
            &f,
            &key,
            cfg.store.retry_failed,
            cfg.ai.enabled,
            has_dense,
        );
        if legacy_match && status != CacheStatus::Miss {
            cs_store::upsert_file(&conn, &row_for_check)?;
        }
        match status {
            CacheStatus::Cached => {
                if row.status != FileStatus::DecodeFailed
                    && cs_store::needs_visual_backfill(&conn, row.id)?
                {
                    visual_paths.insert(f.path.clone());
                    todo.push(f);
                } else if row.status != FileStatus::DecodeFailed
                    && cs_store::needs_dense_timestamp_backfill(&conn, row.id)?
                {
                    let interval = cs_store::get_dense_interval(&conn, row.id)?.unwrap_or(5000);
                    let count = cs_store::dense_frame_count(&conn, row.id)?;
                    timestamp_paths.insert(f.path.clone(), (interval, count));
                    todo.push(f);
                } else if row.status != FileStatus::DecodeFailed
                    && !cs_store::has_dense_visual(&conn, row.id)?
                {
                    let times = cs_store::get_dense_timestamps(&conn, row.id)?;
                    dense_visual_paths.insert(f.path.clone(), times);
                    todo.push(f);
                } else {
                    cached += 1;
                }
            }
            CacheStatus::AiBackfill => {
                if cs_store::needs_visual_backfill(&conn, row.id)? {
                    // Rebuild the cheap visual views first; the dense timeline
                    // remains missing and is picked up by the next scan.
                    visual_paths.insert(f.path.clone());
                } else if cs_store::needs_dense_timestamp_backfill(&conn, row.id)? {
                    // Attach real timestamps before the next pass decides whether
                    // the dense embedding timeline itself is still missing.
                    let interval = cs_store::get_dense_interval(&conn, row.id)?.unwrap_or(5000);
                    let count = cs_store::dense_frame_count(&conn, row.id)?;
                    timestamp_paths.insert(f.path.clone(), (interval, count));
                } else if !cs_store::has_dense_visual(&conn, row.id)? {
                    let times = cs_store::get_dense_timestamps(&conn, row.id)?;
                    dense_visual_paths.insert(f.path.clone(), times);
                } else {
                    backfill_paths.insert(f.path.clone());
                }
                todo.push(f);
            }
            CacheStatus::Miss => todo.push(f),
        }
    }

    let mut groups = plan_groups(&todo, cfg, &req.roots);
    for group in &mut groups {
        group.backfill = group
            .files
            .iter()
            .filter(|file| backfill_paths.contains(&file.path))
            .map(|file| file.path.clone())
            .collect();
        group.visual_backfill = group
            .files
            .iter()
            .filter(|file| visual_paths.contains(&file.path))
            .map(|file| file.path.clone())
            .collect();
        group.timestamp_backfill = group
            .files
            .iter()
            .filter_map(|file| {
                timestamp_paths
                    .get(&file.path)
                    .map(|meta| (file.path.clone(), *meta))
            })
            .collect();
        group.dense_visual_backfill = group
            .files
            .iter()
            .filter_map(|file| {
                dense_visual_paths
                    .get(&file.path)
                    .map(|times| (file.path.clone(), times.clone()))
            })
            .collect();
    }
    let ai_backfills = backfill_paths.len();
    let workers: usize = groups.iter().map(|g| g.concurrency).sum();
    let total = count_planned(&groups);
    info!(
        total,
        cached,
        ai_backfills,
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
        send(
            tx,
            RunEvent::Stage(if ai_backfills == total {
                Stage::Embedding
            } else {
                Stage::Hashing
            }),
        );
        let sink = ForwardSink { tx };
        let rx = scan_all(&tools, &groups, cfg, &sink, cancel, pause);
        // The plan order, not the arrival order, drives the reported progress: a
        // worker finishing early must not move the bar backwards.
        let mut done = 0usize;
        // Fraction of each file currently being decoded, by plan position. Summed into
        // the reported partial so several workers' progress all shows up.
        let mut inflight: HashMap<usize, f32> = HashMap::new();
        // A checkpoint flushes the write-ahead log into the database file. Without
        // one the log only flushes when SQLite decides it is large enough, so a scan
        // that is killed after twenty minutes can lose all of it. Doing it on a
        // timer bounds that loss to the interval.
        let checkpoint_every = Duration::from_secs(cfg.store.checkpoint_secs.max(1));
        let mut last_checkpoint = Instant::now();
        loop {
            // Pausing here stops the run without touching the workers. The result
            // channel is bounded, so a paused run blocks the workers once its
            // buffer fills: memory stays flat and no fingerprint is thrown away,
            // which is exactly what makes resuming cheap.
            if !pause.wait() {
                break;
            }
            let message = match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(m) => m,
                // Every worker has dropped its sender, so nothing more is coming.
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if cancel.is_cancelled() {
                        break;
                    }
                    if last_checkpoint.elapsed() >= checkpoint_every {
                        let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
                        last_checkpoint = Instant::now();
                    }
                    continue;
                }
            };
            let result = match message {
                // A start is not progress: the file is still being decoded, and
                // counting it as done would make the bar jump ahead of the work.
                ScanMessage::Started { index, path } => {
                    send(tx, RunEvent::FileStarted { index, total, path });
                    continue;
                }
                // Partial progress inside one file: shown as a fractional unit so the
                // bar moves while a long file decodes, but never counted as a file.
                ScanMessage::Progress {
                    index,
                    stage,
                    partial,
                } => {
                    inflight.insert(index, partial.clamp(0.0, 1.0));
                    let pending: f32 = inflight.values().sum();
                    send(
                        tx,
                        RunEvent::Progress {
                            stage,
                            done: u64::try_from(done).unwrap_or(0),
                            total: u64::try_from(total).unwrap_or(0),
                            current: None,
                            partial: pending,
                        },
                    );
                    continue;
                }
                ScanMessage::Finished(result) => *result,
            };
            inflight.remove(&result.index);
            done += 1;
            if last_checkpoint.elapsed() >= checkpoint_every {
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
                last_checkpoint = Instant::now();
            }
            if cancel.is_cancelled() {
                break;
            }
            let result_stage = match &result.outcome {
                Ok(ScanOutcome::AiBackfill(_)) => Stage::Embedding,
                _ => Stage::Hashing,
            };
            match result.outcome {
                Ok(ScanOutcome::Full(scanned_file)) => {
                    let scanned_file = *scanned_file;
                    let mut row = scanned_file.row;
                    row.fingerprint_key = Some(key.clone());
                    let id = cs_store::upsert_file(&conn, &row)?;
                    cs_store::put_visual_samples(&mut conn, id, &scanned_file.samples)?;
                    cs_store::put_audio(&conn, id, &scanned_file.audio)?;
                    if let Some(dense) = scanned_file.dense {
                        cs_store::put_dense_timed(
                            &mut conn,
                            id,
                            scanned_file.dense_interval_ms,
                            &dense,
                            &scanned_file.dense_timestamps,
                        )?;
                    }
                    if let Some(dense_visual) = scanned_file.dense_visual {
                        cs_store::put_dense_visual(
                            &mut conn,
                            id,
                            &dense_visual,
                            &scanned_file.dense_timestamps,
                        )?;
                    }
                    scanned += 1;
                    if scanned_file.audio.state == cs_core::AudioState::Failed {
                        failed += 1;
                    }
                    send(
                        tx,
                        RunEvent::FileStored {
                            // The worker's own plan position, not the completion count:
                            // files finish out of order, so \`done - 1\` pointed at the
                            // wrong slot whenever a slow file overtook a fast one.
                            index: result.index,
                            total,
                            id,
                            path: result.path,
                        },
                    );
                }
                Ok(ScanOutcome::AiBackfill(backfill)) => {
                    // Only the dense timeline is new. Do not touch the row's key,
                    // samples or audio words: those were already current.
                    if let Some(row) = cs_store::find_file(&conn, &result.path)? {
                        cs_store::put_dense_timed(
                            &mut conn,
                            row.id,
                            backfill.dense_interval_ms,
                            &backfill.dense,
                            &backfill.dense_timestamps,
                        )?;
                        cs_store::put_dense_visual(
                            &mut conn,
                            row.id,
                            &backfill.dense_visual,
                            &backfill.dense_timestamps,
                        )?;
                        scanned += 1;
                        send(
                            tx,
                            RunEvent::FileStored {
                                index: result.index,
                                total,
                                id: row.id,
                                path: result.path,
                            },
                        );
                    } else {
                        failed += 1;
                        send(
                            tx,
                            RunEvent::FileFailed {
                                path: result.path,
                                error: "补齐 AI 数据时找不到对应文件记录".into(),
                            },
                        );
                    }
                }
                Ok(ScanOutcome::VisualBackfill(backfill)) => {
                    if let Some(row) = cs_store::find_file(&conn, &result.path)? {
                        cs_store::put_visual_samples(&mut conn, row.id, &backfill.samples)?;
                        scanned += 1;
                        send(
                            tx,
                            RunEvent::FileStored {
                                index: result.index,
                                total,
                                id: row.id,
                                path: result.path,
                            },
                        );
                    } else {
                        failed += 1;
                        send(
                            tx,
                            RunEvent::FileFailed {
                                path: result.path,
                                error: "补齐画面视角时找不到对应文件记录".into(),
                            },
                        );
                    }
                }
                Ok(ScanOutcome::DenseTimestampBackfill(backfill)) => {
                    if let Some(row) = cs_store::find_file(&conn, &result.path)? {
                        cs_store::update_dense_timestamps(&mut conn, row.id, &backfill.timestamps)?;
                        scanned += 1;
                        send(
                            tx,
                            RunEvent::FileStored {
                                index: result.index,
                                total,
                                id: row.id,
                                path: result.path,
                            },
                        );
                    } else {
                        failed += 1;
                        send(
                            tx,
                            RunEvent::FileFailed {
                                path: result.path,
                                error: "补齐稠密帧时间戳时找不到对应文件记录".into(),
                            },
                        );
                    }
                }
                Ok(ScanOutcome::DenseVisualBackfill(backfill)) => {
                    if let Some(row) = cs_store::find_file(&conn, &result.path)? {
                        cs_store::put_dense_visual(
                            &mut conn,
                            row.id,
                            &backfill.dense_visual,
                            &backfill.timestamps,
                        )?;
                        scanned += 1;
                        send(
                            tx,
                            RunEvent::FileStored {
                                index: result.index,
                                total,
                                id: row.id,
                                path: result.path,
                            },
                        );
                    } else {
                        failed += 1;
                        send(
                            tx,
                            RunEvent::FileFailed {
                                path: result.path,
                                error: "补齐稠密画面序列时找不到对应文件记录".into(),
                            },
                        );
                    }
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
                    stage: result_stage,
                    done: u64::try_from(done).unwrap_or(0),
                    total: u64::try_from(total).unwrap_or(0),
                    // The finished file moved its path into the stored event, so the
                    // status line keeps the name it already received from Started.
                    current: None,
                    partial: inflight.values().sum::<f32>(),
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
    // A cancelled run is not a successful one: reporting Ok made the caller tell the user
    // the scan finished while it had stopped halfway.
    if cancel.is_cancelled() {
        return Err(PipelineError::Cancelled);
    }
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
                current: progress.current,
                partial: progress.partial,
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
    // A comparison whose thresholds changed since the last run must not serve the old
    // verdicts: the pairs and groups were decided under the previous settings key.
    // This is the read side of the key the pairs table already stored.
    let stored_key = cs_store::stored_settings_key(&conn)?;
    if stored_key.as_deref().is_some_and(|k| k != key) {
        info!("comparison settings changed; discarding stored pairs and groups");
        cs_store::clear_results(&mut conn)?;
    }
    let files = cs_store::list_files(&conn)?;
    let mut inputs: Vec<CompareInput> = Vec::with_capacity(files.len());

    send(tx, RunEvent::Stage(Stage::Loading));
    // Loading the fingerprints is the first thing a comparison does and on a large
    // library it is not instant: without progress here the window would sit at zero
    // percent for the whole load and then jump.
    let load_total = u64::try_from(files.len()).unwrap_or(0);
    for (index, row) in files.iter().enumerate() {
        if index % 64 == 0 {
            send(
                tx,
                RunEvent::Progress {
                    stage: Stage::Loading,
                    done: u64::try_from(index).unwrap_or(0),
                    total: load_total,
                    current: Some(row.path.clone()),
                    partial: 0.0,
                },
            );
        }
        if row.status == FileStatus::DecodeFailed || row.duration_ms.is_none() {
            continue;
        }
        let samples = cs_store::get_visual_samples(&conn, row.id)?;
        let audio = cs_store::get_audio(&conn, row.id)?;
        let (dense, dense_timestamps) = cs_store::get_dense_with_times(&conn, row.id)?;
        let (dense_visual, dense_visual_timestamps) = cs_store::get_dense_visual(&conn, row.id)?;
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
            dense: std::sync::Arc::new(dense),
            dense_interval_ms: interval,
            dense_timestamps: Some(std::sync::Arc::new(dense_timestamps)),
            dense_visual: std::sync::Arc::new(dense_visual),
            dense_visual_timestamps: Some(std::sync::Arc::new(dense_visual_timestamps)),
        });
    }
    send(
        tx,
        RunEvent::Progress {
            stage: Stage::Loading,
            done: load_total,
            total: load_total,
            current: None,
            partial: 0.0,
        },
    );
    cancel.check().map_err(|_| PipelineError::Cancelled)?;

    let files_len = inputs.len();
    // The comparison reports its own stages: the embedding pass, the burst confirmation and
    // the grouping each take noticeable time, and a bar that stays on one label for minutes
    // looks like a hang.
    let stage_tx = tx.clone();
    let on_stage = move |stage: Stage| {
        let _ = stage_tx.send(RunEvent::Stage(stage));
    };
    let progress_tx = tx.clone();
    let on_progress = move |stage: Stage, done: u64, total: u64| {
        let _ = progress_tx.send(RunEvent::Progress {
            stage,
            done,
            total,
            current: None,
            partial: 0.0,
        });
    };
    let out = crate::compare::compare_with_progress(
        &inputs,
        cfg,
        Some(&tools),
        cancel,
        Some(&on_stage),
        Some(&on_progress),
    )?;
    cancel.check().map_err(|_| PipelineError::Cancelled)?;

    send(tx, RunEvent::Stage(Stage::Saving));
    send(
        tx,
        RunEvent::Progress {
            stage: Stage::Saving,
            done: 0,
            total: 1,
            current: None,
            partial: 0.0,
        },
    );
    cs_store::replace_pairs(&mut conn, &out.pairs, &key)?;
    cs_store::replace_groups(&mut conn, &out.groups)?;
    cs_store::remember_settings_key(&conn, &key)?;
    send(
        tx,
        RunEvent::Progress {
            stage: Stage::Saving,
            done: 1,
            total: 1,
            current: None,
            partial: 0.0,
        },
    );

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
    // The report is written through the same replace as the configuration: a crash
    // mid-write must not leave a truncated JSON document that later looks like a valid
    // but empty report.
    cs_core::fsx::write_replacing(path, text.as_bytes())?;
    Ok(report)
}

/// Drops stored files after their bytes were removed elsewhere or disappeared.
///
/// Only the pairs and groups that mentioned a removed file are cleared. Wiping
/// the whole comparison instead would be simpler and wrong: deleting one bad copy
/// from a library of a thousand files would throw away every other result and force
/// a full re-comparison, which on a large library is minutes of work for one file.
///
/// A group survives if it still has at least two members; a group left with one
/// member describes no relationship and is removed.
fn forget_stored_files(
    conn: &mut rusqlite::Connection,
    ids: &[FileId],
) -> Result<usize, cs_store::StoreError> {
    if ids.is_empty() {
        return Ok(0);
    }
    let tx = conn.transaction()?;
    let placeholders = (1..=ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let params: Vec<i64> = ids
        .iter()
        .map(|id| i64::try_from(id.0).unwrap_or(0))
        .collect();
    let affected: Vec<u32> = {
        let sql = format!("SELECT DISTINCT group_id FROM groups WHERE file_id IN ({placeholders})");
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(params.iter()))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(u32::try_from(row.get::<_, i64>(0)?).unwrap_or(0));
        }
        out
    };
    let mut removed = 0usize;
    for id in &params {
        removed += tx.execute("DELETE FROM files WHERE id = ?1", [*id])?;
    }
    let pair_sql =
        format!("DELETE FROM pairs WHERE a_id IN ({placeholders}) OR b_id IN ({placeholders})");
    tx.execute(&pair_sql, rusqlite::params_from_iter(params.iter()))?;
    for group in affected {
        let left: i64 = tx.query_row(
            "SELECT COUNT(*) FROM groups WHERE group_id = ?1",
            [i64::from(group)],
            |row| row.get(0),
        )?;
        if left < 2 {
            tx.execute("DELETE FROM groups WHERE group_id = ?1", [i64::from(group)])?;
        }
    }
    tx.commit()?;
    Ok(removed)
}

/// Removes stored rows under successfully scanned roots when their files no
/// longer exist, together with pairs and groups that depended on them.
///
/// A `NotFound` result is the only deletion trigger. Permission failures,
/// disconnected drives and other I/O errors keep the row untouched.
fn forget_missing_files(
    conn: &mut rusqlite::Connection,
    completed_roots: &[PathBuf],
) -> Result<usize, cs_store::StoreError> {
    let missing: Vec<FileId> = cs_store::list_files(conn)?
        .into_iter()
        .filter(|row| {
            completed_roots
                .iter()
                .any(|root| is_same_or_inside(&row.path, root))
                && std::fs::metadata(&row.path)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        })
        .map(|row| row.id)
        .collect();
    forget_stored_files(conn, &missing)
}

/// Drops files from the library after their bytes were removed elsewhere.
pub fn forget_files(cfg: &Config, ids: &[FileId]) -> Result<usize, PipelineError> {
    if ids.is_empty() {
        return Ok(0);
    }
    let mut conn = open_database(cfg, None)?;
    let tx = conn.transaction()?;
    let placeholders = (1..=ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let params: Vec<i64> = ids
        .iter()
        .map(|id| i64::try_from(id.0).unwrap_or(0))
        .collect();

    // The group numbers that will lose a member are collected before the rows are
    // deleted: after the delete there is no way to tell which groups they belonged to.
    let affected: Vec<u32> = {
        let sql = format!("SELECT DISTINCT group_id FROM groups WHERE file_id IN ({placeholders})");
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(params.iter()))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(u32::try_from(row.get::<_, i64>(0)?).unwrap_or(0));
        }
        out
    };

    let mut removed = 0usize;
    for id in &params {
        removed += tx.execute("DELETE FROM files WHERE id = ?1", [*id])?;
    }
    // Numbered placeholders are reused rather than repeated: `?1` in both the a and
    // the b clause binds the same value, so the statement still takes one parameter
    // per forgotten file instead of two.
    let pair_sql =
        format!("DELETE FROM pairs WHERE a_id IN ({placeholders}) OR b_id IN ({placeholders})");
    tx.execute(&pair_sql, rusqlite::params_from_iter(params.iter()))?;

    for group in affected {
        let left: i64 = tx.query_row(
            "SELECT COUNT(*) FROM groups WHERE group_id = ?1",
            [i64::from(group)],
            |row| row.get(0),
        )?;
        if left < 2 {
            tx.execute("DELETE FROM groups WHERE group_id = ?1", [i64::from(group)])?;
        }
    }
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

/// What the external media tools look like right now.
///
/// The desktop front end cannot link cs-media, so this is the only way it can tell the
/// user which ffmpeg a scan will run and whether one was found at all. Reporting the
/// resolved paths rather than a bare "ok" matters for a portable install: the same
/// executable behaves differently depending on what sits next to it.
#[derive(Clone, Debug, Default)]
pub struct ToolStatus {
    /// Path of the ffmpeg binary that will be used.
    pub ffmpeg: Option<PathBuf>,
    /// Path of the ffprobe binary that will be used.
    pub ffprobe: Option<PathBuf>,
    /// Version key of the ffmpeg build, when it could be read.
    pub version: Option<String>,
    /// Why discovery failed, when it did.
    pub error: Option<String>,
}

impl ToolStatus {
    /// True when both binaries were located.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.ffmpeg.is_some() && self.ffprobe.is_some()
    }
}

/// Discovers the media tools and reports them, without keeping them alive.
pub fn media_tool_status(cfg: &Config) -> ToolStatus {
    match MediaTools::discover(&cfg.media) {
        Ok(tools) => ToolStatus {
            ffmpeg: Some(tools.ffmpeg().to_path_buf()),
            ffprobe: Some(tools.ffprobe().to_path_buf()),
            version: Some(tools.version().key()),
            error: None,
        },
        Err(e) => ToolStatus {
            error: Some(e.to_string()),
            ..ToolStatus::default()
        },
    }
}

/// A discovered pair of media tools, reused across preview requests.
///
/// Discovering costs two subprocesses: the ffmpeg and ffprobe banners are run to
/// read their versions. That is fine once per run and ruinous once per thumbnail,
/// because a list scroll requests dozens of them. The front end therefore holds one
/// of these and calls it for every frame.
#[derive(Clone, Debug)]
pub struct Previewer {
    tools: MediaTools,
}

impl Previewer {
    /// Discovers the tools, returning why it failed when they are missing.
    pub fn new(cfg: &Config) -> Result<Self, PipelineError> {
        Ok(Self {
            tools: MediaTools::discover(&cfg.media)?,
        })
    }

    /// Renders one RGB preview frame, discarding a decode failure as None.
    pub fn frame(
        &self,
        path: &Path,
        ts_ms: u64,
        width: u32,
        height: u32,
        cancel: &CancelToken,
    ) -> Option<Vec<u8>> {
        self.tools
            .preview_rgb(path, ts_ms, width, height, cancel)
            .ok()
    }

    /// Renders one JPEG thumbnail, or None when the file cannot be decoded.
    pub fn thumbnail(
        &self,
        path: &Path,
        ts_ms: u64,
        width: u32,
        height: u32,
        cancel: &CancelToken,
    ) -> Option<Vec<u8>> {
        self.tools
            .thumbnail_jpeg(path, ts_ms, width, height, cancel)
            .ok()
    }
}

/// Renders one RGB preview frame, discovering the tools first.
///
/// Convenience for callers that need a single frame; anything drawing more than one
/// should build a [Previewer] instead.
pub fn preview_frame(
    cfg: &Config,
    path: &Path,
    ts_ms: u64,
    width: u32,
    height: u32,
    cancel: &CancelToken,
) -> Option<Vec<u8>> {
    Previewer::new(cfg)
        .ok()?
        .frame(path, ts_ms, width, height, cancel)
}

/// Renders one JPEG thumbnail, discovering the tools first.
pub fn preview_thumbnail(
    cfg: &Config,
    path: &Path,
    ts_ms: u64,
    width: u32,
    height: u32,
    cancel: &CancelToken,
) -> Option<Vec<u8>> {
    Previewer::new(cfg)
        .ok()?
        .thumbnail(path, ts_ms, width, height, cancel)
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

#[cfg(test)]
mod tests {
    use super::*;
    use cs_core::{Group, GroupMember, MatchEvidence, MemberRole, PairMatch, RelationKind, Side};

    /// Builds a configuration pointing at a temporary database.
    fn cfg_at(path: &Path) -> Config {
        let mut cfg = Config::default();
        cfg.store.db_path = Some(path.to_path_buf());
        cfg
    }

    fn row(path: &str) -> FileRow {
        FileRow {
            id: FileId(0),
            path: PathBuf::from(path),
            size: 1024,
            mtime_ns: 1,
            duration_ms: Some(60_000),
            width: Some(1920),
            height: Some(1080),
            fps: None,
            codec: Some("h264".into()),
            bitrate: None,
            status: FileStatus::Ok,
            audio_state: Some("ok".into()),
            fingerprint_key: Some("key".into()),
            indexed_at: Some(1),
        }
    }

    fn pair(a: FileId, b: FileId) -> PairMatch {
        PairMatch {
            a,
            b,
            kind: RelationKind::SameContent,
            clip_is: Side::B,
            offset_ms: 0,
            segments: vec![cs_core::TimeRange::new(0, 60_000)],
            clip_segments: Vec::new(),
            evidence: MatchEvidence::default(),
        }
    }

    fn group(id: u32, members: &[FileId]) -> Group {
        Group {
            id,
            kind: RelationKind::SameContent,
            source: members[0],
            members: members
                .iter()
                .enumerate()
                .map(|(index, file)| GroupMember {
                    file: *file,
                    role: if index == 0 {
                        MemberRole::Source
                    } else {
                        MemberRole::Copy
                    },
                    offset_ms: None,
                    shared: Vec::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn a_changed_setting_discards_stored_results_before_comparing() {
        // The pairs table records which settings produced it. A comparison that runs under
        // different thresholds must not leave the old rows in place, because the window then
        // shows verdicts that the current configuration would not make.
        let dir = tempfile::tempdir().unwrap();
        let cfg = cfg_at(&dir.path().join("stale.db"));
        let mut conn = open_database(&cfg, None).unwrap();
        let current = cs_store::settings_key(&cfg);
        let id_a = cs_store::upsert_file(&conn, &row("a.mp4")).unwrap();
        let mut row_b = row("b.mp4");
        row_b.path = PathBuf::from("b.mp4");
        let id_b = cs_store::upsert_file(&conn, &row_b).unwrap();
        let stale = pair(id_a, id_b);
        cs_store::replace_pairs(&mut conn, std::slice::from_ref(&stale), "an-older-key").unwrap();
        cs_store::replace_groups(&mut conn, &[group(1, &[id_a, id_b])]).unwrap();
        cs_store::remember_settings_key(&conn, "an-older-key").unwrap();
        drop(conn);

        let (tx, _rx) = crossbeam_channel::unbounded();
        // The comparison itself may find nothing (these rows carry no fingerprints), but the
        // stale rows must be gone either way.
        let _ = run_compare(&cfg, &tx, &CancelToken::new());
        let lib = load_library(&cfg).unwrap();
        assert!(
            lib.pairs.is_empty(),
            "stale pairs must be discarded, found {:?}",
            lib.pairs
        );
        // The recorded key is the read side of the mechanism: it is only written after a
        // successful comparison, so seeing the current key proves the compare ran under it
        // rather than bailing out before the comparison.
        let conn = open_database(&cfg, None).unwrap();
        assert_eq!(
            cs_store::stored_settings_key(&conn).unwrap().as_deref(),
            Some(current.as_str()),
            "the comparison must record the settings it produced"
        );
    }

    #[test]
    fn forgetting_a_file_keeps_the_unrelated_results() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = cfg_at(&dir.path().join("test.db"));
        let mut conn = open_database(&cfg, None).unwrap();
        let mut ids = Vec::new();
        for name in ["a.mp4", "b.mp4", "c.mp4", "d.mp4"] {
            ids.push(cs_store::upsert_file(&conn, &row(name)).unwrap());
        }
        // Two independent duplicate sets: a+b, and c+d.
        cs_store::replace_pairs(
            &mut conn,
            &[pair(ids[0], ids[1]), pair(ids[2], ids[3])],
            "settings",
        )
        .unwrap();
        cs_store::replace_groups(
            &mut conn,
            &[group(1, &[ids[0], ids[1]]), group(2, &[ids[2], ids[3]])],
        )
        .unwrap();
        drop(conn);

        let removed = forget_files(&cfg, &[ids[1]]).unwrap();
        assert_eq!(removed, 1);

        let lib = load_library(&cfg).unwrap();
        assert_eq!(lib.files.len(), 3, "only the forgotten file is gone");
        assert_eq!(
            lib.pairs.len(),
            1,
            "the unrelated pair must survive a deletion elsewhere"
        );
        assert_eq!(lib.pairs[0].a, ids[2]);
        assert_eq!(lib.groups.len(), 1);
        assert_eq!(lib.groups[0].id, 2);
    }

    #[test]
    fn a_group_left_with_one_member_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = cfg_at(&dir.path().join("test.db"));
        let mut conn = open_database(&cfg, None).unwrap();
        let a = cs_store::upsert_file(&conn, &row("a.mp4")).unwrap();
        let b = cs_store::upsert_file(&conn, &row("b.mp4")).unwrap();
        cs_store::replace_groups(&mut conn, &[group(1, &[a, b])]).unwrap();
        drop(conn);

        forget_files(&cfg, &[b]).unwrap();
        let lib = load_library(&cfg).unwrap();
        assert!(
            lib.groups.is_empty(),
            "a group of one describes no relationship"
        );
    }

    #[test]
    fn forgetting_nothing_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = cfg_at(&dir.path().join("test.db"));
        assert_eq!(forget_files(&cfg, &[]).unwrap(), 0);
    }

    #[test]
    fn missing_rows_are_forgotten_with_their_results_only_in_completed_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir_all(&root).unwrap();
        let stale_path = root.join("old-folder").join("moved.mp4");
        let kept_a = root.join("kept-a.mp4");
        let kept_b = root.join("kept-b.mp4");
        std::fs::write(&kept_a, b"a").unwrap();
        std::fs::write(&kept_b, b"b").unwrap();
        let outside_path = dir.path().join("other-root").join("offline.mp4");

        let cfg = cfg_at(&dir.path().join("test.db"));
        let mut conn = open_database(&cfg, None).unwrap();
        let stale = cs_store::upsert_file(&conn, &row(&stale_path.to_string_lossy())).unwrap();
        let a = cs_store::upsert_file(&conn, &row(&kept_a.to_string_lossy())).unwrap();
        let b = cs_store::upsert_file(&conn, &row(&kept_b.to_string_lossy())).unwrap();
        let outside = cs_store::upsert_file(&conn, &row(&outside_path.to_string_lossy())).unwrap();
        cs_store::replace_pairs(
            &mut conn,
            &[pair(stale, a), pair(a, b), pair(outside, b)],
            "settings",
        )
        .unwrap();
        cs_store::replace_groups(
            &mut conn,
            &[
                group(1, &[stale, a]),
                group(2, &[stale, a, b]),
                group(3, &[outside, b]),
            ],
        )
        .unwrap();

        let removed = forget_missing_files(&mut conn, std::slice::from_ref(&root)).unwrap();
        assert_eq!(
            removed, 1,
            "only the missing row under the scanned root is stale"
        );

        let lib = load_library(&cfg).unwrap();
        let ids: Vec<FileId> = lib.files.iter().map(|file| file.id).collect();
        assert_eq!(ids, vec![a, b, outside]);
        let pairs: Vec<(FileId, FileId)> = lib.pairs.iter().map(|p| (p.a, p.b)).collect();
        assert!(pairs.contains(&(a, b)));
        assert!(pairs.contains(&(outside, b)));
        assert!(!pairs.contains(&(stale, a)));
        let group_ids: Vec<u32> = lib.groups.iter().map(|g| g.id).collect();
        assert_eq!(group_ids, vec![2, 3]);
        let shrunk = lib.groups.iter().find(|g| g.id == 2).unwrap();
        assert_eq!(shrunk.members.len(), 2);
    }

    #[test]
    fn scanning_a_healthy_root_forgets_files_that_moved_away() {
        if MediaTools::discover(&Config::default().media).is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir_all(&root).unwrap();
        let stale_path = root.join("old-folder").join("moved.mp4");
        let cfg = cfg_at(&dir.path().join("test.db"));
        let conn = open_database(&cfg, None).unwrap();
        let stale = cs_store::upsert_file(&conn, &row(&stale_path.to_string_lossy())).unwrap();
        drop(conn);

        let request = ScanRequest {
            roots: vec![root],
            excludes: Vec::new(),
            cfg: cfg.clone(),
        };
        let (tx, _rx) = crossbeam_channel::unbounded();
        let report = run_scan(&request, &tx, &CancelToken::new(), &PauseToken::new()).unwrap();

        assert_eq!(report.unreadable, 0);
        assert_eq!(report.found, 0);
        let lib = load_library(&cfg).unwrap();
        assert!(
            lib.files.iter().all(|file| file.id != stale),
            "a completed scan must drop the row whose file no longer exists"
        );
    }

    #[test]
    fn scanning_an_unavailable_root_preserves_stored_files() {
        if MediaTools::discover(&Config::default().media).is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let unavailable_root = dir.path().join("unplugged-drive-root");
        let stored_path = unavailable_root.join("clip.mp4");
        let cfg = cfg_at(&dir.path().join("test.db"));
        let conn = open_database(&cfg, None).unwrap();
        let stored = cs_store::upsert_file(&conn, &row(&stored_path.to_string_lossy())).unwrap();
        drop(conn);

        let request = ScanRequest {
            roots: vec![unavailable_root],
            excludes: Vec::new(),
            cfg: cfg.clone(),
        };
        let (tx, _rx) = crossbeam_channel::unbounded();
        let report = run_scan(&request, &tx, &CancelToken::new(), &PauseToken::new()).unwrap();

        assert_eq!(report.unreadable, 1);
        let lib = load_library(&cfg).unwrap();
        assert!(
            lib.files.iter().any(|file| file.id == stored),
            "an unavailable root must not erase its stored library"
        );
    }
}
