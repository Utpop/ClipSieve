//! Reusable widgets: badges, cards, the timeline and the thumbnail cache.
//!
//! Everything the pages draw beyond a plain label lives here, so that a badge looks
//! the same in the file list, the group header and the detail panel. Nothing in this
//! module performs I/O on the UI thread; the thumbnail cache asks the engine and
//! stores whatever comes back.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cs_core::{AlgorithmFlags, MemberRole, RelationKind, TimeRange};
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, Response, RichText,
    Sense, Stroke, Ui, Vec2,
};

use crate::engine::{Command, Engine};
use crate::icons::{self, Icon};
use crate::model::{format_bytes, format_clock, format_percent, FileEntry};
use crate::theme::{self, Palette};

/// Width of a thumbnail in the list view.
pub const THUMB_W: u32 = 96;
/// Height of a thumbnail in the list view, matching a 16:9 frame.
pub const THUMB_H: u32 = 54;
/// Width of a thumbnail in the grid view.
pub const TILE_W: u32 = 240;
/// Height of a thumbnail in the grid view.
pub const TILE_H: u32 = 135;
/// Width of the preview frame in the detail panel.
pub const PREVIEW_W: u32 = 320;
/// Height of the preview frame in the detail panel.
pub const PREVIEW_H: u32 = 180;

/// Colour a role is drawn with.
#[must_use]
pub fn role_color(role: MemberRole) -> Color32 {
    match role {
        MemberRole::Source => theme::ROLE_SOURCE,
        MemberRole::Copy => theme::ROLE_COPY,
        MemberRole::Clip => theme::ROLE_CLIP,
    }
}

/// Label a role is drawn with.
#[must_use]
pub fn role_label(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Source => "源文件",
        MemberRole::Copy => "副本",
        MemberRole::Clip => "片段",
    }
}

/// Label a relation kind is drawn with.
#[must_use]
pub fn kind_label(kind: RelationKind) -> &'static str {
    match kind {
        RelationKind::Identical => "完全相同",
        RelationKind::SameContent => "相同内容",
        RelationKind::Flipped => "镜像",
        RelationKind::Cropped => "裁剪",
        RelationKind::SubClip => "片段包含",
        RelationKind::Similar => "相似",
    }
}

/// Colour a relation kind is drawn with.
#[must_use]
pub fn kind_color(kind: RelationKind, palette: &Palette) -> Color32 {
    match kind {
        RelationKind::SubClip => theme::ROLE_CLIP,
        RelationKind::Similar => palette.text_weak,
        _ => palette.accent,
    }
}

/// Renders a small rounded badge with a text label.
pub fn badge(ui: &mut Ui, text: &str, color: Color32, filled: bool) {
    let font = FontId::new(11.0, egui::FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER);
    let size = vec2(galley.size().x + 12.0, galley.size().y + 6.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let radius = CornerRadius::same(3);
    if filled {
        ui.painter().rect_filled(rect, radius, color);
        ui.painter().galley(
            pos2(rect.left() + 6.0, rect.center().y - galley.size().y * 0.5),
            galley,
            Color32::WHITE,
        );
    } else {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, color),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            pos2(rect.left() + 6.0, rect.center().y - galley.size().y * 0.5),
            galley,
            color,
        );
    }
}

/// Renders the algorithm chips of a pair: which passes backed the decision.
pub fn algorithm_chips(ui: &mut Ui, flags: AlgorithmFlags, palette: &Palette) {
    for (flag, name) in [
        (AlgorithmFlags::PDQ, "PDQ"),
        (AlgorithmFlags::GRAY, "GRAY"),
        (AlgorithmFlags::AUDIO, "AUDIO"),
        (AlgorithmFlags::AI, "AI"),
    ] {
        if flags.contains(flag) {
            badge(ui, name, palette.text_weak, false);
        }
    }
}

