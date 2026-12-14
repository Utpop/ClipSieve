//! Window chrome: the toolbar, the navigation rail, the detail panel and the status
//! bar. These are the regions that stay put while the central page changes.

use std::path::PathBuf;

use cs_core::MemberRole;
use egui::{vec2, Align, Color32, Layout, RichText, Stroke, Ui};

use crate::app::{AppAction, UiContext};
use crate::components::{
    self, algorithm_chips, badge, caption, kind_label, kv, role_color, role_label, section_title,
    PREVIEW_H, PREVIEW_W,
};
use crate::icons::{self, Icon};
use crate::model::{format_bytes, format_clock, format_clock_precise, format_percent, Page};
use crate::state::AppState;
use crate::theme::{self, Palette};

/// The top toolbar.
pub fn toolbar(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    ui.horizontal_centered(|ui| {
        ui.label(
            RichText::new("ClipSieve")
                .text_style(egui::TextStyle::Heading)
                .color(palette.text),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new("重复视频与片段查找")
                .text_style(icons::TextStyleName::Caption.font())
                .color(palette.text_weak),
        );
        separator(ui, palette);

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
        let busy = state.is_busy();
        if icons::labeled_button(ui, Icon::Play, "开始扫描", palette.accent, true, !busy).clicked()
        {
            ctx.action = AppAction::StartScan;
        }
        let paused = state.task.as_ref().is_some_and(|t| t.paused);
        let pause_enabled = state.task.is_some();
        let pause_label = if paused { "继续" } else { "暂停" };
        let pause_icon = if paused { Icon::Play } else { Icon::Pause };
        if icons::labeled_button(
            ui,
            pause_icon,
            pause_label,
            palette.accent,
            false,
            pause_enabled,
        )
        .clicked()
        {
            ctx.action = if paused {
                AppAction::Resume
            } else {
                AppAction::Pause
            };
        }
        if icons::labeled_button(ui, Icon::Stop, "停止", theme::DANGER, false, busy).clicked() {
            ctx.action = AppAction::Stop;
        }
        separator(ui, palette);
        if icons::labeled_button(ui, Icon::Copy, "比对", palette.accent, false, !busy).clicked() {
            ctx.action = AppAction::StartCompare;
        }

        // Search sits next to the actions rather than in the page toolbar so it is
        // reachable from every page, including the ones that do not list files.
        let search_width = 200.0_f32.min((ui.available_width() - 220.0).max(120.0));
        let response = ui.add_sized(
            [search_width, 24.0],
            egui::TextEdit::singleline(&mut state.search)
                .hint_text("搜索")
                .desired_width(search_width),
        );
        if response.changed() {
            state.filter.query.clone_from(&state.search);
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icons::button(ui, Icon::Settings, 16.0, palette.text_weak)
                .on_hover_text("设置")
                .clicked()
            {
                state.page = Page::Settings;
            }
            if icons::button(ui, Icon::Filter, 16.0, palette.text_weak)
                .on_hover_text("筛选")
                .clicked()
            {
                state.filter_open = !state.filter_open;
            }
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
            if busy {
                let color = if paused { theme::WARN } else { palette.accent };
                ui.label(
                    RichText::new(if paused { "已暂停" } else { "运行中" })
                        .text_style(icons::TextStyleName::Caption.font())
                        .color(color),
                );
            }
        });
    });
}

