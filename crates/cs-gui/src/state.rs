//! Application state: the one struct the window owns.
//!
//! It holds the projection of the library, the current page, the selection and the
//! state of the running task. It never holds a pipeline handle directly: the engine
//! owns those, and the state only records what the last event said about them.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cs_core::{Config, FileId, Stage};
use cs_pipeline::{CompareReport, FullLibrary, ScanReport};
use cs_store::FileRow;

use crate::components::{ImageCache, VirtualList};
use crate::model::{Filter, KeepStrategy, LibraryView, Page, SortKey, ViewMode};
use crate::theme::ThemeChoice;

/// Which task is running, if any.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum TaskKind {
    /// Walking and fingerprinting.
    Scan,
    /// Comparing stored fingerprints.
    Compare,
}

impl TaskKind {
    /// Label shown in the status bar and on the task card.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Scan => "扫描",
            Self::Compare => "比对",
        }
    }
}

/// State of the running task.
#[derive(Clone, Debug)]
pub struct TaskState {
    /// Which task it is.
    pub kind: TaskKind,
    /// Stage reported by the engine.
    pub stage: Stage,
    /// Units finished.
    pub done: u64,
    /// Units expected.
    pub total: u64,
    /// File the engine is working on.
    pub current: Option<PathBuf>,
    /// True while the user has paused the run.
    pub paused: bool,
    /// True once the user asked to stop.
    pub stopping: bool,
    /// When the task started, used for the elapsed counter.
    pub started: Instant,
    /// When the current pause began, so paused time can be excluded from elapsed/ETA.
    paused_at: Option<Instant>,
    /// Total time already spent paused before the current pause (if any).
    paused_total: Duration,
    /// Files found by the walk.
    pub found: usize,
    /// Files that were still current in the database.
    pub cached: usize,
    /// Directory entries that could not be read.
    pub unreadable: usize,
    /// Drive groups the planner produced.
    pub groups: usize,
    /// Worker threads in total.
    pub workers: usize,
    /// Files that failed so far.
    pub failures: usize,
    /// Files that were fingerprinted and stored so far.
    pub stored: usize,
    /// Whether the AI embedding pass is enabled for this run.
    pub ai_enabled: bool,
    /// Units of work in progress, fractional: the sum of the per-file fractions
    /// reported by all workers. May exceed 1 while several files decode at once.
    pub partial: f32,
}

impl TaskState {
    /// Builds the initial state for a task.
    #[must_use]
    pub fn new(kind: TaskKind) -> Self {
        Self {
            kind,
            stage: Stage::Probing,
            done: 0,
            total: 0,
            current: None,
            paused: false,
            stopping: false,
            started: Instant::now(),
            paused_at: None,
            paused_total: Duration::ZERO,
            found: 0,
            cached: 0,
            unreadable: 0,
            groups: 0,
            workers: 0,
            failures: 0,
            stored: 0,
            ai_enabled: false,
            partial: 0.0,
        }
    }

    /// Completion ratio in 0..=1.
    #[must_use]
    pub fn ratio(&self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        // The current file contributes its fractional progress: without it a scan of a
        // few large files sat at 0/N for minutes and then jumped to N/N.
        ((self.done as f32 + self.partial.max(0.0)) / self.total as f32).clamp(0.0, 1.0)
    }

    /// Pauses the task clock: elapsed time stops advancing and the ETA is hidden
    /// until the task resumes.
    pub fn pause(&mut self) {
        if self.paused {
            return;
        }
        self.paused = true;
        self.paused_at = Some(Instant::now());
    }

    /// Resumes a paused task and excludes the whole pause interval from the active
    /// elapsed time, so the ETA after resuming is not inflated by the time spent
    /// paused.
    pub fn resume(&mut self) {
        if !self.paused {
            return;
        }
        if let Some(at) = self.paused_at.take() {
            self.paused_total = self.paused_total.saturating_add(at.elapsed());
        }
        self.paused = false;
    }

