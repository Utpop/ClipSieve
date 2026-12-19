//! The pages the central area can show.
//!
//! Each page is a function taking the state, the palette and the command sink. Pages
//! read the projection and write commands; they never call the pipeline directly, so
//! a page can be exercised without a database behind it.

use std::path::PathBuf;

use cs_core::{MemberRole, RelationKind};
use cs_pipeline::ComponentKind;
use egui::{vec2, Align, Color32, Layout, RichText, Stroke, Ui};

use crate::app::{AppAction, UiContext};
use crate::components::{
    self, badge, caption, caption_width, card, degree_bar, dual_timeline, empty_state, file_row,
    file_tile, kind_color, kind_label, page_header, page_header_with, progress_bar, role_color,
    section_title, tile_grid,
};
use crate::icons::{self, Icon};
use crate::model::{
    format_bytes, format_clock, format_percent, plan_batch_marks, shorten_path, ClipTab, GroupView,
    KeepStrategy, Page, PairView, SortKey, ViewMode,
};
use crate::state::{AppState, GroupRename, TaskKind};
use crate::theme::{self, Palette, RADIUS};

/// Draws the current page.
pub fn show(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    match state.page {
        Page::Tasks => tasks(ui, ctx, state, palette),
        Page::Duplicates | Page::Similar => groups(ui, ctx, state, palette),
        Page::Clips => clips(ui, ctx, state, palette),
        Page::History => history(ui, ctx, state, palette),
        Page::Settings => settings(ui, ctx, state, palette),
    }
}

/// Width reserved for the action button column on scan-directory rows.
const DIRECTORY_ACTION_WIDTH: f32 = 140.0;
/// Height of one scan-directory row.
const DIRECTORY_ROW_HEIGHT: f32 = 44.0;
/// Vertical breathing room between adjacent directory rows. Without this the 42px
/// action buttons sit only 2px apart and read as one dense block.
const DIRECTORY_ROW_GAP: f32 = 10.0;

/// What the user did on one directory-tree row.
#[derive(Default)]
struct DirectoryRowResult {
    /// The checkbox was clicked (enable/disable the directory).
    checkbox_clicked: bool,
    /// The branch chevron was clicked (expand/collapse nested exclusions).
    branch_clicked: bool,
    /// The trailing filled action button was clicked.
    action_clicked: bool,
}

/// One row of the directory tree: branch guide, real checkbox, folder glyph, path and
/// a right-aligned action. Checked roots take part in the next scan; checked
/// exclusions are applied. Hovering the path area paints the pale-blue row highlight
/// from the reference; root removal stays reachable on row hover.
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
fn directory_row(
    ui: &mut Ui,
    palette: &Palette,
    path: &str,
    checked: bool,
    has_children: bool,
    expanded: bool,
    hover_only_action: bool,
    action_label: &str,
    action_icon: Icon,
    action_tint: egui::Color32,
    action_hover: &str,
) -> DirectoryRowResult {
    let spacing = ui.spacing().item_spacing.x;
    let row_width = ui.available_width();
    let action_width = DIRECTORY_ACTION_WIDTH.min((row_width * 0.45).max(110.0));
    let path_width = (row_width - action_width - spacing).max(100.0);
    let row_top_left = ui.cursor().min;
    let path_rect = egui::Rect::from_min_size(row_top_left, vec2(path_width, DIRECTORY_ROW_HEIGHT));
    let full_rect = egui::Rect::from_min_size(row_top_left, vec2(row_width, DIRECTORY_ROW_HEIGHT));
    let pointer = ui.input(|input| input.pointer.hover_pos());
    let path_hover = pointer.is_some_and(|pos| path_rect.contains(pos));
    let action_visible = !hover_only_action || pointer.is_some_and(|pos| full_rect.contains(pos));
    if path_hover {
        // Selected-row wash stops before the action column, exactly as in the mockup.
        ui.painter()
            .rect_filled(path_rect, egui::CornerRadius::same(10), palette.selected);
    }
    let mut result = DirectoryRowResult::default();
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(path_width, DIRECTORY_ROW_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(path_width);
                ui.set_max_width(path_width);
                ui.spacing_mut().item_spacing.x = 11.0;

                // Branch control: a real expand/collapse button for roots with nested
                // exclusions, and a faint dash tree guide for leaf rows.
                let branch_sense = if has_children {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                };
                let (branch_rect, branch_response) =
                    ui.allocate_exact_size(vec2(22.0, DIRECTORY_ROW_HEIGHT), branch_sense);
                if has_children {
                    if branch_response.hovered() {
                        ui.painter().rect_filled(
                            branch_rect,
                            egui::CornerRadius::same(6),
                            palette.hover,
                        );
                    }
                    let glyph = if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    };
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_center_size(branch_rect.center(), vec2(16.0, 16.0)),
                        glyph,
                        palette.text_weak,
                    );
                    if branch_response.clicked() {
                        result.branch_clicked = true;
                    }
                } else {
                    let y = branch_rect.center().y;
                    ui.painter().line_segment(
                        [
                            egui::pos2(branch_rect.center().x - 5.0, y),
                            egui::pos2(branch_rect.center().x + 5.0, y),
                        ],
                        Stroke::new(1.8, palette.text_weak),
                    );
                }

                // Custom rounded-square checkbox from the reference design.
                let (checkbox_slot, checkbox_response) =
                    ui.allocate_exact_size(vec2(24.0, DIRECTORY_ROW_HEIGHT), egui::Sense::click());
                if checkbox_response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let box_rect =
                    egui::Rect::from_center_size(checkbox_slot.center(), vec2(21.0, 21.0));
                let radius = egui::CornerRadius::same(5);
                if checked {
                    ui.painter().rect_filled(box_rect, radius, palette.accent);
                    let tick = Stroke::new(2.2, Color32::WHITE);
                    ui.painter().line_segment(
                        [
                            egui::pos2(box_rect.left() + 4.6, box_rect.center().y + 0.2),
                            egui::pos2(box_rect.center().x - 0.6, box_rect.bottom() - 5.0),
                        ],
                        tick,
                    );
                    ui.painter().line_segment(
                        [
                            egui::pos2(box_rect.center().x - 0.6, box_rect.bottom() - 5.0),
                            egui::pos2(box_rect.right() - 4.0, box_rect.top() + 4.8),
                        ],
                        tick,
                    );
                } else {
                    let fill = if palette.dark {
                        palette.surface_raised
                    } else {
                        Color32::WHITE
                    };
                    ui.painter().rect_filled(box_rect, radius, fill);
                    let border = if checkbox_response.hovered() {
                        palette.accent
                    } else if palette.dark {
                        palette.border
                    } else {
                        Color32::from_rgb(0xC8, 0xD2, 0xE1)
                    };
                    ui.painter().rect_stroke(
                        box_rect,
                        radius,
                        Stroke::new(1.5, border),
                        egui::StrokeKind::Inside,
                    );
                }
                if checkbox_response.clicked() {
                    result.checkbox_clicked = true;
                }

                icons::show(ui, 20.0, Icon::Folder, palette.text_weak);
                ui.add(
                    egui::Label::new(
                        RichText::new(path)
                            .text_style(egui::TextStyle::Body)
                            .color(palette.text),
                    )
                    .truncate(),
                )
                .on_hover_text(path);
            },
        );
        if action_visible {
            ui.allocate_ui_with_layout(
                vec2(action_width, DIRECTORY_ROW_HEIGHT),
                Layout::right_to_left(Align::Center),
                |ui| {
                    let clicked = if hover_only_action {
                        icons::labeled_button(
                            ui,
                            action_icon,
                            action_label,
                            action_tint,
                            true,
                            true,
                        )
                        .on_hover_text(action_hover)
                        .clicked()
                    } else {
                        icons::soft_button(ui, action_icon, action_label, true)
                            .on_hover_text(action_hover)
                            .clicked()
                    };
                    if clicked {
                        result.action_clicked = true;
                    }
                },
            );
        }
    });
    result
}

/// Lower-cased Windows-style form used only to decide whether an excluded folder is
/// displayed beneath a scan root. Trailing separators are ignored except on a drive root.
fn normalized_directory(path: &std::path::Path) -> String {
    let mut text = path
        .display()
        .to_string()
        .replace('/', "\\")
        .to_ascii_lowercase();
    while text.len() > 3 && text.ends_with('\\') {
        text.pop();
    }
    text
}

/// True when an excluded folder is the root itself or lives anywhere beneath it.
fn exclude_belongs_to_root(exclude: &std::path::Path, root: &std::path::Path) -> bool {
    let child = normalized_directory(exclude);
    let parent = normalized_directory(root);
    child == parent || child.starts_with(&format!("{parent}\\"))
}

/// Card heading with a leading accent glyph, matching the rounded white cards.
fn accent_heading(ui: &mut Ui, palette: &Palette, icon: Icon, title: &str) {
    ui.horizontal(|ui| {
        icons::show(ui, 23.0, icon, palette.accent);
        ui.add_space(4.0);
        section_title(ui, palette, title);
    });
}

/// The scan task page: roots, progress and counters.
///
/// The whole page scrolls vertically: many directory rows, a live task and the two
/// last-run cards can easily be taller than the window.
fn tasks(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    egui::ScrollArea::vertical()
        .id_salt("tasks-scroll")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            tasks_content(ui, ctx, state, palette);
        });
}

/// Body of the task page; laid out inside the page's vertical scroll area.
fn tasks_content(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    page_header(
        ui,
        palette,
        "扫描任务",
        "选择要扫描的目录，开始查找重复或相似的视频",
    );

    card(ui, palette, |ui| {
        let can_scan = state.enabled_root_count() > 0 && !state.is_busy();
        ui.horizontal(|ui| {
            icons::show(ui, 24.0, Icon::FolderSolid, palette.accent);
            ui.add_space(4.0);
            section_title(ui, palette, "扫描目录");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // The primary action stays visually primary even while a run is in
                // progress; clicking it reports "已有任务在运行" instead of doing nothing.
                if icons::labeled_button(
                    ui,
                    Icon::Play,
                    "开始扫描",
                    palette.accent,
                    true,
                    !state.roots.is_empty(),
                )
                .clicked()
                {
                    ctx.action = AppAction::StartScan;
                }
            });
        });
        ui.add_space(8.0);
        // Hairline divider under the card title ends before the action column.
        let divider_width = (ui.available_width() - DIRECTORY_ACTION_WIDTH - 10.0).max(40.0);
        let (divider_rect, _) =
            ui.allocate_exact_size(vec2(divider_width, 1.0), egui::Sense::hover());
        ui.painter().rect_filled(divider_rect, 0, palette.border);
        ui.add_space(8.0);
        // Keep a clear vertical gap between rows so the right-hand buttons do not
        // read as one dense stack.
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = DIRECTORY_ROW_GAP;
            if state.roots.is_empty() {
                caption(
                    ui,
                    palette,
                    "尚未添加目录。点「添加目录」，或直接把文件夹拖进窗口。",
                );
            } else {
                let roots = state.roots.clone();
                let excludes = state.excludes.clone();
                let mut child_shown = vec![false; excludes.len()];
                let mut toggle_root: Option<PathBuf> = None;
                let mut toggle_collapse: Option<PathBuf> = None;
                let mut toggle_exclude: Option<PathBuf> = None;
                let mut remove_root: Option<usize> = None;
                let mut remove_exclude: Option<usize> = None;

                for (index, root) in roots.iter().enumerate() {
                    let enabled = !state.disabled_roots.contains(root);
                    let children: Vec<usize> = excludes
                        .iter()
                        .enumerate()
                        .filter(|(_, dir)| exclude_belongs_to_root(dir, root))
                        .map(|(idx, _)| idx)
                        .collect();
                    for idx in &children {
                        child_shown[*idx] = true;
                    }
                    let has_children = !children.is_empty();
                    let expanded = !state.collapsed_roots.contains(root);
                    let path = root.display().to_string();
                    let row = directory_row(
                        ui,
                        palette,
                        &path,
                        enabled,
                        has_children,
                        expanded,
                        true,
                        "移除",
                        Icon::Trash,
                        theme::DANGER,
                        "从扫描目录中移除（不会删除磁盘文件）",
                    );
                    if row.checkbox_clicked {
                        toggle_root = Some(root.clone());
                    }
                    if row.branch_clicked {
                        toggle_collapse = Some(root.clone());
                    }
                    if row.action_clicked {
                        remove_root = Some(index);
                    }
                    if expanded {
                        for child_index in children {
                            let dir = &excludes[child_index];
                            let active = !state.disabled_excludes.contains(dir);
                            let child_path = dir.display().to_string();
                            let child_row = directory_row(
                                ui,
                                palette,
                                &child_path,
                                active,
                                false,
                                false,
                                false,
                                "取消排除",
                                Icon::Close,
                                theme::WARN,
                                "取消排除，让该目录重新纳入扫描范围",
                            );
                            if child_row.checkbox_clicked {
                                toggle_exclude = Some(dir.clone());
                            }
                            if child_row.action_clicked {
                                remove_exclude = Some(child_index);
                            }
                        }
                    }
                }

                // Exclusions outside every scan root still belong to the tree as top-level
                // rows, so they remain visible, toggleable and removable.
                for (index, dir) in excludes.iter().enumerate() {
                    if child_shown[index] {
                        continue;
                    }
                    let active = !state.disabled_excludes.contains(dir);
                    let path = dir.display().to_string();
                    let row = directory_row(
                        ui,
                        palette,
                        &path,
                        active,
                        false,
                        false,
                        false,
                        "取消排除",
                        Icon::Close,
                        theme::WARN,
                        "取消排除，让该目录重新纳入扫描范围",
                    );
                    if row.checkbox_clicked {
                        toggle_exclude = Some(dir.clone());
                    }
                    if row.action_clicked {
                        remove_exclude = Some(index);
                    }
                }

                if let Some(root) = toggle_root {
                    if !state.disabled_roots.remove(&root) {
                        state.disabled_roots.insert(root);
                    }
                }
                if let Some(root) = toggle_collapse {
                    if !state.collapsed_roots.remove(&root) {
                        state.collapsed_roots.insert(root);
                    }
                }
                if let Some(dir) = toggle_exclude {
                    if !state.disabled_excludes.remove(&dir) {
                        state.disabled_excludes.insert(dir);
                    }
                    if state
                        .task
                        .as_ref()
                        .is_some_and(|task| task.kind == crate::state::TaskKind::Scan)
                    {
                        // A running scan already holds its exclusion snapshot.
                        // Stop it so the new exclusion takes effect on the next start.
                        ctx.action = AppAction::Stop;
                    } else {
                        ctx.action = AppAction::SaveSession;
                    }
                }
                if let Some(index) = remove_root {
                    if index < state.roots.len() {
                        let removed = state.roots.remove(index);
                        state.disabled_roots.remove(&removed);
                        state.collapsed_roots.remove(&removed);
                        ctx.action = AppAction::SaveSession;
                    }
                }
                if let Some(index) = remove_exclude {
                    if index < state.excludes.len() {
                        let removed = state.excludes.remove(index);
                        state.disabled_excludes.remove(&removed);
                        if state
                            .task
                            .as_ref()
                            .is_some_and(|task| task.kind == crate::state::TaskKind::Scan)
                        {
                            ctx.action = AppAction::Stop;
                        } else {
                            ctx.action = AppAction::SaveSession;
                        }
                    }
                }
            }
        });
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            if icons::labeled_button(
                ui,
                Icon::FolderPlus,
                "添加目录",
                palette.accent,
                false,
                true,
            )
            .clicked()
            {
                ctx.action = AppAction::PickFolders;
            }
            if icons::labeled_button(
                ui,
                Icon::FolderPlus,
                "添加排除目录",
                palette.text_weak,
                false,
                !state.roots.is_empty() && !state.is_busy(),
            )
            .on_hover_text("选中的目录及其子目录不会进入扫描；嵌套在扫描目录下的排除项显示为子行")
            .clicked()
            {
                ctx.action = AppAction::PickExcludes;
            }
            if icons::labeled_button(ui, Icon::Play, "开始扫描", palette.accent, false, can_scan)
                .clicked()
            {
                ctx.action = AppAction::StartScan;
            }
            if icons::labeled_button(
                ui,
                Icon::Copy,
                "开始比对",
                palette.accent,
                false,
                !state.is_busy(),
            )
            .clicked()
            {
                ctx.action = AppAction::StartCompare;
            }
            let ai_ready = state
                .cfg
                .ai
                .model_path
                .as_ref()
                .is_some_and(|p| p.is_file())
                && state
                    .cfg
                    .ai
                    .runtime_path
                    .as_ref()
                    .is_some_and(|p| p.is_file());
            if icons::toggle_button(ui, state.cfg.ai.enabled, "启用 AI 扫描", ai_ready)
                .on_hover_text(if ai_ready {
                    "扫描时计算关键帧嵌入；关闭后只做音频与画面指纹，重新开启时只补齐缺失的 AI 数据"
                } else {
                    "需要先在设置页下载 ONNX Runtime 和 DINOv2 模型"
                })
                .clicked()
            {
                state.cfg.ai.enabled = !state.cfg.ai.enabled;
            }
        });
    });

    ui.add_space(14.0);

    match &state.task {
        Some(task) => {
            card(ui, palette, |ui| {
                ui.horizontal(|ui| {
                    let title = if task.paused {
                        format!("{} 已暂停", task.kind.label())
                    } else {
                        format!("{}进行中", task.kind.label())
                    };
                    accent_heading(ui, palette, Icon::Pulse, &title);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::labeled_button(
                            ui,
                            Icon::Stop,
                            "停止",
                            palette.text_weak,
                            false,
                            !task.stopping,
                        )
                        .clicked()
                        {
                            ctx.action = AppAction::Stop;
                        }
                        if task.paused {
                            if icons::labeled_button(
                                ui,
                                Icon::Play,
                                "继续",
                                theme::SUCCESS,
                                false,
                                true,
                            )
                            .clicked()
                            {
                                ctx.action = AppAction::Resume;
                            }
                        } else if icons::labeled_button(
                            ui,
                            Icon::Pause,
                            "暂停",
                            palette.accent,
                            false,
                            true,
                        )
                        .clicked()
                        {
                            ctx.action = AppAction::Pause;
                        }
                    });
                });
                ui.add_space(10.0);
                progress_bar(
                    ui,
                    task.ratio(),
                    palette,
                    if task.paused {
                        theme::WARN
                    } else {
                        palette.accent
                    },
                );
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(task.stage_label())
                            .text_style(egui::TextStyle::Body)
                            .color(palette.text)
                            .strong(),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{} / {} · {}",
                            task.done,
                            task.total.max(task.done),
                            format_percent(task.ratio())
                        ))
                        .text_style(egui::TextStyle::Body)
                        .color(palette.text_weak),
                    );
                    if task.paused {
                        ui.label(
                            RichText::new("已暂停 · 继续后重新估算")
                                .text_style(egui::TextStyle::Body)
                                .color(theme::WARN),
                        );
                    } else if let Some(eta) = task.eta() {
                        ui.label(
                            RichText::new(format!("剩余 {}", short_duration(eta)))
                                .text_style(egui::TextStyle::Body)
                                .color(palette.text_weak),
                        );
                    }
                });
                if let Some(path) = &task.current {
                    ui.add_space(2.0);
                    caption(ui, palette, &shorten_path(path, 100));
                }
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(10.0);
                let elapsed = short_duration(task.elapsed());
                let metrics: [(&str, String); 7] = match task.kind {
                    TaskKind::Scan => [
                        ("总计视频", task.total.to_string()),
                        ("已扫描", task.done.to_string()),
                        ("已发现", task.found.to_string()),
                        ("缓存复用", task.cached.to_string()),
                        ("线程", task.workers.to_string()),
                        ("失败", task.failures.to_string()),
                        ("耗时", elapsed),
                    ],
                    TaskKind::Compare => [
                        ("总计", task.total.to_string()),
                        ("已完成", task.done.to_string()),
                        ("已发现", task.found.to_string()),
                        ("缓存复用", task.cached.to_string()),
                        ("线程", task.workers.to_string()),
                        ("失败", task.failures.to_string()),
                        ("耗时", elapsed),
                    ],
                };
                metric_strip(ui, palette, &metrics);
            });
        }
        None => {
            card(ui, palette, |ui| {
                accent_heading(ui, palette, Icon::Scan, "等待开始扫描");
                ui.add_space(6.0);
                caption(
                    ui,
                    palette,
                    "没有正在运行的任务。添加目录后点击「开始扫描」。",
                );
            });
        }
    }

    if let Some(report) = &state.last_scan {
        ui.add_space(14.0);
        card(ui, palette, |ui| {
            accent_heading(ui, palette, Icon::Stats, "上次扫描");
            ui.add_space(10.0);
            metric_strip(
                ui,
                palette,
                &[
                    ("新增", report.scanned.to_string()),
                    ("复用", report.cached.to_string()),
                    ("失败", report.failed.to_string()),
                    ("目录", report.roots.len().to_string()),
                    ("耗时", short_duration(report.elapsed)),
                ],
            );
        });
    }

    if let Some(report) = &state.compare {
        ui.add_space(14.0);
        card(ui, palette, |ui| {
            accent_heading(ui, palette, Icon::Stats, "上次比对");
            ui.add_space(10.0);
            metric_strip(
                ui,
                palette,
                &[
                    ("文件", report.files.to_string()),
                    ("配对", report.pairs.to_string()),
                    ("分组", report.groups.to_string()),
                    ("可释放", format_bytes(report.reclaimable_bytes)),
                    ("耗时", short_duration(report.elapsed)),
                ],
            );
        });
    }
}