/// A card: a bordered, rounded container with padding.
pub fn card<R>(ui: &mut Ui, palette: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ui.available_width();
    egui::Frame::new()
        .fill(palette.canvas)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(theme::CARD_PADDING)
        .show(ui, |ui| {
            // A frame shrinks to its content, so a settings card would be as wide as
            // its longest row and the page would look ragged. Pinning the minimum
            // width makes every card span the column.
            ui.set_min_width(width - theme::CARD_PADDING * 2.0);
            add(ui)
        })
        .inner
}

/// Page heading with an optional trailing action row.
pub fn page_header(ui: &mut Ui, palette: &Palette, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .text_style(icons::TextStyleName::PageTitle.font())
                .color(palette.text),
        );
        if !subtitle.is_empty() {
            ui.add_space(8.0);
            ui.label(
                RichText::new(subtitle)
                    .text_style(icons::TextStyleName::Caption.font())
                    .color(palette.text_weak),
            );
        }
    });
    ui.add_space(2.0);
    let rect = ui.available_rect_before_wrap();
    let y = rect.top();
    ui.painter().line_segment(
        [pos2(rect.left(), y), pos2(rect.right(), y)],
        Stroke::new(1.0, palette.border),
    );
    ui.add_space(8.0);
}

/// Section heading inside a page or a panel.
pub fn section_title(ui: &mut Ui, palette: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .text_style(icons::TextStyleName::SectionTitle.font())
            .color(palette.text),
    );
}

/// Caption line: metadata, hints, counts.
pub fn caption(ui: &mut Ui, palette: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .text_style(icons::TextStyleName::Caption.font())
            .color(palette.text_weak),
    );
}

/// Key and value pair, used by the detail panel.
pub fn kv(ui: &mut Ui, palette: &Palette, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(84.0, 16.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new(key)
                        .text_style(icons::TextStyleName::Caption.font())
                        .color(palette.text_weak),
                );
            },
        );
        ui.add(
            egui::Label::new(
                RichText::new(value)
                    .text_style(egui::TextStyle::Body)
                    .color(palette.text),
            )
            .truncate(),
        );
    });
}

/// Cache of decoded thumbnails and preview frames.
///
/// Keyed by path and timestamp. Requests are issued once and remembered while the
/// answer is outstanding, so a fast scroll does not ask the engine for the same
/// frame on every pass.
#[derive(Default)]
pub struct ImageCache {
    // Handles stay owned by this cache. Cloning a TextureHandle to hand it out would
    // be a bug rather than a copy: the clone's destructor frees the GPU texture, so
    // the image would be released at the end of the statement that drew it. The
    // cache therefore hands out a SizedTexture, which is plain data.
    thumbnails: HashMap<(PathBuf, u64), (egui::TextureHandle, Vec2)>,
    thumbnails_pending: HashMap<(PathBuf, u64), std::time::Instant>,
    previews: HashMap<(PathBuf, u64), (egui::TextureHandle, Vec2)>,
    previews_pending: HashMap<(PathBuf, u64), std::time::Instant>,
}

impl ImageCache {
    /// Returns a thumbnail texture, requesting it when it is missing.
    ///
    /// The request is retried at most once every few seconds: a file whose first
    /// frame is black still yields a thumbnail, but a file that cannot be decoded
    /// at all would otherwise be requested on every frame of the animation.
    pub fn thumbnail(
        &mut self,
        ctx: &egui::Context,
        engine: &Engine,
        path: &Path,
        ts_ms: u64,
    ) -> Option<egui::load::SizedTexture> {
        let key = (path.to_path_buf(), ts_ms);
        if let Some((tex, size)) = self.thumbnails.get(&key) {
            return Some(egui::load::SizedTexture::new(tex.id(), *size));
        }
        let now = std::time::Instant::now();
        let fresh = match self.thumbnails_pending.get(&key) {
            Some(at) => now.duration_since(*at) < std::time::Duration::from_secs(10),
            None => false,
        };
        if !fresh {
            self.thumbnails_pending.insert(key.clone(), now);
            engine.send(Command::Thumbnail {
                path: path.to_path_buf(),
                ts_ms,
                width: THUMB_W,
                height: THUMB_H,
            });
        }
        let _ = ctx;
        None
    }

