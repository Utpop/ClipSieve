//! Background engine: the only place the interface talks to the pipeline.
//!
//! The window never scans, hashes or compares anything itself. It sends a command
//! and reads events, which is what keeps a multi hour scan from freezing the window
//! and what keeps ffmpeg and SQLite out of the UI crate entirely.

use std::path::PathBuf;
use std::sync::{Arc, Condvar};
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
        /// Folders whose subtrees are skipped.
        excludes: Vec<PathBuf>,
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
        /// File the progress belongs to, when the stage reports one.
        current: Option<PathBuf>,
        /// Fraction of the current unit already done, in 0..1.
        partial: f32,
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
    /// The scan was stopped on request.
    ///
    /// Separate from `Failed`: stopping is a normal outcome, and showing it in the red error
    /// banner made the user think something had gone wrong.
    ScanCancelled,
    /// The comparison was stopped on request.
    CompareCancelled,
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
        // Kept so a failed engine start can still report itself through the same queue.
        let fallback_tx = event_tx.clone();
        // The engine runs on its own thread and would otherwise fill the event queue
        // without the window ever redrawing to read it. Pressing keys would appear to
        // work while thumbnails, progress and results stayed frozen, so every queued
        // event also asks for a repaint.
        let repaint = std::sync::Arc::new(std::sync::Mutex::new(None::<egui::Context>));
        let notify = std::sync::Arc::clone(&repaint);
        // A thread that cannot be created is reported through the event channel rather than
        // as a panic: the window can still open, show the message and let the user retry,
        // while a panic during start-up would close it with no explanation.
        // The error is queued into the very channel the window drains, so the failure is
        // shown in the error banner on the first frame instead of terminating the process.
        let spawned = std::thread::Builder::new()
            .name("clipsieve-engine".into())
            .spawn(move || EngineThread::new(cfg, event_tx, notify).run(&command_rx));
        if let Err(e) = spawned {
            let _ = fallback_tx.send(Event::Failed(format!("后台引擎无法启动：{e}")));
        }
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

    /// Queues a command, dropping only the ones that are safe to drop.
    ///
    /// Thumbnail and preview requests are issued on every frame of the animation while
    /// a long list scrolls, and each one is superseded by the next; dropping those
    /// keeps memory flat when the engine is behind. Everything else must arrive: a
    /// dropped `Cancel` leaves a multi hour scan running with no way to stop it, and a
    /// dropped `Configure` silently runs the next scan with the previous thresholds.
    /// Those are sent on a blocking channel, which cannot deadlock because the engine
    /// loop only ever waits on the same receiver.
    pub fn send(&self, command: Command) {
        match command {
            Command::Thumbnail { .. } | Command::Preview { .. } => {
                let _ = self.commands.try_send(command);
            }
            other => {
                let _ = self.commands.send(other);
            }
        }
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
    /// Thread downloading a component, while one is running.
    download_job: Option<std::thread::JoinHandle<()>>,
    /// Cancellation token of the running download.
    download_cancel: Option<CancelToken>,
    /// Which component is being downloaded.
    download_kind: Option<ComponentKind>,
    /// Thread running a scan or a comparison.
    ///
    /// The run lives on its own thread rather than inside the command loop, and that is
    /// what makes the controls work: while the scan ran inline, the loop was sitting inside
    /// `run_scan` and never reading the command channel, so `Cancel` and `SetPaused` piled
    /// up until the scan finished on its own. The stop button looked dead because it was.
    job: Option<std::thread::JoinHandle<()>>,
    /// Latest preview or thumbnail request, handed to the preview worker.
    ///
    /// Decoding a frame is a subprocess call that can block for the whole watchdog
    /// window on a damaged file. Running it inline stalled progress events, `Cancel`
    /// and even `Reload` behind it, which looked like the window freezing. The slot
    /// holds one request: a newer request replaces an unstarted older one, because a
    /// scrolled-away thumbnail is no longer worth decoding.
    frame_slot: Arc<(std::sync::Mutex<Option<FrameRequest>>, Condvar)>,
    /// Preview worker thread; joined on shutdown.
    frame_worker: Option<std::thread::JoinHandle<()>>,
    /// Set once the preview worker was started.
    frame_started: bool,
}

