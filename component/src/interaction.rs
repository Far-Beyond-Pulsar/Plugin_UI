//! Interaction: which button or control (slider, check box, text input) is under
//! the pointer or has the focus, how it looks, the values the player gives the
//! controls, their events ([`crate::events`]), `on_action` when one with an
//! action is clicked or changed and `on_back`.
//!
//! **Values.** A slider follows the pointer from the press on, also past its
//! ends, and Left and Right (Up and Down for an upright one) step it while it
//! has the focus. A check box is ticked as a button is clicked. A text input is
//! typed into while it has the focus ([`crate::field`]), which a click gives it
//! in either input mode. Each change raises `changed`; letting go of the
//! slider, Enter and leaving the control raise `committed`. A change is written
//! to the component at the end of the frame's input ([`publish`]), and until
//! the scene has read it back it is in [`WidgetScene::changed`], so two changes
//! in one frame add up.
//!
//! **Lists.** A click or accept opens the list of a combo box. While it is open
//! it takes the pointer and the keys first (`lists`).
//!
//! **Scrolling.** The wheel, a held scrollbar, Page Up and Page Down and the
//! right stick scroll a scroll box, and it follows the focus (`scrolling`).
//!
//! **Focus.** At most one button or control of the world's widgets has it. A script gives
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
use pulsar_world_registry::{GameplayInputSuppressed, GameplayKeyboardTaken, SystemContext};
use serde_json::{Value as Json, json};
use widget_asset::controls::{self, ControlKind, is_operated};
use widget_asset::display::{self, PreviewState};
use widget_asset::layout::is_drawn;
use widget_asset::model::schema::Kind;
use widget_asset::model::{Vec2, WidgetId};
use widget_asset::resolve::ResolvedNode;

use crate::component::{WidgetAction, WidgetComponent, queue_action, queue_back};
use crate::events::{ButtonPhase, queue_button_event, queue_value_event};
use crate::field::{
    Clipboard, Did, Field, Modifiers, REPEAT_DELAY, REPEAT_EVERY, Rules, SystemClipboard,
};
use crate::happened::{Happened, WidgetEvent};
use crate::navigation::{self, Devices, Direction, Focusable, Nav};
use crate::runtime::{NodeKey, PointerCamera, WidgetScene, ensure_runtime, runtime_of};
use crate::touch;

mod lists;
mod memory;
mod scrolling;
mod sight;

pub(crate) use memory::FocusMemory;

/// A button or control under the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct ButtonHit {
    pub widget: Entity,
    pub node: NodeKey,
    pub kind: Kind,
    pub name: String,
    pub action: String,
    pub enabled: bool,
}

/// The innermost button or control that the node `at` is part of.
fn operated_at(scene: &WidgetScene, at: &(Entity, NodeKey)) -> Option<ButtonHit> {
    let mut found = None;
    scene.shown_tree(at.0)?.walk(&mut |node| {
        if is_operated(node.kind) && at.1.starts_with(&node.key) {
            let view = node.view();
            // A parent is walked before its children: the innermost wins.
            found = Some(ButtonHit {
                widget: at.0,
                node: node.key.clone(),
                kind: node.kind,
                name: node.name.clone(),
                action: view.text("action"),
                enabled: view.bool("enabled"),
            });
        }
    });
    found
}

