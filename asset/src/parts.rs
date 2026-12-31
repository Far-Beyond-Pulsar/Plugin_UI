//! Parts of a widget that an animation moves one after another: the letters,
//! words or lines of a text, or the children of a container.
//!
//! A track can say [`Each`]: which parts, and how much later each one moves than
//! the one before. Every part goes through the same keys on its own time, so one
//! curve makes a whole title fly in, whatever it says and in any language. A
//! text's parts are found and placed here, for the game and the designer alike:
//! the painters say where their glyphs are, and get back how each is drawn.

use std::ops::Range;
use std::sync::Arc;

use pulsar_keyframes::Tick;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use unicode_segmentation::UnicodeSegmentation;

use crate::model::animation::{can_animate, Track};
use crate::model::geom::{json_array2, Color, Vec2};
use crate::model::schema::{Children, Kind, KindInfo, PropType, COMMON};

/// What is moved on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Letter,
    Word,
    Line,
    /// Each widget directly inside a container.
    Child,
}

/// Which part goes first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    #[default]
    Forward,
    Backward,
    /// From the middle to both ends.
    Center,
    /// From both ends to the middle.
    Edges,
    /// Mixed, and the same each time.
    Random,
}

/// A track that moves the parts of its widget one after another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Each {
    pub part: Part,
    /// How much later a part moves than the one before; with `spread`, how much
    /// later the last one moves than the first.
    pub delay: Tick,
    #[serde(default)]
    pub order: Order,
    /// All parts share out `delay`, so a longer text takes no longer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spread: bool,
}

impl Each {
    /// How much later each of `count` parts moves.
    pub fn delays(&self, count: usize) -> Vec<Tick> {
        let last = count.saturating_sub(1);
        // Steps from the middle: the two parts beside it go together.
        let out = |i: usize| (2 * i).abs_diff(last) / 2;
        let ranks: Vec<usize> = match self.order {
            Order::Forward => (0..count).collect(),
            Order::Backward => (0..count).rev().collect(),
            Order::Center => (0..count).map(out).collect(),
            Order::Edges => (0..count).map(|i| out(0) - out(i)).collect(),
            Order::Random => {
                let mut mixed: Vec<usize> = (0..count).collect();
                mixed.sort_by_key(|i| mix(*i as u64));
                let mut ranks = vec![0; count];
                for (rank, part) in mixed.into_iter().enumerate() {
                    ranks[part] = rank;
                }
                ranks
            }
        };
        let most = ranks.iter().copied().max().unwrap_or(0).max(1) as Tick;
        let later = |rank: usize| {
            let delay = self.delay.max(0).saturating_mul(rank as Tick);
            if self.spread {
                delay / most
            } else {
                delay
            }
        };
        ranks.into_iter().map(later).collect()
    }

    /// How much later the last of `count` parts moves.
    pub fn last(&self, count: usize) -> Tick {
        self.delays(count).into_iter().max().unwrap_or(0)
    }
}

/// SplitMix64: neighbours come out far apart.
fn mix(n: u64) -> u64 {
    let mut x = n.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// The parts of `kind` that can move `prop` on their own.
pub fn parts_for(kind: &KindInfo, prop: &str) -> &'static [Part] {
    let own = ["translate", "scale", "angle", "opacity", "color"];
    if kind.kind == Kind::Text && own.contains(&prop) {
        &[Part::Letter, Part::Word, Part::Line]
    } else if kind.children != Children::None
        && COMMON.iter().any(|def| def.key == prop && can_animate(def))
    {
        &[Part::Child]
    } else {
        &[]
    }
}

/// A track of a widget whose parts move on their own, at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct Moving {
    pub each: Each,
    pub prop: &'static str,
    pub ty: PropType,
    pub track: Arc<Track>,
    pub t: Tick,
}

impl Moving {
    /// What the part that moves `delay` later holds.
    pub fn sample(&self, delay: Tick) -> Option<Json> {
        self.track.sample(&self.ty, self.t - delay)
    }

    /// What each of `count` parts holds, in their order.
    pub fn samples(&self, count: usize) -> impl Iterator<Item = Option<Json>> + '_ {
        let delays = self.each.delays(count);
        delays.into_iter().map(|delay| self.sample(delay))
    }
}

// ── Texts ──────────────────────────────────────────────────────────────────

/// Where the parts of `text` are, in bytes. Spaces belong to none. `lines` are
/// the lines as they are broken.
pub fn split(text: &str, part: Part, lines: &[Range<usize>]) -> Vec<Range<usize>> {
    match part {
        Part::Letter => text
            .grapheme_indices(true)
            .filter(|(_, letter)| !letter.trim().is_empty())
            .map(|(at, letter)| at..at + letter.len())
            .collect(),
        Part::Word => words(text),
        Part::Line => lines.to_vec(),
        Part::Child => Vec::new(),
    }
}

/// The words of `text`, each with the punctuation that touches it. Chinese and
/// Japanese words touch each other.
fn words(text: &str) -> Vec<Range<usize>> {
    let mut words: Vec<Range<usize>> = Vec::new();
    let mut before: Option<char> = None;
    for (at, piece) in text.split_word_bound_indices() {
        if piece.trim().is_empty() {
            before = None;
            continue;
        }
        let first = piece.chars().next();
        let letters = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let goes_on = before.is_some() && !(letters(before) && letters(first));
        match words.last_mut().filter(|_| goes_on) {
            Some(word) => word.end = at + piece.len(),
            None => words.push(at..at + piece.len()),
        }
        before = piece.chars().next_back();
    }
    words
}

