//! Widget animations end to end without a GPU: what they show, what that
//! costs, what scripts ask of them and the events they raise.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use glam::DVec3;
use pulsar_events::gamma::{Channel, DynEvent, SubscribeOptions, SyncSubscription};
use pulsar_events::{EventHub, FlushPoint};
use pulsar_keyframes::{TICKS_PER_SECOND as S, Value};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::presentation;
use pulsar_world_registry::{ComponentRuntimeState, SystemContext};
use serde_json::{Value as Json, json};
use widget_asset::model::schema::{Kind, ValueClass};
use widget_asset::model::{
    AnimationClock, AnimationId, NodeId, PlayMode, TrackTarget, Vec2, WidgetAsset,
};
use widget_asset::parts::{Each, Order, Part};
use widget_component::events;
use widget_component::runtime::{Stats, WidgetRuntime, ensure_runtime};
use widget_component::{WidgetComponent, animation, report};

const VIEW: [u32; 2] = [1280, 720];

fn prop(node: NodeId, prop: &str) -> TrackTarget {
    TrackTarget::Prop {
        node,
        prop: prop.into(),
    }
}

/// `target` from `from` to `to` over a second, in a straight line.
fn line(w: &mut WidgetAsset, id: AnimationId, target: &TrackTarget, from: Value, to: Value) {
    let a = w.animation_mut(id).expect("animation");
    let ids = [a.set_key(target, 0, from), a.set_key(target, S, to)].into();
    let track = a.track_of(target).expect("track").id;
    let keys = &mut a.track_mut(track).expect("track").keys;
    pulsar_keyframes::set_interp(keys, &ids, pulsar_keyframes::Interp::Linear);
}

struct Menu {
    widget: WidgetAsset,
    panel: NodeId,
    show: AnimationId,
}

/// A panel with a label driven by the parameter `label`, and an animation
/// `Show` that fades the panel in, slides it 100 units and marks its middle.
fn menu() -> Menu {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(1280.0, 720.0);
    let root = w.root.id;
    let panel = add(
        &mut w,
        root,
        Kind::Border,
        "Panel",
        [0.0, 0.0, 200.0, 100.0],
    );
    set(&mut w, panel, "background", json!("#102030"));
    let label = add(&mut w, root, Kind::Text, "Label", [0.0, 200.0, 200.0, 40.0]);
    let id = w.add_parameter("size", ValueClass::Float);
    w.link_parameter(id, label, "font_size").expect("linked");
    w.adopt_value(id, json!(20.0));
    let show = w.add_animation("Show");
    let v = |x: f64| Value::Vector(vec![x, 0.0]);
    line(
        &mut w,
        show,
        &prop(panel, "opacity"),
        Value::Number(0.0),
        Value::Number(1.0),
    );
    line(&mut w, show, &prop(panel, "translate"), v(-100.0), v(0.0));
    w.animation_mut(show)
        .expect("show")
        .add_marker(S / 2, "Middle");
    Menu {
        widget: w,
        panel,
        show,
    }
}

struct Game {
    world: World,
    hub: EventHub,
    state: ComponentRuntimeState,
    runtime: WidgetRuntime,
    entity: Entity,
    heard: Arc<Mutex<Vec<String>>>,
    _subscriptions: Vec<SyncSubscription>,
}

impl Game {
    fn show(file: &str, widget: &WidgetAsset) -> Self {
        let path = write(file, widget);
        let mut world = World::new();
        let entity = spawn(&mut world, &path, [0.0; 3]);
        let runtime = ensure_runtime(&mut world).expect("widgets");
        let hub = EventHub::new();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mut subscriptions = Vec::new();
        for a in &widget.animations {
            for moment in events::moments(a) {
                let descriptor = events::animation_descriptor(&widget.id, a.id, moment);
                let id = hub
                    .register(descriptor, pulsar_events::EventCategory::Custom("t".into()))
                    .expect("declared");
                let what = match moment {
                    animation::Moment::Finished => "finished",
                    animation::Moment::Marker(id) => {
                        &a.markers.iter().find(|m| m.id == id).expect("marker").name
                    }
                };
                let (sink, label) = (heard.clone(), format!("{} {what}", a.name));
                subscriptions.push(hub.bus().subscribe_dyn(
                    id,
                    SubscribeOptions {
                        channel: Channel::Entity(entity.bits()),
                        ..Default::default()
                    },
                    Box::new(move |_: &DynEvent| sink.lock().expect("lock").push(label.clone())),
                ));
            }
        }
        let mut game = Self {
            world,
            hub,
            state: ComponentRuntimeState::default(),
            runtime,
            entity,
            heard,
            _subscriptions: subscriptions,
        };
        game.tick(0.0);
        game
    }

