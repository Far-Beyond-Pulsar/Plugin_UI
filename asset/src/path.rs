//! Vector paths: the points of a path widget, and the line they make.
//!
//! A path is stored as SVG path data (`M 0 40 C 30 0 70 80 100 40`), so one drawn
//! in another program can be pasted in. Read, it is contours of [`Anchor`]s, each
//! with two control points: every segment is a cubic Bézier. [`Path::flatten`]
//! turns it into a [`Line`] of short straight pieces that knows how far along it
//! each point is, which is what trimming, a gradient along the path and a widget
//! that follows it go by.

use crate::display::rotation_pivot;
use crate::model::geom::{Affine, Rect, Vec2};
use crate::model::schema::Kind;
use crate::resolve::ResolvedNode;

/// The most straight pieces one curve becomes.
const MAX_PIECES: f32 = 128.0;
/// The most anchors read from one path: more than any drawing needs, and few
/// enough that a broken file cannot stall a frame.
pub const MAX_ANCHORS: usize = 4096;

/// A point the path goes through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub at: Vec2,
    /// The control point of the curve that arrives here; `at` for a straight one.
    pub before: Vec2,
    /// The control point of the curve that leaves here.
    pub after: Vec2,
}

impl Anchor {
    pub fn corner(at: Vec2) -> Self {
        Self {
            at,
            before: at,
            after: at,
        }
    }
}

/// One unbroken piece of a path.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contour {
    pub anchors: Vec<Anchor>,
    /// The last anchor is joined to the first.
    pub closed: bool,
}

impl Contour {
    /// Its curves, each as the anchors it goes between.
    pub fn curves(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let count = self.anchors.len();
        let joined = if self.closed { count } else { count.max(1) - 1 };
        (0..joined).map(move |i| (i, (i + 1) % count))
    }
}

/// One of the points of an anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The point itself.
    At,
    Before,
    After,
}

/// An anchor of a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorId {
    pub contour: usize,
    pub anchor: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    pub contours: Vec<Contour>,
}

/// Where in path data the reading stopped, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadPath(pub usize);

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn skip(&mut self) {
        let rest = &self.text[self.at..];
        self.at += rest.len() - rest.trim_start_matches([' ', ',', '\t', '\n', '\r']).len();
    }

    fn peek(&mut self) -> Option<char> {
        self.skip();
        self.text[self.at..].chars().next()
    }

    fn number(&mut self) -> Result<f32, BadPath> {
        self.skip();
        let bytes = self.text.as_bytes();
        let start = self.at;
        let mut end = start;
        let (mut dot, mut exponent) = (false, false);
        while let Some(&c) = bytes.get(end) {
            let after_e = end > start && matches!(bytes[end - 1], b'e' | b'E');
            match c {
                b'0'..=b'9' => {}
                b'+' | b'-' if end == start || after_e => {}
                b'.' if !dot && !exponent => dot = true,
                b'e' | b'E' if !exponent && end > start => exponent = true,
                _ => break,
            }
            end += 1;
        }
        let number = self.text[start..end].parse::<f32>().ok();
        self.at = end;
        number
            .filter(|n| n.is_finite() && n.abs() <= 1.0e6)
            .ok_or(BadPath(start))
    }

    /// The flag of an arc: one digit, which nothing need separate from the next.
    fn flag(&mut self) -> Result<bool, BadPath> {
        let digit = self.peek();
        let flag = match digit {
            Some('0') => false,
            Some('1') => true,
            _ => return Err(BadPath(self.at)),
        };
        self.at += 1;
        Ok(flag)
    }

    fn point(&mut self, from: Vec2) -> Result<Vec2, BadPath> {
        Ok(from + Vec2::new(self.number()?, self.number()?))
    }
}

