//! Background engine: the only place the interface talks to the pipeline.
//!
//! The window never scans, hashes or compares anything itself. It sends a command
//! and reads events, which is what keeps a multi hour scan from freezing the window
//! and what keeps ffmpeg and SQLite out of the UI crate entirely.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender};
use cs_core::{CancelToken, Config, PauseToken, Stage};
use cs_pipeline::{
    components::{self, ComponentKind, ComponentPaths, DownloadProgress},
    run, CompareReport, FullLibrary, PipelineError, Previewer, RunEvent, ScanReport, ScanRequest,
    ToolStatus,
};

/// A request from the interface to the engine.
#[derive(Clone, Debug)]
pub enum Command {
    /// Walk and fingerprint these folders.
    Scan {
        /// Folders to scan.
        roots: Vec<PathBuf>,
    },
    /// Compare everything already in the database.
    Compare,
    /// Reload the library from the database.
    Reload,
    /// Write the stored report as JSON.
    Export {
        /// Destination file.
        path: PathBuf,
    },
    /// Move these files to the recycle bin, then forget them.
    Delete {
        /// Files to remove.
        files: Vec<PathBuf>,
        /// Database identities to forget afterwards.
        ids: Vec<u64>,
    },
    /// Replace the configuration used by the next run.
    ///
    /// The settings page edits a copy of the configuration; without this command
    /// the edits would only affect the window's own projection and the next scan
    /// would silently run with the previous thresholds.
    Configure(Box<Config>),
    /// Report whether ffmpeg and ffprobe can be found.
    CheckTools,
    /// Download and install one external component.
    Download(ComponentKind),
    /// Stop the download currently in progress.
    CancelDownload,
    /// Pause or resume the running scan.
    SetPaused(bool),
    /// Stop the running scan.
    Cancel,
    /// Render a preview frame.
    Preview {
        /// File to read.
        path: PathBuf,
        /// Timestamp in milliseconds.
        ts_ms: u64,
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
    },
    /// Render a thumbnail.
    Thumbnail {
        /// File to read.
        path: PathBuf,
        /// Timestamp in milliseconds.
        ts_ms: u64,
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
    },
}

/// What the engine reports back.
#[derive(Clone, Debug)]
pub enum Event {
    /// A stage started.
    Stage(Stage),
    /// Progress inside the current stage.
    Progress {
        /// Stage the run is in.
        stage: Stage,
        /// Units finished.
        done: u64,
        /// Units expected, zero when unknown.
        total: u64,
    },
    /// The walk finished and scanning is about to start.
    Planned {
        /// Media files on disk.
        found: usize,
        /// Files whose stored row is still current.
        cached: usize,
        /// Entries that could not be read.
        unreadable: usize,
        /// Drive groups the planner produced.
        groups: usize,
        /// Worker threads in total.
        workers: usize,
    },
    /// A worker began decoding a file.
    Started {
        /// File being read.
        path: PathBuf,
    },
    /// A file was fingerprinted and stored.
    Stored {
        /// Planned file count.
        total: usize,
        /// File that was read.
        path: PathBuf,
    },
    /// A file could not be read.
    FileFailed {
        /// File that failed.
        path: PathBuf,
        /// Reason.
        error: String,
    },
    /// The scan finished.
    ScanDone(ScanReport),
    /// The comparison finished.
    CompareDone(CompareReport),
    /// The library was reloaded.
    Library(Arc<FullLibrary>),
    /// A preview frame is ready, as tightly packed RGB24.
    Preview {
        /// File the frame belongs to.
        path: PathBuf,
        /// Timestamp of the frame.
        ts_ms: u64,
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// RGB24 bytes, empty when the frame could not be decoded.
        pixels: Vec<u8>,
    },
    /// A thumbnail is ready, as JPEG bytes.
    Thumbnail {
        /// File the thumbnail belongs to.
        path: PathBuf,
        /// Timestamp of the thumbnail.
        ts_ms: u64,
        /// JPEG bytes, empty when the frame could not be decoded.
        jpeg: Vec<u8>,
    },
    /// A report was written.
    Exported {
        /// Destination file.
        path: PathBuf,
        /// Pairs in the report.
        pairs: usize,
        /// Groups in the report.
        groups: usize,
    },
    /// Files were moved to the recycle bin.
    Deleted {
        /// Files that were removed.
        files: usize,
        /// Files the database forgot.
        rows: usize,
    },
    /// The media tools were checked.
    Tools(Box<ToolStatus>),
    /// A component download reported progress.
    DownloadProgress {
        /// Component being downloaded.
        kind: ComponentKind,
        /// Bytes received.
        done: u64,
        /// Total bytes, zero when unknown.
        total: u64,
    },
    /// A component finished downloading.
    Downloaded {
        /// Component that was installed.
        kind: ComponentKind,
        /// Paths written to disk.
        paths: ComponentPaths,
    },
    /// A component download failed or was cancelled.
    DownloadFailed {
        /// Component that was attempted.
        kind: ComponentKind,
        /// Why it failed.
        error: String,
    },
    /// Something went wrong; the interface shows it in the error banner.
    Failed(String),
    /// A run ended, whether it succeeded or not; the interface leaves the busy state.
    Idle,
}

