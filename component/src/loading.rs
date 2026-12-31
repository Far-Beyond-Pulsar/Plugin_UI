//! The world's loading screen (`pulsar_scene_model::presentation`) as
//! primitives on screen: a dark picture with a progress bar near its bottom. It
//! has no words, so it needs no language and reads the same in every game.
//!
//! Sizes are in the units of a 1080 unit high picture, as a subtitle's are.

use helio_ui_api::UiPrimitive;
use widget_asset::display::{Cmd, Fill};
use widget_asset::model::Vec2;
use widget_asset::model::geom::{Color, Rect};
use widget_text::TextSystem;

use crate::paint::{self, Mapping};
use crate::subtitle::REFERENCE_HEIGHT;

/// Opaque: what is behind it is not whole yet.
const BACKDROP: Color = Color::rgba(0.02, 0.02, 0.025, 1.0);
const TRACK: Color = Color::rgba(1.0, 1.0, 1.0, 0.14);
const BAR: Color = Color::rgba(1.0, 1.0, 1.0, 0.9);
const BAR_WIDTH: f32 = 560.0;
const BAR_HEIGHT: f32 = 6.0;
/// The part of the picture between the bar and the bottom edge.
const BAR_ABOVE_BOTTOM: f32 = 0.12;
/// The part of the picture the bar takes at most, for one narrower than it.
const WIDEST: f32 = 0.7;

fn quad(rect: Rect, radius: f32, color: Color) -> Cmd {
    Cmd::Quad {
        rect,
        radii: [radius; 4],
        fill: Fill::Solid(color),
        border: None,
        dash: 0.0,
    }
}

/// The primitives of a loading screen at `progress` (0 to 1) on a picture of
/// `output` pixels, `scale` being the project's screen scale.
pub fn primitives(
    progress: f32,
    output: [u32; 2],
    scale: f32,
    text: &TextSystem,
) -> Vec<UiPrimitive> {
    let mut out = Vec::new();
    if output[0] == 0 || output[1] == 0 {
        return out;
    }
    let pixels = (output[1] as f32 / REFERENCE_HEIGHT * scale).max(0.01);
    let view = Vec2::new(output[0] as f32 / pixels, output[1] as f32 / pixels);
    let width = BAR_WIDTH.min(view.x * WIDEST);
    let left = (view.x - width) * 0.5;
    let top = view.y * (1.0 - BAR_ABOVE_BOTTOM) - BAR_HEIGHT;
    let radius = BAR_HEIGHT * 0.5;
    let mut commands = vec![
        quad(Rect::new(0.0, 0.0, view.x, view.y), 0.0, BACKDROP),
        quad(Rect::new(left, top, width, BAR_HEIGHT), radius, TRACK),
    ];
    let filled = width * progress.clamp(0.0, 1.0);
    if filled > 0.0 {
        // Never narrower than its round ends.
        let filled = filled.max(BAR_HEIGHT);
        commands.push(quad(Rect::new(left, top, filled, BAR_HEIGHT), radius, BAR));
    }
    let map = Mapping {
        scale: pixels,
        origin: Vec2::ZERO,
        pixels: true,
        placement: 0,
    };
    paint::primitives(&commands, map, text, &mut |_| None, &mut out);
    out
}