    fn tick(&mut self, seconds: f32) {
        animation::system(&mut SystemContext {
            world: &mut self.world,
            events: &self.hub,
            delta_seconds: seconds,
            runtime: &mut self.state,
        });
        pulsar_world_registry::flush_component_events(&mut self.world, &self.hub);
        self.hub.flush(FlushPoint::AfterSystems);
        let mut scene = self.runtime.lock();
        scene.sync(&self.world);
        scene.frame(VIEW, DVec3::ZERO, None, &no_images);
    }

    fn ask(&mut self, what: fn(&mut World, Entity, String) -> Result<(), String>, name: &str) {
        what(&mut self.world, self.entity, name.into()).expect("asked");
    }

    fn play(&mut self, name: &str) {
        self.ask(WidgetComponent::play_animation, name);
    }

    fn seek(&mut self, name: &str, seconds: f64) {
        WidgetComponent::seek_animation(&mut self.world, self.entity, name.into(), seconds)
            .expect("sought");
    }

    fn speed(&mut self, name: &str, speed: f64) {
        WidgetComponent::set_animation_speed(&mut self.world, self.entity, name.into(), speed)
            .expect("set");
    }

    fn is_playing(&self, name: &str) -> bool {
        let component = self.world.get::<WidgetComponent>(self.entity);
        component
            .expect("component")
            .is_animation_playing(name.into())
    }

    fn enable(&mut self, on: bool) {
        let mut component = self.world.get_mut::<WidgetComponent>(self.entity);
        component.as_mut().expect("component").enabled = on;
    }

    fn heard(&self) -> Vec<String> {
        std::mem::take(&mut *self.heard.lock().expect("lock"))
    }

    fn stats(&self) -> Stats {
        self.runtime.lock().stats
    }

    /// The shown value of a property of a node of the widget.
    fn shown(&self, node: NodeId, prop: &str) -> Json {
        let scene = self.runtime.lock();
        let tree = &scene.screen_views[&VIEW].items[&self.entity].tree;
        let mut value = Json::Null;
        tree.walk(&mut |n| {
            if n.key.last() == Some(&node) {
                value = n.view().json(prop).into_owned();
            }
        });
        value
    }

    /// Where the node's left edge is drawn.
    fn left(&self, node: NodeId) -> f32 {
        let scene = self.runtime.lock();
        let tree = &scene.screen_views[&VIEW].items[&self.entity].tree;
        let mut left = f32::NAN;
        tree.walk(&mut |n| {
            if n.key.last() == Some(&node) {
                left = n.world.apply_rect(n.rect).x;
            }
        });
        left
    }
}

#[test]
fn a_menu_fades_and_slides_in_without_being_laid_out_again() {
    let m = menu();
    let mut game = Game::show("anim_show.widget", &m.widget);
    assert_eq!(game.shown(m.panel, "opacity"), json!(1.0));
    let before = game.stats();
    game.play("Show");
    game.tick(0.25);
    assert_eq!(game.shown(m.panel, "opacity"), json!(0.25));
    assert_eq!(game.left(m.panel), -75.0);
    game.tick(0.25);
    assert_eq!(game.left(m.panel), -50.0);
    assert_eq!(game.heard(), ["Show Middle"]);
    let after = game.stats();
    assert_eq!(after.layouts, before.layouts, "moving lays nothing out");
    assert_eq!(after.resolves, before.resolves);
    assert_eq!(after.paints, before.paints + 2);

    game.tick(0.6);
    assert_eq!(game.heard(), ["Show finished"]);
    assert!(!game.is_playing("Show"));
    assert_eq!(game.left(m.panel), 0.0, "it holds its last pose");
    // Settled: nothing is read, however long it holds.
    game.tick(0.1);
    let settled = game.stats();
    game.tick(0.1);
    game.tick(0.1);
    assert_eq!(game.stats(), settled);
}

