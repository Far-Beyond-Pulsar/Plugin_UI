//! On-screen sticks and buttons. A widget node with a `touch_key` is a control
//! that drives that input key (`Touch.ButtonA`, `Touch.LeftStick`) while a
//! finger is on it: a button node is 1 while held, and any other node is a
//! stick, whose value is how far the finger is from its centre, 1 long at the
//! edge of its shorter side. Every finger holds its own control, so a stick
//! and buttons work at once. The mouse works one too, for trying a layout
//! without a touch screen.
//!
//! Only widgets on screen have them. The values go out as
//! [`VirtualKey`](pulsar_events::builtin::VirtualKey), which the input plugin
//! reads; this plugin knows no key names.

use std::collections::BTreeMap;

use pulsar_events::builtin::VirtualKey;
use pulsar_scenedb::Entity;
use widget_asset::display;
use widget_asset::model::Vec2;
use widget_asset::model::schema::Kind;

use crate::runtime::{NodeKey, WidgetScene};

/// The finger number of the mouse.
pub const MOUSE: i64 = -1;

/// A control under a point.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub widget: Entity,
    pub node: NodeKey,
    /// The input key it drives.
    pub key: String,
    pub button: bool,
}

/// The control under `pointer` (output pixels), in screen widgets from the top.
/// A widget's solid parts hide what is under them.
pub fn under(scene: &WidgetScene, pointer: Vec2) -> Option<Control> {
    let (output, _) = scene.pointer_view?;
    let view = scene.screen_views.get(&output)?;
    for batch in view.layer.batches.iter().rev() {
        let Some((widget, _)) = scene.instances.iter().find(|(_, i)| i.key == batch.key) else {
            continue;
        };
        let Some(item) = view.items.get(widget) else {
            continue;
        };
        let local = crate::interaction::unmapped(&item.mapping, pointer);
        let Some(hit) = display::hit_test(&item.tree, local, &|_| true) else {
            continue;
        };
        let mut found = None;
        item.tree.walk(&mut |node| {
            if !hit.key.starts_with(&node.key) {
                return;
            }
            let view = node.view();
            let key = view.text("touch_key");
            // A parent is walked before its children: the innermost wins.
            if !key.is_empty() && view.bool("enabled") {
                found = Some(Control {
                    widget: *widget,
                    node: node.key.clone(),
                    key,
                    button: node.kind == Kind::Button,
                });
            }
        });
        return found;
    }
    None
}

/// What `control` says with the finger at `pointer`.
fn value(scene: &WidgetScene, control: &Control, pointer: Vec2) -> Option<VirtualKey> {
    let key = control.key.clone();
    if control.button {
        return Some(VirtualKey {
            key,
            x: 1.0,
            y: 0.0,
        });
    }
    let local = crate::interaction::point_on(scene, control.widget, pointer)?;
    let mut rect = None;
    scene.shown_tree(control.widget)?.walk(&mut |node| {
        if node.key == control.node {
            rect = Some(display::screen_rect(node));
        }
    });
    let rect = rect?;
    let [x, y] = stick(
        [local.x, local.y],
        [rect.x + rect.w * 0.5, rect.y + rect.h * 0.5],
        rect.w.min(rect.h) * 0.5,
    );
    Some(VirtualKey {
        key,
        x: f64::from(x),
        y: f64::from(y),
    })
}

/// A stick's value with the finger at `at` (y down), centred on `centre`:
/// x right, y up, at most 1 long.
fn stick(at: [f32; 2], centre: [f32; 2], radius: f32) -> [f32; 2] {
    if radius <= 0.0 {
        return [0.0; 2];
    }
    let (x, y) = ((at[0] - centre[0]) / radius, (centre[1] - at[1]) / radius);
    let long = x.hypot(y).max(1.0);
    [x / long, y / long]
}

/// What each finger holds.
#[derive(Default)]
pub struct Fingers(BTreeMap<i64, Control>);

impl Fingers {
    /// A finger went down.
    pub fn press(&mut self, scene: &WidgetScene, finger: i64, at: Vec2) -> Option<VirtualKey> {
        let control = under(scene, at)?;
        let said = value(scene, &control, at)?;
        self.0.insert(finger, control);
        Some(said)
    }

    /// It moved: a stick follows it, also past its edge.
    pub fn moved(&mut self, scene: &WidgetScene, finger: i64, at: Vec2) -> Option<VirtualKey> {
        let control = self.0.get(&finger).filter(|control| !control.button)?;
        value(scene, control, at)
    }

    /// It lifted: the key is let go, unless another finger still holds it.
    pub fn release(&mut self, finger: i64) -> Option<VirtualKey> {
        let control = self.0.remove(&finger)?;
        self.let_go(control.key)
    }

    /// Let go of the controls that are no longer on screen.
    pub fn settle(&mut self, scene: &WidgetScene) -> Vec<VirtualKey> {
        #[expect(
            clippy::needless_collect,
            reason = "releasing a finger removes it from the map"
        )]
        let gone: Vec<i64> = self
            .0
            .iter()
            .filter(|(_, control)| scene.shown_tree(control.widget).is_none())
            .map(|(finger, _)| *finger)
            .collect();
        gone.into_iter()
            .filter_map(|finger| self.release(finger))
            .collect()
    }

    fn let_go(&self, key: String) -> Option<VirtualKey> {
        let held = self.0.values().any(|control| control.key == key);
        (!held).then_some(VirtualKey {
            key,
            x: 0.0,
            y: 0.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stick_reads_right_and_up_and_stops_at_its_edge() {
        assert_eq!(stick([50.0, 50.0], [50.0, 50.0], 40.0), [0.0, 0.0]);
        assert_eq!(stick([70.0, 50.0], [50.0, 50.0], 40.0), [0.5, 0.0]);
        assert_eq!(stick([50.0, -500.0], [50.0, 50.0], 40.0), [0.0, 1.0]);
    }
}
