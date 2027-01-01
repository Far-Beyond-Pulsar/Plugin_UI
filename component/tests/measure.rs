//! CPU time and allocations a frame the runtime widgets cost, measured with a
//! counting allocator on one thread: a static HUD, one changing number, and
//! 100 widgets of which some change, and 1 and 100 playing an animation.
//! In release, also an inventory of 300 slots, as a markdown table.
//! Fails if a static HUD or inventory allocates.
//!
//! `cargo test --release -p widget_component --test measure`

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

use common::*;
use glam::DVec3;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::Transform;
use serde_json::json;
use widget_asset::model::schema::ValueClass;
use widget_asset::model::{Kind, PlayMode, TrackTarget};
use widget_component::WidgetComponent;
use widget_component::runtime::{WidgetRuntime, ensure_runtime};

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
    });
}

// SAFETY: every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's contract is the system allocator's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: as above.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const VIEW: [u32; 2] = [1920, 1080];
const FRAMES: u32 = 600;

/// One frame as a renderer's host part runs it.
fn widget_frame(runtime: &WidgetRuntime, world: &World) {
    let mut scene = runtime.lock();
    scene.sync(world);
    std::hint::black_box(scene.frame(VIEW, DVec3::ZERO, None, &no_images));
}

/// The means of one measured frame.
struct Cost {
    us: f64,
    allocations: u64,
    reads: f64,
    layouts: f64,
    repaints: f64,
    resolves: u64,
}

/// The mean time and allocations of `FRAMES` frames, each after `change`
/// (which is not measured).
fn run(
    name: &str,
    runtime: &WidgetRuntime,
    world: &mut World,
    change: impl FnMut(&mut World, u32),
) -> u64 {
    let cost = measure(runtime, world, change);
    println!(
        "{name}: {:.2} us and {:.1} allocations a frame; per frame {:.2} reads, {:.2} layouts, {:.2} repaints, {} resolves",
        cost.us,
        cost.allocations as f64 / f64::from(FRAMES),
        cost.reads,
        cost.layouts,
        cost.repaints,
        cost.resolves,
    );
    cost.allocations
}

fn measure(
    runtime: &WidgetRuntime,
    world: &mut World,
    mut change: impl FnMut(&mut World, u32),
) -> Cost {
    // Warm up: glyphs, shaped strings and buffers.
    for i in 0..FRAMES {
        change(world, i);
        widget_frame(runtime, world);
    }
    let mut spent = Duration::ZERO;
    let mut allocations = 0;
    let before = runtime.lock().stats;
    for i in 0..FRAMES {
        change(world, i);
        // A game's world changes every frame; the widgets must not care.
        ALLOCATIONS.with(|n| n.set(0));
        COUNTING.with(|on| on.set(true));
        let started = Instant::now();
        widget_frame(runtime, world);
        spent += started.elapsed();
        COUNTING.with(|on| on.set(false));
        allocations += ALLOCATIONS.with(Cell::get);
    }
    let after = runtime.lock().stats;
    let per_frame = |n: u64| n as f64 / f64::from(FRAMES);
    Cost {
        us: spent.as_secs_f64() * 1e6 / f64::from(FRAMES),
        allocations,
        reads: per_frame(after.reads - before.reads),
        layouts: per_frame(after.layouts - before.layouts),
        repaints: per_frame(after.paints - before.paints),
        resolves: after.resolves - before.resolves,
    }
}

fn score(world: &mut World, entity: Entity, value: u32) {
    WidgetComponent::set_parameter(
        world,
        entity,
        "score",
        ValueClass::Text,
        json!(format!("{}", 1000 + value % 100)),
    )
    .expect("set");
}