#[test]
fn stopping_shows_the_widget_as_a_script_left_it() {
    let mut m = menu();
    let size = TrackTarget::Param {
        param: m.widget.parameters[0].id,
    };
    let label = m.widget.parameters[0].targets[0].node;
    line(
        &mut m.widget,
        m.show,
        &size,
        Value::Number(20.0),
        Value::Number(40.0),
    );
    let mut game = Game::show("anim_stop.widget", &m.widget);
    game.play("Show");
    game.tick(0.5);
    assert_eq!(game.shown(label, "font_size"), json!(30.0));
    // A script's value waits under the animation.
    let e = game.entity;
    WidgetComponent::set_parameter(&mut game.world, e, "size", ValueClass::Float, json!(12.0))
        .expect("set");
    game.tick(0.25);
    assert_eq!(game.shown(label, "font_size"), json!(35.0));
    game.ask(WidgetComponent::stop_animation, "Show");
    game.tick(0.1);
    assert_eq!(game.shown(label, "font_size"), json!(12.0));
    assert_eq!(game.shown(m.panel, "opacity"), json!(1.0));
    assert_eq!(game.left(m.panel), 0.0);
}

#[test]
fn the_animation_started_last_is_seen_and_the_rest_of_the_other_too() {
    let mut m = menu();
    let blink = m.widget.add_animation("Blink");
    let opacity = prop(m.panel, "opacity");
    line(
        &mut m.widget,
        blink,
        &opacity,
        Value::Number(0.5),
        Value::Number(0.5),
    );
    let mut game = Game::show("anim_two.widget", &m.widget);
    game.play("Blink");
    game.play("Show");
    game.tick(0.25);
    assert_eq!(game.shown(m.panel, "opacity"), json!(0.25));
    game.play("Blink");
    game.tick(0.25);
    assert_eq!(game.shown(m.panel, "opacity"), json!(0.5));
    assert_eq!(game.left(m.panel), -50.0);
    game.ask(WidgetComponent::stop_animation, "Blink");
    game.tick(0.25);
    assert_eq!(game.shown(m.panel, "opacity"), json!(0.75));
}

#[test]
fn it_can_be_paused_sought_and_run_backwards() {
    let m = menu();
    let mut game = Game::show("anim_transport.widget", &m.widget);
    game.play("Show");
    game.tick(0.25);
    game.ask(WidgetComponent::pause_animation, "Show");
    game.tick(0.25);
    assert_eq!(game.left(m.panel), -75.0);
    game.play("Show");
    game.tick(0.125);
    assert_eq!(game.left(m.panel), -62.5, "it goes on from where it was");
    game.seek("Show", 0.75);
    game.speed("Show", -0.5);
    game.tick(0.25);
    assert_eq!(game.left(m.panel), -37.5);
    assert!(game.heard().is_empty(), "seeking passes no marker");
    game.tick(4.0);
    assert_eq!(game.heard(), ["Show Middle", "Show finished"]);
    assert_eq!(game.left(m.panel), -100.0);
    // Its speed stays: playing again starts at the end.
    game.play("Show");
    game.tick(0.5);
    assert_eq!(game.left(m.panel), -25.0);
    // One that was not playing holds where it is put.
    game.ask(WidgetComponent::stop_animation, "Show");
    game.seek("Show", 0.5);
    game.tick(0.5);
    assert_eq!(game.left(m.panel), -50.0);
    assert!(!game.is_playing("Show"));
}

