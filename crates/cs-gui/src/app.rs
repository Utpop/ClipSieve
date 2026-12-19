//! The window: event draining, layout and action handling.
//!
//! This module is the only place the interface is allowed to mutate both the state
//! and the engine. Everything below it takes a [UiContext], which carries the drawing
//! context and a command sink, so a page cannot reach the pipeline by itself.

use std::path::PathBuf;
use std::time::Duration;

use cs_core::{Config, FileId};
use cs_pipeline::FullLibrary;
use egui::{Context, Ui};

use crate::components::{self, ConfirmResult};
use crate::engine::{Command, Engine, Event};
use crate::model::Page;
use crate::pages;
use crate::session::{Session, SessionWriter};
use crate::shell;
use crate::state::{AppState, Dialog, DownloadState, TaskKind, TaskState};
use crate::theme::{self, Palette, ThemeChoice};

/// Something a page asked the window to do.
///
/// Pages never reach the engine: they record one action and the window performs it
/// after the page finished drawing. That keeps the borrow of the state short and makes
/// the set of things the interface can do a closed list.
#[derive(Clone, Debug, Default)]
pub enum AppAction {
    /// Nothing requested.
    #[default]
    None,
    /// Open the folder picker to add a scan root.
    PickFolders,
    /// Open the folder picker to add an excluded folder.
    PickExcludes,
    /// Start scanning the queued roots.
    StartScan,
    /// Start comparing the stored library.
    StartCompare,
    /// Pause the running task.
    Pause,
    /// Resume the running task.
    Resume,
    /// Stop the running task.
    Stop,
    /// Reload the library from the database.
    Reload,
    /// Export the stored report.
    Export,
    /// Reveal a file in the file manager.
    Reveal(PathBuf),
    /// Select a file, honouring the modifier keys.
    Select(FileId, egui::Modifiers),
    /// Show a file in the detail panel without changing the selection.
    Focus(FileId),
    /// Tick or untick one file for batch deletion on the duplicate page.
    ToggleDeleteMark(FileId),
    /// Ask for confirmation before deleting.
    AskDelete(Vec<FileId>),
    /// Ask for confirmation before deleting the selection.
    AskDeleteSelection,
    /// Switch the theme.
    ApplyTheme(ThemeChoice),
    /// Record the current page, view, sort and filter in the session file.
    SaveSession,
    /// Forget every run history entry.
    ClearHistory,
    /// Re-run the ffmpeg discovery and show the result.
    CheckTools,
    /// Download and install one external component.
    Download(cs_pipeline::ComponentKind),
    /// Cancel the download in progress.
    CancelDownload,
    /// Put every setting back to its documented default.
    ResetConfig,
}

/// What a page receives: the drawing context, the engine and one action slot.
pub struct UiContext<'a> {
    /// The egui context of the current frame.
    pub ctx: &'a Context,
    /// The engine, used to request thumbnails and previews.
    pub engine: &'a Engine,
    /// The action the page requested.
    pub action: AppAction,
}

impl UiContext<'_> {
    fn new<'b>(ctx: &'b Context, engine: &'b Engine) -> UiContext<'b> {
        UiContext {
            ctx,
            engine,
            action: AppAction::None,
        }
    }

    fn take(&mut self) -> AppAction {
        std::mem::take(&mut self.action)
    }
}

/// Which list the folder picker's answer feeds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PickerTarget {
    /// Add the picked folders as scan roots.
    #[default]
    Roots,
    /// Add the picked folders to the exclusion list.
    Excludes,
}

/// The application.
pub struct ClipSieveApp {
    state: AppState,
    engine: Engine,
    /// Width of the detail column, adjustable by dragging the divider.
    detail_width: f32,
    /// Receiver of the folder picker's answer, polled on later frames.
    ///
    /// The picker runs on its own thread because the native dialog blocks for as
    /// long as it is open. Waiting for its answer inside the draw callback would
    /// freeze the whole window for that time, which is exactly the kind of stall the
    /// engine thread exists to avoid.
    picker: Option<std::sync::mpsc::Receiver<Vec<PathBuf>>>,
    /// What the folder picker's answer is added to: scan roots or excluded folders.
    picker_target: PickerTarget,