impl Path {
    /// Read SVG path data. All its commands are understood; an arc becomes
    /// curves.
    pub fn parse(text: &str) -> Result<Self, BadPath> {
        let mut read = Reader { text, at: 0 };
        let mut path = Self::default();
        let mut command = None;
        let mut here = Vec2::ZERO;
        let mut anchors = 0;
        while let Some(next) = read.peek() {
            if next.is_ascii_alphabetic() {
                command = Some(next);
                read.at += 1;
            } else if matches!(command, None | Some('Z' | 'z')) {
                return Err(BadPath(read.at));
            }
            let started = read.at;
            let Some(letter) = command else { break };
            let from = if letter.is_ascii_lowercase() {
                here
            } else {
                Vec2::ZERO
            };
            let upper = letter.to_ascii_uppercase();
            if upper == 'M' {
                here = read.point(from)?;
                path.contours.push(Contour {
                    anchors: vec![Anchor::corner(here)],
                    closed: false,
                });
                // More points after a move are lines.
                command = Some(if letter == 'm' { 'l' } else { 'L' });
                anchors += 1;
                continue;
            }
            if path.contours.is_empty() {
                return Err(BadPath(started.saturating_sub(1)));
            }
            // Drawing on after a closed contour starts another where it began.
            if upper != 'Z' && path.contours.last().is_some_and(|c| c.closed) {
                path.contours.push(Contour {
                    anchors: vec![Anchor::corner(here)],
                    closed: false,
                });
            }
            let Some(contour) = path.contours.last_mut() else {
                break;
            };
            let last = contour.anchors.len() - 1;
            // The control point a smooth curve carries on with.
            let mirrored = here + here - contour.anchors[last].before;
            match upper {
                'L' => {
                    here = read.point(from)?;
                    contour.anchors.push(Anchor::corner(here));
                }
                'H' => {
                    here.x = from.x + read.number()?;
                    contour.anchors.push(Anchor::corner(here));
                }
                'V' => {
                    here.y = from.y + read.number()?;
                    contour.anchors.push(Anchor::corner(here));
                }
                'C' | 'S' => {
                    let after = if upper == 'C' {
                        read.point(from)?
                    } else {
                        mirrored
                    };
                    let before = read.point(from)?;
                    here = read.point(from)?;
                    contour.anchors[last].after = after;
                    contour.anchors.push(Anchor {
                        at: here,
                        before,
                        after: here,
                    });
                }
                'Q' | 'T' => {
                    let start = here;
                    let control = if upper == 'Q' {
                        read.point(from)?
                    } else {
                        // `before` is two thirds of the way to the quadratic's point.
                        start + (mirrored - start) * 1.5
                    };
                    here = read.point(from)?;
                    contour.anchors[last].after = start + (control - start) * (2.0 / 3.0);
                    contour.anchors.push(Anchor {
                        at: here,
                        before: here + (control - here) * (2.0 / 3.0),
                        after: here,
                    });
                }
                'A' => {
                    let radii = Vec2::new(read.number()?.abs(), read.number()?.abs());
                    let turn = read.number()?;
                    let (large, sweep) = (read.flag()?, read.flag()?);
                    let to = read.point(from)?;
                    add_arc(contour, radii, turn, large, sweep, to);
                    here = to;
                }
                'Z' => {
                    contour.closed = true;
                    here = contour.anchors[0].at;
                    // A path drawn back to its start has that point once.
                    if last > 0 && contour.anchors[last].at == here {
                        let end = contour.anchors.pop();
                        contour.anchors[0].before = end.map_or(here, |e| e.before);
                    }
                }
                _ => return Err(BadPath(started - 1)),
            }
            anchors += 1;
            if anchors > MAX_ANCHORS {
                return Err(BadPath(read.at));
            }
        }
        Ok(path)
    }