/// Stable capacity template for a metric column, used only to reserve width.
/// The real value is drawn left-aligned in this slot; changing digits never move
/// separators or the following columns.
fn metric_width_template(label: &str) -> &'static str {
    match label {
        "总计视频" | "已扫描" | "已发现" | "总计" | "已完成" | "缓存复用" => {
            "0000000"
        }
        "新增" | "复用" | "文件" | "配对" | "分组" => "000000",
        "失败" => "0000",
        "目录" => "00000",
        "线程" => "00",
        "可释放" => "000.00 GiB",
        "耗时" => "00h00m00s",
        _ => "000000",
    }
}

/// Row of large numbers separated by faint vertical rules, as on the task overview.
///
/// Columns are painted directly at fixed offsets inside slots reserved from stable
/// capacity templates (using the widest digit for the font). The current value is
/// drawn left-aligned inside its slot, so 0 -> 68000 -> 200000 changes only the
/// glyphs, never the column width, separators, or any following number. Whole
/// metric blocks wrap to the next row when the strip is narrower than their sum.
fn metric_strip(ui: &mut Ui, palette: &Palette, items: &[(&str, String)]) {
    let value_font = theme::bold_font(22.0);
    let label_font = egui::FontId::new(12.0, egui::FontFamily::Proportional);
    // Proportional fonts need not give every digit the same advance. Fill each
    // capacity template with the widest digit so any real number using that many
    // digits fits its reserved slot.
    let widest_digit = ('0'..='9')
        .max_by(|a, b| {
            let wa = ui
                .painter()
                .layout_no_wrap(a.to_string(), value_font.clone(), palette.text)
                .size()
                .x;
            let wb = ui
                .painter()
                .layout_no_wrap(b.to_string(), value_font.clone(), palette.text)
                .size()
                .x;
            wa.partial_cmp(&wb).unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or('0');
    let widths: Vec<f32> = items
        .iter()
        .map(|(label, _value)| {
            let reserved = metric_width_template(label);
            let widest_reserved: String = reserved
                .chars()
                .map(|ch| {
                    if ch.is_ascii_digit() {
                        widest_digit
                    } else {
                        ch
                    }
                })
                .collect();
            let value_width = ui
                .painter()
                .layout_no_wrap(widest_reserved, value_font.clone(), palette.text)
                .size()
                .x;
            let label_width = ui
                .painter()
                .layout_no_wrap((*label).to_owned(), label_font.clone(), palette.text_weak)
                .size()
                .x;
            value_width.max(label_width).max(32.0).ceil() + 2.0
        })
        .collect();
    const GAP: f32 = 12.0;
    const SEPARATOR_WIDTH: f32 = 1.0;
    let available = ui.available_width().max(1.0);
    let mut start = 0usize;
    while start < items.len() {
        let mut end = start;
        let mut used = 0.0_f32;
        while end < items.len() {
            let extra = if end == start {
                widths[end]
            } else {
                GAP * 2.0 + SEPARATOR_WIDTH + widths[end]
            };
            if end > start && used + extra > available + 0.5 {
                break;
            }
            used += extra;
            end += 1;
        }
        if end == start {
            end = start + 1;
            used = widths[start];
        }
        let (row_rect, _) = ui.allocate_exact_size(vec2(used, 48.0), egui::Sense::hover());
        let mut x = row_rect.left();
        for index in start..end {
            let (label, value) = &items[index];
            let value_galley =
                ui.painter()
                    .layout_no_wrap(value.clone(), value_font.clone(), palette.text);
            let label_galley = ui.painter().layout_no_wrap(
                (*label).to_owned(),
                label_font.clone(),
                palette.text_weak,
            );
            let slot =
                egui::Rect::from_min_size(egui::pos2(x, row_rect.top()), vec2(widths[index], 48.0));
            let painter = ui.painter().with_clip_rect(slot);
            let value_height = value_galley.size().y;
            painter.galley(egui::pos2(x, row_rect.top()), value_galley, palette.text);
            painter.galley(
                egui::pos2(x, row_rect.top() + value_height + 1.0),
                label_galley,
                palette.text_weak,
            );
            x += widths[index];
            if index + 1 < end {
                x += GAP;
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(x, row_rect.top() + 6.0),
                        vec2(SEPARATOR_WIDTH, 36.0),
                    ),
                    0,
                    palette.border,
                );
                x += SEPARATOR_WIDTH + GAP;
            }
        }
        start = end;
        if start < items.len() {
            ui.add_space(6.0);
        }
    }
}

fn short_duration(d: std::time::Duration) -> String {
    crate::model::format_duration(d)
}

/// Batch deletion controls on the duplicate page: automatic rule marking,
/// pending-mark count/size, clear action and the single delete button.
fn bulk_actions(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    let count = state.delete_marks.len();
    let marked_bytes: u64 = state
        .delete_marks
        .iter()
        .filter_map(|id| state.library.files.get(id))
        .map(|entry| entry.size)
        .fold(0u64, u64::saturating_add);
    ui.horizontal_wrapped(|ui| {
        let panel_label = if state.mark_panel_open {
            "收起批量标记规则"
        } else {
            "按规则批量标记"
        };
        if icons::labeled_button(ui, Icon::Filter, panel_label, palette.accent, false, true)
            .on_hover_text("按综合质量、时长、分辨率或体积，每组保留一个并自动勾选其余完整副本")
            .clicked()
        {
            state.mark_panel_open = !state.mark_panel_open;
        }
        if count > 0 {
            if icons::danger_button(ui, Icon::Trash, &format!("删除所选（{count}）"), true)
                .on_hover_text("先核对已勾选的文件，确认后统一移到回收站")
                .clicked()
            {
                let mut ids: Vec<cs_core::FileId> = state.delete_marks.iter().copied().collect();
                ids.sort_by(|a, b| {
                    let pa = state.library.files.get(a).map(|e| e.path.clone());
                    let pb = state.library.files.get(b).map(|e| e.path.clone());
                    pa.cmp(&pb)
                });
                ctx.action = AppAction::AskDelete(ids);
            }
            if icons::labeled_button(ui, Icon::Close, "清空标记", palette.text_weak, false, true)
                .clicked()
            {
                state.delete_marks.clear();
            }
            caption(
                ui,
                palette,
                &format!(
                    "已标记 {count} 个文件，合计 {}；确认后移到回收站",
                    format_bytes(marked_bytes)
                ),
            );
        } else {
            caption(
                ui,
                palette,
                "先在视频左侧勾选要删除的文件，或用「按规则批量标记」自动勾选",
            );
        }
    });
    if state.mark_panel_open {
        ui.add_space(6.0);
        card(ui, palette, |ui| {
            section_title(ui, palette, "按规则批量标记要删除的副本");
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                caption(ui, palette, "每组保留一个，保留依据：");
                egui::ComboBox::from_id_salt("mark-strategy")
                    .selected_text(state.mark_strategy.label())
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        for strategy in KeepStrategy::ALL {
                            ui.selectable_value(
                                &mut state.mark_strategy,
                                strategy,
                                strategy.label(),
                            );
                        }
                    });
            });
            ui.add_space(2.0);
            caption(ui, palette, state.mark_strategy.description());
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let mut duration_on = state.mark_max_duration_mins.is_some();
                if ui.checkbox(&mut duration_on, "只标记时长不超过").changed() {
                    state.mark_max_duration_mins = if duration_on { Some(10) } else { None };
                }
                if let Some(minutes) = state.mark_max_duration_mins.as_mut() {
                    ui.add(
                        egui::DragValue::new(minutes)
                            .range(1..=100_000)
                            .suffix(" 分钟"),
                    );
                }
                ui.add_space(10.0);
                let mut size_on = state.mark_max_size_mb.is_some();
                if ui.checkbox(&mut size_on, "只标记体积不超过").changed() {
                    state.mark_max_size_mb = if size_on { Some(500) } else { None };
                }
                if let Some(mb) = state.mark_max_size_mb.as_mut() {
                    ui.add(egui::DragValue::new(mb).range(1..=10_000_000).suffix(" MB"));
                }
            });
            let plan = {
                let groups = state
                    .library
                    .groups_for(Page::Duplicates, &state.filter, state.sort);
                plan_batch_marks(
                    &groups,
                    state.mark_strategy,
                    state
                        .mark_max_duration_mins
                        .map(|minutes| u64::from(minutes) * 60_000),
                    state
                        .mark_max_size_mb
                        .map(|mb| mb.saturating_mul(1024 * 1024)),
                )
            };
            ui.add_space(4.0);
            let mut preview = format!(
                "按当前规则：将在 {} 组中标记 {} 个文件，预计释放 {}",
                plan.groups_touched,
                plan.marks.len(),
                format_bytes(plan.release_bytes)
            );
            if plan.skipped_by_limit > 0 {
                preview.push_str(&format!(
                    "；另有 {} 个超出时长/体积限制，不会自动标记",
                    plan.skipped_by_limit
                ));
            }
            preview.push_str("。只处理整段重复的完整视频，片段成员不会自动标记；会替换当前已勾选的标记，之后仍可逐个增删。");
            caption(ui, palette, &preview);
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if icons::labeled_button(
                    ui,
                    Icon::Check,
                    &format!("按此规则标记（{}）", plan.marks.len()),
                    palette.accent,
                    false,
                    !plan.marks.is_empty(),
                )
                .clicked()
                {
                    state.delete_marks.clear();
                    state.delete_marks.extend(plan.marks.iter().copied());
                    state.mark_panel_open = false;
                }
                if icons::labeled_button(ui, Icon::Close, "取消", palette.text_weak, false, true)
                    .clicked()
                {
                    state.mark_panel_open = false;
                }
            });
        });
    }
}

/// Duplicate and similar pages: groups with expandable members.
fn groups(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    let subtitle = match state.page {
        Page::Duplicates => format!(
            "{} 组整段重复 · 可信度越高，是重复副本的把握越大",
            state.library.count_for(state.page)
        ),
        _ => format!(
            "{} 组相似视频 · 仅供人工审查，不能当作副本删除",
            state.library.count_for(state.page)
        ),
    };
    page_header(ui, palette, state.page.label(), &subtitle);
    // The search field, the view switch and the sort menu belong on every page that
    // lists files. Drawing them here rather than only in the toolbar is what makes a
    // library page usable without hunting for the global search box.
    library_toolbar(ui, ctx, state, palette);
    ui.add_space(6.0);
    if state.page == Page::Duplicates {
        bulk_actions(ui, ctx, state, palette);
        ui.add_space(8.0);
    }

    let list = state
        .library
        .groups_for(state.page, &state.filter, state.sort);
    if list.is_empty() {
        let (icon, title, hint) = if state.library.is_empty() {
            (
                Icon::Layers,
                "库是空的",
                "先在「扫描任务」里添加目录并扫描，再运行「比对」。",
            )
        } else if !state.filter.is_empty() {
            (
                Icon::Filter,
                "没有符合筛选的分组",
                "清除筛选条件后重新查看。",
            )
        } else if state.page == Page::Duplicates {
            (
                Icon::Layers,
                "没有整段重复",
                "已扫描的文件中没有重编码、镜像或裁剪的副本。",
            )
        } else {
            (
                Icon::Copy,
                "没有需要审查的相似视频",
                "这里只列出有实际音画内容对得上、但未达到重复或片段标准的视频；题材或时长相近不会列入。",
            )
        };
        empty_state(ui, palette, icon, title, hint);
        return;
    }

    // Only the visible cards are drawn. Every card asks the engine for thumbnails,
    // so drawing a whole library of groups would issue thousands of requests per
    // frame; the measured heights let the list place them without laying them out.
    let keys: Vec<u64> = list.iter().map(|g| u64::from(g.id)).collect();
    let mut pending: Option<AppAction> = None;
    let mut cards = std::mem::take(&mut state.group_list);
    cards.show(ui, "groups-list", &keys, 8.0, |card_ui, index| {
        let Some(group) = list.get(index) else {
            return;
        };
        group_card(card_ui, ctx, state, palette, group);
        if !matches!(ctx.action, AppAction::None) && pending.is_none() {
            pending = Some(std::mem::take(&mut ctx.action));
        }
    });
    state.group_list = cards;
    if let Some(action) = pending {
        ctx.action = action;
    }
}