/// The HUD with a looping animation that fades and slides its panel, as a menu
/// opens, or that moves it on its canvas, which lays the widget out.
fn animated(laid_out: bool) -> widget_asset::model::WidgetAsset {
    use pulsar_keyframes::{TICKS_PER_SECOND, Value};
    let mut w = hud();
    let node = w.root.children[0].id;
    let id = w.add_animation("Show");
    let target = |prop: &str| TrackTarget::Prop {
        node,
        prop: prop.into(),
    };
    let a = w.animation_mut(id).expect("animation");
    (a.autoplay, a.mode) = (true, PlayMode::PingPong);
    for (t, at) in [(0, 0.0), (TICKS_PER_SECOND, 1.0)] {
        if laid_out {
            let place = TrackTarget::Slot {
                node,
                slot: "offsets".into(),
            };
            let offsets = vec![20.0, 20.0 + 50.0 * at, 300.0, 120.0];
            a.set_key(&place, t, Value::Vector(offsets));
        } else {
            a.set_key(&target("opacity"), t, Value::Number(at));
            a.set_key(&target("translate"), t, Value::Vector(vec![50.0 * at, 0.0]));
        }
    }
    w
}

/// `count` animated widgets, the animation system included.
fn run_animated(name: &str, file: &str, count: usize) {
    let mut world = World::new();
    for _ in 0..count {
        spawn(&mut world, file, [0.0; 3]);
    }
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let hub = pulsar_events::EventHub::new();
    let mut state = pulsar_world_registry::ComponentRuntimeState::default();
    let mut spent = Duration::ZERO;
    run(name, &runtime, &mut world, |world, _| {
        let started = Instant::now();
        widget_component::animation::system(&mut pulsar_world_registry::SystemContext {
            world,
            events: &hub,
            delta_seconds: 1.0 / 60.0,
            runtime: &mut state,
        });
        spent += started.elapsed();
    });
    println!(
        "  and the animation system: {:.2} us a frame",
        spent.as_secs_f64() * 1e6 / f64::from(FRAMES * 2)
    );
}

/// Slots of the inventory, in `COLUMNS` columns, all on screen at once.
const SLOTS: usize = 300;
const COLUMNS: usize = 20;

/// One screen widget at 1920 by 1080: `SLOTS` buttons of 80 by 64 on a canvas,
/// each with a text child bound to its own text parameter `slot<n>` (the count
/// of what it holds).
fn inventory() -> widget_asset::model::WidgetAsset {
    let mut w = widget_asset::model::WidgetAsset::new();
    w.design_size = widget_asset::model::Vec2::new(1920.0, 1080.0);
    let root = w.root.id;
    for n in 0..SLOTS {
        let at = [
            100.0 + (n % COLUMNS) as f32 * 86.0,
            20.0 + (n / COLUMNS) as f32 * 70.0,
            80.0,
            64.0,
        ];
        let button = add(&mut w, root, Kind::Button, &format!("Slot{n}"), at);
        let label = w.new_node(Kind::Text);
        let id = label.id;
        w.add(button, None, label).expect("label");
        let parameter = w.add_parameter(&format!("slot{n}"), ValueClass::Text);
        w.link_parameter(parameter, id, "text").expect("linked");
        w.adopt_value(parameter, json!("1"));
    }
    w
}

/// The inventory: nothing changing, one slot changing every frame, and many.
/// A changed slot takes one of 99 counts, all of them seen while warming up.
/// Setting the parameters is not measured; the frame that takes them in is.
fn run_inventory() {
    let path = write("measure_inventory.widget", &inventory());
    let mut world = World::new();
    let entity = spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    println!();
    println!(
        "| inventory of {SLOTS} slots | us a frame | allocations a frame | reads | layouts | repaints | resolves |"
    );
    println!("|---|---|---|---|---|---|---|");
    for changing in [0, 1, SLOTS / 10, SLOTS] {
        let names: Vec<String> = (0..changing)
            .map(|k| format!("slot{}", k * SLOTS / changing))
            .collect();
        let cost = measure(&runtime, &mut world, |world, i| {
            for (k, name) in names.iter().enumerate() {
                let count = 1 + (i as usize + k) % 99;
                let value = json!(count.to_string());
                WidgetComponent::set_parameter(world, entity, name, ValueClass::Text, value)
                    .expect("set");
            }
        });
        println!(
            "| {changing} changing | {:.2} | {:.1} | {:.2} | {:.2} | {:.2} | {} |",
            cost.us,
            cost.allocations as f64 / f64::from(FRAMES),
            cost.reads,
            cost.layouts,
            cost.repaints,
            cost.resolves,
        );
        if changing == 0 {
            assert_eq!(
                cost.allocations, 0,
                "a static inventory must allocate nothing"
            );
        }
    }
    let primitives = runtime.lock().build_screen(VIEW, None, &no_images).batches[0]
        .primitives
        .len();
    println!("\nthe inventory is {primitives} primitives in its first draw call");
}

