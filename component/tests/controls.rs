//! Sliders, check boxes and text inputs of a running game, driven by the input
//! events the engine publishes: what the player does to them, the events and
//! the values that follow.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use glam::{DVec3, Mat4};

use pulsar_events::builtin::{
    ControllerChanged, KeyDown, KeyUp, MouseButtonDown, MouseMoved, MouseWheel, PointerClaimedDown,
    PointerClaimedUp, TextTyped,
};
use pulsar_events::gamma::{Channel, DynEvent, DynValue, SubscribeOptions, SyncSubscription};
use pulsar_events::{EventCategory, EventHub, FlushPoint, keycodes};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::{
    ComponentRuntimeState, GameplayInputSuppressed, GameplayKeyboardTaken, SystemContext,
};
use serde_json::{Value as Json, json};
use widget_asset::model::schema::{Kind, ValueClass};
use widget_asset::model::{Asset, Vec2, WidgetAsset};
use widget_component::events::{self, ButtonPhase};
use widget_component::runtime::{PointerCamera, WidgetRuntime, ensure_runtime};
use widget_component::{ControlKind, WidgetComponent, WidgetEvent, interaction};

const VIEW: [u32; 2] = [1280, 720];

/// Options: a slider 0 to 10 whose handle runs from x 110 to 290 (18 pixels a
/// unit), a check box, a text input and a button, one under the other.
fn options() -> WidgetAsset {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(1280.0, 720.0);
    let root = w.root.id;
    let volume = add(&mut w, root, Kind::Slider, "Volume", [100., 50., 200., 20.]);
    set(&mut w, volume, "max", json!(10.0));
    set(&mut w, volume, "value", json!(5.0));
    set(&mut w, volume, "handle_size", json!(20.0));
    set(&mut w, volume, "action", json!("volume"));
    let invert = add(
        &mut w,
        root,
        Kind::CheckBox,
        "Invert",
        [100., 100., 200., 30.],
    );
    set(&mut w, invert, "action", json!("invert"));
    let name = add(
        &mut w,
        root,
        Kind::TextInput,
        "Name",
        [100., 150., 200., 30.],
    );
    set(&mut w, name, "text", json!("Ann"));
    let play = add(&mut w, root, Kind::Button, "Play", [100., 200., 120., 40.]);
    set(&mut w, play, "action", json!("play"));
    w
}

const SLIDER: f64 = 60.0;
const CHECK: f64 = 115.0;
const FIELD: f64 = 165.0;
const BUTTON: f64 = 220.0;

type Heard = Arc<Mutex<Vec<(String, Option<Json>)>>>;

/// A game that shows a widget, in the UI input mode.
struct Game {
    world: World,
    hub: EventHub,
    state: ComponentRuntimeState,
    runtime: WidgetRuntime,
    entity: Entity,
    heard: Heard,
    _subscriptions: Vec<SyncSubscription>,
}

impl Game {
    fn show(file: &str, widget: &WidgetAsset) -> Self {
        let mut world = World::new();
        let path = write(file, widget);
        let entity = spawn(&mut world, &path, [0.0; 3]);
        let runtime = ensure_runtime(&mut world).expect("widgets");
        let hub = EventHub::new();
        pulsar_world_registry::register_component_events(&hub).expect("events");
        let heard = Heard::default();
        let mut listened = vec![(
            "action".to_owned(),
            hub.descriptor_by_name("WidgetComponent.on_action")
                .expect("declared")
                .id,
        )];
        for node in events::operated(widget, &widget_asset::model::validate::NoWidgets) {
            for &phase in ButtonPhase::of(node.kind) {
                let descriptor = events::descriptor(&widget.id, &node.key, node.kind, phase);
                let id = hub
                    .register(descriptor, EventCategory::Custom("Widgets".into()))
                    .expect("declared");
                listened.push((format!("{} {}", node.name, phase.key()), id));
            }
        }
        let subscriptions = listened
            .into_iter()
            .map(|(label, id)| {
                let sink = heard.clone();
                hub.bus().subscribe_dyn(
                    id,
                    SubscribeOptions {
                        channel: Channel::Entity(entity.bits()),
                        ..Default::default()
                    },
                    Box::new(move |event: &DynEvent| {
                        let value = event.fields.first().and_then(|v| match v {
                            DynValue::F64(v) => Some(json!(v)),
                            DynValue::I64(v) => Some(json!(v)),
                            DynValue::Bool(v) => Some(json!(v)),
                            DynValue::Str(v) => Some(json!(v.to_string())),
                            _ => None,
                        });
                        sink.lock().expect("lock").push((label.clone(), value));
                    }),
                )
            })
            .collect();
        let mut state = ComponentRuntimeState::default();
        state.scope_mut().insert_resource(GameplayInputSuppressed {
            passthrough: Vec::new(),
        });
        let mut game = Self {
            world,
            hub,
            state,
            runtime,
            entity,
            heard,
            _subscriptions: subscriptions,
        };
        game.tick();
        game.runtime.lock().pointer_view = Some((
            VIEW,
            PointerCamera {
                view_proj: Mat4::IDENTITY,
                view: Mat4::IDENTITY,
                origin: DVec3::ZERO,
            },
        ));
        game.tick();
        game
    }

