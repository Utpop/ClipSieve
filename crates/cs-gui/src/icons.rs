//! Line icons drawn with the egui painter.
//!
//! The icon set is a small subset of Lucide's geometry, re-expressed as stroke
//! paths: consistent one and a half pixel strokes, round caps, a twenty pixel box.
//! Drawing them here rather than loading an icon font keeps one font family in the
//! binary and lets an icon take the colour of the widget it sits in.

use egui::{pos2, Align2, Color32, FontId, Painter, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};

/// The icons the interface uses.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Icon {
    /// Folder with a plus, used for adding a scan root.
    FolderPlus,
    /// Play triangle, used to start a scan.
    Play,
    /// Two vertical bars, used to pause a run.
    Pause,
    /// Square, used to stop a run.
    Stop,
    /// Magnifier, used for search.
    Search,
    /// Sliders, used for the filter popup.
    Filter,
    /// Gear, used for settings.
    Settings,
    /// Stack of layers, used for the duplicate groups page.
    Layers,
    /// Two overlapping rectangles, used for similar pairs.
    Copy,
    /// Scissors over a strip, used for sub-clip containment.
    Scissors,
    /// Clock with an arrow, used for history.
    History,
    /// List of lines, used for the file list.
    List,
    /// Four squares, used for the thumbnail grid.
    Grid,
    /// Downward chevron, used for expand and collapse.
    ChevronDown,
    /// Rightward chevron, used for a collapsed group.
    ChevronRight,
    /// Trash can, used for deletion.
    Trash,
    /// Arrow leaving a tray, used for export.
    Export,
    /// Folder, used for revealing a file.
    Folder,
    /// Cross, used to dismiss a dialog.
    Close,
    /// Info circle, used in the detail panel headings.
    Info,
    /// Refresh arrows, used to rescan the library.
    Refresh,
    /// Warning triangle.
    Alert,
    /// Downward arrow into a tray, used for component downloads.
    Download,
    /// Radar target used by the scan task page and its navigation entry.
    Scan,
    /// Pulse wave used by the running task card.
    Pulse,
    /// Bar chart used by the last-run summary card.
    Stats,
    /// Solid folder silhouette used for card headings.
    FolderSolid,
    /// Outlined circle with a question mark, used by help hints.
    HelpCircle,
    /// Pencil outline used to rename a group.
    Edit,
    /// Check mark used by toggle controls.
    Check,
}

/// Rotates a 2D vector by `(cos, sin)`.
#[must_use]
fn rotate(v: (f32, f32), cos: f32, sin: f32) -> (f32, f32) {
    (v.0 * cos - v.1 * sin, v.0 * sin + v.1 * cos)
}

/// Size of the icons in a toolbar button.
pub const TOOLBAR_SIZE: f32 = 18.0;
/// Size of the icons in the navigation rail.
pub const NAV_SIZE: f32 = 16.0;
/// Size of the icons in a row action.
pub const ROW_SIZE: f32 = 14.0;

