//! Window chrome: the toolbar, the navigation rail, the detail panel and the status
//! bar. These are the regions that stay put while the central page changes.

use std::path::PathBuf;

use cs_core::MemberRole;
use egui::{vec2, Align, Color32, Layout, RichText, Stroke, Ui};

use crate::app::{AppAction, UiContext};
use crate::components::{
    self, algorithm_chips, badge, caption, kind_label, role_color, role_label, section_title,
    PREVIEW_H, PREVIEW_W,
};
use crate::icons::{self, Icon};
use crate::model::{format_bytes, format_clock, format_clock_precise, format_percent, Page};
use crate::state::AppState;
use crate::theme::{self, Palette};

/// The top toolbar.
///
/// The wordmark lives in the window title bar and in the taskbar, not here: repeating
/// it inside the toolbar spent a third of the width on text the user already read, and
/// pushed the actions away from the left edge where they are easiest to hit.
pub fn toolbar(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    ui.horizontal_centered(|ui| {
        // No action buttons here. Adding a folder, starting a scan, starting a comparison,
        // pausing and stopping all live on the page that owns them — 扫描任务 draws them in
        // the folder card and in the running card, where the state they act on is visible.
        // The copies in this strip were the same five actions one click away from
        // themselves, and they were also the only ones that could be pressed while the page
        // showing the real progress said something different.
        //
        // What stays is the part that is not duplicated anywhere: the run state, and the
        // three window level commands.
        let busy = state.is_busy();
        let paused = state.task.as_ref().is_some_and(|t| t.paused);
        if busy {
            let color = if paused { theme::WARN } else { palette.accent };
            ui.label(
                RichText::new(if paused { "已暂停" } else { "运行中" })
                    .text_style(icons::TextStyleName::Caption.font())
                    .color(color),
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icons::button(ui, Icon::Settings, 16.0, palette.text_weak)
                .on_hover_text("设置")
                .clicked()
            {
                state.page = Page::Settings;
            }
            // The filter button is deliberately absent here: every library page has its
            // own filter button next to the search field, and two controls that open the
            // same popup on the same screen is one control too many.
            if icons::button(ui, Icon::Export, 16.0, palette.text_weak)
                .on_hover_text("导出报告")
                .clicked()
            {
                ctx.action = AppAction::Export;
            }
            if icons::button(ui, Icon::Refresh, 16.0, palette.text_weak)
                .on_hover_text("重新载入库")
                .clicked()
            {
                ctx.action = AppAction::Reload;
            }
        });
    });
}

/// The filter panel, drawn directly under the library toolbar while it is open.
///
/// It is a separate function rather than part of the toolbar row because the toolbar
/// is laid out horizontally at a fixed height: a panel inside it would be clipped to
/// the toolbar strip.
pub fn filter_popup(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    if !state.flags.filter_open {
        return;
    }
    egui::Frame::new()
        .fill(palette.surface_raised)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(theme::RADIUS))
        .inner_margin(8)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                caption(ui, palette, "最短秒数");
                ui.add(egui::DragValue::new(&mut state.filter.min_secs).range(0.0..=86_400.0));
                caption(ui, palette, "最长秒数");
                ui.add(egui::DragValue::new(&mut state.filter.max_secs).range(0.0..=86_400.0));
                ui.checkbox(&mut state.filter.hide_failed, "隐藏解码失败");
                ui.checkbox(&mut state.filter.require_audio, "仅含有音轨");
                if ui.button("清除").clicked() {
                    state.filter = crate::model::Filter::default();
                    state.search.clear();
                }
                if ui.button("关闭").clicked() {
                    state.flags.filter_open = false;
                }
            });
        });
}

/// Centre of the icon column in the navigation rail.
const NAV_ICON_X: f32 = 20.0;
/// Left edge of the label column in the navigation rail.
const NAV_LABEL_X: f32 = 36.0;

/// Point size of a navigation label.
///
/// Chinese labels are rendered by Microsoft YaHei without hinting, and at 13 px a dense
/// character such as 历 loses the thin strokes inside 力 to the pixel grid. 14 px is the
/// smallest size at which every navigation entry stays readable.
const NAV_LABEL_SIZE: f32 = 14.0;

