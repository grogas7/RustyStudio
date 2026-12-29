//! The window for the plugin of a track or bus: a browser and the parameters of the loaded
//! plugin.

use egui::{Button, Id, ScrollArea, Slider, Ui, Window};
use trackrust_core::automation::AutomationTarget;
use trackrust_core::message::AudioCommand;
use trackrust_core::mixer::StripId;
use trackrust_core::plugin::{EditorState, PluginDescriptor};

use crate::action::Action;
use crate::app::{LoadedPlugin, ViewState};

/// Where the window opens, and how large it is: below the first tracks, next to their names.
const PLACE: ([f32; 2], [f32; 2]) = ([116.0, 220.0], [620.0, 420.0]);
/// The same if the mixer is there, which would be behind it otherwise.
const PLACE_ABOVE_MIXER: ([f32; 2], [f32; 2]) = ([116.0, 84.0], [620.0, 330.0]);
const BROWSER_WIDTH: f32 = 230.0;

/// Shows the window for a track or bus. Returns whether it stays open.
pub(crate) fn show(
    ui: &Ui,
    view: &mut ViewState,
    strip: StripId,
    above_mixer: bool,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) -> bool {
    let Some(name) = view.arrangement.strip_name(strip) else {
        return false;
    };
    let mut open = true;
    let (position, size) = if above_mixer {
        PLACE_ABOVE_MIXER
    } else {
        PLACE
    };
    Window::new(format!("Plugin on {name}"))
        // The window stays where it is when another track is selected.
        .id(Id::unique("plugin window"))
        .open(&mut open)
        .collapsible(false)
        .default_pos(position)
        .default_size(size)
        .show(ui.ctx(), |ui| {
            let height = ui.available_height();
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(BROWSER_WIDTH);
                    ui.set_height(height);
                    browser(ui, view, strip, commands);
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_height(height);
                    parameters(ui, view, strip, actions, commands);
                });
            });
        });
    open
}

fn load(strip: StripId, plugin: PluginDescriptor) -> AudioCommand {
    match strip {
        StripId::Track(track_id) => AudioCommand::SetTrackPlugin { track_id, plugin },
        StripId::Bus(bus_id) => AudioCommand::SetBusPlugin { bus_id, plugin },
    }
}

fn unload(strip: StripId) -> AudioCommand {
    match strip {
        StripId::Track(track_id) => AudioCommand::ClearTrackPlugin { track_id },
        StripId::Bus(bus_id) => AudioCommand::ClearBusPlugin { bus_id },
    }
}

/// Lists the installed plugins.
fn browser(ui: &mut Ui, view: &ViewState, strip: StripId, commands: &mut Vec<AudioCommand>) {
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

    let active = view.loaded_plugins.get(&strip);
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
                            commands.push(unload(strip));
                        }
                        editor_button(ui, active.editor, strip, commands);
                    });
                } else if ui
                    .add_enabled(view.device.is_some(), Button::new("Load"))
                    .clicked()
                {
                    commands.push(load(strip, plugin.clone()));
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
    strip: StripId,
    commands: &mut Vec<AudioCommand>,
) {
    let (text, command) = match editor {
        EditorState::Open => ("Close Editor", AudioCommand::ClosePluginEditor { strip }),
        EditorState::Closed | EditorState::Unavailable => {
            ("Open Editor", AudioCommand::OpenPluginEditor { strip })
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
fn parameters(
    ui: &mut Ui,
    view: &mut ViewState,
    strip: StripId,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    // Taken out for a moment, because the sliders need the rest of the view as well.
    let Some(mut plugin) = view.loaded_plugins.remove(&strip) else {
        ui.weak("No plugin is loaded here");
        return;
    };
    let LoadedPlugin {
        descriptor, params, ..
    } = &mut plugin;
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
                    ui.horizontal(|ui| {
                        let target = AutomationTarget::param(strip, param.id);
                        let automate = Button::new("A").selected(view.is_automated(target));
                        if ui
                            .add(automate)
                            .accessible_name(format!("Automation of {}", param.name))
                            .on_hover_text("Shows the automation of this parameter in the timeline")
                            .clicked()
                        {
                            actions.push(Action::ShowAutomation(target));
                        }
                        // What automation does is only shown. The value set by hand returns.
                        let mut value = view.automated_value(target).unwrap_or(param.current);
                        let mut slider =
                            Slider::new(&mut value, param.min..=param.max).text(&param.name);
                        if param.stepped {
                            slider = slider.integer();
                        }
                        if ui.add(slider).changed() {
                            param.current = value;
                            commands.push(AudioCommand::SetPluginParam {
                                strip,
                                param_id: param.id,
                                value,
                            });
                        }
                    });
                });
            }
        },
    );
    view.loaded_plugins.insert(strip, plugin);
}
