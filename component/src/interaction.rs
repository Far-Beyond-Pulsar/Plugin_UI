//! Interaction: which button is under the pointer or has the focus, how it
//! looks, its own events ([`crate::events`]), `on_action` when one with an
//! action is clicked and `on_back`.
//!
//! **Focus.** At most one button of the world's widgets has it. A script gives
//! it ([`crate::component::FocusRequest`]); in the UI input mode a widget with
//! a Focused First button takes it when shown, and the first navigation key
//! takes it otherwise. While it is there, keys and controllers move it
//! ([`crate::navigation`]), accept presses the focused button exactly as the
//! pointer does and back raises `on_back`; the pointer takes it along when it
//! moves onto another button. In the game input mode nothing takes the focus
//! by itself, so a HUD never answers the keys that play the game.
//!
//! Positions are the engine's input events', in physical pixels of the game's
//! output. A press on a button is **claimed** by the widgets
//! (`engine_backend::scene::game_hooks::PointerClaimRegistration`): the host
//! then publishes it as `PointerClaimedDown`/`Up` instead of the gameplay
//! mouse button events, and does not capture the cursor for it.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use glam::{Vec3, Vec4};
use pulsar_events::EventHub;
use pulsar_events::gamma::{DynEvent, DynValue, Event, SubscribeOptions, SyncSubscription};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::{GameplayInputSuppressed, SystemContext};
use widget_asset::display::{self, PreviewState};
use widget_asset::model::schema::Kind;
use widget_asset::model::{Vec2, WidgetId};
use widget_asset::resolve::ResolvedNode;

use crate::component::{WidgetAction, WidgetComponent, queue_action, queue_back};
use crate::events::{ButtonPhase, queue_button_event};
use crate::navigation::{self, Devices, Focusable, Nav};
use crate::runtime::{NodeKey, PointerCamera, WidgetScene, ensure_runtime, runtime_of};

/// A button under the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct ButtonHit {
    pub widget: Entity,
    pub node: NodeKey,
    pub name: String,
    pub action: String,
    pub enabled: bool,
}

/// The innermost button on the path to the node `key`, if there is one.
fn button_over(tree: &ResolvedNode, key: &NodeKey) -> Option<(NodeKey, String, String, bool)> {
    let mut found = None;
    tree.walk(&mut |node| {
        if node.kind == Kind::Button && key.starts_with(&node.key) {
            let view = node.view();
            // A parent is walked before its children: the innermost wins.
            found = Some((
                node.key.clone(),
                node.name.clone(),
                view.text("action"),
                view.bool("enabled"),
            ));
        }
    });
    found
}

/// What is solid under `point` (the tree's layout units): the button it is
/// part of, if any. `None` when nothing of this widget is there.
fn hit_widget(widget: Entity, tree: &ResolvedNode, point: Vec2) -> Option<Option<ButtonHit>> {
    let hit = display::hit_test(tree, point, &|_| true)?;
    Some(
        button_over(tree, &hit.key).map(|(node, name, action, enabled)| ButtonHit {
            widget,
            node,
            name,
            action,
            enabled,
        }),
    )
}

