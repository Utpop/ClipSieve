//! Design tokens and the global egui style.
//!
//! Every colour, radius and metric the interface uses is declared here once. The
//! window chrome, the tables and the hand painted timeline all read the same
//! constants, which is what keeps a light and a dark session looking like the same
//! product rather than two themes that were tuned separately.

use egui::{Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Theme, Visuals};

/// Fluent blue, the single accent of the application.
pub const ACCENT: Color32 = Color32::from_rgb(0x17, 0x6F, 0xE8);
/// Accent used for hover and selection in the dark theme, where the light one is
/// too dark against the surface.
pub const ACCENT_DARK: Color32 = Color32::from_rgb(0x6B, 0xB8, 0xFF);
/// Name of the bundled-weight family used for titles, buttons and navigation labels.
#[must_use]
pub fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Font id in the bold weight family, falling back to the regular proportional family
/// only if a test context has not installed any fonts at all.
#[must_use]
pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, bold_family())
}

/// Soft blue tint used behind header glyphs and empty-state icons in the light theme.
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0xE4, 0xEF, 0xFF);
/// Red used for destructive actions and for the "failed" state.
pub const DANGER: Color32 = Color32::from_rgb(0xC4, 0x2B, 0x1C);
/// Amber used for warnings and for paused runs.
pub const WARN: Color32 = Color32::from_rgb(0x9D, 0x5D, 0x00);
/// Green used for a completed run.
pub const SUCCESS: Color32 = Color32::from_rgb(0x0E, 0x80, 0x54);

/// Role colours of the three roles a file can have inside a group.
pub const ROLE_SOURCE: Color32 = Color32::from_rgb(0x0F, 0x6C, 0xBD);
/// Colour of a full length copy.
pub const ROLE_COPY: Color32 = Color32::from_rgb(0x77, 0x6E, 0x00);
/// Colour of a short excerpt.
pub const ROLE_CLIP: Color32 = Color32::from_rgb(0x87, 0x4E, 0x00);

/// Height of the top toolbar.
pub const TOOLBAR_HEIGHT: f32 = 48.0;
/// Height of the bottom status bar.
pub const STATUS_HEIGHT: f32 = 26.0;
/// Default width of the navigation rail.
///
/// Sized for the longest page label plus its count, not for the folder list at the
/// bottom: the rail is chrome, and every pixel it takes is a pixel the library cannot
/// use.
pub const NAV_WIDTH: f32 = 232.0;
/// Default width of the detail panel.
pub const DETAIL_WIDTH: f32 = 300.0;
/// Height of one row of the file list.
pub const ROW_HEIGHT: f32 = 44.0;
/// Inset of the selection highlight inside a list row.
///
/// A highlight that starts at the very edge of the scroll area looks like a divider
/// rather than a selected row, and it bleeds into the card border next to it.
pub const ROW_INSET: f32 = 4.0;
/// Room kept between the trailing row of a list row and the text block.
pub const ROW_GAP: f32 = 8.0;
/// Padding between a row's highlight and its contents.
///
/// Text and metadata flush against the highlight edge read as clipped; the padding is
/// what makes the band look like it surrounds the row rather than cut it.
pub const ROW_CONTENT_PAD: f32 = 8.0;
/// Narrowest the detail panel may become.
pub const DETAIL_MIN_WIDTH: f32 = 240.0;
/// Widest the detail panel may become.
pub const DETAIL_MAX_WIDTH: f32 = 520.0;
/// Height of one group header row.
pub const GROUP_HEADER_HEIGHT: f32 = 34.0;
/// Radius of panels and cards.
pub const RADIUS: u8 = 14;
/// Radius of buttons and inputs, slightly tighter than a card.
pub const RADIUS_SMALL: u8 = 10;
/// Padding inside a card.
pub const CARD_PADDING: f32 = 16.0;
/// Horizontal padding of every pane: toolbar, status bar, detail panel and central area.
///
/// One constant for all of them, because two panes with 10 and 12 px respectably make
/// the page's content edge and the detail panel's content edge visibly disagree.
pub const PANE_PAD_X: i8 = 18;

