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
/// Width of one tile in the thumbnail grid.
pub const TILE_WIDTH: f32 = 176.0;
/// Height of one tile in the thumbnail grid.
pub const TILE_HEIGHT: f32 = 140.0;
/// Padding between a tile's border and its contents.
pub const TILE_PAD: f32 = 6.0;
/// Height cap of the thumbnail inside a tile.
pub const TILE_THUMB_H: f32 = 88.0;
/// Gap between a tile's thumbnail and its text lines.
pub const TILE_TEXT_GAP: f32 = 6.0;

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
        RelationKind::SameContent => "整段重复",
        RelationKind::Flipped => "镜像重复",
        RelationKind::Cropped => "裁剪重复",
        RelationKind::SubClip => "片段包含",
        RelationKind::Similar => "相似",
    }
}

/// Wording for the evidence score of a relation.
///
/// A group of whole copies was labelled "相似度" only because its badge said so; the
/// number is a duplicate confidence there, not a similarity. Using the relation kind
/// keeps the wording honest on the pages that list exact duplicates.
#[must_use]
pub fn score_label(kind: RelationKind) -> &'static str {
    match kind {
        RelationKind::Similar => "相似度",
        _ => "重复度",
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
///
/// The label is centred on its ink rather than on its line box: a two character CJK pill
/// drawn from the line box sits visibly high inside its own border.
pub fn badge(ui: &mut Ui, text: &str, color: Color32, filled: bool) {
    let font = FontId::new(11.0, egui::FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER);
    let ink = icons::ink_bounds(&galley);
    let size = vec2(
        ink.width() + BADGE_PAD_X * 2.0,
        ink.height() + BADGE_PAD_Y * 2.0,
    );
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let radius = CornerRadius::same(((size.y * 0.5).round() as u8).clamp(4, 12));
    let origin = pos2(
        rect.left() + BADGE_PAD_X - ink.left(),
        rect.center().y - ink.center().y,
    );
    if filled {
        ui.painter().rect_filled(rect, radius, color);
        ui.painter().galley(origin, galley, Color32::WHITE);
    } else {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, color),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(origin, galley, color);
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
        .shadow(theme::card_shadow(palette))
        .show(ui, |ui| {
            // A frame shrinks to its content, so a settings card would be as wide as
            // its longest row and the page would look ragged. Pinning the minimum
            // width makes every card span the column.
            ui.set_min_width(width - theme::CARD_PADDING * 2.0);
            add(ui)
        })
        .inner
}

/// Page heading with a subtitle.
pub fn page_header(ui: &mut Ui, palette: &Palette, title: &str, subtitle: &str) {
    page_header_with(ui, palette, title, subtitle, |_ui| {});
}

/// Large page glyph shown in the soft blue tile next to the title.
fn header_icon(title: &str) -> Icon {
    match title {
        "扫描任务" => Icon::Scan,
        "重复视频" => Icon::Layers,
        "相似视频" => Icon::Copy,
        "重复片段" => Icon::Scissors,
        "扫描历史" => Icon::History,
        _ => Icon::Settings,
    }
}

/// Page heading with a trailing action drawn on the right of the same row.
///
/// The reference layout pairs a rounded soft-blue glyph tile with a large title and
/// a muted subtitle underneath. Trailing actions stay vertically centred against the
/// whole title block, so settings keeps its reset button on every page that needs one.
pub fn page_header_with(
    ui: &mut Ui,
    palette: &Palette,
    title: &str,
    subtitle: &str,
    trailing: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        let (tile, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
        ui.painter().rect_filled(
            tile,
            CornerRadius::same(12),
            if palette.dark {
                palette.selected
            } else {
                theme::ACCENT_SOFT
            },
        );
        icons::paint(
            ui.painter(),
            Rect::from_center_size(tile.center(), Vec2::splat(27.0)),
            header_icon(title),
            palette.accent,
        );
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.add_space(1.0);
            ui.label(
                RichText::new(title)
                    .font(theme::bold_font(28.0))
                    .color(palette.text),
            );
            if !subtitle.is_empty() {
                ui.label(
                    RichText::new(subtitle)
                        .text_style(icons::TextStyleName::Caption.font())
                        .color(palette.text_weak),
                );
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| trailing(ui));
    });
    ui.add_space(14.0);
}

