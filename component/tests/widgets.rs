//! The runtime widgets of a world, end to end without a GPU: loading,
//! parameters and what they dirty, scripts' errors, hit testing and clicks,
//! world widgets, and cooking.

#![expect(clippy::disallowed_methods)]

mod common;

use pulsar_world_registry::pulsar_scene_model::TransformValue;
use pulsar_world_registry::pulsar_scene_model::drawn_view::DrawnView;
use std::sync::{Arc, RwLock};

use common::*;
use glam::{DVec3, Mat4, Vec3};
use pulsar_scenedb::gpu::TextureStore;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::{Parent, Visibility};
use serde_json::json;
use widget_asset::display::PreviewState;
use widget_asset::model::schema::{Kind, ValueClass};
use widget_asset::model::{Asset, ParameterId, Vec2, WidgetAsset};
use widget_component::events::ButtonPhase;
use widget_component::interaction::{self, Pointer};
use widget_component::navigation::{Direction, Nav};
use widget_component::paint::Image;
use widget_component::runtime::{PointerCamera, WidgetRuntime, ensure_runtime};
use widget_component::{WidgetComponent, report};

const VIEW: [u32; 2] = [1280, 720];

fn frame(runtime: &WidgetRuntime, world: &World) -> Option<Arc<helio_ui_api::UiFrame>> {
    let mut scene = runtime.lock();
    scene.sync(world);
    scene.frame(VIEW, DVec3::ZERO, None, &no_images)
}

fn set_text(world: &mut World, entity: Entity, name: &str, value: &str) {
    WidgetComponent::set_parameter(world, entity, name, ValueClass::Text, json!(value))
        .expect("set");
}

#[test]
fn an_unchanged_widget_costs_nothing_and_a_change_costs_what_it_changes() {
    let mut world = World::new();
    let path = write("hud_dirty.widget", &hud());
    let widgets: Vec<Entity> = (0..20)
        .map(|_| spawn(&mut world, &path, [0.0; 3]))
        .collect();
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let first = frame(&runtime, &world).expect("a frame");
    assert_eq!(first.screen.batches.len(), 20);
    let built = runtime.lock().stats;
    assert_eq!((built.resolves, built.layouts, built.paints), (20, 20, 20));

    // Nothing changed: the same frame, nothing read.
    let again = frame(&runtime, &world).expect("a frame");
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(runtime.lock().stats, built);

    // The same value again writes nothing.
    set_text(&mut world, widgets[3], "score", "0");
    let same = frame(&runtime, &world).expect("a frame");
    assert!(Arc::ptr_eq(&first, &same));
    assert_eq!(runtime.lock().stats, built);

    // A colour: one widget repainted, nothing resolved or laid out.
    WidgetComponent::set_parameter(
        &mut world,
        widgets[3],
        "bar",
        ValueClass::Color,
        json!("#ff0000"),
    )
    .expect("set");
    let coloured = frame(&runtime, &world).expect("a frame");
    let stats = runtime.lock().stats;
    assert_eq!((stats.resolves, stats.layouts, stats.paints), (20, 20, 21));
    let changed = coloured
        .screen
        .batches
        .iter()
        .zip(&first.screen.batches)
        .filter(|(a, b)| !Arc::ptr_eq(&a.primitives, &b.primitives))
        .count();
    assert_eq!(changed, 1);

    // A number shown as text that now takes more room: that one widget is
    // laid out again.
    set_text(&mut world, widgets[3], "score", "1234567");
    frame(&runtime, &world).expect("a frame");
    let stats = runtime.lock().stats;
    assert_eq!((stats.resolves, stats.layouts, stats.paints), (20, 21, 22));

    // Hiding the object removes its widget and touches no other.
    world.insert(
        widgets[0],
        Visibility {
            visible: false,
            locked: false,
        },
    );
    let hidden = frame(&runtime, &world).expect("a frame");
    assert_eq!(hidden.screen.batches.len(), 19);
    assert_eq!(runtime.lock().stats.paints, 22);

    // A child of the hidden object is hidden with it, and shown again when it
    // is moved out from under it.
    world.insert(widgets[1], Parent(widgets[0]));
    let under = frame(&runtime, &world).expect("a frame");
    assert_eq!(under.screen.batches.len(), 18);
    world.remove::<Parent>(widgets[1]);
    let out = frame(&runtime, &world).expect("a frame");
    assert_eq!(out.screen.batches.len(), 19);

    // Despawned widgets leave.
    for entity in widgets {
        world.despawn(entity);
    }
    assert!(frame(&runtime, &world).is_none());
}

/// A renderer keeps the batch it drew while its key and revision stay, so a
/// layer for another output size must not come with the old size's revision.
#[test]
fn a_new_output_size_gives_an_unchanged_widget_a_new_revision() {
    let mut world = World::new();
    let path = write("hud_resized.widget", &hud());
    spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let batch = |size: [u32; 2]| {
        let mut scene = runtime.lock();
        scene.sync(&world);
        let frame = scene.frame(size, DVec3::ZERO, None, &no_images);
        frame.expect("a frame").screen.batches[0].clone()
    };
    let (small, large) = (batch(VIEW), batch([1920, 1200]));
    assert_eq!(small.key, large.key);
    assert!(small.primitives != large.primitives);
    assert_ne!(small.revision, large.revision);
    // Back at the first size, whose view is kept: its own again.
    assert_eq!(batch(VIEW).revision, small.revision);
}

