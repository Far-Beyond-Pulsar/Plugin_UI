//! A screen widget on outputs of other shapes and display scales: what is
//! anchored stays where its anchors say, and the pointer is on what is drawn.

mod common;

use common::*;
use glam::{DVec3, Mat4};
use serde_json::json;
use widget_asset::model::schema::{Kind, SlotKind};
use widget_asset::model::{Vec2, WidgetAsset};
use widget_component::interaction::{self, Pointer};
use widget_component::runtime::{PointerCamera, WidgetRuntime, ensure_runtime};
use widget_component::scaling::{PlayerSizes, ScaleRule, ScreenScaling};

const DESIGN: [f32; 2] = [1920.0, 1080.0];

/// Name, anchor (min, max), alignment and offsets.
type Pin = (&'static str, [f32; 2], [f32; 2], [f32; 2], [f32; 4]);

/// A button on each corner and in the middle, and a bar stretched between the
/// sides, in the order they draw.
#[rustfmt::skip]
const PINS: [Pin; 6] = [
    ("TopLeft", [0.0, 0.0], [0.0, 0.0], [0.0, 0.0], [20.0, 20.0, 200.0, 80.0]),
    ("TopRight", [1.0, 0.0], [1.0, 0.0], [1.0, 0.0], [-20.0, 20.0, 210.0, 80.0]),
    ("BottomLeft", [0.0, 1.0], [0.0, 1.0], [0.0, 1.0], [20.0, -20.0, 220.0, 80.0]),
    ("BottomRight", [1.0, 1.0], [1.0, 1.0], [1.0, 1.0], [-20.0, -20.0, 230.0, 80.0]),
    ("Middle", [0.5, 0.5], [0.5, 0.5], [0.5, 0.5], [0.0, 0.0, 240.0, 90.0]),
    ("Bar", [0.0, 1.0], [1.0, 1.0], [0.0, 0.0], [300.0, -200.0, 300.0, 40.0]),
];

/// Where `pin` is in a viewport of `view` units: x, y, width, height.
fn placed(pin: &Pin, view: [f32; 2]) -> [f32; 4] {
    let (_, min, max, align, offsets) = *pin;
    let axis = |i: usize| {
        let at = min[i] * view[i] + offsets[i];
        if min[i] == max[i] {
            (at - align[i] * offsets[i + 2], offsets[i + 2])
        } else {
            (at, (max[i] * view[i] - offsets[i + 2] - at).max(0.0))
        }
    };
    let ((x, w), (y, h)) = (axis(0), axis(1));
    [x, y, w, h]
}

fn hud_of_pins() -> WidgetAsset {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(DESIGN[0], DESIGN[1]);
    let root = w.root.id;
    for (name, min, max, align, offsets) in PINS {
        let button = add(&mut w, root, Kind::Button, name, offsets);
        let node = w.node_mut(button).expect("node");
        node.set_slot(SlotKind::Canvas, "anchor_min", json!(min));
        node.set_slot(SlotKind::Canvas, "anchor_max", json!(max));
        node.set_slot(SlotKind::Canvas, "alignment", json!(align));
    }
    w
}

fn show(runtime: &WidgetRuntime, output: [u32; 2]) -> Vec<[f32; 4]> {
    let mut scene = runtime.lock();
    let frame = scene
        .frame(output, DVec3::ZERO, None, &no_images)
        .expect("a frame");
    scene.pointer_view = Some((
        output,
        PointerCamera {
            view_proj: Mat4::IDENTITY,
            view: Mat4::IDENTITY,
            origin: DVec3::ZERO,
        },
    ));
    let batches = frame.screen.batches.iter();
    batches
        .flat_map(|b| b.primitives.iter().map(|p| p.rect))
        .collect()
}

fn hit_name(runtime: &WidgetRuntime, at: Vec2) -> Option<String> {
    interaction::hit(&runtime.lock(), at).map(|hit| hit.name)
}

/// Every pin is drawn at `scale` output pixels a unit where its anchors put
/// it, and the pointer is on it up to its drawn edges.
fn check(runtime: &WidgetRuntime, output: [u32; 2], scale: f32, what: &str) {
    let drawn = show(runtime, output);
    let view = [output[0] as f32 / scale, output[1] as f32 / scale];
    let rects: Vec<(&str, [f32; 4])> = PINS
        .iter()
        .map(|pin| (pin.0, placed(pin, view).map(|v| v * scale)))
        .collect();
    // The topmost of the buttons at a point.
    let expected = |p: Vec2| {
        rects
            .iter()
            .rev()
            .find(|(_, [x, y, w, h])| p.x >= *x && p.x < x + w && p.y >= *y && p.y < y + h)
            .map(|(name, _)| (*name).to_owned())
    };
    for (name, rect) in &rects {
        let [x, y, w, h] = *rect;
        if w == 0.0 {
            continue;
        }
        let close = |d: &[f32; 4]| (0..4).all(|i| (d[i] - rect[i]).abs() <= 1.0);
        assert!(
            drawn.iter().any(close),
            "{what} {output:?}: {name} is not drawn at {rect:?}: {drawn:?}"
        );
        for px in [x - 1.5, x + 1.5, x + w * 0.5, x + w - 1.5, x + w + 1.5] {
            for py in [y - 1.5, y + 1.5, y + h * 0.5, y + h - 1.5, y + h + 1.5] {
                let p = Vec2::new(px, py);
                assert_eq!(
                    hit_name(runtime, p),
                    expected(p),
                    "{what} {output:?}: at {p:?}, near {name}"
                );
            }
        }
    }
}

fn shown(file: &str, widget: &WidgetAsset) -> (pulsar_scenedb::World, WidgetRuntime) {
    let mut world = pulsar_scenedb::World::new();
    let path = write(file, widget);
    spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    runtime.lock().sync(&world);
    (world, runtime)
}

#[test]
fn anchored_buttons_keep_their_places_on_wide_and_narrow_screens() {
    let (_world, runtime) = shown("sizes/anchors.widget", &hud_of_pins());
    // 21:9, 16:9, 4:3 and narrower than the stretched bar's margins.
    for output in [[2560, 1080], [1920, 1080], [1440, 1080], [400, 1080]] {
        check(&runtime, output, 1.0, "fit height");
    }
}

#[test]
fn the_pointer_is_on_what_is_drawn_at_other_display_and_interface_scales() {
    let (_world, runtime) = shown("sizes/scales.widget", &hud_of_pins());
    // The output is in physical pixels: a 1280 by 720 window at 150% and 200%,
    // a 1366 by 768 one at 150%, and a 21:9 one at 150%.
    for output in [[1920, 1080], [2560, 1440], [2049, 1152], [3840, 1620]] {
        check(&runtime, output, output[1] as f32 / DESIGN[1], "display");
    }
    for scale in [1.5, 2.0] {
        runtime.lock().set_scaling(ScreenScaling {
            rule: ScaleRule::Pixels,
            scale,
        });
        check(&runtime, [1920, 1080], scale, "constant pixel size");
        runtime.lock().set_scaling(ScreenScaling::default());
        runtime.lock().set_player_sizes(PlayerSizes {
            interface: scale,
            ..Default::default()
        });
        check(
            &runtime,
            [2560, 1440],
            scale * 1440.0 / DESIGN[1],
            "interface size",
        );
        runtime.lock().set_player_sizes(PlayerSizes::default());
    }
}

/// The middle of the lowest line of text drawn.
fn lowest_line(runtime: &WidgetRuntime, output: [u32; 2]) -> Vec2 {
    let mut glyphs: Vec<[f32; 4]> = Vec::new();
    let mut scene = runtime.lock();
    let frame = scene
        .frame(output, DVec3::ZERO, None, &no_images)
        .expect("a frame");
    for batch in &frame.screen.batches {
        let text =
            |kind: u32| kind == helio_ui_api::KIND_GLYPH || kind == helio_ui_api::KIND_FIELD_GLYPH;
        glyphs.extend(
            batch
                .primitives
                .iter()
                .filter(|p| text(p.info[0] & 0xff))
                .map(|p| p.rect),
        );
    }
    let lowest = glyphs
        .iter()
        .copied()
        .max_by(|a, b| a[1].total_cmp(&b[1]))
        .expect("text");
    let line: Vec<_> = glyphs
        .iter()
        .filter(|g| (g[1] - lowest[1]).abs() < lowest[3])
        .collect();
    let left = line.iter().map(|g| g[0]).fold(f32::MAX, f32::min);
    let right = line.iter().map(|g| g[0] + g[2]).fold(f32::MIN, f32::max);
    Vec2::new((left + right) * 0.5, lowest[1] + lowest[3] * 0.5)
}

fn click(runtime: &WidgetRuntime, at: Vec2) -> Vec<interaction::Raised> {
    let mut scene = runtime.lock();
    let mut raised = interaction::handle(&mut scene, Pointer::Moved(at));
    raised.extend(interaction::handle(&mut scene, Pointer::Down(at)));
    raised.extend(interaction::handle(&mut scene, Pointer::Up(at)));
    raised
}

#[test]
fn an_option_of_an_open_list_is_clicked_where_it_is_drawn() {
    let mut menu = WidgetAsset::new();
    menu.design_size = Vec2::new(1280.0, 720.0);
    let root = menu.root.id;
    let quality = add(
        &mut menu,
        root,
        Kind::ComboBox,
        "Quality",
        [500.0, 100.0, 200.0, 40.0],
    );
    set(&mut menu, quality, "options", json!("Low\nMedium\nHigh"));
    let (world, runtime) = shown("sizes/list.widget", &menu);
    for output in [[1920, 1080], [2560, 1440], [2049, 1152], [1080, 1080]] {
        let scale = output[1] as f32 / 720.0;
        show(&runtime, output);
        let combo = Vec2::new(600.0 * scale, 120.0 * scale);
        click(&runtime, combo);
        let last = lowest_line(&runtime, output);
        assert!(last.y > 140.0 * scale, "{output:?}: no list under the box");
        let raised = click(&runtime, last);
        let chosen = raised.iter().find_map(|r| r.value.clone());
        assert_eq!(chosen, Some(json!(2)), "{output:?}");
        // Back to the first option for the next size.
        click(&runtime, combo);
        show(&runtime, output);
        let first = Vec2::new(last.x, last.y - 2.0 * 30.0 * scale);
        click(&runtime, first);
        runtime.lock().sync(&world);
    }
}