    fn options(file: &str) -> Self {
        Self::show(file, &options())
    }

    /// One frame: input, the interaction system, then drawing.
    fn tick(&mut self) {
        self.hub.flush(FlushPoint::AfterInput);
        interaction::system(&mut SystemContext {
            world: &mut self.world,
            events: &self.hub,
            delta_seconds: 0.016,
            runtime: &mut self.state,
        });
        pulsar_world_registry::flush_component_events(&mut self.world, &self.hub);
        self.hub.flush(FlushPoint::AfterSystems);
        let mut scene = self.runtime.lock();
        scene.sync(&self.world);
        scene.frame(VIEW, DVec3::ZERO, None, &no_images);
    }

    fn press(&mut self, x: f64, y: f64) {
        self.hub
            .publish(Channel::Global, PointerClaimedDown { button: 0, x, y });
        self.tick();
    }

    fn drag(&mut self, x: f64, y: f64) {
        let (dx, dy) = (0.0, 0.0);
        self.hub
            .publish(Channel::Global, MouseMoved { x, y, dx, dy });
        self.tick();
    }

    fn release(&mut self, x: f64, y: f64) {
        self.hub
            .publish(Channel::Global, PointerClaimedUp { button: 0, x, y });
        self.tick();
    }

    fn click(&mut self, x: f64, y: f64) {
        self.press(x, y);
        self.release(x, y);
    }

    fn key_down(&mut self, name: &str) {
        let key = keycodes::info_for_name(name).expect("a key").code;
        self.hub.publish(Channel::Global, KeyDown { key });
        self.tick();
    }

    fn key_up(&mut self, name: &str) {
        let key = keycodes::info_for_name(name).expect("a key").code;
        self.hub.publish(Channel::Global, KeyUp { key });
        self.tick();
    }

    fn key(&mut self, name: &str) {
        self.key_down(name);
        self.key_up(name);
    }

    fn pad(&mut self, control: &str) {
        for value in [1.0, 0.0] {
            self.hub.publish(
                Channel::Global,
                ControllerChanged {
                    control: control.into(),
                    value,
                },
            );
            self.tick();
        }
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let typed = TextTyped::of(&c.to_string()).expect("a character to read");
            self.hub.publish(Channel::Global, typed);
        }
        self.tick();
    }

    fn focus(&mut self, name: &str) {
        WidgetComponent::ask_focus(&mut self.world, self.entity, Some(name.into())).expect("asked");
        self.tick();
        self.tick();
        assert_eq!(self.focused(), name);
        self.heard();
    }

    /// Whether gameplay is told the keyboard is a text field's.
    fn keyboard_taken(&self) -> bool {
        self.state
            .scope()
            .resource::<GameplayKeyboardTaken>()
            .is_some()
    }

    fn component(&self) -> &WidgetComponent {
        self.world.get(self.entity).expect("the component")
    }

    fn focused(&self) -> String {
        self.component().focused_button.clone()
    }

    fn value(&self, name: &str, kind: ControlKind) -> Json {
        self.component().control_value(name, kind).expect("a value")
    }

    /// The changes and actions since the last call; not where the pointer and
    /// the focus went.
    fn heard(&self) -> Vec<(String, Option<Json>)> {
        std::mem::take(&mut *self.heard.lock().expect("lock"))
            .into_iter()
            .filter(|(label, value)| label == "action" || value.is_some())
            .collect()
    }
}

fn event(label: &str, value: Json) -> (String, Option<Json>) {
    (label.to_owned(), Some(value))
}

fn action() -> (String, Option<Json>) {
    ("action".to_owned(), None)
}