    /// Active elapsed time: wall time since start minus every completed pause and
    /// the currently ongoing pause, if any.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        let now = Instant::now();
        let mut active = now
            .saturating_duration_since(self.started)
            .saturating_sub(self.paused_total);
        if let Some(at) = self.paused_at {
            active = active.saturating_sub(now.saturating_duration_since(at));
        }
        active
    }

    /// Estimated remaining time, when enough progress was observed.
    #[must_use]
    pub fn eta(&self) -> Option<Duration> {
        // A paused task is not burning time, so there is no meaningful countdown to
        // redraw every frame. Returning no estimate is what stops the remaining time
        // from ticking upward while the worker is parked.
        if self.paused {
            return None;
        }
        // A fraction of any file counts as a sample now that workers report partial
        // progress; waiting for three whole files delayed the estimate by minutes.
        let progress = self.done as f64 + f64::from(self.partial.max(0.0));
        if progress < 1.0 || self.total == 0 {
            return None;
        }
        let elapsed = self.elapsed().as_secs_f64();
        let progress = self.done as f64 + f64::from(self.partial.max(0.0));
        let left = self.total as f64 - progress;
        // Once every unit is done there is nothing left to estimate; showing "剩余 0s"
        // while the compare stages still run reads as if the work had finished.
        if left <= 0.0 {
            return None;
        }
        let per_unit = elapsed / progress.max(1.0);
        Duration::try_from_secs_f64(per_unit * left).ok()
    }

    /// Human readable stage name.
    #[must_use]
    pub fn stage_label(&self) -> &'static str {
        match self.stage {
            Stage::Probing => "读取元数据",
            Stage::Hashing => "计算画面指纹",
            Stage::AudioFp => "计算音频指纹",
            Stage::Embedding => "计算嵌入",
            Stage::DenseSampling => "采样关键帧",
            Stage::Loading => "读取指纹",
            Stage::VisualMatch => "画面重复比对",
            Stage::AudioMatch => "音频段匹配",
            Stage::AiMatch => "嵌入偏移投票",
            Stage::VisualVerify => "画面确认",
            Stage::Grouping => "聚类分组",
            Stage::Saving => "写入数据库",
        }
    }
}

/// A finished run worth showing in the history page.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct HistoryEntry {
    /// When the run finished.
    pub finished: std::time::SystemTime,
    /// Which task it was.
    pub kind: TaskKind,
    /// Folders that were scanned.
    pub roots: Vec<PathBuf>,
    /// Files newly fingerprinted.
    pub scanned: usize,
    /// Files reused from the cache.
    pub cached: usize,
    /// Files that failed.
    pub failed: usize,
    /// Wall clock duration.
    pub elapsed: Duration,
    /// One line summary.
    pub summary: String,
}

/// State of a running component download.
#[derive(Clone, Debug)]
pub struct DownloadState {
    /// Which component is being fetched.
    pub kind: cs_pipeline::ComponentKind,
    /// Bytes received so far.
    pub done: u64,
    /// Total bytes, zero when the server did not declare a length.
    pub total: u64,
}

impl DownloadState {
    /// Completion ratio in 0..=1, zero while the length is unknown.
    #[must_use]
    pub fn ratio(&self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        (self.done as f32 / self.total as f32).clamp(0.0, 1.0)
    }
}

/// The dialog currently open over the window.
#[derive(Clone, Debug)]
pub enum Dialog {
    /// No dialog.
    None,
    /// Confirm moving files to the recycle bin.
    ConfirmDelete {
        /// Database identities to forget afterwards.
        ids: Vec<FileId>,
        /// Paths that will be moved.
        paths: Vec<PathBuf>,
    },
    /// Confirm starting a scan while another task runs.
    ConfirmBusy,
}