/// Draws an icon into a rectangle, tinted with one colour.
///
/// Every path is expressed in a normalised 0..1 box and mapped onto the target
/// rectangle, so the same geometry stays crisp at any size.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    let stroke = Stroke::new((s * 0.095).clamp(1.3, 2.1), color);
    let p = |x: f32, y: f32| pos2(rect.left() + x * s, rect.top() + y * s);
    let line = |a: Pos2, b: Pos2| painter.line_segment([a, b], stroke);
    let circle = |c: Pos2, r: f32| painter.circle_stroke(c, r * s, stroke);
    let rrect = |a: Pos2, b: Pos2, radius: f32| {
        let r = Rect::from_two_pos(a, b);
        painter.rect_stroke(
            r,
            egui::CornerRadius::same((radius * s).max(1.0) as u8),
            stroke,
            egui::StrokeKind::Middle,
        );
    };

    match icon {
        Icon::FolderPlus => {
            line(p(0.12, 0.28), p(0.40, 0.28));
            line(p(0.40, 0.28), p(0.48, 0.38));
            line(p(0.48, 0.38), p(0.88, 0.38));
            line(p(0.88, 0.38), p(0.88, 0.80));
            line(p(0.88, 0.80), p(0.12, 0.80));
            line(p(0.12, 0.80), p(0.12, 0.28));
            line(p(0.50, 0.50), p(0.50, 0.70));
            line(p(0.40, 0.60), p(0.60, 0.60));
        }
        Icon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![p(0.30, 0.18), p(0.82, 0.50), p(0.30, 0.82)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Pause => {
            painter.rect_filled(
                Rect::from_two_pos(p(0.30, 0.20), p(0.43, 0.80)),
                egui::CornerRadius::same(1),
                color,
            );
            painter.rect_filled(
                Rect::from_two_pos(p(0.57, 0.20), p(0.70, 0.80)),
                egui::CornerRadius::same(1),
                color,
            );
        }
        Icon::Stop => {
            painter.rect_filled(
                Rect::from_two_pos(p(0.24, 0.24), p(0.76, 0.76)),
                egui::CornerRadius::same(2),
                color,
            );
        }
        Icon::Search => {
            circle(p(0.44, 0.44), 0.26);
            line(p(0.64, 0.64), p(0.84, 0.84));
        }
        Icon::Filter => {
            line(p(0.14, 0.30), p(0.86, 0.30));
            line(p(0.14, 0.52), p(0.66, 0.52));
            line(p(0.14, 0.74), p(0.46, 0.74));
        }
        Icon::Settings => {
            circle(p(0.50, 0.50), 0.18);
            for k in 0..8 {
                #[allow(clippy::cast_precision_loss)]
                let angle = std::f32::consts::TAU * (k as f32) / 8.0;
                let (sin, cos) = angle.sin_cos();
                line(
                    pos2(
                        p(0.50, 0.50).x + cos * 0.28 * s,
                        p(0.50, 0.50).y + sin * 0.28 * s,
                    ),
                    pos2(
                        p(0.50, 0.50).x + cos * 0.40 * s,
                        p(0.50, 0.50).y + sin * 0.40 * s,
                    ),
                );
            }
        }
        Icon::Layers => {
            line(p(0.50, 0.16), p(0.86, 0.34));
            line(p(0.86, 0.34), p(0.50, 0.52));
            line(p(0.50, 0.52), p(0.14, 0.34));
            line(p(0.14, 0.34), p(0.50, 0.16));
            line(p(0.14, 0.54), p(0.50, 0.72));
            line(p(0.50, 0.72), p(0.86, 0.54));
        }
        Icon::Copy => {
            rrect(p(0.14, 0.14), p(0.62, 0.62), 0.06);
            rrect(p(0.38, 0.38), p(0.86, 0.86), 0.06);
        }
        Icon::Scissors => {
            circle(p(0.28, 0.24), 0.12);
            circle(p(0.28, 0.76), 0.12);
            line(p(0.38, 0.31), p(0.84, 0.72));
            line(p(0.38, 0.69), p(0.84, 0.28));
        }
        Icon::History => {
            circle(p(0.52, 0.52), 0.32);
            line(p(0.52, 0.52), p(0.52, 0.32));
            line(p(0.52, 0.52), p(0.66, 0.60));
        }
        Icon::List => {
            for y in [0.26_f32, 0.50, 0.74] {
                line(p(0.14, y), p(0.86, y));
            }
        }
        Icon::Grid => {
            rrect(p(0.14, 0.14), p(0.44, 0.44), 0.05);
            rrect(p(0.56, 0.14), p(0.86, 0.44), 0.05);
            rrect(p(0.14, 0.56), p(0.44, 0.86), 0.05);
            rrect(p(0.56, 0.56), p(0.86, 0.86), 0.05);
        }
        Icon::ChevronDown => {
            line(p(0.26, 0.40), p(0.50, 0.64));
            line(p(0.50, 0.64), p(0.74, 0.40));
        }
        Icon::ChevronRight => {
            line(p(0.40, 0.26), p(0.64, 0.50));
            line(p(0.64, 0.50), p(0.40, 0.74));
        }
        Icon::Trash => {
            line(p(0.14, 0.28), p(0.86, 0.28));
            line(p(0.38, 0.28), p(0.40, 0.16));
            line(p(0.40, 0.16), p(0.60, 0.16));
            line(p(0.60, 0.16), p(0.62, 0.28));
            line(p(0.22, 0.28), p(0.28, 0.86));
            line(p(0.78, 0.28), p(0.72, 0.86));
            line(p(0.28, 0.86), p(0.72, 0.86));
        }
        Icon::Export => {
            line(p(0.50, 0.14), p(0.50, 0.62));
            line(p(0.32, 0.32), p(0.50, 0.14));
            line(p(0.68, 0.32), p(0.50, 0.14));
            line(p(0.16, 0.66), p(0.16, 0.86));
            line(p(0.16, 0.86), p(0.84, 0.86));
            line(p(0.84, 0.86), p(0.84, 0.66));
        }
        Icon::Folder => {
            line(p(0.12, 0.28), p(0.40, 0.28));
            line(p(0.40, 0.28), p(0.48, 0.38));
            line(p(0.48, 0.38), p(0.88, 0.38));
            line(p(0.88, 0.38), p(0.88, 0.80));
            line(p(0.88, 0.80), p(0.12, 0.80));
            line(p(0.12, 0.80), p(0.12, 0.28));
        }
        Icon::Close => {
            line(p(0.26, 0.26), p(0.74, 0.74));
            line(p(0.74, 0.26), p(0.26, 0.74));
        }
        Icon::Info => {
            circle(p(0.50, 0.50), 0.34);
            line(p(0.50, 0.44), p(0.50, 0.70));
            line(p(0.50, 0.30), p(0.50, 0.33));
        }
        Icon::Refresh => {
            // A clockwise arc of 300 degrees with an arrow head whose tip is the arc's
            // own end point and whose arms are computed from the tangent there. The
            // previous version drew the arc ending bottom left and placed a hard coded
            // head top right, so the two pieces pointed at unrelated places.
            let centre = p(0.50, 0.50);
            let radius = 0.28 * s;
            let start = -std::f32::consts::TAU / 24.0; // -15 degrees
            let sweep = 5.0 * std::f32::consts::PI / 3.0; // 300 degrees clockwise
            let steps = 36;
            let mut previous: Option<Pos2> = None;
            for k in 0..=steps {
                #[allow(clippy::cast_precision_loss)]
                let t = k as f32 / steps as f32;
                let angle = start + sweep * t;
                let (sin, cos) = angle.sin_cos();
                let point = pos2(centre.x + cos * radius, centre.y + sin * radius);
                if let Some(from) = previous {
                    line(from, point);
                }
                previous = Some(point);
            }
            // At the end of the arc the tangent of a clockwise sweep is (-sin, cos).
            // The head is a chevron opening from the tip back along -tangent.
            let end = start + sweep;
            let (sin, cos) = end.sin_cos();
            let tip = pos2(centre.x + cos * radius, centre.y + sin * radius);
            let tangent = (-sin, cos);
            let arm = 0.20 * s;
            let spread = 0.55_f32; // ~32 degrees each side of the tangent
            for sign in [-1.0_f32, 1.0_f32] {
                let phi = std::f32::consts::PI + sign * spread;
                let (sphi, cphi) = phi.sin_cos();
                let (bx, by) = rotate(tangent, cphi, sphi);
                line(tip, pos2(tip.x + bx * arm, tip.y + by * arm));
            }
        }
        Icon::Alert => {
            line(p(0.50, 0.16), p(0.90, 0.82));
            line(p(0.90, 0.82), p(0.10, 0.82));
            line(p(0.10, 0.82), p(0.50, 0.16));
            line(p(0.50, 0.42), p(0.50, 0.62));
            line(p(0.50, 0.72), p(0.50, 0.75));
        }
        Icon::Download => {
            // Stem, arrow head, and the tray the arrow drops into.
            line(p(0.50, 0.14), p(0.50, 0.62));
            line(p(0.30, 0.44), p(0.50, 0.64));
            line(p(0.70, 0.44), p(0.50, 0.64));
            line(p(0.16, 0.72), p(0.16, 0.86));
            line(p(0.16, 0.86), p(0.84, 0.86));
            line(p(0.84, 0.86), p(0.84, 0.72));
        }
        Icon::Scan => {
            circle(p(0.50, 0.50), 0.32);
            circle(p(0.50, 0.50), 0.16);
            for (x, y) in [
                (0.50_f32, 0.06_f32),
                (0.50, 0.94),
                (0.06, 0.50),
                (0.94, 0.50),
            ] {
                let dx = (x - 0.50) * 0.62;
                let dy = (y - 0.50) * 0.62;
                line(p(0.50 + dx, 0.50 + dy), p(x, y));
            }
            painter.circle_filled(p(0.50, 0.50), (0.055 * s).max(1.4), color);
        }
        Icon::Pulse => {
            let points = [
                (0.08_f32, 0.52_f32),
                (0.24, 0.52),
                (0.34, 0.22),
                (0.47, 0.82),
                (0.59, 0.38),
                (0.68, 0.52),
                (0.92, 0.52),
            ];
            for pair in points.windows(2) {
                line(p(pair[0].0, pair[0].1), p(pair[1].0, pair[1].1));
            }
        }
        Icon::Stats => {
            for (x0, y0) in [(0.16_f32, 0.56_f32), (0.42, 0.22), (0.68, 0.40)] {
                painter.rect_filled(
                    Rect::from_two_pos(p(x0, y0), p(x0 + 0.18, 0.86)),
                    egui::CornerRadius::same(2),
                    color,
                );
            }
        }
        Icon::FolderSolid => {
            painter.rect_filled(
                Rect::from_two_pos(p(0.10, 0.34), p(0.90, 0.82)),
                egui::CornerRadius::same(2),
                color,
            );
            painter.rect_filled(
                Rect::from_two_pos(p(0.10, 0.22), p(0.48, 0.44)),
                egui::CornerRadius::same(2),
                color,
            );
        }
        Icon::HelpCircle => {
            circle(p(0.50, 0.50), 0.38);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "?",
                FontId::new((s * 0.66).max(8.0), egui::FontFamily::Proportional),
                color,
            );
        }
        Icon::Edit => {
            // Pencil outline tilted from bottom-left eraser tip to top-right body.
            let pts = [
                (0.18_f32, 0.82_f32),
                (0.25, 0.59),
                (0.68, 0.16),
                (0.84, 0.32),
                (0.41, 0.75),
                (0.18, 0.82),
            ];
            for pair in pts.windows(2) {
                line(p(pair[0].0, pair[0].1), p(pair[1].0, pair[1].1));
            }
            line(p(0.60, 0.24), p(0.76, 0.40));
        }
        Icon::Check => {
            line(p(0.18, 0.54), p(0.42, 0.78));
            line(p(0.42, 0.78), p(0.84, 0.24));
        }
    }
}