/// The point of a world widget's plane under the pointer, in widget units,
/// and its distance along the ray.
fn plane_point(
    scene: &WidgetScene,
    entity: Entity,
    camera: &PointerCamera,
    output: [u32; 2],
    pointer: Vec2,
) -> Option<(f32, Vec2)> {
    let instance = scene.instances.get(&entity)?;
    let pose = instance.pose?;
    let (_, widget) = instance.widget.as_ref()?;
    let design = widget.asset.design_size;
    let row = crate::runtime::placement_row(&instance.placing, &pose, design, camera.origin);
    let centre = Vec3::new(row.centre[0], row.centre[1], row.centre[2]);
    let (mut right, mut down) = (
        Vec3::new(row.right[0], row.right[1], row.right[2]),
        Vec3::new(row.down[0], row.down[1], row.down[2]),
    );
    if instance.placing.face_camera {
        right = camera.view.row(0).truncate();
        down = -camera.view.row(1).truncate();
    }
    let mut per_unit = row.down[3];
    if instance.placing.constant_screen_size {
        per_unit *= (-camera.view.transform_point3(centre).z).max(0.0);
    }
    if per_unit <= 0.0 {
        return None;
    }
    let ndc_x = pointer.x / output[0].max(1) as f32 * 2.0 - 1.0;
    let ndc_y = 1.0 - pointer.y / output[1].max(1) as f32 * 2.0;
    // Reversed depth: 1 is the near plane; a smaller depth is farther.
    let inverse = camera.view_proj.inverse();
    let unproject = |z: f32| {
        let p = inverse * Vec4::new(ndc_x, ndc_y, z, 1.0);
        p.truncate() / p.w
    };
    let near = unproject(1.0);
    let direction = (unproject(0.5) - near).normalize_or_zero();
    let normal = right.cross(down);
    let along = direction.dot(normal);
    if along.abs() < 1e-6 {
        return None;
    }
    let t = (centre - near).dot(normal) / along;
    if t <= 0.0 {
        return None;
    }
    let offset = near + direction * t - centre;
    let local = Vec2::new(
        offset.dot(right) / per_unit + design.x * 0.5,
        offset.dot(down) / per_unit + design.y * 0.5,
    );
    Some((t, local))
}

/// The button under `pointer` (output pixels) in the view last shown: screen
/// widgets from the top, then the nearest world widget. A widget's solid parts
/// hide what is under them.
pub fn hit(scene: &WidgetScene, pointer: Vec2) -> Option<ButtonHit> {
    let (output, camera) = scene.pointer_view?;
    if let Some(view) = scene.screen_views.get(&output) {
        for batch in view.layer.batches.iter().rev() {
            let Some((entity, _)) = scene.instances.iter().find(|(_, i)| i.key == batch.key) else {
                continue;
            };
            let Some(item) = view.items.get(entity) else {
                continue;
            };
            let m = item.mapping;
            let local = Vec2::new(
                pointer.x / m.scale - m.origin.x,
                pointer.y / m.scale - m.origin.y,
            );
            if let Some(found) = hit_widget(*entity, &item.tree, local) {
                return found;
            }
        }
    }
    let mut nearest: Option<(f32, Option<ButtonHit>)> = None;
    for (entity, item) in &scene.world_view.items {
        if !scene.instances.get(entity).is_some_and(|i| i.is_shown()) {
            continue;
        }
        let Some((t, local)) = plane_point(scene, *entity, &camera, output, pointer) else {
            continue;
        };
        if nearest.as_ref().is_some_and(|(best, _)| *best <= t) {
            continue;
        }
        if let Some(found) = hit_widget(*entity, &item.tree, local) {
            nearest = Some((t, found));
        }
    }
    nearest.and_then(|(_, found)| found)
}

/// Whether a press at `(x, y)` is the widgets'.
pub fn claims(world: &World, x: f64, y: f64) -> bool {
    runtime_of(world)
        .is_some_and(|runtime| hit(&runtime.lock(), Vec2::new(x as f32, y as f32)).is_some())
}

/// A pointer event, in output pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pointer {
    Moved(Vec2),
    Down(Vec2),
    Up(Vec2),
}

fn button_of(key: &Option<ButtonHit>) -> Option<(Entity, NodeKey)> {
    key.as_ref().map(|h| (h.widget, h.node.clone()))
}

fn set_look(scene: &mut WidgetScene, hovered: bool, to: Option<(Entity, NodeKey)>) {
    let mut touched = Vec::new();
    for (entity, instance) in &mut scene.instances {
        let wanted = to
            .as_ref()
            .filter(|(e, _)| e == entity)
            .map(|(_, node)| node.clone());
        let slot = if hovered {
            &mut instance.hovered
        } else {
            &mut instance.pressed
        };
        if *slot != wanted {
            *slot = wanted;
            touched.push(*entity);
        }
    }
    for entity in touched {
        scene.touch(entity);
    }
}

