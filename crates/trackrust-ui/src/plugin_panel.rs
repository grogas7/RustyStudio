//! The plugin browser and the parameters of the loaded plugin.

use egui::{Button, ScrollArea, Slider, Ui};
use trackrust_core::message::AudioCommand;

use crate::app::ViewState;

/// Lists the installed plugins.
pub(crate) fn browser(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    ui.heading("Plugins");
    if ui
        .button("Scan")
        .on_hover_text("Loads every installed CLAP plugin to look at it")
        .clicked()
    {
        commands.push(AudioCommand::ScanPlugins);
    }
    let Some((plugins, skipped)) = &view.plugins else {
        return;
    };
    if plugins.is_empty() {
        ui.label("No usable CLAP plugins found");
    }

    let active = view.plugin.as_ref().map(|(plugin, _)| plugin);
    ScrollArea::vertical().show(ui, |ui| {
        for plugin in plugins {
            ui.push_id(&plugin.id, |ui| {
                ui.separator();
                ui.strong(&plugin.name)
                    .on_hover_text(plugin.path.display().to_string());
                ui.label(format!("{} {}", plugin.vendor, plugin.version));
                if active == Some(plugin) {
                    if ui.button("Unload").clicked() {
                        commands.push(AudioCommand::UnloadPlugin);
                    }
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

/// Shows a slider for each parameter of the loaded plugin.
pub(crate) fn parameters(ui: &mut Ui, view: &mut ViewState, commands: &mut Vec<AudioCommand>) {
    let Some((plugin, params)) = &mut view.plugin else {
        return;
    };
    ui.separator();
    ui.heading(&plugin.name);
    if params.is_empty() {
        ui.label("This plugin has no parameters");
    }
    ScrollArea::vertical().show(ui, |ui| {
        for param in params {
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
