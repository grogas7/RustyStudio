//! The bar with all plugins whose own window is open, right above the transport bar. It is only there while
//! there are any.
//!
//! Every window has an entry: a click brings it to the front, and the cross closes it. The plugin stays
//! loaded. The windows themselves belong to the control thread, which says what is open.

use egui::text::LayoutJob;
use egui::{
    Align2, FontId, Frame, Id, Margin, Panel, Rect, Role, ScrollArea, Sense, Stroke, StrokeKind,
    Ui, WidgetInfo, vec2,
};
use trackrust_core::message::AudioCommand;
use trackrust_core::mixer::StripId;
use trackrust_core::plugin::EditorState;

use crate::app::ViewState;
use crate::theme::colors;
use crate::widgets::icon;

const HEIGHT: f32 = 32.0;
const SPACING: f32 = 4.0;
/// Longer names are cut off.
const NAME_WIDTH: f32 = 150.0;
/// To the left of the names.
const ICON_WIDTH: f32 = 21.0;
const CROSS: f32 = 17.0;
/// With more of them, the bar scrolls.
const MAX_LINES: f32 = 3.0;

/// The places of all plugins whose window is open: for each track its instrument and its effect, and then the
/// buses.
pub(crate) fn open_editors(view: &ViewState) -> impl Iterator<Item = StripId> {
    let arrangement = &view.arrangement;
    let tracks = arrangement.tracks.iter();
    let tracks = tracks.flat_map(|t| [StripId::Instrument(t.id), StripId::Track(t.id)]);
    let buses = arrangement.buses.iter().map(|bus| StripId::Bus(bus.id));
    tracks.chain(buses).filter(|strip| {
        let plugin = view.loaded_plugins.get(strip);
        plugin.is_some_and(|plugin| plugin.editor == EditorState::Open)
    })
}

pub(crate) fn show(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    let open: Vec<StripId> = open_editors(view).collect();
    if open.is_empty() {
        return;
    }
    let frame = Frame::new()
        .fill(colors().panel)
        .inner_margin(Margin::symmetric(8, 5));
    Panel::bottom("open plugins").frame(frame).show(ui, |ui| {
        let lines = MAX_LINES * (HEIGHT + SPACING) - SPACING;
        // Makes the bar as high as it needs to be, however high it was before.
        let area = ScrollArea::vertical()
            .max_height(lines)
            .min_scrolled_height(lines);
        area.show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(SPACING, SPACING);
            // Side by side as long as there is room, and then in further lines.
            ui.horizontal_wrapped(|ui| {
                let size = vec2(78.0, HEIGHT);
                let (title, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().text(
                    title.left_center(),
                    Align2::LEFT_CENTER,
                    "Open plugins",
                    FontId::proportional(11.5),
                    colors().weak_text,
                );
                for strip in open {
                    commands.extend(show_entry(ui, view, strip));
                }
            });
        });
    });
}

/// The name of the plugin with that of its track or bus below it, and a cross at the top right.
fn show_entry(ui: &mut Ui, view: &ViewState, strip: StripId) -> Option<AudioCommand> {
    let name = &view.loaded_plugins.get(&strip)?.descriptor.name;
    let owner = view.arrangement.strip_name(strip).unwrap_or_default();
    let line = |text: &str, size: f32, color| {
        let font = FontId::proportional(size);
        let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
        job.wrap.max_width = NAME_WIDTH;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        ui.painter().layout_job(job)
    };
    let title = line(name, 12.0, colors().strong_text);
    let below = line(owner, 10.0, colors().weak_text);
    let width = title.size().x.max(below.size().x);
    let size = vec2(ICON_WIDTH + width + CROSS + 6.0, HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());

    let id = Id::unique("open plugin").with(strip);
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| {
        let label = format!("Show the window of {name} on {owner}");
        WidgetInfo::labeled(Role::Button, true, label)
    });
    let corner = Rect::from_min_size(
        rect.right_top() - vec2(CROSS + 1.0, -1.0),
        vec2(CROSS, CROSS),
    );
    let cross = ui.interact(corner, id.with("close"), Sense::click());
    cross.widget_info(|| {
        let label = format!("Close the window of {name} on {owner}");
        WidgetInfo::labeled(Role::Button, true, label)
    });

    let is_lit = response.hovered() || response.has_focus();
    let stroke = if is_lit {
        colors().accent
    } else {
        colors().button
    };
    let painter = ui.painter();
    let stroke = Stroke::new(1.0, stroke);
    painter.rect(rect, 6.0, colors().raised, stroke, StrokeKind::Inside);
    let sign = match strip {
        StripId::Instrument(_) => icon::NOTE,
        _ => icon::PLUGIN,
    };
    painter.text(
        rect.left_center() + vec2(5.0, 0.0),
        Align2::LEFT_CENTER,
        sign,
        FontId::proportional(13.0),
        colors().accent,
    );
    let left = rect.left_top() + vec2(ICON_WIDTH, 0.0);
    painter.galley(left + vec2(0.0, 2.0), title, colors().strong_text);
    painter.galley(left + vec2(0.0, 17.0), below, colors().weak_text);
    if cross.hovered() || cross.has_focus() {
        painter.rect_filled(corner, 4.0, colors().accent);
    }
    painter.text(
        corner.center(),
        Align2::CENTER_CENTER,
        icon::CLOSE,
        FontId::proportional(12.0),
        colors().text,
    );

    let hint = "Closes this window. The plugin stays loaded.";
    if cross.on_hover_text(hint).clicked() {
        return Some(AudioCommand::ClosePluginEditor { strip });
    }
    let hint = "Brings the window of this plugin to the front";
    let clicked = response.on_hover_text(hint).clicked();
    clicked.then_some(AudioCommand::OpenPluginEditor { strip })
}