/// Something that happened to a button.
#[derive(Clone, Debug, PartialEq)]
pub struct Raised {
    /// The widget component's instance.
    pub widget: Entity,
    pub node: NodeKey,
    pub phase: ButtonPhase,
    /// For a click on a button that names an action: `on_action`'s value.
    pub action: Option<WidgetAction>,
}

impl Raised {
    fn new(widget: Entity, node: NodeKey, phase: ButtonPhase) -> Self {
        Self {
            widget,
            node,
            phase,
            action: None,
        }
    }
}

/// The button the pointer is over, or the one held down.
fn marked(scene: &WidgetScene, hovered: bool) -> Option<(Entity, NodeKey)> {
    scene.instances.iter().find_map(|(entity, instance)| {
        let slot = if hovered {
            &instance.hovered
        } else {
            &instance.pressed
        };
        slot.clone().map(|node| (*entity, node))
    })
}

/// Move the hover look to `to`, raising what that leaves and enters.
fn hover(scene: &mut WidgetScene, to: Option<(Entity, NodeKey)>, raised: &mut Vec<Raised>) {
    let from = marked(scene, true);
    if from == to {
        return;
    }
    if let Some((widget, node)) = from {
        raised.push(Raised::new(widget, node, ButtonPhase::Unhovered));
    }
    if let Some((widget, node)) = to.clone() {
        raised.push(Raised::new(widget, node, ButtonPhase::Hovered));
    }
    set_look(scene, true, to);
}

// ── Focus ──────────────────────────────────────────────────────────────────

/// The button with the focus.
pub fn focused(scene: &WidgetScene) -> Option<(Entity, NodeKey)> {
    scene
        .instances
        .iter()
        .find_map(|(entity, instance)| instance.focused.clone().map(|node| (*entity, node)))
}

/// Move the focus, raising what that leaves and enters. A button the accept
/// key holds is let go of without a click.
fn focus(scene: &mut WidgetScene, to: Option<(Entity, NodeKey)>, raised: &mut Vec<Raised>) {
    let from = focused(scene);
    if from == to {
        return;
    }
    if let Some((widget, node)) = scene.accepting.take() {
        set_look(scene, false, None);
        raised.push(Raised::new(widget, node, ButtonPhase::Released));
    }
    if let Some((widget, node)) = from {
        raised.push(Raised::new(widget, node, ButtonPhase::Unfocused));
        if let Some(instance) = scene.instances.get_mut(&widget) {
            instance.focused = None;
        }
        scene.touch(widget);
    }
    if let Some((widget, node)) = to {
        raised.push(Raised::new(widget, node.clone(), ButtonPhase::Focused));
        if let Some(instance) = scene.instances.get_mut(&widget) {
            instance.focused = Some(node);
        }
        scene.touch(widget);
    }
}

fn focusables_of(scene: &WidgetScene, widget: Entity) -> Vec<Focusable> {
    scene
        .shown_tree(widget)
        .map(navigation::focusables)
        .unwrap_or_default()
}

/// The button the focus goes to when nothing has it: of the screen widgets
/// from the top, the first that has one. With `marked_only`, only a button
/// marked Focused First.
fn initial(scene: &WidgetScene, marked_only: bool) -> Option<(Entity, NodeKey)> {
    let mut screen: Vec<_> = scene
        .instances
        .iter()
        .filter(|(_, i)| !i.placing.world_space)
        .map(|(entity, i)| ((i.placing.z_order, i.key), *entity))
        .collect();
    screen.sort_unstable_by_key(|(order, _)| std::cmp::Reverse(*order));
    screen.into_iter().find_map(|(_, widget)| {
        let list = focusables_of(scene, widget);
        let button = &list[navigation::first(&list)?];
        (!marked_only || button.first).then(|| (widget, button.key.clone()))
    })
}