/// Draws an icon inside a square box in the current layout, without interaction.
pub fn show(ui: &mut Ui, size: f32, icon: Icon, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint(ui.painter(), rect, icon, color);
}

/// A flat icon button: an icon with an optional hover background.
///
/// Returns the response so the caller can attach a tooltip or a context menu. The
/// button is deliberately bigger than the icon so it stays clickable at 100 per cent
/// scaling without turning into a pill.
pub fn button(ui: &mut Ui, icon: Icon, size: f32, tint: Color32) -> Response {
    let side = (size + 12.0).max(26.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    let palette = ui.visuals();
    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(crate::theme::RADIUS_SMALL),
            palette.widgets.hovered.weak_bg_fill,
        );
    }
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(size));
    let color = if response.enabled() {
        tint
    } else {
        palette
            .widgets
            .noninteractive
            .fg_stroke
            .color
            .gamma_multiply(0.4)
    };
    paint(ui.painter(), icon_rect, icon, color);
    response
}

/// Neutral filled action used for the right-hand folder buttons in the reference
/// layout: a quiet blue-grey surface, soft border, dark muted text and a generous
/// rounded hit area. Unlike [labeled_button] it stays neutral in every state.
pub fn soft_button(ui: &mut Ui, icon: Icon, label: &str, enabled: bool) -> Response {
    let font = FontId::new(13.5, egui::FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER);
    let icon_side = 17.0;
    let padding = egui::vec2(22.0, 9.0);
    let size = Vec2::new(
        galley.size().x + icon_side + 8.0 + padding.x * 2.0,
        (galley.size().y + padding.y * 2.0).max(42.0),
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let palette = crate::theme::Palette::of(if ui.visuals().dark_mode {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let (bg, border, fg) = if !enabled {
        (palette.surface_raised, palette.border, palette.text_weak)
    } else if response.hovered() {
        (palette.hover, palette.accent, palette.accent)
    } else {
        (palette.surface_raised, palette.border, palette.text_weak)
    };
    let radius = egui::CornerRadius::same(crate::theme::RADIUS_SMALL);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + padding.x + icon_side * 0.5, rect.center().y),
        Vec2::splat(icon_side),
    );
    paint(ui.painter(), icon_rect, icon, fg);
    let ink = ink_bounds(&galley);
    ui.painter().galley(
        pos2(
            icon_rect.right() + 8.0 - ink.left(),
            rect.center().y - ink.center().y,
        ),
        galley,
        fg,
    );
    response
}

/// Paints the rounded square mark used for pending-deletion selection.
pub fn paint_check_box(
    painter: &egui::Painter,
    rect: Rect,
    checked: bool,
    palette: &crate::theme::Palette,
    hovered: bool,
) {
    let radius = egui::CornerRadius::same(5);
    let border = if hovered || checked {
        palette.accent
    } else {
        palette.border
    };
    let fill = if checked {
        palette.accent
    } else if hovered {
        palette.hover
    } else {
        palette.canvas
    };
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.5, border),
        egui::StrokeKind::Inside,
    );
    if checked {
        paint(
            painter,
            Rect::from_center_size(rect.center(), Vec2::splat(rect.width() * 0.64)),
            Icon::Check,
            Color32::WHITE,
        );
    }
}

