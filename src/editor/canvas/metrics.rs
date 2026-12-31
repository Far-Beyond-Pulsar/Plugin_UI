//! Text measurement and painting with the window's real text system, so the
//! designer lays text out exactly as it is drawn.

use gpui::*;

use crate::display::MovingText;
use crate::layout::{TextMetrics, TextRequest};
use crate::model::Vec2;
use crate::parts::{self, GlyphBox};

use super::paint::hsla;

pub fn font_weight(name: &str) -> FontWeight {
    match name {
        "medium" => FontWeight::MEDIUM,
        "semibold" => FontWeight::SEMIBOLD,
        "bold" => FontWeight::BOLD,
        _ => FontWeight::NORMAL,
    }
}

/// The font a widget's text is set in.
pub fn font_for(family: &SharedString, weight: &str, italic: bool) -> Font {
    Font {
        family: family.clone(),
        features: FontFeatures::default(),
        fallbacks: None,
        weight: font_weight(weight),
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
    }
}

fn run(len: usize, font: Font, color: Hsla) -> TextRun {
    TextRun {
        len,
        font,
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    }
}

/// Measures with the window's text system.
pub struct WindowMetrics<'a> {
    pub window: &'a Window,
    pub family: SharedString,
}

impl TextMetrics for WindowMetrics<'_> {
    fn measure(&self, r: &TextRequest) -> Vec2 {
        if r.text.is_empty() || r.size <= 0.0 {
            return Vec2::new(0.0, r.size.max(0.0) * r.line_height);
        }
        let font = font_for(&self.family, &r.weight, r.italic);
        let runs = [run(r.text.len(), font, Hsla::default())];
        let line_height = r.size * r.line_height;
        let lines = self.window.text_system().shape_text(
            SharedString::from(r.text.clone()),
            px(r.size),
            &runs,
            r.wrap_width.map(px),
            None,
        );
        match lines {
            Ok(lines) => {
                let (mut width, mut height) = (0.0f32, 0.0f32);
                for line in &lines {
                    let size = line.size(px(line_height));
                    width = width.max(f32::from(size.width));
                    height += f32::from(size.height);
                }
                Vec2::new(width, height)
            }
            Err(_) => Vec2::new(r.text.chars().count() as f32 * r.size * 0.5, line_height),
        }
    }
}

/// Paint `text` into `bounds` (top-aligned), wrapping to its width when asked.
/// `moving` moves its parts, with the pixels a widget unit takes.
#[expect(clippy::too_many_arguments)]
pub fn paint_text(
    window: &mut Window,
    cx: &mut App,
    family: &SharedString,
    bounds: Bounds<Pixels>,
    text: &str,
    size: f32,
    weight: &str,
    italic: bool,
    color: Hsla,
    align: TextAlign,
    wrap: bool,
    line_height: f32,
    moving: Option<(&MovingText, f32)>,
) {
    if text.is_empty() || size < 1.0 || bounds.size.width <= px(0.0) {
        return;
    }
    let font = font_for(family, weight, italic);
    let runs = [run(text.len(), font, color)];
    let wrap_width = wrap.then_some(bounds.size.width);
    let Ok(lines) = window.text_system().shape_text(
        SharedString::from(text.to_string()),
        px(size),
        &runs,
        wrap_width,
        None,
    ) else {
        return;
    };
    let line_height = px(size * line_height);
    if let Some(moving) = moving.filter(|(moving, _)| !moving.parts.is_empty()) {
        return paint_parts(
            window,
            bounds,
            text,
            &lines,
            line_height,
            color,
            align,
            moving,
        );
    }
    let mut origin = bounds.origin;
    for line in &lines {
        // Alignment is within the box even when the line is wider than it.
        let _ = line.paint(origin, line_height, align, Some(bounds), window, cx);
        origin.y += line.size(line_height).height;
    }
}

/// Paint each glyph of `lines` where `moving` has it. GPUI does not turn or
/// stretch a glyph: one that turns stands upright, and one that is scaled has the
/// size of its height (the game draws both exactly).
#[expect(clippy::too_many_arguments)]
fn paint_parts(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    text: &str,
    lines: &[WrappedLine],
    line_height: Pixels,
    color: Hsla,
    align: TextAlign,
    (moving, scale): (&MovingText, f32),
) {
    struct Glyph {
        font: FontId,
        id: GlyphId,
        emoji: bool,
    }
    let mut glyphs: Vec<Glyph> = Vec::new();
    let mut boxes: Vec<GlyphBox> = Vec::new();
    let Some(first) = lines.first() else { return };
    let (size, tall) = (first.font_size(), f32::from(line_height));
    // Its baseline from the top of a line, as a line that stands still has it.
    let padding = (line_height - first.ascent() - first.descent()) / 2.0;
    let baseline = f32::from(padding + first.ascent());
    let (mut start, mut row) = (0, 0u32);
    for line in lines {
        let flat: Vec<_> = line
            .runs()
            .iter()
            .flat_map(|run| run.glyphs.iter().map(|glyph| (run.font_id, glyph)))
            .collect();
        let before = |b: &WrapBoundary| {
            let runs = line.runs()[..b.run_ix].iter();
            runs.map(|run| run.glyphs.len()).sum::<usize>() + b.glyph_ix
        };
        let mut from = 0;
        let ends = line.wrap_boundaries().iter().map(before);
        for end in ends.chain([flat.len()]) {
            let x = |index: usize| match flat.get(index) {
                Some((_, glyph)) => f32::from(glyph.position.x),
                None => f32::from(line.unwrapped_layout.width),
            };
            let slack = f32::from(bounds.size.width) - (x(end) - x(from));
            let shift = match align {
                TextAlign::Left => 0.0,
                TextAlign::Center => slack * 0.5,
                TextAlign::Right => slack,
            };
            let left = f32::from(bounds.origin.x) + shift - x(from);
            let top = f32::from(bounds.origin.y) + row as f32 * tall;
            for index in from..end {
                let (font, glyph) = flat[index];
                glyphs.push(Glyph {
                    font,
                    id: glyph.id,
                    emoji: glyph.is_emoji,
                });
                boxes.push(GlyphBox {
                    byte: start + glyph.index,
                    line: row,
                    left: left + x(index),
                    right: left + x(index + 1),
                    top,
                    bottom: top + tall,
                });
            }
            from = end;
            row += 1;
        }
        // The line break after it.
        start += line.len() + 1;
    }
    let placed = parts::place(&moving.parts, text, &boxes, moving.unit * scale);
    for ((glyph, at), drawn) in glyphs.iter().zip(&boxes).zip(&placed) {
        let grown = drawn.scale.y.abs();
        if drawn.opacity <= 0.0 || grown <= 0.0 {
            continue;
        }
        let origin = point(
            px(drawn.to.x + (at.left - drawn.from.x) * grown),
            px(drawn.to.y + (at.top + baseline - drawn.from.y) * grown),
        );
        let own = drawn.color.map(|own| hsla(own.faded(moving.fade)));
        let color = own.unwrap_or(color).opacity(drawn.opacity.min(1.0));
        let _ = if glyph.emoji {
            window.paint_emoji(origin, glyph.font, glyph.id, size * grown)
        } else {
            window.paint_glyph(origin, glyph.font, glyph.id, size * grown, color.into())
        };
    }
}