/// The left navigation rail.
pub fn nav(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    ui.add_space(6.0);
    for page in Page::ALL {
        let count = match page {
            Page::History | Page::Settings => None,
            other => Some(state.library.count_for(other)),
        };
        let active = state.page == page;
        let height = 30.0;
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), egui::Sense::click());
        let bg = if active {
            palette.selected
        } else if response.hovered() {
            palette.hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(theme::RADIUS_SMALL), bg);
        }
        if active {
            // A left accent bar is what tells the user which page is current without
            // relying on colour alone.
            let bar = egui::Rect::from_min_size(
                egui::pos2(rect.left() + 1.0, rect.top() + 5.0),
                vec2(2.0, rect.height() - 10.0),
            );
            ui.painter()
                .rect_filled(bar, egui::CornerRadius::same(1), palette.accent);
        }
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 20.0, rect.center().y),
            vec2(icons::NAV_SIZE, icons::NAV_SIZE),
        );
        icons::paint(
            ui.painter(),
            icon_rect,
            page.icon(),
            if active {
                palette.accent
            } else {
                palette.text_weak
            },
        );
        ui.painter().text(
            egui::pos2(rect.left() + 36.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            page.label(),
            // 14 rather than 13: Chinese labels are rendered by Microsoft YaHei without
            // hinting, and at 13 px a dense character such as 历 loses the two diagonal
            // strokes of its inner 力 to the pixel grid. The label column has room for it
            // and the extra point is what makes every nav entry readable.
            egui::FontId::new(NAV_LABEL_SIZE, egui::FontFamily::Proportional),
            if active {
                palette.text
            } else {
                palette.text_weak
            },
        );
        if let Some(count) = count {
            ui.painter().text(
                egui::pos2(rect.right() - 8.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                count.to_string(),
                egui::FontId::new(11.0, egui::FontFamily::Proportional),
                palette.text_weak,
            );
        }
        if response.clicked() {
            state.page = page;
        }
    }

    ui.add_space(10.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0, palette.border);
    ui.add_space(6.0);

    // The folder list is drawn in the same two columns as the page entries above it:
    // the icon under the page icons, the name under the page labels. Drawn flush with
    // the rail edge it read as an unrelated block hanging off the navigation.
    // The heading is one painted row in the same two columns as the page entries above
    // it: folder icon under the page icons, label under the page labels. Built from a
    // horizontal layout instead, the item spacing pushed the label eight pixels past the
    // column and the block read as text floating next to the rail.
    let (heading, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), 18.0), egui::Sense::hover());
    icons::paint(
        ui.painter(),
        egui::Rect::from_center_size(
            egui::pos2(heading.left() + NAV_ICON_X, heading.center().y),
            vec2(11.0, 11.0),
        ),
        Icon::Folder,
        palette.text_weak,
    );
    ui.painter().text(
        egui::pos2(heading.left() + NAV_LABEL_X, heading.center().y),
        egui::Align2::LEFT_CENTER,
        "扫描目录",
        icons::TextStyleName::Caption
            .font()
            .resolve(ui.style())
            .clone(),
        palette.text_weak,
    );
    ui.add_space(2.0);
    egui::ScrollArea::vertical()
        .id_salt("nav-roots")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if state.roots.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(NAV_LABEL_X);
                    caption(ui, palette, "未添加");
                });
            }
            for root in &state.roots {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 20.0), egui::Sense::hover());
                let icon_rect = egui::Rect::from_center_size(
                    egui::pos2(rect.left() + NAV_ICON_X, rect.center().y),
                    vec2(12.0, 12.0),
                );
                icons::paint(ui.painter(), icon_rect, Icon::Folder, palette.text_weak);
                let mut row = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(egui::Rect::from_min_max(
                            egui::pos2(rect.left() + NAV_LABEL_X, rect.top()),
                            egui::pos2(rect.right() - 4.0, rect.bottom()),
                        ))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                row.add(
                    egui::Label::new(
                        RichText::new(
                            root.file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| root.display().to_string()),
                        )
                        .text_style(icons::TextStyleName::Caption.font())
                        .color(palette.text_weak),
                    )
                    .truncate(),
                )
                .on_hover_text(root.display().to_string());
            }
        });
}

