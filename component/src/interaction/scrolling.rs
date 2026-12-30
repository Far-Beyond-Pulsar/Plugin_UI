//! Scrolling a scroll box: with the wheel over it, by its scrollbar, with Page
//! Up and Page Down or the right stick, and to what has the focus.

use std::time::Duration;

use pulsar_scenedb::Entity;
use serde_json::json;
use widget_asset::controls::{self, ScrollbarParts};
use widget_asset::layout::panels;
use widget_asset::model::Vec2;
use widget_asset::model::schema::Kind;
use widget_asset::resolve::ResolvedNode;

use super::{Pointer, Raised, change, focused, leave_field, point_on, solid, stacking, value};
use crate::runtime::{NodeKey, Thumb, WidgetScene};

/// How far a notch of the wheel scrolls, in widget units.
const WHEEL: f32 = 60.0;
/// How far the right stick scrolls in a second when it is pushed all the way.
const STICK: f32 = 1200.0;
/// How far the stick rests off its middle at most.
const DEAD_ZONE: f32 = 0.2;
/// How much of the box Page Up and Page Down scroll.
const PAGE: f32 = 0.9;

type At = (Entity, NodeKey);

fn node<'a>(scene: &'a WidgetScene, at: &At) -> Option<&'a ResolvedNode> {
    controls::find(scene.shown_tree(at.0)?, &at.1)
}

/// How far the scroll box `at` is scrolled, with what the player did this
/// frame.
fn offset(scene: &WidgetScene, at: &At, node: &ResolvedNode) -> f32 {
    let to = value(scene, at).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    to.clamp(0.0, panels::scroll_range(node))
}

/// Scroll `at` by `by` widget units; `false` when it is at that end already.
fn scroll_by(scene: &mut WidgetScene, at: &At, by: f32, raised: &mut Vec<Raised>) -> bool {
    let Some(node) = node(scene, at) else {
        return false;
    };
    let now = offset(scene, at, node);
    let to = (now + by).clamp(0.0, panels::scroll_range(node));
    if to == now {
        return false;
    }
    change(scene, at, &json!(to), raised);
    true
}

fn is_horizontal(node: &ResolvedNode) -> bool {
    node.view().choice("orientation") == "horizontal"
}

/// The scroll boxes around the node `at`, itself included, the innermost
/// first.
fn around(scene: &WidgetScene, at: &At) -> Vec<At> {
    let Some(tree) = scene.shown_tree(at.0) else {
        return Vec::new();
    };
    controls::path(tree, &at.1)
        .into_iter()
        .rev()
        .filter(|node| node.kind == Kind::ScrollBox && node.view().bool("enabled"))
        .map(|node| (at.0, node.key.clone()))
        .collect()
}

/// The scrollbar under `pointer` (output pixels): its box, and where along the
/// box it is held.
pub(super) fn thumb_under(scene: &WidgetScene, pointer: Vec2) -> Option<(At, f32)> {
    let boxes = around(scene, &solid(scene, pointer)?);
    boxes.into_iter().find_map(|at| {
        let local = point_on(scene, at.0, pointer)?;
        let (node, p) = controls::locate(scene.shown_tree(at.0)?, &at.1, local)?;
        let bar = ScrollbarParts::of(node).filter(|bar| bar.holds(p))?;
        Some((at, if bar.horizontal { p.x } else { p.y }))
    })
}

/// Take a pointer event; `true` when it was for a scrollbar or a scroll box.
pub(super) fn handle(scene: &mut WidgetScene, event: Pointer, raised: &mut Vec<Raised>) -> bool {
    match event {
        Pointer::Down(pointer) => {
            let Some((at, grabbed)) = thumb_under(scene, pointer) else {
                return false;
            };
            leave_field(scene, None, raised);
            let offset = node(scene, &at).map_or(0.0, |node| offset(scene, &at, node));
            scene.thumb = Some(Thumb {
                widget: at.0,
                node: at.1,
                grabbed,
                offset,
            });
            true
        }
        Pointer::Moved(pointer) => {
            let Some(thumb) = &scene.thumb else {
                return false;
            };
            let at = (thumb.widget, thumb.node.clone());
            let to = point_on(scene, at.0, pointer).and_then(|local| {
                let (node, p) = controls::locate(scene.shown_tree(at.0)?, &at.1, local)?;
                let bar = ScrollbarParts::of(node)?;
                let along = if bar.horizontal { p.x } else { p.y };
                let to = thumb.offset + (along - thumb.grabbed) * bar.ratio;
                Some(to - offset(scene, &at, node))
            });
            if let Some(by) = to {
                scroll_by(scene, &at, by, raised);
            }
            true
        }
        Pointer::Up(_) => scene.thumb.take().is_some(),
        // While the game holds the cursor the wheel is the game's.
        Pointer::Wheel(_) if scene.pointer_held => true,
        Pointer::Wheel(by) => {
            let under = scene.pointer.and_then(|pointer| solid(scene, pointer));
            // An inner box at its end hands on to the one around it.
            for at in under.map(|at| around(scene, &at)).unwrap_or_default() {
                let along = match node(scene, &at) {
                    Some(node) if is_horizontal(node) && by.x != 0.0 => by.x,
                    _ => -by.y,
                };
                if along != 0.0 && scroll_by(scene, &at, along * WHEEL, raised) {
                    break;
                }
            }
            true
        }
        Pointer::Away => false,
    }
}