    /// As path data, to a hundredth of a unit.
    pub fn to_text(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let number = |v: f32| (v * 100.0).round() / 100.0 + 0.0;
        let point = |p: Vec2| format!("{} {}", number(p.x), number(p.y));
        for contour in &self.contours {
            let Some(first) = contour.anchors.first() else {
                continue;
            };
            let gap = if out.is_empty() { "" } else { " " };
            let _ = write!(out, "{gap}M {}", point(first.at));
            for (from, to) in contour.curves() {
                let (a, b) = (contour.anchors[from], contour.anchors[to]);
                let straight = a.after == a.at && b.before == b.at;
                let back = contour.closed && to == 0;
                if straight && !back {
                    let _ = write!(out, " L {}", point(b.at));
                } else if !straight {
                    let (c, d) = (point(a.after), point(b.before));
                    let _ = write!(out, " C {c} {d} {}", point(b.at));
                }
            }
            if contour.closed {
                out.push_str(" Z");
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.contours.iter().all(|c| c.anchors.len() < 2)
    }

    /// Every point of it, moved by `place`. Affine moves keep the curves exact.
    pub fn mapped(&self, place: impl Fn(Vec2) -> Vec2) -> Self {
        let mut out = self.clone();
        for anchor in out.contours.iter_mut().flat_map(|c| &mut c.anchors) {
            *anchor = Anchor {
                at: place(anchor.at),
                before: place(anchor.before),
                after: place(anchor.after),
            };
        }
        out
    }

    /// The box around the path itself, without the width it is drawn with.
    pub fn bounds(&self) -> Option<Rect> {
        let mut found: Option<(Vec2, Vec2)> = None;
        let mut add = |p: Vec2| {
            let (low, high) = found.get_or_insert((p, p));
            *low = Vec2::new(low.x.min(p.x), low.y.min(p.y));
            *high = Vec2::new(high.x.max(p.x), high.y.max(p.y));
        };
        for contour in &self.contours {
            contour.anchors.iter().for_each(|a| add(a.at));
            for (from, to) in contour.curves() {
                let curve = Curve::new(&contour.anchors[from], &contour.anchors[to]);
                for axis in [|p: Vec2| p.x, |p: Vec2| p.y] {
                    for t in curve.turns(axis) {
                        add(curve.at(t));
                    }
                }
            }
        }
        found.map(|(low, high)| Rect::from_corners(low, high))
    }

    /// The path as straight pieces nowhere further than `tolerance` from it.
    pub fn flatten(&self, tolerance: f32) -> Line {
        let mut line = Line::default();
        for contour in self.contours.iter().filter(|c| c.anchors.len() > 1) {
            let first = line.points.len();
            let mut push = |at: Vec2| {
                if let Some(last) = line.points.get(first..).and_then(<[LinePoint]>::last) {
                    line.length += distance(last.at, at);
                }
                line.points.push(LinePoint {
                    at,
                    along: line.length,
                    joined: true,
                    end: false,
                });
            };
            push(contour.anchors[0].at);
            for (from, to) in contour.curves() {
                let curve = Curve::new(&contour.anchors[from], &contour.anchors[to]);
                let pieces = curve.pieces(tolerance);
                (1..=pieces).for_each(|i| push(curve.at(i as f32 / pieces as f32)));
            }
            if let Some(last) = line.points.last_mut() {
                last.joined = false;
                last.end = !contour.closed;
            }
            line.points[first].end = !contour.closed;
        }
        line
    }
}

// ── Editing ────────────────────────────────────────────────────────────────

impl Path {
    pub fn anchor(&self, id: AnchorId) -> Option<&Anchor> {
        self.contours.get(id.contour)?.anchors.get(id.anchor)
    }

    fn anchor_mut(&mut self, id: AnchorId) -> Option<&mut Anchor> {
        self.contours
            .get_mut(id.contour)?
            .anchors
            .get_mut(id.anchor)
    }

    pub fn anchors(&self) -> impl Iterator<Item = (AnchorId, &Anchor)> + '_ {
        self.contours.iter().enumerate().flat_map(|(contour, c)| {
            let anchors = c.anchors.iter().enumerate();
            anchors.map(move |(anchor, a)| (AnchorId { contour, anchor }, a))
        })
    }

    /// Move one point to `to`. An anchor takes its control points along. A control
    /// point turns the other one with it where the path went straight through the
    /// anchor, unless `alone`.
    pub fn drag(&mut self, id: AnchorId, part: Part, to: Vec2, alone: bool) {
        let Some(anchor) = self.anchor_mut(id) else {
            return;
        };
        let at = anchor.at;
        let (this, other) = match part {
            Part::At => {
                let by = to - at;
                *anchor = Anchor {
                    at: to,
                    before: anchor.before + by,
                    after: anchor.after + by,
                };
                return;
            }
            Part::Before => (&mut anchor.before, &mut anchor.after),
            Part::After => (&mut anchor.after, &mut anchor.before),
        };
        let (was, across) = (distance(at, *this), distance(at, *other));
        let (a, b) = (*this - at, *other - at);
        // Opposite, within about a degree.
        let smooth = was * across > 0.0 && a.x * b.x + a.y * b.y < -0.9998 * was * across;
        *this = to;
        let now = distance(at, to);
        if smooth && !alone && now > 0.0 {
            *other = at - (to - at) * (across / now);
        }
    }

    /// Bend the path at an anchor: its control points to `to` and as far on the
    /// other side.
    pub fn bend(&mut self, id: AnchorId, to: Vec2) {
        if let Some(anchor) = self.anchor_mut(id) {
            anchor.after = to;
            anchor.before = anchor.at * 2.0 - to;
        }
    }

    /// Where the path comes nearest to `p`: the anchor the curve there starts
    /// at, how far along that curve, and how far it is from `p`.
    pub fn nearest(&self, p: Vec2) -> Option<(AnchorId, f32, f32)> {
        let mut found: Option<(AnchorId, f32, f32)> = None;
        for (contour, c) in self.contours.iter().enumerate() {
            for (from, to) in c.curves() {
                let curve = Curve::new(&c.anchors[from], &c.anchors[to]);
                let (t, far) = curve.nearest(p);
                if found.is_none_or(|(_, _, best)| far < best) {
                    let anchor = from;
                    found = Some((AnchorId { contour, anchor }, t, far));
                }
            }
        }
        found
    }

    /// Add an anchor `t` of the way along the curve that starts at `id`, which
    /// keeps its shape. Gives the new anchor.
    pub fn insert(&mut self, id: AnchorId, t: f32) -> Option<AnchorId> {
        let contour = self.contours.get_mut(id.contour)?;
        let (from, to) = contour.curves().find(|(from, _)| *from == id.anchor)?;
        let curve = Curve::new(&contour.anchors[from], &contour.anchors[to]);
        let straight = curve.is_straight();
        let (first, last) = curve.split(t);
        let added = if straight {
            Anchor::corner(first.0[3])
        } else {
            contour.anchors[from].after = first.0[1];
            contour.anchors[to].before = last.0[2];
            Anchor {
                at: first.0[3],
                before: first.0[2],
                after: last.0[1],
            }
        };
        contour.anchors.insert(from + 1, added);
        Some(AnchorId {
            anchor: from + 1,
            ..id
        })
    }

    /// Take an anchor out. A contour of one point goes too, but never the last
    /// line of the path: whether it was taken out.
    pub fn remove(&mut self, id: AnchorId) -> bool {
        let mut left = self.clone();
        let Some(contour) = left.contours.get_mut(id.contour) else {
            return false;
        };
        if id.anchor >= contour.anchors.len() {
            return false;
        }
        contour.anchors.remove(id.anchor);
        if contour.anchors.len() < 2 {
            left.contours.remove(id.contour);
        }
        if left.is_empty() {
            return false;
        }
        *self = left;
        true
    }
}

fn distance(a: Vec2, b: Vec2) -> f32 {
    (b.x - a.x).hypot(b.y - a.y)
}

fn between(a: Vec2, b: Vec2, t: f32) -> Vec2 {
    a + (b - a) * t
}

/// A cubic Bézier.
#[derive(Clone, Copy)]
pub struct Curve([Vec2; 4]);

impl Curve {
    pub fn new(from: &Anchor, to: &Anchor) -> Self {
        Self([from.at, from.after, to.before, to.at])
    }