/// The right detail panel.
pub fn detail(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    let Some(entry) = state.focused_entry() else {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            icons::show(ui, 24.0, Icon::Info, palette.text_weak.gamma_multiply(0.6));
            ui.add_space(6.0);
            caption(ui, palette, "选中一个文件查看详情");
        });
        return;
    };

    let preview_ts = entry.duration_ms / 3;
    let texture = state.images.preview(ctx.engine, &entry.path, preview_ts);

    // The preview is capped rather than scaled to the pane width. At the default width
    // the 16:9 frame alone was 180 px of an 700 px column, and with a file name, two
    // sections of five key/value rows and a match list beneath it the panel scrolled for
    // every file. A capped frame plus a two column grid puts everything above the fold.
    let width = ui.available_width();
    let height = (width * PREVIEW_H as f32 / PREVIEW_W as f32).min(DETAIL_PREVIEW_H);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), egui::Sense::click());
    components::thumbnail_slot(ui, rect, texture, palette);
    if response.clicked() {
        ctx.action = AppAction::Reveal(entry.path.clone());
    }
    response.on_hover_text("点击在资源管理器中显示");

    ui.add_space(6.0);
    ui.add(
        egui::Label::new(
            RichText::new(entry.name())
                .text_style(egui::TextStyle::Body)
                .color(palette.text)
                .strong(),
        )
        .truncate(),
    );
    let folder = entry.folder();
    ui.add(
        egui::Label::new(
            RichText::new(&folder)
                .text_style(icons::TextStyleName::Caption.font())
                .color(palette.text_weak),
        )
        .truncate(),
    )
    .on_hover_text(folder);
    ui.add_space(4.0);

    // Two key/value pairs per row: five stacked rows spent 84 px on four facts and a
    // codec, which is the bulk of the waste this panel had.
    pair_kv(
        ui,
        palette,
        &[
            ("时长", entry.duration_text()),
            ("大小", format_bytes(entry.size)),
        ],
    );
    pair_kv(
        ui,
        palette,
        &[
            ("分辨率", entry.resolution_text()),
            (
                "编码",
                if entry.codec.is_empty() {
                    "—".to_string()
                } else {
                    entry.codec.clone()
                },
            ),
        ],
    );
    pair_kv(
        ui,
        palette,
        &[
            ("状态", status_text(entry.status)),
            ("嵌入帧", entry.stat.dense_frames.to_string()),
        ],
    );

    ui.add_space(6.0);
    // The fingerprint counters read as one sentence rather than as five more rows.
    let mut stat_line = format!(
        "画面样本 {} · 音频词 {}",
        entry.stat.samples, entry.stat.words
    );
    if let Some(state_name) = &entry.stat.audio_state {
        stat_line.push_str(" · 音频 ");
        stat_line.push_str(state_name);
    }
    if let Some(interval) = entry.stat.dense_interval_ms {
        stat_line.push_str(&format!(" · 间隔 {interval} ms"));
    }
    ui.add(
        egui::Label::new(
            RichText::new(stat_line)
                .text_style(icons::TextStyleName::Caption.font())
                .color(palette.text_weak),
        )
        .wrap(),
    );

    ui.add_space(6.0);
    let related: Vec<&crate::model::PairView> = state
        .library
        .pairs
        .iter()
        .filter(|pair| pair.a == entry.id || pair.b == entry.id)
        .collect();
    ui.horizontal(|ui| {
        section_title(ui, palette, "匹配");
        caption(ui, palette, &format!("{} 对", related.len()));
    });
    ui.add_space(2.0);
    if related.is_empty() {
        caption(ui, palette, "没有匹配对");
    }
    for pair in related {
        let other = if pair.a == entry.id { pair.b } else { pair.a };
        let other_name = state
            .library
            .files
            .get(&other)
            .map_or_else(|| format!("#{}", other.0), |e| e.name());
        // One compact card per match: the kind and score on the first line, the other
        // file on the second, and the numeric evidence on a third. The earlier version
        // stacked a badge row, a name row, an offsets row and a chips row, which at four
        // or more matches pushed the operations off the bottom of the panel.
        egui::Frame::new()
            .fill(palette.surface_raised)
            .corner_radius(egui::CornerRadius::same(theme::RADIUS_SMALL))
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    badge(ui, kind_label(pair.kind), palette.accent, false);
                    caption(ui, palette, &format_percent(pair.best_score()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        algorithm_chips(ui, pair.algorithms, palette);
                    });
                });
                ui.add(
                    egui::Label::new(
                        RichText::new(other_name)
                            .text_style(egui::TextStyle::Body)
                            .color(palette.text),
                    )
                    .truncate(),
                );
                if pair.kind.is_containment() {
                    caption(
                        ui,
                        palette,
                        &format!(
                            "偏移 {} · 共享 {}",
                            format_clock_precise(pair.offset_ms),
                            format_clock(pair.shared_ms())
                        ),
                    );
                }
            });
        ui.add_space(3.0);
    }

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if icons::labeled_button(ui, Icon::Folder, "显示", palette.accent, false, true).clicked()
        {
            ctx.action = AppAction::Reveal(entry.path.clone());
        }
        if icons::labeled_button(ui, Icon::Trash, "删除", theme::DANGER, false, true).clicked() {
            ctx.action = AppAction::AskDelete(vec![entry.id]);
        }
        // The group this file belongs to is part of its identity, so it sits on the
        // operations row instead of taking a section of its own.
        if let Some(group) = state
            .library
            .groups
            .values()
            .find(|g| g.members.iter().any(|m| m.entry.id == entry.id))
        {
            let role = group
                .members
                .iter()
                .find(|m| m.entry.id == entry.id)
                .map_or(MemberRole::Copy, |m| m.role);
            badge(ui, role_label(role), role_color(role), false);
            caption(ui, palette, &format!("组 {}", group.id));
        }
    });
}

