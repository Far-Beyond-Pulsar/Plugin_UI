//! A path's line, drawn with GPUI.
//!
//! GPUI strokes with pointed corners and flat ends only. The game's corners are
//! round, so the line is stroked from corner to corner with a dot on each. Where
//! parts of a translucent line meet, the designer blends them twice; the game
//! does not.

// By name: `gpui::*` has a `test` that would shadow the one the tests below use.
use gpui::{px, PathBuilder, Window};

use crate::display::PathFill;
use crate::model::Vec2;
use crate::path::{Line, LinePoint, Path};

use super::paint::{background, dot, hsla, Surface};

/// How far a flattened curve may be from the exact one, in canvas pixels.
const TOLERANCE: f32 = 0.2;
/// The parts of its length a gradient along the path is drawn in.
const STEPS: f32 = 48.0;
/// The cosine of the sharpest turn that is still part of a curve.
const SMOOTH: f32 = 0.95;

pub(super) struct Stroke<'a> {
    pub path: &'a Path,
    pub width: f32,
    pub round: bool,
    pub trim: &'a [(f32, f32)],
    pub fill: &'a PathFill,
}

/// A part of the line that is stroked in one go.
struct Run {
    points: Vec<Vec2>,
    /// How far along the path its middle is, from 0 to 1.
    along: f32,
}

impl Stroke<'_> {
    pub fn paint(&self, surface: &Surface, window: &mut Window) {
        let k = surface.scale;
        let line = self.path.flatten(TOLERANCE / k.max(1.0e-3));
        let length = line.length.max(1.0e-6);
        let line = line.trimmed(self.trim);
        let (runs, dots) = runs(&line, length, self.round, self.gradient());
        let width = (self.width * k).max(0.5);
        for run in runs {
            let mut stroke = PathBuilder::stroke(px(width));
            stroke.move_to(surface.point(run.points[0]));
            for p in &run.points[1..] {
                stroke.line_to(surface.point(*p));
            }
            if let Ok(path) = stroke.build() {
                let fill = match self.fill {
                    PathFill::Box(fill) => background(*fill),
                    PathFill::Along { .. } => hsla(self.fill.along(run.along)).into(),
                };
                window.paint_path(path, fill);
            }
        }
        for (at, along) in dots {
            let color = hsla(self.fill.along(along));
            dot(window, surface.point(at), width, color);
        }
    }

    fn gradient(&self) -> bool {
        matches!(self.fill, PathFill::Along { .. })
    }
}

/// The parts of `line` between its corners, and cut into even steps of the
/// length for a gradient along it; and where the round dots go.
fn runs(line: &Line, length: f32, round: bool, gradient: bool) -> (Vec<Run>, Vec<(Vec2, f32)>) {
    let (mut runs, mut dots) = (Vec::new(), Vec::new());
    let mut points: Vec<LinePoint> = Vec::new();
    let mut end = |points: &mut Vec<LinePoint>, next: Option<LinePoint>| {
        if let (Some(first), Some(last)) = (points.first(), points.last()) {
            if points.len() > 1 {
                runs.push(Run {
                    points: points.iter().map(|p| p.at).collect(),
                    along: (first.along + last.along) * 0.5 / length,
                });
            }
        }
        points.clear();
        points.extend(next);
    };
    for (index, point) in line.points.iter().enumerate() {
        if let (true, Some(last)) = (gradient, points.last().copied()) {
            // Long straight pieces are cut too.
            let step = |along: f32| (along / length * STEPS).floor();
            let mut from = last;
            while step(point.along) > step(from.along) {
                let along = (step(from.along) + 1.0) * length / STEPS;
                let t = (along - from.along) / (point.along - from.along).max(1.0e-6);
                let cut = LinePoint {
                    at: from.at + (point.at - from.at) * t,
                    along,
                    joined: true,
                    end: false,
                };
                points.push(cut);
                end(&mut points, Some(cut));
                from = cut;
            }
        }
        points.push(*point);
        if point.end && round {
            dots.push((point.at, point.along / length));
        }
        if !point.joined {
            end(&mut points, None);
        } else if let Some(before) = index.checked_sub(1).map(|i| &line.points[i]) {
            let next = line.points.get(index + 1);
            if before.joined && next.is_some_and(|next| is_corner(before.at, point.at, next.at)) {
                dots.push((point.at, point.along / length));
                end(&mut points, Some(*point));
            }
        }
    }
    (runs, dots)
}

fn is_corner(before: Vec2, at: Vec2, after: Vec2) -> bool {
    let (a, b) = (at - before, after - at);
    let long = a.x.hypot(a.y) * b.x.hypot(b.y);
    long > 0.0 && a.x * b.x + a.y * b.y < SMOOTH * long
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str, gradient: bool) -> (Vec<Run>, usize) {
        let line = Path::parse(text).unwrap().flatten(0.1);
        let (runs, dots) = runs(&line, line.length, true, gradient);
        (runs, dots.len())
    }

    #[test]
    fn a_line_is_cut_at_its_corners() {
        let (runs, dots) = split("M 0 0 L 100 0 L 100 100", false);
        assert_eq!((runs.len(), dots), (2, 3));
        // A curve is one part, with a dot at each end.
        let (runs, dots) = split("M 0 0 C 0 50 100 50 100 0", false);
        assert_eq!((runs.len(), dots), (1, 2));
        let (runs, _) = split("M 0 0 L 10 0 M 50 0 L 60 0", false);
        assert_eq!(runs.len(), 2, "nothing joins two contours");
    }

    #[test]
    fn a_gradient_is_drawn_in_even_steps() {
        let (runs, _) = split("M 0 0 L 480 0", true);
        assert!((48..=49).contains(&runs.len()), "{}", runs.len());
        assert!(runs.windows(2).all(|r| r[0].along < r[1].along));
        let ends: Vec<_> = runs.iter().map(|r| r.points[r.points.len() - 1]).collect();
        assert!((ends[0].x - 10.0).abs() < 1e-2, "{:?}", ends[0]);
    }
}