    /// Stores a thumbnail that arrived from the engine.
    pub fn put_thumbnail(&mut self, ctx: &egui::Context, path: &Path, ts_ms: u64, jpeg: &[u8]) {
        let key = (path.to_path_buf(), ts_ms);
        self.thumbnails_pending.remove(&key);
        if jpeg.is_empty() {
            return;
        }
        if let Some((texture, size)) = decode_jpeg(ctx, jpeg, THUMB_W, THUMB_H) {
            self.thumbnails.insert(key, (texture, size));
        }
    }

    /// Returns a preview texture, requesting it when it is missing.
    pub fn preview(
        &mut self,
        ctx: &egui::Context,
        engine: &Engine,
        path: &Path,
        ts_ms: u64,
    ) -> Option<egui::load::SizedTexture> {
        let key = (path.to_path_buf(), ts_ms);
        if let Some((tex, size)) = self.previews.get(&key) {
            return Some(egui::load::SizedTexture::new(tex.id(), *size));
        }
        let now = std::time::Instant::now();
        let fresh = match self.previews_pending.get(&key) {
            Some(at) => now.duration_since(*at) < std::time::Duration::from_secs(5),
            None => false,
        };
        if !fresh {
            self.previews_pending.insert(key.clone(), now);
            engine.send(Command::Preview {
                path: path.to_path_buf(),
                ts_ms,
                width: PREVIEW_W,
                height: PREVIEW_H,
            });
        }
        let _ = ctx;
        None
    }

    /// Stores a preview frame that arrived from the engine.
    pub fn put_preview(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        ts_ms: u64,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) {
        let key = (path.to_path_buf(), ts_ms);
        self.previews_pending.remove(&key);
        let expect = usize::try_from(u64::from(width) * u64::from(height) * 3).unwrap_or(0);
        if pixels.len() != expect || expect == 0 {
            return;
        }
        let color = egui::ColorImage::from_rgb([width as usize, height as usize], pixels);
        let texture = ctx.load_texture(
            format!("preview-{}-{ts_ms}", path.display()),
            color,
            egui::TextureOptions::LINEAR,
        );
        let size = Vec2::new(width as f32, height as f32);
        self.previews.insert(key, (texture, size));
    }

    /// Drops every cached texture.
    pub fn clear(&mut self) {
        self.thumbnails.clear();
        self.previews.clear();
        self.thumbnails_pending.clear();
        self.previews_pending.clear();
    }
}

fn decode_jpeg(
    ctx: &egui::Context,
    bytes: &[u8],
    width: u32,
    height: u32,
) -> Option<(egui::TextureHandle, Vec2)> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg).ok()?;
    let rgb = image.to_rgb8();
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let size = Vec2::new(w as f32, h as f32);
    let color = egui::ColorImage::from_rgb([w, h], rgb.as_raw());
    let texture = ctx.load_texture(
        format!("thumb-{width}x{height}-{}", bytes.len()),
        color,
        egui::TextureOptions::LINEAR,
    );
    Some((texture, size))
}

