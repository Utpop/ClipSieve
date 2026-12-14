//! The pages the central area can show.
//!
//! Each page is a function taking the state, the palette and the command sink. Pages
//! read the projection and write commands; they never call the pipeline directly, so
//! a page can be exercised without a database behind it.

use std::path::PathBuf;

use cs_core::MemberRole;
use egui::{Align, Layout, RichText, Stroke, Ui};

use crate::app::{AppAction, UiContext};
use crate::components::{
    self, badge, caption, card, dual_timeline, empty_state, file_row, file_tile, kind_color,
    kind_label, page_header, progress_bar, role_color, section_title, tile_grid,
};
use crate::icons::{self, Icon};
use crate::model::{
    format_bytes, format_clock, format_clock_precise, format_percent, shorten_path, GroupView,
    Page, PairView, SortKey, ViewMode,
};
use crate::state::{AppState, TaskKind};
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

/// The scan task page: roots, progress and counters.
fn tasks(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    page_header(
        ui,
        palette,
        "扫描任务",
        &format!(
            "{} 个文件已入库 · 可释放 {}",
            state.library.total_files,
            format_bytes(state.library.reclaimable_bytes)
        ),
    );

    card(ui, palette, |ui| {
        section_title(ui, palette, "扫描目录");
        ui.add_space(4.0);
        if state.roots.is_empty() {
            caption(ui, palette, "尚未添加目录。添加一个文件夹后即可开始扫描。");
        } else {
            let mut remove: Option<usize> = None;
            for (index, root) in state.roots.iter().enumerate() {
                ui.horizontal(|ui| {
                    icons::show(ui, 14.0, Icon::Folder, palette.text_weak);
                    ui.label(
                        RichText::new(root.display().to_string())
                            .text_style(egui::TextStyle::Body)
                            .color(palette.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::button(ui, Icon::Close, 12.0, palette.text_weak)
                            .on_hover_text("移除该目录")
                            .clicked()
                        {
                            remove = Some(index);
                        }
                    });
                });
            }
            if let Some(index) = remove {
                state.roots.remove(index);
            }
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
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
            let can_scan = !state.roots.is_empty() && !state.is_busy();
            if icons::labeled_button(ui, Icon::Play, "开始扫描", palette.accent, true, can_scan)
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
        });
    });

    ui.add_space(10.0);

    match &state.task {
        Some(task) => {
            card(ui, palette, |ui| {
                ui.horizontal(|ui| {
                    section_title(ui, palette, &format!("{} 进行中", task.kind.label()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
                        if icons::labeled_button(ui, Icon::Stop, "停止", theme::DANGER, false, true)
                            .clicked()
                        {
                            ctx.action = AppAction::Stop;
                        }
                    });
                });
                ui.add_space(6.0);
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
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    caption(ui, palette, task.stage_label());
                    caption(
                        ui,
                        palette,
                        &format!("{} / {}", task.done, task.total.max(task.done)),
                    );
                    if let Some(eta) = task.eta() {
                        caption(ui, palette, &format!("剩余 {}", short_duration(eta)));
                    }
                });
                if let Some(path) = &task.current {
                    caption(ui, palette, &shorten_path(path, 90));
                }
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    metric(ui, palette, "已计划", &task.total.to_string());
                    metric(ui, palette, "已发现", &task.found.to_string());
                    metric(ui, palette, "缓存复用", &task.cached.to_string());
                    metric(ui, palette, "线程", &task.workers.to_string());
                    metric(ui, palette, "失败", &task.failures.to_string());
                    metric(ui, palette, "耗时", &short_duration(task.elapsed()));
                });
            });
        }
        None => {
            card(ui, palette, |ui| {
                section_title(ui, palette, "空闲");
                ui.add_space(4.0);
                caption(
                    ui,
                    palette,
                    "没有正在运行的任务。添加目录后点击「开始扫描」。",
                );
            });
        }
    }

    if let Some(report) = &state.last_scan {
        ui.add_space(10.0);
        card(ui, palette, |ui| {
            section_title(ui, palette, "上次扫描");
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                metric(ui, palette, "新增", &report.scanned.to_string());
                metric(ui, palette, "复用", &report.cached.to_string());
                metric(ui, palette, "失败", &report.failed.to_string());
                metric(ui, palette, "目录", &report.roots.len().to_string());
                metric(ui, palette, "耗时", &short_duration(report.elapsed));
            });
        });
    }

    if let Some(report) = &state.compare {
        ui.add_space(10.0);
        card(ui, palette, |ui| {
            section_title(ui, palette, "上次比对");
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                metric(ui, palette, "文件", &report.files.to_string());
                metric(ui, palette, "配对", &report.pairs.to_string());
                metric(ui, palette, "分组", &report.groups.to_string());
                metric(
                    ui,
                    palette,
                    "可释放",
                    &format_bytes(report.reclaimable_bytes),
                );
                metric(ui, palette, "耗时", &short_duration(report.elapsed));
            });
        });
    }
}