#[test]
fn a_slider_follows_the_pointer_and_is_done_when_it_lets_go() {
    let mut game = Game::options("controls/drag.widget");
    // The handle jumps to the press.
    game.press(128.0, SLIDER);
    assert_eq!(game.heard(), [event("Volume changed", json!(1.0))]);
    game.drag(146.0, SLIDER);
    // Off the slider and past its end: still held.
    game.drag(900.0, 400.0);
    assert_eq!(
        game.heard(),
        [
            event("Volume changed", json!(2.0)),
            event("Volume changed", json!(10.0))
        ]
    );
    assert_eq!(game.value("Volume", ControlKind::Slider), json!(10.0));
    game.release(900.0, 400.0);
    assert_eq!(
        game.heard(),
        [event("Volume committed", json!(10.0)), action()]
    );
    // Let go: moving on changes nothing.
    game.drag(200.0, SLIDER);
    assert_eq!(game.heard(), []);
    // A press where it is changes nothing, so there is nothing to be done with.
    game.click(290.0, SLIDER);
    assert_eq!(game.heard(), []);
}

#[test]
fn keys_and_a_controller_step_a_slider_and_move_on() {
    let mut game = Game::options("controls/step.widget");
    game.focus("Volume");
    // A twentieth of the range without a step.
    game.key_down("ArrowRight");
    assert_eq!(game.heard(), [event("Volume changed", json!(5.5))]);
    game.key_up("ArrowRight");
    assert_eq!(
        game.heard(),
        [event("Volume committed", json!(5.5)), action()]
    );
    game.pad("Gamepad.DpadLeft");
    assert_eq!(
        game.heard(),
        [
            event("Volume changed", json!(5.0)),
            event("Volume committed", json!(5.0)),
            action()
        ]
    );
    // Across the slider the focus moves on.
    game.key("ArrowDown");
    assert_eq!(game.focused(), "Invert");
    assert_eq!(game.heard(), []);

    let mut stepped = options();
    let volume = stepped.root.children[0].id;
    set(&mut stepped, volume, "step", json!(2.0));
    let mut game = Game::show("controls/step2.widget", &stepped);
    game.focus("Volume");
    game.key("ArrowRight");
    assert_eq!(game.heard()[0], event("Volume changed", json!(8.0)));
    game.key("ArrowRight");
    game.key("ArrowRight");
    assert_eq!(game.value("Volume", ControlKind::Slider), json!(10.0));
}

#[test]
fn a_check_box_is_ticked_by_a_click_a_key_and_a_controller() {
    let mut game = Game::options("controls/check.widget");
    game.click(110.0, CHECK);
    assert_eq!(
        game.heard(),
        [event("Invert changed", json!(true)), action()]
    );
    // Released elsewhere: not a click.
    game.press(110.0, CHECK);
    game.release(900.0, 400.0);
    assert_eq!(game.heard(), []);
    game.focus("Invert");
    game.key("Space");
    assert_eq!(
        game.heard(),
        [event("Invert changed", json!(false)), action()]
    );
    game.pad("Gamepad.FaceBottom");
    assert_eq!(
        game.heard(),
        [event("Invert changed", json!(true)), action()]
    );
    assert_eq!(game.value("Invert", ControlKind::CheckBox), json!(true));
}

#[test]
fn a_text_input_is_typed_into_while_it_has_the_focus() {
    let mut game = Game::options("controls/type.widget");
    // Nothing has the focus: the text goes nowhere.
    game.type_text("x");
    assert_eq!(game.heard(), []);
    // A click at its right end puts the caret after the text.
    game.click(290.0, FIELD);
    assert_eq!(game.focused(), "Name");
    game.type_text("a!");
    assert_eq!(
        game.heard(),
        [
            event("Name changed", json!("Anna")),
            event("Name changed", json!("Anna!"))
        ]
    );
    game.key("Backspace");
    // At its left end: before it.
    game.click(103.0, FIELD);
    game.type_text("J");
    game.heard();
    assert_eq!(game.value("Name", ControlKind::TextInput), json!("JAnna"));
    // A space and a letter are typed; they press and move nothing.
    game.key_down("Space");
    game.type_text(" ");
    game.key_up("Space");
    assert_eq!(game.focused(), "Name");
    assert_eq!(game.heard(), [event("Name changed", json!("J Anna"))]);
    game.key("Enter");
    assert_eq!(game.heard(), [event("Name committed", json!("J Anna"))]);
    // Tab leaves it, with nothing new to commit.
    game.key("Tab");
    assert_eq!(game.focused(), "Play");
    assert_eq!(game.heard(), []);
}

#[test]
fn a_focused_text_input_takes_the_keyboard_from_gameplay() {
    let mut game = Game::options("controls/taken.widget");
    game.tick();
    assert!(!game.keyboard_taken());
    game.click(290.0, FIELD);
    assert!(game.keyboard_taken());
    // The key that leaves the field is still its own.
    game.key_down("Tab");
    assert_eq!(game.focused(), "Play");
    assert!(game.keyboard_taken());
    game.key_up("Tab");
    assert!(!game.keyboard_taken());
}