/// Draws a thumbnail rectangle, falling back to a placeholder while loading.
pub fn thumbnail_slot(
    ui: &mut Ui,
    rect: Rect,
    texture: Option<egui::load::SizedTexture>,
    palette: &Palette,
) {
    let radius = CornerRadius::same(3);
    ui.painter()
        .rect_filled(rect, radius, palette.surface_raised);
    match texture {
        Some(tex) => {
            let size = tex.size;
            if size.x > 0.0 && size.y > 0.0 {
                let scale = (rect.width() / size.x).min(rect.height() / size.y);
                let display = size * scale;
                let target = Rect::from_center_size(rect.center(), display);
                ui.painter().image(
                    tex.id,
                    target,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }
        None => {
            icons::glyph(
                ui.painter(),
                rect,
                "▶",
                14.0,
                palette.text_weak.gamma_multiply(0.7),
            );
        }
    }
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
}

/// One row of the timeline.
pub struct TimelineRow {
    /// Label drawn at the left.
    pub label: String,
    /// Colour of the covered range.
    pub color: Color32,
    /// Ranges covered on the source timeline.
    pub segments: Vec<TimeRange>,
    /// True when the row is the source itself and should span the whole width.
    pub full: bool,
}

/// Draws a multi row timeline against one common source duration.
///
/// The widget is hand painted rather than composed from child widgets: at 5 s
/// resolution an hour long recording has hundreds of tick marks, and allocating a
/// widget for each one makes the row cost more than the rest of the page.
pub fn timeline(
    ui: &mut Ui,
    height: f32,
    total_ms: u64,
    rows: &[TimelineRow],
    palette: &Palette,
) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter_at(rect);
    let total = total_ms.max(1);

    painter.rect_filled(rect, CornerRadius::same(3), palette.surface_raised);

    let label_w = 96.0_f32.min(rect.width() * 0.3);
    let track = Rect::from_min_max(
        pos2(rect.left() + label_w, rect.top() + 4.0),
        pos2(rect.right() - 6.0, rect.bottom() - 16.0),
    );
    let row_h = if rows.is_empty() {
        track.height()
    } else {
        (track.height() / rows.len() as f32).max(6.0)
    };

    for (index, row) in rows.iter().enumerate() {
        let top = track.top() + index as f32 * row_h;
        let bar = Rect::from_min_max(
            pos2(track.left(), top + 1.0),
            pos2(track.right(), top + row_h - 1.0),
        );
        painter.rect_filled(bar, CornerRadius::same(2), palette.canvas);
        painter.text(
            pos2(rect.left() + 6.0, bar.center().y),
            Align2::LEFT_CENTER,
            &row.label,
            FontId::new(11.0, egui::FontFamily::Proportional),
            palette.text_weak,
        );
        let ranges: Vec<TimeRange> = if row.full {
            vec![TimeRange::new(0, total)]
        } else {
            row.segments.clone()
        };
        for range in ranges {
            let x0 = track.left() + track.width() * (range.start_ms as f32 / total as f32);
            let x1 = track.left() + track.width() * (range.end_ms as f32 / total as f32);
            if x1 - x0 < 1.0 {
                continue;
            }
            let seg = Rect::from_min_max(pos2(x0, bar.top()), pos2(x1, bar.bottom()));
            painter.rect_filled(seg, CornerRadius::same(2), row.color);
        }
    }

    // Adaptive ticks: five second steps for a minute, one minute steps for an hour,
    // ten minute steps beyond that. Fixed steps would either disappear at hour scale
    // or turn a short clip into a solid black strip.
    let step_ms: u64 = if total <= 60_000 {
        5_000
    } else if total <= 3_600_000 {
        60_000
    } else {
        600_000
    };
    let mut t = 0u64;
    while t <= total {
        let x = track.left() + track.width() * (t as f32 / total as f32);
        painter.line_segment(
            [pos2(x, track.bottom()), pos2(x, track.bottom() + 3.0)],
            Stroke::new(1.0, palette.border),
        );
        painter.text(
            pos2(x, track.bottom() + 4.0),
            Align2::CENTER_TOP,
            format_clock(t),
            FontId::new(10.0, egui::FontFamily::Proportional),
            palette.text_weak,
        );
        t = t.saturating_add(step_ms);
    }

    response
}

/// Two track timeline for the clip comparison page.
///
/// Unlike [timeline] this one draws two independent rulers, because the whole point
/// of the comparison is that the two files have different durations and different
/// origins: the shared interval sits at a different position on each.
pub fn dual_timeline(
    ui: &mut Ui,
    top_ms: u64,
    bottom_ms: u64,
    top_segments: &[TimeRange],
    bottom_segments: &[TimeRange],
    top_color: Color32,
    bottom_color: Color32,
    palette: &Palette,
) -> Response {
    let height = 96.0;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(3), palette.surface_raised);

    let halves = [
        (
            rect.top() + 6.0,
            top_ms.max(1),
            top_segments,
            top_color,
            "源",
        ),
        (
            rect.center().y + 6.0,
            bottom_ms.max(1),
            bottom_segments,
            bottom_color,
            "片段",
        ),
    ];
    for (top, total, segments, color, label) in halves {
        let track = Rect::from_min_max(
            pos2(rect.left() + 40.0, top),
            pos2(rect.right() - 8.0, top + 24.0),
        );
        painter.rect_filled(track, CornerRadius::same(2), palette.canvas);
        painter.text(
            pos2(rect.left() + 6.0, track.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::new(11.0, egui::FontFamily::Proportional),
            palette.text_weak,
        );
        for range in segments {
            let x0 = track.left() + track.width() * (range.start_ms as f32 / total as f32);
            let x1 = track.left() + track.width() * (range.end_ms as f32 / total as f32);
            if x1 - x0 < 1.0 {
                continue;
            }
            painter.rect_filled(
                Rect::from_min_max(pos2(x0, track.top()), pos2(x1, track.bottom())),
                CornerRadius::same(2),
                color,
            );
        }
        let step_ms: u64 = if total <= 60_000 {
            5_000
        } else if total <= 3_600_000 {
            60_000
        } else {
            600_000
        };
        let mut t = 0u64;
        while t <= total {
            let x = track.left() + track.width() * (t as f32 / total as f32);
            painter.line_segment(
                [pos2(x, track.bottom()), pos2(x, track.bottom() + 3.0)],
                Stroke::new(1.0, palette.border),
            );
            painter.text(
                pos2(x, track.bottom() + 3.0),
                Align2::CENTER_TOP,
                format_clock(t),
                FontId::new(10.0, egui::FontFamily::Proportional),
                palette.text_weak,
            );
            t = t.saturating_add(step_ms);
        }
    }
    response
}

/// Thin progress bar used by the task page and the status bar.
pub fn progress_bar(ui: &mut Ui, ratio: f32, palette: &Palette, tint: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let radius = CornerRadius::same(3);
    ui.painter()
        .rect_filled(rect, radius, palette.surface_raised);
    let filled = Rect::from_min_max(
        rect.min,
        pos2(
            rect.left() + rect.width() * ratio.clamp(0.0, 1.0),
            rect.bottom(),
        ),
    );
    if filled.width() > 0.5 {
        ui.painter().rect_filled(filled, radius, tint);
    }
}

/// Placeholder shown when a page has nothing to list.
pub fn empty_state(ui: &mut Ui, palette: &Palette, icon: Icon, title: &str, hint: &str) {
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        let size = 36.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        icons::paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(28.0)),
            icon,
            palette.text_weak.gamma_multiply(0.8),
        );
        ui.add_space(10.0);
        ui.label(
            RichText::new(title)
                .text_style(icons::TextStyleName::SectionTitle.font())
                .color(palette.text),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(hint)
                .text_style(icons::TextStyleName::Caption.font())
                .color(palette.text_weak),
        );
    });
}

