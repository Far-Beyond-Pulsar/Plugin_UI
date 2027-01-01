//! More Chinese text at run time than the glyph atlas holds: every letter
//! drawn is still its own. A binary of its own: the atlas is the process's.

// std::fs allowed: the test makes the project files it then loads
#![allow(clippy::disallowed_methods)]

mod common;

use common::*;
use glam::DVec3;
use helio_ui_api::UiPrimitive;
use pulsar_localization::{Files, Localization};
use pulsar_scenedb::World;
use serde_json::json;
use widget_asset::display::{self, DisplayOptions, PreviewState};
use widget_asset::model::schema::{Kind, ValueClass};
use widget_asset::model::{Vec2, WidgetAsset};
use widget_component::WidgetComponent;
use widget_component::paint::{self, Mapping};
use widget_component::runtime::{WidgetRuntime, ensure_runtime};
use widget_text::TextSystem;
use widget_text::atlas::ATLAS_SIZE;

const OUTPUT: [u32; 2] = [1920, 1080];
/// New letters a frame.
const LETTERS: u32 = 220;

/// A run of `count` characters of the Chinese block from the `from`th.
fn letters(from: u32, count: u32) -> String {
    (from..from + count)
        .map(|i| char::from_u32(0x4E00 + i).expect("a character"))
        .collect()
}

fn text_widget(size: f32, offsets: [f32; 4], parameter: &str, text: &str) -> WidgetAsset {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(OUTPUT[0] as f32, OUTPUT[1] as f32);
    let root = w.root.id;
    let node = add(&mut w, root, Kind::Text, "Words", offsets);
    set(&mut w, node, "font_size", json!(size));
    set(&mut w, node, "wrap", json!(true));
    set(&mut w, node, "localize", json!(false));
    let id = w.add_parameter(parameter, ValueClass::Text);
    w.link_parameter(id, node, "text").expect("linked");
    w.adopt_value(id, json!(text));
    w
}

/// The texels a glyph primitive samples.
fn texels(text: &TextSystem, p: &UiPrimitive) -> Vec<u8> {
    let [u0, v0, u1, v1] = p.uv.map(|v| v.round() as u32);
    let atlas = text.atlas();
    (v0..v1)
        .flat_map(|y| {
            let at = ((y * ATLAS_SIZE + u0) * 4) as usize;
            atlas.texels()[at..at + ((u1 - u0) * 4) as usize].to_vec()
        })
        .collect()
}

/// What `entity`'s widget draws, painted with an atlas of its own.
fn reference(
    runtime: &WidgetRuntime,
    entity: pulsar_scenedb::Entity,
    fonts: &Localization,
) -> (TextSystem, Vec<UiPrimitive>) {
    let text = TextSystem::new();
    text.use_fonts(&fonts.fonts(), "zh-Hans");
    let scene = runtime.lock();
    let options = DisplayOptions {
        state: PreviewState::Normal,
        placeholders: false,
        time: 0.0,
    };
    let commands = display::build(&scene.screen_views[&OUTPUT].items[&entity].tree, &options);
    let map = Mapping {
        scale: 1.0,
        origin: Vec2::ZERO,
        pixels: true,
        placement: 0,
    };
    let mut out = Vec::new();
    paint::primitives(&commands, map, &text, &mut |_| None, &mut out);
    (text, out)
}

#[test]
fn glyphs_stay_right_while_the_atlas_makes_room_for_new_ones() {
    // The plugin's Chinese font, as the game's.
    let folder = project().join("localization/fonts");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../fonts/zh-Hans.ttf"),
        folder.join("zh-Hans.ttf"),
    )
    .expect("font");

    let mut world = World::new();
    // Words that never change: a line hinted at its size and one large enough
    // to come from distance fields.
    let mut still = text_widget(32.0, [0.0, 0.0, 1900.0, 100.0], "still", &letters(3000, 40));
    let root = still.root.id;
    let large = add(
        &mut still,
        root,
        Kind::Text,
        "Large",
        [0.0, 100.0, 1900.0, 120.0],
    );
    set(&mut still, large, "font_size", json!(96.0));
    set(&mut still, large, "text", json!(letters(3100, 12)));
    set(&mut still, large, "localize", json!(false));
    let still = spawn(&mut world, &write("atlas/still.widget", &still), [0.0; 3]);
    let moving = text_widget(48.0, [0.0, 240.0, 1900.0, 800.0], "words", "");
    let moving = spawn(&mut world, &write("atlas/moving.widget", &moving), [0.0; 3]);

    let localization = pulsar_localization::of(&world);
    localization.install(Files::of(project()), "zh-Hans", []);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let text = widget_component::text_system();
    let start = text.atlas().epoch();

    // 20 frames of new letters: about three atlases' worth. The first ones
    // come back at the end, after they were cleared out.
    for step in (0..20).chain([0, 1]) {
        let words = letters(step * LETTERS, LETTERS);
        WidgetComponent::set_parameter(&mut world, moving, "words", ValueClass::Text, json!(words))
            .expect("set");
        let frame = {
            let mut scene = runtime.lock();
            scene.sync(&world);
            scene
                .frame(OUTPUT, DVec3::ZERO, None, &no_images)
                .expect("a frame")
        };
        assert_eq!(frame.screen.batches.len(), 2);
        for (batch, entity) in frame.screen.batches.iter().zip([still, moving]) {
            let (fresh, expected) = reference(&runtime, entity, &localization);
            assert_eq!(batch.primitives.len(), expected.len(), "step {step}");
            assert!(expected.len() >= 50, "step {step}: letters are missing");
            for (got, want) in batch.primitives.iter().zip(&expected) {
                assert_eq!(got.rect, want.rect, "step {step}");
                assert!(
                    texels(text, got) == texels(&fresh, want),
                    "step {step}: wrong glyph at {:?}",
                    got.rect
                );
            }
        }
    }
    assert!(text.atlas().epoch() > start, "nothing was evicted");
    assert_eq!(text.atlas().dropped(), 0);
}