/// Section heading inside a page or a panel.
pub fn section_title(ui: &mut Ui, palette: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::bold_font(16.0))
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
    // Both tracks use one highlight colour. Blue for the source and brown for the clip
    // made the widget look like the colours carried some meaning of their own, when the
    // two tracks are just two views of the same matched range; the row labels already
    // say which file is which. `bottom_color` is kept in the signature for callers.
    let highlight = top_color;
    let _ = bottom_color;
    let legend_h = 20.0;
    let height = 96.0 + legend_h;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(3), palette.surface_raised);

    // A swatch plus one sentence under the tracks is what makes the bar self-explanatory:
    // a coloured bar alone told the user nothing about whether it marked a difference or
    // a match.
    let legend_y = rect.top() + 9.0;
    painter.rect_filled(
        Rect::from_min_size(pos2(rect.left() + 6.0, legend_y), vec2(10.0, 10.0)),
        CornerRadius::same(2),
        highlight,
    );
    painter.text(
        pos2(rect.left() + 22.0, legend_y + 5.0),
        Align2::LEFT_CENTER,
        "蓝色 = 对上的部分　·　空白 = 对不上的部分（两排各按自己的时长画）",
        FontId::new(10.5, egui::FontFamily::Proportional),
        palette.text_weak,
    );

    let halves = [
        (
            rect.top() + legend_h + 4.0,
            top_ms.max(1),
            top_segments,
            "源文件",
        ),
        (
            rect.top() + legend_h + 4.0 + 50.0,
            bottom_ms.max(1),
            bottom_segments,
            "片段文件",
        ),
    ];
    for (top, total, segments, label) in halves {
        // The right margin is where the last tick label lives: drawn flush at the track
        // end, "4:00" was centred on the edge and half of it fell outside the widget.
        let track = Rect::from_min_max(
            pos2(rect.left() + 56.0, top),
            pos2(rect.right() - 18.0, top + 22.0),
        );
        painter.rect_filled(track, CornerRadius::same(2), palette.canvas);
        painter.text(
            pos2(rect.left() + 6.0, track.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::new(11.0, egui::FontFamily::Proportional),
            palette.text_weak,
        );
        painter.text(
            pos2(rect.right() - 6.0, track.center().y),
            Align2::RIGHT_CENTER,
            format_clock(total),
            FontId::new(10.0, egui::FontFamily::Proportional),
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
                highlight,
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
            // The first and last tick are pinned inside the track instead of being
            // centred on it, which is what keeps their labels readable at any width.
            let align = if x - track.left() < 16.0 {
                Align2::LEFT_TOP
            } else if track.right() - x < 16.0 {
                Align2::RIGHT_TOP
            } else {
                Align2::CENTER_TOP
            };
            painter.text(
                pos2(x, track.bottom() + 3.0),
                align,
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
    let (rect, _) = ui.allocate_exact_size(vec2(width, 10.0), Sense::hover());
    let radius = CornerRadius::same(5);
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

/// Rounded, thicker bar that visualises a group's duplicate or similarity degree.
///
/// The task and status bars keep their thin [progress_bar]; a review card needs a
/// figure that reads at a glance, so the track is taller and outlined.
pub fn degree_bar(ui: &mut Ui, ratio: f32, palette: &Palette, tint: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 10.0), Sense::hover());
    let radius = CornerRadius::same(5);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, palette.surface_raised);
    let fraction = ratio.clamp(0.0, 1.0);
    let filled = Rect::from_min_max(
        rect.min,
        pos2(rect.left() + rect.width() * fraction, rect.bottom()),
    );
    if filled.width() > 0.5 {
        painter.rect_filled(filled, radius, tint);
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
}

/// Placeholder shown when a page has nothing to list.
pub fn empty_state(ui: &mut Ui, palette: &Palette, icon: Icon, title: &str, hint: &str) {
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        let size = 56.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(14),
            if palette.dark {
                palette.selected
            } else {
                theme::ACCENT_SOFT
            },
        );
        icons::paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(28.0)),
            icon,
            palette.accent,
        );
        ui.add_space(12.0);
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
            if icons::labeled_button(ui, Icon::Close, "取消", palette.text_weak, false, true)
                .clicked()
            {
                result = ConfirmResult::Dismissed;
            }
            ui.add_space(6.0);
            if icons::danger_button(ui, Icon::Trash, accept_label, true).clicked() {
                result = ConfirmResult::Accepted;
            }
        });
    });
    result
}