/// A confirmation dialog result.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConfirmResult {
    /// Still open, nothing decided.
    Pending,
    /// The user accepted.
    Accepted,
    /// The user dismissed it.
    Dismissed,
}

/// Modal confirmation dialog for a destructive action.
///
/// Deletion is never immediate: the dialog names every file it will move to the
/// recycle bin, so a mis-click on a group header cannot silently remove a library.
pub fn confirm_dialog(
    ctx: &egui::Context,
    palette: &Palette,
    title: &str,
    body: &[String],
    accept_label: &str,
) -> ConfirmResult {
    let mut result = ConfirmResult::Pending;
    let modal = egui::Modal::new(egui::Id::unique("confirm-dialog")).frame(
        egui::Frame::new()
            .fill(palette.surface_raised)
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(CornerRadius::same(theme::RADIUS))
            .inner_margin(16.0),
    );
    modal.show(ctx, |ui| {
        ui.set_width(440.0);
        ui.horizontal(|ui| {
            icons::show(ui, 18.0, Icon::Alert, theme::DANGER);
            ui.label(
                RichText::new(title)
                    .text_style(icons::TextStyleName::SectionTitle.font())
                    .color(palette.text),
            );
        });
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                for line in body {
                    ui.label(
                        RichText::new(line)
                            .text_style(egui::TextStyle::Body)
                            .color(palette.text_weak),
                    );
                }
            });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui.button("取消").clicked() {
                result = ConfirmResult::Dismissed;
            }
            ui.add_space(6.0);
            let danger = egui::Button::new(RichText::new(accept_label).color(Color32::WHITE))
                .fill(theme::DANGER);
            if ui.add(danger).clicked() {
                result = ConfirmResult::Accepted;
            }
        });
    });
    result
}