/// A clickable mark box for a list row. The 30x44 click target is centred in the
/// row height; the visible 20px rounded square sits in its middle.
pub fn mark_checkbox(ui: &mut Ui, palette: &crate::theme::Palette, checked: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(30.0, 44.0), Sense::click());
    let box_rect = Rect::from_center_size(rect.center(), Vec2::splat(20.0));
    paint_check_box(ui.painter(), box_rect, checked, palette, response.hovered());
    response
}

/// Bounding box of the glyphs that will actually be painted inside a laid out text.
///
/// A galley's size is its line box: ascent, descent and any leading. Centring on that
/// box puts Latin text a little high and CJK text visibly high, because CJK glyphs
/// occupy the upper half of an em and nothing hangs below the baseline. Centring on the
/// ink instead is what makes a label look centred to the eye.
#[must_use]
pub fn ink_bounds(galley: &egui::Galley) -> Rect {
    let mut ink = Rect::NOTHING;
    for row in &galley.rows {
        if row.visuals.mesh_bounds.is_positive() {
            ink = ink.union(row.visuals.mesh_bounds.translate(row.pos.to_vec2()));
        }
    }
    if ink.is_positive() {
        ink
    } else {
        Rect::from_min_size(Pos2::ZERO, galley.size())
    }
}