/// Renders one row of the file list.
///
/// The row is laid out explicitly instead of being nested inside horizontal layouts.
/// The previous version sized the text block from the whole row and then painted the
/// trailing metadata over it, so a long name ran underneath the offsets and the shared
/// length. The trailing column is now reserved first and the name is truncated into
/// whatever is left, which keeps the two apart at every window width.
///
/// `trailing_width` is the width reserved on the right, measured by the caller with
/// [caption_width]; pass `0.0` for a row that has no metadata.
pub fn file_row(
    ui: &mut Ui,
    palette: &Palette,
    entry: &FileEntry,
    thumb: Option<egui::load::SizedTexture>,
    selected: bool,
    role: Option<MemberRole>,
    trailing_width: f32,
    trailing: &dyn Fn(&mut Ui),
) -> Response {
    let height = theme::ROW_HEIGHT;
    let width = ui.available_width();
    let (outer, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());

    // The highlight covers the row exactly: the full height, inset only horizontally.
    // Insetting the height as well left a two pixel strip of the neighbouring row showing
    // above and below the selection, which is what made the covered range look wrong.
    // Flat against the scroll area the band reads as a divider, hence the side inset.
    let rect = outer.shrink2(vec2(theme::ROW_INSET, 0.0));
    let bg = if selected {
        palette.selected
    } else if response.hovered() {
        palette.hover
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::RADIUS_SMALL), bg);
    }

    // Contents are inset inside the highlight. Without this the trailing percentage sat
    // flush against the band's edge, which read as if it had been pushed out of the row.
    let content = rect.shrink2(vec2(theme::ROW_CONTENT_PAD, 0.0));

    let scale = 0.66_f32;
    let thumb_size = vec2(THUMB_W as f32 * scale, THUMB_H as f32 * scale);
    let thumb_rect = Rect::from_min_size(
        pos2(content.left(), content.center().y - thumb_size.y * 0.5),
        thumb_size,
    );
    thumbnail_slot(ui, thumb_rect, thumb, palette);

    let reserved = trailing_width.clamp(0.0, (content.width() - 120.0).max(0.0));
    let gap = if reserved > 0.0 { theme::ROW_GAP } else { 0.0 };
    let text_left = thumb_rect.right() + 10.0;
    let text_right = (content.right() - reserved - gap).max(text_left + 40.0);

    // The two lines get absolute rectangles instead of being stacked inside a nested
    // layout. Their combined height is known (18 + 2 + 15), so both can be centred in the
    // row exactly, and the metadata can never drift below the highlight the way it did
    // when it followed a cursor pushed down by the name row.
    let block_h = 18.0 + 2.0 + 15.0;
    let block_top = rect.center().y - block_h * 0.5;
    let name_rect = Rect::from_min_max(
        pos2(text_left, block_top),
        pos2(text_right, block_top + 18.0),
    );
    let meta_rect = Rect::from_min_max(
        pos2(text_left, block_top + 20.0),
        pos2(text_right, block_top + block_h),
    );

    let mut name_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(name_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    // The badges are measured before the name is drawn: the name is what gives way when
    // the column is narrow, never the role.
    let mut taken = 0.0;
    if let Some(role) = role {
        taken += badge_width(&name_ui, role_label(role)) + 4.0;
    }
    if entry.status == cs_store::FileStatus::DecodeFailed {
        taken += badge_width(&name_ui, "解码失败") + 4.0;
    }
    name_ui.allocate_ui_with_layout(
        vec2((name_rect.width() - taken).max(24.0), name_rect.height()),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(entry.name())
                        .text_style(egui::TextStyle::Body)
                        .color(palette.text),
                )
                .truncate(),
            );
        },
    );
    if let Some(role) = role {
        badge(&mut name_ui, role_label(role), role_color(role), false);
    }
    if entry.status == cs_store::FileStatus::DecodeFailed {
        badge(&mut name_ui, "解码失败", theme::DANGER, false);
    }

    // The metadata is one string rather than five labels and four separators: drawn
    // separately they could not be truncated as a unit, so a long codec name pushed the
    // rest of the line out of the row.
    let mut meta = format!(
        "{} · {} · {}",
        entry.duration_text(),
        format_bytes(entry.size),
        entry.resolution_text()
    );
    if !entry.codec.is_empty() {
        meta.push_str(" · ");
        meta.push_str(&entry.codec);
    }
    let folder = entry.folder();
    if !folder.is_empty() {
        meta.push_str(" · ");
        meta.push_str(&folder);
    }
    let mut meta_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(meta_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    meta_ui
        .add(
            egui::Label::new(
                RichText::new(&meta)
                    .text_style(icons::TextStyleName::Caption.font())
                    .color(palette.text_weak),
            )
            .truncate(),
        )
        .on_hover_text(&meta);

    if reserved > 0.0 {
        let mut trailing_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    pos2(content.right() - reserved, rect.top()),
                    pos2(content.right(), rect.bottom()),
                ))
                .layout(Layout::right_to_left(Align::Center)),
        );
        trailing(&mut trailing_ui);
    }

    response
}