#[test]
fn autoplay_starts_each_time_the_widget_is_enabled_and_what_waited_comes_after() {
    let mut m = menu();
    m.widget.animation_mut(m.show).expect("show").autoplay = true;
    let pulse = m.widget.add_animation("Pulse");
    let a = m.widget.animation_mut(pulse).expect("pulse");
    a.mode = PlayMode::Loop;
    let mut game = Game::show("anim_auto.widget", &m.widget);
    assert!(game.is_playing("Show"));
    game.tick(0.5);
    assert_eq!(game.left(m.panel), -50.0);
    game.enable(false);
    game.tick(0.5);
    // Asked while it is off: it waits.
    game.play("Pulse");
    assert!(game.is_playing("Pulse"));
    game.tick(0.5);
    game.enable(true);
    game.tick(0.25);
    assert_eq!(game.left(m.panel), -75.0, "from the start again");
    assert!(game.is_playing("Pulse"));
    // By the id an editor's node holds, whatever it is called.
    let by_id = format!("#{}@{}", pulse.0, m.widget.id.as_str());
    game.ask(WidgetComponent::stop_animation, &by_id);
    assert!(!game.is_playing("Pulse"));
}

#[test]
fn real_time_does_not_slow_with_the_game() {
    let mut m = menu();
    m.widget.animation_mut(m.show).expect("show").clock = AnimationClock::Real;
    let mut game = Game::show("anim_real.widget", &m.widget);
    let presentation = presentation::of(&mut game.world);
    let _slow = presentation.dilate_time(0.1);
    game.play("Show");
    presentation.advance_unscaled(0.5);
    game.tick(0.5 * presentation.time_scale());
    assert_eq!(game.left(m.panel), -50.0);
}

#[test]
fn a_wrong_name_is_said_once_and_changes_nothing() {
    let m = menu();
    let mut game = Game::show("anim_wrong.widget", &m.widget);
    let before = game.stats();
    game.play("Shwo");
    game.play("Shwo");
    game.tick(0.1);
    assert_eq!(game.stats(), before);
    let said = report::titles();
    let said = said.iter().filter(|t| t.contains("`Shwo`")).count();
    assert_eq!(said, 1);
}

/// Every track of `Show` moves `part`, a tenth of a second apart.
fn in_parts(w: &mut WidgetAsset, id: AnimationId, part: Part) {
    for track in &mut w.animation_mut(id).expect("animation").tracks {
        track.each = Some(Each {
            part,
            delay: S / 10,
            order: Order::Forward,
            spread: false,
        });
    }
}

#[test]
fn letters_fly_in_one_after_another_without_a_layout() {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(1280.0, 720.0);
    let root = w.root.id;
    let title = add(&mut w, root, Kind::Text, "Title", [0.0, 0.0, 400.0, 40.0]);
    set(&mut w, title, "text", json!("AAA"));
    let show = w.add_animation("Show");
    let down = |y: f64| Value::Vector(vec![0.0, y]);
    let place = prop(title, "translate");
    line(&mut w, show, &place, down(100.0), down(0.0));
    in_parts(&mut w, show, Part::Letter);
    w.animation_mut(show).expect("show").duration = 2 * S;

    let mut game = Game::show("anim_letters.widget", &w);
    let tops = |game: &Game| -> Vec<f32> {
        let mut scene = game.runtime.lock();
        let frame = scene.frame(VIEW, DVec3::ZERO, None, &no_images);
        let layer = frame.expect("a frame").screen.clone();
        let glyphs = layer.batches[0].primitives.iter();
        glyphs.map(|p| p.rect[1] + p.rect[3] * 0.5).collect()
    };
    let rest = tops(&game);
    assert_eq!(rest.len(), 3);
    let before = game.stats();
    game.play("Show");
    game.tick(0.5);
    let lower: Vec<f32> = tops(&game).iter().zip(&rest).map(|(a, b)| a - b).collect();
    for (lower, expected) in lower.iter().zip([50.0, 60.0, 70.0]) {
        assert!((lower - expected).abs() < 1.5, "{lower} for {expected}");
    }
    assert_eq!(game.shown(title, "translate"), json!([0.0, 0.0]));
    game.tick(1.0);
    for (now, rest) in tops(&game).iter().zip(&rest) {
        assert!(
            (now - rest).abs() < 0.01,
            "every letter ends where it stands"
        );
    }
    let after = game.stats();
    assert_eq!(after.layouts, before.layouts, "letters lay nothing out");
    assert_eq!(after.resolves, before.resolves);
    game.ask(WidgetComponent::stop_animation, "Show");
    game.tick(0.1);
    assert_eq!(tops(&game), rest);
}

