//! Colours, and the look of the standard widgets.

use std::cell::Cell;

use egui::style::WidgetVisuals;
use egui::{Color32, CornerRadius, Stroke, Style, Theme, Visuals};
use serde_derive::{Deserialize, Serialize};

/// A set of colours that the user can choose in the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) enum ColorScheme {
    #[default]
    WaveformDark,
    MidnightBlue,
    Light,
}

impl ColorScheme {
    pub const ALL: [Self; 3] = [Self::WaveformDark, Self::MidnightBlue, Self::Light];

    pub fn label(self) -> &'static str {
        match self {
            Self::WaveformDark => "Waveform Dark",
            Self::MidnightBlue => "Midnight Blue",
            Self::Light => "Light",
        }
    }

    fn palette(self) -> &'static Palette {
        match self {
            Self::WaveformDark => &WAVEFORM_DARK,
            Self::MidnightBlue => &MIDNIGHT_BLUE,
            Self::Light => &LIGHT,
        }
    }
}

/// Every colour that is used, apart from those of the tracks.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Palette {
    is_dark: bool,
    /// The menu bar and the side panels.
    pub shell: Color32,
    /// The ruler.
    pub background: Color32,
    /// Behind tracks and next to them.
    pub timeline: Color32,
    /// Bars, pages and windows.
    pub panel: Color32,
    /// The names of tracks and their controls.
    pub header: Color32,
    pub lane: Color32,
    /// The same two for the rows that are not tracks: markers, tempo and master.
    pub global_header: Color32,
    pub global_lane: Color32,
    pub button: Color32,
    pub raised: Color32,
    /// Displays, faders and text fields.
    pub display: Color32,
    pub grid_bar: Color32,
    pub grid_beat: Color32,
    /// Lines that divide lists and pages.
    pub separator: Color32,
    pub text: Color32,
    pub weak_text: Color32,
    /// For what the pointer is on.
    pub strong_text: Color32,
    /// The headings on pages.
    pub heading: Color32,
    pub playhead: Color32,
    /// Outlines and switches that are on.
    pub accent: Color32,
    accent_dark: Color32,
    /// The accent colour as a veil over something else.
    pub accent_tint: Color32,
    /// Fills what is active in menus, tabs and lists. Text on it is white.
    pub highlight: Color32,
    /// Over a selected stretch of time or area.
    pub selection_tint: Color32,
    pub green: Color32,
    /// Fills a box that is ticked.
    pub check: Color32,
    pub fader_fill: Color32,
    pub fader_line: Color32,
    pub red: Color32,
    pub error_fill: Color32,
    pub error_text: Color32,
    /// The keys of a piano.
    pub white_key: Color32,
    pub black_key: Color32,
}

const fn rgb(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

const fn veil(rgb: u32, alpha: u8) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgba_unmultiplied_const(r, g, b, alpha)
}

static WAVEFORM_DARK: Palette = Palette {
    is_dark: true,
    shell: rgb(0x070508),
    background: rgb(0x120f14),
    timeline: rgb(0x0c0a0e),
    panel: rgb(0x1c191f),
    header: rgb(0x2b2a2f),
    lane: rgb(0x212025),
    global_header: rgb(0x444346),
    global_lane: rgb(0x2f2f31),
    button: rgb(0x38353f),
    raised: rgb(0x46434d),
    display: rgb(0x070508),
    grid_bar: rgb(0x3e3c43),
    grid_beat: rgb(0x2b2a31),
    separator: rgb(0x5c5860),
    text: rgb(0xd6d3dc),
    weak_text: rgb(0x8c8896),
    strong_text: rgb(0xffffff),
    heading: rgb(0xdca6e6),
    playhead: rgb(0xf4f2f8),
    accent: rgb(0xa855f7),
    accent_dark: rgb(0x7a3fb5),
    accent_tint: veil(0xa855f7, 0x50),
    highlight: rgb(0x835884),
    selection_tint: veil(0xffffff, 0x12),
    green: rgb(0x2fbf5f),
    check: rgb(0x76d760),
    fader_fill: rgb(0x27461f),
    fader_line: rgb(0xc4f0a8),
    red: rgb(0xdc4c54),
    error_fill: rgb(0x4a1c22),
    error_text: rgb(0xffb4b8),
    white_key: rgb(0xcfccd6),
    black_key: rgb(0x1a181d),
};