    pub fn at(&self, t: f32) -> Vec2 {
        self.split(t).0 .0[3]
    }

    /// The two parts either side of `t`.
    pub fn split(&self, t: f32) -> (Self, Self) {
        let [a, b, c, d] = self.0;
        let (ab, bc, cd) = (between(a, b, t), between(b, c, t), between(c, d, t));
        let (abc, bcd) = (between(ab, bc, t), between(bc, cd, t));
        let middle = between(abc, bcd, t);
        (Self([a, ab, abc, middle]), Self([middle, bcd, cd, d]))
    }

    /// How far along it the point nearest to `p` is, and how far that is from `p`.
    fn nearest(&self, p: Vec2) -> (f32, f32) {
        const STEPS: usize = 32;
        let far = |t: f32| distance(self.at(t), p);
        let mut best = (0.0, f32::INFINITY);
        for i in 0..=STEPS {
            let t = i as f32 / STEPS as f32;
            if far(t) < best.1 {
                best = (t, far(t));
            }
        }
        let mut step = 0.5 / STEPS as f32;
        while step > 1.0e-4 {
            for t in [best.0 - step, best.0 + step] {
                if (0.0..=1.0).contains(&t) && far(t) < best.1 {
                    best = (t, far(t));
                }
            }
            step *= 0.5;
        }
        best
    }