#[test]
fn the_rows_of_a_list_come_in_one_after_another() {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(1280.0, 720.0);
    let root = w.root.id;
    let offsets = [0.0, 0.0, 200.0, 200.0];
    let list = add(&mut w, root, Kind::VerticalBox, "List", offsets);
    let rows: Vec<NodeId> = (0..3)
        .map(|_| {
            let mut row = w.new_node(Kind::Text);
            row.set_prop("text", json!("Row"));
            let id = row.id;
            w.add(list, None, row).expect("added");
            id
        })
        .collect();
    let show = w.add_animation("Show");
    let (from, to) = (Value::Number(0.0), Value::Number(1.0));
    line(&mut w, show, &prop(list, "opacity"), from, to);
    in_parts(&mut w, show, Part::Child);

    let mut game = Game::show("anim_rows.widget", &w);
    let shown = |game: &Game| -> Vec<f64> {
        let opacity = |row: &NodeId| game.shown(*row, "opacity").as_f64().expect("a number");
        rows.iter().map(|r| (opacity(r) * 100.0).round()).collect()
    };
    let before = game.stats();
    game.play("Show");
    game.tick(0.5);
    assert_eq!(shown(&game), [50.0, 40.0, 30.0]);
    assert_eq!(game.shown(list, "opacity"), json!(1.0));
    assert_eq!(game.stats().layouts, before.layouts);
    game.ask(WidgetComponent::stop_animation, "Show");
    game.tick(0.1);
    assert_eq!(shown(&game), [100.0; 3]);
}

#[test]
fn a_number_counts_up_in_the_text() {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(1280.0, 720.0);
    let root = w.root.id;
    let score = add(&mut w, root, Kind::Text, "Score", [0.0, 0.0, 400.0, 40.0]);
    set(&mut w, score, "text", json!("Score {number}"));
    set(&mut w, score, "number_format", json!("comma"));
    let show = w.add_animation("Show");
    let (from, to) = (Value::Number(0.0), Value::Number(5000.0));
    line(&mut w, show, &prop(score, "number"), from, to);

    let mut game = Game::show("anim_number.widget", &w);
    game.play("Show");
    game.tick(0.5);
    let scene = game.runtime.lock();
    let mut said = String::new();
    scene.screen_views[&VIEW].items[&game.entity]
        .tree
        .walk(&mut |n| {
            if n.key.last() == Some(&score) {
                said = widget_asset::display::shown_text(&n.view());
            }
        });
    assert_eq!(said, "Score 2,500");
}

/// A badge that fades its dot in by itself, marking the middle, and a `Grow`
/// that scripts play, on its parameter `size`.
fn badge() -> (WidgetAsset, NodeId, NodeId) {
    let mut w = WidgetAsset::new();
    let root = w.root.id;
    let dot = add(&mut w, root, Kind::Border, "Dot", [0.0, 0.0, 20.0, 20.0]);
    let label = add(&mut w, root, Kind::Text, "Label", [0.0, 30.0, 200.0, 40.0]);
    let size = w.add_parameter("size", ValueClass::Float);
    w.link_parameter(size, label, "font_size").expect("linked");
    w.adopt_value(size, json!(20.0));
    let intro = w.add_animation("Intro");
    let (from, to) = (Value::Number(0.0), Value::Number(1.0));
    line(&mut w, intro, &prop(dot, "opacity"), from, to);
    let a = w.animation_mut(intro).expect("intro");
    a.autoplay = true;
    a.add_marker(S / 2, "Middle");
    let grow = w.add_animation("Grow");
    let (from, to) = (Value::Number(20.0), Value::Number(40.0));
    line(&mut w, grow, &TrackTarget::Param { param: size }, from, to);
    (w, dot, label)
}

