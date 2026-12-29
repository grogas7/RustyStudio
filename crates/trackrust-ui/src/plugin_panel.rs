//! The window for the plugin of a track: a browser and the parameters of the loaded plugin.

use egui::{Button, Id, ScrollArea, Slider, Ui, Window};
use trackrust_core::message::AudioCommand;
use trackrust_core::plugin::EditorState;

use crate::app::{LoadedPlugin, ViewState};

/// Below the first tracks, next to their names.
const POSITION: [f32; 2] = [116.0, 220.0];
const SIZE: [f32; 2] = [620.0, 420.0];
const BROWSER_WIDTH: f32 = 230.0;

/// Shows the window for a track. Returns whether it stays open.
pub(crate) fn show(
    ui: &Ui,
    view: &mut ViewState,
    track_id: u64,
    commands: &mut Vec<AudioCommand>,
) -> bool {
    let Some(track) = view.arrangement.track(track_id) else {
        return false;
    };
    let mut open = true;
    Window::new(format!("Plugin on {}", track.name))
        // The window stays where it is when another track is selected.
        .id(Id::unique("plugin window"))
        .open(&mut open)
        .collapsible(false)
        .default_pos(POSITION)
        .default_size(SIZE)
        .show(ui.ctx(), |ui| {
            let height = ui.available_height();
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(BROWSER_WIDTH);
                    ui.set_height(height);
                    browser(ui, view, track_id, commands);
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_height(height);
                    parameters(ui, view, track_id, commands);
                });
            });
        });
    open
}

/// Lists the installed plugins.
fn browser(ui: &mut Ui, view: &ViewState, track_id: u64, commands: &mut Vec<AudioCommand>) {
    if ui
        .add_enabled(view.scan.is_none(), Button::new("Scan"))
        .on_hover_text("Looks into every installed CLAP and VST3 plugin, in separate processes")
        .clicked()
    {
        commands.push(AudioCommand::ScanPlugins);
    }
    if let Some((done, total)) = view.scan {
        ui.label(format!("Scanning {} of {total}...", done + 1));
    }
    let Some((plugins, skipped)) = &view.plugins else {
        return;
    };
    if plugins.is_empty() {
        ui.label("No usable plugins found");
    }

    let active = view.track_plugins.get(&track_id);
    ScrollArea::vertical().id_salt("browser").show(ui, |ui| {
        for plugin in plugins {
            ui.push_id((plugin.format, &plugin.id), |ui| {
                ui.separator();
                ui.strong(&plugin.name)
                    .on_hover_text(plugin.path.display().to_string());
                let format = plugin.format.label();
                ui.label(format!("{format}, {} {}", plugin.vendor, plugin.version));
                if let Some(active) = active.filter(|active| active.descriptor == *plugin) {
                    ui.horizontal(|ui| {
                        if ui.button("Unload").clicked() {
                            commands.push(AudioCommand::ClearTrackPlugin { track_id });
                        }
                        editor_button(ui, active.editor, track_id, commands);
                    });
                } else if ui
                    .add_enabled(view.device.is_some(), Button::new("Load"))
                    .clicked()
                {
                    commands.push(AudioCommand::SetTrackPlugin {
                        track_id,
                        plugin: plugin.clone(),
                    });
                }
            });
        }
        if !skipped.is_empty() {
            ui.separator();
            ui.label(format!("Skipped ({})", skipped.len()));
            for plugin in skipped {
                ui.weak(&plugin.name).on_hover_text(format!(
                    "{}\n{}",
                    plugin.reason,
                    plugin.path.display()
                ));
            }
        }
    });
}

/// Opens and closes the plugin's own window.
fn editor_button(
    ui: &mut Ui,
    editor: EditorState,
    track_id: u64,
    commands: &mut Vec<AudioCommand>,
) {
    let (text, command) = match editor {
        EditorState::Open => ("Close Editor", AudioCommand::ClosePluginEditor { track_id }),
        EditorState::Closed | EditorState::Unavailable => {
            ("Open Editor", AudioCommand::OpenPluginEditor { track_id })
        }
    };
    let available = editor != EditorState::Unavailable;
    if ui
        .add_enabled(available, Button::new(text))
        .on_disabled_hover_text("This plugin has no window of its own")
        .clicked()
    {
        commands.push(command);
    }
}

/// Shows a slider for each parameter of the loaded plugin.
fn parameters(ui: &mut Ui, view: &mut ViewState, track_id: u64, commands: &mut Vec<AudioCommand>) {
    let Some(LoadedPlugin {
        descriptor, params, ..
    }) = view.track_plugins.get_mut(&track_id)
    else {
        ui.weak("No plugin is loaded on this track");
        return;
    };
    ui.heading(&descriptor.name);
    if params.is_empty() {
        ui.label("This plugin has no parameters");
    }
    // Some plugins have thousands of parameters, so only the visible ones are laid out.
    let row_height = ui.spacing().interact_size.y;
    ScrollArea::vertical().id_salt("parameters").show_rows(
        ui,
        row_height,
        params.len(),
        |ui, rows| {
            for param in params.get_mut(rows).unwrap_or_default() {
                // Names may repeat, IDs do not.
                ui.push_id(param.id, |ui| {
                    let mut slider =
                        Slider::new(&mut param.current, param.min..=param.max).text(&param.name);
                    if param.stepped {
                        slider = slider.integer();
                    }
                    if ui.add(slider).changed() {
                        commands.push(AudioCommand::SetPluginParam {
                            track_id,
                            param_id: param.id,
                            value: param.current,
                        });
                    }
                });
            }
        },
    );
}