/// A widget shows only once something enables it.
#[test]
fn a_new_widget_is_disabled_and_draws_nothing_until_enabled() {
    assert!(!WidgetComponent::default().enabled);
    let mut world = World::new();
    let path = write("hud_disabled.widget", &hud());
    let entity = spawn(&mut world, &path, [0.0; 3]);
    world
        .get_mut::<WidgetComponent>(entity)
        .expect("component")
        .enabled = false;
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let drawn = |world: &World| {
        frame(&runtime, world).map_or(0, |f| f.screen.batches.len() + f.world.batches.len())
    };
    assert_eq!(drawn(&world), 0);
    world
        .get_mut::<WidgetComponent>(entity)
        .expect("component")
        .enabled = true;
    assert_eq!(drawn(&world), 1);
}

#[test]
fn getters_return_what_was_set_else_the_default_and_mistakes_are_reported_once() {
    let mut world = World::new();
    let path = write("hud_report.widget", &hud());
    let entity = spawn(&mut world, &path, [0.0; 3]);
    let read = |world: &World, name: &str, class: ValueClass| {
        world
            .get::<WidgetComponent>(entity)
            .expect("component")
            .parameter_value(name, class)
    };
    assert_eq!(read(&world, "score", ValueClass::Text), json!("0"));
    set_text(&mut world, entity, "score", "42");
    assert_eq!(read(&world, "score", ValueClass::Text), json!("42"));

    // A wrong name and a wrong type are each reported once, naming the widget
    // and the parameter, and change nothing.
    for _ in 0..3 {
        set_text(&mut world, entity, "scoer", "1");
        set_text(&mut world, entity, "health", "full");
    }
    let titles = report::titles();
    let about = |needle: &str| {
        titles
            .iter()
            .filter(|t| t.contains("hud_report.widget") && t.contains(needle))
            .count()
    };
    assert_eq!(about("`scoer`"), 1, "{titles:?}");
    assert_eq!(about("`health`"), 1, "{titles:?}");
    let parameters = world
        .get::<WidgetComponent>(entity)
        .expect("component")
        .parameters
        .clone();
    assert_eq!(parameters.len(), 1);
}

#[test]
fn a_button_is_hovered_pressed_and_clicked_and_claims_its_press() {
    let mut world = World::new();
    let path = write("hud_click.widget", &hud());
    let entity = spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    // At twice the design height, pointer pixels are twice the design units.
    let size = [2560u32, 1440u32];
    {
        let mut scene = runtime.lock();
        scene.sync(&world);
        scene.frame(size, DVec3::ZERO, None, &no_images);
        scene.pointer_view = Some((
            size,
            PointerCamera {
                view_proj: Mat4::IDENTITY,
                view: Mat4::IDENTITY,
                origin: DVec3::ZERO,
            },
        ));
    }
    let on_button = Vec2::new(80.0 * 2.0, 180.0 * 2.0);
    let on_panel = Vec2::new(40.0 * 2.0, 40.0 * 2.0);
    let outside = Vec2::new(900.0 * 2.0, 600.0 * 2.0);
    assert!(interaction::claims(
        &world,
        f64::from(on_button.x),
        f64::from(on_button.y)
    ));
    assert!(!interaction::claims(
        &world,
        f64::from(on_panel.x),
        f64::from(on_panel.y)
    ));
    assert!(!interaction::claims(
        &world,
        f64::from(outside.x),
        f64::from(outside.y)
    ));

    let mut scene = runtime.lock();
    let hit = interaction::hit(&scene, on_button).expect("the button");
    assert_eq!(
        (hit.name.as_str(), hit.action.as_str()),
        ("PauseButton", "pause")
    );
    interaction::handle(&mut scene, Pointer::Moved(on_button));
    assert_eq!(
        interaction::look(&scene, entity, &hit.node),
        PreviewState::Hovered
    );
    interaction::handle(&mut scene, Pointer::Down(on_button));
    assert_eq!(
        interaction::look(&scene, entity, &hit.node),
        PreviewState::Pressed
    );
    let phases = |raised: &[interaction::Raised]| -> Vec<ButtonPhase> {
        raised.iter().map(|r| r.phase).collect()
    };
    // Released elsewhere: no click.
    let raised = interaction::handle(&mut scene, Pointer::Up(outside));
    assert_eq!(phases(&raised), [ButtonPhase::Released]);
    let raised = interaction::handle(&mut scene, Pointer::Moved(outside));
    assert_eq!(phases(&raised), [ButtonPhase::Unhovered]);
    let raised = interaction::handle(&mut scene, Pointer::Down(on_button));
    assert_eq!(
        phases(&raised),
        [ButtonPhase::Hovered, ButtonPhase::Pressed]
    );
    let mut raised = interaction::handle(&mut scene, Pointer::Up(on_button));
    assert_eq!(
        phases(&raised),
        [ButtonPhase::Released, ButtonPhase::Clicked]
    );
    let click = raised.pop().expect("a click");
    assert_eq!(click.widget, entity);
    let action = click.action.expect("the button names an action");
    assert_eq!(
        (action.action.as_str(), action.node.as_str()),
        ("pause", "PauseButton")
    );
}