/// The scroll boxes the keys and the stick scroll: those around what has the
/// focus, else those of the topmost screen widget that has any.
fn aimed(scene: &WidgetScene) -> Vec<At> {
    let can = |at: &At| node(scene, at).is_some_and(|node| panels::scroll_range(node) > 0.0);
    if let Some(at) = focused(scene) {
        let boxes: Vec<At> = around(scene, &at).into_iter().filter(can).collect();
        if !boxes.is_empty() {
            return boxes;
        }
    }
    let mut widgets: Vec<Entity> = scene
        .instances
        .iter()
        .filter(|(_, i)| !i.placing.world_space)
        .map(|(entity, _)| *entity)
        .collect();
    widgets.sort_by_key(|widget| std::cmp::Reverse(stacking(scene, *widget)));
    for widget in widgets {
        let mut boxes = Vec::new();
        if let Some(tree) = scene.shown_tree(widget) {
            shown_boxes(tree, &mut |node| boxes.push((widget, node.key.clone())));
        }
        boxes.retain(can);
        if !boxes.is_empty() {
            return boxes;
        }
    }
    Vec::new()
}

fn shown_boxes(node: &ResolvedNode, each: &mut dyn FnMut(&ResolvedNode)) {
    if !widget_asset::layout::is_drawn(node) || !node.view().bool("enabled") {
        return;
    }
    if node.kind == Kind::ScrollBox {
        each(node);
    }
    for child in &node.children {
        shown_boxes(child, each);
    }
}

/// Page Up and Page Down; `false` for another key, or with nothing to scroll.
pub(super) fn page(scene: &mut WidgetScene, code: i64, raised: &mut Vec<Raised>) -> bool {
    let by = match pulsar_events::keycodes::info_for_code(code).map(|k| k.name) {
        Some("PageUp") => -PAGE,
        Some("PageDown") => PAGE,
        _ => return false,
    };
    let Some(at) = aimed(scene).into_iter().next() else {
        return false;
    };
    let view = node(scene, &at).map_or(0.0, panels::scroll_view);
    scroll_by(scene, &at, by * view, raised);
    true
}

/// The right stick was at `stick` (up and right positive) for `time`.
pub(super) fn stick(
    scene: &mut WidgetScene,
    stick: Vec2,
    time: Duration,
    raised: &mut Vec<Raised>,
) {
    let push = |v: f32| if v.abs() > DEAD_ZONE { v } else { 0.0 };
    let (x, y) = (push(stick.x), push(stick.y));
    if x == 0.0 && y == 0.0 {
        return;
    }
    // A long frame does not throw the content away.
    let distance = STICK * time.as_secs_f32().min(0.1);
    for horizontal in [false, true] {
        let along = if horizontal { x } else { -y };
        let at = aimed(scene)
            .into_iter()
            .find(|at| node(scene, at).is_some_and(|node| is_horizontal(node) == horizontal));
        if let Some(at) = at.filter(|_| along != 0.0) {
            scroll_by(scene, &at, along * distance, raised);
        }
    }
}

/// Scroll what has the focus into view.
pub(super) fn reveal_focus(scene: &mut WidgetScene, raised: &mut Vec<Raised>) {
    let Some(at) = focused(scene) else {
        return;
    };
    let moves = scene
        .shown_tree(at.0)
        .map(|tree| controls::reveal(tree, &at.1))
        .unwrap_or_default();
    for (key, to) in moves {
        change(scene, &(at.0, key), &json!(to), raised);
    }
}