#[test]
fn leaving_a_text_input_commits_what_was_typed() {
    let mut game = Game::options("controls/leave.widget");
    game.focus("Name");
    // The keys select all of it: typing replaces it.
    game.type_text("Bo");
    game.heard();
    // The pointer passing over the button leaves it alone.
    game.drag(110.0, BUTTON);
    assert_eq!(game.focused(), "Name");
    game.click(110.0, BUTTON);
    assert_eq!(
        game.heard(),
        [event("Name committed", json!("Bo")), action()]
    );
    assert_eq!(game.focused(), "Play");

    // A press that goes to the game ends typing too.
    game.click(290.0, FIELD);
    game.type_text("b");
    game.heard();
    game.hub
        .publish(Channel::Global, MouseButtonDown { button: 0 });
    game.tick();
    assert_eq!(game.heard(), [event("Name committed", json!("Bob"))]);
    assert_eq!(game.focused(), "");
    game.type_text("b");
    assert_eq!(game.heard(), []);
}

#[test]
fn shift_selects_and_a_shortcut_types_nothing() {
    let mut game = Game::options("controls/select.widget");
    game.click(290.0, FIELD);
    game.key_down("ShiftLeft");
    game.key("ArrowLeft");
    game.key_up("ShiftLeft");
    game.type_text("a");
    assert_eq!(game.heard(), [event("Name changed", json!("Ana"))]);
    let shortcut = if cfg!(target_os = "macos") {
        "SuperLeft"
    } else {
        "ControlLeft"
    };
    game.key_down(shortcut);
    game.key_down("KeyA");
    game.type_text("a");
    game.key_up("KeyA");
    game.key_up(shortcut);
    assert_eq!(game.heard(), []);
    game.key("Delete");
    assert_eq!(game.heard(), [event("Name changed", json!(""))]);
}

#[test]
fn a_control_linked_to_a_parameter_sets_it() {
    let mut widget = options();
    let (volume, name) = (widget.root.children[0].id, widget.root.children[2].id);
    let level = widget.add_parameter("level", ValueClass::Float);
    widget
        .link_parameter(level, volume, "value")
        .expect("linked");
    widget.adopt_value(level, json!(3.0));
    let player = widget.add_parameter("player", ValueClass::Text);
    widget.link_parameter(player, name, "text").expect("linked");
    let mut game = Game::show("controls/linked.widget", &widget);
    let read = |game: &Game, name: &str, class| game.component().parameter_value(name, class);
    assert_eq!(game.value("Volume", ControlKind::Slider), json!(3.0));

    game.click(200.0, SLIDER);
    assert_eq!(
        read(&game, "level", ValueClass::Float),
        json!(5.0),
        "the parameter follows the slider"
    );
    WidgetComponent::set_parameter(
        &mut game.world,
        game.entity,
        "level",
        ValueClass::Float,
        json!(7.0),
    )
    .expect("set");
    assert_eq!(game.value("Volume", ControlKind::Slider), json!(7.0));

    game.focus("Name");
    game.type_text("Zoe");
    assert_eq!(read(&game, "player", ValueClass::Text), json!("Zoe"));
    // A script's text replaces what is being typed.
    WidgetComponent::set_parameter(
        &mut game.world,
        game.entity,
        "player",
        ValueClass::Text,
        json!("Max"),
    )
    .expect("set");
    game.tick();
    game.heard();
    game.type_text("!");
    assert_eq!(game.heard(), [event("Name changed", json!("Max!"))]);
}

#[test]
fn a_script_sets_and_reads_a_control_without_an_event() {
    let mut world = World::new();
    let widget = options();
    let path = write("controls/script.widget", &widget);
    let entity = world.spawn();
    world.insert(
        entity,
        WidgetComponent {
            enabled: true,
            widget_asset: path.into(),
            ..Default::default()
        },
    );
    // Before it is loaded: kept until it is.
    let set = |world: &mut World, name: &str, kind, value: Json| {
        WidgetComponent::set_control(world, entity, name, kind, &value).expect("set");
    };
    set(&mut world, "Volume", ControlKind::Slider, json!(8.0));
    load(&mut world, entity);
    let read = |world: &World, name: &str, kind| {
        world
            .get::<WidgetComponent>(entity)
            .expect("the component")
            .control_value(name, kind)
    };
    assert_eq!(
        read(&world, "Volume", ControlKind::Slider),
        Some(json!(8.0))
    );
    // By what the editor's nodes hold, which a rename keeps.
    let check = widget_component::controls::reference_in(
        &widget.id,
        &[widget.root.id, widget.root.children[1].id],
    );
    set(&mut world, &check, ControlKind::CheckBox, json!(true));
    assert_eq!(
        read(&world, "Invert", ControlKind::CheckBox),
        Some(json!(true))
    );
    // A name of another kind of control, or of none, reads as nothing.
    assert_eq!(read(&world, "Invert", ControlKind::Slider), None);
    assert_eq!(read(&world, "Nobody", ControlKind::TextInput), None);
}