/// One labelled number in the task metric strip.
fn metric(ui: &mut Ui, palette: &Palette, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.label(
            RichText::new(value)
                .text_style(egui::TextStyle::Body)
                .color(palette.text)
                .strong(),
        );
        ui.label(
            RichText::new(label)
                .text_style(icons::TextStyleName::Caption.font())
                .color(palette.text_weak),
        );
    });
    ui.add_space(14.0);
}

fn short_duration(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m", secs / 3600, (secs / 60) % 60)
    }
}

/// Duplicate and similar pages: groups with expandable members.
fn groups(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    let subtitle = match state.page {
        Page::Duplicates => format!("{} 组整段重复", state.library.count_for(state.page)),
        _ => format!("{} 组相似视频", state.library.count_for(state.page)),
    };
    page_header(ui, palette, state.page.label(), &subtitle);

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
                "没有相似视频",
                "相似度低于配对阈值的文件不会出现在这里。",
            )
        };
        empty_state(ui, palette, icon, title, hint);
        return;
    }

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for group in list {
                group_card(ui, ctx, state, palette, &group);
                ui.add_space(8.0);
            }
        });
}

/// One group card with a header and its members.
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

    egui::Frame::new()
        .fill(palette.canvas)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(RADIUS))
        .inner_margin(egui::Margin::same(10))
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
                ui.label(
                    RichText::new(format!("组 {}", group.id))
                        .text_style(egui::TextStyle::Body)
                        .color(palette.text)
                        .strong(),
                );
                badge(
                    ui,
                    kind_label(group.kind),
                    kind_color(group.kind, palette),
                    true,
                );
                ui.label(
                    RichText::new(format!(
                        "{} 个成员 · 可释放 {}",
                        group.members.len(),
                        format_bytes(group.reclaimable_bytes)
                    ))
                    .text_style(icons::TextStyleName::Caption.font())
                    .color(palette.text_weak),
                );
            });
            header.response.on_hover_text("点击箭头展开或折叠该组");

            if !expanded {
                return;
            }
            ui.add_space(6.0);
            if view == ViewMode::Thumbnails {
                // The members are cloned out of the projection before drawing: the
                // grid closure needs the state borrowed immutably while the image
                // cache is borrowed mutably, and splitting the borrow by cloning one
                // already-owned list is the cheapest way to keep both.
                let members = group.members.clone();
                let mut action: Option<AppAction> = None;
                tile_grid(ui, members, |ui, member| {
                    let response = file_tile(
                        ui,
                        palette,
                        &member.entry,
                        state.images.thumbnail(
                            ctx.ctx,
                            ctx.engine,
                            &member.entry.path,
                            member.entry.duration_ms / 3,
                        ),
                        state.selection.contains(&member.entry.id),
                        Some(member.role),
                        &|ui| {
                            if member.role != MemberRole::Source {
                                ui.label(
                                    RichText::new(format_percent(member.score))
                                        .text_style(icons::TextStyleName::Caption.font())
                                        .color(palette.text_weak),
                                );
                            }
                        },
                    );
                    if response.clicked() {
                        action = Some(AppAction::Select(
                            member.entry.id,
                            ui.input(|i| i.modifiers),
                        ));
                    }
                    if response.double_clicked() {
                        action = Some(AppAction::Reveal(member.entry.path.clone()));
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
                    let score = member.score;
                    let offset = member.offset_ms;
                    let shared = member.shared.iter().map(cs_core::TimeRange::len_ms).max();
                    let response = file_row(
                        ui,
                        palette,
                        &entry,
                        state.images.thumbnail(
                            ctx.ctx,
                            ctx.engine,
                            &entry.path,
                            entry.duration_ms / 3,
                        ),
                        selected,
                        Some(role),
                        &|ui| {
                            if role != MemberRole::Source {
                                ui.label(
                                    RichText::new(format_percent(score))
                                        .text_style(icons::TextStyleName::Caption.font())
                                        .color(palette.text_weak),
                                );
                                if let Some(offset) = offset {
                                    ui.label(
                                        RichText::new(format!("@{}", format_clock_precise(offset)))
                                            .text_style(icons::TextStyleName::Caption.font())
                                            .color(palette.text_weak),
                                    );
                                }
                                // The shared length is what actually tells the user how much
                                // of the clip matched: a 90 s excerpt with 89 s shared is a
                                // copy, a 90 s excerpt with 20 s shared is two files that
                                // overlap briefly.
                                if let Some(shared) = shared {
                                    ui.label(
                                        RichText::new(format!("共享 {}", format_clock(shared)))
                                            .text_style(icons::TextStyleName::Caption.font())
                                            .color(palette.text_weak),
                                    );
                                }
                            }
                        },
                    );
                    if response.clicked() {
                        ctx.action = AppAction::Select(member.entry.id, ui.input(|i| i.modifiers));
                    }
                    if response.double_clicked() {
                        ctx.action = AppAction::Reveal(member.entry.path.clone());
                    }
                    response.context_menu(|ui| {
                        if ui.button("在详情中查看").clicked() {
                            ctx.action = AppAction::Focus(member.entry.id);
                            ui.close();
                        }
                        if ui.button("在资源管理器中显示").clicked() {
                            ctx.action = AppAction::Reveal(member.entry.path.clone());
                            ui.close();
                        }
                        if ui.button("删除（移到回收站）").clicked() {
                            ctx.action = AppAction::AskDelete(vec![member.entry.id]);
                            ui.close();
                        }
                    });
                }
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if icons::labeled_button(
                    ui,
                    Icon::Trash,
                    "删除全部副本",
                    theme::DANGER,
                    false,
                    true,
                )
                .clicked()
                {
                    let ids: Vec<_> = group
                        .members
                        .iter()
                        .filter(|m| m.role != MemberRole::Source)
                        .map(|m| m.entry.id)
                        .collect();
                    ctx.action = AppAction::AskDelete(ids);
                }
                caption(ui, palette, "保留源文件，移走其余成员");
            });
        });
}