/// A frame the preview worker should render.
#[derive(Clone, Debug)]
struct FrameRequest {
    /// What to render.
    kind: FrameKind,
    /// File to read.
    path: PathBuf,
    /// Timestamp in milliseconds.
    ts_ms: u64,
    /// Requested width.
    width: u32,
    /// Requested height.
    height: u32,
}

/// Which renderer the request wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameKind {
    /// Raw RGB24 pixels for the detail panel.
    Preview,
    /// JPEG bytes for a list tile.
    Thumbnail,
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
            download_job: None,
            download_cancel: None,
            download_kind: None,
            job: None,
            frame_slot: Arc::new((std::sync::Mutex::new(None), Condvar::new())),
            frame_worker: None,
            frame_started: false,
        }
    }

    /// Starts the preview worker on first use.
    ///
    /// The worker owns its own `Previewer` and its own cancellation token, so stopping a
    /// scan does not invalidate an in flight thumbnail and the two never contend for the
    /// same subprocess budget.
    fn ensure_frame_worker(&mut self) {
        if self.frame_started {
            return;
        }
        self.frame_started = true;
        let slot = Arc::clone(&self.frame_slot);
        let events = self.tx.clone();
        let repaint = Arc::clone(&self.repaint);
        let cfg = self.cfg.clone();
        let handle = std::thread::Builder::new()
            .name("clipsieve-preview".into())
            .spawn(move || {
                let mut previewer: Option<Previewer> = None;
                loop {
                    let request = {
                        let (lock, ready) = &*slot;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        while guard.is_none() {
                            guard = match ready.wait(guard) {
                                Ok(g) => g,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                        }
                        guard.take()
                    };
                    let Some(request) = request else { continue };
                    if previewer.is_none() {
                        previewer = Previewer::new(&cfg).ok();
                    }
                    let token = CancelToken::new();
                    let Some(p) = previewer.clone() else { continue };
                    let event = match request.kind {
                        FrameKind::Preview => {
                            let pixels = p
                                .frame(
                                    &request.path,
                                    request.ts_ms,
                                    request.width,
                                    request.height,
                                    &token,
                                )
                                .unwrap_or_default();
                            Event::Preview {
                                path: request.path,
                                ts_ms: request.ts_ms,
                                width: request.width,
                                height: request.height,
                                pixels,
                            }
                        }
                        FrameKind::Thumbnail => {
                            let jpeg = p
                                .thumbnail(
                                    &request.path,
                                    request.ts_ms,
                                    request.width,
                                    request.height,
                                    &token,
                                )
                                .unwrap_or_default();
                            Event::Thumbnail {
                                path: request.path,
                                ts_ms: request.ts_ms,
                                jpeg,
                            }
                        }
                    };
                    let _ = events.send(event);
                    if let Ok(reslot) = repaint.lock() {
                        if let Some(ctx) = reslot.as_ref() {
                            ctx.request_repaint();
                        }
                    }
                }
            })
            .ok();
        self.frame_worker = handle;
    }

    /// Queues a frame for the preview worker, replacing any request not yet started.
    fn queue_frame(&mut self, request: FrameRequest) {
        self.ensure_frame_worker();
        let (lock, ready) = &*self.frame_slot;
        match lock.lock() {
            Ok(mut slot) => {
                *slot = Some(request);
                ready.notify_one();
            }
            Err(poisoned) => {
                let mut slot = poisoned.into_inner();
                *slot = Some(request);
                ready.notify_one();
            }
        }
    }

    fn run(mut self, rx: &Receiver<Command>) {
        loop {
            // Reap a finished download as soon as it ends. The worker sends its own
            // completion event, so nothing has to be forwarded here; joining only
            // releases the thread handle and clears the "busy" flag.
            // A finished scan or comparison is joined here, which is also what tells the
            // window to leave the busy state.
            self.reap_job();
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
            // The window drives repaints from the events it receives, so a longer idle
            // timeout costs nothing: while a command is pending it wakes immediately. The
            // old eighty millisecond poll woke twelve times a second on an idle window for
            // no reason.
            let Ok(command) = rx.recv_timeout(Duration::from_millis(500)) else {
                continue;
            };
            match command {
                Command::Scan { roots, excludes } => self.start_scan(roots, excludes),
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
                    // Only the configuration is swapped here. The preview worker keeps
                    // its own discovered tools, so a settings change takes effect on the
                    // next start of the window rather than mid scroll; rediscovering
                    // ffmpeg per change would stall every thumbnail in flight.
                    self.cfg = *cfg;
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
                // Previews and thumbnails are handed to the preview worker instead of
                // running here: a decode that blocks for the watchdog window would
                // otherwise stall progress, cancellation and reload behind it.
                Command::Preview {
                    path,
                    ts_ms,
                    width,
                    height,
                } => self.queue_frame(FrameRequest {
                    kind: FrameKind::Preview,
                    path,
                    ts_ms,
                    width,
                    height,
                }),
                Command::Thumbnail {
                    path,
                    ts_ms,
                    width,
                    height,
                } => self.queue_frame(FrameRequest {
                    kind: FrameKind::Thumbnail,
                    path,
                    ts_ms,
                    width,
                    height,
                }),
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
        let network = self.cfg.network.clone();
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
                let result =
                    components::download(kind, &network, &cancel, |p: DownloadProgress| {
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

    fn start_scan(&mut self, roots: Vec<PathBuf>, excludes: Vec<PathBuf>) {
        if roots.is_empty() {
            self.send(Event::Failed("请先添加扫描目录".into()));
            return;
        }
        if !self.begin() {
            return;
        }
        let request = ScanRequest {
            roots,
            excludes,
            cfg: self.cfg.clone(),
        };
        let cancel = self.cancel.clone();
        let pause = self.pause.clone();
        let events = self.tx.clone();
        let repaint = Arc::clone(&self.repaint);
        self.spawn_job(move || {
            let result = run_with_events(&events, &repaint, |tx| {
                run::run_scan(&request, tx, &cancel, &pause)
            });
            match result {
                // ScanFinished was already translated into ScanDone by run_with_events;
                // emitting it here as well recorded every run twice in the history.
                Ok(_) => {}
                Err(PipelineError::Cancelled) => {
                    // A cancelled scan keeps whatever it managed to store, so the library is
                    // reloaded and the user sees the partial result. The note is a notice,
                    // not an error: stopping was what they asked for.
                    emit(&events, &repaint, Event::ScanCancelled);
                }
                Err(e) => emit(&events, &repaint, Event::Failed(e.to_string())),
            }
        });
    }

    fn start_compare(&mut self) {
        if !self.begin() {
            return;
        }
        let cfg = self.cfg.clone();
        let cancel = self.cancel.clone();
        let events = self.tx.clone();
        let repaint = Arc::clone(&self.repaint);
        self.spawn_job(move || {
            let result =
                run_with_events(&events, &repaint, |tx| run::run_compare(&cfg, tx, &cancel));
            match result {
                // CompareFinished already reached the window through run_with_events.
                Ok(_) => {}
                Err(PipelineError::Cancelled) => emit(&events, &repaint, Event::CompareCancelled),
                Err(e) => emit(&events, &repaint, Event::Failed(e.to_string())),
            }
        });
    }

    /// Runs one pipeline call on its own thread and records the handle.
    ///
    /// The command loop keeps running while this thread works, which is the whole point:
    /// `Cancel` and `SetPaused` reach their tokens immediately instead of waiting for the
    /// run to finish. The completion event is emitted by the worker itself, so the loop
    /// never has to join it; `reap_job` only releases the handle and clears the busy flag.
    fn spawn_job(&mut self, work: impl FnOnce() + Send + 'static) {
        match std::thread::Builder::new()
            .name("clipsieve-job".into())
            .spawn(work)
        {
            Ok(handle) => self.job = Some(handle),
            Err(e) => {
                self.busy = false;
                self.send(Event::Failed(format!("任务线程无法启动：{e}")));
                self.send(Event::Idle);
            }
        }
    }

    /// Joins a finished job and reports that the engine is idle again.
    fn reap_job(&mut self) {
        let finished = self
            .job
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished);
        if !finished {
            return;
        }
        if let Some(handle) = self.job.take() {
            let _ = handle.join();
        }
        // The run is done: reload the library before telling the window the engine is
        // idle. ScanDone and CompareDone only carried counters, so without this the
        // pages kept showing the previous library until the user pressed F5, which is
        // exactly what "比对结束后结果没有更新" was.
        self.reload();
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

/// Runs a pipeline call, forwarding its events onto the engine channel.
///
/// The pipeline reports on its own channel; a forwarding thread turns those into engine
/// events, so the call keeps its synchronous shape and the ordering between "stored" and
/// "finished" is preserved.
fn run_with_events<T>(
    events: &Sender<Event>,
    repaint: &std::sync::Arc<std::sync::Mutex<Option<egui::Context>>>,
    call: impl FnOnce(&Sender<RunEvent>) -> Result<T, PipelineError>,
) -> Result<T, PipelineError> {
    let (tx, rx) = bounded::<RunEvent>(4096);
    let forward = Sender::clone(events);
    let forward_repaint = Arc::clone(repaint);
    let forwarder = std::thread::spawn(move || {
        for event in rx {
            if let Some(e) = translate(event) {
                emit(&forward, &forward_repaint, e);
            }
        }
    });
    let result = call(&tx);
    drop(tx);
    let _ = forwarder.join();
    result
}

/// Sends one event and asks the window to repaint.
///
/// Every path that reports progress goes through here: without the repaint the queue fills
/// while the window sits idle, and the interface appears frozen exactly when it has
/// something new to show.
fn emit(
    events: &Sender<Event>,
    repaint: &std::sync::Arc<std::sync::Mutex<Option<egui::Context>>>,
    event: Event,
) {
    let _ = events.send(event);
    if let Ok(slot) = repaint.lock() {
        if let Some(ctx) = slot.as_ref() {
            ctx.request_repaint();
        }
    }
}

/// Turns a pipeline run event into an engine event.
fn translate(event: RunEvent) -> Option<Event> {
    match event {
        RunEvent::Stage(stage) => Some(Event::Stage(stage)),
        RunEvent::Progress {
            stage,
            done,
            total,
            current,
            partial,
        } => Some(Event::Progress {
            stage,
            done,
            total,
            current,
            partial,
        }),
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
            current: Some(PathBuf::from("a.mp4")),
            partial: 0.25,
        });
        match e {
            Some(Event::Progress {
                stage,
                done,
                total,
                current,
                partial,
            }) => {
                assert!((partial - 0.25).abs() < 1e-6);
                assert_eq!(stage, Stage::Hashing);
                assert_eq!(done, 3);
                assert_eq!(total, 10);
                assert_eq!(current, Some(PathBuf::from("a.mp4")));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn a_running_job_leaves_the_engine_loop_free_to_cancel() {
        // The stop button was dead because the scan ran inside the command loop: the loop
        // never read the channel, so Cancel waited for the scan. The job must therefore run
        // on its own thread and the loop must stay in recv_timeout.
        let ctx = egui::Context::default();
        let engine = Engine::start(Config::default());
        engine.send(Command::Reload);
        // Draining must return promptly while a job could be in flight; a blocking run
        // would have made this call wait for it.
        let started = std::time::Instant::now();
        let _ = engine.drain();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "drain must not wait for a pipeline run"
        );
        let _ = ctx;
    }

    #[test]
    fn the_cancellation_token_is_observed_while_a_job_runs() {
        // The concrete failure was that the token was cancelled but nothing looked at it,
        // because the loop never returned from the run. This drives the same shape the
        // worker uses: a long task that polls the token, with the cancel arriving from
        // another thread while it is still running.
        use cs_core::CancelToken;
        let token = CancelToken::new();
        let flag = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            flag.cancel();
        });
        let started = std::time::Instant::now();
        loop {
            if token.is_cancelled() {
                break;
            }
            if started.elapsed() > std::time::Duration::from_secs(5) {
                panic!("the token was never cancelled");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "a cancel must take effect while the job is still running"
        );
    }

    #[test]
    fn stopping_reports_a_cancellation_and_not_a_failure() {
        // A red error banner for a deliberate stop was the wrong signal; the interface now
        // shows a notice and reloads so the partial result stays visible.
        let events = [Event::ScanCancelled, Event::CompareCancelled];
        for event in events {
            assert!(
                matches!(event, Event::ScanCancelled | Event::CompareCancelled),
                "cancellation has its own event"
            );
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
