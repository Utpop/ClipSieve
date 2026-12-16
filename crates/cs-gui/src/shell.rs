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
use crate::model::{
    format_bytes, format_clock, format_clock_precise, format_duration, format_percent, Page,
};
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
        // What is here is what exists nowhere else: the run state, where the database lives,
        // and the shortcut sheet. Nothing in this strip appears on any page.
        let busy = state.is_busy();
        let paused = state.task.as_ref().is_some_and(|t| t.paused);
        if busy {
            let color = if paused { theme::WARN } else { palette.accent };
            ui.label(
                RichText::new(if paused { "已暂停" } else { "运行中" })
                    .text_style(icons::TextStyleName::Caption.font())
                    .color(color),
            );
        } else {
            // The idle counterpart of the same slot: an empty strip where the state used to
            // be reads as a broken toolbar, and the count is the one number the user wants
            // before starting a run.
            ui.label(
                RichText::new(format!(
                    "就绪 · {} 个文件 · {} 组",
                    state.library.total_files,
                    state.library.groups.len()
                ))
                .text_style(icons::TextStyleName::Caption.font())
                .color(palette.text_weak),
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
                .on_hover_text("导出报告 (Ctrl+S)")
                .clicked()
            {
                ctx.action = AppAction::Export;
            }
            if icons::button(ui, Icon::Refresh, 16.0, palette.text_weak)
                .on_hover_text("重新载入库 (F5)")
                .clicked()
            {
                ctx.action = AppAction::Reload;
            }
            if icons::button(ui, Icon::Info, 16.0, palette.text_weak)
                .on_hover_text("快捷键与数据位置")
                .clicked()
            {
                state.flags.help_open = !state.flags.help_open;
            }
            // Where the library actually lives. The data directory is a real question —
            // portable installs, backups, "why did my library disappear on the other
            // machine" — and it is answered nowhere else in the window.
            let db = data_directory_label();
            if icons::button(ui, Icon::Folder, 16.0, palette.text_weak)
                .on_hover_text(format!("数据目录：{db}\n点击打开"))
                .clicked()
            {
                ctx.action = AppAction::Reveal(data_directory_path());
            }
        });
    });
}

/// Opens the shortcut sheet and the data directory note under the toolbar.
///
/// It is a panel rather than a modal dialog because nothing here needs an answer: the
/// user reads it and continues, and a modal would block the scanning that is still
/// running behind it.
pub fn help_sheet(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    if !state.flags.help_open {
        return;
    }
    egui::Frame::new()
        .fill(palette.surface_raised)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(theme::RADIUS))
        .inner_margin(10)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                section_title(ui, palette, "快捷键");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icons::button(ui, Icon::Close, 12.0, palette.text_weak).clicked() {
                        state.flags.help_open = false;
                    }
                });
            });
            ui.add_space(4.0);
            // Two columns so the sheet stays short: twelve rows stacked vertically would
            // push the page down for a reference nobody reads twice.
            egui::Grid::new("shortcut-sheet")
                .num_columns(4)
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    for (index, (keys, what)) in SHORTCUTS.iter().enumerate() {
                        caption(ui, palette, keys);
                        ui.label(
                            RichText::new(*what)
                                .text_style(egui::TextStyle::Body)
                                .color(palette.text),
                        );
                        if index % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
            ui.add_space(6.0);
            caption(
                ui,
                palette,
                &format!("数据目录：{}", data_directory_label()),
            );
        });
}

/// Every global shortcut, in the order the sheet lists them.
///
/// Kept next to the drawing code rather than in `app.rs` where the keys are handled: a
/// table that lives anywhere else drifts from the binding the first time one changes.
const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+O", "添加目录"),
    ("Ctrl+S", "导出报告"),
    ("F5", "重新载入库"),
    ("Ctrl+F", "搜索当前页"),
    ("Ctrl+1…6", "切换页面"),
    ("Ctrl+A", "全选当前页"),
    ("Delete", "删除选中文件"),
    ("Esc", "清空选择并关闭弹层"),
];

/// The data directory, spelled the way the user would have to type it.
fn data_directory_label() -> String {
    cs_store::DataDirs::platform_default()
        .root
        .display()
        .to_string()
}

/// The data directory as a path.
fn data_directory_path() -> PathBuf {
    cs_store::DataDirs::platform_default().root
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

/// Point size of a navigation label.
///
/// Chinese labels are rendered by Microsoft YaHei without hinting, and at 13 px a dense
/// character such as 历 loses the thin strokes inside 力 to the pixel grid. 14 px is the
/// smallest size at which every navigation entry stays readable.
const NAV_LABEL_SIZE: f32 = 15.0;

/// The embedded brand mark, decoded once and cached in egui's texture memory.
fn brand_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let id = egui::Id::unique("clipsieve-brand-texture");
    if let Some(texture) = ctx.data(|data| data.get_temp::<egui::TextureHandle>(id)) {
        return Some(texture);
    }
    let decoded = image::load_from_memory_with_format(
        include_bytes!("../assets/clipsieve.png"),
        image::ImageFormat::Png,
    )
    .ok()?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    let pixels =
        egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba.as_raw());
    let texture = ctx.load_texture("clipsieve-brand", pixels, egui::TextureOptions::LINEAR);
    ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
    Some(texture)
}