/// The sub-clip page: a pair list plus a two track comparison.
fn clips(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    page_header(
        ui,
        palette,
        "重复片段",
        &format!("{} 对片段包含", state.library.count_for(Page::Clips)),
    );

    let pairs = state.library.pairs_for(Page::Clips, &state.filter);
    if pairs.is_empty() {
        let (title, hint) = if state.library.is_empty() {
            ("库是空的", "先扫描目录并运行比对，再回到这里。")
        } else if !state.filter.is_empty() {
            ("没有符合筛选的片段", "清除筛选条件后重新查看。")
        } else {
            (
                "没有片段包含",
                "片段包含需要音频或嵌入通道命中；确认设置里已启用对应选项。",
            )
        };
        empty_state(ui, palette, Icon::Scissors, title, hint);
        return;
    }

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for pair in &pairs {
                pair_card(ui, ctx, state, palette, pair);
                ui.add_space(8.0);
            }
        });
}

/// One side by side comparison card.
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

    egui::Frame::new()
        .fill(palette.canvas)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(RADIUS))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                badge(
                    ui,
                    kind_label(pair.kind),
                    kind_color(pair.kind, palette),
                    true,
                );
                ui.label(
                    RichText::new(format!(
                        "共享 {} · 偏移 {}",
                        format_clock(pair.shared_ms()),
                        format_clock_precise(pair.offset_ms)
                    ))
                    .text_style(icons::TextStyleName::Caption.font())
                    .color(palette.text_weak),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    components::algorithm_chips(ui, pair.algorithms, palette);
                });
            });
            ui.add_space(6.0);

            let (Some(clip), Some(source)) = (clip, source) else {
                caption(ui, palette, "片段或源文件已不在库中");
                return;
            };

            // The clip's shared intervals are expressed on the source timeline; on
            // its own timeline the same content starts at offset zero.
            let clip_segments: Vec<cs_core::TimeRange> = pair
                .segments
                .iter()
                .map(|s| {
                    let start = s.start_ms.saturating_sub(pair.offset_ms);
                    cs_core::TimeRange::new(start, start + s.len_ms())
                })
                .collect();

            let response = dual_timeline(
                ui,
                source.duration_ms,
                clip.duration_ms,
                &pair.segments,
                &clip_segments,
                role_color(MemberRole::Source),
                role_color(MemberRole::Clip),
                palette,
            );
            response.on_hover_text("上排为源文件时间轴，下排为片段自身时间轴");

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                for (entry, role) in [(&source, MemberRole::Source), (&clip, MemberRole::Clip)] {
                    let selected = state.selection.contains(&entry.id);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width() / 2.0 - 8.0);
                        let response = file_row(
                            ui,
                            palette,
                            entry,
                            state.images.thumbnail(
                                ctx.ctx,
                                ctx.engine,
                                &entry.path,
                                entry.duration_ms / 3,
                            ),
                            selected,
                            Some(role),
                            &|_ui| {},
                        );
                        if response.clicked() {
                            ctx.action = AppAction::Select(entry.id, ui.input(|i| i.modifiers));
                        }
                        if response.double_clicked() {
                            ctx.action = AppAction::Reveal(entry.path.clone());
                        }
                    });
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
                        "源 {} · 片段 {} · 覆盖 {:.0}%",
                        format_clock(source.duration_ms),
                        format_clock(clip.duration_ms),
                        if clip.duration_ms == 0 {
                            0.0
                        } else {
                            pair.shared_ms() as f32 / clip.duration_ms as f32 * 100.0
                        }
                    ),
                );
            });
        });
}

