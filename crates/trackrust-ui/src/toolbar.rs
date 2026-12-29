//! The bar at the top: importing files, adding tracks, undo, snapping, zoom and the audio
//! device.

use egui::{Align, Button, Color32, ComboBox, Layout, Painter, Pos2, Role, Sense, Ui};
use egui::{Stroke, StrokeKind, WidgetInfo, vec2};
use trackrust_core::arrangement::SnapGrid;
use trackrust_core::edit::EditCommand;
use trackrust_core::message::AudioCommand;

use crate::app::ViewState;
use crate::timeline::Zoom;
use crate::{icons, theme};

/// What the toolbar asks for, apart from the commands.
pub(crate) enum Request {
    ImportWav,
    Zoom(Zoom),
    ToggleDeviceWindow,
}

/// `follow` is whether the timeline follows the playhead.
pub(crate) fn show(
    ui: &mut Ui,
    view: &ViewState,
    follow: &mut bool,
    commands: &mut Vec<AudioCommand>,
) -> Option<Request> {
    let mut request = None;
    ui.horizontal_centered(|ui| {
        let has_tracks = !view.arrangement.tracks.is_empty();
        if ui
            .add_enabled(has_tracks, Button::new("Import WAV"))
            .on_hover_text("Adds a WAV file to the selected track, at the playhead")
            .clicked()
        {
            request = Some(Request::ImportWav);
        }
        if ui.button("Add Track").clicked() {
            commands.push(AudioCommand::AddTrack);
        }
        ui.separator();
        if history_button(ui, "Undo", "Ctrl+Z", icons::undo, view.can_undo) {
            commands.push(AudioCommand::Undo);
        }
        if history_button(ui, "Redo", "Ctrl+Shift+Z", icons::redo, view.can_redo) {
            commands.push(AudioCommand::Redo);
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
                request = Some(Request::Zoom(zoom));
            }
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let telemetry = &view.telemetry;
            let text = match &view.device {
                Some((backend, _)) => format!(
                    "{}   {} Hz   {:.2} ms",
                    backend.label(),
                    telemetry.sample_rate,
                    telemetry.latency_ms
                ),
                None => "No audio device".into(),
            };
            if ui
                .button(text)
                .on_hover_text("Audio device settings")
                .clicked()
            {
                request = Some(Request::ToggleDeviceWindow);
            }
        });
    });
    request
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
        let size = vec2(30.0, ui.spacing().interact_size.y);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
        let stroke = if response.hovered() || response.has_focus() {
            Stroke::new(1.0, theme::ACCENT)
        } else {
            Stroke::NONE
        };
        let painter = ui.painter();
        painter.rect(rect, 4.0, theme::BUTTON, stroke, StrokeKind::Inside);
        icon(painter, rect.center(), 7.0, theme::TEXT);
        response.on_hover_text(format!("{name} ({keys})")).clicked()
    })
    .inner
}