/// One navigation entry: rounded selection pill, icon, label and optional count badge.
fn nav_item(
    ui: &mut Ui,
    palette: &Palette,
    page: Page,
    active: bool,
    count: Option<usize>,
) -> bool {
    let height = 42.0;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), egui::Sense::click());
    let radius = egui::CornerRadius::same(10);
    if active {
        ui.painter().rect_filled(rect, radius, palette.selected);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, radius, palette.hover);
    }
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 23.0, rect.center().y),
        vec2(18.0, 18.0),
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
        egui::pos2(rect.left() + 44.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        page.label(),
        egui::FontId::new(NAV_LABEL_SIZE, egui::FontFamily::Proportional),
        if active { palette.accent } else { palette.text },
    );
    if let Some(count) = count {
        let text = count.to_string();
        let font = egui::FontId::new(12.0, egui::FontFamily::Proportional);
        let galley = ui
            .painter()
            .layout_no_wrap(text.clone(), font.clone(), Color32::PLACEHOLDER);
        let badge_width = (galley.size().x + 16.0).max(27.0);
        let badge_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 9.0 - badge_width * 0.5, rect.center().y),
            vec2(badge_width, 21.0),
        );
        let (fill, fg) = if active {
            (palette.accent, Color32::WHITE)
        } else {
            (palette.surface_raised, palette.text_weak)
        };
        ui.painter()
            .rect_filled(badge_rect, egui::CornerRadius::same(10), fill);
        ui.painter().text(
            badge_rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            font,
            fg,
        );
    }
    response.clicked()
}

/// The left navigation rail: a floating white card with brand, grouped pages and version.
pub fn nav(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    let outer_height = ui.available_height();
    egui::Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(18))
        .inner_margin(12)
        .shadow(theme::card_shadow(palette))
        .show(ui, |ui| {
            ui.set_min_height((outer_height - 26.0).max(0.0));
            ui.horizontal(|ui| {
                if let Some(texture) = brand_texture(ui.ctx()) {
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(
                        texture.id(),
                        vec2(36.0, 36.0),
                    )));
                } else {
                    let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(rect, egui::CornerRadius::same(10), palette.accent);
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_center_size(rect.center(), vec2(20.0, 20.0)),
                        Icon::Play,
                        Color32::WHITE,
                    );
                }
                ui.add_space(2.0);
                ui.label(
                    RichText::new("ClipSieve")
                        .font(crate::theme::bold_font(22.0))
                        .color(palette.text),
                );
            });
            ui.add_space(22.0);

            for page in Page::ALL {
                if page == Page::History {
                    ui.add_space(8.0);
                    let (rect, _) = ui
                        .allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 0, palette.border);
                    ui.add_space(8.0);
                }
                let count = match page {
                    Page::History | Page::Settings => None,
                    other => Some(state.library.count_for(other)),
                };
                let active = state.page == page;
                if nav_item(ui, palette, page, active, count) {
                    state.page = page;
                }
                ui.add_space(2.0);
            }

            // Bottom-anchored version line; the remaining space belongs to the rail.
            let remaining = (ui.available_height() - 38.0).max(0.0);
            ui.add_space(remaining);
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("ClipSieve  v{}", env!("CARGO_PKG_VERSION")))
                        .text_style(icons::TextStyleName::Caption.font())
                        .color(palette.text_weak),
                );
            });
        });
}