/// The screen widgets with a Focused First button.
fn offering(scene: &WidgetScene) -> Vec<Entity> {
    scene
        .instances
        .iter()
        .filter(|(_, i)| !i.placing.world_space)
        .filter(|(entity, _)| focusables_of(scene, **entity).iter().any(|f| f.first))
        .map(|(entity, _)| *entity)
        .collect()
}

/// Where `widget` stands among the screen widgets: the greater is on top.
fn stacking(scene: &WidgetScene, widget: Entity) -> Option<impl Ord> {
    scene
        .instances
        .get(&widget)
        .map(|i| (i.placing.z_order, i.key))
}

/// Keep the focus true to what is shown: let go of a button that went away,
/// carry out what a script asked and, in the UI input mode, take a widget's
/// Focused First button. Nothing to do, and nothing allocated, while neither
/// the widgets nor the mode changed.
pub fn settle(scene: &mut WidgetScene, ui_mode: bool) -> Vec<Raised> {
    let screen = scene
        .pointer_view
        .and_then(|(output, _)| scene.screen_views.get(&output))
        .map_or(0, |view| view.layer.revision);
    let now = (
        scene.revision,
        screen,
        scene.world_view.layer.revision,
        ui_mode,
    );
    let mut raised = Vec::new();
    if scene.focus_checked == Some(now) {
        return raised;
    }
    if let Some((widget, node)) = focused(scene) {
        if !focusables_of(scene, widget).iter().any(|f| f.key == node) {
            focus(scene, None, &mut raised);
        }
    }
    if let Some((widget, request)) = scene.focus_request.take() {
        match &request.button {
            None => {
                scene.focus_cleared = true;
                if focused(scene).is_some_and(|(e, _)| e == widget) {
                    focus(scene, None, &mut raised);
                }
            }
            Some(name) if scene.shown_tree(widget).is_some() => {
                let list = focusables_of(scene, widget);
                let found = if name.is_empty() {
                    navigation::first(&list)
                } else {
                    list.iter().position(|f| &f.name == name)
                };
                match found {
                    Some(index) => {
                        scene.focus_cleared = false;
                        focus(scene, Some((widget, list[index].key.clone())), &mut raised)
                    }
                    None => {
                        tracing::warn!(button = %name, "set_focus: the widget has no focusable button of this name")
                    }
                }
            }
            // Not shown yet: kept until it is.
            Some(_) => scene.focus_request = Some((widget, request)),
        }
    }
    // A request for a widget the game shows, not laid out yet, is waited for;
    // one for a widget it does not show holds nothing up.
    let waiting = scene
        .focus_request
        .as_ref()
        .is_some_and(|(widget, _)| scene.instances.get(widget).is_some_and(|i| i.is_shown()));
    let offered = offering(scene);
    // The topmost that was just shown: it takes the focus from what it covers.
    let shown = offered
        .iter()
        .copied()
        .filter(|widget| !scene.focus_offered.contains(widget))
        .max_by_key(|&widget| stacking(scene, widget));
    scene.focus_offered = offered;
    if !ui_mode || shown.is_some() {
        scene.focus_cleared = false;
    }
    let covered = shown.is_some_and(|shown| {
        focused(scene).is_some_and(|(widget, _)| stacking(scene, widget) < stacking(scene, shown))
    });
    if ui_mode && !waiting && !scene.focus_cleared && (focused(scene).is_none() || covered) {
        let first = initial(scene, true);
        focus(scene, first, &mut raised);
    }
    // Checked against what the changes above left.
    scene.focus_checked = Some((scene.revision, now.1, now.2, ui_mode));
    raised
}