/// The ray under `pointer` in frame space (camera-relative): where it starts,
/// on the near plane, and its unit direction.
fn pointer_ray(camera: &PointerCamera, output: [u32; 2], pointer: Vec2) -> (Vec3, Vec3) {
    let ndc_x = pointer.x / output[0].max(1) as f32 * 2.0 - 1.0;
    let ndc_y = 1.0 - pointer.y / output[1].max(1) as f32 * 2.0;
    // Reversed depth: 1 is the near plane; a smaller depth is farther.
    let inverse = camera.view_proj.inverse();
    let unproject = |z: f32| {
        let p = inverse * Vec4::new(ndc_x, ndc_y, z, 1.0);
        p.truncate() / p.w
    };
    let near = unproject(1.0);
    (near, (unproject(0.5) - near).normalize_or_zero())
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
    let (near, direction) = pointer_ray(camera, output, pointer);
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

/// Where `pointer` (output pixels) is on `widget`, in its layout units, also
/// outside it.
pub(crate) fn point_on(scene: &WidgetScene, widget: Entity, pointer: Vec2) -> Option<Vec2> {
    let (output, camera) = scene.pointer_view?;
    if scene.instances.get(&widget)?.placing.world_space {
        return plane_point(scene, widget, &camera, output, pointer).map(|(_, local)| local);
    }
    let item = scene.screen_views.get(&output)?.items.get(&widget)?;
    Some(unmapped(&item.mapping, pointer))
}

pub(crate) fn unmapped(m: &crate::paint::Mapping, pointer: Vec2) -> Vec2 {
    Vec2::new(
        pointer.x / m.scale - m.origin.x,
        pointer.y / m.scale - m.origin.y,
    )
}

/// The button or control under `pointer` (output pixels) in the view last
/// shown. A widget's solid parts hide what is under them.
pub fn hit(scene: &WidgetScene, pointer: Vec2) -> Option<ButtonHit> {
    operated_at(scene, &solid(scene, pointer)?)
}

/// The innermost solid part of a widget under `pointer`: of the screen widgets
/// from the top, then of the nearest world widget with nothing solid in front
/// of it (`sight`).
fn solid(scene: &WidgetScene, pointer: Vec2) -> Option<(Entity, NodeKey)> {
    let (output, camera) = scene.pointer_view?;
    let part = |tree: &ResolvedNode, local: Vec2| {
        display::hit_test(tree, local, &|_| true).map(|node| node.key.clone())
    };
    if let Some(view) = scene.screen_views.get(&output) {
        for batch in view.layer.batches.iter().rev() {
            let Some((entity, _)) = scene.instances.iter().find(|(_, i)| i.key == batch.key) else {
                continue;
            };
            let Some(item) = view.items.get(entity) else {
                continue;
            };
            if let Some(found) = part(&item.tree, unmapped(&item.mapping, pointer)) {
                return Some((*entity, found));
            }
        }
    }
    let mut nearest: Option<(f32, Entity, NodeKey)> = None;
    for (entity, item) in &scene.world_view.items {
        if !scene.instances.get(entity).is_some_and(|i| i.is_shown()) {
            continue;
        }
        let Some((t, local)) = plane_point(scene, *entity, &camera, output, pointer) else {
            continue;
        };
        if nearest.as_ref().is_some_and(|(best, ..)| *best <= t) {
            continue;
        }
        if let Some(found) = part(&item.tree, local)
            && !sight::blocked(scene, *entity, &camera, output, pointer, t)
        {
            nearest = Some((t, *entity, found));
        }
    }
    nearest.map(|(_, entity, found)| (entity, found))
}

/// Whether another widget is solid at `pointer` over `widget`: a screen widget
/// stacked above it, or, for a widget in the world, any screen widget or a
/// nearer one in the world.
fn covered(scene: &WidgetScene, widget: Entity, pointer: Vec2) -> bool {
    let Some((output, camera)) = scene.pointer_view else {
        return false;
    };
    let Some(owner) = scene.instances.get(&widget) else {
        return false;
    };
    let solid_at =
        |tree: &ResolvedNode, local: Vec2| display::hit_test(tree, local, &|_| true).is_some();
    if let Some(view) = scene.screen_views.get(&output) {
        for batch in view.layer.batches.iter().rev() {
            if batch.key == owner.key {
                return false;
            }
            let Some((entity, _)) = scene.instances.iter().find(|(_, i)| i.key == batch.key) else {
                continue;
            };
            let Some(item) = view.items.get(entity) else {
                continue;
            };
            if solid_at(&item.tree, unmapped(&item.mapping, pointer)) {
                return true;
            }
        }
    }
    let distance = |entity: Entity| plane_point(scene, entity, &camera, output, pointer);
    let Some((own, _)) = distance(widget) else {
        return false;
    };
    scene.world_view.items.iter().any(|(entity, item)| {
        *entity != widget
            && scene.instances.get(entity).is_some_and(|i| i.is_shown())
            && distance(*entity).is_some_and(|(t, local)| t < own && solid_at(&item.tree, local))
    })
}

/// Whether `widget`'s node at `node` is still one the player could type into:
/// shown and enabled, whether or not the keys can move the focus to it.
fn still_usable(scene: &WidgetScene, widget: Entity, node: &NodeKey) -> bool {
    scene.shown_tree(widget).is_some_and(|tree| {
        let path = controls::path(tree, node);
        !path.is_empty()
            && path
                .iter()
                .all(|node| is_drawn(node) && node.view().bool("enabled"))
    })
}

/// Whether a press at `(x, y)` is the widgets'.
pub fn claims(world: &World, x: f64, y: f64) -> bool {
    let pointer = Vec2::new(x as f32, y as f32);
    runtime_of(world).is_some_and(|runtime| {
        let scene = runtime.lock();
        lists::under(&scene, pointer).is_some()
            || hit(&scene, pointer).is_some()
            || scrolling::thumb_under(&scene, pointer).is_some()
            || touch::under(&scene, pointer).is_some()
    })
}

/// A pointer event, in output pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pointer {
    Moved(Vec2),
    Down(Vec2),
    Up(Vec2),
    /// A press that is not the widgets': it went to the game.
    Away,
    /// The wheel turned, in notches: up and right are positive.
    Wheel(Vec2),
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

/// Something that happened to a button or a control.
#[derive(Clone, Debug, PartialEq)]
pub struct Raised {
    /// The widget component's instance.
    pub widget: Entity,
    pub node: NodeKey,
    pub phase: ButtonPhase,
    /// For a click on a button, or a value a control was given, that names an
    /// action: `on_action`'s value.
    pub action: Option<WidgetAction>,
    /// The control's new value, for `changed` and `committed`.
    pub value: Option<Json>,
}

impl Raised {
    fn new(widget: Entity, node: NodeKey, phase: ButtonPhase) -> Self {
        Self {
            widget,
            node,
            phase,
            action: None,
            value: None,
        }
    }
}

/// The button or control the pointer is over, or the one held down.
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

// ── Values ─────────────────────────────────────────────────────────────────

/// The kind of the node `at`, while it is shown.
fn kind_of(scene: &WidgetScene, at: &(Entity, NodeKey)) -> Option<Kind> {
    let tree = scene.shown_tree(at.0)?;
    controls::find(tree, &at.1).map(|node| node.kind)
}

/// The value the control `at` has, with what the player changed this frame.
pub fn value(scene: &WidgetScene, at: &(Entity, NodeKey)) -> Option<Json> {
    if let Some(changed) = scene.changed.get(at) {
        return Some(changed.clone());
    }
    let instance = scene.instances.get(&at.0)?;
    let (_, widget) = instance.widget.as_ref()?;
    let control = crate::controls::at(widget, &at.1)?;
    Some(crate::controls::value(
        widget,
        control,
        &instance.parameters,
        &instance.controls,
    ))
}

fn text_at(scene: &WidgetScene, at: &(Entity, NodeKey)) -> String {
    match value(scene, at) {
        Some(Json::String(text)) => text,
        _ => String::new(),
    }
}

/// `on_action`'s value for the control `at`, when it names an action.
fn action_of(scene: &WidgetScene, at: &(Entity, NodeKey)) -> Option<WidgetAction> {
    let node = controls::find(scene.shown_tree(at.0)?, &at.1)?;
    let action = node.view().text("action");
    (!action.is_empty()).then(|| WidgetAction {
        action,
        node: node.name.clone(),
    })
}

/// The player gives the control `at` the value `to`. The one it has changes
/// nothing.
fn change(scene: &mut WidgetScene, at: &(Entity, NodeKey), to: &Json, raised: &mut Vec<Raised>) {
    let stored = scene
        .instances
        .get(&at.0)
        .and_then(|i| i.widget.as_ref())
        .and_then(|(_, widget)| {
            let control = crate::controls::at(widget, &at.1)?;
            Some((control.kind, crate::controls::stored(widget, control, to)?))
        });
    let Some((kind, to)) = stored else { return };
    // Compared as the control's class: a whole-number parameter reads as one.
    if value(scene, at).and_then(|now| kind.class().coerce(&now)) == kind.class().coerce(&to) {
        return;
    }
    if scene.uncommitted.as_ref().is_some_and(|other| other != at) {
        commit(scene, raised);
    }
    scene.changed.insert(at.clone(), to.clone());
    let mut changed = Raised::new(at.0, at.1.clone(), ButtonPhase::Changed);
    changed.value = Some(to);
    match kind {
        // A tick or a choice is all there is to it.
        ControlKind::CheckBox | ControlKind::ComboBox => changed.action = action_of(scene, at),
        ControlKind::Slider | ControlKind::TextInput => scene.uncommitted = Some(at.clone()),
        ControlKind::ScrollBox => {}
    }
    raised.push(changed);
}

/// The player is done with the control still being changed, if there is one.
fn commit(scene: &mut WidgetScene, raised: &mut Vec<Raised>) {
    if let Some(at) = scene.uncommitted.take() {
        raise_committed(scene, at, raised);
    }
}

fn raise_committed(scene: &WidgetScene, at: (Entity, NodeKey), raised: &mut Vec<Raised>) {
    let Some(value) = value(scene, &at) else {
        return;
    };
    let action = action_of(scene, &at);
    let mut committed = Raised::new(at.0, at.1, ButtonPhase::Committed);
    committed.value = Some(value);
    committed.action = action;
    raised.push(committed);
}

fn toggle(scene: &mut WidgetScene, at: &(Entity, NodeKey), raised: &mut Vec<Raised>) {
    let ticked = value(scene, at).and_then(|v| v.as_bool()).unwrap_or(false);
    change(scene, at, &json!(!ticked), raised);
}

/// Put the middle of slider `at`'s handle under the pointer.
fn slide(scene: &mut WidgetScene, at: &(Entity, NodeKey), pointer: Vec2, raised: &mut Vec<Raised>) {
    let to = point_on(scene, at.0, pointer).and_then(|p| {
        let (node, p) = controls::locate(scene.shown_tree(at.0)?, &at.1, p)?;
        Some(controls::slider_value_at(node, p))
    });
    if let Some(to) = to {
        change(scene, at, &to, raised);
    }
}

/// Step slider `at` with `direction`; `false` when that is not along it.
fn nudge(
    scene: &mut WidgetScene,
    at: &(Entity, NodeKey),
    direction: Direction,
    raised: &mut Vec<Raised>,
) -> bool {
    let Some(node) = scene
        .shown_tree(at.0)
        .and_then(|tree| controls::find(tree, &at.1))
    else {
        return false;
    };
    let vertical = node.view().choice("orientation") == "vertical";
    let by = match direction {
        Direction::Right if !vertical => 1.0,
        Direction::Left if !vertical => -1.0,
        Direction::Up if vertical => 1.0,
        Direction::Down if vertical => -1.0,
        _ => return false,
    };
    let now = value(scene, at).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    let (min, max) = (node.view().f32("min"), node.view().f32("max"));
    let to = now.max(min).min(max) + by * controls::slider_step(node);
    let to = controls::slider_value(node, to);
    change(scene, at, &to, raised);
    true
}

// ── Typing ─────────────────────────────────────────────────────────────────

/// Whether `at` is the text input being typed into.
fn is_field(scene: &WidgetScene, at: &(Entity, NodeKey)) -> bool {
    scene
        .field
        .as_ref()
        .is_some_and(|f| f.widget == at.0 && f.node == at.1)
}

/// Do something to the text input being typed into, then work out how it is
/// drawn. `None` when there is none, or it is not shown.
fn with_field<T>(
    scene: &mut WidgetScene,
    act: impl FnOnce(&mut Field, &ResolvedNode) -> T,
) -> Option<T> {
    let mut field = scene.field.take()?;
    let done = scene
        .shown_tree(field.widget)
        .and_then(|tree| controls::find(tree, &field.node))
        .map(|node| {
            let done = act(&mut field, node);
            field.place(node);
            done
        });
    let widget = field.widget;
    scene.field = Some(field);
    if done.is_some() {
        scene.touch(widget);
    }
    done
}

/// Keep the text input being typed into true to a value a script set, and
/// blink its caret.
fn follow_field(scene: &mut WidgetScene, now: Instant) {
    let Some(at) = scene.field.as_ref().map(|f| (f.widget, f.node.clone())) else {
        return;
    };
    let text = text_at(scene, &at);
    if scene.field.as_ref().is_some_and(|f| f.typing.text != text) {
        with_field(scene, |field, _| field.typing.replace(text));
    } else if scene.field.as_mut().is_some_and(|f| f.blink(now)) {
        scene.touch(at.0);
    }
}

/// The text of the field went its way: tell the control.
fn typed(scene: &mut WidgetScene, raised: &mut Vec<Raised>) {
    let Some((at, text)) = scene
        .field
        .as_ref()
        .map(|f| ((f.widget, f.node.clone()), f.typing.text.clone()))
    else {
        return;
    };
    change(scene, &at, &json!(text), raised);
}

/// Characters the player typed.
pub fn type_text(scene: &mut WidgetScene, text: &str) -> Vec<Raised> {
    let mut raised = Vec::new();
    if with_field(scene, |field, node| {
        field.typing.insert(text, Rules::of(node));
    })
    .is_some()
    {
        typed(scene, &mut raised);
    }
    raised
}

/// A key (`pulsar_events::keycodes` name) went down while a text input is typed
/// into: what it did, or `None` when it is not the field's (it moves the focus
/// or goes back).
pub fn type_key(
    scene: &mut WidgetScene,
    name: &str,
    held: Modifiers,
    clipboard: &mut dyn Clipboard,
) -> Option<Vec<Raised>> {
    let did = with_field(scene, |field, node| {
        let rules = Rules::of(node);
        if rules.multiline && matches!(name, "ArrowUp" | "ArrowDown") {
            return if field.line(node, name == "ArrowDown", held.shift) {
                Did::Moved
            } else {
                Did::Nothing
            };
        }
        field.typing.key(name, held, rules, clipboard)
    })?;
    let mut raised = Vec::new();
    match did {
        Did::Nothing => return None,
        Did::Moved => {}
        Did::Edited => typed(scene, &mut raised),
        Did::Committed => {
            // Also when nothing was typed: Enter says "this one".
            scene.uncommitted = None;
            if let Some(at) = scene.field.as_ref().map(|f| (f.widget, f.node.clone())) {
                raise_committed(scene, at, &mut raised);
            }
        }
    }
    Some(raised)
}

// ── Focus ──────────────────────────────────────────────────────────────────

/// The button or control with the focus.
pub fn focused(scene: &WidgetScene) -> Option<(Entity, NodeKey)> {
    scene
        .instances
        .iter()
        .find_map(|(entity, instance)| instance.focused.clone().map(|node| (*entity, node)))
}

/// Move the focus, raising what that leaves and enters. A button the accept
/// key holds is let go of without a click, and what is typed into a text input
/// that loses it is committed. One that gets it has all its text selected.
fn focus(scene: &mut WidgetScene, to: Option<(Entity, NodeKey)>, raised: &mut Vec<Raised>) {
    let from = focused(scene);
    if from == to {
        return;
    }
    if let Some((widget, node)) = scene.accepting.take() {
        set_look(scene, false, None);
        // Only a button has events of the press itself.
        if is_button(scene, widget, &node) {
            raised.push(Raised::new(widget, node, ButtonPhase::Released));
        }
    }
    commit(scene, raised);
    scene.field = None;
    lists::close(scene);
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
            instance.focused = Some(node.clone());
        }
        let at = (widget, node);
        if kind_of(scene, &at) == Some(Kind::TextInput) {
            let text = text_at(scene, &at);
            scene.field = Some(Field::new(at.0, at.1, text));
            with_field(scene, |_, _| ());
        }
        scene.touch(widget);
    }
}