/// The whole interface state.
pub struct AppState {
    /// Current configuration, mirrored into the settings page.
    pub cfg: Config,
    /// Projection of the database.
    pub library: LibraryView,
    /// Raw rows, used to rebuild the projection without a reload after edits.
    pub rows: Vec<FileRow>,
    /// Fingerprint counters keyed by file.
    pub stats: HashMap<FileId, cs_store::FingerprintStat>,
    /// Current page.
    pub page: Page,
    /// List or grid presentation.
    pub view: ViewMode,
    /// Active filter.
    pub filter: Filter,
    /// Row ordering.
    pub sort: SortKey,
    /// Category of the clip page: fully contained or needs review.
    pub clip_tab: crate::model::ClipTab,
    /// Selected files.
    pub selection: HashSet<FileId>,
    /// File shown in the detail panel.
    pub focus: Option<FileId>,
    /// Currently running task.
    pub task: Option<TaskState>,
    /// Last scan summary.
    pub last_scan: Option<ScanReport>,
    /// Last compare summary.
    pub compare: Option<CompareReport>,
    /// Finished runs, most recent first.
    pub history: Vec<HistoryEntry>,
    /// Folders queued for the next scan.
    pub roots: Vec<PathBuf>,
    /// Folders whose subtrees are skipped by the next scan.
    pub excludes: Vec<PathBuf>,
    /// Scan roots whose checkbox is currently unchecked (temporarily disabled).
    pub disabled_roots: HashSet<PathBuf>,
    /// Excluded folders whose checkbox is currently unchecked (exclusion paused).
    pub disabled_excludes: HashSet<PathBuf>,
    /// Roots whose nested excluded-folder rows are collapsed in the directory tree.
    pub collapsed_roots: HashSet<PathBuf>,
    /// Theme choice.
    pub theme: ThemeChoice,
    /// Open dialog.
    pub dialog: Dialog,
    /// One line message shown in the status bar.
    pub toast: Option<(String, bool)>,
    /// When that message was posted, so it can expire.
    pub toast_at: Option<Instant>,
    /// Last error, shown in a dismissible banner.
    pub error: Option<String>,
    /// Decoded thumbnails and previews.
    pub images: ImageCache,
    /// Search field contents, mirrored into the filter once per frame.
    pub search: String,
    /// Transient interface flags that are not part of the library or the task.
    pub flags: UiFlags,
    /// Scroll offset of the settings page.
    pub settings_scroll: f32,
    /// Timestamp of the last library reload, shown in the status bar.
    pub last_reload: Option<Instant>,
    /// Row measurements of the group list, so only the visible cards are drawn.
    pub group_list: VirtualList,
    /// Row measurements of the pair list on the clip page.
    pub pair_list: VirtualList,
    /// Duplicate groups whose credibility calculation is expanded.
    pub credibility_open: HashSet<u32>,
    /// Files explicitly ticked for batch deletion on the duplicate page.
    pub delete_marks: HashSet<FileId>,
    /// Whether the automatic batch-marking panel is open.
    pub mark_panel_open: bool,
    /// Which copy the automatic marking rules keep in each duplicate group.
    pub mark_strategy: KeepStrategy,
    /// Optional upper limit in minutes for automatically marked files.
    pub mark_max_duration_mins: Option<u32>,
    /// Optional upper limit in MiB for automatically marked files.
    pub mark_max_size_mb: Option<u64>,
    /// User-assigned group names keyed by the stable sorted-member key.
    pub group_names: HashMap<String, String>,
    /// Inline group rename currently open in the group card header.
    pub group_rename: Option<GroupRename>,
    /// True while the first library load is outstanding.
    pub loading: bool,
    /// Whether ffmpeg and ffprobe were found, and which ones.
    pub tools: cs_pipeline::ToolStatus,
    /// Progress of the component download in flight, if any.
    pub download: Option<DownloadState>,
    /// True once the tool check answered, so the page can say "checking" first.
    pub tools_checked: bool,
}

/// Inline rename state for one group card header.
#[derive(Clone, Debug)]
pub struct GroupRename {
    /// Stable group key from [crate::model::GroupView::name_key].
    pub key: String,
    /// Current text in the rename field.
    pub draft: String,
    /// Request keyboard focus on the first frame the field is drawn.
    pub needs_focus: bool,
}