/// Palette of one theme.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// True for the dark variant.
    pub dark: bool,
    /// Window and panel background.
    pub surface: Color32,
    /// Slightly raised surface: cards, headers, the navigation rail.
    pub surface_raised: Color32,
    /// Background of the central content area. Cards and popup surfaces are white
    /// in the light theme, so the page itself sits on a soft blue-grey backdrop.
    pub canvas: Color32,
    /// Window backdrop behind the floating navigation card and the content cards.
    pub backdrop: Color32,
    /// Low contrast divider lines.
    pub border: Color32,
    /// Primary text.
    pub text: Color32,
    /// Secondary text: metadata, hints.
    pub text_weak: Color32,
    /// Accent for the active navigation entry and the selection.
    pub accent: Color32,
    /// Row background on hover.
    pub hover: Color32,
    /// Row background when selected.
    pub selected: Color32,
}

impl Palette {
    /// Light palette, the default.
    #[must_use]
    pub const fn light() -> Self {
        Self {
            dark: false,
            surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            surface_raised: Color32::from_rgb(0xF2, 0xF5, 0xFA),
            canvas: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            backdrop: Color32::from_rgb(0xF2, 0xF6, 0xFC),
            border: Color32::from_rgb(0xDC, 0xE6, 0xF2),
            text: Color32::from_rgb(0x17, 0x20, 0x33),
            text_weak: Color32::from_rgb(0x68, 0x77, 0x8E),
            accent: ACCENT,
            hover: Color32::from_rgb(0xED, 0xF4, 0xFF),
            selected: Color32::from_rgb(0xDB, 0xE9, 0xFF),
        }
    }

    /// Dark palette.
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            dark: true,
            surface: Color32::from_rgb(0x17, 0x1E, 0x2B),
            surface_raised: Color32::from_rgb(0x21, 0x2B, 0x3B),
            canvas: Color32::from_rgb(0x1B, 0x24, 0x33),
            backdrop: Color32::from_rgb(0x10, 0x15, 0x1F),
            border: Color32::from_rgb(0x2E, 0x3B, 0x4F),
            text: Color32::from_rgb(0xF1, 0xF5, 0xFB),
            text_weak: Color32::from_rgb(0x9D, 0xAC, 0xC2),
            accent: ACCENT_DARK,
            hover: Color32::from_rgb(0x24, 0x32, 0x47),
            selected: Color32::from_rgb(0x23, 0x3C, 0x60),
        }
    }

    /// Returns the palette matching an egui theme.
    #[must_use]
    pub const fn of(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self::dark(),
            Theme::Light => Self::light(),
        }
    }
}

/// Which theme the interface should use.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum ThemeChoice {
    /// Follow the Windows setting.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

impl ThemeChoice {
    /// All values, in the order the settings page shows them.
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// Label shown in the interface.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }

    /// Converts to the egui preference.
    #[must_use]
    pub fn preference(self) -> egui::ThemePreference {
        match self {
            Self::System => egui::ThemePreference::System,
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
        }
    }
}

/// Installs the fonts, falling back to the bundled default when a system font is
/// missing.
///
/// Segoe UI carries Latin and Cyrillic; Microsoft YaHei carries the CJK block. Both
/// are read from the Windows font directory at start up rather than embedded, so the
/// binary stays small and the interface matches the rest of the operating system.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut installed: Vec<String> = Vec::new();
    for (name, path) in [
        ("segoe-ui", r"C:\Windows\Fonts\segoeui.ttf"),
        ("segoe-ui-semibold", r"C:\Windows\Fonts\seguisb.ttf"),
        ("yahei", r"C:\Windows\Fonts\msyh.ttc"),
        ("yahei-bold", r"C:\Windows\Fonts\msyhbd.ttc"),
    ] {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        fonts.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        installed.push(name.to_owned());
    }
    if installed.is_empty() {
        // No system font could be read: the bundled font still renders Latin text,
        // and CJK falls through to whatever egui finds, which is better than a
        // blank window.
        ctx.set_fonts(fonts);
        return;
    }
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let list = fonts.families.entry(family).or_default();
        for name in installed.iter().rev() {
            list.insert(0, name.clone());
        }
    }
    // A dedicated bold family for page titles, section headings, primary buttons and
    // numeric metrics. Regular body text stays in the normal family for readability.
    let mut bold_names: Vec<String> = Vec::new();
    for name in ["segoe-ui-semibold", "yahei-bold", "segoe-ui", "yahei"] {
        if installed
            .iter()
            .any(|installed_name| installed_name == name)
        {
            bold_names.push(name.to_owned());
        }
    }
    if !bold_names.is_empty() {
        fonts.families.insert(bold_family(), bold_names);
    }
    ctx.set_fonts(fonts);
}

