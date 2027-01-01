//! Draws a clip with its waveform or its notes.

use egui::{Align2, Color32, CornerRadius, FontId, Mesh, Painter, Rect, Shape, Stroke, pos2, vec2};
use egui::{Rangef, StrokeKind};
use rustystudio_core::arrangement::{Clip, ClipRef, PEAK_FRAMES, beats_to_seconds};
use rustystudio_core::midi::{MAX_VELOCITY, MidiClip};

use crate::editor::Edge;
use crate::settings::Settings;
use crate::theme::{colors, readable};
use crate::timeline::Scale;

const TITLE_HEIGHT: f32 = 14.0;
const CORNER: u8 = 4;

/// How close to an edge the pointer has to be to grab it.
const EDGE_WIDTH: f32 = 7.0;

/// The notes of a clip are spread over at least this many pitches, so that a few similar ones
/// do not fill it.
const FEWEST_PITCHES: f32 = 12.0;

/// How a clip looks, apart from its colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Look {
    pub waveform: bool,
    pub name: bool,
    pub selected: bool,
    pub hovered: bool,
    /// The edge that the pointer is on or is dragging.
    pub edge: Option<Edge>,
    /// From 0 to 1.
    pub opacity: f32,
}

impl Look {
    /// A clip that nothing is being done to.
    pub fn new(settings: &Settings) -> Self {
        Self {
            waveform: settings.show_waveforms,
            name: settings.show_clip_names,
            selected: false,
            hovered: false,
            edge: None,
            opacity: 1.0,
        }
    }
}

/// Where a clip is on the screen. Always wide enough to be seen, no matter how short it is.
pub(crate) fn rect(lane: Rect, scale: &Scale, clip: ClipRef) -> Rect {
    let left = scale.x(clip.start_beat());
    let right = scale.x(clip.end_beat()).max(left + 2.0);
    Rect::from_x_y_ranges(left..=right, lane.y_range().shrink(1.5))
}

/// The edge that can be grabbed at `x`. Leaves at least half of a narrow clip for moving it.
pub(crate) fn edge_at(rect: Rect, x: f32) -> Option<Edge> {
    let width = EDGE_WIDTH.min(rect.width() / 4.0);
    if x < rect.left() + width {
        Some(Edge::Left)
    } else if x > rect.right() - width {
        Some(Edge::Right)
    } else {
        None
    }
}

/// Draws a clip into its lane, if it is in view. One whose audio is missing has a red outline.
pub(crate) fn paint(
    painter: &Painter,
    lane: Rect,
    scale: &Scale,
    bpm: f64,
    clip: ClipRef,
    color: Color32,
    look: Look,
) {
    let rect = rect(lane, scale, clip);
    let visible = rect.intersect(lane);
    if !visible.is_positive() {
        return;
    }
    let mut painter = painter.with_clip_rect(lane.intersect(painter.clip_rect()));
    painter.multiply_opacity(look.opacity);
    let tint = |amount| colors().lane.lerp_to_gamma(color, amount);
    let lit = look.selected || look.hovered;
    painter.rect(
        rect,
        CornerRadius::same(CORNER),
        tint(if lit { 0.24 } else { 0.16 }),
        Stroke::new(1.0, tint(if lit { 0.8 } else { 0.55 })),
        StrokeKind::Inside,
    );
    let title = Rect::from_min_size(rect.min, vec2(rect.width(), TITLE_HEIGHT));
    let corners = CornerRadius {
        nw: CORNER,
        ne: CORNER,
        ..CornerRadius::ZERO
    };
    let title_fill = tint(if lit { 0.5 } else { 0.38 });
    painter.rect_filled(title, corners, title_fill);
    if look.name {
        painter
            .with_clip_rect(title.shrink2(vec2(3.0, 0.0)).intersect(painter.clip_rect()))
            .text(
                // Stays in view while the beginning of the clip is not.
                pos2(visible.left() + 5.0, title.center().y),
                Align2::LEFT_CENTER,
                clip.name(),
                FontId::proportional(11.0),
                readable(colors().text, title_fill),
            );
    }
    let area = Rect::from_min_max(title.left_bottom(), rect.max).shrink2(vec2(1.0, 2.0));
    let columns = visible.x_range().shrink(1.0);
    match clip {
        ClipRef::Audio(clip) if look.waveform && !clip.missing => {
            paint_waveform(&painter, area, columns, scale, bpm, clip, tint(0.85));
        }
        ClipRef::Audio(_) => {}
        ClipRef::Midi(clip) => paint_notes(&painter, area, columns, scale, clip, color),
    }

    if look.selected {
        let outline = Stroke::new(2.0, colors().accent);
        let corners = CornerRadius::same(CORNER);
        painter.rect_stroke(rect, corners, outline, StrokeKind::Inside);
    }
    if matches!(clip, ClipRef::Audio(clip) if clip.missing) {
        // Next to the one of selected clips.
        let rect = if look.selected {
            rect.shrink(2.0)
        } else {
            rect
        };
        let outline = Stroke::new(1.5, colors().red);
        let corners = CornerRadius::same(CORNER);
        painter.rect_stroke(rect, corners, outline, StrokeKind::Inside);
    }
    if let Some(edge) = look.edge {
        let x = match edge {
            Edge::Left => rect.left()..=rect.left() + 4.0,
            Edge::Right => rect.right() - 4.0..=rect.right(),
        };
        let handle = Rect::from_x_y_ranges(x, rect.y_range());
        painter.rect_filled(handle, 2.0, colors().playhead);
    }
}