/// Height the detail preview is capped at.
const DETAIL_PREVIEW_H: f32 = 132.0;

/// Writes one or two key/value pairs side by side.
///
/// The detail panel is a narrow column, so a single pair per row wasted half of its
/// width and turned five facts into five lines. Two per row keeps the labels aligned by
/// giving each cell a fixed width instead of letting the value push the next label.
fn pair_kv(ui: &mut Ui, palette: &Palette, pairs: &[(&str, String)]) {
    let cell = (ui.available_width() / pairs.len().max(1) as f32).max(80.0);
    ui.horizontal(|ui| {
        for (label, value) in pairs {
            ui.allocate_ui_with_layout(
                vec2(cell, 18.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    caption(ui, palette, label);
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(value)
                                .text_style(egui::TextStyle::Body)
                                .color(palette.text),
                        )
                        .truncate(),
                    );
                },
            );
        }
    });
}

/// Label of a file status.
fn status_text(status: cs_store::FileStatus) -> String {
    match status {
        cs_store::FileStatus::Ok => "正常",
        cs_store::FileStatus::NoAudio => "无音轨",
        cs_store::FileStatus::DecodeFailed => "解码失败",
        cs_store::FileStatus::Missing => "文件缺失",
    }
    .to_string()
}

/// The bottom status bar.
pub fn status_bar(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    ui.horizontal_centered(|ui| {
        let (text, color) = match &state.task {
            Some(task) => {
                let eta = task
                    .eta()
                    .map(|d| format!(" · 剩余 {}s", d.as_secs()))
                    .unwrap_or_default();
                (
                    format!(
                        "{} · {} · {}/{}{}",
                        task.kind.label(),
                        if task.paused {
                            "已暂停"
                        } else {
                            task.stage_label()
                        },
                        task.done,
                        task.total.max(task.done),
                        eta
                    ),
                    if task.paused {
                        theme::WARN
                    } else {
                        palette.accent
                    },
                )
            }
            None if state.loading => ("正在载入数据库".to_string(), palette.text_weak),
            None => (
                format!(
                    "就绪 · {} 个文件 · {} 组",
                    state.library.total_files,
                    state.library.groups.len()
                ),
                palette.text_weak,
            ),
        };
        ui.label(
            RichText::new(text)
                .text_style(icons::TextStyleName::Caption.font())
                .color(color),
        );

        if let Some(task) = &state.task {
            ui.add_space(8.0);
            let width = (ui.available_width() - 260.0).max(80.0);
            let (rect, _) = ui.allocate_exact_size(vec2(width, 5.0), egui::Sense::hover());
            let radius = egui::CornerRadius::same(3);
            ui.painter()
                .rect_filled(rect, radius, palette.surface_raised);
            let filled = egui::Rect::from_min_max(
                rect.min,
                egui::pos2(rect.left() + rect.width() * task.ratio(), rect.bottom()),
            );
            if filled.width() > 0.5 {
                ui.painter().rect_filled(filled, radius, color);
            }
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some((message, is_error)) = &state.toast {
                let color = if *is_error {
                    theme::DANGER
                } else {
                    palette.text_weak
                };
                ui.label(
                    RichText::new(message)
                        .text_style(icons::TextStyleName::Caption.font())
                        .color(color),
                );
            }
            if state.selection.is_empty() {
                caption(ui, palette, "Ctrl+单击多选 · Delete 删除 · F5 刷新");
            } else {
                caption(ui, palette, &format!("已选 {} 项", state.selection.len()));
            }
        });
    });
}