/// Plain-language verdict for a duplicate group.
fn duplicate_review_message(kind: RelationKind, count: usize) -> String {
    match kind {
        RelationKind::Identical => {
            format!("证据显示这 {count} 个视频内容几乎完全一致，可信度很高，保留 1 个即可。")
        }
        RelationKind::Flipped => format!(
            "综合时长、画面和音频证据，这 {count} 个视频很可能是重复副本（含镜像），可只保留源文件。"
        ),
        RelationKind::Cropped => format!(
            "综合时长、画面和音频证据，这 {count} 个视频很可能是重复副本（含裁剪），可只保留源文件。"
        ),
        _ => format!(
            "综合时长、画面和音频证据，这 {count} 个视频很可能是重复副本，可只保留源文件。"
        ),
    }
}

/// Shows how each copy's credibility was obtained: every dimension, its measured
/// value, the converted strength, the original weight and the contribution.
fn credibility_process(ui: &mut Ui, palette: &Palette, group: &GroupView) {
    ui.add_space(6.0);
    ui.label(
        RichText::new("可信度是怎么算出来的")
            .font(egui::FontId::new(13.5, egui::FontFamily::Proportional))
            .color(palette.text)
            .strong(),
    );
    caption(
        ui,
        palette,
        "用大白话说：把能对上的证据按重要程度合在一起；没有的数据不算分，也不扣分。",
    );
    let mut shown = false;
    for member in &group.members {
        if member.role == MemberRole::Source {
            continue;
        }
        let Some(cred) = &member.credibility else {
            continue;
        };
        shown = true;
        ui.add_space(8.0);
        ui.label(
            RichText::new(format!(
                "{} · 可信度 {:.1}%",
                member.entry.name(),
                cred.score_pct
            ))
            .font(egui::FontId::new(13.5, egui::FontFamily::Proportional))
            .color(palette.text)
            .strong(),
        );
        for item in &cred.items {
            let weight = item.weight_pct.round();
            let sentence = match (item.label, item.strength_pct) {
                ("时长一致", Some(strength)) => format!(
                    "两个视频的时长一致度是 {strength:.1}%{}",
                    if strength >= 99.0 {
                        "，几乎一样长"
                    } else if strength >= 95.0 {
                        "，长度很接近"
                    } else {
                        "，长度有明显差别"
                    }
                ),
                ("时长一致", None) => "缺少时长数据，这项不计分。".to_owned(),
                ("双侧覆盖", Some(strength)) => format!(
                    "两边对上的内容取更少的一边，覆盖了全片的 {strength:.1}%{}",
                    if strength >= 95.0 {
                        "，基本整段都对上了"
                    } else {
                        "，还有一部分内容没对上"
                    }
                ),
                ("双侧覆盖", None) => {
                    "只做了画面抽样，没有整段时间对齐数据，这项不计分。".to_owned()
                }
                ("音频证据", Some(strength)) => {
                    let raw = (50.0 + strength * 0.5).clamp(0.0, 100.0);
                    format!(
                        "声音对得很准：扣掉随机相似后，声音证据强度是 {strength:.1}%（原始音频按位一致率约 {raw:.1}%）"
                    )
                }
                ("音频证据", None) => item.evidence.clone(),
                ("画面证据", Some(strength)) if strength >= 80.0 => format!(
                    "画面抽样一致度是 {strength:.1}%，抽样的画面基本都对得上"
                ),
                ("画面证据", Some(strength)) => format!(
                    "画面只有 {strength:.1}% 的抽样一致，低于 80% 的重复门槛，只能当弱参考，不算独立支持证据"
                ),
                ("画面证据", None) => item.evidence.clone(),
                ("AI 嵌入", Some(strength)) => format!(
                    "AI 对关键画面的理解相似度是 {strength:.1}%，可以作为一条独立证据"
                ),
                ("AI 嵌入", None) => item.evidence.clone(),
                _ => item.evidence.clone(),
            };
            let contribution = item
                .strength_pct
                .map(|_| format!("；在基础分里约占 {:.1} 分", item.contribution_pct))
                .unwrap_or_default();
            caption(
                ui,
                palette,
                &format!("• {sentence}。这项占重要程度 {weight:.0}%{contribution}。"),
            );
        }
        let raw_total = cred.base_pct + cred.bonus_pct;
        let mut summary = format!(
            "把有数据的项目按重要程度合并（这些项目原本占 {}% 的重要程度），基础得分是 {:.1} 分。",
            cred.active_weight_pct.round(),
            cred.base_pct
        );
        if cred.bonus_pct > 0.0 {
            summary.push_str(&format!(
                "因为 {} 种独立证据互相印证，额外加 {:.0} 分。",
                cred.support_channels, cred.bonus_pct
            ));
        } else {
            summary.push_str("目前只有一种独立证据支持，所以不额外加分。");
        }
        if cred.was_capped() {
            summary.push_str(&format!(
                "只有一种独立证据时可信度最高只算 {:.0}%；原本合计 {:.1} 分，封顶后是 {:.1}%。",
                cred.ceiling_pct, raw_total, cred.score_pct
            ));
        } else if raw_total > 100.0 {
            summary.push_str(&format!(
                "原本合计 {:.1} 分，超过 100 分按 100% 计，最后可信度是 {:.1}%。",
                raw_total, cred.score_pct
            ));
        } else {
            summary.push_str(&format!("最后得到可信度 {:.1}%。", cred.score_pct));
        }
        caption(ui, palette, &summary);
    }
    if !shown {
        caption(ui, palette, "缺少直接配对数据，暂时无法展示计算过程。");
    }
}

/// Applies a rename draft: trimmed, limited to 32 characters, empty or the default
/// name clears the custom override so the group falls back to 组N.
fn commit_group_rename(
    names: &mut std::collections::HashMap<String, String>,
    key: &str,
    default_name: &str,
    draft: &str,
) {
    let trimmed: String = draft.trim().chars().take(32).collect();
    if trimmed.is_empty() || trimmed == default_name {
        names.remove(key);
    } else {
        names.insert(key.to_owned(), trimmed);
    }
}

/// One group card: verdict and degree first, member files second.
fn group_card(
    ui: &mut Ui,
    ctx: &mut UiContext<'_>,
    state: &mut AppState,
    palette: &Palette,
    group: &GroupView,
) {
    let expanded = state
        .library
        .groups
        .get(&group.id)
        .is_none_or(|g| g.expanded);
    let view = state.view;
    let similar_group = group.is_similar();
    // Duplicate cards show the evidence-based credibility of being duplicates;
    // Similar cards keep the old similarity degree because they are review leads.
    let degree = if similar_group {
        group.degree()
    } else {
        group.credibility().unwrap_or_else(|| group.degree())
    };
    let (degree_label, degree_color) = if similar_group {
        ("相似程度", theme::WARN)
    } else {
        ("可信度", theme::SUCCESS)
    };
    let verdict = if similar_group {
        "只有部分内容对得上，请逐个人工审查，不要批量删除。".to_owned()
    } else {
        duplicate_review_message(group.display_kind, group.members.len())
    };
    let summary = if similar_group {
        format!("{} 个视频 · 内容相似，未判定为重复", group.members.len())
    } else {
        format!(
            "{} 个视频 · 可释放 {}",
            group.members.len(),
            format_bytes(group.reclaimable_bytes)
        )
    };
    let name_key = group.name_key();
    let default_name = group.default_name();
    let display_name = state
        .group_names
        .get(&name_key)
        .cloned()
        .unwrap_or_else(|| default_name.clone());
    let mut rename = state.group_rename.take();
    let mut names_changed = false;

    egui::Frame::new()
        .fill(palette.canvas)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(RADIUS))
        .inner_margin(egui::Margin::same(16))
        .shadow(theme::card_shadow(palette))
        .show(ui, |ui| {
            let header = ui.horizontal(|ui| {
                let icon = if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                if icons::button(ui, icon, 14.0, palette.text_weak).clicked() {
                    if let Some(g) = state.library.groups.get_mut(&group.id) {
                        g.expanded = !g.expanded;
                    }
                }
                badge(
                    ui,
                    kind_label(group.display_kind),
                    kind_color(group.display_kind, palette),
                    true,
                );
                ui.add_space(2.0);
                let editing_this = rename.as_ref().is_some_and(|edit| edit.key == name_key);
                if editing_this {
                    if let Some(edit) = rename.as_mut() {
                        let field_id = ui.make_persistent_id(("group-rename", name_key.as_str()));
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut edit.draft)
                                .id(field_id)
                                .desired_width(156.0)
                                .font(theme::bold_font(15.0))
                                .hint_text("输入组名")
                                .margin(egui::Margin::symmetric(8, 4)),
                        );
                        if edit.needs_focus {
                            response.request_focus();
                            edit.needs_focus = false;
                        }
                        let escaped = ui.input(|input| input.key_pressed(egui::Key::Escape));
                        if escaped {
                            rename = None;
                        } else if response.lost_focus()
                            || ui.input(|input| {
                                input.key_pressed(egui::Key::Enter) && response.has_focus()
                            })
                        {
                            if let Some(done) = rename.take() {
                                commit_group_rename(
                                    &mut state.group_names,
                                    &name_key,
                                    &default_name,
                                    &done.draft,
                                );
                                names_changed = true;
                            }
                        }
                    }
                } else {
                    let name_button = egui::Button::new(
                        RichText::new(&display_name)
                            .font(theme::bold_font(15.0))
                            .color(palette.text),
                    )
                    .frame(false);
                    if ui
                        .add(name_button)
                        .on_hover_text("点击组名重命名（回车保存，Esc 取消）")
                        .clicked()
                    {
                        rename = Some(GroupRename {
                            key: name_key.clone(),
                            draft: display_name.clone(),
                            needs_focus: true,
                        });
                    }
                    if icons::button(ui, Icon::Edit, 13.0, palette.text_weak)
                        .on_hover_text("重命名分组")
                        .clicked()
                    {
                        rename = Some(GroupRename {
                            key: name_key.clone(),
                            draft: display_name.clone(),
                            needs_focus: true,
                        });
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    caption(ui, palette, &summary);
                });
            });
            header.response.on_hover_text("点击箭头展开或折叠卡片详情");

            // A collapsed card keeps only its title row: chevron, relation badge and
            // count/reclaimable summary. The credibility/similarity block, verdict,
            // explanation toggle and members are all part of the expandable body.
            if !expanded {
                return;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(degree_label)
                        .font(egui::FontId::new(13.5, egui::FontFamily::Proportional))
                        .color(palette.text)
                        .strong(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !similar_group {
                        let open = state.credibility_open.contains(&group.id);
                        let tint = if open {
                            palette.accent
                        } else {
                            palette.text_weak
                        };
                        if icons::button(ui, Icon::Info, 18.0, tint)
                            .on_hover_text(if open {
                                "收起可信度计算过程"
                            } else {
                                "查看可信度计算过程"
                            })
                            .clicked()
                        {
                            if open {
                                state.credibility_open.remove(&group.id);
                            } else {
                                state.credibility_open.insert(group.id);
                            }
                        }
                        ui.add_space(1.0);
                    }
                    ui.label(
                        RichText::new(format_percent(degree))
                            .font(egui::FontId::new(20.0, egui::FontFamily::Proportional))
                            .color(degree_color)
                            .strong(),
                    );
                });
            });
            ui.add_space(2.0);
            degree_bar(ui, degree, palette, degree_color);
            ui.add_space(5.0);
            caption(ui, palette, &verdict);
            if !similar_group {
                if let Some((_, weakest)) = group.weakest_credibility() {
                    if weakest < 0.85 {
                        ui.label(
                            RichText::new(format!(
                                "有成员可信度仅 {:.1}%，低于 85%，建议单独核查。",
                                weakest * 100.0
                            ))
                            .text_style(icons::TextStyleName::Caption.font())
                            .color(theme::WARN),
                        );
                    }
                }
                if state.credibility_open.contains(&group.id) {
                    ui.add_space(6.0);
                    credibility_process(ui, palette, group);
                }
            }

            ui.add_space(8.0);
            if view == ViewMode::Thumbnails {
                let members = group.members.clone();
                let mut action: Option<AppAction> = None;
                tile_grid(ui, members, |ui, member| {
                    let score = if member.role == MemberRole::Source {
                        String::new()
                    } else if similar_group {
                        if member.score > 0.0 {
                            format!("相似 {}", format_percent(member.score))
                        } else {
                            String::new()
                        }
                    } else if let Some(cred) = &member.credibility {
                        format!("可信 {:.1}%", cred.score_pct)
                    } else if member.score > 0.0 {
                        format!("重复 {}", format_percent(member.score))
                    } else {
                        String::new()
                    };
                    let trailing_w = if score.is_empty() {
                        0.0
                    } else {
                        caption_width(ui, &score) + 4.0
                    };
                    let shown_role = if similar_group && member.role != MemberRole::Source {
                        None
                    } else {
                        Some(member.role)
                    };
                    let marked = if similar_group {
                        None
                    } else {
                        Some(state.delete_marks.contains(&member.entry.id))
                    };
                    let (response, mark_response) = file_tile(
                        ui,
                        palette,
                        &member.entry,
                        state.images.thumbnail(
                            ctx.engine,
                            &member.entry.path,
                            member.entry.duration_ms / 3,
                        ),
                        state.selection.contains(&member.entry.id),
                        marked,
                        shown_role,
                        trailing_w,
                        &|ui| {
                            if !score.is_empty() {
                                caption(ui, palette, &score);
                            }
                        },
                    );
                    if mark_response.is_some_and(|mark| mark.clicked()) {
                        action = Some(AppAction::ToggleDeleteMark(member.entry.id));
                    } else if response.double_clicked() {
                        action = Some(AppAction::Reveal(member.entry.path.clone()));
                    } else if response.clicked() {
                        action = Some(AppAction::Select(
                            member.entry.id,
                            ui.input(|i| i.modifiers),
                        ));
                    }
                });
                if let Some(a) = action {
                    ctx.action = a;
                }
            } else {
                for member in &group.members {
                    let selected = state.selection.contains(&member.entry.id);
                    let entry = member.entry.clone();
                    let role = member.role;
                    // One compact trailing label: the per-member degree against the
                    // source. Offsets, shared-length clocks and the group numeral were
                    // removed from this page because they repeated the headline or
                    // described a clip timeline that duplicate review does not use.
                    let trailing = if role == MemberRole::Source {
                        String::new()
                    } else if similar_group {
                        if member.score > 0.0 {
                            format!("相似程度 {}", format_percent(member.score))
                        } else {
                            String::new()
                        }
                    } else if let Some(cred) = &member.credibility {
                        format!("可信度 {:.1}%", cred.score_pct)
                    } else if member.score > 0.0 {
                        format!("重复程度 {}", format_percent(member.score))
                    } else {
                        String::new()
                    };
                    let trailing_w = if trailing.is_empty() {
                        0.0
                    } else {
                        caption_width(ui, &trailing) + 6.0
                    };
                    let shown_role = if similar_group && role != MemberRole::Source {
                        None
                    } else {
                        Some(role)
                    };
                    let marked = state.delete_marks.contains(&entry.id);
                    let row_response = ui
                        .horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            if !similar_group {
                                let mark = icons::mark_checkbox(ui, palette, marked).on_hover_text(
                                    if marked {
                                        "取消标记此视频"
                                    } else {
                                        "标记此视频为待删除"
                                    },
                                );
                                if mark.clicked() {
                                    ctx.action = AppAction::ToggleDeleteMark(entry.id);
                                }
                                ui.add_space(2.0);
                            }
                            let thumb = state.images.thumbnail(
                                ctx.engine,
                                &entry.path,
                                entry.duration_ms / 3,
                            );
                            let response = file_row(
                                ui,
                                palette,
                                &entry,
                                thumb,
                                selected,
                                shown_role,
                                trailing_w,
                                &|ui| {
                                    if !trailing.is_empty() {
                                        caption(ui, palette, &trailing);
                                    }
                                },
                            );
                            if response.double_clicked() {
                                ctx.action = AppAction::Reveal(entry.path.clone());
                            } else if response.clicked() {
                                ctx.action = AppAction::Select(entry.id, ui.input(|i| i.modifiers));
                            }
                            response.context_menu(|ui| {
                                if ui.button("在详情中查看").clicked() {
                                    ctx.action = AppAction::Focus(entry.id);
                                    ui.close();
                                }
                                if ui.button("在资源管理器中显示").clicked() {
                                    ctx.action = AppAction::Reveal(entry.path.clone());
                                    ui.close();
                                }
                                if similar_group {
                                    if ui.button("删除（移到回收站）").clicked() {
                                        ctx.action = AppAction::AskDelete(vec![entry.id]);
                                        ui.close();
                                    }
                                } else if ui
                                    .button(if marked {
                                        "取消标记待删除"
                                    } else {
                                        "标记为待删除"
                                    })
                                    .clicked()
                                {
                                    ctx.action = AppAction::ToggleDeleteMark(entry.id);
                                    ui.close();
                                }
                            });
                            response
                        })
                        .inner;
                    let _ = row_response;
                }
            }
        });
    state.group_rename = rename;
    if names_changed {
        ctx.action = AppAction::SaveSession;
    }
}