#[test]
fn a_change_is_painted_without_laying_out_again() {
    let mut game = Game::options("controls/paint.widget");
    game.press(110.0, SLIDER);
    let before = game.runtime.lock().stats;
    game.drag(200.0, SLIDER);
    let after = game.runtime.lock().stats;
    assert!(after.paints > before.paints);
    assert_eq!(
        (after.resolves, after.layouts),
        (before.resolves, before.layouts)
    );
    // Held still: nothing to do.
    game.tick();
    game.tick();
    assert_eq!(game.runtime.lock().stats, after);
}

#[test]
fn a_disabled_control_is_not_the_players() {
    let mut widget = options();
    for index in 0..3 {
        let id = widget.root.children[index].id;
        set(&mut widget, id, "enabled", json!(false));
    }
    let mut game = Game::show("controls/disabled.widget", &widget);
    game.click(128.0, SLIDER);
    game.click(110.0, CHECK);
    game.click(290.0, FIELD);
    game.type_text("x");
    game.key("ArrowDown");
    assert_eq!(game.focused(), "Play");
    assert_eq!(game.heard(), []);
}

/// A combo box of three options and, under it, a scroll box 100 high with ten
/// buttons of 50.
fn lists() -> WidgetAsset {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(1280.0, 720.0);
    let root = w.root.id;
    let quality = add(
        &mut w,
        root,
        Kind::ComboBox,
        "Quality",
        [100., 50., 200., 30.],
    );
    set(&mut w, quality, "options", json!("Low\nMedium\nHigh"));
    set(&mut w, quality, "font_size", json!(16.0));
    set(&mut w, quality, "action", json!("quality"));
    let levels = add(
        &mut w,
        root,
        Kind::ScrollBox,
        "Levels",
        [100., 300., 200., 100.],
    );
    for index in 0..10 {
        let mut level = w.new_node(Kind::Button);
        level.name = format!("Level{index}");
        level.set_prop("padding", json!([0.0, 0.0, 0.0, 0.0]));
        let id = level.id;
        w.add(levels, None, level).expect("added");
        let mut inside = w.new_node(Kind::Spacer);
        inside.set_prop("size", json!([50.0, 50.0]));
        w.add(id, None, inside).expect("added");
    }
    w
}

/// The middle of option `index` of the open list: 4 under the box, 4 of edge,
/// 30 a row.
fn option_at(index: usize) -> f64 {
    88.0 + 30.0 * index as f64 + 15.0
}

impl Game {
    fn wheel(&mut self, y: f64) {
        self.hub.publish(Channel::Global, MouseWheel { x: 0.0, y });
        self.tick();
    }

    fn is_claimed(&self, x: f64, y: f64) -> bool {
        interaction::claims(&self.world, x, y)
    }

    fn events(&self) -> Vec<WidgetEvent> {
        WidgetComponent::events(&self.world, self.entity)
    }
}

#[test]
fn a_combo_box_opens_and_takes_the_option_clicked() {
    let mut game = Game::show("controls/combo.widget", &lists());
    assert!(!game.is_claimed(150.0, option_at(1)));
    game.click(150.0, 65.0);
    // The open list is the widgets', although nothing of the file is there.
    assert!(game.is_claimed(150.0, option_at(1)));
    game.click(150.0, option_at(2));
    assert_eq!(game.heard(), [event("Quality changed", json!(2)), action()]);
    assert!(!game.is_claimed(150.0, option_at(1)));

    // The one it has changes nothing, and neither does a press beside it.
    game.click(150.0, 65.0);
    game.click(150.0, option_at(2));
    game.click(150.0, 65.0);
    game.press(900.0, 600.0);
    assert!(!game.is_claimed(150.0, option_at(1)));
    assert_eq!(game.heard(), []);
    assert_eq!(game.value("Quality", ControlKind::ComboBox), json!(2));
}