/// Applies the type scale and the widget metrics for one theme.
///
/// The sizes are deliberately compact: this is a file manager, not a landing page,
/// and a row that is four pixels too tall costs a whole extra file per screen.
pub fn install_style(ctx: &egui::Context) {
    // Test and headless contexts install the style without reading Windows fonts.
    // Bind the bold family to the bundled default fonts so layouts using it still
    // resolve; the real application replaces these with Segoe UI Semibold and
    // Microsoft YaHei Bold right after installing the style.
    {
        let mut fonts = egui::FontDefinitions::default();
        if let Some(default_bold) = fonts.families.get(&FontFamily::Proportional).cloned() {
            fonts.families.insert(bold_family(), default_bold);
        }
        ctx.set_fonts(fonts);
    }
    for theme in [Theme::Light, Theme::Dark] {
        let palette = Palette::of(theme);
        ctx.style_mut_of(theme, |style| {
            style.text_styles = type_scale();
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(14.0, 6.0);
            style.spacing.menu_margin = egui::Margin::same(6);
            style.spacing.window_margin = egui::Margin::same(8);
            style.spacing.indent = 16.0;
            style.spacing.interact_size = egui::vec2(44.0, 30.0);
            style.spacing.icon_width = 14.0;
            style.spacing.icon_width_inner = 8.0;
            style.spacing.icon_spacing = 6.0;
            style.spacing.slider_width = 140.0;
            style.spacing.combo_width = 120.0;
            style.spacing.scroll.bar_width = 10.0;
            // Text is not selectable anywhere in this window. With the default the drag
            // that starts on a file name selects the label instead of the row, so the
            // most natural place to click a video did nothing but highlight its text.
            // Nothing in this interface is meant to be copied out: the paths are opened
            // from the context menu and the report is exported to a file.
            style.interaction.selectable_labels = false;
            style.visuals = visuals_of(&palette);
        });
    }
}

/// Soft elevation shared by cards, the navigation panel and popups.
#[must_use]
pub fn card_shadow(palette: &Palette) -> egui::epaint::Shadow {
    if palette.dark {
        egui::epaint::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha(72),
        }
    } else {
        egui::epaint::Shadow {
            offset: [0, 4],
            blur: 16,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0x35, 0x57, 0x8A, 24),
        }
    }
}

/// The type scale, from a caption to a page title.
#[must_use]
pub fn type_scale() -> std::collections::BTreeMap<TextStyle, FontId> {
    let mut styles = std::collections::BTreeMap::new();
    styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    styles.insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
    styles.insert(
        TextStyle::Button,
        FontId::new(13.5, FontFamily::Proportional),
    );
    styles.insert(
        TextStyle::Heading,
        FontId::new(19.0, FontFamily::Proportional),
    );
    styles.insert(
        TextStyle::Monospace,
        FontId::new(12.5, FontFamily::Monospace),
    );
    styles.insert(
        TextStyle::Name("PageTitle".into()),
        FontId::new(28.0, FontFamily::Proportional),
    );
    styles.insert(
        TextStyle::Name("SectionTitle".into()),
        FontId::new(15.5, FontFamily::Proportional),
    );
    styles.insert(
        TextStyle::Name("Caption".into()),
        FontId::new(12.0, FontFamily::Proportional),
    );
    styles
}