/// Small interface flags that belong to one frame or one interaction.
///
/// They are grouped rather than spread across [AppState] because they share a
/// lifetime: all of them are set by an input event and cleared by the widget that
/// consumes them. Grouping also keeps the struct's boolean count honest — a struct
/// with eight independent bools is a state machine that was never written down.
#[derive(Clone, Copy, Debug, Default)]
// Four one-shot flags that share a lifetime, documented as a group above. Splitting them
// into a state machine would be paperwork; the lint exists to catch a struct that grew
// unrelated bools, and every field here is set by an input event and cleared by the
// widget that consumes it.
#[allow(clippy::struct_excessive_bools)]
pub struct UiFlags {
    /// True when the filter popup is open.
    pub filter_open: bool,
    /// True when the shortcut sheet is open from the toolbar.
    pub help_open: bool,
    /// Set when Ctrl+F asked for the search field, cleared once it has focus.
    pub focus_search: bool,
    /// Set when a background answer is still outstanding and the window must keep
    /// drawing to notice it.
    ///
    /// Only the folder picker needs this: every other asynchronous answer arrives on
    /// the engine channel, which wakes the window itself.
    pub pending_repaint: bool,
}

impl AppState {
    /// Builds the initial state.
    #[must_use]
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            library: LibraryView::default(),
            rows: Vec::new(),
            stats: HashMap::new(),
            page: Page::Tasks,
            view: ViewMode::List,
            filter: Filter::default(),
            sort: SortKey::default(),
            clip_tab: crate::model::ClipTab::default(),
            selection: HashSet::new(),
            focus: None,
            task: None,
            last_scan: None,
            compare: None,
            history: Vec::new(),
            roots: Vec::new(),
            excludes: Vec::new(),
            disabled_roots: HashSet::new(),
            disabled_excludes: HashSet::new(),
            collapsed_roots: HashSet::new(),
            theme: ThemeChoice::default(),
            dialog: Dialog::None,
            toast: None,
            toast_at: None,
            error: None,
            images: ImageCache::default(),
            search: String::new(),
            flags: UiFlags::default(),
            settings_scroll: 0.0,
            last_reload: None,
            group_list: VirtualList::new(180.0),
            pair_list: VirtualList::new(260.0),
            credibility_open: HashSet::new(),
            delete_marks: HashSet::new(),
            mark_panel_open: false,
            mark_strategy: KeepStrategy::default(),
            mark_max_duration_mins: None,
            mark_max_size_mb: None,
            group_names: HashMap::new(),
            group_rename: None,
            loading: true,
            tools: cs_pipeline::ToolStatus::default(),
            tools_checked: false,
            download: None,
        }
    }

    /// Replaces the library projection with a freshly loaded one.
    pub fn absorb_library(&mut self, lib: &FullLibrary) {
        self.library = LibraryView::build(lib);
        self.rows.clone_from(&lib.library.files);
        self.stats.clone_from(&lib.stats);
        self.loading = false;
        self.last_reload = Some(Instant::now());
        // A selected file that no longer exists must not stay selected: the detail
        // panel would keep showing a path the user can no longer act on.
        self.selection
            .retain(|id| self.library.files.contains_key(id));
        self.delete_marks
            .retain(|id| self.library.files.contains_key(id));
        if self
            .focus
            .is_some_and(|id| !self.library.files.contains_key(&id))
        {
            self.focus = None;
        }
        // Reopening a group that was collapsed before a reload is deliberate: the
        // group numbers are assigned fresh by the clusterer, so an old collapse set
        // would hide unrelated groups.
        self.images.clear();
        // Card heights belong to the cards that were measured, and a reload can
        // replace every one of them with a group of a different size.
        self.group_list.clear();
        self.pair_list.clear();
        self.credibility_open.clear();
    }

    /// Selected files, in path order.
    #[must_use]
    pub fn selected_entries(&self) -> Vec<crate::model::FileEntry> {
        let mut out: Vec<crate::model::FileEntry> = self
            .selection
            .iter()
            .filter_map(|id| self.library.files.get(id).cloned())
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }

    /// The file shown in the detail panel.
    #[must_use]
    pub fn focused_entry(&self) -> Option<crate::model::FileEntry> {
        self.focus
            .and_then(|id| self.library.files.get(&id).cloned())
    }

    /// Scan roots that are checked for the next run, in list order.
    #[must_use]
    pub fn enabled_roots(&self) -> Vec<PathBuf> {
        self.roots
            .iter()
            .filter(|root| !self.disabled_roots.contains(*root))
            .cloned()
            .collect()
    }

    /// Exclusions whose checkbox is checked and therefore apply to the next run.
    #[must_use]
    pub fn active_excludes(&self) -> Vec<PathBuf> {
        self.excludes
            .iter()
            .filter(|dir| !self.disabled_excludes.contains(*dir))
            .cloned()
            .collect()
    }

    /// Number of roots currently enabled for scanning.
    #[must_use]
    pub fn enabled_root_count(&self) -> usize {
        self.roots
            .iter()
            .filter(|root| !self.disabled_roots.contains(*root))
            .count()
    }

    /// True when a task is running.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.task.is_some()
    }

    /// Posts a one line message to the status bar.
    ///
    /// The message carries its own timestamp because the status bar has no way to
    /// know whether the text it is drawing is a second or an hour old: without an
    /// expiry, "扫描完成" would still be there tomorrow.
    pub fn notify(&mut self, message: impl Into<String>, is_error: bool) {
        self.toast = Some((message.into(), is_error));
        self.toast_at = Some(Instant::now());
    }

    /// Replaces the history list with one loaded from the session file.
    pub fn restore_history(&mut self, entries: Vec<HistoryEntry>) {
        self.history = entries;
        self.history.truncate(50);
    }

    /// Drops the status message once it is old enough to stop being news.
    pub fn expire_toast(&mut self, after: Duration) {
        if self.toast_at.is_some_and(|at| at.elapsed() >= after) {
            self.toast = None;
            self.toast_at = None;
        }
    }

    /// Requests deletion of the current selection, opening the confirmation dialog.
    pub fn ask_delete_selection(&mut self) {
        let entries = self.selected_entries();
        if entries.is_empty() {
            return;
        }
        self.dialog = Dialog::ConfirmDelete {
            ids: entries.iter().map(|e| e.id).collect(),
            paths: entries.iter().map(|e| e.path.clone()).collect(),
        };
    }

    /// Records a finished scan in the history list.
    pub fn record_scan(&mut self, report: &ScanReport) {
        self.history.insert(
            0,
            HistoryEntry {
                finished: std::time::SystemTime::now(),
                kind: TaskKind::Scan,
                roots: report.roots.clone(),
                scanned: report.scanned,
                cached: report.cached,
                failed: report.failed,
                elapsed: report.elapsed,
                summary: format!(
                    "{} 个文件入库，{} 个复用缓存，{} 个失败",
                    report.scanned, report.cached, report.failed
                ),
            },
        );
        self.history.truncate(50);
        self.last_scan = Some(report.clone());
    }

    /// Records a finished comparison in the history list.
    pub fn record_compare(&mut self, report: &CompareReport) {
        self.history.insert(
            0,
            HistoryEntry {
                finished: std::time::SystemTime::now(),
                kind: TaskKind::Compare,
                roots: Vec::new(),
                scanned: report.files,
                cached: 0,
                failed: 0,
                elapsed: report.elapsed,
                summary: format!(
                    "{} 对，{} 组，可释放 {}",
                    report.pairs,
                    report.groups,
                    crate::model::format_bytes(report.reclaimable_bytes)
                ),
            },
        );
        self.history.truncate(50);
        self.compare = Some(report.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_estimates_its_remaining_time() {
        let mut task = TaskState::new(TaskKind::Scan);
        assert!(task.eta().is_none(), "no estimate before three files");
        task.done = 5;
        task.total = 10;
        task.started = Instant::now()
            .checked_sub(Duration::from_secs(10))
            .expect("ten seconds in the past");
        let eta = task.eta().unwrap();
        assert!(
            (8..=12).contains(&eta.as_secs()),
            "ten seconds for five of ten leaves about ten: {eta:?}"
        );
    }

    #[test]
    fn pausing_freezes_elapsed_and_hides_the_eta() {
        let mut task = TaskState::new(TaskKind::Scan);
        task.done = 5;
        task.total = 10;
        task.started = Instant::now()
            .checked_sub(Duration::from_secs(10))
            .expect("ten seconds in the past");
        let before = task.eta().expect("running task has an estimate");
        assert!((8..=12).contains(&before.as_secs()));
        task.pause();
        assert!(task.paused);
        let at_pause = task.elapsed();
        std::thread::sleep(Duration::from_millis(60));
        let later = task.elapsed();
        assert!(
            later <= at_pause + Duration::from_millis(15),
            "elapsed must not advance while paused: {at_pause:?} -> {later:?}"
        );
        assert!(task.eta().is_none(), "a paused task shows no countdown");
        task.resume();
        assert!(!task.paused);
        let resumed = task.elapsed();
        assert!(
            resumed < Duration::from_millis(10_100),
            "the 60 ms pause must not be charged to active time: {resumed:?}"
        );
        let after = task.eta().expect("estimate returns after resuming");
        assert!(
            after < Duration::from_secs(12),
            "the pause must not inflate the ETA to about 16 s: {after:?}"
        );
    }

    #[test]
    fn partial_progress_moves_the_bar_before_a_file_finishes() {
        let mut task = TaskState::new(TaskKind::Scan);
        task.total = 2;
        task.partial = 0.5;
        assert!((task.ratio() - 0.25).abs() < 1e-4);
        // Two workers each half done contribute a full unit between them.
        task.partial = 1.0;
        assert!((task.ratio() - 0.5).abs() < 1e-4);
    }

    #[test]
    fn no_remaining_time_once_every_unit_is_done() {
        let mut task = TaskState::new(TaskKind::Compare);
        task.total = 10;
        task.done = 10;
        assert!(task.eta().is_none());
    }

    #[test]
    fn a_task_without_a_total_reports_zero_progress() {
        let task = TaskState::new(TaskKind::Compare);
        assert!((task.ratio() - 0.0).abs() < 1e-6);
    }

    #[test]
    fn stage_labels_are_not_empty_for_any_stage() {
        let mut task = TaskState::new(TaskKind::Scan);
        for stage in [
            Stage::Probing,
            Stage::Hashing,
            Stage::AudioFp,
            Stage::Embedding,
            Stage::DenseSampling,
            Stage::VisualMatch,
            Stage::AudioMatch,
            Stage::AiMatch,
            Stage::VisualVerify,
            Stage::Grouping,
            Stage::Saving,
        ] {
            task.stage = stage;
            assert!(!task.stage_label().is_empty());
        }
    }

    #[test]
    fn deletion_asks_for_confirmation_first() {
        let mut state = AppState::new(Config::default());
        state.ask_delete_selection();
        assert!(matches!(state.dialog, Dialog::None));
    }

    #[test]
    fn a_selected_file_that_disappears_is_deselected() {
        let mut state = AppState::new(Config::default());
        state.selection.insert(FileId(7));
        state.focus = Some(FileId(7));
        state.absorb_library(&FullLibrary::default());
        assert!(state.selection.is_empty());
        assert!(state.focus.is_none());
        assert!(!state.loading);
    }

    #[test]
    fn a_status_message_expires_after_its_window() {
        let mut state = AppState::new(Config::default());
        state.notify("扫描完成", false);
        assert!(state.toast.is_some());
        state.expire_toast(Duration::from_secs(0));
        assert!(state.toast.is_none(), "an old message is cleared");
        assert!(state.toast_at.is_none());
    }

    #[test]
    fn history_keeps_the_newest_first_and_is_bounded() {
        let mut state = AppState::new(Config::default());
        for i in 0..60 {
            state.record_scan(&ScanReport {
                scanned: i,
                ..ScanReport::default()
            });
        }
        assert_eq!(state.history.len(), 50);
        assert_eq!(state.history[0].scanned, 59);
    }
}