#[test]
fn keys_and_a_controller_choose_an_option_and_back_only_closes_the_list() {
    let mut game = Game::show("controls/combo_keys.widget", &lists());
    game.focus("Quality");
    game.key("Enter");
    game.key("ArrowDown");
    game.key("Enter");
    assert_eq!(game.heard(), [event("Quality changed", json!(1)), action()]);
    game.pad("Gamepad.FaceBottom");
    game.pad("Gamepad.DpadDown");
    game.pad("Gamepad.DpadDown");
    game.pad("Gamepad.FaceBottom");
    assert_eq!(game.heard(), [event("Quality changed", json!(2)), action()]);

    game.key("Enter");
    assert!(game.is_claimed(150.0, option_at(1)));
    game.key_down("Escape");
    assert!(!game.events().iter().any(WidgetEvent::is_back));
    game.key_up("Escape");
    assert!(!game.is_claimed(150.0, option_at(1)));
    // Closed: the next one is the menu's.
    game.key_down("Escape");
    assert!(game.events().iter().any(WidgetEvent::is_back));
    assert_eq!(game.heard(), []);
    assert_eq!(game.focused(), "Quality");
}

#[test]
fn the_wheel_and_the_scrollbar_scroll_a_scroll_box_to_its_ends() {
    let mut game = Game::show("controls/scroll.widget", &lists());
    let offset = |game: &Game| game.value("Levels", ControlKind::ScrollBox);
    // Not over it.
    game.drag(900.0, 600.0);
    game.wheel(-1.0);
    assert_eq!(offset(&game), json!(0.0));
    game.drag(150.0, 350.0);
    game.wheel(-1.0);
    assert_eq!(game.heard(), [event("Levels changed", json!(60.0))]);
    game.wheel(-100.0);
    assert_eq!(offset(&game), json!(400.0));
    game.heard();
    game.wheel(-1.0);
    assert_eq!(game.heard(), [], "at its end");
    game.wheel(100.0);
    assert_eq!(offset(&game), json!(0.0));

    // The thumb is 20 long and goes 80 for the 400 of the content.
    game.press(295.0, 310.0);
    game.drag(700.0, 350.0);
    assert_eq!(offset(&game), json!(200.0));
    game.release(700.0, 350.0);
    game.drag(295.0, 310.0);
    assert_eq!(offset(&game), json!(200.0), "let go");

    // The game holds the cursor: motion from the same place.
    game.drag(150.0, 350.0);
    game.drag(150.0, 350.0);
    game.wheel(-1.0);
    assert_eq!(offset(&game), json!(200.0));
}

#[test]
fn a_scroll_box_follows_the_focus_and_the_page_keys() {
    let mut game = Game::show("controls/scroll_focus.widget", &lists());
    game.focus("Level0");
    game.key("ArrowDown");
    assert_eq!(game.value("Levels", ControlKind::ScrollBox), json!(8.0));
    WidgetComponent::ask_focus(&mut game.world, game.entity, Some("Level9".into())).expect("asked");
    game.tick();
    game.tick();
    assert_eq!(game.value("Levels", ControlKind::ScrollBox), json!(400.0));
    game.key("PageUp");
    assert_eq!(game.value("Levels", ControlKind::ScrollBox), json!(310.0));
    game.hub.publish(
        Channel::Global,
        ControllerChanged {
            control: "Gamepad.RightStickY".into(),
            value: 1.0,
        },
    );
    game.tick();
    std::thread::sleep(std::time::Duration::from_millis(5));
    game.tick();
    let offset = game.value("Levels", ControlKind::ScrollBox);
    assert!(offset.as_f64().expect("a number") < 310.0, "{offset}");
}

#[test]
fn the_arrows_pass_over_what_is_scrolled_out_of_sight() {
    let mut game = Game::show("controls/scroll_hidden.widget", &lists());
    game.drag(150.0, 350.0);
    game.wheel(-100.0);
    // Level4 is nearer to the combo box, but above the scroll box now.
    game.focus("Quality");
    game.key("ArrowDown");
    assert_eq!(game.focused(), "Level8");
    game.key("ArrowUp");
    assert_eq!(game.focused(), "Level7");
}

#[test]
fn a_rust_class_reads_what_happened_for_one_frame() {
    let mut game = Game::options("controls/rust.widget");
    game.press(128.0, SLIDER);
    let events = game.events();
    let changed: Vec<_> = events.iter().filter_map(|e| e.changed("Volume")).collect();
    assert_eq!(changed, [&json!(1.0)]);
    game.tick();
    assert_eq!(game.events(), []);
    game.release(128.0, SLIDER);
    assert!(
        game.events()
            .iter()
            .any(|e| e.committed("Volume") == Some(&json!(1.0)))
    );
    game.click(110.0, BUTTON);
    assert!(game.events().iter().any(|e| e.clicked("Play")));
}

