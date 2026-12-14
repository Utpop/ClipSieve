//! The window: event draining, layout and action handling.
//!
//! This module is the only place the interface is allowed to mutate both the state
//! and the engine. Everything below it takes a [UiContext], which carries the drawing
//! context and a command sink, so a page cannot reach the pipeline by itself.

use std::path::PathBuf;
use std::time::Duration;

use cs_core::{Config, FileId, PauseToken};
use cs_pipeline::FullLibrary;
use egui::{Context, Ui};

use crate::components::{self, ConfirmResult};
use crate::engine::{Command, Engine, Event};
use crate::model::{Page, ViewMode};
use crate::pages;
use crate::shell;
use crate::state::{AppState, Dialog, TaskKind, TaskState};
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
    /// Open the folder picker.
    PickFolders,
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
    /// Ask for confirmation before deleting.
    AskDelete(Vec<FileId>),
    /// Ask for confirmation before deleting the selection.
    AskDeleteSelection,
    /// Switch the theme.
    ApplyTheme(ThemeChoice),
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

/// The application.
pub struct ClipSieveApp {
    state: AppState,
    engine: Engine,
    /// Width of the detail column, adjustable by dragging the divider.
    detail_width: f32,
    /// Paths returned by the folder picker, consumed on the next frame.
    pending_roots: Vec<PathBuf>,
    /// True while the folder picker is open, so it is not opened twice.
    picker_open: bool,
}

