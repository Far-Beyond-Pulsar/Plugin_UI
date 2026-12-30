//! The world's subtitle (`pulsar_scene_model::presentation`) as primitives on
//! screen: the speaker's name over the line, centred at the bottom of the safe
//! area on a dark panel.
//!
//! Sizes are in the units of a 1080 unit high picture, scaled with the output
//! and the project's screen scale, so a subtitle reads the same at any
//! resolution.

use helio_ui_api::UiPrimitive;
use pulsar_localization::Language;
use pulsar_world_registry::pulsar_scene_model::presentation::Subtitle;
use widget_asset::display::{Cmd, Fill, Justify};
use widget_asset::layout::TextRequest;
use widget_asset::model::Vec2;
use widget_asset::model::geom::{Color, Rect};
use widget_text::TextSystem;

use crate::paint::{self, Mapping};

/// The height of the picture the sizes below are in.
pub(crate) const REFERENCE_HEIGHT: f32 = 1080.0;
const TEXT_SIZE: f32 = 36.0;
const SPEAKER_SIZE: f32 = 28.0;
/// The widest a line runs, however wide the picture: longer reading is slow.
const MAX_LINE: f32 = 1300.0;
const PAD: Vec2 = Vec2::new(22.0, 12.0);
const PANEL: Color = Color::rgba(0.0, 0.0, 0.0, 0.62);
const SPEAKER_COLOR: Color = Color::rgba(1.0, 0.84, 0.4, 1.0);

fn request(text: &str, size: f32, weight: &str, wrap: f32) -> TextRequest {
    TextRequest {
        text: text.to_string(),
        size,
        weight: weight.to_string(),
        italic: false,
        wrap_width: Some(wrap),
        line_height: 1.25,
        font: "sans".to_string(),
        spacing: 0.0,
    }
}

fn command(request: TextRequest, rect: Rect, color: Color) -> Cmd {
    Cmd::Text {
        rect,
        text: request.text,
        size: request.size,
        weight: request.weight,
        italic: request.italic,
        color,
        justify: Justify::Center,
        wrap: true,
        line_height: request.line_height,
        font: request.font,
        spacing: request.spacing,
        outline: None,
        moving: Default::default(),
    }
}

/// The primitives of `subtitle` on a picture of `output` pixels, `scale` being
/// the project's screen scale, its words in `language`. Nothing for an empty
/// line.
pub fn primitives(
    subtitle: &Subtitle,
    language: &Language,
    output: [u32; 2],
    scale: f32,
    text: &TextSystem,
) -> Vec<UiPrimitive> {
    let mut out = Vec::new();
    if subtitle.text.is_empty() || output[0] == 0 || output[1] == 0 {
        return out;
    }
    let pixels = (output[1] as f32 / REFERENCE_HEIGHT * scale).max(0.01);
    let view = Vec2::new(output[0] as f32 / pixels, output[1] as f32 / pixels);
    let safe = Vec2::new(view.x * subtitle.safe_area, view.y * subtitle.safe_area);
    let wrap = (view.x - 2.0 * (safe.x + PAD.x)).clamp(1.0, MAX_LINE);
    let line = request(
        language.translate(&subtitle.text),
        TEXT_SIZE,
        "regular",
        wrap,
    );
    let line_size = text.shape(&line).size;
    let speaker = (!subtitle.speaker.is_empty()).then(|| {
        request(
            language.translate(&subtitle.speaker),
            SPEAKER_SIZE,
            "bold",
            wrap,
        )
    });
    let speaker_size = speaker
        .as_ref()
        .map_or(Vec2::ZERO, |request| text.shape(request).size);
    let width = line_size.x.max(speaker_size.x) + 2.0 * PAD.x;
    let height = line_size.y + speaker_size.y + 2.0 * PAD.y;
    let top = view.y - safe.y - height;
    let left = (view.x - wrap) * 0.5;
    let mut commands = vec![Cmd::Quad {
        rect: Rect::new((view.x - width) * 0.5, top, width, height),
        radii: [8.0; 4],
        fill: Fill::Solid(PANEL),
        border: None,
        dash: 0.0,
    }];
    if let Some(speaker) = speaker {
        let rect = Rect::new(left, top + PAD.y, wrap, speaker_size.y);
        commands.push(command(speaker, rect, SPEAKER_COLOR));
    }
    let rect = Rect::new(left, top + PAD.y + speaker_size.y, wrap, line_size.y);
    commands.push(command(line, rect, Color::WHITE));
    let map = Mapping {
        scale: pixels,
        origin: Vec2::ZERO,
        pixels: true,
        placement: 0,
    };
    paint::primitives(&commands, map, text, &mut |_| None, &mut out);
    out
}