/// A screen widget of two buttons over each other, the upper one Focused
/// First.
fn menu(upper: &str, lower: &str) -> WidgetAsset {
    let mut w = WidgetAsset::new();
    w.design_size = Vec2::new(1280.0, 720.0);
    let root = w.root.id;
    let first = add(&mut w, root, Kind::Button, upper, [100., 50., 200., 40.]);
    set(&mut w, first, "default_focus", json!(true));
    add(&mut w, root, Kind::Button, lower, [100., 100., 200., 40.]);
    w
}

impl Game {
    /// Another widget on screen, above the first and not shown yet.
    fn add_menu(&mut self, file: &str, widget: &WidgetAsset) -> Entity {
        let path = write(file, widget);
        let entity = spawn(&mut self.world, &path, [0.0; 3]);
        let mut component = self
            .world
            .get_mut::<WidgetComponent>(entity)
            .expect("the component");
        component.z_order = 1;
        component.enabled = false;
        drop(component);
        self.tick();
        entity
    }

    /// Show or hide the widget on `entity`, and let the focus settle.
    fn show_menu(&mut self, entity: Entity, shown: bool) {
        self.world
            .get_mut::<WidgetComponent>(entity)
            .expect("the component")
            .enabled = shown;
        self.tick();
    }

    fn settle(&mut self) -> String {
        for _ in 0..3 {
            self.tick();
        }
        let scene = self.runtime.lock();
        let Some((widget, node)) = interaction::focused(&scene) else {
            return String::new();
        };
        drop(scene);
        let component = self
            .world
            .get::<WidgetComponent>(widget)
            .expect("the component");
        let (_, loaded) = component.loaded().expect("loaded");
        loaded
            .asset
            .root
            .children
            .iter()
            .find(|child| node.last() == Some(&child.id))
            .map(|child| child.name.clone())
            .unwrap_or_default()
    }
}

#[test]
fn closing_a_sub_menu_puts_the_focus_back_on_the_button_that_opened_it() {
    // Over the main menu, and in its place.
    for hide_main in [false, true] {
        let mut game = Game::show(
            &format!("controls/main{hide_main}.widget"),
            &menu("Play", "Options"),
        );
        let main = game.entity;
        let options = game.add_menu(
            &format!("controls/options{hide_main}.widget"),
            &menu("Sound", "Back"),
        );
        assert_eq!(game.settle(), "Play");
        game.key("ArrowDown");
        assert_eq!(game.settle(), "Options");

        game.show_menu(options, true);
        if hide_main {
            game.show_menu(main, false);
        }
        assert_eq!(game.settle(), "Sound");
        game.key("ArrowDown");
        assert_eq!(game.settle(), "Back");

        if hide_main {
            game.show_menu(main, true);
        }
        game.show_menu(options, false);
        assert_eq!(game.settle(), "Options", "hide_main {hide_main}");

        // Opened again, the sub-menu starts at its own first button.
        game.show_menu(options, true);
        assert_eq!(game.settle(), "Sound", "hide_main {hide_main}");
    }
}

#[test]
fn a_menu_closed_altogether_starts_at_its_first_button_again() {
    let mut game = Game::show("controls/closed.widget", &menu("Resume", "Quit"));
    let pause = game.entity;
    assert_eq!(game.settle(), "Resume");
    game.key("ArrowDown");
    assert_eq!(game.settle(), "Quit");
    game.show_menu(pause, false);
    assert_eq!(game.settle(), "");
    game.show_menu(pause, true);
    assert_eq!(game.settle(), "Resume");
}

#[test]
fn a_widget_over_an_open_list_takes_the_click_instead_of_the_list() {
    let mut game = Game::show("controls/covered.widget", &lists());
    // A second widget, stacked higher, with a button over the third option.
    let mut over = WidgetAsset::new();
    over.design_size = Vec2::new(1280.0, 720.0);
    let root = over.root.id;
    add(
        &mut over,
        root,
        Kind::Button,
        "Over",
        [100., 150., 200., 30.],
    );
    let path = write("controls/over.widget", &over);
    let top = spawn(&mut game.world, &path, [0.0; 3]);
    game.world
        .get_mut::<WidgetComponent>(top)
        .expect("the component")
        .z_order = 1;
    game.tick();
    game.tick();

    game.click(150.0, 65.0);
    assert!(game.is_claimed(150.0, option_at(1)));
    // Over the other widget's button the list is not there: the press closes
    // it and chooses nothing.
    game.click(150.0, option_at(2));
    assert_eq!(game.heard(), []);
    assert!(!game.is_claimed(150.0, option_at(1)));
    // With the list closed, the press is the button's.
    game.click(150.0, option_at(2));
    let clicked = WidgetComponent::events(&game.world, top);
    assert!(clicked.iter().any(|e| e.clicked("Over")), "{clicked:?}");
}

