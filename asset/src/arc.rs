//! Where the parts of a ring progress are: the arcs its track and its fill
//! cover, one pair per segment.
//!
//! Angles are radians clockwise from the top. An arc is held as its middle and
//! half its aperture, which is what both painters (the editor's outline and the
//! game's shader) measure from.

use std::f32::consts::{PI, TAU};

/// Part of a circle: from `middle - half` to `middle + half`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arc {
    pub middle: f32,
    /// [`PI`] is the whole circle.
    pub half: f32,
}

impl Arc {
    pub const CIRCLE: Arc = Arc {
        middle: 0.0,
        half: PI,
    };

    /// Whether it is the whole circle: it has no ends.
    pub fn is_circle(&self) -> bool {
        self.half >= PI - 1.0e-4
    }

    /// Whether the direction `angle` is within the arc.
    pub fn contains(&self, angle: f32) -> bool {
        let away = angle - self.middle;
        (away - TAU * (away / TAU).round()).abs() <= self.half
    }
}

/// A ring progress's shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ring {
    /// Radius of the middle of the band.
    pub radius: f32,
    pub thickness: f32,
    /// Where it starts, in radians.
    pub start: f32,
    /// How far it goes round, in radians: a whole circle at most.
    pub sweep: f32,
    pub counter_clockwise: bool,
    /// How much is filled, 0 to 1.
    pub fraction: f32,
    /// 1 draws one unbroken band.
    pub segments: u32,
    /// Between two segments, in radians.
    pub gap: f32,
    pub round: bool,
}

/// One segment of a ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub track: Arc,
    /// `None` while nothing of it is filled.
    pub fill: Option<Arc>,
}

impl Ring {
    /// The segments, from the start on.
    pub fn segments(&self) -> Vec<Segment> {
        let sweep = self.sweep.clamp(0.0, TAU);
        if sweep <= 0.0 || self.thickness <= 0.0 || self.radius <= 0.0 {
            return Vec::new();
        }
        let closed = sweep >= TAU - 1.0e-4;
        let count = self.segments.max(1);
        let n = count as f32;
        // A closed ring has a gap after every segment, an open one between
        // them. The segments keep at least a tenth of the ring.
        let gaps = if closed && count > 1 { n } else { n - 1.0 };
        let gap = if gaps > 0.0 {
            self.gap.clamp(0.0, sweep * 0.9 / gaps)
        } else {
            0.0
        };
        let length = (sweep - gap * gaps) / n;
        // The gap of a closed ring is centred on the start.
        let first = if closed && count > 1 { gap * 0.5 } else { 0.0 };
        let filled = self.fraction.clamp(0.0, 1.0) * n;
        // Round ends stay within the sweep. An unbroken circle has no ends to
        // keep in: its fill's reach over where it starts, and meet when full.
        let cap = if self.round && !(closed && count == 1) {
            (self.thickness * 0.5 / self.radius).min(1.0).asin()
        } else {
            0.0
        }
        .min(length * 0.5);
        let arc = |from: f32, to: f32| {
            let middle = (from + to) * 0.5;
            Arc {
                middle: self.start
                    + if self.counter_clockwise {
                        -middle
                    } else {
                        middle
                    },
                half: (to - from) * 0.5,
            }
        };
        (0..count)
            .map(|index| {
                let from = first + index as f32 * (length + gap) + cap;
                let room = length - 2.0 * cap;
                let part = (filled - index as f32).clamp(0.0, 1.0);
                Segment {
                    track: arc(from, from + room),
                    fill: (part > 1.0e-4).then(|| arc(from, from + room * part)),
                }
            })
            .collect()
    }
}

/// The box around the band of `arc`, relative to the ring's centre:
/// `[left, top, right, bottom]`, down being positive.
pub fn bounds(arc: Arc, radius: f32, thickness: f32, round: bool) -> [f32; 4] {
    let half = thickness * 0.5;
    let outer = radius + half;
    if arc.is_circle() {
        return [-outer, -outer, outer, outer];
    }
    let mut found = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let mut add = |x: f32, y: f32, reach: f32| {
        found[0] = found[0].min(x - reach);
        found[1] = found[1].min(y - reach);
        found[2] = found[2].max(x + reach);
        found[3] = found[3].max(y + reach);
    };
    for angle in [arc.middle - arc.half, arc.middle + arc.half] {
        let (sin, cos) = angle.sin_cos();
        if round {
            add(sin * radius, -cos * radius, half);
        } else {
            let inner = (radius - half).max(0.0);
            add(sin * inner, -cos * inner, 0.0);
            add(sin * outer, -cos * outer, 0.0);
        }
    }
    for quarter in 0..4 {
        let angle = quarter as f32 * PI * 0.5;
        if arc.contains(angle) {
            let (sin, cos) = angle.sin_cos();
            add(sin * outer, -cos * outer, 0.0);
        }
    }
    found
}