/// Horizontal padding inside a badge.
const BADGE_PAD_X: f32 = 6.0;
/// Vertical padding inside a badge.
const BADGE_PAD_Y: f32 = 3.0;

/// Width a [badge] with this text will occupy, so a caller can reserve it up front.
pub fn badge_width(ui: &Ui, text: &str) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        FontId::new(11.0, egui::FontFamily::Proportional),
        Color32::PLACEHOLDER,
    );
    icons::ink_bounds(&galley).width() + BADGE_PAD_X * 2.0
}

/// Width a caption with this text will occupy, so a row can reserve its trailing column.
pub fn caption_width(ui: &Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_owned(),
            FontId::new(11.0, egui::FontFamily::Proportional),
            Color32::PLACEHOLDER,
        )
        .size()
        .x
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
    marked: Option<bool>,
    role: Option<MemberRole>,
    trailing_width: f32,
    trailing: &dyn Fn(&mut Ui),
) -> (Response, Option<Response>) {
    let width = TILE_WIDTH;
    let height = TILE_HEIGHT;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let radius = CornerRadius::same(theme::RADIUS_SMALL);
    // The fill is drawn once, for the whole tile. It used to be drawn first and then
    // covered by the thumbnail's own raised rectangle, so the visible grey area was only
    // the text strip and the tile looked like two stacked boxes with different widths.
    let bg = if selected {
        palette.selected
    } else if response.hovered() {
        palette.hover
    } else {
        palette.surface_raised
    };
    ui.painter().rect_filled(rect, radius, bg);

    let inner = rect.shrink2(vec2(TILE_PAD, TILE_PAD));
    let thumb_rect = Rect::from_min_size(
        inner.min,
        vec2(
            inner.width(),
            (inner.width() * 9.0 / 16.0).min(TILE_THUMB_H),
        ),
    );
    thumbnail_slot(ui, thumb_rect, thumb, palette);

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

    if let Some(role) = role {
        // The pill hugs the thumbnail's top left corner. Its width comes from the label,
        // and the text is centred on its ink so it does not ride high inside the pill.
        let galley = ui.painter().layout_no_wrap(
            role_label(role).to_owned(),
            FontId::new(10.0, egui::FontFamily::Proportional),
            Color32::PLACEHOLDER,
        );
        let ink = icons::ink_bounds(&galley);
        let badge_size = vec2(ink.width() + 10.0, ink.height() + 5.0);
        let badge_rect = Rect::from_min_size(
            pos2(thumb_rect.left() + 4.0, thumb_rect.top() + 4.0),
            badge_size,
        );
        ui.painter()
            .rect_filled(badge_rect, CornerRadius::same(2), role_color(role));
        ui.painter().galley(
            pos2(
                badge_rect.left() + 5.0 - ink.left(),
                badge_rect.center().y - ink.center().y,
            ),
            galley,
            Color32::WHITE,
        );
    }

    // The two text lines are drawn inside the tile, clipped to the strip below the
    // thumbnail: drawn straight onto the painter they ran past the card when the name was
    // long, which is why the grey area looked like it had the wrong extent.
    let text_rect = Rect::from_min_max(
        pos2(inner.left(), thumb_rect.bottom() + TILE_TEXT_GAP),
        pos2(inner.right(), inner.bottom()),
    );
    let name_font = FontId::new(12.0, egui::FontFamily::Proportional);
    let name = fit_text_width(ui, &entry.name(), &name_font, text_rect.width());
    let meta_font = FontId::new(10.5, egui::FontFamily::Proportional);
    let meta = fit_text_width(
        ui,
        &format!("{} · {}", entry.duration_text(), format_bytes(entry.size)),
        &meta_font,
        text_rect.width(),
    );
    // Paint through a painter clipped to this tile's text strip: even an unusually
    // wide glyph or a fallback font can never spill into the neighbouring tile.
    let clipped = ui.painter().with_clip_rect(text_rect);
    clipped.text(
        pos2(text_rect.left(), text_rect.top()),
        Align2::LEFT_TOP,
        name,
        name_font,
        palette.text,
    );
    clipped.text(
        pos2(text_rect.left(), text_rect.top() + 17.0),
        Align2::LEFT_TOP,
        meta,
        meta_font,
        palette.text_weak,
    );

    let mark_response = marked.map(|checked| {
        let mark_rect = Rect::from_min_size(
            pos2(thumb_rect.right() - 25.0, thumb_rect.top() + 4.0),
            Vec2::splat(21.0),
        );
        let response = ui.interact(
            mark_rect.expand(4.0),
            ui.make_persistent_id(("tile-mark", entry.id.0)),
            Sense::click(),
        );
        icons::paint_check_box(
            ui.painter(),
            mark_rect,
            checked,
            palette,
            response.hovered(),
        );
        response
    });

    if trailing_width > 0.0 {
        let mark_gap = if marked.is_some() { 28.0 } else { 0.0 };
        let mut trailing_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    pos2(
                        thumb_rect.right() - trailing_width - 4.0 - mark_gap,
                        thumb_rect.top() + 3.0,
                    ),
                    pos2(thumb_rect.right() - 4.0 - mark_gap, thumb_rect.top() + 21.0),
                ))
                .layout(Layout::right_to_left(Align::Center)),
        );
        trailing(&mut trailing_ui);
    }

    (response, mark_response)
}

