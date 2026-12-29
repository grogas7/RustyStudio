//! Icons that are drawn rather than taken from a font, which would not match in size.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2, vec2};

/// Fits into a square with sides of twice `radius`, like all icons.
pub(crate) fn play(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let points = vec![
        center + vec2(-radius * 0.7, -radius),
        center + vec2(radius, 0.0),
        center + vec2(-radius * 0.7, radius),
    ];
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

pub(crate) fn pause(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    for side in [-1.0, 1.0] {
        let bar = Rect::from_center_size(
            center + vec2(side * radius * 0.5, 0.0),
            vec2(radius * 0.55, radius * 2.0),
        );
        painter.rect_filled(bar, 1.0, color);
    }
}

pub(crate) fn stop(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let square = Rect::from_center_size(center, vec2(radius, radius) * 1.8);
    painter.rect_filled(square, 1.0, color);
}

pub(crate) fn record(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    painter.circle_filled(center, radius * 0.9, color);
}

/// Two arrows that follow each other.
pub(crate) fn repeat(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let track = Rect::from_center_size(center, vec2(radius * 2.4, radius * 1.4));
    let corners = CornerRadius::same((radius * 0.7) as u8);
    let stroke = Stroke::new(1.5, color);
    painter.rect_stroke(track, corners, stroke, StrokeKind::Middle);
    let size = radius * 0.6;
    for (y, direction) in [(track.top(), 1.0), (track.bottom(), -1.0)] {
        let tip = pos2(center.x + direction * size, y);
        let points = vec![
            tip,
            tip + vec2(-direction * size * 1.4, -size),
            tip + vec2(-direction * size * 1.4, size),
        ];
        painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
    }
}

/// An arrow that turns back to the left.
pub(crate) fn undo(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    turning_arrow(painter, center, radius, color, 1.0);
}

/// An arrow that turns to the right.
pub(crate) fn redo(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    turning_arrow(painter, center, radius, color, -1.0);
}

/// Points to the left if `side` is 1 and to the right if it is -1.
fn turning_arrow(painter: &Painter, center: Pos2, radius: f32, color: Color32, side: f32) {
    let at = |x: f32, y: f32| center + vec2(x * side, y) * radius;
    // Along the top, and back around a half circle on the other side.
    let mut line = vec![at(-0.5, -0.45)];
    line.extend((-6..=6).map(|step| {
        let angle = step as f32 / 6.0 * FRAC_PI_2;
        at(0.3 + 0.6 * angle.cos(), 0.15 + 0.6 * angle.sin())
    }));
    line.push(at(-0.5, 0.75));
    painter.add(Shape::line(line, Stroke::new(1.6, color)));
    let head = vec![at(-1.0, -0.45), at(-0.35, -0.95), at(-0.35, 0.05)];
    painter.add(Shape::convex_polygon(head, color, Stroke::NONE));
}

/// A loudspeaker, with sound waves if it is `on`.
pub(crate) fn speaker(painter: &Painter, center: Pos2, radius: f32, color: Color32, on: bool) {
    let left = center - vec2(radius * 0.5, 0.0);
    let magnet = Rect::from_center_size(
        left - vec2(radius * 0.35, 0.0),
        vec2(radius * 0.4, radius * 0.7),
    );
    painter.rect_filled(magnet, 0.0, color);
    let cone = vec![
        left + vec2(-radius * 0.2, -radius * 0.35),
        left + vec2(radius * 0.45, -radius * 0.85),
        left + vec2(radius * 0.45, radius * 0.85),
        left + vec2(-radius * 0.2, radius * 0.35),
    ];
    painter.add(Shape::convex_polygon(cone, color, Stroke::NONE));
    if !on {
        return;
    }
    for distance in [0.45, 0.95] {
        let arc = (-4..=4)
            .map(|step| {
                let angle = step as f32 / 4.0 * FRAC_PI_4 * 1.2;
                let around = left + vec2(radius * 0.45, 0.0);
                around + vec2(angle.cos(), angle.sin()) * radius * distance
            })
            .collect();
        painter.add(Shape::line(arc, Stroke::new(1.3, color)));
    }
}