/// The sub-clip page: a pair list plus a two track comparison.
fn clips(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    let (contained, partial) = state.library.clip_counts();
    page_header(
        ui,
        palette,
        "重复片段",
        &format!(
            "共 {} 对 · 可放心删除 {contained} 对 · 需人工审查 {partial} 对",
            contained + partial
        ),
    );
    library_toolbar(ui, ctx, state, palette);
    ui.add_space(8.0);
    clip_tab_selector(ui, ctx, state, palette);
    ui.add_space(8.0);

    let tab = state.clip_tab;
    let pairs: Vec<PairView> = state
        .library
        .pairs_for(Page::Clips, &state.filter, state.sort)
        .into_iter()
        .filter(|p| match tab {
            ClipTab::Contained => p.is_fully_contained(),
            ClipTab::Partial => !p.is_fully_contained(),
        })
        .collect();
    if pairs.is_empty() {
        let (title, hint) = if state.library.is_empty() {
            ("库是空的", "先扫描目录并运行比对，再回到这里。")
        } else if state.library.count_for(Page::Clips) == 0 {
            (
                "没有片段包含",
                "片段包含需要音频或嵌入通道命中；确认设置里已启用对应选项。",
            )
        } else if state.filter.is_empty() {
            match tab {
                ClipTab::Contained => (
                    "没有可放心删除的片段",
                    "还没有找到被主视频完整包含的片段。切换上方「不完全包含」看看需人工审查的片段。",
                ),
                ClipTab::Partial => (
                    "没有需要人工审查的片段",
                    "所有找到的片段都完整包含在源文件里，可以放心删除。",
                ),
            }
        } else {
            ("没有符合筛选的片段", "清除筛选条件后重新查看。")
        };
        empty_state(ui, palette, Icon::Scissors, title, hint);
        return;
    }

    // The same treatment as the group list: a comparison card is the most expensive
    // widget on any page, so only the ones on screen are built. The key carries the
    // active category, so cards in one tab never inherit the measured heights of
    // cards in the other tab.
    let tab_key: u64 = match tab {
        ClipTab::Contained => 0,
        ClipTab::Partial => 1,
    };
    let keys: Vec<u64> = (0..pairs.len() as u64)
        .map(|index| (tab_key << 32) | index)
        .collect();
    let mut pending: Option<AppAction> = None;
    let mut cards = std::mem::take(&mut state.pair_list);
    cards.show(ui, "pairs-list", &keys, 8.0, |card_ui, index| {
        let Some(pair) = pairs.get(index) else {
            return;
        };
        pair_card(card_ui, ctx, state, palette, pair);
        if !matches!(ctx.action, AppAction::None) && pending.is_none() {
            pending = Some(std::mem::take(&mut ctx.action));
        }
    });
    state.pair_list = cards;
    if let Some(action) = pending {
        ctx.action = action;
    }
}

/// The two category tabs at the top of the clip page.
///
/// "Fully contained" means the source holds every frame of the clip for practical
/// purposes, so the clip is safe to delete. Everything else goes under "not fully
/// contained" and asks for a human look. Each tab states its own meaning, so the
/// distinction is visible before a single card is read.
fn clip_tab_selector(
    ui: &mut Ui,
    ctx: &mut UiContext<'_>,
    state: &mut AppState,
    palette: &Palette,
) {
    let (contained, partial) = state.library.clip_counts();
    let spacing = ui.spacing().item_spacing.x;
    let width = ((ui.available_width() - spacing) * 0.5).max(160.0);
    ui.horizontal(|ui| {
        for (tab, count, title, hint, accent) in [
            (
                ClipTab::Contained,
                contained,
                "完全包含",
                "主视频完整包含片段，可以放心删除",
                theme::SUCCESS,
            ),
            (
                ClipTab::Partial,
                partial,
                "不完全包含",
                "片段有部分内容对不上，需要人工审查",
                theme::WARN,
            ),
        ] {
            let selected = state.clip_tab == tab;
            let (rect, response) = ui.allocate_exact_size(vec2(width, 50.0), egui::Sense::click());
            if response.hovered() && !selected {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let fill = if selected {
                palette.selected
            } else if response.hovered() {
                palette.hover
            } else {
                palette.canvas
            };
            let border = if selected { accent } else { palette.border };
            let painter = ui.painter();
            painter.rect_filled(rect, egui::CornerRadius::same(RADIUS), fill);
            painter.rect_stroke(
                rect,
                egui::CornerRadius::same(RADIUS),
                Stroke::new(if selected { 1.5 } else { 1.0 }, border),
                egui::StrokeKind::Inside,
            );
            let title_color = if selected { accent } else { palette.text };
            let title_galley = painter.layout_no_wrap(
                format!("{title}  {count} 对"),
                egui::FontId::new(14.0, egui::FontFamily::Proportional),
                title_color,
            );
            painter.galley(
                egui::pos2(rect.left() + 12.0, rect.top() + 7.0),
                title_galley,
                title_color,
            );
            let hint_galley = painter.layout(
                hint.to_owned(),
                egui::FontId::new(11.0, egui::FontFamily::Proportional),
                palette.text_weak,
                (rect.width() - 24.0).max(40.0),
            );
            painter.galley(
                egui::pos2(rect.left() + 12.0, rect.top() + 28.0),
                hint_galley,
                palette.text_weak,
            );
            if response.clicked() && !selected {
                state.clip_tab = tab;
                state.pair_list.clear();
                ctx.action = AppAction::SaveSession;
            }
        }
    });
}

/// One side by side comparison card. The first row states the verdict `completely
/// contained, safe to delete` or `not completely contained, review before deleting`,
/// the timeline shows where the matched and unmatched audio sit, and the sentence
/// under it records the covered duration and the remaining gap in seconds.
fn pair_card(
    ui: &mut Ui,
    ctx: &mut UiContext<'_>,
    state: &mut AppState,
    palette: &Palette,
    pair: &PairView,
) {
    let clip_id = match pair.clip_is {
        cs_core::Side::A => pair.a,
        cs_core::Side::B => pair.b,
    };
    let source_id = match pair.clip_is {
        cs_core::Side::A => pair.b,
        cs_core::Side::B => pair.a,
    };
    let clip = state.library.files.get(&clip_id).cloned();
    let source = state.library.files.get(&source_id).cloned();
    let contained = pair.is_fully_contained();

    egui::Frame::new()
        .fill(palette.canvas)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(RADIUS))
        .inner_margin(egui::Margin::same(16))
        .shadow(theme::card_shadow(palette))
        .show(ui, |ui| {
            title_row(ui, palette, pair, contained);
            ui.add_space(6.0);

            let (Some(clip), Some(source)) = (clip, source) else {
                caption(ui, palette, "片段或源文件已不在库中");
                return;
            };

            // Adjacent intervals are merged before drawing: two blocks that touch or
            // overlap leave a hairline gap or a darker seam in the track, which read as
            // a missing piece of audio when the audio actually matched through.
            let merged = cs_core::types::merge_ranges(pair.segments.clone());
            // The clip's shared intervals are expressed on the source timeline; on
            // its own timeline the same content starts at offset zero. Clamp to the
            // clip length so ranges outside the shorter file cannot draw past its edge.
            let clip_segments = pair.clip_segments();

            let response = dual_timeline(
                ui,
                source.duration_ms,
                clip.duration_ms,
                &merged,
                &clip_segments,
                role_color(MemberRole::Source),
                role_color(MemberRole::Clip),
                palette,
            );
            response.on_hover_text(
                "蓝色是对上的部分，白色是对不上的部分。上排是源文件，下排是片段，两排各按自己的时长画。",
            );
            ui.add_space(4.0);
            coverage_summary(ui, palette, pair, contained);
            ui.add_space(6.0);

            // Both halves are given an explicit width. ui.available_width() inside the
            // loop is the running remainder, so measuring from it made the second column
            // narrower than the first and pushed its metadata out of the card. The gap
            // between the columns is the layout's own item spacing: an explicit add_space
            // on top of it made the row eight pixels wider than the card, and the frame
            // grew to the right around the overflow, leaving a wider margin on that side.
            let spacing = ui.spacing().item_spacing.x;
            let half = ((ui.available_width() - spacing) * 0.5).max(120.0);
            ui.horizontal(|ui| {
                for (entry, role) in [(&source, MemberRole::Source), (&clip, MemberRole::Clip)] {
                    let selected = state.selection.contains(&entry.id);
                    let thumb =
                        state
                            .images
                            .thumbnail(ctx.engine, &entry.path, entry.duration_ms / 3);
                    let response = ui
                        .allocate_ui_with_layout(
                            vec2(half, theme::ROW_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.set_width(half);
                                file_row(
                                    ui,
                                    palette,
                                    entry,
                                    thumb,
                                    selected,
                                    Some(role),
                                    0.0,
                                    &|_ui| {},
                                )
                            },
                        )
                        .inner;
                    if response.clicked() {
                        ctx.action = AppAction::Select(entry.id, ui.input(|i| i.modifiers));
                    }
                    if response.double_clicked() {
                        ctx.action = AppAction::Reveal(entry.path.clone());
                    }
                }
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if icons::labeled_button(
                    ui,
                    Icon::Play,
                    "定位到片段起点",
                    palette.accent,
                    false,
                    true,
                )
                .clicked()
                {
                    ctx.action = AppAction::Focus(clip_id);
                }
                if icons::labeled_button(ui, Icon::Trash, "删除片段", theme::DANGER, false, true)
                    .clicked()
                {
                    ctx.action = AppAction::AskDelete(vec![clip_id]);
                }
                caption(
                    ui,
                    palette,
                    &format!(
                        "源 {} · 片段 {}",
                        format_clock(source.duration_ms),
                        format_clock(clip.duration_ms)
                    ),
                );
            });
        });
}

/// The header row of one comparison card: what kind of match it is and how much
/// of the clip matched, stated in words instead of leaving the numbers to be
/// interpreted.
fn title_row(ui: &mut Ui, palette: &Palette, pair: &PairView, contained: bool) {
    ui.horizontal(|ui| {
        let (label, color) = if contained {
            ("完全包含 · 可放心删除", theme::SUCCESS)
        } else {
            ("不完全包含 · 需人工审查", theme::WARN)
        };
        badge(ui, label, color, true);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            components::algorithm_chips(ui, pair.algorithms, palette);
        });
    });
}

/// Formats a short remaining gap, keeping sub-second precision visible so a
/// 0.3 second boundary loss does not read as "0:00".
fn format_gap(ms: u64) -> String {
    if ms < 60_000 {
        format!("{:.1} 秒", ms as f64 / 1000.0)
    } else {
        format_clock(ms)
    }
}

/// One plain sentence that tells the user whether the clip can be removed.
fn coverage_summary(ui: &mut Ui, palette: &Palette, pair: &PairView, contained: bool) {
    let total = pair.clip_ms;
    let missing = pair.uncovered_ms();
    let text = if total == 0 {
        "片段时长未知，无法判断是否完整包含，请人工确认。".to_owned()
    } else if contained {
        format!(
            "主视频完整包含了这个片段：只差 {} 的边界误差，其余内容都对得上。可以放心删除。",
            format_gap(missing)
        )
    } else {
        format!(
            "主视频没有包含片段的全部内容：只对上了 {:.0}%，还有 {} 对不上。删除前请人工审查。",
            pair.cover_ratio() * 100.0,
            format_gap(missing)
        )
    };
    caption(ui, palette, &text);
}

/// The history page: what previous runs did.
fn history(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    page_header(
        ui,
        palette,
        "扫描历史",
        &format!("{} 条运行记录", state.history.len()),
    );
    if !state.history.is_empty() {
        ui.horizontal(|ui| {
            if icons::labeled_button(ui, Icon::Trash, "清空历史", palette.text_weak, false, true)
                .on_hover_text("只清除记录，不影响数据库里的结果")
                .clicked()
            {
                ctx.action = AppAction::ClearHistory;
            }
        });
        ui.add_space(6.0);
    }
    if state.history.is_empty() {
        empty_state(
            ui,
            palette,
            Icon::History,
            "还没有运行记录",
            "扫描或比对结束后，这里会列出每次运行的结果。",
        );
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for entry in &state.history {
                card(ui, palette, |ui| {
                    ui.horizontal(|ui| {
                        badge(
                            ui,
                            entry.kind.label(),
                            if entry.kind == TaskKind::Scan {
                                palette.accent
                            } else {
                                theme::ROLE_CLIP
                            },
                            false,
                        );
                        ui.label(
                            RichText::new(&entry.summary)
                                .text_style(egui::TextStyle::Body)
                                .color(palette.text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            caption(ui, palette, &short_duration(entry.elapsed));
                        });
                    });
                    if !entry.roots.is_empty() {
                        caption(
                            ui,
                            palette,
                            &entry
                                .roots
                                .iter()
                                .map(|r| r.display().to_string())
                                .collect::<Vec<_>>()
                                .join(" · "),
                        );
                    }
                });
                ui.add_space(6.0);
            }
        });
    let _ = ctx;
}