/// Take what a key or controller asks: returns what happened to the buttons,
/// and the widget back was pressed on.
pub fn navigate(
    scene: &mut WidgetScene,
    nav: Nav,
    ui_mode: bool,
) -> (Vec<Raised>, Option<(Entity, WidgetAction)>) {
    let mut raised = Vec::new();
    let mut back = None;
    scene.focus_cleared = false;
    let current = focused(scene);
    match nav {
        Nav::Move(direction) => match &current {
            Some((widget, node)) => {
                let list = focusables_of(scene, *widget);
                if let Some(to) = list
                    .iter()
                    .position(|f| f.key == *node)
                    .and_then(|from| navigation::step(&list, from, direction))
                {
                    focus(scene, Some((*widget, list[to].key.clone())), &mut raised);
                }
            }
            None if ui_mode => {
                let first = initial(scene, false);
                focus(scene, first, &mut raised);
            }
            None => {}
        },
        Nav::AcceptDown => match current {
            Some((widget, node)) => {
                scene.accepting = Some((widget, node.clone()));
                raised.push(Raised::new(widget, node.clone(), ButtonPhase::Pressed));
                set_look(scene, false, Some((widget, node)));
            }
            None if ui_mode => {
                let first = initial(scene, false);
                focus(scene, first, &mut raised);
            }
            None => {}
        },
        Nav::AcceptUp => {
            if let Some((widget, node)) = scene.accepting.take() {
                set_look(scene, false, None);
                raised.push(Raised::new(widget, node.clone(), ButtonPhase::Released));
                if let Some(button) = focusables_of(scene, widget)
                    .into_iter()
                    .find(|f| f.key == node)
                {
                    let mut click = Raised::new(widget, node, ButtonPhase::Clicked);
                    click.action = (!button.action.is_empty()).then(|| WidgetAction {
                        action: button.action,
                        node: button.name,
                    });
                    raised.push(click);
                }
            }
        }
        Nav::Back => {
            let on = current.or_else(|| ui_mode.then(|| initial(scene, false)).flatten());
            if let Some((widget, node)) = on {
                let name = focusables_of(scene, widget)
                    .into_iter()
                    .find(|f| f.key == node && focused(scene).is_some())
                    .map(|f| f.name)
                    .unwrap_or_default();
                back = Some((
                    widget,
                    WidgetAction {
                        action: "back".into(),
                        node: name,
                    },
                ));
            }
        }
    }
    (raised, back)
}

/// Take a pointer event: update the buttons' looks; returns what happened to
/// them, in order.
pub fn handle(scene: &mut WidgetScene, event: Pointer) -> Vec<Raised> {
    let mut raised = Vec::new();
    match event {
        Pointer::Moved(at) => {
            let under = hit(scene, at).filter(|h| h.enabled);
            let entered = button_of(&under) != marked(scene, true);
            hover(scene, button_of(&under), &mut raised);
            if entered {
                follow(scene, button_of(&under), &mut raised);
            }
        }
        Pointer::Down(at) => {
            let under = hit(scene, at).filter(|h| h.enabled);
            hover(scene, button_of(&under), &mut raised);
            follow(scene, button_of(&under), &mut raised);
            if let Some((widget, node)) = button_of(&under) {
                raised.push(Raised::new(widget, node, ButtonPhase::Pressed));
            }
            set_look(scene, false, button_of(&under));
        }
        Pointer::Up(at) => {
            let under = hit(scene, at).filter(|h| h.enabled);
            let held = marked(scene, false);
            set_look(scene, false, None);
            let Some((widget, node)) = held else {
                return raised;
            };
            raised.push(Raised::new(widget, node.clone(), ButtonPhase::Released));
            let over = under.filter(|h| h.widget == widget && h.node == node);
            if let Some(hit) = over {
                let mut click = Raised::new(widget, node, ButtonPhase::Clicked);
                click.action = (!hit.action.is_empty()).then(|| WidgetAction {
                    action: hit.action,
                    node: hit.name,
                });
                raised.push(click);
            }
        }
    }
    raised
}

