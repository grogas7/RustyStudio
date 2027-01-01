//! Icons that are drawn rather than taken from a font, which would not match in size.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

use egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2,
};

/// Paints an icon around a place. It fits into a square with sides of twice the radius.
pub(crate) type Icon = fn(&Painter, Pos2, f32, Color32);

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

/// A crescent that opens towards the upper right.
pub(crate) fn moon(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    // A disc, and another one that covers a part of it.
    const OUTER: f32 = 0.92;
    const INNER: f32 = 0.7;
    const DISTANCE: f32 = 0.56;
    let along = (DISTANCE * DISTANCE + OUTER * OUTER - INNER * INNER) / (2.0 * DISTANCE);
    // Where their edges meet, seen from the middle of each.
    let outer = (along / OUTER).acos();
    let inner = ((along - DISTANCE) / INNER).acos();
    let covering = vec2(FRAC_PI_4.cos(), -FRAC_PI_4.sin()) * DISTANCE;
    let mut points = arc(
        [0.0, 0.0],
        OUTER,
        outer - FRAC_PI_4,
        TAU - outer - FRAC_PI_4,
    );
    let back = arc(
        covering.into(),
        INNER,
        TAU - inner - FRAC_PI_4,
        inner - FRAC_PI_4,
    );
    // The tips are in both of them.
    points.extend(&back[1..back.len() - 1]);
    outline(painter, center, radius, color, points);
}

pub(crate) fn sun(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let stroke = outline_stroke(radius, color);
    painter.circle_stroke(center, radius * 0.4, stroke);
    for ray in 0..8 {
        let angle = ray as f32 * FRAC_PI_4;
        let direction = vec2(angle.cos(), angle.sin()) * radius;
        painter.line_segment([center + direction * 0.68, center + direction], stroke);
    }
}

/// The palette of a painter, with a place for the thumb at the lower right and four blobs of colour.
pub(crate) fn palette(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    // From the bottom around the left side to the right, and back to the bottom around the thumb.
    let mut points = arc([0.0, 0.0], 0.95, FRAC_PI_2, TAU);
    points.extend(arc([0.45, 0.0], 0.5, 0.2, FRAC_PI_2));
    points.extend(arc([0.3, 0.68], 0.18, -FRAC_PI_2, -PI));
    points.extend(arc([0.0, 0.79], 0.16, 0.0, FRAC_PI_2 * 0.9));
    outline(painter, center, radius, color, points);
    for (x, y) in [(-0.52, -0.02), (-0.3, -0.48), (0.2, -0.54), (0.55, -0.16)] {
        painter.circle_filled(center + vec2(x, y) * radius, radius * 0.1, color);
    }
}

/// Points on a circle from one angle to another, as parts of the radius of an icon.
fn arc(middle: [f32; 2], radius: f32, from: f32, to: f32) -> Vec<Vec2> {
    const STEPS: u8 = 24;
    (0..=STEPS)
        .map(|step| {
            let angle = egui::lerp(from..=to, f32::from(step) / f32::from(STEPS));
            Vec2::from(middle) + vec2(angle.cos(), angle.sin()) * radius
        })
        .collect()
}

/// A closed line through points that are parts of the radius.
fn outline(painter: &Painter, center: Pos2, radius: f32, color: Color32, points: Vec<Vec2>) {
    let points = points.into_iter().map(|point| center + point * radius);
    let stroke = outline_stroke(radius, color);
    painter.add(Shape::closed_line(points.collect(), stroke));
}

fn outline_stroke(radius: f32, color: Color32) -> Stroke {
    Stroke::new(radius * 0.12, color)
}