/// Whether the node at `key` of `widget` is a button. By the file, so also
/// when the widget is no longer shown.
fn is_button(scene: &WidgetScene, widget: Entity, key: &NodeKey) -> bool {
    scene
        .instances
        .get(&widget)
        .and_then(|i| i.widget.as_ref())
        .is_none_or(|(_, widget)| crate::controls::at(widget, key).is_none())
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
fn stacking(scene: &WidgetScene, widget: Entity) -> Option<impl Ord + use<>> {
    scene
        .instances
        .get(&widget)
        .map(|i| (i.placing.z_order, i.key))
}

/// Whether a screen widget the game shows has no laid-out tree yet: a menu
/// shown this frame is known only after the next one is drawn.
fn awaits_layout(scene: &WidgetScene) -> bool {
    scene.instances.iter().any(|(entity, i)| {
        !i.placing.world_space
            && i.is_shown()
            && !scene.is_put_away(i)
            && scene.shown_tree(*entity).is_none()
    })
}

/// Whether any screen widget has something that can take the focus.
fn has_focusables(scene: &WidgetScene) -> bool {
    scene
        .instances
        .iter()
        .filter(|(_, i)| !i.placing.world_space)
        .any(|(entity, _)| !focusables_of(scene, *entity).is_empty())
}

/// The button left for a sub-menu that the focus can go back to: one that can
/// be focused again and has no widget with a Focused First button above it.
fn go_back(scene: &mut WidgetScene) -> Option<(Entity, NodeKey)> {
    let mut memory = std::mem::take(&mut scene.focus_memory);
    let top = scene
        .focus_offered
        .iter()
        .filter_map(|&widget| stacking(scene, widget))
        .max();
    let found = memory.restore(|(widget, node)| {
        top.as_ref()
            .is_none_or(|top| stacking(scene, *widget).is_some_and(|at| at >= *top))
            && focusables_of(scene, *widget).iter().any(|f| f.key == *node)
    });
    scene.focus_memory = memory;
    found
}

/// Where the first key goes when nothing has the focus.
fn take_up(scene: &mut WidgetScene, raised: &mut Vec<Raised>) {
    let to = go_back(scene).or_else(|| {
        let first = initial(scene, false);
        if let Some(first) = &first {
            scene.focus_memory.moved_to(first);
        }
        first
    });
    focus(scene, to, raised);
}

/// Keep the focus true to what is shown: let go of a button that went away,
/// carry out what a script asked and, in the UI input mode, go back to the
/// button that opened a sub-menu that closed, or take a widget's Focused First
/// button. Nothing to do, and nothing allocated, while neither
/// the widgets nor the mode changed.
pub fn settle(scene: &mut WidgetScene, ui_mode: bool) -> Vec<Raised> {
    lists::follow(scene);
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
        // A text input the keys pass over was focused by a click, and keeps
        // the focus while it is being typed into.
        let typed_into = scene
            .field
            .as_ref()
            .is_some_and(|f| f.widget == widget && f.node == node);
        if !focusables_of(scene, widget).iter().any(|f| f.key == node)
            && !(typed_into && still_usable(scene, widget, &node))
        {
            scene.focus_memory.lost((widget, node));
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
                        let to = (widget, list[index].key.clone());
                        match focused(scene) {
                            Some(from) if from.0 != widget => scene.focus_memory.lost(from),
                            Some(from) if from != to => scene.focus_memory.moved_within(from),
                            _ => {}
                        }
                        scene.focus_memory.moved_to(&to);
                        focus(scene, Some(to), &mut raised)
                    }
                    None => {
                        tracing::warn!(button = %name, "set_focus: the widget has no focusable button or control of this name")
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
    // Outside the menus, or with none left, nothing is gone back to.
    let pending = awaits_layout(scene);
    if !ui_mode || (!pending && !scene.focus_memory.is_empty() && !has_focusables(scene)) {
        scene.focus_memory.clear();
    }
    // A widget about to be laid out may be where the focus goes back to.
    let held = pending && !scene.focus_memory.is_empty();
    if ui_mode && !waiting && !held && !scene.focus_cleared && (focused(scene).is_none() || covered)
    {
        // A widget never left for another one is a sub-menu just opened.
        let opened = shown.is_some_and(|shown| !scene.focus_memory.knows(shown));
        match (!opened).then(|| go_back(scene)).flatten() {
            Some(back) => focus(scene, Some(back), &mut raised),
            None => {
                let first = initial(scene, true);
                if let Some(to) = &first {
                    if let Some(from) = focused(scene) {
                        scene.focus_memory.lost(from);
                    }
                    scene.focus_memory.moved_to(to);
                }
                focus(scene, first, &mut raised);
            }
        }
    }
    if raised.iter().any(|r| r.phase == ButtonPhase::Focused) {
        scrolling::reveal_focus(scene, &mut raised);
    }
    // Checked against what the changes above left.
    scene.focus_checked = Some((scene.revision, now.1, now.2, ui_mode));
    raised
}

/// Take what a key or controller asks: returns what happened to the buttons and
/// controls,
/// and the widget back was pressed on.
pub fn navigate(
    scene: &mut WidgetScene,
    nav: Nav,
    ui_mode: bool,
) -> (Vec<Raised>, Option<(Entity, WidgetAction)>) {
    let mut raised = Vec::new();
    let mut back = None;
    if lists::navigate(scene, nav, &mut raised) {
        return (raised, back);
    }
    scene.focus_cleared = false;
    let current = focused(scene);
    let kind = current.as_ref().and_then(|at| kind_of(scene, at));
    match nav {
        Nav::Move(direction) => match &current {
            Some(at) if kind == Some(Kind::Slider) && nudge(scene, at, direction, &mut raised) => {}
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
            None if ui_mode => take_up(scene, &mut raised),
            None => {}
        },
        Nav::AcceptDown => match current {
            // Nothing to press: a slider is moved, a text input typed into.
            Some(_) if matches!(kind, Some(Kind::Slider | Kind::TextInput)) => {}
            Some((widget, node)) => {
                scene.accepting = Some((widget, node.clone()));
                if kind == Some(Kind::Button) {
                    raised.push(Raised::new(widget, node.clone(), ButtonPhase::Pressed));
                }
                set_look(scene, false, Some((widget, node)));
            }
            None if ui_mode => take_up(scene, &mut raised),
            None => {}
        },
        Nav::AcceptUp => {
            let held = scene.accepting.take();
            if held.is_some() {
                set_look(scene, false, None);
            }
            if let Some(at) = held.as_ref().filter(|_| kind == Some(Kind::CheckBox)) {
                toggle(scene, at, &mut raised);
            } else if let Some(at) = held.as_ref().filter(|_| kind == Some(Kind::ComboBox)) {
                lists::open(scene, at);
            } else if let Some((widget, node)) = held {
                raised.push(Raised::new(widget, node.clone(), ButtonPhase::Released));
                if let Some(button) = focusables_of(scene, widget)
                    .into_iter()
                    .find(|f| f.key == node)
                {
                    let mut click = Raised::new(widget, node, ButtonPhase::Clicked);
                    click.action = (!button.action.is_empty()).then_some(WidgetAction {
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
    if raised.iter().any(|r| r.phase == ButtonPhase::Focused) {
        scrolling::reveal_focus(scene, &mut raised);
    }
    (raised, back)
}

/// Take a pointer event: update the looks and the values; returns what
/// happened to the buttons and controls, in order.
pub fn handle(scene: &mut WidgetScene, event: Pointer) -> Vec<Raised> {
    let mut raised = Vec::new();
    if let Pointer::Moved(at) | Pointer::Down(at) | Pointer::Up(at) = event {
        let same = scene.pointer.replace(at) == Some(at);
        if matches!(event, Pointer::Moved(_)) {
            scene.pointer_held = same;
        }
    }
    if lists::handle(scene, event, &mut raised) || scrolling::handle(scene, event, &mut raised) {
        return raised;
    }
    match event {
        Pointer::Moved(at) => {
            if drag(scene, at, &mut raised) {
                return raised;
            }
            let under = hit(scene, at).filter(|h| h.enabled);
            let entered = button_of(&under) != marked(scene, true);
            hover(scene, button_of(&under), &mut raised);
            // The pointer passing by neither ends typing nor begins it.
            let typing =
                scene.field.is_some() || under.as_ref().is_some_and(|h| h.kind == Kind::TextInput);
            if entered && !typing {
                follow(scene, button_of(&under), &mut raised);
            }
        }
        Pointer::Down(at) => {
            let under = hit(scene, at).filter(|h| h.enabled);
            hover(scene, button_of(&under), &mut raised);
            let pressed = button_of(&under);
            let kind = under.map(|h| h.kind);
            match &pressed {
                Some(to) if kind == Some(Kind::TextInput) => {
                    // Also one the keys skip: a click is how to reach it.
                    focus(scene, Some(to.clone()), &mut raised);
                    point(scene, to, at, false);
                }
                _ => {
                    leave_field(scene, pressed.as_ref(), &mut raised);
                    follow(scene, pressed.clone(), &mut raised);
                }
            }
            if let Some((widget, node)) = pressed.clone().filter(|_| kind == Some(Kind::Button)) {
                raised.push(Raised::new(widget, node, ButtonPhase::Pressed));
            }
            set_look(scene, false, pressed.clone());
            if let Some(slider) = pressed.filter(|_| kind == Some(Kind::Slider)) {
                slide(scene, &slider, at, &mut raised);
            }
        }
        Pointer::Up(at) => {
            let under = hit(scene, at).filter(|h| h.enabled);
            let held = marked(scene, false);
            set_look(scene, false, None);
            let Some((widget, node)) = held else {
                return raised;
            };
            let kind = kind_of(scene, &(widget, node.clone()));
            let over = under.filter(|h| h.widget == widget && h.node == node);
            match kind {
                Some(Kind::Slider) => commit(scene, &mut raised),
                Some(Kind::TextInput) => {}
                Some(Kind::ComboBox) => {
                    if over.is_some() {
                        lists::open(scene, &(widget, node));
                    }
                }
                Some(Kind::CheckBox) => {
                    if over.is_some() {
                        toggle(scene, &(widget, node), &mut raised);
                    }
                }
                _ => {
                    raised.push(Raised::new(widget, node.clone(), ButtonPhase::Released));
                    if let Some(hit) = over {
                        let mut click = Raised::new(widget, node, ButtonPhase::Clicked);
                        click.action = (!hit.action.is_empty()).then_some(WidgetAction {
                            action: hit.action,
                            node: hit.name,
                        });
                        raised.push(click);
                    }
                }
            }
        }
        Pointer::Away => leave_field(scene, None, &mut raised),
        Pointer::Wheel(_) => {}
    }
    raised
}

/// The pointer moved while it holds a slider or selects text: `true` when it
/// does, and hovers over nothing else meanwhile.
fn drag(scene: &mut WidgetScene, pointer: Vec2, raised: &mut Vec<Raised>) -> bool {
    // What the accept key holds is not the pointer's.
    let Some(held) = marked(scene, false).filter(|_| scene.accepting.is_none()) else {
        return false;
    };
    match kind_of(scene, &held) {
        Some(Kind::Slider) => slide(scene, &held, pointer, raised),
        Some(Kind::TextInput) => point(scene, &held, pointer, true),
        _ => return false,
    }
    true
}

/// Put the caret of the text input `at` under the pointer.
fn point(scene: &mut WidgetScene, at: &(Entity, NodeKey), pointer: Vec2, select: bool) {
    if !is_field(scene, at) {
        return;
    }
    let local = point_on(scene, at.0, pointer)
        .and_then(|p| Some(controls::locate(scene.shown_tree(at.0)?, &at.1, p)?.1));
    if let Some(local) = local {
        with_field(scene, |field, node| field.point(node, local, select));
    }
}

/// A press somewhere other than the text input being typed into ends typing.
fn leave_field(
    scene: &mut WidgetScene,
    pressed: Option<&(Entity, NodeKey)>,
    raised: &mut Vec<Raised>,
) {
    if scene.field.is_none() || pressed.is_some_and(|to| is_field(scene, to)) {
        return;
    }
    let to = pressed
        .filter(|(widget, node)| focusables_of(scene, *widget).iter().any(|f| f.key == *node));
    // The player let it go: a Focused First button does not take it back.
    scene.focus_cleared = to.is_none();
    let to = to.cloned();
    focus(scene, to, raised);
}

/// The focus, while something has it, goes to the focusable button the pointer
/// went to, so the two never mark different buttons.
fn follow(scene: &mut WidgetScene, to: Option<(Entity, NodeKey)>, raised: &mut Vec<Raised>) {
    let Some((widget, node)) = to else { return };
    if focused(scene).is_some() && focusables_of(scene, widget).iter().any(|f| f.key == node) {
        focus(scene, Some((widget, node)), raised);
    }
}

/// The mouse on the on-screen controls, as a finger is.
fn mouse(
    fingers: &mut touch::Fingers,
    scene: &WidgetScene,
    pointer: Pointer,
) -> Option<pulsar_events::builtin::VirtualKey> {
    match pointer {
        Pointer::Down(at) => fingers.press(scene, touch::MOUSE, at),
        Pointer::Moved(at) => fingers.moved(scene, touch::MOUSE, at),
        Pointer::Up(_) => fingers.release(touch::MOUSE),
        Pointer::Away | Pointer::Wheel(_) => None,
    }
}

/// The name of the node at `key` of the widget on `widget`, also when it is no
/// longer shown.
fn name_of(scene: &WidgetScene, widget: Entity, key: &NodeKey) -> String {
    scene
        .screen_views
        .values()
        .chain([&scene.world_view])
        .find_map(|view| controls::find(&view.items.get(&widget)?.tree, key))
        .map(|node| node.name.clone())
        .unwrap_or_default()
}

/// Write the values the player changed to the components, and queue the
/// component events of what happened: a handler reads the new value.
fn publish(world: &mut World, scene_ids: &[(Entity, WidgetId)], raised: Vec<Raised>) {
    for event in raised {
        if let Some(value) = event
            .value
            .as_ref()
            .filter(|_| event.phase == ButtonPhase::Changed)
        {
            let written = WidgetComponent::write_control(world, event.widget, &event.node, value);
            if let Err(error) = written {
                tracing::warn!(%error, "a control's value could not be kept");
            }
        }
        if let Some((_, id)) = scene_ids.iter().find(|(e, _)| *e == event.widget) {
            let kind = world.get::<WidgetComponent>(event.widget).and_then(|c| {
                let (_, widget) = c.loaded()?;
                Some(crate::controls::at(widget, &event.node)?.kind)
            });
            match event.value.as_ref().zip(kind) {
                Some((value, kind)) => {
                    let (widget, node, phase) = (event.widget, &event.node, event.phase);
                    queue_value_event(world, widget, id, node, kind, phase, value);
                }
                None => queue_button_event(world, event.widget, id, &event.node, event.phase),
            }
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
    Key {
        code: i64,
        down: bool,
    },
    Text(String),
    Control {
        control: String,
        value: f64,
    },
    /// A finger on a touch screen, for the on-screen controls ([`touch`]).
    Finger {
        finger: i64,
        phase: Phase,
        at: Vec2,
    },
}

/// What a finger did.
#[derive(Clone, Copy, Debug)]
enum Phase {
    Down,
    Moved,
    Up,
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

/// A finger event's `finger`, `x` and `y`.
fn finger(event: &DynEvent, phase: Phase) -> Input {
    Input::Finger {
        finger: number(event, 0) as i64,
        phase,
        at: Vec2::new(number(event, 1) as f32, number(event, 2) as f32),
    }
}

impl Listening {
    fn to(hub: &EventHub) -> Self {
        use pulsar_events::builtin::{
            ControllerChanged, GamepadChanged, KeyDown, KeyUp, MouseButtonDown, MouseMoved,
            MouseWheel, PointerClaimedDown, PointerClaimedUp, TextTyped, TouchDown, TouchMoved,
            TouchUp,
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
        route(MouseButtonDown::stable_type_id(), |_| {
            Some(Input::Pointer(Pointer::Away))
        });
        route(MouseWheel::stable_type_id(), |e| {
            Some(Input::Pointer(Pointer::Wheel(Vec2::new(
                number(e, 0) as f32,
                number(e, 1) as f32,
            ))))
        });
        route(TextTyped::stable_type_id(), |e| {
            Some(Input::Text(text(e, 0)))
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
        route(TouchDown::stable_type_id(), |e| {
            Some(finger(e, Phase::Down))
        });
        route(TouchMoved::stable_type_id(), |e| {
            Some(finger(e, Phase::Moved))
        });
        route(TouchUp::stable_type_id(), |e| Some(finger(e, Phase::Up)));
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
    held: Modifiers,
    /// The key held in the text input, and when it does what it did again.
    typing: Option<(i64, Instant)>,
    clipboard: SystemClipboard,
    /// The on-screen controls the fingers hold.
    fingers: touch::Fingers,
    /// The right stick, and when it last scrolled.
    stick: Vec2,
    scrolled: Option<Instant>,
}

impl Session {
    /// A key went down or up: what it did to the text input being typed into,
    /// or `None` when it is for the focus.
    fn field_key(
        &mut self,
        scene: &mut WidgetScene,
        code: i64,
        down: bool,
        now: Instant,
    ) -> Option<Vec<Raised>> {
        let name = pulsar_events::keycodes::info_for_code(code)?.name;
        self.held.key(name, down);
        if !down {
            // A release the focus never heard the press of is nothing to it.
            self.typing.take_if(|(held, _)| *held == code);
            return None;
        }
        self.typing = None;
        if name.starts_with("Shift") {
            return None;
        }
        let raised = type_key(scene, name, self.held, &mut self.clipboard)?;
        if crate::field::repeats(name) {
            self.typing = Some((code, now + REPEAT_DELAY));
        }
        Some(raised)
    }

    /// The key held in the text input, when it is due again.
    fn repeat_field(&mut self, scene: &mut WidgetScene, now: Instant) -> Vec<Raised> {
        let Some((code, due)) = self.typing.filter(|(_, due)| *due <= now) else {
            return Vec::new();
        };
        let name = pulsar_events::keycodes::info_for_code(code).map_or("", |k| k.name);
        let Some(raised) = type_key(scene, name, self.held, &mut self.clipboard) else {
            self.typing = None;
            return Vec::new();
        };
        // After a long frame it goes on from now, not through all it missed.
        self.typing = Some((code, (due + REPEAT_EVERY).max(now)));
        raised
    }
}

/// The per-frame system of a playing session: takes the input events since the
/// last frame, keeps the focus true and raises the component events.
pub fn system(context: &mut SystemContext<'_>) {
    let Some(runtime) = ensure_runtime(context.world) else {
        context
            .runtime
            .scope_mut()
            .remove_resource::<GameplayKeyboardTaken>();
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
    let mut said = Vec::new();
    let mut backs = Vec::new();
    // The id of each widget something happened to.
    let mut ids: Vec<(Entity, WidgetId)> = Vec::new();
    // The name of the focused button of each widget the focus left or entered.
    let mut names: Vec<(Entity, String)> = Vec::new();
    // Whether a text input is typed into at any time this tick: the key that
    // leaves it is still the field's.
    let typing;
    {
        let mut scene = runtime.lock();
        scene.sync(context.world);
        // The components hold these by now.
        scene.changed.clear();
        raised.extend(settle(&mut scene, ui_mode));
        let was_typing = scene.field.is_some();
        let now = Instant::now();
        follow_field(&mut scene, now);
        let mut asked = Vec::new();
        for input in std::mem::take(&mut session.taken) {
            match &input {
                Input::Pointer(pointer) => {
                    said.extend(mouse(&mut session.fingers, &scene, *pointer));
                    raised.extend(handle(&mut scene, *pointer));
                }
                Input::Finger { finger, phase, at } => said.extend(match phase {
                    Phase::Down => session.fingers.press(&scene, *finger, *at),
                    Phase::Moved => session.fingers.moved(&scene, *finger, *at),
                    Phase::Up => session.fingers.release(*finger),
                }),
                Input::Key { code, down } => {
                    match session.field_key(&mut scene, *code, *down, now) {
                        Some(happened) => raised.extend(happened),
                        None if *down
                            && ui_mode
                            && scrolling::page(&mut scene, *code, &mut raised) => {}
                        None => asked.extend(session.devices.key(*code, *down, now)),
                    }
                }
                Input::Text(text) if !session.held.hides_text() => {
                    raised.extend(type_text(&mut scene, text));
                }
                Input::Text(_) => {}
                Input::Control { control, value } => {
                    match control.as_str() {
                        "Gamepad.RightStickX" => session.stick.x = *value as f32,
                        "Gamepad.RightStickY" => session.stick.y = *value as f32,
                        _ => {}
                    }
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
        raised.extend(session.repeat_field(&mut scene, now));
        said.extend(session.fingers.settle(&scene));
        let since = session.scrolled.replace(now);
        if ui_mode && let Some(since) = since {
            scrolling::stick(&mut scene, session.stick, now - since, &mut raised);
        }
        // A slider the keys moved is done with when they let go.
        if scene.field.is_none() && marked(&scene, false).is_none() && !session.devices.is_moving()
        {
            commit(&mut scene, &mut raised);
        }
        let happened = raised.iter().map(|event| {
            let what = Happened::To {
                phase: event.phase,
                value: event.value.clone(),
            };
            let name = name_of(&scene, event.widget, &event.node);
            (event.widget, WidgetEvent { name, what })
        });
        let back = backs.iter().map(|(widget, back): &(Entity, WidgetAction)| {
            let (name, what) = (back.node.clone(), Happened::Back);
            (*widget, WidgetEvent { name, what })
        });
        scene.happened = happened.chain(back).collect();
        typing = was_typing || scene.field.is_some();
        for event in &raised {
            let shown = scene.instances.get(&event.widget);
            if matches!(event.phase, ButtonPhase::Focused | ButtonPhase::Unfocused)
                && !names.iter().any(|(e, _)| *e == event.widget)
            {
                let name = shown
                    .and_then(|i| i.focused.clone())
                    // Also a text input the keys pass over, focused by a click.
                    .and_then(|node| operated_at(&scene, &(event.widget, node)))
                    .map(|hit| hit.name)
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
    let scope = context.runtime.scope_mut();
    if typing {
        scope.insert_resource(GameplayKeyboardTaken);
    } else {
        scope.remove_resource::<GameplayKeyboardTaken>();
    }
    for (widget, name) in names {
        let differs = context
            .world
            .get::<WidgetComponent>(widget)
            .is_some_and(|c| c.focused_button != name);
        if differs && let Some(mut component) = context.world.get_mut::<WidgetComponent>(widget) {
            component.focused_button = name;
        }
    }
    for key in said {
        context
            .events
            .publish(pulsar_events::gamma::Channel::Global, key);
    }
    publish(context.world, &ids, raised);
    for (widget, back) in backs {
        queue_back(context.world, widget, back);
    }
}

/// What a button or control looks like now (tests).
pub fn look(scene: &WidgetScene, widget: Entity, node: &NodeKey) -> PreviewState {
    match scene.instances.get(&widget) {
        Some(i) if i.pressed.as_ref() == Some(node) => PreviewState::Pressed,
        Some(i) if i.hovered.as_ref() == Some(node) => PreviewState::Hovered,
        Some(i) if i.focused.as_ref() == Some(node) => PreviewState::Focused,
        _ => PreviewState::Normal,
    }
}