/// The focus, while something has it, goes to the focusable button the pointer
/// went to, so the two never mark different buttons.
fn follow(scene: &mut WidgetScene, to: Option<(Entity, NodeKey)>, raised: &mut Vec<Raised>) {
    let Some((widget, node)) = to else { return };
    if focused(scene).is_some() && focusables_of(scene, widget).iter().any(|f| f.key == node) {
        focus(scene, Some((widget, node)), raised);
    }
}

/// Queue the component events of what happened.
fn publish(world: &mut World, scene_ids: &[(Entity, WidgetId)], raised: Vec<Raised>) {
    for event in raised {
        if let Some((_, id)) = scene_ids.iter().find(|(e, _)| *e == event.widget) {
            queue_button_event(world, event.widget, id, &event.node, event.phase);
        }
        if let Some(action) = event.action {
            queue_action(world, event.widget, action);
        }
    }
}

/// An input event waiting for the next frame.
#[derive(Clone, Debug)]
enum Input {
    Pointer(Pointer),
    Key { code: i64, down: bool },
    Control { control: String, value: f64 },
}

#[derive(Default)]
struct Inbox(Arc<Mutex<Vec<Input>>>);

/// The session's subscription to the input events.
struct Listening {
    hub: EventHub,
    inbox: Inbox,
    _subscriptions: Vec<SyncSubscription>,
}

fn text(event: &DynEvent, field: usize) -> String {
    match event.fields.get(field) {
        Some(DynValue::Str(v)) => v.to_string(),
        _ => String::new(),
    }
}

fn number(event: &DynEvent, field: usize) -> f64 {
    match event.fields.get(field) {
        Some(DynValue::F64(v)) => *v,
        Some(DynValue::I64(v)) => *v as f64,
        _ => 0.0,
    }
}

impl Listening {
    fn to(hub: &EventHub) -> Self {
        use pulsar_events::builtin::{
            ControllerChanged, GamepadChanged, KeyDown, KeyUp, MouseMoved, PointerClaimedDown,
            PointerClaimedUp,
        };
        let inbox = Inbox::default();
        let mut subscriptions = Vec::new();
        let mut route = |id: u64, make: fn(&DynEvent) -> Option<Input>| {
            let queue = inbox.0.clone();
            subscriptions.push(hub.bus().subscribe_dyn(
                id,
                SubscribeOptions::default(),
                Box::new(move |event: &DynEvent| {
                    if let Some(input) = make(event) {
                        queue
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(input);
                    }
                }),
            ));
        };
        route(MouseMoved::stable_type_id(), |e| {
            Some(Input::Pointer(Pointer::Moved(Vec2::new(
                number(e, 0) as f32,
                number(e, 1) as f32,
            ))))
        });
        // The primary button only (0).
        route(PointerClaimedDown::stable_type_id(), |e| {
            (number(e, 0) == 0.0).then(|| {
                let at = Vec2::new(number(e, 1) as f32, number(e, 2) as f32);
                Input::Pointer(Pointer::Down(at))
            })
        });
        route(PointerClaimedUp::stable_type_id(), |e| {
            (number(e, 0) == 0.0).then(|| {
                let at = Vec2::new(number(e, 1) as f32, number(e, 2) as f32);
                Input::Pointer(Pointer::Up(at))
            })
        });
        route(KeyDown::stable_type_id(), |e| {
            Some(Input::Key {
                code: number(e, 0) as i64,
                down: true,
            })
        });
        route(KeyUp::stable_type_id(), |e| {
            Some(Input::Key {
                code: number(e, 0) as i64,
                down: false,
            })
        });
        // A pad the input runtime reads, and one the host reads (a headset).
        for id in [
            ControllerChanged::stable_type_id(),
            GamepadChanged::stable_type_id(),
        ] {
            route(id, |e| {
                Some(Input::Control {
                    control: text(e, 0),
                    value: number(e, 1),
                })
            });
        }
        Self {
            hub: hub.clone(),
            inbox,
            _subscriptions: subscriptions,
        }
    }
}

/// The interaction system's state, a session resource.
#[derive(Default)]
struct Session {
    listening: Option<Listening>,
    taken: Vec<Input>,
    devices: Devices,
}