static MIDNIGHT_BLUE: Palette = Palette {
    is_dark: true,
    shell: rgb(0x050912),
    background: rgb(0x0c1424),
    timeline: rgb(0x080e1a),
    panel: rgb(0x121c30),
    header: rgb(0x1d2a45),
    lane: rgb(0x152038),
    global_header: rgb(0x2f4062),
    global_lane: rgb(0x1f2d4a),
    button: rgb(0x263655),
    raised: rgb(0x374b74),
    display: rgb(0x04070d),
    grid_bar: rgb(0x31446b),
    grid_beat: rgb(0x1f2d4b),
    separator: rgb(0x3d5078),
    text: rgb(0xd2dcf0),
    weak_text: rgb(0x8596ba),
    strong_text: rgb(0xffffff),
    heading: rgb(0x9cc2ff),
    playhead: rgb(0xf2f6ff),
    accent: rgb(0x4d8dff),
    accent_dark: rgb(0x2f62c4),
    accent_tint: veil(0x4d8dff, 0x50),
    highlight: rgb(0x3a5fa8),
    selection_tint: veil(0xffffff, 0x12),
    green: rgb(0x2fbf5f),
    check: rgb(0x5fc6f0),
    fader_fill: rgb(0x1a3f5c),
    fader_line: rgb(0xa8dcf5),
    red: rgb(0xdc4c54),
    error_fill: rgb(0x4a1c22),
    error_text: rgb(0xffb4b8),
    white_key: rgb(0xc6d0e4),
    black_key: rgb(0x111a2c),
};

static LIGHT: Palette = Palette {
    is_dark: false,
    shell: rgb(0xe9e6ed),
    background: rgb(0xf4f2f6),
    timeline: rgb(0xdedbe3),
    panel: rgb(0xe1dde6),
    header: rgb(0xd2cdd9),
    lane: rgb(0xf6f5f8),
    global_header: rgb(0xbdb7c7),
    global_lane: rgb(0xe3e0e8),
    button: rgb(0xcbc5d4),
    raised: rgb(0xb7b0c3),
    display: rgb(0xfcfbfd),
    grid_bar: rgb(0xbab4c4),
    grid_beat: rgb(0xdcd8e2),
    separator: rgb(0xaaa3b6),
    text: rgb(0x1e1a24),
    weak_text: rgb(0x696374),
    strong_text: rgb(0x000000),
    heading: rgb(0x7a3d86),
    playhead: rgb(0x17131c),
    accent: rgb(0x8a3fe0),
    accent_dark: rgb(0x7a3fb5),
    accent_tint: veil(0x8a3fe0, 0x40),
    highlight: rgb(0x835884),
    selection_tint: veil(0x2a1a3a, 0x18),
    green: rgb(0x1f9d4b),
    check: rgb(0x55b83f),
    fader_fill: rgb(0xbfe0ae),
    fader_line: rgb(0x3f7d28),
    red: rgb(0xc5333c),
    error_fill: rgb(0xf3cdd0),
    error_text: rgb(0x7c1018),
    white_key: rgb(0xfcfbfd),
    black_key: rgb(0x3a3541),
};

thread_local! {
    /// The whole UI runs on one thread and has the same colours everywhere.
    static CURRENT: Cell<ColorScheme> = const { Cell::new(ColorScheme::WaveformDark) };
}

/// The colours of the current scheme.
pub(crate) fn colors() -> &'static Palette {
    CURRENT.get().palette()
}

/// The colours of tracks, which repeat after the last one.
const TRACK_COLORS: [Color32; 8] = [
    rgb(0x2dd4bf),
    rgb(0x2aa9e0),
    rgb(0x8b6cf0),
    rgb(0xf080c0),
    rgb(0xf2e050),
    rgb(0xf2a03c),
    rgb(0x48c75a),
    rgb(0x38d6e8),
];

