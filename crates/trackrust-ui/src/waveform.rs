//! The single-track view: the source's waveform with a playhead.

use egui::{Rect, Sense, Ui, pos2, vec2};
use trackrust_core::message::{AudioCommand, SourceInfo};

use crate::app::ViewState;

const HEIGHT: f32 = 160.0;

/// Returns whether the user asked to load a file.
pub(crate) fn show(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) -> bool {
    let mut load = false;
    ui.horizontal(|ui| {
        load = ui.button("Load WAV…").clicked();
        if let Some(source) = &view.source {
            ui.label(&source.name);
        }
    });
    let Some(source) = &view.source else {
        return load;
    };

    let size = vec2(ui.available_width(), HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    paint(ui, rect, source, view.telemetry.position);

    // Click or drag to move the playhead.
    if (response.clicked() || response.dragged())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let fraction = (pointer.x - rect.left()) / rect.width();
        commands.push(AudioCommand::Seek(frame_at(fraction, source.frames)));
    }
    load
}

fn paint(ui: &Ui, rect: Rect, source: &SourceInfo, position: usize) {
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    painter.rect_filled(rect, 0.0, visuals.extreme_bg_color);

    // One bar per point of width.
    let columns = rect.width() as usize;
    for column in 0..columns {
        let half = (column_peak(&source.peaks, column, columns).min(1.0) * rect.height() / 2.0)
            // Keeps silence visible as a line.
            .max(0.5);
        let x = rect.left() + column as f32;
        let bar = Rect::from_min_max(
            pos2(x, rect.center().y - half),
            pos2(x + 1.0, rect.center().y + half),
        );
        painter.rect_filled(bar, 0.0, visuals.selection.bg_fill);
    }

    let fraction = position as f32 / source.frames.max(1) as f32;
    painter.vline(
        rect.left() + fraction.min(1.0) * rect.width(),
        rect.y_range(),
        (2.0, visuals.warn_fg_color),
    );
}

/// The largest of the peaks that fall into one of `columns` columns.
fn column_peak(peaks: &[f32], column: usize, columns: usize) -> f32 {
    let start = column * peaks.len() / columns;
    let end = ((column + 1) * peaks.len() / columns).max(start + 1);
    let peaks = peaks.get(start..end).unwrap_or_default();
    peaks.iter().fold(0.0, |max, peak| peak.max(max))
}

fn frame_at(fraction: f32, frames: usize) -> u64 {
    (f64::from(fraction.clamp(0.0, 1.0)) * frames as f64) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_cover_all_peaks_at_any_width() {
        let peaks = [0.1, 0.9, 0.2, 0.3];
        let columns = |n| -> Vec<f32> { (0..n).map(|c| column_peak(&peaks, c, n)).collect() };
        assert_eq!(columns(2), [0.9, 0.3]);
        assert_eq!(columns(8), [0.1, 0.1, 0.9, 0.9, 0.2, 0.2, 0.3, 0.3]);
        assert_eq!(column_peak(&[], 0, 10), 0.0);
    }

    #[test]
    fn pointer_positions_map_to_frames() {
        assert_eq!(frame_at(0.5, 1_000), 500);
        assert_eq!(frame_at(-0.1, 1_000), 0);
        assert_eq!(frame_at(1.5, 1_000), 1_000);
    }
}
