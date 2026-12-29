//! Draws a clip with its waveform.

use egui::{Align2, Color32, CornerRadius, FontId, Mesh, Painter, Rect, Shape, Stroke, pos2, vec2};
use egui::{Rangef, StrokeKind};
use trackrust_core::arrangement::{Clip, PEAK_FRAMES, beats_to_seconds};

use crate::theme;
use crate::timeline::Scale;

const TITLE_HEIGHT: f32 = 14.0;
const CORNER: u8 = 4;

/// Draws a clip into its lane, if it is in view.
pub(crate) fn paint(
    painter: &Painter,
    lane: Rect,
    scale: &Scale,
    bpm: f64,
    clip: &Clip,
    color: Color32,
) {
    let rect = Rect::from_x_y_ranges(
        // Always visible, no matter how short it is.
        scale.x(clip.start_beat)..=scale.x(clip.end_beat()).max(scale.x(clip.start_beat) + 2.0),
        lane.y_range().shrink(1.5),
    );
    let visible = rect.intersect(lane);
    if !visible.is_positive() {
        return;
    }
    let painter = painter.with_clip_rect(lane.intersect(painter.clip_rect()));
    let tint = |amount| theme::LANE.lerp_to_gamma(color, amount);
    painter.rect(
        rect,
        CornerRadius::same(CORNER),
        tint(0.16),
        Stroke::new(1.0, tint(0.55)),
        StrokeKind::Inside,
    );
    let title = Rect::from_min_size(rect.min, vec2(rect.width(), TITLE_HEIGHT));
    let corners = CornerRadius {
        nw: CORNER,
        ne: CORNER,
        ..CornerRadius::ZERO
    };
    painter.rect_filled(title, corners, tint(0.38));
    painter
        .with_clip_rect(title.shrink2(vec2(3.0, 0.0)).intersect(painter.clip_rect()))
        .text(
            // Stays in view while the beginning of the clip is not.
            pos2(visible.left() + 5.0, title.center().y),
            Align2::LEFT_CENTER,
            clip.name(),
            FontId::proportional(11.0),
            theme::TEXT,
        );

    let area = Rect::from_min_max(title.left_bottom(), rect.max).shrink2(vec2(1.0, 2.0));
    let columns = Rangef::new(visible.left() + 1.0, visible.right() - 1.0);
    let entries_per_beat =
        beats_to_seconds(1.0, bpm) * f64::from(clip.sample_rate) / PEAK_FRAMES as f64;
    let offset = clip.offset_samples as f64 / PEAK_FRAMES as f64;
    let entry = |x: f32| offset + (scale.beat(x) - clip.start_beat) * entries_per_beat;

    let mut waveform = Mesh::default();
    let half = area.height() / 2.0;
    let mut x = columns.min.round();
    while x < columns.max {
        if let Some((low, high)) = column(&clip.peak, entry(x), entry(x + 1.0)) {
            let y = |value: f32| area.center().y - value.clamp(-1.0, 1.0) * half;
            // Keeps silence visible as a line.
            let (top, bottom) = (y(high), y(low).max(y(high) + 1.0));
            let bar = Rect::from_min_max(pos2(x, top), pos2(x + 1.0, bottom));
            waveform.add_colored_rect(bar, tint(0.85));
        }
        x += 1.0;
    }
    painter.add(Shape::mesh(waveform));
}

/// The lowest and highest value of the peaks from one position to another. In between two
/// entries, it goes gradually from one to the next.
fn column(peaks: &[(f32, f32)], from: f64, to: f64) -> Option<(f32, f32)> {
    if to < 0.0 || from >= peaks.len() as f64 {
        return None;
    }
    let from = from.max(0.0);
    let entries = peaks.get(from.ceil() as usize..(to.ceil() as usize).min(peaks.len()));
    let covered = entries.unwrap_or_default().iter().copied();
    if let Some(peak) = covered.reduce(|(low, high), (l, h)| (low.min(l), high.max(h))) {
        return Some(peak);
    }
    let (low, high) = *peaks.get(from as usize)?;
    let (next_low, next_high) = *peaks.get(from as usize + 1).unwrap_or(&(low, high));
    let part = from.fract() as f32;
    Some((
        low + (next_low - low) * part,
        high + (next_high - high) * part,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_cover_all_peaks_when_zoomed_out() {
        let peaks = [(-0.1, 0.1), (-0.9, 0.2), (-0.3, 0.8), (0.0, 0.4)];
        assert_eq!(column(&peaks, 0.0, 2.0), Some((-0.9, 0.2)));
        assert_eq!(column(&peaks, 2.0, 4.0), Some((-0.3, 0.8)));
        assert_eq!(column(&peaks, 0.0, 100.0), Some((-0.9, 0.8)));
        assert_eq!(column(&peaks, -5.0, 1.0), Some((-0.1, 0.1)));
    }

    #[test]
    fn columns_go_from_peak_to_peak_when_zoomed_in() {
        let peaks = [(-0.2, 0.0), (-0.4, 1.0)];
        assert_eq!(column(&peaks, 0.5, 0.6), Some((-0.3, 0.5)));
        // Nothing follows the last one.
        assert_eq!(column(&peaks, 1.5, 1.6), Some((-0.4, 1.0)));
    }

    #[test]
    fn there_is_nothing_outside_the_file() {
        assert_eq!(column(&[(-0.2, 0.2)], 1.0, 2.0), None);
        assert_eq!(column(&[(-0.2, 0.2)], -2.0, -1.0), None);
        assert_eq!(column(&[], 0.0, 1.0), None);
    }
}
