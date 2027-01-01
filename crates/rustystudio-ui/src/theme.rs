//! Colours, and the look of the standard widgets.
//!
//! The user chooses a [`Scheme`], which is a handful of values. All colours are [derived](derive) from it and are
//! in the [`Palette`], which [`colors`] returns. Nothing else in the program has a colour of its own, and the
//! [standard widgets](apply) get theirs from there as well.

mod derive;
pub(crate) mod scheme;

use std::cell::Cell;

use egui::style::WidgetVisuals;
use egui::{Color32, CornerRadius, Stroke, Style, Theme, Visuals};

pub(crate) use derive::Hsv;
use derive::{WEAK_TEXT_CONTRAST, contrast, derive};
pub(crate) use scheme::{ColorScheme, SCHEME_EXTENSION, SWATCHES, Scheme};

/// Every colour that is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// Fills what is active in menus, tabs and lists. White text can be read on it.
    pub highlight: Color32,
    /// Over a selected stretch of time or area.
    pub selection_tint: Color32,
    pub green: Color32,
    /// Fills a box that is ticked.
    pub check: Color32,
    pub fader_fill: Color32,
    pub fader_line: Color32,
    pub red: Color32,
    pub warning: Color32,
    pub error_fill: Color32,
    pub error_text: Color32,
    /// The keys of a piano.
    pub white_key: Color32,
    pub black_key: Color32,
    /// For tracks, see [`track_color`].
    pub swatches: [Color32; SWATCHES],
}

thread_local! {
    /// The whole UI runs on one thread and has the same colours everywhere.
    static CURRENT: Cell<Palette> = Cell::new(derive(&Scheme::default()));
}

/// The colours of the current scheme.
pub(crate) fn colors() -> Palette {
    CURRENT.get()
}

/// The colour for the track that is the `index`th one to get a colour. Each is far away from the one before on
/// the colour wheel. After all of them, they repeat.
pub(crate) fn track_color(index: usize) -> Color32 {
    colors().swatches[track_swatch(index)]
}

fn track_swatch(index: usize) -> usize {
    (8 + 3 * index) % SWATCHES
}

/// The colour for text and icons on a filled area: white, as long as that can be read, and black otherwise.
pub(crate) fn text_on(fill: Color32) -> Color32 {
    if contrast(Color32::WHITE, fill) >= WEAK_TEXT_CONTRAST {
        Color32::WHITE
    } else {
        Color32::BLACK
    }
}

/// A colour for text, unless it cannot be read on this area.
pub(crate) fn readable(text: Color32, fill: Color32) -> Color32 {
    if contrast(text, fill) >= WEAK_TEXT_CONTRAST {
        text
    } else {
        text_on(fill)
    }
}

/// Changes to a scheme, and applies it to all widgets.
pub(crate) fn apply(ctx: &egui::Context, scheme: &Scheme) {
    let colors = derive(scheme);
    CURRENT.set(colors);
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
    visuals.selection.stroke = Stroke::new(1.0, text_on(colors.accent_dark));
    visuals.hyperlink_color = colors.accent;
    visuals.weak_text_color = Some(colors.weak_text);
    visuals.faint_bg_color = colors.selection_tint;
    visuals.code.bg_color = colors.button;
    visuals.warn_fg_color = colors.warning;
    visuals.error_fg_color = colors.red;
    visuals.text_cursor.stroke.color = colors.accent;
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
    let pressed = text_on(colors.accent_dark);
    look(&mut widgets.active, colors.accent_dark, pressed);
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
        widget.fg_stroke = Stroke::new(1.0, text_on(colors().highlight));
        widget.corner_radius = CornerRadius::same(2);
        widget.expansion = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_track_gets_another_color() {
        let first: Vec<usize> = (0..SWATCHES).map(track_swatch).collect();
        for (index, swatch) in first.iter().enumerate() {
            assert!(!first[..index].contains(swatch));
        }
        assert_eq!(track_color(0), colors().swatches[8]);
        assert_eq!(track_color(SWATCHES), track_color(0));
    }

    #[test]
    fn schemes_change_the_colors_of_everything() {
        let ctx = egui::Context::default();
        for preset in ColorScheme::PRESETS {
            let scheme = preset.preset().unwrap();
            apply(&ctx, &scheme);
            assert_eq!(colors(), derive(&scheme));
            let visuals = &ctx.global_style().visuals;
            assert_eq!(visuals.dark_mode, preset != ColorScheme::Light);
            assert_eq!(visuals.panel_fill, colors().panel);
            assert_eq!(visuals.window_fill, colors().panel);
            assert_eq!(visuals.extreme_bg_color, colors().display);
            assert_eq!(visuals.hyperlink_color, colors().accent);
            assert_eq!(visuals.selection.bg_fill, colors().accent_dark);
            assert_eq!(visuals.weak_text_color(), colors().weak_text);
            let widgets = &visuals.widgets;
            assert_eq!(widgets.inactive.weak_bg_fill, colors().button);
            assert_eq!(widgets.hovered.bg_stroke.color, colors().accent);
            assert_eq!(widgets.noninteractive.fg_stroke.color, colors().text);
        }
    }

    #[test]
    fn text_on_bright_areas_is_black() {
        apply(&egui::Context::default(), &Scheme::default());
        assert_eq!(text_on(colors().accent), Color32::WHITE);
        assert_eq!(text_on(colors().highlight), Color32::WHITE);
        assert_eq!(text_on(colors().check), Color32::BLACK);
        let yellow = Color32::from_rgb(255, 212, 0);
        assert_eq!(text_on(yellow), Color32::BLACK);
        assert_eq!(readable(colors().text, yellow), Color32::BLACK);
        assert_eq!(readable(colors().text, colors().panel), colors().text);
    }
}