/// Handle to the engine thread.
pub struct Engine {
    commands: Sender<Command>,
    events: Receiver<Event>,
    /// Wakes the window when an event is queued.
    repaint: std::sync::Arc<std::sync::Mutex<Option<egui::Context>>>,
}

impl Engine {
    /// Starts the engine thread with an initial configuration.
    #[must_use]
    pub fn start(cfg: Config) -> Self {
        // The command channel is bounded so a stuck engine cannot make the window
        // queue previews without limit; the interface drops a request instead of
        // growing memory when the engine is behind.
        let (command_tx, command_rx) = bounded::<Command>(32);
        let (event_tx, event_rx) = bounded::<Event>(256);
        // The engine runs on its own thread and would otherwise fill the event queue
        // without the window ever redrawing to read it. Pressing keys would appear to
        // work while thumbnails, progress and results stayed frozen, so every queued
        // event also asks for a repaint.
        let repaint = std::sync::Arc::new(std::sync::Mutex::new(None::<egui::Context>));
        let notify = std::sync::Arc::clone(&repaint);
        std::thread::Builder::new()
            .name("clipsieve-engine".into())
            .spawn(move || EngineThread::new(cfg, event_tx, notify).run(&command_rx))
            .expect("the engine thread must start");
        Self {
            commands: command_tx,
            events: event_rx,
            repaint,
        }
    }

    /// Gives the engine the drawing context it wakes on every event.
    pub fn attach(&self, ctx: &egui::Context) {
        if let Ok(mut slot) = self.repaint.lock() {
            *slot = Some(ctx.clone());
        }
    }

    /// Queues a command, ignoring it when the queue is full.
    ///
    /// Dropping is correct for every command the interface issues: they are all
    /// either idempotent (reload, preview) or superseded by a later one (progress
    /// driven thumbnails). A blocking send here would freeze the window.
    pub fn send(&self, command: Command) {
        let _ = self.commands.try_send(command);
    }

    /// Collects every event that arrived since the last call.
    #[must_use]
    pub fn drain(&self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            out.push(event);
        }
        out
    }
}

/// State owned by the engine thread.
struct EngineThread {
    cfg: Config,
    tx: Sender<Event>,
    repaint: std::sync::Arc<std::sync::Mutex<Option<egui::Context>>>,
    cancel: CancelToken,
    pause: PauseToken,
    busy: bool,
    cancelled_at: Option<Instant>,
    /// Discovered ffmpeg and ffprobe, kept across preview requests.
    ///
    /// Discovery runs two subprocesses to read the tool versions. Doing that per
    /// thumbnail made a fast scroll through a group issue a version probe per frame,
    /// so the tools are discovered once and reused until the configuration changes.
    previewer: Option<Previewer>,
    /// Thread downloading a component, while one is running.
    download_job: Option<std::thread::JoinHandle<()>>,
    /// Cancellation token of the running download.
    download_cancel: Option<CancelToken>,
    /// Which component is being downloaded.
    download_kind: Option<ComponentKind>,
}

