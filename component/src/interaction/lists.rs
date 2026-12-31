//! The open list of a combo box: which option the pointer or the keys are on,
//! and choosing one. At most one list of the world is open.

use pulsar_scenedb::Entity;
use serde_json::json;
use widget_asset::controls::{self, ListParts, OpenList};
use widget_asset::display::screen_rect;
use widget_asset::layout::is_drawn;
use widget_asset::model::Vec2;

use super::{Pointer, Raised, change, point_on, value};
use crate::navigation::{Direction, Nav};
use crate::runtime::{NodeKey, Open, WidgetScene};

/// How many options a notch of the wheel goes.
const WHEEL: f32 = 3.0;

/// Where the open list is drawn, in its widget's space.
fn parts(scene: &WidgetScene) -> Option<ListParts> {
    let open = scene.open.as_ref()?;
    let tree = scene.shown_tree(open.widget)?;
    let node = controls::find(tree, &open.node)?;
    Some(ListParts::of(node, screen_rect(tree)))
}

/// Whether `pointer` (output pixels) is on the open list, and the option there.
/// Where another widget lies over the list, the pointer is on that one.
pub(super) fn under(scene: &WidgetScene, pointer: Vec2) -> Option<Option<usize>> {
    let list = parts(scene)?;
    let open = scene.open.as_ref()?;
    if super::covered(scene, open.widget, pointer) {
        return None;
    }
    let local = point_on(scene, open.widget, pointer)?;
    let (_, p) = controls::locate(scene.shown_tree(open.widget)?, &open.node, local)?;
    list.rect.contains(p).then(|| list.at(p, open.list.first))
}

/// Open the list of the combo box `at`, on the option it has. One without
/// options has none.
pub(super) fn open(scene: &mut WidgetScene, at: &(Entity, NodeKey)) {
    close(scene);
    scene.open = Some(Open {
        widget: at.0,
        node: at.1.clone(),
        list: OpenList::default(),
        pressed: false,
    });
    let Some(list) = parts(scene).filter(|list| list.count > 0) else {
        scene.open = None;
        return;
    };
    let selected = value(scene, at)
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .filter(|index| *index < list.count);
    if let Some(open) = &mut scene.open {
        open.list.on = selected;
        open.list.first = list.showing(selected.unwrap_or(0), 0);
    }
    scene.touch(at.0);
}

pub(super) fn close(scene: &mut WidgetScene) {
    if let Some(open) = scene.open.take() {
        scene.touch(open.widget);
    }
}

/// Close the list when its combo box went away or was disabled, and keep it
/// on the options there are.
pub(super) fn follow(scene: &mut WidgetScene) {
    let Some(open) = &scene.open else {
        return;
    };
    let usable = scene.shown_tree(open.widget).is_some_and(|tree| {
        let path = controls::path(tree, &open.node);
        !path.is_empty()
            && path
                .iter()
                .all(|node| is_drawn(node) && node.view().bool("enabled"))
    });
    let Some(list) = parts(scene).filter(|list| usable && list.count > 0) else {
        return close(scene);
    };
    if let Some(open) = &mut scene.open {
        open.list.on = open.list.on.filter(|on| *on < list.count);
        open.list.first = open.list.first.min(list.last_first());
    }
}

/// Put the list on option `on`, with `first` the first one shown.
fn mark(scene: &mut WidgetScene, on: Option<usize>, first: usize) {
    let to = OpenList { on, first };
    if let Some(open) = &mut scene.open
        && open.list != to
    {
        open.list = to;
        let widget = open.widget;
        scene.touch(widget);
    }
}

fn choose(scene: &mut WidgetScene, option: Option<usize>, raised: &mut Vec<Raised>) {
    let at = scene.open.as_ref().map(|o| (o.widget, o.node.clone()));
    close(scene);
    if let (Some(at), Some(option)) = (at, option) {
        change(scene, &at, &json!(option), raised);
    }
}

fn press(scene: &mut WidgetScene, down: bool) -> bool {
    scene
        .open
        .as_mut()
        .is_some_and(|open| std::mem::replace(&mut open.pressed, down))
}

/// Take a pointer event while a list is open; `false` when none is. A press
/// beside the list only closes it.
pub(super) fn handle(scene: &mut WidgetScene, event: Pointer, raised: &mut Vec<Raised>) -> bool {
    let Some(first) = scene.open.as_ref().map(|open| open.list.first) else {
        return false;
    };
    match event {
        Pointer::Moved(at) => {
            if let Some(Some(option)) = under(scene, at) {
                mark(scene, Some(option), first);
            }
        }
        Pointer::Down(at) => match under(scene, at) {
            Some(option) => {
                if option.is_some() {
                    mark(scene, option, first);
                }
                press(scene, true);
            }
            None => close(scene),
        },
        Pointer::Up(at) => {
            let held = press(scene, false);
            if let Some(Some(option)) = under(scene, at).filter(|_| held) {
                choose(scene, Some(option), raised);
            }
        }
        Pointer::Away => close(scene),
        Pointer::Wheel(by) => {
            let over = scene.pointer.filter(|at| under(scene, *at).is_some());
            if let (Some(at), Some(list)) = (over, parts(scene)) {
                let to = (first as f32 - by.y * WHEEL).round().max(0.0) as usize;
                let to = to.min(list.last_first());
                let on = scene.open.as_ref().and_then(|open| open.list.on);
                mark(scene, on, to);
                if let Some(Some(option)) = under(scene, at) {
                    mark(scene, Some(option), to);
                }
            }
        }
    }
    true
}

/// Take a key or a controller while a list is open; `false` when it is not
/// the list's.
pub(super) fn navigate(scene: &mut WidgetScene, nav: Nav, raised: &mut Vec<Raised>) -> bool {
    let Some((now, list)) = scene
        .open
        .as_ref()
        .map(|o| o.list.clone())
        .zip(parts(scene))
    else {
        return false;
    };
    match nav {
        Nav::Move(direction @ (Direction::Up | Direction::Down)) => {
            let last = list.count.saturating_sub(1);
            let to = match now.on {
                None => 0,
                Some(on) if direction == Direction::Up => on.saturating_sub(1),
                Some(on) => (on + 1).min(last),
            };
            mark(scene, Some(to), list.showing(to, now.first));
        }
        // On to the next control.
        Nav::Move(Direction::Next | Direction::Previous) => {
            close(scene);
            return false;
        }
        Nav::Move(_) => {}
        Nav::AcceptDown => {
            press(scene, true);
        }
        Nav::AcceptUp => {
            if press(scene, false) {
                choose(scene, now.on, raised);
            }
        }
        Nav::Back => close(scene),
    }
    true
}