/// The per-frame system of a playing session: takes the input events since the
/// last frame, keeps the focus true and raises the component events.
pub fn system(context: &mut SystemContext<'_>) {
    let Some(runtime) = ensure_runtime(context.world) else {
        return;
    };
    // The UI input mode: gameplay reads nothing, so the widgets may take the
    // keys and the controller.
    let ui_mode = context
        .runtime
        .scope()
        .resource::<GameplayInputSuppressed>()
        .is_some_and(|held| held.passthrough.is_empty());
    let session = context
        .runtime
        .scope_mut()
        .get_or_insert_with(Session::default);
    if !session
        .listening
        .as_ref()
        .is_some_and(|l| l.hub.ptr_eq(context.events))
    {
        session.listening = Some(Listening::to(context.events));
    }
    session.taken.clear();
    if let Some(listening) = &session.listening {
        session.taken.append(
            &mut listening
                .inbox
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }
    let mut raised = Vec::new();
    let mut backs = Vec::new();
    // The id of each widget something happened to.
    let mut ids: Vec<(Entity, WidgetId)> = Vec::new();
    // The name of the focused button of each widget the focus left or entered.
    let mut names: Vec<(Entity, String)> = Vec::new();
    {
        let mut scene = runtime.lock();
        scene.sync(context.world);
        raised.extend(settle(&mut scene, ui_mode));
        let now = Instant::now();
        let mut asked = Vec::new();
        for input in &session.taken {
            match input {
                Input::Pointer(pointer) => raised.extend(handle(&mut scene, *pointer)),
                Input::Key { code, down } => {
                    asked.extend(session.devices.key(*code, *down, now));
                }
                Input::Control { control, value } => {
                    asked.extend(session.devices.control(control, *value, now));
                }
            }
            for nav in asked.drain(..) {
                let (happened, back) = navigate(&mut scene, nav, ui_mode);
                raised.extend(happened);
                backs.extend(back);
            }
        }
        if let Some(nav) = session.devices.repeat(now) {
            raised.extend(navigate(&mut scene, nav, ui_mode).0);
        }
        for event in &raised {
            let shown = scene.instances.get(&event.widget);
            if matches!(event.phase, ButtonPhase::Focused | ButtonPhase::Unfocused)
                && !names.iter().any(|(e, _)| *e == event.widget)
            {
                let name = shown
                    .and_then(|i| i.focused.as_ref())
                    .and_then(|node| {
                        focusables_of(&scene, event.widget)
                            .into_iter()
                            .find(|f| f.key == *node)
                    })
                    .map(|f| f.name)
                    .unwrap_or_default();
                names.push((event.widget, name));
            }
            if ids.iter().any(|(e, _)| *e == event.widget) {
                continue;
            }
            if let Some((_, loaded)) = shown.and_then(|i| i.widget.as_ref()) {
                ids.push((event.widget, loaded.asset.id.clone()));
            }
        }
    }
    for (widget, name) in names {
        let differs = context
            .world
            .get::<WidgetComponent>(widget)
            .is_some_and(|c| c.focused_button != name);
        if differs {
            if let Some(mut component) = context.world.get_mut::<WidgetComponent>(widget) {
                component.focused_button = name;
            }
        }
    }
    publish(context.world, &ids, raised);
    for (widget, back) in backs {
        queue_back(context.world, widget, back);
    }
}

/// What a button looks like now (tests).
pub fn look(scene: &WidgetScene, widget: Entity, node: &NodeKey) -> PreviewState {
    match scene.instances.get(&widget) {
        Some(i) if i.pressed.as_ref() == Some(node) => PreviewState::Pressed,
        Some(i) if i.hovered.as_ref() == Some(node) => PreviewState::Hovered,
        Some(i) if i.focused.as_ref() == Some(node) => PreviewState::Focused,
        _ => PreviewState::Normal,
    }
}