    /// Throttled writer for the remembered session.
    session_writer: SessionWriter,
    /// Page and filter the session file currently agrees with.
    saved_page: Page,
    /// Configuration the engine and the config file currently agree with.
    saved_cfg: Config,
    /// Set when the configuration file is behind the edited configuration.
    ///
    /// Writing on every change would rewrite the file once per frame while a slider
    /// is being dragged. The edit reaches the engine immediately because that is what
    /// makes the sliders honest, while the file waits for the drag to stop.
    config_dirty_at: Option<std::time::Instant>,
    /// Number of history entries the session file currently holds.
    saved_history: usize,
}

impl ClipSieveApp {
    /// Builds the application and starts the engine.
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>, cfg: Config) -> Self {
        theme::install_style(&cc.egui_ctx);
        theme::install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_theme(egui::ThemePreference::System);
        let engine = Engine::start(cfg.clone());
        let saved_cfg = cfg.clone();
        let mut state = AppState::new(cfg);
        let session_path = crate::session::session_path();
        let (session, session_error) = Session::load(&session_path);
        // Restoring the folders, the page and the theme is the difference between a
        // tool and a demo: without it every restart starts from an empty window and
        // the user has to find their library again.
        state.roots.clone_from(&session.roots);
        state.excludes.clone_from(&session.excludes);
        state
            .disabled_excludes
            .clone_from(&session.disabled_excludes);
        state.page = session.page;
        state.view = session.view;
        state.sort = session.sort;
        state.clip_tab = session.clip_tab;
        state.filter = session.filter.clone();
        state.search.clone_from(&session.filter.query);
        state.theme = session.theme;
        state.restore_history(session.history.clone());
        state.group_names.clone_from(&session.group_names);
        let saved_history_len = state.history.len();
        state.error = session_error;
        cc.egui_ctx.set_theme(session.theme.preference());
        // The first load is queued rather than awaited: the window opens immediately
        // and fills in when the database answers.
        engine.send(Command::Reload);
        // Checking the tools on the first frame means the settings page can say whether
        // ffmpeg was found before the user tries to scan and hits a failure.
        engine.send(Command::CheckTools);
        // Writing once on the first frame is deliberate: it makes the file exist after
        // the very first launch, which is what lets a user find it, back it up or
        // inspect what the window remembers.
        let mut session_writer = SessionWriter::at(session_path);
        session_writer.mark_dirty();
        Self {
            state,
            engine,
            detail_width: session.detail_width,
            picker: None,
            picker_target: PickerTarget::default(),

            session_writer,
            saved_page: session.page,
            saved_cfg,
            saved_history: saved_history_len,
            config_dirty_at: None,
        }
    }

    /// Records a problem found before the window was built.
    ///
    /// A configuration file that cannot be parsed is discovered by `main` before the
    /// application exists; the banner is the only place the user would ever see it.
    pub fn report_startup_error(&mut self, message: String) {
        if self.state.error.is_none() {
            self.state.error = Some(message);
        }
    }

    /// Pushes an edited configuration to the engine and writes it to disk.
    ///
    /// The settings page edits `state.cfg` directly so the sliders stay responsive
    /// while dragging. Comparing against the last pushed copy is what turns those
    /// direct edits into one command per change instead of one per frame, and it also
    /// stops the session file from being rewritten continuously by the dirty flag.
    fn sync_config(&mut self) {
        if self.state.cfg != self.saved_cfg {
            self.saved_cfg.clone_from(&self.state.cfg);
            self.engine
                .send(Command::Configure(Box::new(self.state.cfg.clone())));
            self.config_dirty_at = Some(std::time::Instant::now());
        }
        let Some(changed_at) = self.config_dirty_at else {
            return;
        };
        if changed_at.elapsed() < Duration::from_millis(700) {
            return;
        }
        self.config_dirty_at = None;
        // The settings page has no save button on purpose: every edit is applied
        // immediately, and a status line is how the user learns that it stuck.
        match crate::config::save(&self.state.cfg) {
            Ok(()) => self.state.notify("设置已保存", false),
            Err(e) => self.state.error = Some(e),
        }
    }

    /// Writes the paths of a freshly downloaded component into the configuration.
    ///
    /// The user clicked "download", not "download and then find the settings to type a
    /// path into": the component is only usable once the configuration points at it,
    /// so installing and configuring happen in one step. The engine hears about the new
    /// configuration immediately and the file is flushed on exit.
    fn apply_downloaded(
        &mut self,
        kind: cs_pipeline::ComponentKind,
        paths: &cs_pipeline::ComponentPaths,
    ) {
        use cs_pipeline::ComponentKind;
        match kind {
            ComponentKind::Ffmpeg => {
                self.state.cfg.media.ffmpeg_path.clone_from(&paths.ffmpeg);
                self.state.cfg.media.ffprobe_path.clone_from(&paths.ffprobe);
            }
            ComponentKind::OnnxRuntime => {
                self.state
                    .cfg
                    .ai
                    .runtime_path
                    .clone_from(&paths.onnxruntime);
            }
            ComponentKind::Model => {
                self.state.cfg.ai.model_path.clone_from(&paths.model);
            }
        }
        // A model with no runtime is useless and a runtime with no model does nothing,
        // so the AI switch is turned on only once both halves are on disk.
        if kind == ComponentKind::Model || kind == ComponentKind::OnnxRuntime {
            let runtime = self
                .state
                .cfg
                .ai
                .runtime_path
                .as_ref()
                .is_some_and(|p| p.is_file())
                || cs_pipeline::components::installed(ComponentKind::OnnxRuntime);
            let model = self
                .state
                .cfg
                .ai
                .model_path
                .as_ref()
                .is_some_and(|p| p.is_file())
                || cs_pipeline::components::installed(ComponentKind::Model);
            if runtime && model {
                self.state.cfg.ai.enabled = true;
            }
        }
        self.state
            .notify(format!("{} 已安装并配置完成", kind.label()), false);
        self.saved_cfg.clone_from(&self.state.cfg);
        self.engine
            .send(Command::Configure(Box::new(self.state.cfg.clone())));
        if let Err(e) = crate::config::save(&self.state.cfg) {
            self.state.error = Some(e);
        }
        if kind == ComponentKind::Ffmpeg {
            self.state.tools_checked = false;
            self.engine.send(Command::CheckTools);
        }
    }

    /// Writes an edited configuration that is still waiting for its debounce.
    fn flush_config(&mut self) {
        if self.config_dirty_at.is_none() {
            return;
        }
        self.config_dirty_at = None;
        if let Err(e) = crate::config::save(&self.state.cfg) {
            self.state.error = Some(e);
        }
    }

    /// Builds the session that should be written to disk.
    fn session(&self) -> Session {
        Session {
            version: crate::session::FORMAT_VERSION,
            roots: self.state.roots.clone(),
            excludes: self.state.excludes.clone(),
            disabled_excludes: self.state.disabled_excludes.clone(),
            page: self.state.page,
            view: self.state.view,
            sort: self.state.sort,
            clip_tab: self.state.clip_tab,
            filter: self.state.filter.clone(),
            theme: self.state.theme,
            detail_width: self.detail_width,
            history: self.state.history.clone(),
            group_names: self.state.group_names.clone(),
        }
    }

    /// Adds folders dropped onto the window.
    ///
    /// Dragging a folder onto the window is the fastest way to add a library, and the
    /// drop arrives as plain input rather than through the native dialog, so it costs
    /// no thread and no round trip. A dropped file contributes its parent folder:
    /// scanning the one file the user happened to grab is never what they meant.
    fn poll_dropped(&mut self, ctx: &Context) {
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        let mut added = 0usize;
        for path in dropped {
            let folder = if path.is_dir() {
                path
            } else {
                match path.parent() {
                    Some(parent) => parent.to_path_buf(),
                    None => continue,
                }
            };
            if !self.state.roots.contains(&folder) {
                self.state.roots.push(folder);
                added += 1;
            }
        }
        if added > 0 {
            self.session_writer.mark_dirty();
            self.state.notify(format!("已添加 {added} 个目录"), false);
        }
    }

    /// Collects the folder picker's answer once it is ready.
    fn poll_picker(&mut self) {
        let Some(rx) = &self.picker else {
            return;
        };
        let Ok(paths) = rx.try_recv() else {
            // Still open: keep drawing and ask for another frame so the answer is
            // noticed even if the user does nothing afterwards.
            self.state.flags.pending_repaint = true;
            return;
        };
        self.picker = None;
        let target = self.picker_target;
        let mut added = 0usize;
        if target == PickerTarget::Excludes {
            for path in paths {
                // Excluding a folder that is not inside any scan root would do nothing;
                // the walker only sees entries below the roots it starts from.
                let inside_root = self
                    .state
                    .roots
                    .iter()
                    .any(|root| cs_pipeline::is_same_or_inside(&path, root));
                if !inside_root {
                    continue;
                }
                if !self.state.excludes.contains(&path) {
                    self.state.excludes.push(path);
                    added += 1;
                }
            }
            if added > 0 {
                // An excluded folder inside a scan root was possibly scanned before;
                // nothing is removed here, it just stops being visited from now on.
                self.session_writer.mark_dirty();
                self.state.notify(format!("已排除 {added} 个目录"), false);
            } else {
                self.state
                    .notify("没有添加新的排除目录（需位于扫描目录内）", false);
            }
            return;
        }
        for root in paths {
            if !self.state.roots.contains(&root) {
                self.state.roots.push(root);
                added += 1;
            }
        }
        if added == 0 {
            self.state.notify("没有添加新目录", false);
        } else {
            self.session_writer.mark_dirty();
        }
    }

    /// Marks the session dirty when something worth remembering changed.
    ///
    /// Comparing against the last saved page rather than hooking every assignment
    /// keeps the check in one place: the pages are drawn by free functions that
    /// mutate the state directly, so there is no single setter to notify from.
    fn note_session_change(&mut self) {
        if self.state.page != self.saved_page {
            self.saved_page = self.state.page;
            self.session_writer.mark_dirty();
        }
        // A finished run is worth remembering even if the window closes right after
        // it: the history page is the only record of what previous runs did.
        if self.state.history.len() != self.saved_history {
            self.saved_history = self.state.history.len();
            self.session_writer.mark_dirty();
        }
    }

    fn palette(ctx: &Context) -> Palette {
        Palette::of(ctx.theme())
    }

    /// Applies everything the engine reported since the last frame.
    fn drain_events(&mut self, ctx: &Context) {
        let events = self.engine.drain();
        if events.is_empty() {
            return;
        }
        let mut repaint = false;
        for event in events {
            repaint = true;
            match event {
                Event::Stage(stage) => {
                    if let Some(task) = &mut self.state.task {
                        if task.stage != stage {
                            task.stage = stage;
                            task.current = None;
                            task.partial = 0.0;
                        }
                    }
                }
                Event::Progress {
                    stage,
                    done,
                    total,
                    current,
                    partial,
                } => {
                    if let Some(task) = &mut self.state.task {
                        task.stage = stage;
                        task.done = done;
                        task.partial = partial;
                        if total > 0 {
                            task.total = total;
                        }
                        // The stage that reads files names the one it is on; the ones
                        // that only count leave the previous name in place so the status
                        // line does not blank out between stages.
                        if current.is_some() {
                            task.current = current;
                        }
                    }
                }
                Event::Planned {
                    found,
                    cached,
                    unreadable,
                    groups,
                    workers,
                } => {
                    if let Some(task) = &mut self.state.task {
                        task.found = found;
                        task.cached = cached;
                        task.unreadable = unreadable;
                        task.groups = groups;
                        task.workers = workers;
                    }
                }
                Event::Started { path } => {
                    if let Some(task) = &mut self.state.task {
                        task.current = Some(path);
                    }
                }
                Event::Stored { total, path } => {
                    if let Some(task) = &mut self.state.task {
                        task.total = u64::try_from(total).unwrap_or(u64::MAX);
                        task.current = Some(path);
                        task.stored += 1;
                    }
                }
                Event::FileFailed { path, error } => {
                    if let Some(task) = &mut self.state.task {
                        task.failures += 1;
                    }
                    self.state.error = Some(format!("{}: {error}", path.display()));
                }
                Event::ScanDone(report) => {
                    self.state.notify(
                        format!(
                            "扫描完成：新增 {}，复用 {}，失败 {}",
                            report.scanned, report.cached, report.failed
                        ),
                        false,
                    );
                    self.state.record_scan(&report);
                }
                Event::CompareDone(report) => {
                    self.state.notify(
                        format!("比对完成：{} 对，{} 组", report.pairs, report.groups),
                        false,
                    );
                    self.state.record_compare(&report);
                }
                Event::Tools(status) => {
                    self.state.tools = *status;
                    self.state.tools_checked = true;
                }
                Event::DownloadProgress { kind, done, total } => {
                    self.state.download = Some(DownloadState { kind, done, total });
                }
                Event::Downloaded { kind, paths } => {
                    self.state.download = None;
                    self.apply_downloaded(kind, &paths);
                }
                Event::DownloadFailed { kind, error } => {
                    self.state.download = None;
                    self.state.error = Some(format!("{} 下载失败：{error}", kind.label()));
                }
                Event::Library(lib) => self.absorb(&lib),
                Event::Preview {
                    path,
                    ts_ms,
                    width,
                    height,
                    pixels,
                } => {
                    self.state
                        .images
                        .put_preview(ctx, &path, ts_ms, width, height, &pixels);
                }
                Event::Thumbnail { path, ts_ms, jpeg } => {
                    self.state.images.put_thumbnail(ctx, &path, ts_ms, &jpeg);
                }
                Event::Exported {
                    path,
                    pairs,
                    groups,
                } => {
                    self.state.notify(
                        format!("已导出 {} · {} 对 · {} 组", path.display(), pairs, groups),
                        false,
                    );
                }
                Event::Deleted { files, rows } => {
                    self.state.notify(
                        format!("已移入回收站 {files} 个文件，清理 {rows} 行"),
                        false,
                    );
                    self.state.selection.clear();
                }
                // Stopping is a normal outcome, not a failure: it goes to the notice line
                // and the library is reloaded so the partial result is visible.
                Event::ScanCancelled => {
                    self.state.notify("扫描已停止，已入库的部分保留", false);
                }
                Event::CompareCancelled => {
                    self.state.notify("比对已停止，已有结果保留", false);
                }
                Event::Failed(message) => {
                    self.state.error = Some(message);
                }
                Event::Idle => {
                    self.state.task = None;
                }
            }
        }
        if repaint {
            ctx.request_repaint();
        }
    }

    fn absorb(&mut self, lib: &FullLibrary) {
        // The page is never switched on the user's behalf: after a scan they are
        // looking at the task page on purpose, and jumping to the result page would
        // hide the summary they were reading.
        self.state.absorb_library(lib);
    }

    /// Performs the action a page requested.
    fn apply(&mut self, action: AppAction, ctx: &Context) {
        match action {
            AppAction::None => {}
            AppAction::PickFolders | AppAction::PickExcludes => {
                if self.picker.is_none() {
                    self.picker_target = if matches!(action, AppAction::PickExcludes) {
                        PickerTarget::Excludes
                    } else {
                        PickerTarget::Roots
                    };
                    // The picker blocks on its own thread; the answer is collected by
                    // poll_picker on a later frame so the window keeps drawing.
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(shell::pick_folders());
                    });
                    self.picker = Some(rx);
                }
            }
            AppAction::StartScan => {
                if self.state.roots.is_empty() {
                    self.state.error = Some("请先添加扫描目录".into());
                } else if self.state.is_busy() {
                    self.state.error = Some("已有任务在运行".into());
                } else if self.state.enabled_root_count() == 0 {
                    self.state.error = Some("请至少勾选一个要扫描的目录".into());
                } else {
                    let roots = self.state.enabled_roots();
                    let excludes = self.state.active_excludes();
                    let mut task = TaskState::new(TaskKind::Scan);
                    task.ai_enabled = self.state.cfg.ai.enabled;
                    self.state.task = Some(task);
                    self.state.error = None;
                    self.engine.send(Command::Scan { roots, excludes });
                    self.state.page = Page::Tasks;
                }
            }
            AppAction::StartCompare => {
                if self.state.is_busy() {
                    self.state.error = Some("已有任务在运行".into());
                } else {
                    self.state.task = Some(TaskState::new(TaskKind::Compare));
                    self.state.error = None;
                    self.engine.send(Command::Compare);
                }
            }
            AppAction::Pause => {
                if let Some(task) = &mut self.state.task {
                    task.pause();
                }
                self.engine.send(Command::SetPaused(true));
            }
            AppAction::Resume => {
                if let Some(task) = &mut self.state.task {
                    task.resume();
                }
                self.engine.send(Command::SetPaused(false));
            }
            AppAction::Stop => {
                if let Some(task) = &mut self.state.task {
                    task.stopping = true;
                }
                self.engine.send(Command::Cancel);
                self.session_writer.mark_dirty();
            }
            AppAction::Reload => self.engine.send(Command::Reload),
            AppAction::Export => {
                let default_name = "clipsieve-report.json";
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name(default_name)
                    .add_filter("JSON", &["json"])
                    .save_file()
                {
                    self.engine.send(Command::Export { path });
                }
            }
            AppAction::Reveal(path) => {
                if let Some(parent) = path.parent() {
                    let mut command = std::process::Command::new("explorer");
                    command.arg(parent);
                    // explorer opens its own window; the flag only stops a console from
                    // flashing before it does.
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                        command.creation_flags(CREATE_NO_WINDOW);
                    }
                    let _ = command.spawn();
                }
            }
            AppAction::Select(id, modifiers) => {
                if modifiers.command || modifiers.ctrl {
                    if !self.state.selection.remove(&id) {
                        self.state.selection.insert(id);
                    }
                } else {
                    self.state.selection.clear();
                    self.state.selection.insert(id);
                }
                self.state.focus = Some(id);
            }
            AppAction::Focus(id) => {
                self.state.focus = Some(id);
            }
            AppAction::ToggleDeleteMark(id) => {
                if !self.state.delete_marks.remove(&id) {
                    self.state.delete_marks.insert(id);
                }
            }
            AppAction::AskDelete(ids) => {
                let entries: Vec<_> = ids
                    .iter()
                    .filter_map(|id| self.state.library.files.get(id).cloned())
                    .collect();
                if !entries.is_empty() {
                    self.state.dialog = Dialog::ConfirmDelete {
                        ids: entries.iter().map(|e| e.id).collect(),
                        paths: entries.iter().map(|e| e.path.clone()).collect(),
                    };
                }
            }
            AppAction::AskDeleteSelection => self.state.ask_delete_selection(),
            AppAction::ApplyTheme(choice) => {
                self.state.theme = choice;
                ctx.set_theme(choice.preference());
                self.session_writer.mark_dirty();
            }
            AppAction::SaveSession => self.session_writer.mark_dirty(),
            AppAction::CheckTools => {
                self.state.tools_checked = false;
                self.engine.send(Command::CheckTools);
            }
            AppAction::Download(kind) => {
                if self.state.download.is_some() {
                    self.state.notify("已有组件正在下载", true);
                } else {
                    self.state.download = Some(DownloadState {
                        kind,
                        done: 0,
                        total: 0,
                    });
                    self.engine.send(Command::Download(kind));
                }
            }
            AppAction::CancelDownload => {
                self.engine.send(Command::CancelDownload);
            }
            AppAction::ResetConfig => {
                // The defaults are taken from the type, not from a second literal table:
                // a hand written copy would drift the first time a default changes. The
                // component paths are kept because they describe where the files are,
                // not what the user prefers.
                crate::config::reset_to_defaults(&mut self.state.cfg);
                self.state.notify("设置已恢复默认值", false);
                // sync_config notices the difference next frame, pushes it to the engine
                // and writes the file after the debounce, so nothing else is needed here.
            }
            AppAction::ClearHistory => {
                self.state.history.clear();
                self.state.notify("历史已清空", false);
                self.session_writer.mark_dirty();
            }
        }
    }

    /// Handles the global keyboard shortcuts.
    fn shortcuts(&mut self, ctx: &Context) -> Option<AppAction> {
        let mut action = None;
        ctx.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::F5) {
                action = Some(AppAction::Reload);
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Delete) {
                if self.state.page == Page::Duplicates {
                    // The duplicate page deletes only files the user explicitly ticked
                    // for deletion; viewing a file (the detail selection) must never
                    // make it a deletion candidate.
                    if !self.state.delete_marks.is_empty() {
                        let mut ids: Vec<FileId> =
                            self.state.delete_marks.iter().copied().collect();
                        ids.sort_by_key(|id| {
                            self.state.library.files.get(id).map(|e| e.path.clone())
                        });
                        action = Some(AppAction::AskDelete(ids));
                    }
                } else if !self.state.selection.is_empty() {
                    action = Some(AppAction::AskDeleteSelection);
                }
            }
            if input.consume_key(egui::Modifiers::CTRL, egui::Key::O) {
                action = Some(AppAction::PickFolders);
            }
            if input.consume_key(egui::Modifiers::CTRL, egui::Key::S) {
                action = Some(AppAction::Export);
            }
            if input.consume_key(egui::Modifiers::CTRL, egui::Key::A)
                && self.state.page.is_library()
            {
                self.state.selection = self.state.library.files.keys().copied().collect();
            }
            // Ctrl+1..6 jumps to a page in rail order. A media manager is used with
            // one hand on the mouse and one on the keyboard, and reaching for the rail
            // between every comparison is the most common interruption.
            for (index, page) in Page::ALL.iter().enumerate() {
                let key = match index {
                    0 => egui::Key::Num1,
                    1 => egui::Key::Num2,
                    2 => egui::Key::Num3,
                    3 => egui::Key::Num4,
                    4 => egui::Key::Num5,
                    _ => egui::Key::Num6,
                };
                if input.consume_key(egui::Modifiers::CTRL, key) {
                    self.state.page = *page;
                }
            }
            if input.consume_key(egui::Modifiers::CTRL, egui::Key::F) {
                self.state.flags.focus_search = true;
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                self.state.selection.clear();
                self.state.dialog = Dialog::None;
                self.state.flags.filter_open = false;
                self.state.flags.focus_search = false;
            }
        });
        action
    }

    /// Draws and resolves the open dialog.
    fn dialogs(&mut self, ctx: &Context, palette: &Palette) {
        let Dialog::ConfirmDelete { ids, paths } = self.state.dialog.clone() else {
            return;
        };
        let mut body: Vec<String> = paths
            .iter()
            .take(20)
            .map(|p| p.display().to_string())
            .collect();
        if paths.len() > 20 {
            body.push(format!("…以及另外 {} 个文件", paths.len() - 20));
        }
        body.push(String::new());
        body.push("文件会被移到回收站，数据库记录同时清除。".into());
        match components::confirm_dialog(ctx, palette, "确认删除", &body, "移到回收站") {
            ConfirmResult::Accepted => {
                let ids_in_db: Vec<FileId> = ids.clone();
                let raw: Vec<u64> = ids_in_db.iter().map(|i| i.0).collect();
                self.engine.send(Command::Delete {
                    files: paths,
                    ids: raw,
                });
                self.state.delete_marks.retain(|id| !ids.contains(id));
                self.state.selection.retain(|id| !ids.contains(id));
                self.state.dialog = Dialog::None;
            }
            ConfirmResult::Dismissed => self.state.dialog = Dialog::None,
            ConfirmResult::Pending => {}
        }
    }
}

