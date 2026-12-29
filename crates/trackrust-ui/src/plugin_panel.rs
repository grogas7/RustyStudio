//! The plugin browser and the parameters of the loaded plugin.

use egui::{Button, ScrollArea, Slider, Ui};
use trackrust_core::message::AudioCommand;
use trackrust_core::plugin::EditorState;

use crate::app::ViewState;

/// Lists the installed plugins.
pub(crate) fn browser(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    ui.heading("Plugins");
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

    let active = view.plugin.as_ref();
    ScrollArea::vertical().show(ui, |ui| {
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
                            commands.push(AudioCommand::UnloadPlugin);
                        }
                        editor_button(ui, active.editor, commands);
                    });
                } else if ui
                    .add_enabled(view.device.is_some(), Button::new("Load"))
                    .clicked()
                {
                    commands.push(AudioCommand::LoadPlugin(plugin.clone()));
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
fn editor_button(ui: &mut Ui, editor: EditorState, commands: &mut Vec<AudioCommand>) {
    let (text, command) = match editor {
        EditorState::Open => ("Close Editor", AudioCommand::ClosePluginEditor),
        EditorState::Closed | EditorState::Unavailable => {
            ("Open Editor", AudioCommand::OpenPluginEditor)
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
pub(crate) fn parameters(ui: &mut Ui, view: &mut ViewState, commands: &mut Vec<AudioCommand>) {
    let Some(plugin) = &mut view.plugin else {
        return;
    };
    let params = &mut plugin.params;
    ui.separator();
    ui.heading(&plugin.descriptor.name);
    if params.is_empty() {
        ui.label("This plugin has no parameters");
    }
    // Some plugins have thousands of parameters, so only the visible ones are laid out.
    let row_height = ui.spacing().interact_size.y;
    ScrollArea::vertical().show_rows(ui, row_height, params.len(), |ui, rows| {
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
                        param_id: param.id,
                        value: param.current,
                    });
                }
            });
        }
    });
}