    fn is_straight(&self) -> bool {
        self.0[0] == self.0[1] && self.0[2] == self.0[3]
    }

    /// How many equal steps keep the chords within `tolerance` (Wang's formula).
    fn pieces(&self, tolerance: f32) -> usize {
        if self.is_straight() {
            return 1;
        }
        let [a, b, c, d] = self.0;
        let bend = distance(a + c, b * 2.0).max(distance(b + d, c * 2.0));
        let steps = (0.75 * bend / tolerance.max(1.0e-4)).sqrt().ceil();
        steps.clamp(1.0, MAX_PIECES) as usize
    }

    /// Where it turns back along one axis, for its box.
    fn turns(&self, axis: fn(Vec2) -> f32) -> Vec<f32> {
        let [a, b, c, d] = self.0.map(axis);
        let (p, q, r) = (d - a + 3.0 * (b - c), 2.0 * (a - 2.0 * b + c), b - a);
        let found = if p.abs() < 1.0e-6 {
            [-r / q, f32::NAN]
        } else {
            let root = (q * q - 4.0 * p * r).sqrt();
            [(-q + root) / (2.0 * p), (-q - root) / (2.0 * p)]
        };
        found.into_iter().filter(|t| *t > 0.0 && *t < 1.0).collect()
    }
}

/// An elliptical arc from the contour's end to `to`, as curves (the SVG
/// specification's conversion to a centre).
fn add_arc(contour: &mut Contour, radii: Vec2, degrees: f32, large: bool, sweep: bool, to: Vec2) {
    use std::f32::consts::{FRAC_PI_2, TAU};
    let last = contour.anchors.len() - 1;
    let from = contour.anchors[last].at;
    if radii.x < 1.0e-6 || radii.y < 1.0e-6 || from == to {
        contour.anchors.push(Anchor::corner(to));
        return;
    }
    let (sin, cos) = degrees.to_radians().sin_cos();
    let half = (from - to) * 0.5;
    // In the ellipse's own axes, scaled so that it is the unit circle.
    let turned = Vec2::new(cos * half.x + sin * half.y, cos * half.y - sin * half.x);
    let grow = ((turned.x / radii.x).powi(2) + (turned.y / radii.y).powi(2)).max(1.0);
    let (rx, ry) = (radii.x * grow.sqrt(), radii.y * grow.sqrt());
    let unit = Vec2::new(turned.x / rx, turned.y / ry);
    let off = ((1.0 / (unit.x * unit.x + unit.y * unit.y) - 1.0).max(0.0)).sqrt();
    let off = if large == sweep { -off } else { off };
    let centre = Vec2::new(unit.y * off, -unit.x * off);
    let place = |p: Vec2| {
        let (x, y) = (p.x * rx, p.y * ry);
        Vec2::new(cos * x - sin * y, sin * x + cos * y) + (from + to) * 0.5
    };
    let start = (unit.y - centre.y).atan2(unit.x - centre.x);
    let end = (-unit.y - centre.y).atan2(-unit.x - centre.x);
    let mut round = (end - start).rem_euclid(TAU);
    if !sweep {
        round -= TAU;
    }
    let pieces = (round.abs() / FRAC_PI_2 - 1.0e-3).ceil().max(1.0);
    let step = round / pieces;
    let reach = 4.0 / 3.0 * (step * 0.25).tan();
    for i in 0..pieces as usize {
        let (s0, c0) = (start + step * i as f32).sin_cos();
        let (s1, c1) = (start + step * (i + 1) as f32).sin_cos();
        let after = Vec2::new(c0 - reach * s0, s0 + reach * c0);
        let before = Vec2::new(c1 + reach * s1, s1 - reach * c1);
        if let Some(anchor) = contour.anchors.last_mut() {
            anchor.after = place(centre + after);
        }
        let at = if i + 1 == pieces as usize {
            to
        } else {
            place(centre + Vec2::new(c1, s1))
        };
        contour.anchors.push(Anchor {
            at,
            before: place(centre + before),
            after: at,
        });
    }
}

/// A point of a flattened path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinePoint {
    pub at: Vec2,
    /// How far along the path it is.
    pub along: f32,
    /// A straight piece leads from here to the next point.
    pub joined: bool,
    /// The line ends here: it has a cap.
    pub end: bool,
}