/// The dismissible error banner above the status bar.
pub fn error_banner(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    let Some(message) = state.error.clone() else {
        return;
    };
    egui::Frame::new()
        .fill(if palette.dark {
            Color32::from_rgb(0x44, 0x1E, 0x1E)
        } else {
            Color32::from_rgb(0xFD, 0xEB, 0xE9)
        })
        .stroke(Stroke::new(1.0, theme::DANGER))
        .corner_radius(egui::CornerRadius::same(theme::RADIUS_SMALL))
        .inner_margin(8)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, 14.0, Icon::Alert, theme::DANGER);
                ui.add(
                    egui::Label::new(
                        RichText::new(&message)
                            .text_style(egui::TextStyle::Body)
                            .color(palette.text),
                    )
                    .truncate(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icons::button(ui, Icon::Close, 12.0, palette.text_weak).clicked() {
                        state.error = None;
                    }
                });
            });
        });
}

/// Paths selected by the folder picker, once they arrive.
pub fn pick_folders() -> Vec<PathBuf> {
    rfd::FileDialog::new().pick_folders().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    /// The navigation label size is the smallest one that keeps CJK strokes apart.
    ///
    /// The assertion pins the value so a future "let us make the rail tighter" change has
    /// to consider the characters it is shrinking; the reasoning is in the constant. The
    /// rendered result is checked by `examples/glyphprobe.rs`.
    #[test]
    fn the_navigation_label_size_stays_readable() {
        let size = super::NAV_LABEL_SIZE;
        assert!(
            size >= 14.0,
            "14 px is the floor for unhinted CJK; got {size}"
        );
        assert!(
            size <= 16.0,
            "a larger label no longer fits the rail: {size}"
        );
    }

    #[test]
    fn the_toolbar_does_not_repeat_the_page_actions() {
        // Adding a folder, starting a scan, starting a comparison, pausing and stopping
        // belong to 扫描任务: that page draws them next to the progress they act on. The
        // toolbar copies were the same five actions one click away from themselves.
        let source = include_str!("shell.rs");
        let toolbar = source
            .split("pub fn toolbar")
            .nth(1)
            .expect("the toolbar function exists")
            .split("/// The filter panel")
            .next()
            .expect("the toolbar ends before the filter panel");
        // The assertion looks for a button built with that label rather than for the bare
        // word: the run state legitimately says "已暂停", which contains "暂停".
        for label in ["添加目录", "开始扫描", "停止", "比对", "暂停"] {
            let quoted = format!("\"{label}\"");
            assert!(
                !toolbar.contains(&quoted),
                "{label} must live on the page that owns it, not in the toolbar"
            );
        }
        assert!(
            !toolbar.contains("labeled_button"),
            "the toolbar draws no action buttons at all"
        );
        for kept in ["Icon::Refresh", "Icon::Export", "Icon::Settings"] {
            assert!(toolbar.contains(kept), "{kept} stays in the toolbar");
        }
    }

    #[test]
    fn folder_picking_is_never_called_from_a_test() {
        // The picker opens a native dialog, so the only thing worth asserting here is
        // that the module compiles without a window and that the helper has the
        // signature the action handler expects.
        let f: fn() -> Vec<std::path::PathBuf> = super::pick_folders;
        let _ = f;
    }
}