/// A HUD with two badges, `Left` and `Right`, and their instance nodes.
fn hud_of(badge: &WidgetAsset, file: &str) -> (WidgetAsset, NodeId, NodeId) {
    write(&format!("{file}.badge.widget"), badge);
    let mut hud = WidgetAsset::new();
    hud.design_size = Vec2::new(1280.0, 720.0);
    let mut place = |name: &str| {
        let mut node = hud.new_instance(badge.id.clone(), name);
        node.name = name.into();
        let (id, root) = (node.id, hud.root.id);
        hud.add(root, None, node).expect("instance");
        id
    };
    let (left, right) = (place("Left"), place("Right"));
    (hud, left, right)
}

/// The shown value of a property of the node `inner` of the badge `at`.
fn inner(game: &Game, at: NodeId, inner: NodeId, prop: &str) -> Json {
    let scene = game.runtime.lock();
    let tree = &scene.screen_views[&VIEW].items[&game.entity].tree;
    let mut value = Json::Null;
    tree.walk(&mut |n| {
        if n.scope.last() == Some(&at) && n.key.last() == Some(&inner) {
            value = n.view().json(prop).into_owned();
        }
    });
    value
}

#[test]
fn instanced_widgets_play_their_own_animations() {
    let (badge, dot, label) = badge();
    let (hud, left, right) = hud_of(&badge, "nested_play");
    let mut game = Game::show("nested_play.widget", &hud);
    // What starts by itself does so on each instance.
    assert!(game.is_playing("Left/Intro"));
    assert!(game.is_playing("Right/Intro"));
    game.tick(0.25);
    assert_eq!(inner(&game, left, dot, "opacity"), json!(0.25));
    assert_eq!(inner(&game, right, dot, "opacity"), json!(0.25));

    // A script reaches one of them, through the parameter it animates.
    let before = game.stats();
    game.play("Left/Grow");
    game.tick(0.5);
    assert_eq!(inner(&game, left, label, "font_size"), json!(30.0));
    assert_eq!(inner(&game, right, label, "font_size"), json!(20.0));
    assert_eq!(game.stats().resolves, before.resolves);

    game.ask(WidgetComponent::stop_animation, "Left/Grow");
    game.ask(WidgetComponent::stop_animation, "Right/Intro");
    game.tick(0.0);
    assert_eq!(inner(&game, left, label, "font_size"), json!(20.0));
    assert_eq!(inner(&game, right, dot, "opacity"), json!(1.0));
    assert_eq!(inner(&game, left, dot, "opacity"), json!(0.75));

    // By the ids an editor's node holds, whatever the instance is called.
    let grow = badge.animation_ref("Grow").expect("grow").id.0;
    let key = events::button_id(&[hud.root.id, right]);
    let by_id = format!("{key}/#{grow}@{}", hud.id.as_str());
    game.play(&by_id);
    assert!(game.is_playing("Right/Grow"));
    assert!(!game.is_playing("Left/Grow"));
}

#[test]
fn an_instance_raises_events_of_its_own() {
    let (badge, _, _) = badge();
    let (hud, left, _) = hud_of(&badge, "nested_events");
    let mut game = Game::show("nested_events.widget", &hud);
    let intro = badge.animation_ref("Intro").expect("intro");
    let scope = [hud.root.id, left];
    let marker = animation::Moment::Marker(intro.markers[0].id);
    let descriptor = events::nested_animation_descriptor(&hud.id, &scope, intro.id, marker);
    let id = game
        .hub
        .register(descriptor, pulsar_events::EventCategory::Custom("t".into()))
        .expect("declared");
    let heard = game.heard.clone();
    let _heard = game.hub.bus().subscribe_dyn(
        id,
        SubscribeOptions {
            channel: Channel::Entity(game.entity.bits()),
            ..Default::default()
        },
        Box::new(move |_: &DynEvent| heard.lock().expect("lock").push("left".into())),
    );
    game.tick(0.75);
    assert_eq!(game.heard(), ["left"], "only the instance subscribed to");
}
