//! The transport bar: play/pause, stop, loop, position and latency.

use egui::{RichText, Ui};
use trackrust_core::message::AudioCommand;

use crate::app::ViewState;

pub(crate) fn show(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    let telemetry = &view.telemetry;
    ui.horizontal(|ui| {
        let (label, command) = if telemetry.playing {
            ("⏸ Pause", AudioCommand::Pause)
        } else {
            ("▶ Play", AudioCommand::Play)
        };
        if ui.button(label).clicked() {
            commands.push(command);
        }
        if ui.button("⏹ Stop").clicked() {
            commands.push(AudioCommand::Stop);
        }
        let mut looping = telemetry.looping;
        if ui.toggle_value(&mut looping, "🔁 Loop").clicked() {
            commands.push(AudioCommand::SetLoop(looping));
        }
        ui.separator();
        let position = format_position(telemetry.position, telemetry.sample_rate);
        ui.label(RichText::new(position).monospace().size(18.0));
        ui.separator();
        ui.label(format!("Latency: {:.2} ms", telemetry.latency_ms));
        if let Some(plugin) = &telemetry.loaded_plugin {
            ui.separator();
            ui.label(format!("Plugin: {}", plugin.as_str()));
        }
    });
}

/// Formats a frame position as `mm:ss.mmm`.
fn format_position(frames: usize, sample_rate: u32) -> String {
    let millis = match sample_rate {
        0 => 0,
        rate => frames as u128 * 1000 / u128::from(rate),
    };
    let (minutes, seconds) = (millis / 60_000, millis / 1000 % 60);
    format!("{minutes:02}:{seconds:02}.{:03}", millis % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_positions() {
        assert_eq!(format_position(0, 0), "00:00.000");
        assert_eq!(format_position(72_024, 48_000), "00:01.500");
        assert_eq!(format_position(44_100 * 754, 44_100), "12:34.000");
    }
}