/// A path as straight pieces.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub points: Vec<LinePoint>,
    pub length: f32,
}

impl Line {
    /// Its pieces, each with the point it starts at and the one it ends at.
    pub fn pieces(&self) -> impl Iterator<Item = (LinePoint, LinePoint)> + '_ {
        let pairs = self.points.windows(2).map(|p| (p[0], p[1]));
        pairs.filter(|(from, _)| from.joined)
    }

    /// The point at `fraction` of the length and the direction there, in
    /// radians clockwise from the right.
    pub fn at(&self, fraction: f32) -> Option<(Vec2, f32)> {
        let along = fraction.clamp(0.0, 1.0) * self.length;
        let real = self.pieces().filter(|(a, b)| b.along > a.along);
        let mut found = None;
        for (a, b) in real {
            let t = ((along - a.along) / (b.along - a.along)).clamp(0.0, 1.0);
            let direction = (b.at.y - a.at.y).atan2(b.at.x - a.at.x);
            found = Some((between(a.at, b.at, t), direction));
            if along <= b.along {
                break;
            }
        }
        found
    }

    /// Only what lies in `ranges` of the length, each a start and an end. The
    /// points keep how far along the whole path they are.
    pub fn trimmed(&self, ranges: &[(f32, f32)]) -> Self {
        let mut out = Self {
            points: Vec::new(),
            length: self.length,
        };
        // Going round a closed path, the two ends meet where it starts.
        let round =
            ranges.first().is_some_and(|r| r.0 <= 0.0) && ranges.last().is_some_and(|r| r.1 >= 1.0);
        for (from, to) in ranges {
            let (from, to) = (from * self.length, to * self.length);
            let mut open = false;
            for (a, b) in self.pieces().filter(|(a, b)| b.along > a.along) {
                let (start, end) = (a.along.max(from), b.along.min(to));
                if start >= end {
                    open = false;
                    continue;
                }
                let on = |along: f32| {
                    let t = (along - a.along) / (b.along - a.along);
                    LinePoint {
                        at: between(a.at, b.at, t),
                        along,
                        joined: false,
                        end: true,
                    }
                };
                // A piece carries on from the last one unless the path broke off.
                let carries_on = open
                    && start == a.along
                    && out.points.last().is_some_and(|p| p.at == a.at && !p.joined);
                if carries_on {
                    if let Some(last) = out.points.last_mut() {
                        last.joined = true;
                        last.end = false;
                    }
                } else {
                    out.points.push(LinePoint {
                        joined: true,
                        end: a.end || (start == from && !(round && from <= 0.0)),
                        ..on(start)
                    });
                }
                let cut = end == to && !(round && to >= self.length);
                out.points.push(LinePoint {
                    end: cut || b.end,
                    ..on(end)
                });
                open = true;
            }
        }
        out
    }

    /// How far `p` is from the line.
    pub fn distance(&self, p: Vec2) -> f32 {
        self.nearest(p).map_or(f32::INFINITY, |(far, _)| far)
    }

    /// How far `p` is from the line, and how far along the nearest point is.
    pub fn nearest(&self, p: Vec2) -> Option<(f32, f32)> {
        let found = self.pieces().map(|(a, b)| {
            let (ab, ap) = (b.at - a.at, p - a.at);
            let long = ab.x * ab.x + ab.y * ab.y;
            let t = ((ap.x * ab.x + ap.y * ab.y) / long.max(1.0e-12)).clamp(0.0, 1.0);
            let far = distance(p, between(a.at, b.at, t));
            (far, a.along + (b.along - a.along) * t)
        });
        found.min_by(|a, b| a.0.total_cmp(&b.0))
    }
}