/// A button with a leading icon and a label, drawn as one unit.
///
/// Using an icon plus text for the primary actions keeps them legible: an icon
/// alone for "start scan" would need a tooltip to be discoverable, and this is the
/// one action the whole application exists for.
pub fn labeled_button(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    tint: Color32,
    emphasised: bool,
    enabled: bool,
) -> Response {
    // 13.5 rather than 13: the label is rasterised by Microsoft YaHei without hinting,
    // and at 13 px a dense Chinese character (历, 描) loses its thin inner strokes. The
    // half point brings them back without changing any layout metric that matters.
    // Small labels stay in the regular proportional face: the bold CJK face at
    // button sizes rasterizes with visible jagged stems in egui's grayscale atlas.
    let font = FontId::new(13.5, egui::FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER);
    let icon_side = 17.0;
    let (padding, min_height) = if emphasised {
        (egui::vec2(24.0, 10.0), 40.0)
    } else {
        (egui::vec2(14.0, 9.0), 38.0)
    };
    let size = Vec2::new(
        galley.size().x + icon_side + 8.0 + padding.x * 2.0,
        (galley.size().y + padding.y * 2.0).max(min_height),
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let visuals = ui.visuals();
    let palette = crate::theme::Palette::of(if visuals.dark_mode {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    // A soft filled primary or a quiet outlined secondary: the reference uses rounded
    // ten-pixel controls with generous horizontal padding. Disabled actions sit on the
    // neutral raised surface with muted text instead of looking like active buttons.
    let (bg, border, fg) = if !enabled {
        (palette.surface_raised, palette.border, palette.text_weak)
    } else if emphasised {
        let base = tint;
        let hovered = if response.hovered() {
            base.gamma_multiply(1.12)
        } else {
            base
        };
        (hovered, hovered, Color32::WHITE)
    } else if response.hovered() {
        (palette.hover, palette.accent, palette.accent)
    } else {
        (palette.surface_raised, palette.border, palette.text)
    };
    let radius = egui::CornerRadius::same(crate::theme::RADIUS_SMALL);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + padding.x + icon_side * 0.5, rect.center().y),
        Vec2::splat(icon_side),
    );
    paint(ui.painter(), icon_rect, icon, fg);
    // The label is placed from its ink, not from its line box, so a CJK label sits on
    // the same optical line as the icon next to it instead of riding above it.
    let ink = ink_bounds(&galley);
    ui.painter().galley(
        pos2(
            icon_rect.right() + 8.0 - ink.left(),
            rect.center().y - ink.center().y,
        ),
        galley,
        fg,
    );
    response
}

/// A checkbox-style toggle drawn as the same rounded secondary button used by
/// "添加目录" and the other task actions. A real square check indicator sits where
/// those buttons put their icon; when checked the button takes the soft accent
/// fill/border/text so on/off state is obvious without the default tiny egui box.
pub fn toggle_button(ui: &mut Ui, checked: bool, label: &str, enabled: bool) -> Response {
    let font = FontId::new(13.5, egui::FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER);
    let icon_side = 17.0;
    let padding = egui::vec2(14.0, 9.0);
    let size = Vec2::new(
        galley.size().x + icon_side + 8.0 + padding.x * 2.0,
        (galley.size().y + padding.y * 2.0).max(38.0),
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let palette = crate::theme::Palette::of(if ui.visuals().dark_mode {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let (bg, border, fg, box_fill, box_stroke, mark) = if !enabled {
        (
            palette.surface_raised,
            palette.border,
            palette.text_weak,
            palette.surface_raised,
            palette.border,
            palette.text_weak,
        )
    } else if checked {
        (
            palette.selected,
            palette.accent,
            palette.accent,
            palette.accent,
            palette.accent,
            Color32::WHITE,
        )
    } else if response.hovered() {
        (
            palette.hover,
            palette.accent,
            palette.accent,
            palette.canvas,
            palette.accent,
            palette.accent,
        )
    } else {
        (
            palette.surface_raised,
            palette.border,
            palette.text,
            palette.canvas,
            palette.text_weak,
            palette.text_weak,
        )
    };
    let radius = egui::CornerRadius::same(crate::theme::RADIUS_SMALL);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let box_rect = Rect::from_center_size(
        pos2(rect.left() + padding.x + icon_side * 0.5, rect.center().y),
        Vec2::splat(icon_side),
    );
    ui.painter()
        .rect_filled(box_rect, egui::CornerRadius::same(4), box_fill);
    ui.painter().rect_stroke(
        box_rect,
        egui::CornerRadius::same(4),
        Stroke::new(1.3, box_stroke),
        egui::StrokeKind::Inside,
    );
    if checked {
        paint(
            ui.painter(),
            Rect::from_center_size(box_rect.center(), Vec2::splat(12.0)),
            Icon::Check,
            mark,
        );
    }
    let ink = ink_bounds(&galley);
    ui.painter().galley(
        pos2(
            box_rect.right() + 8.0 - ink.left(),
            rect.center().y - ink.center().y,
        ),
        galley,
        fg,
    );
    response
}

/// Destructive action drawn in danger red but with exactly the same geometry as
/// an ordinary secondary labeled button (38px high, 14x9 padding, 13.5px label,
/// 17px icon, 8px icon/label gap, same radius). It looks dangerous without being
/// physically larger than its neighbours.
pub fn danger_button(ui: &mut Ui, icon: Icon, label: &str, enabled: bool) -> Response {
    let font = FontId::new(13.5, egui::FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER);
    let icon_side = 17.0;
    let padding = egui::vec2(14.0, 9.0);
    let size = Vec2::new(
        galley.size().x + icon_side + 8.0 + padding.x * 2.0,
        (galley.size().y + padding.y * 2.0).max(38.0),
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let palette = crate::theme::Palette::of(if ui.visuals().dark_mode {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let (bg, border, fg) = if !enabled {
        (palette.surface_raised, palette.border, palette.text_weak)
    } else if response.hovered() {
        (
            crate::theme::DANGER.gamma_multiply(0.88),
            crate::theme::DANGER,
            Color32::WHITE,
        )
    } else {
        (crate::theme::DANGER, crate::theme::DANGER, Color32::WHITE)
    };
    let radius = egui::CornerRadius::same(crate::theme::RADIUS_SMALL);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + padding.x + icon_side * 0.5, rect.center().y),
        Vec2::splat(icon_side),
    );
    paint(ui.painter(), icon_rect, icon, fg);
    let ink = ink_bounds(&galley);
    ui.painter().galley(
        pos2(
            icon_rect.right() + 8.0 - ink.left(),
            rect.center().y - ink.center().y,
        ),
        galley,
        fg,
    );
    response
}

/// Pagination footer used under long lists.
pub fn caption(ui: &mut Ui, text: &str, color: Color32) {
    ui.label(
        egui::RichText::new(text)
            .text_style(TextStyleName::Caption.font())
            .color(color),
    );
}

/// Names of the extra text styles declared in the theme.
pub enum TextStyleName {
    /// Small caption text.
    Caption,
    /// Section heading inside a page.
    SectionTitle,
    /// Page heading.
    PageTitle,
}

impl TextStyleName {
    /// The egui text style this name resolves to.
    #[must_use]
    pub fn font(self) -> egui::TextStyle {
        match self {
            Self::Caption => egui::TextStyle::Name("Caption".into()),
            Self::SectionTitle => egui::TextStyle::Name("SectionTitle".into()),
            Self::PageTitle => egui::TextStyle::Name("PageTitle".into()),
        }
    }
}

/// Centres a glyph inside a rectangle, used for the small badges.
pub fn glyph(painter: &Painter, rect: Rect, text: &str, size: f32, color: Color32) {
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::new(size, egui::FontFamily::Proportional),
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_listed_once() {
        // A duplicate variant would make the palette ambiguous in the UI, and the
        // compiler cannot catch it because the enum values are distinct paths.
        let all = [
            Icon::FolderPlus,
            Icon::Play,
            Icon::Pause,
            Icon::Stop,
            Icon::Search,
            Icon::Filter,
            Icon::Settings,
            Icon::Layers,
            Icon::Copy,
            Icon::Scissors,
            Icon::History,
            Icon::List,
            Icon::Grid,
            Icon::ChevronDown,
            Icon::ChevronRight,
            Icon::Trash,
            Icon::Export,
            Icon::Folder,
            Icon::Close,
            Icon::Info,
            Icon::Refresh,
            Icon::Alert,
            Icon::Download,
        ];
        let unique: std::collections::HashSet<Icon> = all.iter().copied().collect();
        assert_eq!(unique.len(), all.len());
    }

    #[test]
    fn text_style_names_resolve() {
        assert_eq!(
            TextStyleName::Caption.font(),
            egui::TextStyle::Name("Caption".into())
        );
        assert_eq!(
            TextStyleName::PageTitle.font(),
            egui::TextStyle::Name("PageTitle".into())
        );
    }
}