/// The settings page: theme, thresholds and the AI switch.
fn settings(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    // The reset button lives in the header rather than at the bottom of the page: the
    // page scrolls for several screens, and an action that rewrites every setting has to
    // be reachable without scrolling past the settings it is about to change.
    page_header_with(
        ui,
        palette,
        "设置",
        "参数改动会在下一次运行时生效",
        |ui| {
            if icons::labeled_button(
                ui,
                Icon::Refresh,
                "恢复默认值",
                palette.text_weak,
                false,
                true,
            )
            .on_hover_text("把所有参数恢复成文档默认值；已下载的组件路径会保留")
            .clicked()
            {
                ctx.action = AppAction::ResetConfig;
            }
        },
    );
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            card(ui, palette, |ui| {
                section_title(ui, palette, "外观");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    caption(ui, palette, "主题");
                    for choice in crate::theme::ThemeChoice::ALL {
                        if ui
                            .selectable_label(state.theme == choice, choice.label())
                            .clicked()
                        {
                            // The action applies the theme and records it in the
                            // session; assigning it here as well would make the radio
                            // react a frame before the palette does.
                            ctx.action = AppAction::ApplyTheme(choice);
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    caption(ui, palette, "视图");
                    for (mode, label) in
                        [(ViewMode::List, "列表"), (ViewMode::Thumbnails, "缩略图")]
                    {
                        if ui.selectable_label(state.view == mode, label).clicked() {
                            state.view = mode;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    caption(ui, palette, "排序");
                    for key in SortKey::ALL {
                        if ui
                            .selectable_label(state.sort == key, key.label())
                            .clicked()
                        {
                            state.sort = key;
                        }
                    }
                });
            });

            ui.add_space(10.0);
            card(ui, palette, |ui| {
                section_title(ui, palette, "匹配阈值");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    caption(ui, palette, "音频窗口一致率");
                    ui.add(
                        egui::Slider::new(&mut state.cfg.audio.match_similarity, 0.5..=0.99)
                            .fixed_decimals(2),
                    );
                });
                ui.horizontal(|ui| {
                    caption(ui, palette, "共享占比下限");
                    ui.add(
                        egui::Slider::new(&mut state.cfg.audio.min_share, 0.1..=1.0)
                            .fixed_decimals(2),
                    );
                });
                ui.horizontal(|ui| {
                    caption(ui, palette, "画面确认阈值");
                    ui.add(
                        egui::Slider::new(&mut state.cfg.match_cfg.confirm_similarity, 0.5..=0.99)
                            .fixed_decimals(2),
                    );
                });
                ui.horizontal(|ui| {
                    caption(ui, palette, "时长容差 %");
                    ui.add(egui::Slider::new(
                        &mut state.cfg.visual.duration_tolerance_pct,
                        1..=100,
                    ));
                });
            });

            ui.add_space(10.0);
            card(ui, palette, |ui| {
                section_title(ui, palette, "网络代理");
                ui.add_space(4.0);
                caption(ui, palette, "只影响外部组件的下载，扫描不联网。");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    for (mode, label) in [
                        (cs_core::ProxyMode::Off, "不使用代理"),
                        (cs_core::ProxyMode::System, "自动使用系统代理"),
                        (cs_core::ProxyMode::Manual, "手动输入代理地址"),
                    ] {
                        if ui
                            .selectable_label(state.cfg.network.proxy_mode == mode, label)
                            .clicked()
                        {
                            state.cfg.network.proxy_mode = mode;
                        }
                    }
                });
                if state.cfg.network.proxy_mode == cs_core::ProxyMode::Manual {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        caption(ui, palette, "代理地址");
                        ui.add(
                            egui::TextEdit::singleline(&mut state.cfg.network.proxy_url)
                                .hint_text("http://127.0.0.1:7897 或 socks5://127.0.0.1:1080")
                                .desired_width(320.0),
                        );
                    });
                }
                ui.add_space(4.0);
                caption(
                    ui,
                    palette,
                    &cs_pipeline::components::proxy_summary(&state.cfg.network),
                );
            });

            ui.add_space(10.0);
            card(ui, palette, |ui| {
                section_title(ui, palette, "外部组件");
                ui.add_space(2.0);
                caption(
                    ui,
                    palette,
                    "程序本体不内置这些组件。点击下载后自动解压并写入配置，无需手动改路径。",
                );
                caption(
                    ui,
                    palette,
                    &cs_pipeline::components::proxy_summary(&state.cfg.network),
                );
                ui.add_space(6.0);
                component_row(
                    ui,
                    ctx,
                    state,
                    palette,
                    ComponentKind::Ffmpeg,
                    "FFmpeg",
                    "视频解码与探测，扫描和缩略图都依赖它（约 120 MB）",
                    state.tools.is_ready(),
                    state.tools.ffmpeg.as_ref(),
                );
                component_row(
                    ui,
                    ctx,
                    state,
                    palette,
                    ComponentKind::OnnxRuntime,
                    "ONNX Runtime",
                    "AI 片段检测的推理运行时（约 20 MB）",
                    cs_pipeline::components::installed(ComponentKind::OnnxRuntime)
                        || state
                            .cfg
                            .ai
                            .runtime_path
                            .as_ref()
                            .is_some_and(|p| p.is_file()),
                    state.cfg.ai.runtime_path.as_ref(),
                );
                component_row(
                    ui,
                    ctx,
                    state,
                    palette,
                    ComponentKind::Model,
                    "DINOv2 模型",
                    "画面嵌入模型，用于识别无音轨片段（约 88 MB）",
                    cs_pipeline::components::installed(ComponentKind::Model)
                        || state
                            .cfg
                            .ai
                            .model_path
                            .as_ref()
                            .is_some_and(|p| p.is_file()),
                    state.cfg.ai.model_path.as_ref(),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if icons::labeled_button(
                        ui,
                        Icon::Refresh,
                        "重新检查",
                        palette.accent,
                        false,
                        true,
                    )
                    .clicked()
                    {
                        ctx.action = AppAction::CheckTools;
                    }
                    caption(ui, palette, "FFmpeg 查找顺序：配置路径 → 程序同目录 → PATH");
                });
            });

            ui.add_space(10.0);
            card(ui, palette, |ui| {
                section_title(ui, palette, "AI 片段检测");
                ui.add_space(6.0);
                ui.checkbox(&mut state.cfg.ai.enabled, "启用 AI 扫描");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    caption(ui, palette, "单帧命中阈值");
                    ui.add(
                        egui::Slider::new(&mut state.cfg.ai.hit_percent, 0.5..=0.99)
                            .fixed_decimals(2),
                    );
                });
                ui.horizontal(|ui| {
                    caption(ui, palette, "最短片段（秒）");
                    ui.add(egui::Slider::new(
                        &mut state.cfg.ai.min_clip_secs,
                        2.0..=120.0,
                    ));
                });
                ui.horizontal(|ui| {
                    caption(ui, palette, "单文件帧上限");
                    ui.add(egui::Slider::new(
                        &mut state.cfg.ai.max_frames_per_file,
                        50..=2000,
                    ));
                });
                caption(
                    ui,
                    palette,
                    &format!(
                        "模型：{}",
                        state.cfg.ai.model_path.as_ref().map_or_else(
                            || "默认缓存目录".to_string(),
                            |p| p.display().to_string()
                        )
                    ),
                );
            });

            ui.add_space(10.0);
            card(ui, palette, |ui| {
                section_title(ui, palette, "存储");
                ui.add_space(6.0);
                caption(
                    ui,
                    palette,
                    &format!(
                        "数据库：{}",
                        cs_pipeline::database_path(
                            &state.cfg,
                            state.roots.first().map(PathBuf::as_path)
                        )
                        .display()
                    ),
                );
                ui.checkbox(&mut state.cfg.store.per_drive, "每个磁盘单独存放数据库");
                ui.add_space(4.0);
                ui.checkbox(
                    &mut state.cfg.store.retry_failed,
                    "重新尝试上次解码失败的文件",
                );
                ui.label(
                    RichText::new(
                        "默认关闭：坏文件会被缓存，避免每次扫描都重跑一整轮解码。\
                         文件被改写后会自动重试。",
                    )
                    .text_style(icons::TextStyleName::Caption.font())
                    .color(palette.text_weak),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    caption(ui, palette, "落盘间隔（秒）");
                    ui.add(egui::Slider::new(
                        &mut state.cfg.store.checkpoint_secs,
                        5..=300,
                    ));
                    caption(ui, palette, "扫描中每隔这么久把 WAL 刷进数据库文件");
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if icons::labeled_button(
                        ui,
                        Icon::Export,
                        "导出报告",
                        palette.accent,
                        false,
                        true,
                    )
                    .clicked()
                    {
                        ctx.action = AppAction::Export;
                    }
                    if icons::labeled_button(
                        ui,
                        Icon::Refresh,
                        "重新载入库",
                        palette.accent,
                        false,
                        true,
                    )
                    .clicked()
                    {
                        ctx.action = AppAction::Reload;
                    }
                });
            });

            // The window notices an edit by comparing the configuration against the
            // copy it last pushed, so nothing has to be reported from here.
            if let Some(err) = state.cfg.validate().err() {
                ui.add_space(8.0);
                ui.colored_label(theme::DANGER, format!("配置不合法：{err}"));
            }
        });
}

/// One downloadable external component: status, description, download or cancel.
///
/// Installing a component is a single click that both downloads and configures; the
/// row therefore shows where the file ended up once it is there, so the user can see
/// that the button did something and where.
fn component_row(
    ui: &mut Ui,
    ctx: &mut UiContext<'_>,
    state: &AppState,
    palette: &Palette,
    kind: ComponentKind,
    title: &str,
    detail: &str,
    ready: bool,
    path: Option<&PathBuf>,
) {
    let downloading = state.download.as_ref().filter(|d| d.kind == kind);
    egui::Frame::new()
        .fill(palette.surface_raised)
        .corner_radius(egui::CornerRadius::same(theme::RADIUS_SMALL))
        .inner_margin(8)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(title)
                                .text_style(egui::TextStyle::Body)
                                .color(palette.text)
                                .strong(),
                        );
                        badge(
                            ui,
                            if downloading.is_some() {
                                "下载中"
                            } else if ready {
                                "已安装"
                            } else {
                                "未安装"
                            },
                            if ready {
                                theme::SUCCESS
                            } else if downloading.is_some() {
                                palette.accent
                            } else {
                                palette.text_weak
                            },
                            ready || downloading.is_some(),
                        );
                    });
                    caption(ui, palette, detail);
                    if let Some(path) = path {
                        caption(ui, palette, &shorten_path(path, 72));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if downloading.is_some() {
                        if icons::labeled_button(
                            ui,
                            Icon::Close,
                            "取消",
                            theme::DANGER,
                            false,
                            true,
                        )
                        .clicked()
                        {
                            ctx.action = AppAction::CancelDownload;
                        }
                    } else {
                        let label = if ready {
                            "重新下载"
                        } else {
                            "下载并配置"
                        };
                        if icons::labeled_button(
                            ui,
                            Icon::Download,
                            label,
                            palette.accent,
                            !ready,
                            state.download.is_none(),
                        )
                        .clicked()
                        {
                            ctx.action = AppAction::Download(kind);
                        }
                    }
                });
            });
            if let Some(download) = downloading {
                ui.add_space(4.0);
                progress_bar(ui, download.ratio(), palette, palette.accent);
                let done = format_bytes(download.done);
                caption(
                    ui,
                    palette,
                    &if download.total > 0 {
                        format!("{done} / {}", format_bytes(download.total))
                    } else {
                        format!("已接收 {done}")
                    },
                );
            }
        });
    ui.add_space(6.0);
}