/// The ranges of the length a trim leaves: from `start` to `end`, both 0 to 1 and
/// in either order, moved along by `offset` and going round past the end.
pub fn trim_ranges(start: f32, end: f32, offset: f32) -> Vec<(f32, f32)> {
    let (low, high) = (
        start.min(end).clamp(0.0, 1.0),
        start.max(end).clamp(0.0, 1.0),
    );
    if high - low >= 1.0 {
        return vec![(0.0, 1.0)];
    }
    if high <= low {
        return Vec::new();
    }
    let from = (low + offset).rem_euclid(1.0);
    let to = from + (high - low);
    if to <= 1.0 + 1.0e-6 {
        vec![(from, to.min(1.0))]
    } else {
        vec![(0.0, to - 1.0), (from, 1.0)]
    }
}

// ── The path of a widget ───────────────────────────────────────────────────

/// How a path widget's own units map into its box, in layout space.
pub fn fit(path: &Path, how: &str, rect: Rect) -> Affine {
    let drawn = path.bounds().unwrap_or_default();
    let part = |space: f32, size: f32| if size > 0.0 { space / size } else { 1.0 };
    let whole = Vec2::new(part(rect.w, drawn.w), part(rect.h, drawn.h));
    let k = match how {
        "fill" => whole,
        "uniform" => {
            // A straight line has no height to fit.
            let k = match (drawn.w > 0.0, drawn.h > 0.0) {
                (true, true) => whole.x.min(whole.y),
                (true, false) => whole.x,
                (false, true) => whole.y,
                (false, false) => 1.0,
            };
            Vec2::new(k, k)
        }
        _ => {
            return Affine {
                sx: 1.0,
                sy: 1.0,
                tx: rect.x,
                ty: rect.y,
            }
        }
    };
    let centre = drawn.center();
    Affine {
        sx: k.x,
        sy: k.y,
        tx: rect.center().x - centre.x * k.x,
        ty: rect.center().y - centre.y * k.y,
    }
}

/// The path a path widget has, in its own units; an unreadable one is empty.
pub fn written(node: &ResolvedNode) -> Path {
    Path::parse(&node.view().text("path")).unwrap_or_default()
}

/// How `path`, that of `node`, maps to widget space.
pub fn placement(node: &ResolvedNode, path: &Path) -> Affine {
    let fitted = fit(path, &node.view().choice("fit"), node.rect);
    node.world.after(&fitted)
}

/// The path of a path widget in widget space, before any rotation.
pub fn placed(node: &ResolvedNode) -> Path {
    let path = written(node);
    let place = placement(node, &path);
    path.mapped(|p| place.apply(p))
}

/// The room a path widget asks for: it reaches from its corner to the far end
/// of what is drawn, or takes the drawing's own size when that is fitted.
pub fn natural_size(node: &ResolvedNode) -> Vec2 {
    let drawn = written(node).bounds().unwrap_or_default();
    match node.view().choice("fit").as_str() {
        "none" => Vec2::new(drawn.right().max(0.0), drawn.bottom().max(0.0)),
        _ => drawn.size(),
    }
}

// ── Following ──────────────────────────────────────────────────────────────