impl ClipSieveApp {
    /// Builds the application and starts the engine.
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>, cfg: Config) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        theme::install_style(&cc.egui_ctx);
        cc.egui_ctx.set_theme(egui::ThemePreference::System);
        let engine = Engine::start(cfg.clone());
        let mut state = AppState::new(cfg);
        state.theme = ThemeChoice::System;
        // The first load is queued rather than awaited: the window opens immediately
        // and fills in when the database answers.
        engine.send(Command::Reload);
        Self {
            state,
            engine,
            detail_width: theme::DETAIL_WIDTH,
            pending_roots: Vec::new(),
            picker_open: false,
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
                        task.stage = stage;
                    }
                }
                Event::Progress { stage, done, total } => {
                    if let Some(task) = &mut self.state.task {
                        task.stage = stage;
                        task.done = done;
                        if total > 0 {
                            task.total = total;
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
                Event::Stored { total, path } => {
                    if let Some(task) = &mut self.state.task {
                        task.total = u64::try_from(total).unwrap_or(u64::MAX);
                        task.current = Some(path);
                    }
                }
                Event::FileFailed { path, error } => {
                    if let Some(task) = &mut self.state.task {
                        task.failures += 1;
                    }
                    self.state.error = Some(format!("{}: {error}", path.display()));
                }
                Event::ScanDone(report) => {
                    self.state.toast = Some((
                        format!(
                            "扫描完成：新增 {}，复用 {}，失败 {}",
                            report.scanned, report.cached, report.failed
                        ),
                        false,
                    ));
                    self.state.record_scan(&report);
                }
                Event::CompareDone(report) => {
                    self.state.toast = Some((
                        format!("比对完成：{} 对，{} 组", report.pairs, report.groups),
                        false,
                    ));
                    self.state.record_compare(&report);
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
                    self.state.toast = Some((
                        format!("已导出 {} · {} 对 · {} 组", path.display(), pairs, groups),
                        false,
                    ));
                }
                Event::Deleted { files, rows } => {
                    self.state.toast = Some((
                        format!("已移入回收站 {files} 个文件，清理 {rows} 行"),
                        false,
                    ));
                    self.state.selection.clear();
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
            AppAction::PickFolders => {
                if !self.picker_open {
                    self.picker_open = true;
                    // The picker blocks, so it runs on its own thread and the result is
                    // collected on a later frame. Opening it inside the draw callback
                    // freezes the window for as long as the dialog is up.
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(shell::pick_folders());
                    });
                    self.pending_roots = rx.recv().unwrap_or_default();
                    self.picker_open = false;
                    let mut added = 0usize;
                    for root in std::mem::take(&mut self.pending_roots) {
                        if !self.state.roots.contains(&root) {
                            self.state.roots.push(root);
                            added += 1;
                        }
                    }
                    if added == 0 {
                        self.state.toast = Some(("没有添加新目录".into(), false));
                    }
                }
            }
            AppAction::StartScan => {
                if self.state.roots.is_empty() {
                    self.state.error = Some("请先添加扫描目录".into());
                } else if self.state.is_busy() {
                    self.state.error = Some("已有任务在运行".into());
                } else {
                    self.state.task = Some(TaskState::new(TaskKind::Scan));
                    self.state.error = None;
                    self.engine.send(Command::Scan {
                        roots: self.state.roots.clone(),
                    });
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
                    task.paused = true;
                }
                self.engine.send(Command::SetPaused(true));
            }
            AppAction::Resume => {
                if let Some(task) = &mut self.state.task {
                    task.paused = false;
                }
                self.engine.send(Command::SetPaused(false));
            }
            AppAction::Stop => {
                if let Some(task) = &mut self.state.task {
                    task.stopping = true;
                }
                self.engine.send(Command::Cancel);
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
                    let _ = std::process::Command::new("explorer").arg(parent).spawn();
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
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                && !self.state.selection.is_empty()
            {
                action = Some(AppAction::AskDeleteSelection);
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
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                self.state.selection.clear();
                self.state.dialog = Dialog::None;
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
        // Shortcuts are resolved before the drawing context borrows the engine: the
        // handler needs the whole state mutably, and the borrow of self.engine that
        // UiContext holds would otherwise overlap it.
        let mut requested = self.shortcuts(&ctx).unwrap_or_default();
        let mut ctx_action = UiContext::new(&ctx, &self.engine);
        let palette = Self::palette(&ctx);

        egui::Panel::top("toolbar")
            .exact_size(theme::TOOLBAR_HEIGHT)
            .frame(
                egui::Frame::new()
                    .fill(palette.surface)
                    .inner_margin(egui::Margin::symmetric(10, 6)),
            )
            .show(ui, |ui| {
                shell::toolbar(ui, &mut ctx_action, &mut self.state, &palette);
            });

        egui::Panel::bottom("status")
            .exact_size(theme::STATUS_HEIGHT)
            .frame(
                egui::Frame::new()
                    .fill(palette.surface)
                    .inner_margin(egui::Margin::symmetric(10, 3)),
            )
            .show(ui, |ui| {
                shell::status_bar(ui, &mut self.state, &palette);
            });

        if self.state.error.is_some() {
            egui::Panel::bottom("error")
                .frame(
                    egui::Frame::new()
                        .fill(palette.surface)
                        .inner_margin(egui::Margin::symmetric(10, 4)),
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
                    .fill(palette.surface_raised)
                    .inner_margin(egui::Margin::symmetric(6, 4)),
            )
            .show(ui, |ui| {
                shell::nav(ui, &mut self.state, &palette);
            });

        // The side panels are declared before the central one and in the order they
        // should consume width. Declaring the detail panel inside the central panel
        // looked correct in the state but reserved nothing: a child Ui keeps the parent
        // width unless a panel claims it, so the page drew across the whole window and
        // the detail column ended up past the right edge.
        let show_detail = self.state.page.is_library() || self.state.focus.is_some();
        if show_detail {
            egui::Panel::right("detail")
                .resizable(true)
                .default_size(self.detail_width)
                // min_size is load bearing, not decoration: the panel remembers the
                // width it was given last frame, and a frame drawn while the window was
                // briefly narrow stores a width of a few pixels. Without a floor that
                // stored value wins and the detail text is clipped for the rest of the
                // session.
                .min_size(260.0)
                .size_range(260.0..=520.0)
                .frame(
                    egui::Frame::new()
                        .fill(palette.surface)
                        .inner_margin(egui::Margin::symmetric(10, 8)),
                )
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("detail-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            shell::detail(ui, &mut ctx_action, &mut self.state, &palette);
                        });
                });
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(palette.canvas)
                    .inner_margin(egui::Margin::symmetric(12, 10)),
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

        if self.state.is_busy() {
            // The engine reports on its own schedule; without an explicit repaint
            // request the progress bar would only move when the pointer moves.
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        if self.state.view == ViewMode::List {
            // Thumbnails arrive asynchronously; one extra frame after they land is
            // enough to draw them, so no continuous animation is scheduled here.
            let _ = PauseToken::new();
        }
    }
}