/// How opaque a note is. Even the quietest can be seen.
pub(crate) fn note_opacity(velocity: u8) -> f32 {
    0.35 + 0.65 * f32::from(velocity.min(MAX_VELOCITY)) / f32::from(MAX_VELOCITY)
}

/// Draws a small bar for each note, higher up for higher pitches.
fn paint_notes(
    painter: &Painter,
    area: Rect,
    columns: Rangef,
    scale: &Scale,
    clip: &MidiClip,
    color: Color32,
) {
    let notes = clip.notes.iter();
    let heard = notes.filter_map(|note| Some((note, clip.audible_part(note)?)));
    let pitches = || heard.clone().map(|(note, _)| f32::from(note.pitch));
    let (Some(lowest), Some(highest)) = (pitches().reduce(f32::min), pitches().reduce(f32::max))
    else {
        return;
    };
    let rows = (highest - lowest + 1.0).max(FEWEST_PITCHES);
    let row_height = area.height() / rows;
    // The middle of the pitches is in the middle of the clip.
    let top = (highest + lowest) / 2.0 + rows / 2.0;
    let height = row_height.clamp(1.5, 4.0);
    let mut bars = Mesh::default();
    for (note, (start, end)) in heard {
        let left = scale.x(clip.start_beat + start);
        // Leaves a gap to the next note.
        let right = (scale.x(clip.start_beat + end) - 1.0).max(left + 1.0);
        let (left, right) = (left.max(columns.min), right.min(columns.max));
        if left < right {
            let y = area.top() + (top - f32::from(note.pitch)) * row_height;
            let bar =
                Rect::from_center_size(pos2((left + right) / 2.0, y), vec2(right - left, height));
            let bar = bar.intersect(area);
            bars.add_colored_rect(bar, color.gamma_multiply(note_opacity(note.velocity)));
        }
    }
    painter.add(Shape::mesh(bars));
}

/// Draws the columns that are in view.
fn paint_waveform(
    painter: &Painter,
    area: Rect,
    columns: Rangef,
    scale: &Scale,
    bpm: f64,
    clip: &Clip,
    color: Color32,
) {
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
            waveform.add_colored_rect(bar, color);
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
    fn edges_can_be_grabbed_and_so_can_the_middle() {
        let rect = |width| Rect::from_min_size(pos2(100.0, 0.0), vec2(width, 50.0));
        let wide = |x| edge_at(rect(80.0), x);
        assert_eq!(
            (wide(100.0), wide(106.0)),
            (Some(Edge::Left), Some(Edge::Left))
        );
        assert_eq!((wide(108.0), wide(172.0)), (None, None));
        assert_eq!(wide(175.0), Some(Edge::Right));
        let narrow = |x| edge_at(rect(8.0), x);
        assert_eq!((narrow(101.0), narrow(104.0)), (Some(Edge::Left), None));
        assert_eq!(narrow(107.0), Some(Edge::Right));
    }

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