impl EngineThread {
    fn new(
        cfg: Config,
        tx: Sender<Event>,
        repaint: std::sync::Arc<std::sync::Mutex<Option<egui::Context>>>,
    ) -> Self {
        Self {
            cfg,
            tx,
            repaint,
            cancel: CancelToken::new(),
            pause: PauseToken::new(),
            busy: false,
            cancelled_at: None,
            previewer: None,
            download_job: None,
            download_cancel: None,
            download_kind: None,
        }
    }

    fn run(mut self, rx: &Receiver<Command>) {
        loop {
            // Reap a finished download as soon as it ends. The worker sends its own
            // completion event, so nothing has to be forwarded here; joining only
            // releases the thread handle and clears the "busy" flag.
            if self
                .download_job
                .as_ref()
                .is_some_and(std::thread::JoinHandle::is_finished)
            {
                if let Some(handle) = self.download_job.take() {
                    let _ = handle.join();
                }
                self.download_cancel = None;
                self.download_kind = None;
            }
            let Ok(command) = rx.recv_timeout(Duration::from_millis(80)) else {
                continue;
            };
            match command {
                Command::Scan { roots } => self.start_scan(roots),
                Command::Compare => self.start_compare(),
                Command::Reload => self.reload(),
                Command::Export { path } => self.export(path),
                Command::Delete { files, ids } => self.delete(&files, &ids),
                Command::CheckTools => {
                    let status = run::media_tool_status(&self.cfg);
                    self.send(Event::Tools(Box::new(status)));
                }
                Command::Download(kind) => self.download(kind),
                Command::CancelDownload => {
                    if let Some(token) = &self.download_cancel {
                        token.cancel();
                    }
                }
                Command::Configure(cfg) => {
                    self.cfg = *cfg;
                    // The media paths live in the configuration, so a change may
                    // point at a different ffmpeg; the next preview rediscovers it.
                    self.previewer = None;
                }
                Command::SetPaused(paused) => {
                    if paused {
                        self.pause.pause();
                    } else {
                        self.pause.resume();
                    }
                }
                Command::Cancel => {
                    self.pause.cancel();
                    self.cancel.cancel();
                    self.cancelled_at = Some(Instant::now());
                }
                Command::Preview {
                    path,
                    ts_ms,
                    width,
                    height,
                } => {
                    // Previews are best effort: a file that fails to decode is
                    // reported as an empty frame and the panel keeps its previous
                    // image rather than showing an error the user cannot act on.
                    let pixels = match self.previewer() {
                        Some(p) => p
                            .frame(&path, ts_ms, width, height, &self.cancel)
                            .unwrap_or_default(),
                        None => Vec::new(),
                    };
                    self.send(Event::Preview {
                        path,
                        ts_ms,
                        width,
                        height,
                        pixels,
                    });
                }
                Command::Thumbnail {
                    path,
                    ts_ms,
                    width,
                    height,
                } => {
                    let jpeg = match self.previewer() {
                        Some(p) => p
                            .thumbnail(&path, ts_ms, width, height, &self.cancel)
                            .unwrap_or_default(),
                        None => Vec::new(),
                    };
                    self.send(Event::Thumbnail { path, ts_ms, jpeg });
                }
            }
        }
    }