/// What the retained runtime replaces: resolving, laying out and listing the
/// drawing commands of every widget every frame (before any primitive, glyph
/// or upload).
fn baseline(widgets: u32) {
    let widget = hud();
    let library = std::collections::HashMap::new();
    let text = widget_component::text_system();
    let mut spent = Duration::ZERO;
    let mut allocations = 0;
    for i in 0..FRAMES + 10 {
        ALLOCATIONS.with(|n| n.set(0));
        COUNTING.with(|on| on.set(true));
        let started = Instant::now();
        for _ in 0..widgets {
            let mut tree = widget_asset::resolve::resolve(&widget, &library);
            widget_asset::layout::layout(
                &mut tree,
                widget_asset::model::Vec2::new(1280.0, 720.0),
                text.as_ref(),
            );
            std::hint::black_box(widget_asset::display::build(&tree, &Default::default()));
        }
        COUNTING.with(|on| on.set(false));
        if i >= 10 {
            spent += started.elapsed();
            allocations += ALLOCATIONS.with(Cell::get);
        }
    }
    println!(
        "baseline, re-resolving {widgets} widget(s) every frame: {:.2} us and {:.1} allocations a frame",
        spent.as_secs_f64() * 1e6 / f64::from(FRAMES),
        allocations as f64 / f64::from(FRAMES),
    );
}

fn main() {
    // This target has no test harness, but test runners still ask it what it holds: one test.
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--list") {
        if !args.iter().any(|arg| arg == "--ignored") {
            println!("measure: test");
        }
        return;
    }
    let path = write("measure.widget", &hud());

    let mut world = World::new();
    let hud_entity = spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    // Something else in the world moves every frame, as in a running game.
    let mover = world.spawn();
    world.insert(mover, Transform::default());
    let idle = run("static HUD", &runtime, &mut world, move |world, i| {
        if let Some(mut transform) = world.get_mut::<Transform>(mover) {
            transform.get_mut().position[0] = f64::from(i);
        }
    });
    assert_eq!(idle, 0, "a static HUD must allocate nothing");
    run(
        "one number changing every frame",
        &runtime,
        &mut world,
        |world, i| {
            score(world, hud_entity, i);
        },
    );
    let primitives = runtime.lock().build_screen(VIEW, None, &no_images).batches[0]
        .primitives
        .len();
    println!("the HUD is {primitives} primitives, one draw call");

    baseline(1);
    baseline(100);

    let mut world = World::new();
    let many: Vec<Entity> = (0..100)
        .map(|_| spawn(&mut world, &path, [0.0; 3]))
        .collect();
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let idle = run("100 static widgets", &runtime, &mut world, |_, _| {});
    assert_eq!(idle, 0, "static widgets must allocate nothing");
    run(
        "100 widgets, 5 numbers changing",
        &runtime,
        &mut world,
        |world, i| {
            for k in 0..5 {
                score(world, many[k * 17], i + k as u32);
            }
        },
    );

    let slides = write("measure_slides.widget", &animated(false));
    let moves = write("measure_moves.widget", &animated(true));
    run_animated("100 widgets, none animated", &path, 100);
    run_animated("1 widget fading and sliding", &slides, 1);
    run_animated("100 widgets fading and sliding", &slides, 100);
    run_animated("1 widget moving on its canvas", &moves, 1);

    // Too slow to say anything unoptimised.
    if !cfg!(debug_assertions) {
        run_inventory();
    }
}
