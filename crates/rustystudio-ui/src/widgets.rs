//! Small widgets that several panels share.

use egui::{
    Align2, Button, FontId, Rect, Response, RichText, Role, Sense, Ui, WidgetInfo, pos2, vec2,
};

use crate::theme::{colors, text_on};

/// Space for the icon of a row, and next to its edges.
const ICON_WIDTH: f32 = 18.0;
const MARGIN: f32 = 6.0;

/// A line in a list or panel that can be clicked, as wide as there is room.
pub(crate) struct Row<'a> {
    label: &'a str,
    icon: &'a str,
    right: &'a str,
    height: f32,
    font_size: f32,
    indent: f32,
    active: bool,
    enabled: bool,
    is_title: bool,
    hint: Option<&'a str>,
}

impl<'a> Row<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            icon: "",
            right: "",
            height: 18.0,
            font_size: 12.0,
            indent: 0.0,
            active: false,
            enabled: true,
            is_title: false,
            hint: None,
        }
    }

    pub fn icon(mut self, icon: &'a str) -> Self {
        self.icon = icon;
        self
    }

    /// Small text at the right end, such as keys.
    pub fn right(mut self, text: &'a str) -> Self {
        self.right = text;
        self
    }

    pub fn size(mut self, height: f32, font_size: f32) -> Self {
        (self.height, self.font_size) = (height, font_size);
        self
    }

    pub fn indent(mut self, indent: f32) -> Self {
        self.indent = indent;
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Not for clicking, but not something that is missing either.
    pub fn title(mut self) -> Self {
        self.is_title = true;
        self.enabled(false)
    }

    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = (!hint.is_empty()).then_some(hint);
        self
    }

    /// For something that does not exist yet. `when` says so, or when it comes.
    pub fn later(self, when: &'a str) -> Self {
        self.enabled(false).hint(when)
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let sense = if self.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let size = vec2(ui.available_width(), self.height);
        let (rect, response) = ui.allocate_exact_size(size, sense);
        response.widget_info(|| {
            if self.is_title {
                WidgetInfo::labeled(Role::Label, true, self.label)
            } else {
                WidgetInfo::selected(Role::Button, self.enabled, self.active, self.label)
            }
        });
        let colors = colors();
        let painter = ui.painter_at(rect);
        let lit = self.enabled && (response.hovered() || response.has_focus());
        if self.active {
            painter.rect_filled(rect, 0.0, colors.highlight);
        } else if lit {
            painter.rect_filled(rect, 0.0, colors.raised);
        }
        let color = match (self.enabled, self.active) {
            (false, _) if self.is_title => colors.text,
            (false, _) => colors.weak_text,
            (true, true) => text_on(colors.highlight),
            (true, false) if lit => colors.strong_text,
            (true, false) => colors.text,
        };

        let middle = rect.center().y;
        let left = rect.left() + MARGIN + self.indent;
        let font = FontId::proportional(self.font_size);
        let mut label_left = left;
        if !self.icon.is_empty() {
            let icon = FontId::proportional(self.font_size - 0.5);
            painter.text(
                pos2(left, middle),
                Align2::LEFT_CENTER,
                self.icon,
                icon,
                color,
            );
            label_left += ICON_WIDTH;
        }
        let right = painter.text(
            pos2(rect.right() - MARGIN, middle),
            Align2::RIGHT_CENTER,
            self.right,
            FontId::proportional(self.font_size - 2.0),
            color,
        );
        let room = Rect::from_x_y_ranges(label_left..=right.left() - MARGIN, rect.y_range());
        painter.with_clip_rect(room).text(
            pos2(label_left, middle),
            Align2::LEFT_CENTER,
            self.label,
            font,
            color,
        );
        match self.hint {
            Some(hint) => response.on_hover_text(hint),
            None => response,
        }
    }
}

/// A button that stands out, for what the user most likely wants.
pub(crate) fn main_button(text: RichText) -> Button<'static> {
    let fill = colors().highlight;
    Button::new(text.color(text_on(fill))).fill(fill)
}

/// A thin line across the whole width.
pub(crate) fn separator(ui: &mut Ui, space: f32) {
    let size = vec2(ui.available_width(), space);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let stroke = (1.0, colors().separator);
    ui.painter().hline(rect.x_range(), rect.center().y, stroke);
}

/// The heading of a section on a page, with a line below.
pub(crate) fn section(ui: &mut Ui, title: &str) {
    ui.add_space(8.0);
    let size = vec2(ui.available_width(), 24.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Heading, true, title));
    // Letters with some space in between.
    let mut text = String::new();
    for letter in title.to_uppercase().chars() {
        text.push(letter);
        text.push('\u{200a}');
    }
    let color = colors().heading;
    let position = rect.left_center() + vec2(8.0, -2.0);
    let font = FontId::proportional(11.5);
    ui.painter()
        .text(position, Align2::LEFT_CENTER, text, font, color);
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 1.0, (1.0, color));
}

/// The names of all icons that are taken from a font. All of them have to be in the fonts of
/// egui.
pub(crate) mod icon {
    pub const STAR: &str = "☆";
    pub const HOME: &str = "🏠";
    pub const FOLDER: &str = "🗀";
    pub const SETTINGS: &str = "⚙";
    pub const EDIT: &str = "🗄";
    pub const SEARCH: &str = "🔍";
    pub const PLUGIN: &str = "🔌";
    pub const AUDIO: &str = "🎵";
    pub const TRACK: &str = "☰";
    pub const SPEAKER: &str = "🔊";
    pub const KEYS: &str = "⌨";
    pub const LOOK: &str = "🖊";
    pub const LIST: &str = "📋";
    pub const PRESET: &str = "★";
    pub const RACK: &str = "📦";
    pub const CLIP: &str = "🗗";
    pub const RECENT: &str = "🕓";
    pub const CLOSE: &str = "×";
    pub const CLOSED: &str = "▶";
    pub const OPEN: &str = "⏷";
    pub const RELOAD: &str = "⟲";
    pub const CHECK: &str = "✔";
    pub const DOT: &str = "•";
    pub const NOTE: &str = "♪";
    pub const MIDI: &str = "🎹";
    pub const SAVE: &str = "💾";

    #[cfg(test)]
    pub const ALL: [&str; 26] = [
        STAR, HOME, FOLDER, SETTINGS, EDIT, SEARCH, PLUGIN, AUDIO, TRACK, SPEAKER, KEYS, LOOK,
        LIST, PRESET, RACK, CLIP, RECENT, CLOSE, CLOSED, OPEN, RELOAD, CHECK, DOT, NOTE, MIDI,
        SAVE,
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Otherwise there would be an empty box in place of the icon.
    #[test]
    fn all_icons_are_in_the_fonts() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        let font = FontId::proportional(12.0);
        for icon in icon::ALL {
            assert!(
                ctx.fonts_mut(|fonts| fonts.has_glyphs(&font, icon)),
                "{icon}"
            );
        }
    }
}