/// Builds the widget visuals for a palette.
#[must_use]
pub fn visuals_of(palette: &Palette) -> Visuals {
    let mut visuals = if palette.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.override_text_color = Some(palette.text);
    visuals.panel_fill = palette.surface;
    visuals.window_fill = palette.surface_raised;
    visuals.extreme_bg_color = palette.canvas;
    visuals.faint_bg_color = palette.surface_raised;
    visuals.window_stroke = Stroke::new(1.0, palette.border);
    visuals.window_corner_radius = CornerRadius::same(RADIUS);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS);
    visuals.window_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 12,
        spread: 0,
        color: Color32::from_black_alpha(if palette.dark { 90 } else { 28 }),
    };
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 2],
        blur: 8,
        spread: 0,
        color: Color32::from_black_alpha(if palette.dark { 90 } else { 24 }),
    };
    visuals.selection.bg_fill = palette.selected;
    visuals.selection.stroke = Stroke::new(1.0, palette.accent);
    visuals.hyperlink_color = palette.accent;
    visuals.error_fg_color = DANGER;
    visuals.warn_fg_color = WARN;

    let radius = CornerRadius::same(RADIUS_SMALL);
    visuals.widgets.noninteractive.bg_fill = palette.surface;
    visuals.widgets.noninteractive.weak_bg_fill = palette.surface_raised;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text);
    visuals.widgets.noninteractive.corner_radius = radius;

    visuals.widgets.inactive.bg_fill = palette.surface_raised;
    visuals.widgets.inactive.weak_bg_fill = palette.surface_raised;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, palette.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, palette.text);
    visuals.widgets.inactive.corner_radius = radius;

    visuals.widgets.hovered.bg_fill = palette.hover;
    visuals.widgets.hovered.weak_bg_fill = palette.hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, palette.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, palette.text);
    visuals.widgets.hovered.corner_radius = radius;

    visuals.widgets.active.bg_fill = palette.selected;
    visuals.widgets.active.weak_bg_fill = palette.selected;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, palette.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, palette.text);
    visuals.widgets.active.corner_radius = radius;

    visuals.widgets.open.bg_fill = palette.surface_raised;
    visuals.widgets.open.weak_bg_fill = palette.surface_raised;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, palette.border);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, palette.text);
    visuals.widgets.open.corner_radius = radius;

    visuals.table = egui::style::TableStyle {
        stripe_fill: Some(palette.surface_raised),
        ..visuals.table
    };
    visuals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_differ_in_every_surface() {
        let light = Palette::light();
        let dark = Palette::dark();
        assert_ne!(light.surface, dark.surface);
        assert_ne!(light.canvas, dark.canvas);
        assert_ne!(light.text, dark.text);
        assert!(light.selected != light.canvas, "selection must be visible");
        assert!(dark.selected != dark.canvas, "selection must be visible");
        assert_ne!(
            light.backdrop, light.canvas,
            "cards must stand out from the page backdrop"
        );
        assert_ne!(
            dark.backdrop, dark.canvas,
            "dark cards must stand out from the backdrop"
        );
        assert!(
            card_shadow(&light).color.a() > 0,
            "cards need a soft elevation"
        );
        assert!(
            card_shadow(&dark).color.a() > 0,
            "dark cards need a soft elevation"
        );
    }

    #[test]
    fn theme_choices_map_to_the_egui_preference() {
        assert_eq!(
            ThemeChoice::Light.preference(),
            egui::ThemePreference::Light
        );
        assert_eq!(ThemeChoice::Dark.preference(), egui::ThemePreference::Dark);
        assert_eq!(
            ThemeChoice::System.preference(),
            egui::ThemePreference::System
        );
        assert_eq!(ThemeChoice::default(), ThemeChoice::System);
    }

    #[test]
    fn type_scale_is_ordered() {
        let styles = type_scale();
        let body = styles[&TextStyle::Body].size;
        assert!(styles[&TextStyle::Small].size < body);
        assert!(styles[&TextStyle::Heading].size > body);
        assert!(
            styles[&TextStyle::Name("PageTitle".into())].size > styles[&TextStyle::Heading].size
        );
    }

    #[test]
    fn visuals_track_the_palette() {
        let palette = Palette::light();
        let visuals = visuals_of(&palette);
        assert_eq!(visuals.panel_fill, palette.surface);
        assert_eq!(visuals.selection.bg_fill, palette.selected);
        assert!(!visuals.dark_mode);
        assert!(visuals_of(&Palette::dark()).dark_mode);
    }
}