#[test]
fn a_text_input_the_keys_pass_over_keeps_the_focus_a_click_gave_it() {
    let mut widget = options();
    let name = widget
        .root
        .children
        .iter()
        .find(|node| node.name == "Name")
        .expect("the field")
        .id;
    set(&mut widget, name, "focusable", json!(false));
    let mut game = Game::show("controls/unfocusable.widget", &widget);
    game.click(290.0, FIELD);
    game.tick();
    game.tick();
    assert_eq!(game.focused(), "Name");
    game.type_text("!");
    assert_eq!(game.heard(), [event("Name changed", json!("Ann!"))]);
}

#[test]
fn a_widget_removed_while_typed_into_leaves_nothing_behind() {
    let mut game = Game::options("controls/removed.widget");
    game.focus("Name");
    game.type_text("Bo");
    game.heard();
    game.world.remove::<WidgetComponent>(game.entity);
    game.tick();
    game.world.insert(
        game.entity,
        WidgetComponent {
            enabled: true,
            widget_asset: "controls/removed.widget".into(),
            ..Default::default()
        },
    );
    load(&mut game.world, game.entity);
    game.tick();
    game.tick();
    // The new widget was never clicked: nothing is typed into it or committed.
    game.type_text("x");
    game.key("Enter");
    assert_eq!(game.heard(), []);
    assert_eq!(game.value("Name", ControlKind::TextInput), json!("Ann"));
}

/// One of the plugin's example widgets, shown in a game.
fn example(name: &str, text: &str) -> Game {
    let (widget, notes) = WidgetAsset::parse(text).expect("an example");
    assert!(notes.is_empty(), "{notes:?}");
    Game::show(&format!("controls/{name}"), &widget)
}

#[test]
fn the_example_pause_menu_is_used_with_keys_and_a_controller() {
    let text = include_str!("../../examples_assets/PauseMenu.widget");
    let mut game = example("pause.widget", text);
    assert_eq!(game.focused(), "ResumeButton");
    game.key("Enter");
    let events = game.events();
    assert!(
        events.iter().any(|e| e.clicked("ResumeButton")),
        "{events:?}"
    );
    game.key("ArrowDown");
    assert_eq!(game.focused(), "SettingsButton");
    game.pad("Gamepad.DpadDown");
    assert_eq!(game.focused(), "MainMenuButton");
}

#[test]
fn the_example_inventory_is_moved_over_as_a_grid() {
    let text = include_str!("../../examples_assets/Inventory.widget");
    let mut game = example("inventory.widget", text);
    assert_eq!(game.focused(), "Torch");
    game.key("ArrowRight");
    assert_eq!(game.focused(), "Rope");
    game.key("ArrowDown");
    assert_eq!(game.focused(), "Map");
    game.key("Enter");
    let events = game.events();
    assert!(
        events
            .iter()
            .any(|e| e.clicked("Apple") || e.clicked("Map")),
        "{events:?}"
    );
}

#[test]
fn closing_a_panel_inside_a_widget_puts_the_focus_back_where_a_script_moved_it_from() {
    let mut widget = menu("Play", "Options");
    let root = widget.root.id;
    let sound = add(
        &mut widget,
        root,
        Kind::Button,
        "Sound",
        [400., 50., 200., 40.],
    );
    set(&mut widget, sound, "visibility", json!("hidden"));
    let shown = widget.add_parameter("shown", ValueClass::Choice);
    widget
        .link_parameter(shown, sound, "visibility")
        .expect("linked");
    widget.adopt_value(shown, json!("hidden"));
    let mut game = Game::show("controls/panel.widget", &widget);
    assert_eq!(game.settle(), "Play");
    game.key("ArrowDown");
    assert_eq!(game.settle(), "Options");

    let show = |game: &mut Game, value: &str| {
        WidgetComponent::set_parameter(
            &mut game.world,
            game.entity,
            "shown",
            ValueClass::Choice,
            json!(value),
        )
        .expect("set");
        game.settle()
    };
    show(&mut game, "visible");
    WidgetComponent::ask_focus(&mut game.world, game.entity, Some("Sound".into())).expect("asked");
    assert_eq!(game.settle(), "Sound");
    assert_eq!(show(&mut game, "hidden"), "Options");
}