    /// Downloads one component on a worker thread.
    ///
    /// The download runs on its own thread rather than inside the engine loop because
    /// it takes minutes: previews, a scan started meanwhile, and the cancel command all
    /// have to keep being served while a model streams in. Progress arrives through the
    /// event channel, which also wakes the window.
    fn download(&mut self, kind: ComponentKind) {
        if self.download_job.is_some() {
            self.send(Event::DownloadFailed {
                kind,
                error: "已有组件正在下载".into(),
            });
            return;
        }
        let tx = self.tx.clone();
        let repaint = std::sync::Arc::clone(&self.repaint);
        let cancel = CancelToken::new();
        self.download_cancel = Some(cancel.clone());
        self.send(Event::DownloadProgress {
            kind,
            done: 0,
            total: 0,
        });
        let handle = std::thread::Builder::new()
            .name("clipsieve-download".into())
            .spawn(move || {
                let send = |event: Event| {
                    let _ = tx.send(event);
                    if let Ok(slot) = repaint.lock() {
                        if let Some(ctx) = slot.as_ref() {
                            ctx.request_repaint();
                        }
                    }
                };
                let result = components::download(kind, &cancel, |p: DownloadProgress| {
                    send(Event::DownloadProgress {
                        kind,
                        done: p.done,
                        total: p.total,
                    });
                });
                match result {
                    Ok(paths) => send(Event::Downloaded { kind, paths }),
                    Err(PipelineError::Cancelled) => send(Event::DownloadFailed {
                        kind,
                        error: "已取消".into(),
                    }),
                    Err(e) => send(Event::DownloadFailed {
                        kind,
                        error: e.to_string(),
                    }),
                }
            });
        match handle {
            Ok(handle) => {
                self.download_job = Some(handle);
                self.download_kind = Some(kind);
            }
            Err(e) => {
                self.download_cancel = None;
                self.send(Event::DownloadFailed {
                    kind,
                    error: format!("下载线程无法启动：{e}"),
                });
            }
        }
    }

    /// Returns the discovered media tools, discovering them on first use.
    ///
    /// A missing ffmpeg is not an error the window can act on at this point: the
    /// scan and compare commands report it with a full message, while a preview
    /// simply stays empty. The handle is cloned rather than borrowed because the
    /// caller also needs the cancellation token, and both live in `self`.
    fn previewer(&mut self) -> Option<Previewer> {
        if self.previewer.is_none() {
            self.previewer = Previewer::new(&self.cfg).ok();
        }
        self.previewer.clone()
    }

    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
        if let Ok(slot) = self.repaint.lock() {
            if let Some(ctx) = slot.as_ref() {
                ctx.request_repaint();
            }
        }
    }

    fn begin(&mut self) -> bool {
        if self.busy {
            self.send(Event::Failed("已有任务在运行".into()));
            return false;
        }
        self.busy = true;
        self.cancel = CancelToken::new();
        self.pause = PauseToken::new();
        self.cancelled_at = None;
        true
    }

    fn end(&mut self) {
        self.busy = false;
        self.cancelled_at = None;
        self.send(Event::Idle);
    }

    fn start_scan(&mut self, roots: Vec<PathBuf>) {
        if roots.is_empty() {
            self.send(Event::Failed("请先添加扫描目录".into()));
            return;
        }
        if !self.begin() {
            return;
        }
        let request = ScanRequest {
            roots,
            cfg: self.cfg.clone(),
        };
        let result = self.scan_with_events(&request);
        match result {
            Ok(report) => {
                self.send(Event::ScanDone(report));
                self.reload();
            }
            Err(PipelineError::Cancelled) => {
                // A cancelled scan keeps whatever it managed to store; the library
                // is reloaded so the user sees the partial result instead of an
                // empty window.
                self.send(Event::Failed("扫描已取消".into()));
                self.reload();
            }
            Err(e) => self.send(Event::Failed(e.to_string())),
        }
        self.end();
    }

    fn scan_with_events(&self, request: &ScanRequest) -> Result<ScanReport, PipelineError> {
        // The pipeline reports on its own channel; a forwarding thread turns those
        // into engine events so the run call itself stays synchronous and the
        // ordering between "stored" and "finished" is preserved.
        let (tx, rx) = bounded::<RunEvent>(4096);
        let events = self.tx.clone();
        let forwarder = std::thread::spawn(move || {
            for event in rx {
                if let Some(e) = translate(event) {
                    let _ = events.send(e);
                }
            }
        });
        let result = run::run_scan(request, &tx, &self.cancel, &self.pause);
        drop(tx);
        let _ = forwarder.join();
        result
    }

    fn start_compare(&mut self) {
        if !self.begin() {
            return;
        }
        let (tx, rx) = bounded::<RunEvent>(4096);
        let events = self.tx.clone();
        let forwarder = std::thread::spawn(move || {
            for event in rx {
                if let Some(e) = translate(event) {
                    let _ = events.send(e);
                }
            }
        });
        let result = run::run_compare(&self.cfg, &tx, &self.cancel);
        drop(tx);
        let _ = forwarder.join();
        match result {
            Ok(report) => {
                self.send(Event::CompareDone(report));
                self.reload();
            }
            Err(PipelineError::Cancelled) => self.send(Event::Failed("比对已取消".into())),
            Err(e) => self.send(Event::Failed(e.to_string())),
        }
        self.end();
    }

    fn reload(&self) {
        match run::load_full_library(&self.cfg) {
            Ok(lib) => self.send(Event::Library(Arc::new(lib))),
            Err(e) => self.send(Event::Failed(e.to_string())),
        }
    }

    fn export(&self, path: PathBuf) {
        match run::export_report(&self.cfg, &path) {
            Ok(report) => self.send(Event::Exported {
                path,
                pairs: report.pairs.len(),
                groups: report.groups.len(),
            }),
            Err(e) => self.send(Event::Failed(e.to_string())),
        }
    }

    fn delete(&mut self, files: &[PathBuf], ids: &[u64]) {
        let mut removed = 0usize;
        let mut errors: Vec<String> = Vec::new();
        for path in files {
            match trash::delete(path) {
                Ok(()) => removed += 1,
                Err(e) => errors.push(format!("{}: {e}", path.display())),
            }
        }
        let forgotten = if ids.is_empty() || removed == 0 {
            0
        } else {
            let ids: Vec<cs_core::FileId> = ids.iter().copied().map(cs_core::FileId).collect();
            run::forget_files(&self.cfg, &ids).unwrap_or(0)
        };
        if !errors.is_empty() {
            self.send(Event::Failed(errors.join("\n")));
        }
        self.send(Event::Deleted {
            files: removed,
            rows: forgotten,
        });
        self.reload();
    }
}