impl eframe::App for ClipSieveApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // The engine wakes this context whenever it queues an event; without the
        // handshake a thumbnail that arrives between two input events would sit in
        // the queue until the user moved the mouse.
        self.engine.attach(&ctx);
        self.drain_events(&ctx);
        self.poll_picker();
        self.poll_dropped(&ctx);
        // Shortcuts are resolved before the drawing context borrows the engine: the
        // handler needs the whole state mutably, and the borrow of self.engine that
        // UiContext holds would otherwise overlap it.
        let mut requested = self.shortcuts(&ctx).unwrap_or_default();
        let mut ctx_action = UiContext::new(&ctx, &self.engine);
        let palette = Self::palette(&ctx);

        // The bottom status strip and the navigation panel are declared before the top
        // toolbar so the sidebar runs the full height of the window, like a modern
        // dashboard shell, while the toolbar only spans the content column.
        egui::Panel::bottom("status")
            .exact_size(theme::STATUS_HEIGHT)
            .frame(
                egui::Frame::new()
                    .fill(palette.backdrop)
                    .inner_margin(egui::Margin::symmetric(theme::PANE_PAD_X, 3)),
            )
            .show(ui, |ui| {
                shell::status_bar(ui, &mut self.state, &palette);
            });

        if self.state.error.is_some() {
            egui::Panel::bottom("error")
                .frame(
                    egui::Frame::new()
                        .fill(palette.backdrop)
                        .inner_margin(egui::Margin::symmetric(theme::PANE_PAD_X, 4)),
                )
                .show(ui, |ui| {
                    shell::error_banner(ui, &mut self.state, &palette);
                });
        }

        egui::Panel::left("nav")
            .resizable(false)
            .exact_size(theme::NAV_WIDTH)
            .frame(
                egui::Frame::new()
                    .fill(palette.backdrop)
                    .inner_margin(egui::Margin::symmetric(12, 12)),
            )
            .show(ui, |ui| {
                shell::nav(ui, &mut self.state, &palette);
            });

        egui::Panel::top("toolbar")
            .exact_size(theme::TOOLBAR_HEIGHT)
            .frame(
                egui::Frame::new()
                    .fill(palette.backdrop)
                    .inner_margin(egui::Margin::symmetric(theme::PANE_PAD_X, 5)),
            )
            .show(ui, |ui| {
                shell::toolbar(ui, &mut ctx_action, &mut self.state, &palette);
            });

        // The shortcut sheet sits directly under the toolbar, only while it is open. It is
        // a panel rather than a modal: nothing in it needs an answer, and a modal would
        // cover the scanning that keeps running behind it.
        if self.state.flags.help_open {
            egui::Panel::top("help-sheet")
                .frame(
                    egui::Frame::new()
                        .fill(palette.backdrop)
                        .inner_margin(egui::Margin::symmetric(theme::PANE_PAD_X, 4)),
                )
                .show(ui, |ui| {
                    shell::help_sheet(ui, &mut self.state, &palette);
                });
        }

        // The filter panel is drawn by each library page under the search row that owns
        // its button, never as a strip above the navigation rail.

        // The side panels are declared before the central one and in the order they
        // should consume width. The detail column belongs to the library pages only.
        let show_detail = self.state.page.shows_detail();
        if show_detail {
            let panel = egui::Panel::right("detail")
                .resizable(true)
                .default_size(self.detail_width)
                // A stored width from a temporarily narrow frame must not stick.
                .min_size(theme::DETAIL_MIN_WIDTH)
                .size_range(theme::DETAIL_MIN_WIDTH..=theme::DETAIL_MAX_WIDTH)
                .frame(
                    egui::Frame::new()
                        .fill(palette.surface)
                        .inner_margin(egui::Margin::symmetric(theme::PANE_PAD_X, 12)),
                )
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("detail-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            shell::detail(ui, &mut ctx_action, &mut self.state, &palette);
                        });
                });
            let width = panel.response.rect.width();
            if (width - self.detail_width).abs() > 0.5 && width >= theme::DETAIL_MIN_WIDTH {
                self.detail_width = width;
                self.session_writer.mark_dirty();
            }
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(palette.backdrop)
                    .inner_margin(egui::Margin::symmetric(theme::PANE_PAD_X, 12)),
            )
            .show(ui, |ui| {
                pages::show(ui, &mut ctx_action, &mut self.state, &palette);
            });

        let page_action = ctx_action.take();
        if !matches!(page_action, AppAction::None) {
            requested = page_action;
        }
        if !matches!(requested, AppAction::None) {
            self.apply(requested, &ctx);
            ctx.request_repaint();
        }

        self.dialogs(&ctx, &palette);
        self.note_session_change();
        self.sync_config();
        // A message that stays in the status bar forever stops being a message and
        // becomes part of the furniture; it expires on its own after a few seconds.
        self.state.expire_toast(Duration::from_secs(8));
        if let Some(error) = self.session_writer.flush(&self.session()) {
            self.state.error = Some(error);
        }

        if self.state.is_busy() {
            // The engine reports on its own schedule; without an explicit repaint
            // request the progress bar would only move when the pointer moves.
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        if self.state.flags.pending_repaint {
            // The folder picker answers on its own thread and nothing else would
            // wake the window to read it.
            self.state.flags.pending_repaint = false;
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }

    fn on_exit(&mut self) {
        // The throttled writers may be holding a change made in the last second; a
        // window that closes right after the user adds a folder or moves a slider must
        // still remember it.
        self.flush_config();
        let _ = self.session_writer.flush_now(&self.session());
    }
}