/// The right detail panel.
pub fn detail(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    let Some(entry) = state.focused_entry() else {
        // Centre the hint both across the sidebar and in the middle of its available
        // height. Previously it sat 24 px from the top, which looked like a header
        // pinned to the corner of an otherwise empty panel.
        let available = ui.available_size();
        const ICON_SIZE: f32 = 24.0;
        const ICON_GAP: f32 = 6.0;
        const TEXT_HEIGHT: f32 = 16.0;
        let content_height = ICON_SIZE + ICON_GAP + TEXT_HEIGHT;
        let top = ((available.y - content_height) * 0.5).max(0.0);
        ui.allocate_ui_with_layout(
            vec2(available.x, available.y),
            Layout::top_down(Align::Center),
            |ui| {
                ui.add_space(top);
                icons::show(
                    ui,
                    ICON_SIZE,
                    Icon::Info,
                    palette.text_weak.gamma_multiply(0.6),
                );
                ui.add_space(ICON_GAP);
                caption(ui, palette, "选中一个文件查看详情");
            },
        );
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
                    .map(|d| format!(" · 剩余 {}", format_duration(d)))
                    .unwrap_or_default();
                (
                    format!(
                        "{} · {} · {}/{} · {}{}",
                        task.kind.label(),
                        if task.paused {
                            "已暂停"
                        } else {
                            task.stage_label()
                        },
                        task.done,
                        task.total.max(task.done),
                        format_percent(task.ratio()),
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
            .split("pub fn help_sheet")
            .next()
            .expect("the toolbar ends before the shortcut sheet");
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
        // What the toolbar does carry is content that exists nowhere else: the run state,
        // the data directory and the shortcut sheet.
        for kept in [
            "Icon::Refresh",
            "Icon::Export",
            "Icon::Settings",
            "Icon::Info",
            "Icon::Folder",
        ] {
            assert!(toolbar.contains(kept), "{kept} stays in the toolbar");
        }
    }

    #[test]
    fn empty_detail_sidebar_hint_is_centered_both_ways() {
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let palette = crate::theme::Palette::light();
        let engine = crate::engine::Engine::start(cs_core::Config::default());
        let mut state = crate::state::AppState::new(cs_core::Config::default());
        state.focus = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(320.0, 600.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    let mut action = crate::app::UiContext {
                        ctx: &ctx,
                        engine: &engine,
                        action: crate::app::AppAction::None,
                    };
                    super::detail(ui, &mut action, &mut state, &palette);
                },
            );
        });
        output.textures_delta.clear();
        let mut hint_rect: Option<egui::Rect> = None;
        let mut icon_rect: Option<egui::Rect> = None;
        for clipped in &output.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Text(text)
                        if text.galley.text() == "选中一个文件查看详情" =>
                    {
                        hint_rect = Some(text.galley.rect.translate(text.pos.to_vec2()));
                    }
                    egui::epaint::Shape::Circle(circle) => {
                        let rect = egui::Rect::from_center_size(
                            circle.center,
                            egui::vec2(circle.radius * 2.0, circle.radius * 2.0),
                        );
                        icon_rect = Some(match icon_rect {
                            Some(old) => old.union(rect),
                            None => rect,
                        });
                    }
                    _ => {}
                }
            }
        }
        let hint = hint_rect.expect("empty detail hint text is drawn");
        let icon = icon_rect.expect("empty detail hint icon is drawn");
        assert!(
            (hint.center().x - 160.0).abs() < 2.0,
            "hint should be horizontally centred in the sidebar, got x={}",
            hint.center().x
        );
        let content = icon.union(hint);
        assert!(
            (content.center().y - 300.0).abs() < 4.0,
            "hint block should sit in the vertical middle of the sidebar, got {content:?}"
        );
    }

    #[test]
    fn nav_is_a_branded_floating_card_with_pills_and_badges() {
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        ctx.set_theme(egui::ThemePreference::Light);
        let palette = crate::theme::Palette::light();
        let mut state = crate::state::AppState::new(cs_core::Config::default());
        state.page = crate::model::Page::Duplicates;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(208.0, 720.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| super::nav(ui, &mut state, &palette),
            );
        });
        output.textures_delta.clear();
        let mut text = String::new();
        let mut selected_pill = false;
        let mut accent_badge = false;
        let mut shadow = false;
        for clipped in &output.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Vec(shapes) => stack.extend(shapes.iter()),
                    egui::epaint::Shape::Rect(rect) => {
                        if rect.fill == palette.selected && rect.rect.width() > 140.0 {
                            selected_pill = true;
                        }
                        if rect.fill == palette.accent
                            && rect.rect.width() >= 26.0
                            && rect.rect.width() <= 48.0
                        {
                            accent_badge = true;
                        }
                        if rect.fill == crate::theme::card_shadow(&palette).color {
                            shadow = true;
                        }
                    }
                    egui::epaint::Shape::Text(shape) => text.push_str(shape.galley.text()),
                    _ => {}
                }
            }
        }
        assert!(text.contains("ClipSieve"), "brand wordmark missing: {text}");
        assert!(
            text.contains(env!("CARGO_PKG_VERSION")),
            "version footer missing: {text}"
        );
        for page in crate::model::Page::ALL {
            assert!(
                text.contains(page.label()),
                "nav entry missing {}: {text}",
                page.label()
            );
        }
        assert!(selected_pill, "active page needs a rounded selection pill");
        assert!(accent_badge, "active page needs a highlighted count badge");
        assert!(shadow, "navigation card needs soft elevation");
    }

    #[test]
    fn the_shortcut_sheet_lists_every_global_binding() {
        // A sheet that misses a key is worse than none: the user trusts it and finds out
        // the hard way. Every global shortcut handled in app.rs needs a row here.
        let handler = include_str!("app.rs");
        for (label, key) in [
            ("Ctrl+O", "Key::O"),
            ("Ctrl+S", "Key::S"),
            ("F5", "Key::F5"),
            ("Ctrl+F", "Key::F"),
            ("Ctrl+A", "Key::A"),
            ("Delete", "Key::Delete"),
            ("Esc", "Key::Escape"),
        ] {
            assert!(
                handler.contains(key),
                "{key} is not handled, so {label} does not belong in the sheet"
            );
            assert!(
                super::SHORTCUTS.iter().any(|(keys, _)| *keys == label),
                "{label} is handled but missing from the sheet"
            );
        }
    }

    #[test]
    fn text_is_not_selectable_anywhere() {
        // A drag that starts on a file name used to select the label instead of the row,
        // so the most natural place to click a video did nothing but highlight its text.
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        assert!(
            !ctx.style_of(egui::Theme::Light)
                .interaction
                .selectable_labels,
            "labels must not swallow the click that selects the row"
        );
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
