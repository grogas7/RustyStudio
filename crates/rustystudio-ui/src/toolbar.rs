//! The bar above the timeline: importing files, adding tracks, undo, snapping and zoom.

use egui::{Button, Color32, ComboBox, Painter, Pos2, Role, Sense, Ui};
use egui::{Stroke, StrokeKind, WidgetInfo, vec2};
use rustystudio_core::arrangement::SnapGrid;
use rustystudio_core::edit::EditCommand;
use rustystudio_core::message::AudioCommand;

use crate::action::Action;
use crate::app::ViewState;
use crate::icons;
use crate::theme::colors;
use crate::timeline::Zoom;

/// `follow` is whether the timeline follows the playhead.
pub(crate) fn show(
    ui: &mut Ui,
    view: &ViewState,
    follow: &mut bool,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    ui.horizontal_centered(|ui| {
        let has_tracks = !view.arrangement.tracks.is_empty();
        if ui
            .add_enabled(has_tracks, Button::new("Import WAV"))
            .on_hover_text("Adds a WAV file to the selected track, at the playhead")
            .clicked()
        {
            actions.push(Action::ImportWav);
        }
        if ui.button("Add Track").clicked() {
            actions.push(Action::AddTrack);
        }
        ui.separator();
        if history_button(ui, "Undo", "Ctrl+Z", icons::undo, view.can_undo) {
            actions.push(Action::Undo);
        }
        if history_button(ui, "Redo", "Ctrl+Shift+Z", icons::redo, view.can_redo) {
            actions.push(Action::Redo);
        }
        ui.separator();
        show_snap(ui, view, commands);
        if ui
            .add(Button::new("Follow").selected(*follow))
            .on_hover_text("Scrolls along with the playhead while playing")
            .clicked()
        {
            *follow = !*follow;
        }
        ui.separator();
        for (label, name, zoom) in [
            ("−", "Zoom out", Zoom::Out),
            ("+", "Zoom in", Zoom::In),
            ("Fit", "Show the whole arrangement", Zoom::Fit),
        ] {
            let button = Button::new(label).min_size(egui::vec2(26.0, 0.0));
            if ui
                .add(button)
                .accessible_name(name)
                .on_hover_text(name)
                .clicked()
            {
                actions.push(Action::Zoom(zoom));
            }
        }
    });
}

/// Whether edits snap to the grid, and to which one.
fn show_snap(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    let snap = view.arrangement.snap;
    let mut edit = |command| commands.push(AudioCommand::Edit(command));
    if ui
        .add(Button::new("Snap").selected(snap.enabled))
        .on_hover_text("Moves clips, edges and selections to the nearest line of the grid")
        .clicked()
    {
        let enabled = !snap.enabled;
        edit(EditCommand::SetSnap { enabled });
    }
    ui.add_enabled_ui(snap.enabled, |ui| {
        ComboBox::from_id_salt("snap grid")
            .selected_text(snap.grid.label())
            .width(48.0)
            .show_ui(ui, |ui| {
                for grid in SnapGrid::ALL {
                    let selected = grid == snap.grid;
                    if ui.selectable_label(selected, grid.label()).clicked() && !selected {
                        edit(EditCommand::SetSnapGrid { grid });
                    }
                }
            })
            .response
            .accessible_name("Snap grid")
            .on_hover_text("The grid to snap to");
    });
}

fn history_button(
    ui: &mut Ui,
    name: &str,
    keys: &str,
    icon: fn(&Painter, Pos2, f32, Color32),
    enabled: bool,
) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        let size = vec2(28.0, ui.spacing().interact_size.y);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
        let stroke = if response.hovered() || response.has_focus() {
            Stroke::new(1.0, colors().accent)
        } else {
            Stroke::NONE
        };
        let painter = ui.painter();
        painter.rect(rect, 4.0, colors().button, stroke, StrokeKind::Inside);
        icon(painter, rect.center(), 7.0, colors().text);
        response.on_hover_text(format!("{name} ({keys})")).clicked()
    })
    .inner
}