/// How closely a followed path is measured, in widget units.
const FOLLOW_TOLERANCE: f32 = 0.1;

fn turn(p: Vec2, about: Vec2, degrees: f32) -> Vec2 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let d = p - about;
    about + Vec2::new(d.x * cos - d.y * sin, d.x * sin + d.y * cos)
}

fn node_at<'a>(root: &'a ResolvedNode, way: &[usize]) -> &'a ResolvedNode {
    way.iter().fold(root, |node, i| &node.children[*i])
}

/// The nodes from `root` down `way`, the last one included.
fn along<'a>(root: &'a ResolvedNode, way: &[usize]) -> Vec<&'a ResolvedNode> {
    (0..=way.len()).map(|n| node_at(root, &way[..n])).collect()
}

/// The way to the path called `name` under `node`. `own`: of the edited widget
/// itself, else of one it instances.
fn path_named(node: &ResolvedNode, name: &str, own: bool, way: &mut Vec<usize>) -> bool {
    if node.own == own && node.kind == Kind::Path && node.name == name {
        return true;
    }
    for (index, child) in node.children.iter().enumerate() {
        way.push(index);
        if path_named(child, name, own, way) {
            return true;
        }
        way.pop();
    }
    false
}

/// Put each widget under `root` that follows a path where it is on it: its pivot
/// on the path's line, and turned with it if it asks for that. Every node's
/// transforms are set already, as if none followed.
pub(crate) fn follow(root: &mut ResolvedNode) {
    let mut followers = Vec::new();
    collect(root, &mut Vec::new(), &mut followers);
    let mut lines: Vec<(Vec<usize>, Line)> = Vec::new();
    for way in followers {
        let node = node_at(root, &way);
        let name = node.view().text("follow_path");
        // The widget the follower is written in: the edited one, or that of the
        // nearest instance around it.
        let own = node.own;
        let scope = (0..way.len())
            .rev()
            .find(|n| !own && node_at(root, &way[..*n]).kind == Kind::Instance)
            .unwrap_or(0);
        let mut to = way[..scope].to_vec();
        if !path_named(node_at(root, &way[..scope]), &name, own, &mut to) || to.starts_with(&way) {
            continue;
        }
        let line = match lines.iter().position(|(at, _)| *at == to) {
            Some(known) => &lines[known].1,
            None => {
                let line = placed(node_at(root, &to)).flatten(FOLLOW_TOLERANCE);
                lines.push((to.clone(), line));
                &lines[lines.len() - 1].1
            }
        };
        let Some((mut at, direction)) = line.at(node.view().f32("follow_at")) else {
            continue;
        };
        // Out of the rotations around the path, and into those around the follower.
        let mut degrees = direction.to_degrees();
        for around in along(root, &to).iter().rev() {
            at = turn(at, rotation_pivot(around), around.angle());
            degrees += around.angle();
        }
        let around = along(root, &way[..way.len() - 1]);
        for outer in &around {
            at = turn(at, rotation_pivot(outer), -outer.angle());
            degrees -= outer.angle();
        }
        let parent = around.last().map_or(Affine::IDENTITY, |p| p.world);
        let pivot = node.view().vec2("pivot");
        let rect = node.rect;
        let rest = Vec2::new(rect.x + pivot.x * rect.w, rect.y + pivot.y * rect.h);
        let moved = parent.inverse().apply(at) - node.fitted.apply(rest);
        let turned = node.view().bool("follow_turn").then_some(degrees);
        let node = way.iter().fold(&mut *root, |n, i| &mut n.children[*i]);
        node.local.tx += moved.x;
        node.local.ty += moved.y;
        node.turned = turned.unwrap_or(0.0);
        crate::layout::finalize(node, parent);
    }
}

fn collect(node: &ResolvedNode, way: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
    if !way.is_empty() && node.view().is_set("follow_path") {
        out.push(way.clone());
    }
    for (index, child) in node.children.iter().enumerate() {
        way.push(index);
        collect(child, way, out);
        way.pop();
    }
}

#[cfg(test)]
mod tests;