fn separator(ui: &mut Ui, palette: &Palette) {
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(vec2(1.0, 20.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0, palette.border);
    ui.add_space(4.0);
}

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
            egui::FontId::new(13.0, egui::FontFamily::Proportional),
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
    ui.add_space(8.0);

    caption(ui, palette, "扫描目录");
    ui.add_space(2.0);
    if state.roots.is_empty() {
        caption(ui, palette, "未添加");
    } else {
        for root in &state.roots {
            ui.horizontal(|ui| {
                icons::show(ui, 12.0, Icon::Folder, palette.text_weak);
                ui.add(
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
            });
        }
    }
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
    let texture = state
        .images
        .preview(ctx.ctx, ctx.engine, &entry.path, preview_ts);

    let width = ui.available_width();
    let height = width * PREVIEW_H as f32 / PREVIEW_W as f32;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), egui::Sense::click());
    components::thumbnail_slot(ui, rect, texture, palette);
    if response.clicked() {
        ctx.action = AppAction::Reveal(entry.path.clone());
    }
    response.on_hover_text("点击在资源管理器中显示");

    ui.add_space(8.0);
    ui.label(
        RichText::new(entry.name())
            .text_style(egui::TextStyle::Body)
            .color(palette.text)
            .strong(),
    );
    caption(ui, palette, &entry.folder());
    ui.add_space(6.0);

    kv(ui, palette, "时长", &entry.duration_text());
    kv(ui, palette, "大小", &format_bytes(entry.size));
    kv(ui, palette, "分辨率", &entry.resolution_text());
    if !entry.codec.is_empty() {
        kv(ui, palette, "编码", &entry.codec);
    }
    kv(
        ui,
        palette,
        "状态",
        match entry.status {
            cs_store::FileStatus::Ok => "正常",
            cs_store::FileStatus::NoAudio => "无音轨",
            cs_store::FileStatus::DecodeFailed => "解码失败",
            cs_store::FileStatus::Missing => "文件缺失",
        },
    );

    ui.add_space(8.0);
    section_title(ui, palette, "指纹");
    kv(ui, palette, "画面样本", &entry.stat.samples.to_string());
    kv(ui, palette, "音频词", &entry.stat.words.to_string());
    if let Some(state_name) = &entry.stat.audio_state {
        kv(ui, palette, "音频状态", state_name);
    }
    kv(ui, palette, "嵌入帧", &entry.stat.dense_frames.to_string());
    if let Some(interval) = entry.stat.dense_interval_ms {
        kv(ui, palette, "采样间隔", &format!("{interval} ms"));
    }

    ui.add_space(8.0);
    section_title(ui, palette, "匹配");
    let mut matches = 0usize;
    for pair in &state.library.pairs {
        if pair.a != entry.id && pair.b != entry.id {
            continue;
        }
        matches += 1;
        let other = if pair.a == entry.id { pair.b } else { pair.a };
        let other_name = state
            .library
            .files
            .get(&other)
            .map_or_else(|| format!("#{}", other.0), |e| e.name());
        egui::Frame::new()
            .fill(palette.surface_raised)
            .corner_radius(egui::CornerRadius::same(theme::RADIUS_SMALL))
            .inner_margin(6)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    badge(ui, kind_label(pair.kind), palette.accent, false);
                    ui.label(
                        RichText::new(format_percent(pair.best_score()))
                            .text_style(icons::TextStyleName::Caption.font())
                            .color(palette.text_weak),
                    );
                });
                ui.label(
                    RichText::new(other_name)
                        .text_style(egui::TextStyle::Body)
                        .color(palette.text),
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
                ui.horizontal(|ui| {
                    algorithm_chips(ui, pair.algorithms, palette);
                });
            });
        ui.add_space(4.0);
    }
    if matches == 0 {
        caption(ui, palette, "没有匹配对");
    }

    ui.add_space(10.0);
    section_title(ui, palette, "操作");
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if icons::labeled_button(ui, Icon::Folder, "显示", palette.accent, false, true).clicked()
        {
            ctx.action = AppAction::Reveal(entry.path.clone());
        }
        if icons::labeled_button(ui, Icon::Trash, "删除", theme::DANGER, false, true).clicked() {
            ctx.action = AppAction::AskDelete(vec![entry.id]);
        }
    });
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
            .map(|m| m.role)
            .unwrap_or(MemberRole::Copy);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            badge(ui, role_label(role), role_color(role), false);
            caption(ui, palette, &format!("属于组 {}", group.id));
        });
    }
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
    #[test]
    fn folder_picking_is_never_called_from_a_test() {
        // The picker opens a native dialog, so the only thing worth asserting here is
        // that the module compiles without a window and that the helper has the
        // signature the action handler expects.
        let f: fn() -> Vec<std::path::PathBuf> = super::pick_folders;
        let _ = f;
    }
}
