//! Colours, and the look of the standard widgets.

use egui::style::WidgetVisuals;
use egui::{Color32, CornerRadius, Stroke, Theme, Visuals};

pub(crate) const BACKGROUND: Color32 = Color32::from_rgb(0x12, 0x11, 0x15);
/// Behind tracks and next to them.
pub(crate) const TIMELINE: Color32 = Color32::from_rgb(0x1a, 0x1a, 0x1d);
pub(crate) const PANEL: Color32 = Color32::from_rgb(0x24, 0x23, 0x28);
pub(crate) const LANE: Color32 = Color32::from_rgb(0x20, 0x1f, 0x25);
pub(crate) const BUTTON: Color32 = Color32::from_rgb(0x38, 0x35, 0x3f);
pub(crate) const RAISED: Color32 = Color32::from_rgb(0x46, 0x43, 0x4d);
pub(crate) const DISPLAY: Color32 = Color32::from_rgb(0x07, 0x05, 0x08);

pub(crate) const GRID_BAR: Color32 = Color32::from_rgb(0x3c, 0x3a, 0x42);
pub(crate) const GRID_BEAT: Color32 = Color32::from_rgb(0x2a, 0x29, 0x30);

pub(crate) const TEXT: Color32 = Color32::from_rgb(0xd6, 0xd3, 0xdc);
pub(crate) const WEAK_TEXT: Color32 = Color32::from_rgb(0x8c, 0x88, 0x96);
pub(crate) const PLAYHEAD: Color32 = Color32::from_rgb(0xf4, 0xf2, 0xf8);

pub(crate) const ACCENT: Color32 = Color32::from_rgb(0xa8, 0x55, 0xf7);
const ACCENT_DARK: Color32 = Color32::from_rgb(0x7a, 0x3f, 0xb5);
/// The accent colour as a veil over something else.
pub(crate) const ACCENT_TINT: Color32 =
    Color32::from_rgba_unmultiplied_const(0xa8, 0x55, 0xf7, 0x50);
/// Over a selected stretch of time or area.
pub(crate) const SELECTION_TINT: Color32 =
    Color32::from_rgba_unmultiplied_const(0xff, 0xff, 0xff, 0x12);
pub(crate) const GREEN: Color32 = Color32::from_rgb(0x2f, 0xbf, 0x5f);
pub(crate) const FADER_FILL: Color32 = Color32::from_rgb(0x27, 0x46, 0x1f);
pub(crate) const FADER_LINE: Color32 = Color32::from_rgb(0xc4, 0xf0, 0xa8);
pub(crate) const RED: Color32 = Color32::from_rgb(0xdc, 0x4c, 0x54);

/// The colours of tracks, which repeat after the last one.
const TRACK_COLORS: [Color32; 8] = [
    Color32::from_rgb(0x2d, 0xd4, 0xbf),
    Color32::from_rgb(0x2a, 0xa9, 0xe0),
    Color32::from_rgb(0x8b, 0x6c, 0xf0),
    Color32::from_rgb(0xf0, 0x80, 0xc0),
    Color32::from_rgb(0xf2, 0xe0, 0x50),
    Color32::from_rgb(0xf2, 0xa0, 0x3c),
    Color32::from_rgb(0x48, 0xc7, 0x5a),
    Color32::from_rgb(0x38, 0xd6, 0xe8),
];

/// A track keeps its colour when others are removed.
pub(crate) fn track_color(track_id: u64) -> Color32 {
    let index = track_id.wrapping_sub(1) % TRACK_COLORS.len() as u64;
    TRACK_COLORS[index as usize]
}

/// Applies the dark look with purple accents to all widgets.
pub(crate) fn apply(ctx: &egui::Context) {
    ctx.set_theme(Theme::Dark);
    let mut visuals = Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.window_stroke = Stroke::new(1.0, RAISED);
    visuals.extreme_bg_color = DISPLAY;
    visuals.selection.bg_fill = ACCENT_DARK;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.hyperlink_color = ACCENT;
    visuals.slider_trailing_fill = true;
    let look = |widget: &mut WidgetVisuals, fill: Color32, text: Color32| {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.fg_stroke = Stroke::new(1.0, text);
        widget.corner_radius = CornerRadius::same(4);
    };
    let widgets = &mut visuals.widgets;
    look(&mut widgets.noninteractive, PANEL, TEXT);
    look(
        &mut widgets.inactive,
        Color32::from_rgb(0x38, 0x35, 0x3f),
        TEXT,
    );
    look(&mut widgets.hovered, RAISED, Color32::WHITE);
    look(&mut widgets.active, ACCENT_DARK, Color32::WHITE);
    look(&mut widgets.open, RAISED, Color32::WHITE);
    widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals_of(Theme::Dark, visuals);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_colors_repeat() {
        assert_eq!(track_color(1), TRACK_COLORS[0]);
        assert_eq!(track_color(8), TRACK_COLORS[7]);
        assert_eq!(track_color(9), TRACK_COLORS[0]);
    }
}