/// Shortens text by measured pixel width for the given font, appending an ellipsis.
/// CJK glyphs are roughly twice as wide as Latin ones, so a character-count budget
/// is not enough to keep a tile name inside its own column.
fn fit_text_width(ui: &Ui, text: &str, font: &FontId, max_width: f32) -> String {
    let width_of = |candidate: &str| {
        ui.painter()
            .layout_no_wrap(candidate.to_owned(), font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
    };
    if width_of(text) <= max_width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut low = 0usize;
    let mut high = chars.len();
    while low < high {
        let mid = (low + high).div_ceil(2);
        let candidate: String = chars[..mid].iter().collect::<String>() + "…";
        if width_of(&candidate) <= max_width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    chars[..low].iter().collect::<String>() + "…"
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

/// Formats a score with the label its relation kind calls for.
#[must_use]
pub fn score_text(kind: RelationKind, score: f32) -> String {
    format!("{} {}", score_label(kind), format_percent(score))
}

/// Draws only the rows that are actually on screen, for lists of variable height.
///
/// [egui::ScrollArea::show_rows] handles a table of fixed-height rows, but a group
/// card grows and shrinks: it has a member list, a grid mode and a footer, and its
/// height depends on the number of members and on whether it is expanded. Drawing
/// every card and letting the scroll area clip them is correct but not affordable:
/// each card asks the engine for thumbnails, so a library with three hundred groups
/// would issue thousands of requests per frame.
///
/// The list therefore measures every card it draws and remembers the height. The
/// first frame of an unknown card uses the estimate, and the measurement lands on
/// the next frame. A card that changes height (expanded, or a thumbnail that arrives
/// and reflows the text) is remeasured the moment it is drawn again.
#[derive(Default)]
pub struct VirtualList {
    heights: HashMap<u64, f32>,
    estimate: f32,
}

impl VirtualList {
    /// Builds a list with an estimate for cards that were never drawn.
    #[must_use]
    pub fn new(estimate: f32) -> Self {
        Self {
            heights: HashMap::new(),
            estimate,
        }
    }

    /// Height used for a card before it was measured.
    #[must_use]
    pub fn estimate(&self) -> f32 {
        self.estimate
    }

    /// Number of measured cards, used by the tests.
    #[must_use]
    pub fn measured(&self) -> usize {
        self.heights.len()
    }

    /// Height of one card, measured or estimated.
    fn height(&self, key: u64) -> f32 {
        self.heights.get(&key).copied().unwrap_or(self.estimate)
    }

    /// Forgets every measurement, used when the list is rebuilt.
    pub fn clear(&mut self) {
        self.heights.clear();
    }

    /// Total height of the list including the gaps.
    #[must_use]
    pub fn total_height(&self, keys: &[u64], gap: f32) -> f32 {
        if keys.is_empty() {
            return 0.0;
        }
        let sum: f32 = keys.iter().map(|k| self.height(*k)).sum();
        sum + gap * (keys.len().saturating_sub(1)) as f32
    }

    /// Draws the visible cards.
    ///
    /// `keys` must be stable across frames and in display order; they are what the
    /// measurements are remembered under, so reusing the same key for a different
    /// card would make it inherit the previous height.
    pub fn show<R>(
        &mut self,
        ui: &mut Ui,
        id_salt: &str,
        keys: &[u64],
        gap: f32,
        mut add: impl FnMut(&mut Ui, usize) -> R,
    ) {
        if keys.is_empty() {
            return;
        }
        // Prefix offsets are recomputed every frame from the remembered heights. That
        // is O(n) arithmetic over a few hundred entries, which is far cheaper than the
        // layout work it saves.
        let mut offsets = Vec::with_capacity(keys.len());
        let mut y = 0.0_f32;
        for key in keys {
            offsets.push(y);
            y += self.height(*key) + gap;
        }
        let total = (y - gap).max(0.0);
        let mut remeasured = false;

        egui::ScrollArea::vertical()
            .id_salt(id_salt)
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                ui.set_height(total);
                let top = ui.max_rect().top();
                let left = ui.max_rect().left();
                let width = ui.max_rect().width();
                // Binary search would be faster, but the loop also has to skip cards
                // whose measured height is still the estimate, and those are found by
                // walking forward from the first visible offset anyway.
                let mut first = keys.len();
                for (index, offset) in offsets.iter().enumerate() {
                    if *offset + self.height(keys[index]) >= viewport.min.y {
                        first = index;
                        break;
                    }
                }
                let mut index = first;
                while index < keys.len() {
                    let offset = offsets[index];
                    if offset > viewport.max.y {
                        break;
                    }
                    let height = self.height(keys[index]).max(1.0);
                    let rect = Rect::from_min_size(pos2(left, top + offset), vec2(width, height));
                    let inner = ui
                        .scope_builder(egui::UiBuilder::new().max_rect(rect), |card_ui| {
                            add(card_ui, index)
                        })
                        .response;
                    // The measurement is taken from the space the card actually used,
                    // not from the rect it was given: a card that shrank must not keep
                    // a tall gap, and one that grew must not overlap the next.
                    let measured = inner.rect.height();
                    if (measured - height).abs() > 0.5 && measured.is_finite() && measured > 0.0 {
                        self.heights.insert(keys[index], measured);
                        remeasured = true;
                    }
                    index += 1;
                }
            });
        if remeasured {
            // The offsets changed, so the scroll position has to be recomputed before
            // the next frame can draw the right cards.
            ui.ctx().request_repaint();
        }
    }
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
        assert_eq!(score_text(RelationKind::Similar, 0.9432), "相似度 94.3%");
        assert_eq!(
            score_text(RelationKind::SameContent, 0.9432),
            "重复度 94.3%"
        );
    }

    #[test]
    fn degree_bar_fills_proportionally_to_the_ratio() {
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        let palette = Palette::light();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(200.0);
            degree_bar(ui, 0.25, &palette, theme::SUCCESS);
        });
        output.textures_delta.clear();
        let mut track_width = 0.0f32;
        let mut filled_width = 0.0f32;
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Rect(shape) = &clipped.shape {
                if shape.fill == theme::SUCCESS {
                    filled_width = shape.rect.width();
                } else if shape.fill == palette.surface_raised {
                    track_width = shape.rect.width();
                }
            }
        }
        assert!(track_width > 100.0, "track was not drawn: {track_width}");
        assert!(
            (filled_width - track_width * 0.25).abs() < 1.0,
            "a 25% degree should fill a quarter of {track_width}, got {filled_width}"
        );
    }

    #[test]
    fn the_image_cache_starts_empty() {
        let cache = ImageCache::default();
        assert!(cache.thumbnails.is_empty());
        assert!(cache.previews.is_empty());
    }

    #[test]
    fn an_unmeasured_virtual_list_uses_its_estimate() {
        let list = VirtualList::new(100.0);
        assert_eq!(list.measured(), 0);
        // Three estimated cards plus two gaps of 8.
        assert!((list.total_height(&[1, 2, 3], 8.0) - 316.0).abs() < 1e-3);
        assert!(list.total_height(&[], 8.0).abs() < 1e-3);
    }

    #[test]
    fn clearing_a_virtual_list_forgets_every_measurement() {
        let mut list = VirtualList::new(50.0);
        list.heights.insert(7, 200.0);
        assert_eq!(list.measured(), 1);
        assert!((list.total_height(&[7], 8.0) - 200.0).abs() < 1e-3);
        list.clear();
        assert_eq!(list.measured(), 0);
        assert!((list.total_height(&[7], 8.0) - 50.0).abs() < 1e-3);
    }

    /// Runs one row through a headless pass and returns the rect of every text shape.
    fn row_text_rects(trailing: &str) -> Vec<(String, Rect)> {
        // Only the style is installed: the system fonts come with an atlas delta that a
        // headless pass cannot apply, and the measurements here do not need the glyphs.
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        let palette = Palette::light();
        let entry = FileEntry {
            id: cs_core::FileId(1),
            path: std::path::PathBuf::from(
                "a-very-long-file-name-that-would-overlap-the-metadata-source.mp4",
            ),
            size: 1_234_567,
            duration_ms: 240_000,
            resolution: Some((1920, 1080)),
            codec: "h264".to_string(),
            status: cs_store::FileStatus::Ok,
            stat: cs_store::FingerprintStat::default(),
        };
        let mut out = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(420.0);
            let width = caption_width(ui, trailing);
            file_row(
                ui,
                &palette,
                &entry,
                None,
                false,
                Some(MemberRole::Copy),
                width + 6.0,
                &|ui| caption(ui, &palette, trailing),
            );
        });
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Text(shape) = &clipped.shape {
                out.push((
                    shape.galley.text().to_string(),
                    shape.visual_bounding_rect(),
                ));
            }
        }
        // A headless pass produces font atlases no renderer consumes; epaint panics when
        // they are dropped unapplied, which is an assertion for a window and noise here.
        output.textures_delta.clear();
        out
    }

    #[test]
    fn a_long_name_is_truncated_before_the_trailing_metadata() {
        let trailing = "100.0% · @0:00.000 · 共享 4:00";
        let shapes = row_text_rects(trailing);
        let meta = shapes
            .iter()
            .find(|(text, _)| text.starts_with("100.0%"))
            .expect("the trailing metadata is drawn");
        let name = shapes
            .iter()
            .find(|(text, _)| text.contains("source.mp4") || text.contains('…'))
            .expect("the name is drawn");
        assert!(
            name.1.right() <= meta.1.left() + 0.5,
            "the name ends at {} but the metadata starts at {}",
            name.1.right(),
            meta.1.left()
        );
    }

    #[test]
    fn the_status_badge_width_covers_its_label() {
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        let mut widths = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for role in [MemberRole::Source, MemberRole::Copy, MemberRole::Clip] {
                widths.push((role_label(role), badge_width(ui, role_label(role))));
            }
        });
        output.textures_delta.clear();
        for (label, width) in widths {
            // 34 px was the fixed pill width; the longest label needs more than that.
            assert!(width > 20.0, "{label} measured {width}");
        }
    }
    #[test]
    fn file_row_metadata_includes_folder_path_for_context() {
        let ctx = egui::Context::default();
        crate::theme::install_style(&ctx);
        let palette = Palette::light();
        let entry = FileEntry {
            id: cs_core::FileId(1),
            path: std::path::PathBuf::from(r"D:\Videos\收藏合集\source.mp4"),
            size: 1_234_567,
            duration_ms: 240_000,
            resolution: Some((1920, 1080)),
            codec: "h264".to_string(),
            status: cs_store::FileStatus::Ok,
            stat: cs_store::FingerprintStat::default(),
        };
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(760.0);
            file_row(
                ui,
                &palette,
                &entry,
                None,
                false,
                Some(MemberRole::Copy),
                100.0,
                &|ui| caption(ui, &palette, "可信度 95.0%"),
            );
        });
        output.textures_delta.clear();
        let mut meta_text = None;
        for clipped in &output.shapes {
            if let egui::epaint::Shape::Text(shape) = &clipped.shape {
                if shape.galley.text().starts_with("4:00 · ") {
                    meta_text = Some(shape.galley.text().to_owned());
                }
            }
        }
        let meta = meta_text.expect("metadata line is drawn");
        assert!(
            meta.contains(r"D:\Videos\收藏合集"),
            "folder path missing from metadata line: {meta}"
        );
        assert!(
            meta.contains("h264"),
            "existing metadata should stay before the path: {meta}"
        );
    }
}