/// The history page: what previous runs did.
fn history(ui: &mut Ui, ctx: &mut UiContext<'_>, state: &mut AppState, palette: &Palette) {
    page_header(ui, palette, "扫描历史", "本次会话的运行记录");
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
    page_header(ui, palette, "设置", "参数改动会在下一次运行时生效");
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
                            state.theme = choice;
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
                section_title(ui, palette, "AI 片段检测");
                ui.add_space(6.0);
                ui.checkbox(&mut state.cfg.ai.enabled, "启用嵌入通道（需要 ONNX 模型）");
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

            if let Some(err) = state.cfg.validate().err() {
                ui.add_space(8.0);
                ui.colored_label(theme::DANGER, format!("配置不合法：{err}"));
            }
        });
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
        icons::show(ui, 13.0, Icon::Search, palette.text_weak);

        if icons::button(ui, Icon::Filter, 14.0, palette.text_weak)
            .on_hover_text("筛选")
            .clicked()
        {
            state.filter_open = !state.filter_open;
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
            }
            egui::ComboBox::from_id_salt("sort-combo")
                .selected_text(state.sort.label())
                .width(90.0)
                .show_ui(ui, |ui| {
                    for key in SortKey::ALL {
                        ui.selectable_value(&mut state.sort, key, key.label());
                    }
                });
            if !state.selection.is_empty() {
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
    if state.filter_open {
        egui::Frame::new()
            .fill(palette.surface_raised)
            .corner_radius(egui::CornerRadius::same(RADIUS))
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
                });
            });
        ui.add_space(4.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_durations_scale_their_unit() {
        assert_eq!(short_duration(std::time::Duration::from_secs(42)), "42s");
        assert_eq!(short_duration(std::time::Duration::from_secs(90)), "1m30s");
        assert_eq!(short_duration(std::time::Duration::from_mins(65)), "1h05m");
    }

    #[test]
    fn every_page_has_a_label_and_icon() {
        for page in Page::ALL {
            assert!(!page.label().is_empty());
            let _ = page.icon();
        }
    }
}