/// Renders one row of the file list.
///
/// Returns true when the row was activated, which the caller turns into a selection
/// change. The row is drawn by hand so the thumbnail, the two line text block and the
/// trailing metadata share one hover highlight instead of three.
pub fn file_row(
    ui: &mut Ui,
    palette: &Palette,
    entry: &FileEntry,
    thumb: Option<egui::load::SizedTexture>,
    selected: bool,
    role: Option<MemberRole>,
    trailing: &dyn Fn(&mut Ui),
) -> Response {
    let height = theme::ROW_HEIGHT;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let bg = if selected {
        palette.selected
    } else if response.hovered() {
        palette.hover
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(3), bg);
    }

    let thumb_rect = Rect::from_min_size(
        pos2(rect.left() + 4.0, rect.center().y - THUMB_H as f32 * 0.5),
        vec2(THUMB_W as f32 * 0.62, THUMB_H as f32 * 0.62),
    );
    thumbnail_slot(ui, thumb_rect, thumb, palette);

    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(thumb_rect.right() + 10.0, rect.top() + 5.0),
                pos2(rect.right() - 6.0, rect.bottom() - 5.0),
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(entry.name())
                    .text_style(egui::TextStyle::Body)
                    .color(palette.text),
            );
            if let Some(role) = role {
                badge(ui, role_label(role), role_color(role), false);
            }
            if entry.status == cs_store::FileStatus::DecodeFailed {
                badge(ui, "解码失败", theme::DANGER, false);
            }
        });
        ui.horizontal(|ui| {
            caption(ui, palette, &entry.duration_text());
            ui.label(
                RichText::new("·")
                    .text_style(icons::TextStyleName::Caption.font())
                    .color(palette.text_weak),
            );
            caption(ui, palette, &format_bytes(entry.size));
            ui.label(
                RichText::new("·")
                    .text_style(icons::TextStyleName::Caption.font())
                    .color(palette.text_weak),
            );
            caption(ui, palette, &entry.resolution_text());
            if !entry.codec.is_empty() {
                ui.label(
                    RichText::new("·")
                        .text_style(icons::TextStyleName::Caption.font())
                        .color(palette.text_weak),
                );
                caption(ui, palette, &entry.codec);
            }
        });
    });

    let mut trailing_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(rect.right() - 220.0, rect.top()),
                pos2(rect.right() - 6.0, rect.bottom()),
            ))
            .layout(Layout::right_to_left(Align::Center)),
    );
    trailing(&mut trailing_ui);

    response
}