/// Turns a pipeline run event into an engine event.
fn translate(event: RunEvent) -> Option<Event> {
    match event {
        RunEvent::Stage(stage) => Some(Event::Stage(stage)),
        RunEvent::Progress { stage, done, total } => Some(Event::Progress { stage, done, total }),
        RunEvent::WalkDone {
            found,
            cached,
            unreadable,
            groups,
            workers,
        } => Some(Event::Planned {
            found,
            cached,
            unreadable,
            groups,
            workers,
        }),
        // A start is not a completion: reporting it as Stored would advance the
        // planned total and make the progress bar count the same file twice.
        RunEvent::FileStarted { path, .. } => Some(Event::Started { path }),
        RunEvent::FileStored { total, path, .. } => Some(Event::Stored { total, path }),
        RunEvent::FileFailed { path, error } => Some(Event::FileFailed { path, error }),
        RunEvent::ScanFinished { report } => Some(Event::ScanDone(report)),
        RunEvent::CompareFinished { report } => Some(Event::CompareDone(report)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translating_a_progress_event_keeps_the_numbers() {
        let e = translate(RunEvent::Progress {
            stage: Stage::Hashing,
            done: 3,
            total: 10,
        });
        match e {
            Some(Event::Progress { stage, done, total }) => {
                assert_eq!(stage, Stage::Hashing);
                assert_eq!(done, 3);
                assert_eq!(total, 10);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn translating_a_plan_event_carries_the_group_counts() {
        let e = translate(RunEvent::WalkDone {
            found: 8,
            cached: 5,
            unreadable: 0,
            groups: 1,
            workers: 6,
        });
        match e {
            Some(Event::Planned {
                found,
                cached,
                groups,
                workers,
                ..
            }) => {
                assert_eq!((found, cached, groups, workers), (8, 5, 1, 6));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