/// The header strip above every library page: search, filter and view switch.
pub fn library_toolbar(
    ui: &mut Ui,
    ctx: &mut UiContext<'_>,
    state: &mut AppState,
    palette: &Palette,
) {
    ui.horizontal(|ui| {
        let width = 240.0;
        let response = ui.add_sized(
            [width, 24.0],
            egui::TextEdit::singleline(&mut state.search)
                .hint_text("搜索文件名或路径")
                .desired_width(width),
        );
        if response.changed() {
            state.filter.query.clone_from(&state.search);
        }
        // Ctrl+F sets the flag; taking the focus here is what makes the shortcut land
        // in the field the user is looking at rather than nowhere.
        if state.flags.focus_search {
            response.request_focus();
            state.flags.focus_search = false;
        }
        icons::show(ui, 13.0, Icon::Search, palette.text_weak);

        if icons::button(ui, Icon::Filter, 14.0, palette.text_weak)
            .on_hover_text("筛选")
            .clicked()
        {
            state.flags.filter_open = !state.flags.filter_open;
        }
        if !state.filter.is_empty() {
            badge(ui, "已筛选", palette.accent, false);
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (icon, tip) = match state.view {
                ViewMode::List => (Icon::Grid, "切换为缩略图"),
                ViewMode::Thumbnails => (Icon::List, "切换为列表"),
            };
            if icons::button(ui, icon, 14.0, palette.text_weak)
                .on_hover_text(tip)
                .clicked()
            {
                state.view = match state.view {
                    ViewMode::List => ViewMode::Thumbnails,
                    ViewMode::Thumbnails => ViewMode::List,
                };
                ctx.action = AppAction::SaveSession;
            }
            egui::ComboBox::from_id_salt("sort-combo")
                .selected_text(state.sort.label())
                .width(90.0)
                .show_ui(ui, |ui| {
                    for key in SortKey::ALL {
                        ui.selectable_value(&mut state.sort, key, key.label());
                    }
                });
            if state.page != Page::Duplicates && !state.selection.is_empty() {
                let count = state.selection.len();
                if icons::labeled_button(
                    ui,
                    Icon::Trash,
                    &format!("删除 {count}"),
                    theme::DANGER,
                    false,
                    true,
                )
                .clicked()
                {
                    ctx.action = AppAction::AskDeleteSelection;
                }
            }
        });
    });
    // The filter panel opens right below this row, inside the page, so it reads as part
    // of the library view instead of as a strip of window chrome above the sidebar.
    if state.flags.filter_open {
        ui.add_space(4.0);
        crate::shell::filter_popup(ui, state, palette);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_core::Config;
    use cs_pipeline::FullLibrary;

    /// Draws one page into a headless egui pass and returns the text it produced.
    ///
    /// This is the closest a test can get to "the page renders" without a window:
    /// egui builds the same layout and the same text galleys with no GPU, so a page
    /// that panics, loops or draws nothing is caught here rather than by a user. The
    /// text is returned so a test can assert that the page actually said something
    /// rather than merely surviving.
    fn render_page(page: Page, state: &mut AppState) -> String {
        let ctx = egui::Context::default();
        // The named text styles (PageTitle, SectionTitle, Caption) live in the theme, so
        // a bare context panics on the first heading. Installing the real style is also
        // what makes this a test of the page rather than of a default egui look.
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let engine = crate::engine::Engine::start(Config::default());
        let palette = Palette::light();
        state.page = page;
        let mut action = AppAction::None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut ctx_action = UiContext {
                ctx: &ctx,
                engine: &engine,
                action: AppAction::None,
            };
            show(ui, &mut ctx_action, state, &palette);
            action = ctx_action.action;
        });
        // A headless pass produces font and image deltas that no renderer consumes.
        // epaint panics when they are dropped unapplied, which is a real assertion for
        // a window and noise for a test, so they are discarded explicitly.
        output.textures_delta.clear();
        let _ = action;
        let mut text = String::new();
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Text(shape) = &clipped.shape {
                text.push_str(shape.galley.text());
                text.push('\n');
            }
        }
        text
    }

    /// Builds a small library that exercises every list: a duplicate group, a
    /// similar pair and a clip pair.
    fn sample_state() -> AppState {
        use cs_core::{Group, GroupMember, MatchEvidence, PairMatch, RelationKind, Side};
        let mut state = AppState::new(Config::default());
        let row = |id: u64, name: &str, secs: u64| cs_store::FileRow {
            id: cs_core::FileId(id),
            path: PathBuf::from(name),
            size: 1_000 * id,
            mtime_ns: 0,
            duration_ms: Some(secs * 1000),
            width: Some(1920),
            height: Some(1080),
            fps: None,
            codec: Some("h264".into()),
            bitrate: None,
            status: cs_store::FileStatus::Ok,
            audio_state: Some("ok".into()),
            fingerprint_key: None,
            indexed_at: None,
        };
        let pair =
            |a: u64, b: u64, kind, offset: u64, segments: Vec<cs_core::TimeRange>| PairMatch {
                a: cs_core::FileId(a),
                b: cs_core::FileId(b),
                kind,
                clip_is: Side::B,
                offset_ms: offset,
                segments,
                clip_segments: Vec::new(),
                evidence: MatchEvidence {
                    visual_score: 0.9,
                    audio_score: Some(0.95),
                    ai_score: None,
                    algorithms: cs_core::AlgorithmFlags::AUDIO,
                },
            };
        let stat = cs_store::FingerprintStat {
            samples: 5,
            words: 100,
            audio_state: Some("ok".into()),
            dense_frames: 10,
            dense_interval_ms: Some(5000),
        };
        let lib = FullLibrary {
            library: cs_pipeline::Library {
                files: vec![
                    row(1, "source.mp4", 240),
                    row(2, "copy.mp4", 240),
                    row(3, "clip30.mp4", 30),
                    row(4, "long.mp4", 120),
                    row(5, "halfclip.mp4", 30),
                ],
                pairs: vec![
                    pair(
                        1,
                        2,
                        RelationKind::SameContent,
                        0,
                        vec![cs_core::TimeRange::new(0, 240_000)],
                    ),
                    // The source fully contains this clip (only tiny edge loss).
                    pair(
                        1,
                        3,
                        RelationKind::SubClip,
                        90_000,
                        vec![cs_core::TimeRange::new(90_200, 120_000)],
                    ),
                    // Only 40% of this clip matched: must land in manual review.
                    pair(
                        4,
                        5,
                        RelationKind::SubClip,
                        10_000,
                        vec![cs_core::TimeRange::new(10_000, 22_000)],
                    ),
                ],
                groups: vec![Group {
                    id: 1,
                    kind: RelationKind::SubClip,
                    source: cs_core::FileId(1),
                    members: vec![
                        GroupMember {
                            file: cs_core::FileId(1),
                            role: MemberRole::Source,
                            offset_ms: None,
                            shared: Vec::new(),
                        },
                        GroupMember {
                            file: cs_core::FileId(2),
                            role: MemberRole::Copy,
                            offset_ms: None,
                            shared: Vec::new(),
                        },
                        GroupMember {
                            file: cs_core::FileId(3),
                            role: MemberRole::Clip,
                            offset_ms: Some(90_000),
                            shared: Vec::new(),
                        },
                    ],
                }],
            },
            stats: (1..=5)
                .map(|id| (cs_core::FileId(id), stat.clone()))
                .collect(),
        };
        state.absorb_library(&lib);
        state.roots.push(PathBuf::from(r"D:media"));
        state
    }

    /// A library whose only relation is a Similar pair, used to guard the review wording.
    fn similar_only_state() -> AppState {
        use cs_core::{Group, GroupMember, MatchEvidence, PairMatch, RelationKind, Side};
        let mut state = AppState::new(Config::default());
        let row = |id: u64, name: &str, secs: u64| cs_store::FileRow {
            id: cs_core::FileId(id),
            path: PathBuf::from(name),
            size: 1_000 * id,
            mtime_ns: 0,
            duration_ms: Some(secs * 1000),
            width: Some(1280),
            height: Some(720),
            fps: None,
            codec: Some("h264".into()),
            bitrate: None,
            status: cs_store::FileStatus::Ok,
            audio_state: None,
            fingerprint_key: None,
            indexed_at: None,
        };
        let similar = PairMatch {
            a: cs_core::FileId(6),
            b: cs_core::FileId(7),
            kind: RelationKind::Similar,
            clip_is: Side::B,
            offset_ms: 0,
            segments: Vec::new(),
            clip_segments: Vec::new(),
            evidence: MatchEvidence {
                visual_score: 0.62,
                audio_score: None,
                ai_score: None,
                algorithms: cs_core::AlgorithmFlags::PDQ,
            },
        };
        let lib = FullLibrary {
            library: cs_pipeline::Library {
                files: vec![row(6, "similar-a.mp4", 600), row(7, "similar-b.mp4", 600)],
                pairs: vec![similar],
                groups: vec![Group {
                    id: 9,
                    kind: RelationKind::Similar,
                    source: cs_core::FileId(6),
                    members: vec![
                        GroupMember {
                            file: cs_core::FileId(6),
                            role: MemberRole::Source,
                            offset_ms: None,
                            shared: Vec::new(),
                        },
                        GroupMember {
                            file: cs_core::FileId(7),
                            role: MemberRole::Copy,
                            offset_ms: None,
                            shared: Vec::new(),
                        },
                    ],
                }],
            },
            stats: std::collections::HashMap::new(),
        };
        state.absorb_library(&lib);
        state
    }

    #[test]
    fn similar_groups_are_review_only_without_bulk_delete_or_reclaimable_space() {
        let mut state = similar_only_state();
        assert_eq!(state.library.count_for(Page::Similar), 1);
        assert_eq!(state.library.count_for(Page::Duplicates), 0);
        assert_eq!(state.library.reclaimable_bytes, 0);
        let group = state
            .library
            .groups
            .get(&9)
            .expect("similar group projected");
        assert!(group.is_similar());
        assert_eq!(group.reclaimable_bytes, 0);
        let text = render_page(Page::Similar, &mut state);
        assert!(
            text.contains("内容相似，未判定为重复"),
            "similar group must state it is not a duplicate: {text}"
        );
        assert!(
            text.contains("请逐个人工审查"),
            "similar group must ask for manual review: {text}"
        );
        assert!(
            text.contains("相似程度"),
            "similar page uses similarity wording: {text}"
        );
        assert!(
            !text.contains("删除全部副本"),
            "a similarity must not offer bulk deletion: {text}"
        );
        assert!(
            !text.contains("可释放"),
            "a similarity must not advertise reclaimable space: {text}"
        );
    }

    #[test]
    fn every_page_draws_text() {
        for page in Page::ALL {
            let mut state = sample_state();
            let text = render_page(page, &mut state);
            assert!(
                !text.trim().is_empty(),
                "{:?} drew no text at all",
                page.label()
            );
        }
    }

    #[test]
    fn an_empty_library_still_draws_every_page() {
        // The empty state is the first thing a new user sees, so it must not be the
        // one branch that panics.
        for page in Page::ALL {
            let mut state = AppState::new(Config::default());
            let text = render_page(page, &mut state);
            assert!(
                !text.trim().is_empty(),
                "{:?} drew nothing when empty",
                page.label()
            );
        }
    }

    #[test]
    fn the_clip_timeline_explains_its_highlight() {
        let mut state = sample_state();
        let text = render_page(Page::Clips, &mut state);
        assert!(
            text.contains("蓝色 = 对上的部分"),
            "the timeline legend must explain what the filled bar means: {text}"
        );
        assert!(
            text.contains("空白 = 对不上的部分"),
            "the timeline legend must explain the gaps: {text}"
        );
        assert!(text.contains("源文件"), "top track label: {text}");
        assert!(text.contains("片段文件"), "bottom track label: {text}");
        assert!(
            text.contains("主视频完整包含了这个片段"),
            "the card must state the verdict in words: {text}"
        );
    }

    #[test]
    fn clip_categories_split_safe_deletes_from_manual_review() {
        let mut state = sample_state();
        let text = render_page(Page::Clips, &mut state);
        assert!(
            text.contains("可放心删除 1 对") && text.contains("需人工审查 1 对"),
            "the header must show one pair per category for this fixture: {text}"
        );
        assert!(
            text.contains("完全包含"),
            "the safe-to-delete category must be named: {text}"
        );
        assert!(
            text.contains("不完全包含"),
            "the review category must be named: {text}"
        );
        assert!(
            text.contains("可放心删除"),
            "the safe category must say deleting is safe: {text}"
        );
        assert!(
            text.contains("需人工审查"),
            "the review category must say a human must check: {text}"
        );
        assert!(
            text.contains("主视频完整包含了这个片段"),
            "the fully matched clip card must show its verdict: {text}"
        );
        assert!(
            !text.contains("halfclip.mp4"),
            "a partially matched clip must not be listed as fully contained: {text}"
        );

        // Switching to the review tab shows only the partial clip.
        state.clip_tab = ClipTab::Partial;
        let text = render_page(Page::Clips, &mut state);
        assert!(
            text.contains("halfclip.mp4"),
            "the partial clip belongs on the review tab: {text}"
        );
        assert!(
            !text.contains("clip30.mp4"),
            "the fully contained clip must not appear on the review tab: {text}"
        );
        assert!(
            text.contains("需人工审查"),
            "the review category must say a human must check: {text}"
        );
    }

    #[test]
    fn the_clip_page_names_both_files() {
        let mut state = sample_state();
        let text = render_page(Page::Clips, &mut state);
        assert!(text.contains("clip30.mp4"), "the clip is named: {text}");
        assert!(text.contains("source.mp4"), "the source is named: {text}");
        assert!(
            text.contains("只差 0.2 秒"),
            "a tiny boundary loss must stay readable: {text}"
        );
    }

    #[test]
    fn short_durations_scale_their_unit() {
        assert_eq!(short_duration(std::time::Duration::from_secs(42)), "42s");
        assert_eq!(short_duration(std::time::Duration::from_secs(90)), "1m30s");
        assert_eq!(short_duration(std::time::Duration::from_mins(65)), "1h05m");
    }

    #[test]
    fn the_settings_page_offers_a_reset_button() {
        // The reset rewrites every parameter, so it has to be visible without scrolling
        // the settings it is about to change; that means it is drawn in the page header.
        let mut state = sample_state();
        let text = render_page(Page::Settings, &mut state);
        assert!(
            text.contains("恢复默认值"),
            "the reset button is drawn: {text}"
        );
    }

    #[test]
    fn the_filter_panel_opens_inside_the_library_page() {
        // The panel belongs under the search row of the library page, not in the strip
        // between the toolbar and the sidebar: that strip was above the page header and
        // above the navigation rail, so it read as window chrome.
        let mut state = sample_state();
        state.flags.filter_open = true;
        let text = render_page(Page::Duplicates, &mut state);
        assert!(
            text.contains("最短秒数"),
            "the filter panel is drawn with the page: {text}"
        );
        // The page owns it: no toolbar-level filter control may bring it back.
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        let engine = crate::engine::Engine::start(Config::default());
        let palette = Palette::light();
        let mut action = AppAction::None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut ctx_action = UiContext {
                ctx: &ctx,
                engine: &engine,
                action: AppAction::None,
            };
            crate::shell::toolbar(ui, &mut ctx_action, &mut state, &palette);
            action = ctx_action.action;
        });
        output.textures_delta.clear();
        let _ = action;
        let text: String = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(shape) => Some(shape.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.contains("最短秒数"),
            "the toolbar must not draw the filter panel: {text}"
        );
    }

    #[test]
    fn the_clip_card_keeps_equal_left_and_right_margins() {
        // The row of source and clip tokens used to add an explicit gap on top of the
        // layout's own item spacing, so the frame grew wider than the card and the right
        // margin differed from the left. Shadowed frames emit their border/background as a
        // nested vector of shapes, so walk into Shape::Vec as well as the top level.
        let mut state = sample_state();
        state.page = Page::Clips;
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let engine = crate::engine::Engine::start(Config::default());
        let palette = Palette::light();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(900.0);
            let mut ctx_action = UiContext {
                ctx: &ctx,
                engine: &engine,
                action: AppAction::None,
            };
            show(ui, &mut ctx_action, &mut state, &palette);
        });
        output.textures_delta.clear();
        let mut card: Option<egui::Rect> = None;
        let mut timeline: Option<egui::Rect> = None;
        for clipped in &output.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Rect(rect) => {
                        if rect.stroke.width > 0.0 && rect.stroke.color == palette.border {
                            // The outermost bordered rectangle on the page is the card.
                            card = Some(match card {
                                Some(old) if old.width() >= rect.rect.width() => old,
                                _ => rect.rect,
                            });
                        }
                        if rect.fill == palette.surface_raised && rect.stroke.width == 0.0 {
                            // The timeline background is the widest raised, borderless rect.
                            if timeline.is_none_or(|old| old.width() < rect.rect.width()) {
                                timeline = Some(rect.rect);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let card = card.expect("the clip card is drawn");
        let timeline = timeline.expect("the timeline is drawn");
        let left = timeline.left() - card.left();
        let right = card.right() - timeline.right();
        assert!(
            (left - right).abs() < 0.5,
            "card margins differ: left {left}, right {right}"
        );
    }

    #[test]
    fn the_toolbar_does_not_repeat_the_page_search() {
        // Both boxes bound the same state: typing in one mirrored into the other. The
        // library pages own the search field; the toolbar has none.
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        let engine = crate::engine::Engine::start(Config::default());
        let palette = Palette::light();
        let mut state = sample_state();
        state.search = "unique-needle".into();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut ctx_action = UiContext {
                ctx: &ctx,
                engine: &engine,
                action: AppAction::None,
            };
            crate::shell::toolbar(ui, &mut ctx_action, &mut state, &palette);
        });
        output.textures_delta.clear();
        let text: String = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(shape) => Some(shape.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.contains("unique-needle"),
            "the toolbar must not draw a search field: {text}"
        );
    }

    #[test]
    fn collapsed_cards_keep_only_the_title_row() {
        let mut state = sample_state();
        state
            .library
            .groups
            .get_mut(&1)
            .expect("sample group")
            .expanded = false;
        // Even when the explanation was opened before collapsing, the whole body
        // must disappear while collapsed and come back on expand.
        state.credibility_open.insert(1);
        let text = render_page(Page::Duplicates, &mut state);
        for header in ["整段重复", "3 个视频 · 可释放"] {
            assert!(
                text.contains(header),
                "collapsed header missing {header}: {text}"
            );
        }
        assert!(
            !text.lines().any(|line| line.trim() == "可信度"),
            "collapsed card must not draw the credibility metric label: {text}"
        );
        for hidden in [
            "77.1%",
            "综合时长、画面和音频证据",
            "查看可信度计算过程",
            "收起可信度计算过程",
            "可信度计算过程",
            "source.mp4",
            "删除全部副本",
        ] {
            assert!(
                !text.contains(hidden),
                "collapsed card must hide {hidden}: {text}"
            );
        }

        let mut similar = similar_only_state();
        similar
            .library
            .groups
            .get_mut(&9)
            .expect("similar group")
            .expanded = false;
        let text = render_page(Page::Similar, &mut similar);
        assert!(
            text.contains("相似"),
            "collapsed similar header missing: {text}"
        );
        assert!(
            text.contains("内容相似，未判定为重复"),
            "collapsed similar header summary missing: {text}"
        );
        for hidden in [
            "相似程度",
            "只有部分内容对得上",
            "逐个人工审查",
            "similar-a.mp4",
        ] {
            assert!(
                !text.contains(hidden),
                "collapsed similar card must hide {hidden}: {text}"
            );
        }
    }

    #[test]
    fn duplicate_cards_lead_with_credibility_and_plain_verdict() {
        let mut state = sample_state();
        let text = render_page(Page::Duplicates, &mut state);
        assert!(text.contains("可信度"), "credibility label missing: {text}");
        assert!(
            !text.contains("重复程度"),
            "the old similarity degree wording must be gone from duplicate cards: {text}"
        );
        assert!(
            text.contains("77.1%"),
            "group credibility average missing: {text}"
        );
        assert!(
            text.contains("综合时长、画面和音频证据"),
            "plain-language credibility verdict missing: {text}"
        );
        assert!(
            text.contains("可只保留源文件"),
            "verdict must say what to keep: {text}"
        );
        assert!(
            text.contains("可信度 97.7%") && text.contains("可信度 56.5%"),
            "each copy must show its own credibility: {text}"
        );
        assert!(
            text.contains("有成员可信度仅 56.5%"),
            "a weak member must be called out instead of hidden by the average: {text}"
        );
        assert!(
            !text.contains("查看可信度计算过程"),
            "the old text button is gone; the explanation toggle is icon-only: {text}"
        );
        assert!(text.contains("组1"), "default group name missing: {text}");
        assert!(
            text.contains("3 个视频 · 可释放"),
            "member count and reclaimable size belong in the summary: {text}"
        );
        assert!(
            !text.contains("偏移"),
            "offset clutter should be gone: {text}"
        );
        assert!(
            !text.contains("共享 "),
            "shared-clock clutter should be gone: {text}"
        );
        assert!(
            !text.contains("组 1"),
            "old numbered header wording should be gone: {text}"
        );
    }

    #[test]
    fn credibility_panel_explains_the_score_in_plain_language() {
        let mut state = sample_state();
        state.credibility_open.insert(1);
        let text = render_page(Page::Duplicates, &mut state);
        assert!(
            !text.contains("查看可信度计算过程") && !text.contains("收起可信度计算过程"),
            "the toggle is icon-only; those captions only exist as hover tooltips: {text}"
        );
        for expected in [
            "可信度是怎么算出来的",
            "用大白话说",
            "两个视频的时长一致度是 100.0%，几乎一样长",
            "长度有明显差别",
            "两边对上的内容取更少的一边",
            "基本整段都对上了",
            "声音对得很准：扣掉随机相似后，声音证据强度是 90.0%（原始音频按位一致率约 95.0%）",
            "画面抽样一致度是 90.0%，抽样的画面基本都对得上",
            "两份文件都已扫描 AI 数据，但这份配对没有达到门槛的 AI 画面命中（不计分，也不扣分）。",
            "这项占重要程度 15%",
            "因为 2 种独立证据互相印证，额外加 3 分。",
            "最后得到可信度 97.7%。",
            "最后得到可信度 56.5%。",
        ] {
            assert!(
                text.contains(expected),
                "plain-language explanation missing {expected}: {text}"
            );
        }
        for jargon in [
            "实测与换算",
            "贡献分",
            "加权得分",
            "有效权重合计",
            "随机基线换算强度",
        ] {
            assert!(
                !text.contains(jargon),
                "technical jargon {jargon} should be replaced by plain language: {text}"
            );
        }
    }

    #[test]
    fn group_names_default_to_numbered_and_accept_custom_rename() {
        let mut state = sample_state();
        let text = render_page(Page::Duplicates, &mut state);
        assert!(
            text.contains("组1"),
            "default group name must be 组1: {text}"
        );
        assert!(
            text.contains("整段重复"),
            "relation badge must stay beside the name: {text}"
        );

        let key = state
            .library
            .groups
            .get(&1)
            .expect("sample group")
            .name_key();
        let mut names = std::collections::HashMap::new();
        commit_group_rename(&mut names, &key, "组1", "  家庭录像  ");
        assert_eq!(names.get(&key).map(String::as_str), Some("家庭录像"));
        let long = "很".repeat(40);
        commit_group_rename(&mut names, &key, "组1", &long);
        assert_eq!(names.get(&key).unwrap().chars().count(), 32);
        commit_group_rename(&mut names, &key, "组1", "组1");
        assert!(
            !names.contains_key(&key),
            "default name clears the custom override"
        );
        commit_group_rename(&mut names, &key, "组1", "自定义组名");
        state.group_names.clone_from(&names);
        let text = render_page(Page::Duplicates, &mut state);
        assert!(
            text.contains("自定义组名"),
            "custom name missing from card: {text}"
        );
        assert!(
            !text.contains("组1"),
            "custom name must replace default: {text}"
        );

        // The inline editor shows the draft inside the header while renaming.
        state.group_rename = Some(GroupRename {
            key,
            draft: "正在改的名字".into(),
            needs_focus: false,
        });
        let text = render_page(Page::Duplicates, &mut state);
        assert!(
            text.contains("正在改的名字"),
            "inline rename editor missing: {text}"
        );
    }

    #[test]
    fn duplicate_credibility_bar_fills_to_the_displayed_average() {
        let mut state = sample_state();
        state.page = Page::Duplicates;
        let expected = state
            .library
            .groups
            .get(&1)
            .and_then(GroupView::credibility)
            .expect("sample group has credibility");
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let engine = crate::engine::Engine::start(Config::default());
        let palette = Palette::light();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(900.0);
            let mut ctx_action = UiContext {
                ctx: &ctx,
                engine: &engine,
                action: AppAction::None,
            };
            show(ui, &mut ctx_action, &mut state, &palette);
        });
        output.textures_delta.clear();
        let mut fill: Option<egui::Rect> = None;
        let mut track: Option<egui::Rect> = None;
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Rect(rect) = &clipped.shape {
                if rect.fill == theme::SUCCESS && rect.rect.width() > 50.0 {
                    fill = Some(rect.rect);
                }
                if rect.fill == palette.surface_raised
                    && rect.rect.height() > 8.0
                    && track.is_none_or(|t| rect.rect.width() > t.width())
                {
                    track = Some(rect.rect);
                }
            }
        }
        let fill = fill.expect("the green credibility fill is drawn");
        let track = track
            .filter(|t| (t.height() - fill.height()).abs() < 0.1 && t.width() >= fill.width())
            .expect("a track of the same height must back the fill");
        let ratio = fill.width() / track.width();
        assert!(
            (ratio - expected).abs() < 0.02,
            "bar should fill about {expected} of the track, got {ratio}"
        );
    }

    #[test]
    fn the_duplicates_page_uses_duplicate_wording_not_similarity() {
        let mut state = sample_state();
        let text = render_page(Page::Duplicates, &mut state);
        assert!(
            text.contains("整段重复"),
            "duplicate page names its relation: {text}"
        );
        assert!(
            !text.contains("相似度低于配对阈值"),
            "similar-only hint must not be drawn on the duplicate page: {text}"
        );
    }

    #[test]
    fn the_settings_page_offers_three_proxy_modes() {
        let mut state = sample_state();
        let text = render_page(Page::Settings, &mut state);
        for label in ["不使用代理", "自动使用系统代理", "手动输入代理地址"] {
            assert!(text.contains(label), "proxy mode {label} missing: {text}");
        }
    }

    #[test]
    fn a_paused_scan_shows_paused_wording_and_no_countdown() {
        let mut state = sample_state();
        let mut task = crate::state::TaskState::new(TaskKind::Scan);
        task.stage = cs_core::Stage::Hashing;
        task.done = 37;
        task.total = 890;
        task.partial = 0.0;
        task.started = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(60))
            .expect("a minute in the past");
        task.pause();
        state.task = Some(task);
        state.page = Page::Tasks;
        let text = render_page(Page::Tasks, &mut state);
        assert!(text.contains("扫描 已暂停"), "paused title missing: {text}");
        assert!(
            text.contains("已暂停 · 继续后重新估算"),
            "paused status must replace the countdown: {text}"
        );
        assert!(
            !text.contains("剩余"),
            "a paused task must not keep ticking its remaining time: {text}"
        );
    }

    #[test]
    fn directory_rows_show_paths_and_neutral_cancel_actions() {
        let mut state = sample_state();
        state.excludes.push(PathBuf::from(r"D:\Videos\BANGUMI"));
        let text = render_page(Page::Tasks, &mut state);
        assert!(text.contains("D:media"), "root path missing: {text}");
        assert!(
            text.contains("取消排除"),
            "excluded row needs a 取消排除 button: {text}"
        );
        assert!(
            text.contains(r"D:\Videos\BANGUMI"),
            "excluded path missing: {text}"
        );
        assert!(
            !text.contains("移除"),
            "root removal is revealed on row hover, not permanently drawn: {text}"
        );
    }

    #[test]
    fn directory_actions_use_soft_neutral_buttons_and_root_remove_on_hover() {
        let mut state = sample_state();
        state.excludes.push(PathBuf::from(r"D:\Videos\BANGUMI"));
        state.page = Page::Tasks;
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let engine = crate::engine::Engine::start(Config::default());
        let palette = Palette::light();
        let render = |state: &mut AppState, raw: egui::RawInput| {
            let mut output = ctx.run_ui(raw, |ui| {
                ui.set_width(900.0);
                let mut ctx_action = UiContext {
                    ctx: &ctx,
                    engine: &engine,
                    action: AppAction::None,
                };
                show(ui, &mut ctx_action, state, &palette);
            });
            output.textures_delta.clear();
            output
        };
        let output = render(&mut state, egui::RawInput::default());
        let mut dangers = 0usize;
        let mut soft_buttons = 0usize;
        let mut root_checkbox: Option<egui::Rect> = None;
        for clipped in &output.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Rect(rect) => {
                        if rect.fill == theme::DANGER {
                            dangers += 1;
                        }
                        if rect.fill == palette.surface_raised
                            && rect.rect.height() >= 40.0
                            && rect.rect.width() > 90.0
                        {
                            soft_buttons += 1;
                        }
                        if rect.fill == palette.accent
                            && (rect.rect.width() - 21.0).abs() < 0.6
                            && (rect.rect.height() - 21.0).abs() < 0.6
                            && root_checkbox.is_none_or(|old| rect.rect.top() < old.top())
                        {
                            root_checkbox = Some(rect.rect);
                        }
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            dangers, 0,
            "no permanent red remove button in the resting state"
        );
        assert!(
            soft_buttons >= 1,
            "取消排除 must be a soft neutral filled button"
        );
        let checkbox = root_checkbox.expect("root checkbox drawn");
        let mut raw = egui::RawInput::default();
        raw.events
            .push(egui::Event::PointerMoved(checkbox.center()));
        let hovered = render(&mut state, raw);
        let mut hover_dangers = 0usize;
        let mut highlighted_rows = 0usize;
        let mut hover_text = String::new();
        for clipped in &hovered.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Rect(rect) => {
                        if rect.fill == theme::DANGER {
                            hover_dangers += 1;
                        }
                        if rect.fill == palette.selected
                            && rect.rect.height() >= 43.0
                            && rect.rect.width() > 300.0
                        {
                            highlighted_rows += 1;
                        }
                    }
                    egui::epaint::Shape::Text(shape) => {
                        hover_text.push_str(shape.galley.text());
                        hover_text.push('\n');
                    }
                    _ => {}
                }
            }
        }
        assert!(
            hover_dangers >= 1,
            "hovering a root row must reveal the red 移除 button"
        );
        assert!(
            hover_text.contains("移除"),
            "hovered root action text missing: {hover_text}"
        );
        assert_eq!(
            highlighted_rows, 1,
            "hovered path area gets the pale-blue row wash"
        );
    }

    #[test]
    fn directory_action_buttons_align_right_in_one_column_regardless_of_path_length() {
        let mut state = sample_state();
        state.roots = vec![
            PathBuf::from(r"D:\Videos"),
            PathBuf::from(r"D:\Videos\another-root-with-a-much-longer-name"),
        ];
        state.excludes = vec![
            PathBuf::from(r"D:\Videos\BANGUMI"),
            PathBuf::from(r"D:\Videos\AV"),
            PathBuf::from(r"D:\Videos\a-much-longer-excluded-directory-name\nested"),
        ];
        state.page = Page::Tasks;
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let engine = crate::engine::Engine::start(Config::default());
        let palette = Palette::light();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(900.0);
            let mut ctx_action = UiContext {
                ctx: &ctx,
                engine: &engine,
                action: AppAction::None,
            };
            show(ui, &mut ctx_action, &mut state, &palette);
        });
        output.textures_delta.clear();
        let mut exclude_rights: Vec<f32> = Vec::new();
        let mut exclude_rects: Vec<egui::Rect> = Vec::new();
        let mut primary_right: Option<f32> = None;
        for clipped in &output.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Rect(rect) => {
                        if rect.fill == palette.surface_raised
                            && rect.rect.height() >= 40.0
                            && rect.rect.width() > 90.0
                        {
                            exclude_rights.push(rect.rect.right());
                            exclude_rects.push(rect.rect);
                        }
                        if rect.fill == palette.accent
                            && rect.rect.width() > 90.0
                            && rect.rect.height() >= 40.0
                        {
                            primary_right = Some(rect.rect.right());
                        }
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            exclude_rights.len(),
            3,
            "one soft cancel button per visible exclusion"
        );
        exclude_rects.sort_by(|left, right| left.top().total_cmp(&right.top()));
        for pair in exclude_rects.windows(2) {
            let gap = pair[1].top() - pair[0].bottom();
            assert!(
                gap >= DIRECTORY_ROW_GAP - 2.5,
                "adjacent cancel buttons need visible breathing room, got {gap}px: {exclude_rects:?}"
            );
        }
        let center_step = exclude_rects[1].center().y - exclude_rects[0].center().y;
        assert!(
            (center_step - (DIRECTORY_ROW_HEIGHT + DIRECTORY_ROW_GAP)).abs() < 0.6,
            "row pitch must include the requested gap: step {center_step}"
        );
        let reference = exclude_rights[0];
        for right in &exclude_rights {
            assert!(
                (right - reference).abs() < 0.5,
                "cancel buttons must share a right edge: {exclude_rights:?}"
            );
        }
        if let Some(primary) = primary_right {
            assert!(
                (primary - reference).abs() < 0.5,
                "header primary and row actions share the right margin: {primary} vs {reference}"
            );
        }
    }

    #[test]
    fn the_scan_page_offers_ai_and_excludes() {
        let mut state = sample_state();
        let text = render_page(Page::Tasks, &mut state);
        assert!(text.contains("启用 AI 扫描"), "AI toggle missing: {text}");
        assert!(
            text.contains("添加排除目录"),
            "exclude control missing: {text}"
        );
    }

    #[test]
    fn task_page_matches_overview_layout_and_labels() {
        let mut state = sample_state();
        let mut task = crate::state::TaskState::new(TaskKind::Scan);
        task.stage = cs_core::Stage::Hashing;
        task.done = 199;
        task.total = 1078;
        task.found = 1078;
        task.workers = 6;
        task.started = std::time::Instant::now();
        state.task = Some(task);
        state.last_scan = Some(cs_pipeline::ScanReport {
            roots: vec![PathBuf::from(r"D:\Videos")],
            found: 1078,
            cached: 0,
            scanned: 199,
            failed: 0,
            unreadable: 0,
            groups: 0,
            workers: 6,
            elapsed: std::time::Duration::from_secs(649),
        });
        let text = render_page(Page::Tasks, &mut state);
        for expected in [
            "选择要扫描的目录，开始查找重复或相似的视频",
            "扫描进行中",
            "总计视频",
            "已扫描",
            "已发现",
            "缓存复用",
            "线程",
            "失败",
            "耗时",
            "1078",
            "199",
            "上次扫描",
            "新增",
            "复用",
            "目录",
            "开始扫描",
            "添加目录",
            "添加排除目录",
            "开始比对",
            "启用 AI 扫描",
        ] {
            assert!(
                text.contains(expected),
                "task overview missing {expected}: {text}"
            );
        }
        assert!(
            !text.contains("已计划"),
            "old compact task labels should be gone: {text}"
        );
    }

    #[test]
    fn directory_tree_nests_exclusions_and_respects_enabled_toggles() {
        let root = PathBuf::from(r"D:\Videos");
        assert!(exclude_belongs_to_root(
            std::path::Path::new(r"D:\Videos\BANGUMI"),
            &root
        ));
        assert!(exclude_belongs_to_root(
            std::path::Path::new(r"d:/videos/cg/"),
            &root
        ));
        assert!(exclude_belongs_to_root(
            std::path::Path::new(r"D:\Videos\"),
            &root
        ));
        assert!(!exclude_belongs_to_root(
            std::path::Path::new(r"D:\Videos2\BANGUMI"),
            &root
        ));
        assert!(!exclude_belongs_to_root(
            std::path::Path::new(r"E:\Videos\AV"),
            &root
        ));

        let mut state = sample_state();
        state.roots = vec![root.clone(), PathBuf::from(r"E:\Films")];
        state.excludes = vec![
            PathBuf::from(r"D:\Videos\BANGUMI"),
            PathBuf::from(r"D:\Videos\CG"),
            PathBuf::from(r"E:\Films\Extras"),
        ];
        state.disabled_roots.insert(root.clone());
        state
            .disabled_excludes
            .insert(PathBuf::from(r"D:\Videos\CG"));
        assert_eq!(state.enabled_root_count(), 1);
        assert_eq!(state.enabled_roots(), vec![PathBuf::from(r"E:\Films")]);
        assert_eq!(
            state.active_excludes(),
            vec![
                PathBuf::from(r"D:\Videos\BANGUMI"),
                PathBuf::from(r"E:\Films\Extras")
            ]
        );

        state.page = Page::Tasks;
        let expanded_text = render_page(Page::Tasks, &mut state);
        assert!(
            expanded_text.contains(r"D:\Videos\BANGUMI"),
            "expanded root must list its excluded child: {expanded_text}"
        );
        assert!(
            expanded_text.contains(r"E:\Films\Extras"),
            "expanded second root must list its nested exclusion: {expanded_text}"
        );
        assert!(
            expanded_text.contains("取消排除"),
            "excluded rows keep the cancel action"
        );

        state.collapsed_roots.insert(root);
        let collapsed_text = render_page(Page::Tasks, &mut state);
        assert!(
            !collapsed_text.contains(r"D:\Videos\BANGUMI"),
            "collapsed root must hide the exclusions nested beneath it: {collapsed_text}"
        );
        assert!(
            collapsed_text.contains(r"E:\Films\Extras"),
            "collapsing one root must not hide another root's children: {collapsed_text}"
        );
    }

    #[test]
    fn directory_tree_draws_real_rounded_checkboxes_for_roots_and_exclusions() {
        let mut state = sample_state();
        state.roots = vec![PathBuf::from(r"D:\Videos")];
        state.excludes = vec![
            PathBuf::from(r"D:\Videos\BANGUMI"),
            PathBuf::from(r"D:\Videos\CG"),
            PathBuf::from(r"E:\Outside"),
        ];
        state.page = Page::Tasks;
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let engine = crate::engine::Engine::start(Config::default());
        let palette = Palette::light();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(900.0);
            let mut ctx_action = UiContext {
                ctx: &ctx,
                engine: &engine,
                action: AppAction::None,
            };
            show(ui, &mut ctx_action, &mut state, &palette);
        });
        output.textures_delta.clear();
        let mut checked_boxes = 0usize;
        let mut branch_guides = 0usize;
        for clipped in &output.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Rect(rect) => {
                        if rect.fill == palette.accent
                            && (rect.rect.width() - 21.0).abs() < 0.6
                            && (rect.rect.height() - 21.0).abs() < 0.6
                        {
                            checked_boxes += 1;
                        }
                    }
                    egui::epaint::Shape::LineSegment { .. } => branch_guides += 1,
                    _ => {}
                }
            }
        }
        // One root + three exclusions (two nested under the root and one outside it).
        assert_eq!(
            checked_boxes, 4,
            "every directory row must draw its enabled checkbox"
        );
        assert!(
            branch_guides >= 3,
            "leaf rows need tree guides and checked boxes need ticks"
        );
    }

    #[test]
    fn every_page_uses_rounded_soft_blue_header_tiles() {
        for page in Page::ALL {
            let mut state = sample_state();
            state.page = page;
            let ctx = egui::Context::default();
            crate::theme::install_style(&ctx);
            ctx.set_theme(egui::ThemePreference::Light);
            let engine = crate::engine::Engine::start(Config::default());
            let palette = Palette::light();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(900.0);
                let mut ctx_action = UiContext {
                    ctx: &ctx,
                    engine: &engine,
                    action: AppAction::None,
                };
                show(ui, &mut ctx_action, &mut state, &palette);
            });
            output.textures_delta.clear();
            let mut tile = false;
            for clipped in &output.shapes {
                let mut stack = vec![&clipped.shape];
                while let Some(shape) = stack.pop() {
                    match shape {
                        egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                        egui::epaint::Shape::Rect(rect)
                            if rect.fill == theme::ACCENT_SOFT
                                && (rect.rect.width() - 48.0).abs() < 0.5
                                && (rect.rect.height() - 48.0).abs() < 0.5 =>
                        {
                            tile = true;
                        }
                        _ => {}
                    }
                }
            }
            assert!(tile, "{page:?} header must use the soft-blue glyph tile");
        }
    }

    #[test]
    fn every_page_has_a_label_and_icon() {
        for page in Page::ALL {
            assert!(!page.label().is_empty());
            let _ = page.icon();
        }
    }
    fn text_shapes<'a>(
        output: &'a egui::FullOutput,
        needle: &str,
    ) -> Vec<&'a egui::epaint::TextShape> {
        let mut found = Vec::new();
        for clipped in &output.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Text(text) if text.galley.text().contains(needle) => {
                        found.push(text);
                    }
                    _ => {}
                }
            }
        }
        found
    }

    #[test]
    fn task_page_scrolls_to_reach_bottom_cards() {
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let palette = Palette::light();
        let engine = crate::engine::Engine::start(Config::default());
        let mut state = sample_state();
        state.page = Page::Tasks;
        for index in 0..14 {
            state
                .roots
                .push(PathBuf::from(format!(r"D:\Videos\Folder{index:02}")));
        }
        let mut task = crate::state::TaskState::new(TaskKind::Compare);
        task.stage = cs_core::Stage::Embedding;
        task.done = 38000;
        task.total = 200000;
        task.started = std::time::Instant::now();
        state.task = Some(task);
        state.last_scan = Some(cs_pipeline::ScanReport {
            roots: vec![PathBuf::from(r"D:\Videos")],
            found: 1078,
            cached: 595,
            scanned: 483,
            failed: 4,
            unreadable: 0,
            groups: 1,
            workers: 6,
            elapsed: std::time::Duration::from_secs(2 * 3600 + 6 * 60 + 5),
        });
        state.compare = Some(cs_pipeline::CompareReport {
            files: 1074,
            pairs: 12,
            groups: 6,
            reclaimable_bytes: 4096,
            elapsed: std::time::Duration::from_secs(8),
        });
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(900.0, 420.0));
        let render = |raw: egui::RawInput, state: &mut AppState| {
            let mut output = ctx.run_ui(raw, |ui| {
                ui.set_width(900.0);
                let mut ctx_action = UiContext {
                    ctx: &ctx,
                    engine: &engine,
                    action: AppAction::None,
                };
                show(ui, &mut ctx_action, state, &palette);
            });
            output.textures_delta.clear();
            output
        };
        let before = render(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.0),
                ..Default::default()
            },
            &mut state,
        );
        assert!(
            text_shapes(&before, "Folder10").is_empty(),
            "setup should overflow the viewport so the tenth directory is below the fold"
        );
        let mut after = before;
        for (step, with_wheel) in [(1usize, true), (2, false), (3, false), (4, false)] {
            let events = if with_wheel {
                vec![
                    egui::Event::PointerMoved(egui::pos2(450.0, 220.0)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0.0, -600.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: egui::Modifiers::default(),
                    },
                ]
            } else {
                Vec::new()
            };
            after = render(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(step as f64 * 0.1),
                    events,
                    ..Default::default()
                },
                &mut state,
            );
        }
        if text_shapes(&after, "Folder10").is_empty() {
            let mut texts = Vec::new();
            for clipped in &after.shapes {
                let mut stack = vec![&clipped.shape];
                while let Some(shape) = stack.pop() {
                    match shape {
                        egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                        egui::epaint::Shape::Text(text) => {
                            texts.push(format!("{}@{:.1}", text.galley.text(), text.pos.y));
                        }
                        _ => {}
                    }
                }
            }
            panic!(
                "wheel scrolling must reveal Folder10; texts after: {}",
                texts.join(" | ")
            );
        }
    }

    #[test]
    fn long_duration_in_last_scan_metric_stays_on_one_line_and_inside_panel() {
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let palette = Palette::light();
        let engine = crate::engine::Engine::start(Config::default());
        let mut state = sample_state();
        state.page = Page::Tasks;
        state.last_scan = Some(cs_pipeline::ScanReport {
            roots: vec![PathBuf::from(r"D:\Videos")],
            found: 1078,
            cached: 595,
            scanned: 483,
            failed: 4,
            unreadable: 0,
            groups: 1,
            workers: 6,
            elapsed: std::time::Duration::from_secs(2 * 3600 + 6 * 60 + 5),
        });
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    vec2(450.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.set_width(450.0);
                let mut ctx_action = UiContext {
                    ctx: &ctx,
                    engine: &engine,
                    action: AppAction::None,
                };
                show(ui, &mut ctx_action, &mut state, &palette);
            },
        );
        output.textures_delta.clear();
        let shapes = text_shapes(&output, "2h06m05s");
        assert!(!shapes.is_empty(), "duration metric was split or missing");
        let value = shapes
            .iter()
            .find(|shape| shape.galley.text() == "2h06m05s")
            .expect("whole duration must be one text run");
        assert_eq!(
            value.galley.rows.len(),
            1,
            "duration value must not wrap inside itself"
        );
        let right = value.pos.x + value.galley.rect.width();
        assert!(
            right <= 450.0 + 0.5,
            "duration must stay inside the 450px panel after wrapping as a whole block: right={right}"
        );
        let label = text_shapes(&output, "耗时")
            .into_iter()
            .find(|shape| shape.galley.text() == "耗时")
            .expect("耗时 label exists");
        assert!(
            (label.pos.x - value.pos.x).abs() < 2.0,
            "label and value stay together as one metric block"
        );
    }

    #[test]
    fn metric_separators_stay_put_while_numbers_change() {
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let palette = Palette::light();
        let engine = crate::engine::Engine::start(Config::default());
        let mut state = sample_state();
        state.page = Page::Tasks;
        let mut task = crate::state::TaskState::new(TaskKind::Compare);
        task.stage = cs_core::Stage::Embedding;
        task.total = 200_000;
        task.done = 68_000;
        task.found = 0;
        task.cached = 0;
        task.workers = 0;
        task.failures = 0;
        task.started = std::time::Instant::now();
        state.task = Some(task);
        let render = |state: &mut AppState| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        vec2(900.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(900.0);
                    let mut ctx_action = UiContext {
                        ctx: &ctx,
                        engine: &engine,
                        action: AppAction::None,
                    };
                    show(ui, &mut ctx_action, state, &palette);
                },
            );
            output.textures_delta.clear();
            let mut separators = Vec::new();
            for clipped in &output.shapes {
                let mut stack = vec![&clipped.shape];
                while let Some(shape) = stack.pop() {
                    match shape {
                        egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                        egui::epaint::Shape::Rect(rect)
                            if rect.fill == palette.border
                                && (rect.rect.width() - 1.0).abs() < 0.2
                                && (rect.rect.height() - 36.0).abs() < 0.5 =>
                        {
                            separators.push(rect.rect.center().x);
                        }
                        _ => {}
                    }
                }
            }
            separators.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            separators
        };
        let before = render(&mut state);
        assert_eq!(
            before.len(),
            6,
            "seven task metrics have six separators: {before:?}"
        );
        if let Some(task) = state.task.as_mut() {
            task.total = 9_999_999;
            task.done = 1;
            task.found = 42;
            task.cached = 7;
            task.workers = 6;
            task.failures = 3;
        }
        let after = render(&mut state);
        assert_eq!(after.len(), before.len(), "separator count must not change");
        for (index, (left, right)) in before.iter().zip(after.iter()).enumerate() {
            assert!(
                (left - right).abs() < 0.1,
                "separator {index} moved when digits changed: before={left}, after={right}"
            );
        }
    }

    #[test]
    fn ai_toggle_is_a_unified_button_without_help_icon_and_click_toggles_it() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime.dll");
        let model = dir.path().join("model.onnx");
        std::fs::write(&runtime, b"runtime").unwrap();
        std::fs::write(&model, b"model").unwrap();
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let palette = Palette::light();
        let engine = crate::engine::Engine::start(Config::default());
        let mut state = sample_state();
        state.page = Page::Tasks;
        state.cfg.ai.runtime_path = Some(runtime);
        state.cfg.ai.model_path = Some(model);
        state.cfg.ai.enabled = false;
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(900.0, 900.0));
        let render = |raw: egui::RawInput, state: &mut AppState| {
            let mut output = ctx.run_ui(raw, |ui| {
                ui.set_width(900.0);
                let mut ctx_action = UiContext {
                    ctx: &ctx,
                    engine: &engine,
                    action: AppAction::None,
                };
                show(ui, &mut ctx_action, state, &palette);
            });
            output.textures_delta.clear();
            output
        };
        let first = render(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.0),
                ..Default::default()
            },
            &mut state,
        );
        let has_help = first.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::epaint::Shape::Text(text) if text.galley.text().trim() == "?")
        });
        assert!(!has_help, "the ? help icon must be removed");
        let label = text_shapes(&first, "启用 AI 扫描")
            .into_iter()
            .next()
            .expect("AI toggle label exists");
        let label_rect = label.galley.rect.translate(label.pos.to_vec2());
        let center = label_rect.center();
        // The toggle uses the same 38px rounded secondary-button surface as its neighbours.
        let mut button_rect = None;
        let mut rects = Vec::new();
        for clipped in &first.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Rect(rect) => rects.push(rect.rect),
                    _ => {}
                }
            }
        }
        for rect in rects {
            if (rect.height() - 38.0).abs() < 0.6 && rect.width() > 60.0 && rect.contains(center) {
                button_rect = Some(rect);
            }
        }
        assert!(
            button_rect.is_some(),
            "AI toggle should be drawn as a 38px rounded button like adjacent buttons"
        );
        let press = render(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.1),
                events: vec![
                    egui::Event::PointerMoved(center),
                    egui::Event::PointerButton {
                        pos: center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                ..Default::default()
            },
            &mut state,
        );
        drop(press);
        let _release = render(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.2),
                events: vec![egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }],
                ..Default::default()
            },
            &mut state,
        );
        assert!(
            state.cfg.ai.enabled,
            "clicking the toggle button must enable AI scanning"
        );
        // The click is applied after this frame was painted; the next frame draws the
        // checked style from the updated state.
        let settled = render(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.3),
                events: vec![egui::Event::PointerMoved(egui::pos2(20.0, 20.0))],
                ..Default::default()
            },
            &mut state,
        );
        let mut checked_fill = false;
        for clipped in &settled.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Rect(rect)
                        if rect.fill == palette.selected
                            && (rect.rect.height() - 38.0).abs() < 0.6
                            && rect.rect.width() > 60.0 =>
                    {
                        checked_fill = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(
            checked_fill,
            "checked state should use the soft accent button fill"
        );
    }

    #[test]
    fn thumbnail_tile_long_chinese_name_is_truncated_and_clipped_inside_its_tile() {
        let mut state = sample_state();
        state.view = ViewMode::Thumbnails;
        let long_name = "12025年7月最新，【重磅】顶级NTR中文字幕完整版特别长文件名.mp4";
        state
            .library
            .groups
            .get_mut(&1)
            .expect("sample group")
            .members[0]
            .entry
            .path = PathBuf::from(r"D:\Videos").join(long_name);
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let palette = Palette::light();
        let engine = crate::engine::Engine::start(Config::default());
        state.page = Page::Duplicates;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(520.0);
            let mut ctx_action = UiContext {
                ctx: &ctx,
                engine: &engine,
                action: AppAction::None,
            };
            show(ui, &mut ctx_action, &mut state, &palette);
        });
        output.textures_delta.clear();
        let max_text_width = components::TILE_WIDTH - 2.0 * components::TILE_PAD;
        let shapes = text_shapes(&output, "12025年7月最新");
        assert!(!shapes.is_empty(), "tile file name is missing");
        let name = shapes[0];
        assert_eq!(name.galley.rows.len(), 1, "tile name must stay on one line");
        assert!(
            name.galley.rect.width() <= max_text_width + 0.5,
            "tile name measured {} px but tile text strip is only {max_text_width} px",
            name.galley.rect.width()
        );
        assert!(
            name.galley.text().ends_with('…'),
            "long tile name should end with an ellipsis: {}",
            name.galley.text()
        );
        let mut clipped_rect = None;
        for clipped in &output.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Text(text)
                        if text.galley.text().starts_with("12025年7月最新") =>
                    {
                        clipped_rect = Some(clipped.clip_rect);
                    }
                    _ => {}
                }
            }
        }
        let clip = clipped_rect.expect("name text is emitted");
        assert!(
            clip.width() <= max_text_width + 0.5,
            "tile text clip must end inside the tile: clip width={} max={max_text_width}",
            clip.width()
        );
    }
    #[test]
    fn duplicate_page_uses_checked_marks_and_one_batch_delete_button() {
        let mut state = sample_state();
        state.page = Page::Duplicates;
        let text = render_page(Page::Duplicates, &mut state);
        assert!(
            !text.contains("删除全部副本"),
            "the old per-group delete-all button must be gone: {text}"
        );
        assert!(
            !text.contains("删除所选"),
            "no batch delete button should appear before anything is marked: {text}"
        );
        assert!(
            text.contains("按规则批量标记"),
            "auto-mark rule button missing: {text}"
        );
        assert!(
            text.contains("先在视频左侧勾选要删除的文件"),
            "empty marking guidance missing: {text}"
        );

        state.delete_marks.insert(cs_core::FileId(2));
        state.delete_marks.insert(cs_core::FileId(3));
        let text = render_page(Page::Duplicates, &mut state);
        assert!(
            text.contains("删除所选（2）"),
            "one batch delete button missing: {text}"
        );
        assert!(
            text.contains("清空标记"),
            "clear marks button missing: {text}"
        );
        assert!(
            text.contains("已标记 2 个文件"),
            "marked count and size summary missing: {text}"
        );
        assert!(
            !text.contains("删除全部副本"),
            "only the batch delete action should remain: {text}"
        );
    }

    #[test]
    fn batch_delete_button_has_the_same_height_as_neighbouring_buttons() {
        let mut state = sample_state();
        state.page = Page::Duplicates;
        state.delete_marks.insert(cs_core::FileId(2));
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let palette = Palette::light();
        let engine = crate::engine::Engine::start(Config::default());
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    vec2(1100.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.set_width(1100.0);
                let mut ctx_action = UiContext {
                    ctx: &ctx,
                    engine: &engine,
                    action: AppAction::None,
                };
                show(ui, &mut ctx_action, &mut state, &palette);
            },
        );
        output.textures_delta.clear();
        let mut rects = Vec::new();
        let mut labels = Vec::new();
        for clipped in &output.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Rect(rect) => rects.push(rect.rect),
                    egui::epaint::Shape::Text(text) => labels.push(text.clone()),
                    _ => {}
                }
            }
        }
        let mut heights = Vec::new();
        for expected in ["按规则批量标记", "删除所选（1）", "清空标记"] {
            let center = labels
                .iter()
                .find(|text| text.galley.text() == expected)
                .map(|text| text.galley.rect.translate(text.pos.to_vec2()).center())
                .unwrap_or_else(|| panic!("button label missing: {expected}"));
            let button = rects
                .iter()
                .filter(|rect| {
                    rect.contains(center)
                        && rect.height() >= 30.0
                        && rect.height() <= 46.0
                        && rect.width() > 50.0
                })
                .min_by(|a, b| {
                    a.width()
                        .partial_cmp(&b.width())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap_or_else(|| panic!("button surface missing for {expected}"));
            heights.push(button.height());
        }
        for height in &heights {
            assert!(
                (height - heights[0]).abs() < 0.1,
                "delete button and neighbours must share one height: {heights:?}"
            );
            assert!(
                (height - 38.0).abs() < 0.1,
                "standard secondary height is 38: {heights:?}"
            );
        }
    }

    #[test]
    fn auto_mark_panel_explains_quality_rules_and_optional_limits() {
        let mut state = sample_state();
        state.page = Page::Duplicates;
        state.mark_panel_open = true;
        let text = render_page(Page::Duplicates, &mut state);
        for expected in [
            "按规则批量标记要删除的副本",
            "综合质量优先（推荐）",
            "分辨率 50% + 码率 30% + 时长 20%",
            "只标记时长不超过",
            "只标记体积不超过",
            "按此规则标记（1）",
            "预计释放",
            "片段成员不会自动标记",
            "会替换当前已勾选的标记",
        ] {
            assert!(
                text.contains(expected),
                "auto-mark panel missing {expected}: {text}"
            );
        }
        state.mark_max_duration_mins = Some(1);
        state.mark_max_size_mb = Some(1);
        let text = render_page(Page::Duplicates, &mut state);
        assert!(
            text.contains("按此规则标记（0）"),
            "limits should filter the preview: {text}"
        );
        assert!(
            text.contains("超出时长/体积限制，不会自动标记"),
            "panel must explain why candidates were skipped: {text}"
        );
    }

    #[test]
    fn folder_path_is_visible_on_duplicate_member_rows() {
        let mut state = sample_state();
        state
            .library
            .groups
            .get_mut(&1)
            .expect("sample group")
            .members[0]
            .entry
            .path = PathBuf::from(r"D:\Videos\收藏合集\source.mp4");
        let text = render_page(Page::Duplicates, &mut state);
        let meta = text
            .lines()
            .find(|line| {
                line.starts_with("4:00 · ") && !line.contains("source") && line.contains("1000 B")
            })
            .unwrap_or_else(|| panic!("source metadata line missing: {text}"));
        assert!(
            meta.contains(r"D:\Videos\收藏合集"),
            "folder path should appear beside metadata: {meta}"
        );
    }
}