/// Where a glyph is: the byte it starts at and the box it takes, from its pen
/// position to the next and over the height of its line.
#[derive(Clone, Copy, Debug)]
pub struct GlyphBox {
    pub byte: usize,
    pub line: u32,
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

impl GlyphBox {
    fn centre(&self) -> Vec2 {
        Vec2::new(
            (self.left + self.right) * 0.5,
            (self.top + self.bottom) * 0.5,
        )
    }
}

/// How a glyph is drawn: scaled about `from`, turned, and put at `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drawn {
    pub from: Vec2,
    pub to: Vec2,
    pub scale: Vec2,
    /// Degrees clockwise.
    pub angle: f32,
    pub opacity: f32,
    pub color: Option<Color>,
}

impl Drawn {
    /// Whether it is where it stands at rest, in any colour.
    pub fn is_in_place(&self) -> bool {
        self.from == self.to && self.scale == Vec2::new(1.0, 1.0) && self.angle == 0.0
    }
}

/// What one part of a text holds.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    translate: Vec2,
    scale: Vec2,
    angle: f32,
    opacity: f32,
    color: Option<Color>,
}

impl Pose {
    const REST: Self = Self {
        translate: Vec2::ZERO,
        scale: Vec2 { x: 1.0, y: 1.0 },
        angle: 0.0,
        opacity: 1.0,
        color: None,
    };

    fn set(&mut self, prop: &str, value: &Json) {
        let number = || value.as_f64().map(|n| n as f32);
        let vector = || json_array2(value).map(|[x, y]| Vec2::new(x, y));
        match prop {
            "translate" => self.translate = vector().unwrap_or(self.translate),
            "scale" => self.scale = vector().unwrap_or(self.scale),
            "angle" => self.angle = number().unwrap_or(self.angle),
            "opacity" => self.opacity = number().unwrap_or(self.opacity),
            "color" => self.color = value.as_str().and_then(Color::from_hex),
            _ => {}
        }
    }
}

/// How each of `glyphs` of `text` is drawn while `moving` moves its parts.
/// Letters move within their words, and those within their lines, each about
/// the middle of what it is.
pub fn place(moving: &[Moving], text: &str, glyphs: &[GlyphBox], unit: f32) -> Vec<Drawn> {
    let mut drawn: Vec<Drawn> = glyphs
        .iter()
        .map(|glyph| Drawn {
            from: glyph.centre(),
            to: glyph.centre(),
            scale: Pose::REST.scale,
            angle: 0.0,
            opacity: 1.0,
            color: None,
        })
        .collect();
    let lines = lines_of(glyphs);
    for part in [Part::Letter, Part::Word, Part::Line] {
        if !moving.iter().any(|m| m.each.part == part) {
            continue;
        }
        let ranges = split(text, part, &lines);
        let mut poses = vec![Pose::REST; ranges.len()];
        for moving in moving.iter().filter(|m| m.each.part == part) {
            for (pose, value) in poses.iter_mut().zip(moving.samples(ranges.len())) {
                if let Some(value) = value {
                    pose.set(moving.prop, &value);
                }
            }
        }
        let of = |glyph: &GlyphBox| {
            let at = ranges.partition_point(|range| range.end <= glyph.byte);
            let found = ranges.get(at);
            found.is_some_and(|r| r.start <= glyph.byte).then_some(at)
        };
        // The box around what each part draws; a word broken over two lines has
        // one middle all the same.
        let mut boxes: Vec<Option<GlyphBox>> = vec![None; ranges.len()];
        for glyph in glyphs {
            if let Some(at) = of(glyph) {
                let b = boxes[at].get_or_insert(*glyph);
                b.left = b.left.min(glyph.left);
                b.right = b.right.max(glyph.right);
                b.top = b.top.min(glyph.top);
                b.bottom = b.bottom.max(glyph.bottom);
            }
        }
        for (glyph, drawn) in glyphs.iter().zip(&mut drawn) {
            let Some(at) = of(glyph) else {
                continue;
            };
            let (Some(whole), pose) = (&boxes[at], &poses[at]) else {
                continue;
            };
            let middle = whole.centre();
            let (sin, cos) = pose.angle.to_radians().sin_cos();
            let (x, y) = (
                (drawn.to.x - middle.x) * pose.scale.x,
                (drawn.to.y - middle.y) * pose.scale.y,
            );
            if *pose != Pose::REST {
                drawn.to = middle
                    + Vec2::new(x * cos - y * sin, x * sin + y * cos)
                    + pose.translate * unit;
            }
            drawn.scale = Vec2::new(drawn.scale.x * pose.scale.x, drawn.scale.y * pose.scale.y);
            drawn.angle += pose.angle;
            drawn.opacity *= pose.opacity;
            drawn.color = drawn.color.or(pose.color);
        }
    }
    drawn
}

/// The bytes of each line that has glyphs.
fn lines_of(glyphs: &[GlyphBox]) -> Vec<Range<usize>> {
    let mut lines: Vec<(u32, Range<usize>)> = Vec::new();
    for glyph in glyphs {
        match lines.last_mut().filter(|(line, _)| *line == glyph.line) {
            Some((_, range)) => {
                range.start = range.start.min(glyph.byte);
                range.end = range.end.max(glyph.byte + 1);
            }
            None => lines.push((glyph.line, glyph.byte..glyph.byte + 1)),
        }
    }
    lines.into_iter().map(|(_, range)| range).collect()
}

#[cfg(test)]
mod tests;