/// The colour for the track that is the `index`th one to get a colour.
pub(crate) fn track_color(index: usize) -> Color32 {
    TRACK_COLORS[index % TRACK_COLORS.len()]
}

/// Changes to a scheme, and applies it to all widgets.
pub(crate) fn apply(ctx: &egui::Context, scheme: ColorScheme) {
    CURRENT.set(scheme);
    let colors = scheme.palette();
    let mut visuals = if colors.is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.panel_fill = colors.panel;
    visuals.window_fill = colors.panel;
    visuals.window_stroke = Stroke::new(1.0, colors.raised);
    visuals.extreme_bg_color = colors.display;
    visuals.selection.bg_fill = colors.accent_dark;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.hyperlink_color = colors.accent;
    visuals.slider_trailing_fill = true;
    let look = |widget: &mut WidgetVisuals, fill: Color32, text: Color32| {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.fg_stroke = Stroke::new(1.0, text);
        widget.corner_radius = CornerRadius::same(4);
    };
    let widgets = &mut visuals.widgets;
    look(&mut widgets.noninteractive, colors.panel, colors.text);
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, colors.separator);
    look(&mut widgets.inactive, colors.button, colors.text);
    look(&mut widgets.hovered, colors.raised, colors.strong_text);
    look(&mut widgets.active, colors.accent_dark, Color32::WHITE);
    look(&mut widgets.open, colors.raised, colors.strong_text);
    widgets.hovered.bg_stroke = Stroke::new(1.0, colors.accent);

    // Whatever the system prefers, both of egui's own themes look like this.
    let theme = if colors.is_dark {
        Theme::Dark
    } else {
        Theme::Light
    };
    ctx.set_visuals_of(theme, visuals);
    ctx.set_theme(theme);
}

/// The look of menus: entries without a frame, which are filled when the pointer is on them.
pub(crate) fn menu_style(style: &mut Style) {
    egui::containers::menu::menu_style(style);
    let widgets = &mut style.visuals.widgets;
    for widget in [&mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
        widget.bg_fill = colors().highlight;
        widget.weak_bg_fill = colors().highlight;
        widget.bg_stroke = Stroke::NONE;
        widget.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        widget.corner_radius = CornerRadius::same(2);
        widget.expansion = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_colors_repeat() {
        assert_eq!(track_color(0), TRACK_COLORS[0]);
        assert_eq!(track_color(7), TRACK_COLORS[7]);
        assert_eq!(track_color(8), TRACK_COLORS[0]);
    }

    #[test]
    fn schemes_change_the_colors_of_everything() {
        let ctx = egui::Context::default();
        for scheme in ColorScheme::ALL {
            apply(&ctx, scheme);
            assert_eq!(colors(), scheme.palette());
            let style = ctx.global_style();
            assert_eq!(style.visuals.panel_fill, scheme.palette().panel);
            assert_eq!(style.visuals.dark_mode, scheme != ColorScheme::Light);
        }
    }

    /// A rough measure of brightness, from 0 to 255.
    fn brightness(color: Color32) -> i32 {
        let [r, g, b, _] = color.to_array().map(i32::from);
        (3 * r + 6 * g + b) / 10
    }

    #[test]
    fn text_can_be_read_in_every_scheme() {
        for scheme in ColorScheme::ALL {
            let colors = scheme.palette();
            for (text, behind) in [
                (colors.text, colors.shell),
                (colors.text, colors.panel),
                (colors.text, colors.header),
                (colors.text, colors.global_header),
                (colors.text, colors.button),
                (colors.weak_text, colors.shell),
                (colors.strong_text, colors.raised),
                (colors.heading, colors.panel),
                (colors.playhead, colors.display),
                (colors.error_text, colors.error_fill),
                (Color32::WHITE, colors.highlight),
                (Color32::WHITE, colors.accent_dark),
            ] {
                let contrast = (brightness(text) - brightness(behind)).abs();
                assert!(contrast >= 80, "{}: {text:?} on {behind:?}", scheme.label());
            }
        }
    }
}