/// The outline of the band of `arc` as closed polygons relative to the ring's
/// centre, for a painter that fills shapes: one, or the outer and the inner
/// circle (the other way round) of a whole one. `step` is the angle between
/// points.
pub fn outline(
    arc: Arc,
    radius: f32,
    thickness: f32,
    round: bool,
    step: f32,
) -> Vec<Vec<[f32; 2]>> {
    let half = thickness * 0.5;
    let (inner, outer) = ((radius - half).max(0.0), radius + half);
    let along = |radius: f32, from: f32, to: f32, centre: [f32; 2]| {
        let points = (((to - from).abs() / step.max(0.01)).ceil() as usize).max(1);
        (0..=points).map(move |i| {
            let (sin, cos) = (from + (to - from) * i as f32 / points as f32).sin_cos();
            [centre[0] + sin * radius, centre[1] - cos * radius]
        })
    };
    let middle = [0.0; 2];
    if arc.is_circle() {
        return vec![
            along(outer, 0.0, TAU, middle).collect(),
            along(inner, TAU, 0.0, middle).collect(),
        ];
    }
    let (from, to) = (arc.middle - arc.half, arc.middle + arc.half);
    let at = |angle: f32| [angle.sin() * radius, -angle.cos() * radius];
    let mut points: Vec<[f32; 2]> = along(outer, from, to, middle).collect();
    if round {
        points.extend(along(half, to, to + PI, at(to)));
    }
    points.extend(along(inner, to, from, middle));
    if round {
        points.extend(along(half, from + PI, from + TAU, at(from)));
    }
    vec![points]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring() -> Ring {
        Ring {
            radius: 50.0,
            thickness: 10.0,
            start: 0.0,
            sweep: TAU,
            counter_clockwise: false,
            fraction: 0.25,
            segments: 1,
            gap: 0.0,
            round: false,
        }
    }

    fn ends(arc: Arc) -> [f32; 2] {
        [arc.middle - arc.half, arc.middle + arc.half].map(f32::to_degrees)
    }

    fn near(a: [f32; 2], b: [f32; 2]) {
        assert!(
            (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01,
            "{a:?} is not {b:?}"
        );
    }

    #[test]
    fn a_quarter_fills_the_first_quarter_either_way() {
        let [one] = ring().segments()[..] else {
            panic!("one band")
        };
        assert!(one.track.is_circle());
        near(ends(one.fill.unwrap()), [0.0, 90.0]);
        let other = Ring {
            counter_clockwise: true,
            start: PI,
            ..ring()
        };
        near(ends(other.segments()[0].fill.unwrap()), [90.0, 180.0]);
    }

    #[test]
    fn empty_and_full_have_no_seam() {
        let at = |fraction, round| {
            Ring {
                fraction,
                round,
                ..ring()
            }
            .segments()[0]
                .fill
        };
        for round in [false, true] {
            assert_eq!(at(0.0, round), None);
            assert!(at(1.0, round).unwrap().is_circle());
            assert!(!at(0.99, round).unwrap().is_circle());
        }
    }

    #[test]
    fn segments_fill_one_after_the_other() {
        let four = Ring {
            segments: 4,
            gap: 10f32.to_radians(),
            fraction: 0.625,
            ..ring()
        }
        .segments();
        near(ends(four[0].track), [5.0, 85.0]);
        near(ends(four[3].track), [275.0, 355.0]);
        assert_eq!(four[0].fill, Some(four[0].track));
        assert_eq!(four[1].fill, Some(four[1].track));
        near(ends(four[2].fill.unwrap()), [185.0, 225.0]);
        assert_eq!(four[3].fill, None);

        // An open ring starts and ends with a segment.
        let open = Ring {
            segments: 3,
            gap: 15f32.to_radians(),
            sweep: PI,
            ..ring()
        }
        .segments();
        near(ends(open[0].track), [0.0, 50.0]);
        near(ends(open[2].track), [130.0, 180.0]);
        // A gap that leaves no room still leaves the segments.
        let crowded = Ring {
            segments: 100,
            gap: 1.0,
            ..ring()
        };
        assert!(crowded.segments().iter().all(|s| s.track.half > 0.0));
    }

    #[test]
    fn round_ends_stay_within_the_sweep() {
        let half = Ring {
            round: true,
            sweep: PI,
            fraction: 1.0,
            ..ring()
        }
        .segments()[0];
        let [_, top, right, bottom] = bounds(half.track, 50.0, 10.0, true);
        assert!((right - 55.0).abs() < 0.01);
        // The caps touch the vertical line the sweep ends on.
        assert!(
            (top + (50.0 * half.track.half.sin() + 5.0)).abs() < 0.01,
            "{top}"
        );
        assert!((bottom + top).abs() < 0.01);
        let left = bounds(half.track, 50.0, 10.0, true)[0];
        assert!(left.abs() < 0.01, "{left}");
    }

    #[test]
    fn bounds_and_outlines_agree() {
        for round in [false, true] {
            for fraction in [0.1, 0.4, 0.8, 1.0] {
                let ring = Ring {
                    round,
                    fraction,
                    start: 0.7,
                    ..ring()
                };
                let fill = ring.segments()[0].fill.unwrap();
                let mut found = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
                for [x, y] in outline(fill, 50.0, 10.0, round, 0.01).concat() {
                    found = [
                        found[0].min(x),
                        found[1].min(y),
                        found[2].max(x),
                        found[3].max(y),
                    ];
                }
                let exact = bounds(fill, 50.0, 10.0, round);
                for (a, b) in found.iter().zip(exact) {
                    assert!((a - b).abs() < 0.05, "{found:?} {exact:?}");
                }
            }
        }
    }
}