#[test]
fn clicks_arrive_as_the_component_event() {
    use pulsar_events::gamma::{Channel, SubscribeOptions};
    let mut world = World::new();
    let path = write("hud_event.widget", &hud());
    let entity = spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    {
        let mut scene = runtime.lock();
        scene.sync(&world);
        scene.frame(VIEW, DVec3::ZERO, None, &no_images);
        scene.pointer_view = Some((
            VIEW,
            PointerCamera {
                view_proj: Mat4::IDENTITY,
                view: Mat4::IDENTITY,
                origin: DVec3::ZERO,
            },
        ));
    }
    let hub = pulsar_events::EventHub::new();
    pulsar_world_registry::register_component_events(&hub).expect("events");
    // The button's own event, as a session declares it.
    let (widget_id, button) = {
        let scene = runtime.lock();
        let (_, loaded) = scene.instances[&entity].widget.as_ref().expect("loaded");
        let buttons = widget_component::events::operated(&loaded.asset, &loaded.library);
        (loaded.asset.id.clone(), buttons[0].key.clone())
    };
    let own = hub
        .register(
            widget_component::events::descriptor(
                &widget_id,
                &button,
                Kind::Button,
                ButtonPhase::Clicked,
            ),
            pulsar_events::EventCategory::Custom("Widgets".into()),
        )
        .expect("declared");
    let own_heard = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = own_heard.clone();
    let _own_subscription = hub.bus().subscribe_dyn(
        own,
        SubscribeOptions {
            channel: Channel::Entity(entity.bits()),
            ..Default::default()
        },
        Box::new(move |_: &pulsar_events::gamma::DynEvent| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }),
    );
    let id = hub
        .descriptor_by_name("WidgetComponent.on_action")
        .expect("declared")
        .id;
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = heard.clone();
    let _subscription = hub.bus().subscribe_dyn(
        id,
        SubscribeOptions {
            channel: Channel::Entity(entity.bits()),
            ..Default::default()
        },
        Box::new(move |event: &pulsar_events::gamma::DynEvent| {
            sink.lock().expect("lock").push(event.fields.len())
        }),
    );
    let mut state = pulsar_world_registry::ComponentRuntimeState::default();
    let mut tick = |world: &mut World| {
        interaction::system(&mut pulsar_world_registry::SystemContext {
            world,
            events: &hub,
            delta_seconds: 0.016,
            runtime: &mut state,
        });
        pulsar_world_registry::flush_component_events(world, &hub);
        hub.flush(pulsar_events::FlushPoint::AfterSystems);
    };
    tick(&mut world);
    let at = (80.0, 180.0);
    hub.publish(
        Channel::Global,
        pulsar_events::builtin::PointerClaimedDown {
            button: 0,
            x: at.0,
            y: at.1,
        },
    );
    hub.publish(
        Channel::Global,
        pulsar_events::builtin::PointerClaimedUp {
            button: 0,
            x: at.0,
            y: at.1,
        },
    );
    hub.flush(pulsar_events::FlushPoint::AfterInput);
    tick(&mut world);
    tick(&mut world);
    assert_eq!(heard.lock().expect("lock").len(), 1);
    assert_eq!(own_heard.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn a_world_widget_stands_at_its_object_and_is_clicked_through_the_camera() {
    let mut world = World::new();
    let mut sign = WidgetAsset::new();
    sign.design_size = Vec2::new(200.0, 100.0);
    let root = sign.root.id;
    let button = add(
        &mut sign,
        root,
        Kind::Button,
        "Go",
        [0.0, 0.0, 200.0, 100.0],
    );
    set(&mut sign, button, "action", json!("go"));
    let path = write("sign.widget", &sign);
    let entity = world.spawn();
    world.insert(
        entity,
        pulsar_world_registry::pulsar_scene_model::Transform::new(TransformValue {
            position: [1_000_000.0, 0.0, -5.0],
            ..Default::default()
        }),
    );
    world.insert(
        entity,
        WidgetComponent {
            enabled: true,
            widget_asset: path.as_str().into(),
            world_space: true,
            face_camera: false,
            world_width: 2.0,
            ..Default::default()
        },
    );
    load(&mut world, entity);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    // The frame's origin is at the camera, a million metres from the
    // world's: the placement is exact all the same.
    let origin = DVec3::new(1_000_000.0, 0.0, 0.0);
    let mut scene = runtime.lock();
    scene.sync(&world);
    let first = scene
        .frame(VIEW, origin, None, &no_images)
        .expect("a frame");
    assert!(first.screen.batches.is_empty());
    assert_eq!(first.world.batches.len(), 1);
    let row = first.placements.rows[first.world.batches[0].placement as usize];
    assert_eq!(row.centre[..3], [0.0, 0.0, -5.0]);
    assert_eq!(row.down[3], 0.01, "2 m over 200 units");

    let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
    let proj = helio_core::depth::perspective(1.0, 16.0 / 9.0, 0.1);
    scene.pointer_view = Some((
        VIEW,
        PointerCamera {
            view_proj: proj * view,
            view,
            origin,
        },
    ));
    assert!(interaction::hit(&scene, Vec2::new(640.0, 360.0)).is_some());
    assert!(interaction::hit(&scene, Vec2::new(20.0, 20.0)).is_none());
    drop(scene);

    // Moving the object moves the placement and rebuilds no primitive.
    let paints = runtime.lock().stats.paints;
    world
        .get_mut::<pulsar_world_registry::pulsar_scene_model::Transform>(entity)
        .expect("transform")
        .get_mut()
        .position[0] += 1.5;
    let mut scene = runtime.lock();
    scene.sync(&world);
    let moved = scene
        .frame(VIEW, origin, None, &no_images)
        .expect("a frame");
    assert!(Arc::ptr_eq(&moved.world, &first.world));
    assert_eq!(scene.stats.paints, paints);
    let row = moved.placements.rows[moved.world.batches[0].placement as usize];
    assert_eq!(row.centre[0], 1.5);
}

#[test]
fn small_screen_text_is_a_pixel_raster_and_world_text_a_distance_field() {
    let mut world = World::new();
    let path = write("hud_glyphs.widget", &hud());
    spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let screen = frame(&runtime, &world).expect("a frame");
    let kinds: Vec<u32> = screen.screen.batches[0]
        .primitives
        .iter()
        .map(|p| p.info[0] & helio_ui_api::KIND_MASK)
        .collect();
    assert!(kinds.contains(&helio_ui_api::KIND_GLYPH));
    assert!(!kinds.contains(&helio_ui_api::KIND_FIELD_GLYPH));
    assert!(kinds.contains(&helio_ui_api::KIND_SHADOW));
    assert!(kinds.contains(&helio_ui_api::KIND_BOX));
    // Boxes sit on whole pixels.
    for p in screen.screen.batches[0]
        .primitives
        .iter()
        .filter(|p| p.info[0] & helio_ui_api::KIND_MASK == helio_ui_api::KIND_BOX)
    {
        assert!(p.rect.iter().all(|v| v.fract() == 0.0), "{:?}", p.rect);
    }
}

#[test]
fn a_widget_that_instances_another_loads_it_and_cooks_with_its_files() {
    let mut inner = WidgetAsset::new();
    let root = inner.root.id;
    let image = add(
        &mut inner,
        root,
        Kind::Image,
        "Icon",
        [0.0, 0.0, 32.0, 32.0],
    );
    set(&mut inner, image, "source", json!("ui/coin.png"));
    write("ui/icon.widget", &inner);
    let mut outer = WidgetAsset::new();
    let instance = outer.new_instance(inner.id.clone(), "Icon");
    let root = outer.root.id;
    outer.add(root, None, instance).expect("instance");
    let name = write("ui/outer.widget", &outer);
    std::fs::write(project().join("ui/coin.png"), b"not really").expect("image");

    let loaded = widget_component::assets::load_from(project(), &name).expect("loads");
    assert_eq!(loaded.library.len(), 1);
    assert_eq!(loaded.images, vec!["ui/coin.png".to_string()]);

    let source = project().join(&name);
    let cooked = widget_component::assets::cook(&plugin_editor_api::CookContext {
        project_root: project(),
        source_path: &source,
        content_path: std::path::Path::new("assets/ui/outer.widget"),
        optimization: Default::default(),
    })
    .expect("cooks");
    assert_eq!(cooked.dependencies, vec!["ui/icon.widget".to_string()]);
    let text = String::from_utf8(cooked.files[0].bytes.clone()).expect("utf-8");
    assert!(text.contains("cooked_dependencies"), "{text}");

    // A packaged game: only the shipped files, where the packer puts them
    // (under `assets/`), and no library to scan. Every reference the cooked
    // widget holds must name a file that is there as written.
    let shipped = project().join("shipped");
    std::fs::create_dir_all(shipped.join("assets/ui")).expect("dirs");
    std::fs::write(shipped.join("assets/ui/outer.widget"), &text).expect("write");
    std::fs::copy(
        project().join("ui/icon.widget"),
        shipped.join("assets/ui/icon.widget"),
    )
    .expect("copy");
    let packaged =
        widget_component::assets::load_from(&shipped, "assets/ui/outer.widget").expect("loads");
    assert_eq!(packaged.library.len(), 1);
    assert!(WidgetAsset::parse(&text).is_ok());

    // The widget that holds the image names it where it ships.
    let source = project().join("ui/icon.widget");
    let cooked = widget_component::assets::cook(&plugin_editor_api::CookContext {
        project_root: project(),
        source_path: &source,
        content_path: std::path::Path::new("assets/ui/icon.widget"),
        optimization: Default::default(),
    })
    .expect("cooks");
    assert_eq!(cooked.dependencies, vec!["ui/coin.png".to_string()]);
    let text = String::from_utf8(cooked.files[0].bytes.clone()).expect("utf-8");
    assert!(text.contains("\"assets/ui/coin.png\""), "{text}");
}

/// What a generated script node holds for a parameter: its permanent id, and
/// the widget it belongs to.
fn reference(widget: &WidgetAsset, name: &str) -> String {
    let parameter = widget.parameter_named(name).expect("parameter");
    ParameterId {
        id: parameter.id,
        widget: Some(widget.id.as_str()),
    }
    .to_string()
}

fn value(world: &World, entity: Entity, name: &str, class: ValueClass) -> serde_json::Value {
    world
        .get::<WidgetComponent>(entity)
        .expect("component")
        .parameter_value(name, class)
}

#[test]
fn a_parameter_is_set_and_read_by_its_id_across_a_rename() {
    let mut world = World::new();
    let widget = hud();
    let path = write("hud_ids.widget", &widget);
    let entity = spawn(&mut world, &path, [0.0; 3]);
    let score = reference(&widget, "score");
    set_text(&mut world, entity, &score, "7");
    assert_eq!(value(&world, entity, &score, ValueClass::Text), json!("7"));
    assert_eq!(value(&world, entity, "score", ValueClass::Text), json!("7"));
    let stored = world
        .get::<WidgetComponent>(entity)
        .expect("component")
        .parameters
        .clone();
    assert_eq!(stored.keys().collect::<Vec<_>>(), ["score"], "by name");

    // The parameter is renamed: the same reference still drives it.
    let mut renamed = widget.clone();
    for parameter in &mut renamed.parameters {
        if parameter.name == "score" {
            parameter.name = "points".into();
        }
    }
    let path = write("hud_ids_renamed.widget", &renamed);
    let entity = spawn(&mut world, &path, [0.0; 3]);
    set_text(&mut world, entity, &score, "9");
    assert_eq!(
        value(&world, entity, "points", ValueClass::Text),
        json!("9")
    );

    // A value the parameter already has writes nothing.
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let before = frame(&runtime, &world).expect("a frame");
    set_text(&mut world, entity, &score, "9");
    let after = frame(&runtime, &world).expect("a frame");
    assert!(Arc::ptr_eq(&before, &after));
}

#[test]
fn a_value_set_by_id_before_the_widget_loads_is_resolved_when_it_does() {
    let mut world = World::new();
    let widget = hud();
    let path = write("hud_early.widget", &widget);
    let score = reference(&widget, "score");
    let entity = world.spawn();
    world.insert(
        entity,
        pulsar_world_registry::pulsar_scene_model::Transform::new(TransformValue::default()),
    );
    world.insert(
        entity,
        WidgetComponent {
            enabled: true,
            widget_asset: path.as_str().into(),
            ..Default::default()
        },
    );
    set_text(&mut world, entity, &score, "31");
    assert_eq!(value(&world, entity, &score, ValueClass::Text), json!("31"));
    load(&mut world, entity);
    assert_eq!(
        value(&world, entity, "score", ValueClass::Text),
        json!("31")
    );
    // The next set writes it under the name and drops what was held by id.
    set_text(&mut world, entity, &score, "32");
    let stored = world
        .get::<WidgetComponent>(entity)
        .expect("component")
        .parameters
        .clone();
    assert_eq!(stored.keys().collect::<Vec<_>>(), ["score"]);
    assert_eq!(
        value(&world, entity, "score", ValueClass::Text),
        json!("32")
    );
}

#[test]
fn an_id_the_widget_no_longer_has_is_reported_once_and_changes_nothing() {
    let mut world = World::new();
    let widget = hud();
    let score = reference(&widget, "score");
    let other = reference(&hud(), "health");
    let mut removed = widget.clone();
    let id = removed.parameter_named("score").expect("parameter").id;
    removed.remove_parameter(id);
    let path = write("hud_removed.widget", &removed);
    let entity = spawn(&mut world, &path, [0.0; 3]);
    for _ in 0..3 {
        set_text(&mut world, entity, &score, "1");
        // A parameter of another widget is not this one's, whatever its id.
        WidgetComponent::set_parameter(&mut world, entity, &other, ValueClass::Float, json!(1.0))
            .expect("set");
    }
    let titles = report::titles();
    let about = |needle: &str| {
        titles
            .iter()
            .filter(|t| t.contains("hud_removed.widget") && t.contains(needle))
            .count()
    };
    assert_eq!(about(&score), 1, "{titles:?}");
    assert_eq!(about(&other), 1, "{titles:?}");
    assert!(
        world
            .get::<WidgetComponent>(entity)
            .expect("component")
            .parameters
            .is_empty()
    );
}

/// A 200 by 100 marker on an object at `position`, its bottom centre on it.
fn marker(world: &mut World, position: [f64; 3], keep_on_screen: bool) -> Entity {
    let mut marker = WidgetAsset::new();
    // The design height is the view's: one unit is one pixel.
    marker.design_size = Vec2::new(1280.0, 720.0);
    let root = marker.root.id;
    let button = add(
        &mut marker,
        root,
        Kind::Button,
        "Go",
        [0.0, 0.0, 200.0, 100.0],
    );
    set(&mut marker, button, "action", json!("go"));
    let path = write("marker.widget", &marker);
    let entity = spawn(world, &path, position);
    let mut component = world.get_mut::<WidgetComponent>(entity).expect("component");
    component.follow_object = true;
    component.keep_on_screen = keep_on_screen;
    component.screen_anchor = [0.5, 1.0];
    component.screen_size = [200.0, 100.0];
    drop(component);
    entity
}

/// Looking down -Z from a million metres out, 45 degrees to the top edge.
fn picture() -> DrawnView {
    let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
    let proj = helio_core::depth::perspective(std::f32::consts::FRAC_PI_2, 16.0 / 9.0, 0.1);
    DrawnView {
        eye: DVec3::new(1_000_000.0, 0.0, 0.0),
        view_proj: proj * view,
        size: VIEW,
    }
}

fn place(world: &mut World, entity: Entity, position: [f64; 3]) {
    world
        .get_mut::<pulsar_world_registry::pulsar_scene_model::Transform>(entity)
        .expect("transform")
        .get_mut()
        .position = position;
}

#[test]
fn a_widget_follows_its_object_across_the_picture() {
    let mut world = World::new();
    let still = write("hud_beside.widget", &hud());
    spawn(&mut world, &still, [0.0; 3]);
    let entity = marker(&mut world, [1_000_000.0, 0.0, -10.0], false);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let picture = picture();
    // The marker's box in the picture, where it is drawn.
    let shown = |world: &World, drawn: Option<&DrawnView>| {
        let mut scene = runtime.lock();
        scene.sync(world);
        let frame = scene
            .frame(VIEW, picture.eye, drawn, &no_images)
            .expect("a frame");
        let rect = frame.screen.batches.get(1).map(|b| b.primitives[0].rect);
        (frame, rect, scene.stats)
    };
    // Straight ahead: its bottom centre is the picture's centre.
    let (first, rect, stats) = shown(&world, Some(&picture));
    assert_eq!(rect, Some([540.0, 260.0, 200.0, 100.0]));
    // Nothing moved: the same frame.
    let (again, _, same) = shown(&world, Some(&picture));
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(same, stats);

    // It is clicked where it is drawn.
    let mut scene = runtime.lock();
    scene.pointer_view = Some((
        VIEW,
        PointerCamera {
            view_proj: picture.view_proj,
            view: Mat4::IDENTITY,
            origin: picture.eye,
        },
    ));
    assert!(interaction::hit(&scene, Vec2::new(640.0, 300.0)).is_some());
    drop(scene);

    // 5 m up at 10 m is half way to the top. Only the marker is painted again,
    // and nothing is laid out.
    place(&mut world, entity, [1_000_000.0, 5.0, -10.0]);
    let (_, rect, moved) = shown(&world, Some(&picture));
    assert_eq!(rect, Some([540.0, 80.0, 200.0, 100.0]));
    assert_eq!(moved.paints, stats.paints + 1);
    assert_eq!(
        (moved.layouts, moved.resolves),
        (stats.layouts, stats.resolves)
    );

    // A camera that moved is as good as an object that did.
    let turned = DrawnView {
        eye: picture.eye + DVec3::new(0.0, 5.0, 0.0),
        ..picture
    };
    assert_eq!(
        shown(&world, Some(&turned)).1,
        Some([540.0, 260.0, 200.0, 100.0])
    );

    // Behind the camera, and where nothing says what the picture shows, it is
    // hidden and takes no clicks.
    assert_eq!(shown(&world, None).1, None);
    place(&mut world, entity, [1_000_000.0, 0.0, 10.0]);
    assert_eq!(shown(&world, Some(&picture)).1, None);
    assert!(interaction::hit(&runtime.lock(), Vec2::new(640.0, 300.0)).is_none());
}

#[test]
fn a_following_widget_can_stop_at_the_edge() {
    let mut world = World::new();
    let entity = marker(&mut world, [1_000_000.0, 0.0, -10.0], true);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let picture = picture();
    let mut at = |position: [f64; 3]| {
        place(&mut world, entity, position);
        let mut scene = runtime.lock();
        scene.sync(&world);
        let frame = scene
            .frame(VIEW, picture.eye, Some(&picture), &no_images)
            .expect("a frame");
        let [x, y, ..] = frame.screen.batches[0].primitives[0].rect;
        [x, y]
    };
    assert_eq!(at([1_000_000.0, 0.0, -10.0]), [540.0, 260.0]);
    assert_eq!(at([1_000_100.0, 0.0, -10.0]), [1080.0, 260.0], "far right");
    assert_eq!(at([1_000_000.0, 100.0, -10.0]), [540.0, 0.0], "far up");
    // Behind: on the side it is on, straight behind at the bottom.
    assert_eq!(at([1_000_005.0, 0.0, 10.0]), [1080.0, 260.0]);
    assert_eq!(at([999_995.0, 0.0, 10.0]), [0.0, 260.0]);
    assert_eq!(at([1_000_000.0, 0.0, 10.0]), [540.0, 620.0]);
}

/// A ring is one primitive a segment, and its percent repaints it alone.
#[test]
fn a_ring_is_drawn_and_filled_by_a_parameter() {
    let mut ring = WidgetAsset::new();
    ring.design_size = Vec2::new(1280.0, 720.0);
    let root = ring.root.id;
    let node = add(
        &mut ring,
        root,
        Kind::RingProgress,
        "Ring",
        [10.0, 20.0, 100.0, 100.0],
    );
    set(&mut ring, node, "thickness", json!(10.0));
    set(&mut ring, node, "caps", json!("round"));
    let id = ring.add_parameter("done", ValueClass::Float);
    ring.link_parameter(id, node, "percent").expect("linked");
    ring.adopt_value(id, json!(0.25));
    let path = write("ring.widget", &ring);
    let mut world = World::new();
    let entity = spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let drawn = frame(&runtime, &world).expect("a frame");
    let [arc] = drawn.screen.batches[0].primitives[..] else {
        panic!("one primitive");
    };
    assert_eq!(
        arc.info[0],
        helio_ui_api::KIND_ARC | helio_ui_api::FLAG_ROUND_CAPS
    );
    assert_eq!(arc.rect, [10.0, 20.0, 100.0, 100.0]);
    assert_eq!(arc.uv[..3], [60.0, 70.0, 45.0]);
    assert_eq!(arc.border_softness[0], 10.0);
    let quarter = std::f32::consts::FRAC_PI_4;
    assert_eq!(
        arc.params,
        [std::f32::consts::PI, std::f32::consts::PI, quarter, quarter]
    );
    let before = runtime.lock().stats;
    WidgetComponent::set_parameter(&mut world, entity, "done", ValueClass::Float, json!(0.0))
        .expect("set");
    let empty = frame(&runtime, &world).expect("a frame");
    assert!(empty.screen.batches[0].primitives[0].params[3] < 0.0);
    let after = runtime.lock().stats;
    assert_eq!(
        (after.layouts, after.paints),
        (before.layouts, before.paints + 1)
    );
}

#[test]
fn a_hidden_hud_leaves_the_components_alone_and_the_widgets_that_stay() {
    let mut world = World::new();
    let path = write("hud_hidden.widget", &hud());
    let hud_widget = spawn(&mut world, &path, [0.0; 3]);
    let prompt = spawn(&mut world, &path, [0.0; 3]);
    world
        .get_mut::<WidgetComponent>(prompt)
        .expect("the prompt")
        .stays_in_cutscenes = true;
    let runtime = ensure_runtime(&mut world).expect("widgets");
    assert_eq!(
        frame(&runtime, &world)
            .expect("a frame")
            .screen
            .batches
            .len(),
        2
    );

    runtime.lock().set_presentation(true, 0, || None);
    let hidden = frame(&runtime, &world).expect("a frame");
    assert_eq!(hidden.screen.batches.len(), 1);
    assert!(
        world
            .get::<WidgetComponent>(hud_widget)
            .expect("there")
            .enabled
    );

    runtime.lock().set_presentation(false, 0, || None);
    assert_eq!(
        frame(&runtime, &world)
            .expect("a frame")
            .screen
            .batches
            .len(),
        2
    );
}

#[test]
fn a_subtitle_draws_over_the_bottom_of_the_safe_area_without_any_widget() {
    use pulsar_world_registry::pulsar_scene_model::presentation;

    let mut world = World::new();
    let staged = presentation::of(&mut world);
    let line = staged.show_subtitle(presentation::Subtitle::new("Hello there").said_by("Ada"));
    let runtime = ensure_runtime(&mut world).expect("a subtitle needs the runtime");
    let show = |world: &World| {
        runtime
            .lock()
            .set_presentation(staged.hud_hidden(), staged.subtitle_revision(), || {
                staged.subtitle()
            });
        frame(&runtime, world)
    };
    let first = show(&world).expect("a frame");
    let [batch] = &first.screen.batches[..] else {
        panic!("one batch");
    };
    let panel = batch.primitives[0];
    let bottom = panel.rect[1] + panel.rect[3];
    assert!((bottom - 720.0 * 0.95).abs() <= 1.0, "bottom {bottom}");
    assert!((panel.rect[0] + panel.rect[2] * 0.5 - 640.0).abs() <= 1.0);
    assert!(batch.primitives.len() > 1, "the letters");
    let again = show(&world).expect("a frame");
    assert!(Arc::ptr_eq(&first, &again), "unchanged costs nothing");

    drop(line);
    assert!(show(&world).is_none());
}

/// A loading screen covers the picture and every screen widget but those of the
/// objects it names, which draw over it.
#[test]
fn a_loading_screen_covers_all_but_the_widgets_it_names() {
    use pulsar_world_registry::pulsar_scene_model::presentation::{self, LoadingScreen};

    let mut world = World::new();
    let staged = presentation::of(&mut world);
    let at = |progress, over: &[Entity]| LoadingScreen {
        progress,
        over: over.to_vec(),
    };
    let screen = staged.show_loading(at(0.0, &[]));
    let runtime = ensure_runtime(&mut world).expect("a loading screen needs the runtime");
    let show = |world: &World| {
        runtime
            .lock()
            .set_loading(staged.loading_revision(), || staged.loading());
        frame(&runtime, world)
    };
    let empty = show(&world).expect("a frame");
    let [backdrop, track] = empty.screen.batches[0].primitives[..] else {
        panic!("the backdrop and an empty bar");
    };
    assert_eq!(backdrop.rect, [0.0, 0.0, 1280.0, 720.0]);
    assert!(Arc::ptr_eq(&empty, &show(&world).expect("a frame")));

    screen.set(at(0.5, &[]));
    let half = show(&world).expect("a frame");
    let bar = half.screen.batches[0].primitives[2];
    assert_eq!(bar.rect[0], track.rect[0]);
    assert!((bar.rect[2] - track.rect[2] * 0.5).abs() < 0.01);

    let path = write("loading_hud.widget", &hud());
    spawn(&mut world, &path, [0.0; 3]);
    let own = spawn(&mut world, &path, [0.0; 3]);
    let count =
        |frame: Option<Arc<helio_ui_api::UiFrame>>| frame.expect("a frame").screen.batches.len();
    assert_eq!(count(show(&world)), 1, "both widgets are under it");
    screen.set(at(0.5, &[own]));
    let over = show(&world).expect("a frame");
    assert_eq!(over.screen.batches.len(), 2);
    assert_eq!(over.screen.batches[0].primitives[0].rect, backdrop.rect);

    drop(screen);
    assert_eq!(count(show(&world)), 2, "the widgets, and no loading screen");
}

/// A replaced GPU device comes with a new texture store, where an image has
/// another slot, though the widget that shows it did not change.
#[test]
fn a_new_texture_store_paints_unchanged_widgets_again() {
    let mut world = World::new();
    let mut widget = hud();
    let root = widget.root.id;
    let icon = add(
        &mut widget,
        root,
        Kind::Image,
        "Icon",
        [0.0, 0.0, 32.0, 32.0],
    );
    set(&mut widget, icon, "source", json!("ui/icon.png"));
    let path = write("hud_new_store.widget", &widget);
    spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let revision = |store: &Arc<RwLock<TextureStore>>, slot: u32| {
        let mut scene = runtime.lock();
        scene.sync(&world);
        scene.set_texture_store(Some(store));
        let frame = scene.frame(VIEW, DVec3::ZERO, None, &|_, _| {
            Some(Image {
                slot,
                size: Vec2::new(32.0, 32.0),
            })
        });
        frame.expect("a frame").screen.batches[0].revision
    };
    let [first, second] = [(); 2].map(|()| Arc::new(RwLock::new(TextureStore::new(8))));
    let painted = revision(&first, 3);
    let stats = runtime.lock().stats;
    // The same store: nothing is painted.
    assert_eq!(revision(&first, 3), painted);
    assert_eq!(runtime.lock().stats, stats);
    // Another: painted once with the new slot, not laid out or resolved.
    assert_ne!(revision(&second, 5), painted);
    let again = runtime.lock().stats;
    assert_eq!(again.paints, stats.paints + 1);
    assert_eq!(
        (again.layouts, again.resolves),
        (stats.layouts, stats.resolves)
    );
}

/// A menu of two buttons, the second marked Focused First when asked.
fn menu(name: &str, second_first: bool) -> String {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(1280.0, 720.0);
    let root = w.root.id;
    let play = add(
        &mut w,
        root,
        Kind::Button,
        "Play",
        [20.0, 20.0, 120.0, 40.0],
    );
    set(&mut w, play, "action", json!("play"));
    let quit = add(
        &mut w,
        root,
        Kind::Button,
        "Quit",
        [20.0, 80.0, 120.0, 40.0],
    );
    set(&mut w, quit, "action", json!("quit"));
    set(&mut w, quit, "default_focus", json!(second_first));
    write(name, &w)
}

fn shown(world: &mut World, path: &str) -> (Entity, WidgetRuntime) {
    let entity = spawn(world, path, [0.0; 3]);
    let runtime = ensure_runtime(world).expect("widgets");
    frame(&runtime, world);
    runtime.lock().pointer_view = Some((
        VIEW,
        PointerCamera {
            view_proj: Mat4::IDENTITY,
            view: Mat4::IDENTITY,
            origin: DVec3::ZERO,
        },
    ));
    (entity, runtime)
}

fn focused_name(runtime: &WidgetRuntime, entity: Entity) -> Option<String> {
    let scene = runtime.lock();
    let (_, node) = interaction::focused(&scene)?;
    let (_, loaded) = scene.instances[&entity].widget.as_ref()?;
    widget_component::events::operated(&loaded.asset, &loaded.library)
        .into_iter()
        .find(|b| b.key == node)
        .map(|b| b.name)
}

#[test]
fn the_focus_moves_accepts_as_a_click_and_goes_back() {
    let mut world = World::new();
    let path = menu("menu_focus.widget", false);
    let (entity, runtime) = shown(&mut world, &path);
    let down = Nav::Move(Direction::Down);
    // In the game input mode nothing takes the focus.
    {
        let mut scene = runtime.lock();
        assert!(interaction::settle(&mut scene, false).is_empty());
        assert!(interaction::navigate(&mut scene, down, false).0.is_empty());
        // In the UI input mode the first key gives it, the next moves it.
        interaction::navigate(&mut scene, down, true);
    }
    assert_eq!(focused_name(&runtime, entity).as_deref(), Some("Play"));
    interaction::navigate(&mut runtime.lock(), down, true);
    assert_eq!(focused_name(&runtime, entity).as_deref(), Some("Quit"));

    let mut scene = runtime.lock();
    let (raised, _) = interaction::navigate(&mut scene, Nav::AcceptDown, true);
    assert_eq!(raised[0].phase, ButtonPhase::Pressed);
    let (raised, _) = interaction::navigate(&mut scene, Nav::AcceptUp, true);
    let phases: Vec<_> = raised.iter().map(|r| r.phase).collect();
    assert_eq!(phases, [ButtonPhase::Released, ButtonPhase::Clicked]);
    assert_eq!(raised[1].action.as_ref().expect("an action").action, "quit");

    let (_, back) = interaction::navigate(&mut scene, Nav::Back, true);
    let (widget, back) = back.expect("back");
    assert_eq!((widget, back.node.as_str()), (entity, "Quit"));
}

#[test]
fn a_marked_button_takes_the_focus_and_a_script_moves_it() {
    let mut world = World::new();
    let path = menu("menu_first.widget", true);
    let (entity, runtime) = shown(&mut world, &path);
    interaction::settle(&mut runtime.lock(), true);
    assert_eq!(focused_name(&runtime, entity).as_deref(), Some("Quit"));

    WidgetComponent::ask_focus(&mut world, entity, Some("Play".into())).expect("set");
    frame(&runtime, &world);
    interaction::settle(&mut runtime.lock(), true);
    assert_eq!(focused_name(&runtime, entity).as_deref(), Some("Play"));

    WidgetComponent::ask_focus(&mut world, entity, None).expect("clear");
    frame(&runtime, &world);
    interaction::settle(&mut runtime.lock(), false);
    assert_eq!(focused_name(&runtime, entity), None);

    // A hidden widget keeps no focus.
    interaction::settle(&mut runtime.lock(), true);
    world
        .get_mut::<WidgetComponent>(entity)
        .expect("component")
        .enabled = false;
    frame(&runtime, &world);
    interaction::settle(&mut runtime.lock(), true);
    assert!(interaction::focused(&runtime.lock()).is_none());
}