/// One tile of the thumbnail grid.
///
/// The same information as [file_row] in a different shape: a media manager needs
/// both, because scanning a set of near-identical videos is faster as pictures while
/// comparing durations and codecs is faster as rows. The tile is deliberately fixed
/// size so the grid does not reflow while thumbnails stream in.
pub fn file_tile(
    ui: &mut Ui,
    palette: &Palette,
    entry: &FileEntry,
    thumb: Option<egui::load::SizedTexture>,
    selected: bool,
    role: Option<MemberRole>,
    trailing: &dyn Fn(&mut Ui),
) -> Response {
    let width = 176.0;
    let height = 132.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let radius = CornerRadius::same(theme::RADIUS_SMALL);
    let bg = if selected {
        palette.selected
    } else if response.hovered() {
        palette.hover
    } else {
        palette.surface_raised
    };
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(
            1.0,
            if selected {
                palette.accent
            } else {
                palette.border
            },
        ),
        egui::StrokeKind::Inside,
    );

    let thumb_rect = Rect::from_min_size(
        pos2(rect.left() + 6.0, rect.top() + 6.0),
        vec2(width - 12.0, (width - 12.0) * 9.0 / 16.0),
    );
    thumbnail_slot(ui, thumb_rect, thumb, palette);

    if let Some(role) = role {
        let badge_rect = Rect::from_min_size(
            pos2(thumb_rect.left() + 4.0, thumb_rect.top() + 4.0),
            vec2(34.0, 16.0),
        );
        ui.painter()
            .rect_filled(badge_rect, CornerRadius::same(2), role_color(role));
        icons::glyph(
            ui.painter(),
            badge_rect,
            role_label(role),
            10.0,
            Color32::WHITE,
        );
    }

    let text_left = rect.left() + 8.0;
    ui.painter().text(
        pos2(text_left, thumb_rect.bottom() + 8.0),
        Align2::LEFT_TOP,
        ellipsis(&entry.name(), 22),
        FontId::new(12.0, egui::FontFamily::Proportional),
        palette.text,
    );
    ui.painter().text(
        pos2(text_left, thumb_rect.bottom() + 26.0),
        Align2::LEFT_TOP,
        format!("{} · {}", entry.duration_text(), format_bytes(entry.size)),
        FontId::new(10.5, egui::FontFamily::Proportional),
        palette.text_weak,
    );

    let mut trailing_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(rect.right() - 90.0, rect.top() + 2.0),
                pos2(rect.right() - 4.0, rect.top() + 22.0),
            ))
            .layout(Layout::right_to_left(Align::Center)),
    );
    trailing(&mut trailing_ui);

    response
}

/// Shortens a file name to a character budget, keeping the extension.
fn ellipsis(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max.saturating_sub(2)).collect();
    format!("{head}…")
}

/// Lays out a run of tiles in a wrapping grid.
///
/// [Ui::horizontal_wrapped] breaks rows by itself, which is enough here: every tile
/// is the same width, so the wrap points line up without extra bookkeeping.
pub fn tile_grid<R>(
    ui: &mut Ui,
    tiles: impl IntoIterator<Item = R>,
    mut add: impl FnMut(&mut Ui, R),
) {
    ui.horizontal_wrapped(|ui| {
        for tile in tiles {
            add(ui, tile);
        }
    });
}

/// Formats a score with its label, used in the group header.
#[must_use]
pub fn score_text(score: f32) -> String {
    format!("相似度 {}", format_percent(score))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_labels_and_colours_are_distinct() {
        let roles = [MemberRole::Source, MemberRole::Copy, MemberRole::Clip];
        let labels: std::collections::HashSet<&str> =
            roles.iter().map(|r| role_label(*r)).collect();
        assert_eq!(labels.len(), 3);
        let colors: std::collections::HashSet<[u8; 3]> = roles
            .iter()
            .map(|r| {
                let c = role_color(*r);
                [c.r(), c.g(), c.b()]
            })
            .collect();
        assert_eq!(colors.len(), 3, "each role needs its own colour");
    }

    #[test]
    fn kind_labels_cover_every_relation() {
        for kind in [
            RelationKind::Identical,
            RelationKind::SameContent,
            RelationKind::Flipped,
            RelationKind::Cropped,
            RelationKind::SubClip,
            RelationKind::Similar,
        ] {
            assert!(!kind_label(kind).is_empty());
        }
    }

    #[test]
    fn score_text_is_a_percentage() {
        assert_eq!(score_text(0.9432), "相似度 94.3%");
    }

    #[test]
    fn the_image_cache_starts_empty() {
        let cache = ImageCache::default();
        assert!(cache.thumbnails.is_empty());
        assert!(cache.previews.is_empty());
    }
}
