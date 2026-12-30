//! The widgets that hold a value the player changes: which they are, the
//! property that is their value, and where their parts are drawn. Drawing
//! ([`crate::display`]) and a running game's input read the same geometry, so
//! a slider's handle is dragged where it is seen.

use serde_json::Value as Json;

use crate::display::{rotation_pivot, screen_rect};
use crate::layout::TextRequest;
use crate::model::geom::{num, Rect, Vec2};
use crate::model::schema::{Kind, ValueClass};
use crate::model::validate::WidgetSource;
use crate::model::{NodeId, ParamId, WidgetAsset};
use crate::resolve::ResolvedNode;

/// A kind of widget whose value the player changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlKind {
    Slider,
    CheckBox,
    TextInput,
}

impl ControlKind {
    pub fn of(kind: Kind) -> Option<Self> {
        match kind {
            Kind::Slider => Some(Self::Slider),
            Kind::CheckBox => Some(Self::CheckBox),
            Kind::TextInput => Some(Self::TextInput),
            _ => None,
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Self::Slider => Kind::Slider,
            Self::CheckBox => Kind::CheckBox,
            Self::TextInput => Kind::TextInput,
        }
    }

    /// The property that holds the value.
    pub fn prop(self) -> &'static str {
        match self {
            Self::Slider => "value",
            Self::CheckBox => "checked",
            Self::TextInput => "text",
        }
    }

    pub fn class(self) -> ValueClass {
        match self {
            Self::Slider => ValueClass::Float,
            Self::CheckBox => ValueClass::Bool,
            Self::TextInput => ValueClass::Text,
        }
    }
}

/// Whether the player operates `kind`: it can be pressed and have the focus.
pub fn is_operated(kind: Kind) -> bool {
    kind == Kind::Button || ControlKind::of(kind).is_some()
}

/// A control of a widget, instanced widgets' included.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlDecl {
    /// The chain of node ids from the widget down to the control.
    pub key: Vec<NodeId>,
    pub name: String,
    pub kind: ControlKind,
    /// The value the file gives it.
    pub value: Json,
    /// The widget's parameter that is its value, when it is linked to one.
    pub parameter: Option<ParamId>,
}

/// The parameter that drives `prop` of `node`.
pub fn driver_of(node: &ResolvedNode, prop: &str) -> Option<ParamId> {
    node.drivers
        .iter()
        .find(|(driven, _)| driven == prop)
        .map(|(_, param)| *param)
}

/// Every control of `widget`, in tree order; `library` holds the widgets it
/// instances.
pub fn controls(widget: &WidgetAsset, library: &dyn WidgetSource) -> Vec<ControlDecl> {
    let mut found = Vec::new();
    crate::resolve::resolve(widget, library).walk(&mut |node| {
        if let Some(kind) = ControlKind::of(node.kind) {
            found.push(ControlDecl {
                key: node.key.clone(),
                name: node.name.clone(),
                kind,
                value: node.view().json(kind.prop()).into_owned(),
                parameter: driver_of(node, kind.prop()),
            });
        }
    });
    found
}

/// Where a slider is drawn, in widget space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliderParts {
    /// What the middle of the handle runs along.
    pub track: Rect,
    /// The width of the round handle.
    pub handle: f32,
    /// Runs from the bottom up.
    pub vertical: bool,
}

impl SliderParts {
    pub fn of(node: &ResolvedNode) -> Self {
        let v = node.view();
        let rect = screen_rect(node);
        let k = node.world.uniform();
        let thickness = v.f32("thickness") * k;
        let handle = v.f32("handle_size") * k;
        let vertical = v.choice("orientation") == "vertical";
        let center = rect.center();
        let track = if vertical {
            Rect::new(
                center.x - thickness * 0.5,
                rect.y + handle * 0.5,
                thickness,
                (rect.h - handle).max(0.0),
            )
        } else {
            Rect::new(
                rect.x + handle * 0.5,
                center.y - thickness * 0.5,
                (rect.w - handle).max(0.0),
                thickness,
            )
        };
        Self {
            track,
            handle,
            vertical,
        }
    }

    /// How far along the track `p` is, 0 to 1.
    fn along(&self, p: Vec2) -> f32 {
        let (at, length) = if self.vertical {
            (self.track.bottom() - p.y, self.track.h)
        } else {
            (p.x - self.track.x, self.track.w)
        };
        if length > 0.0 {
            (at / length).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// `value` as slider `node` can hold it: in its range, on one of its steps.
pub fn slider_value(node: &ResolvedNode, value: f32) -> Json {
    let v = node.view();
    let (min, max, step) = (v.f32("min"), v.f32("max"), v.f32("step"));
    if max <= min || !value.is_finite() {
        return num(min);
    }
    let stepped = if step > 0.0 {
        // The last step can fall short of the maximum, which stays in reach.
        let on_step = min + ((value - min) / step).round() * step;
        if (max - value).abs() < (on_step - value).abs() {
            max
        } else {
            on_step
        }
    } else {
        value
    };
    num(stepped.clamp(min, max))
}

/// The value of slider `node` with the middle of its handle at `p`.
pub fn slider_value_at(node: &ResolvedNode, p: Vec2) -> Json {
    let v = node.view();
    let (min, max) = (v.f32("min"), v.f32("max"));
    slider_value(node, min + SliderParts::of(node).along(p) * (max - min))
}

/// How far a key or a controller moves slider `node` at a time.
pub fn slider_step(node: &ResolvedNode) -> f32 {
    let v = node.view();
    let step = v.f32("step");
    if step > 0.0 {
        step
    } else {
        (v.f32("max") - v.f32("min")).max(0.0) / 20.0
    }
}

/// The text of a text input as it is drawn: the box it is in and how it is
/// shaped, in widget space. `text` is what the field holds.
pub fn field_text(node: &ResolvedNode, text: String) -> (Rect, TextRequest) {
    let v = node.view();
    let rect = screen_rect(node);
    let k = node.world.uniform();
    let p = v.insets("padding");
    let inner = Rect::new(
        rect.x + p.left * k,
        rect.y + p.top * k,
        (rect.w - p.horizontal() * k).max(0.0),
        (rect.h - p.vertical() * k).max(0.0),
    );
    let request = TextRequest {
        text,
        size: v.f32("font_size") * k,
        weight: "regular".into(),
        italic: false,
        wrap_width: v.bool("multiline").then_some(inner.w),
        line_height: 1.25,
        font: "sans".into(),
        spacing: 0.0,
    };
    (inner, request)
}

/// What a password field shows for `text`: one dot a character.
pub fn masked(text: &str) -> String {
    MASK.to_string().repeat(text.chars().count())
}

/// The dot of a password field.
pub const MASK: char = '\u{2022}';

/// What is drawn in the text input being typed into, relative to the corner
/// of its text, in widget space.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldEdit {
    /// How far the text is moved left and up, so that the caret is in the box.
    pub scroll: Vec2,
    pub selection: Vec<Rect>,
    /// Where typing goes; `None` while it blinks off.
    pub caret: Option<Rect>,
}

/// The node at `key` under `root`, and `p` (widget space) as that node sees
/// it: turned back by each rotation on the way down.
pub fn locate<'a>(
    root: &'a ResolvedNode,
    key: &[NodeId],
    mut p: Vec2,
) -> Option<(&'a ResolvedNode, Vec2)> {
    let mut node = root;
    loop {
        p = unrotated(node, p);
        if node.key == key {
            return Some((node, p));
        }
        node = node.children.iter().find(|c| holds(c, key))?;
    }
}

/// `p` turned back by the rotation `node` is drawn with.
pub fn unrotated(node: &ResolvedNode, p: Vec2) -> Vec2 {
    let angle = node.view().f32("angle");
    if angle == 0.0 {
        return p;
    }
    let pivot = rotation_pivot(node);
    let (sin, cos) = (-angle).to_radians().sin_cos();
    let d = p - pivot;
    pivot + Vec2::new(d.x * cos - d.y * sin, d.x * sin + d.y * cos)
}

/// Whether `key` is `node` or under it. Not a prefix test: what fills a named
/// slot keeps the key it has where it was written.
fn holds(node: &ResolvedNode, key: &[NodeId]) -> bool {
    node.key == key || node.children.iter().any(|c| holds(c, key))
}

/// The node at `key` under `root`.
pub fn find<'a>(root: &'a ResolvedNode, key: &[NodeId]) -> Option<&'a ResolvedNode> {
    if root.key == key {
        return Some(root);
    }
    root.children.iter().find_map(|c| find(c, key))
}

/// [`find`], to change it.
pub fn find_mut<'a>(root: &'a mut ResolvedNode, key: &[NodeId]) -> Option<&'a mut ResolvedNode> {
    if root.key == key {
        return Some(root);
    }
    root.children.iter_mut().find_map(|c| find_mut(c, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{layout, FixedMetrics};
    use crate::model::validate::NoWidgets;
    use serde_json::json;

    /// A slider 0 to 10 across x 100 to 300 (the handle is 20 wide).
    fn slider(props: &[(&str, Json)]) -> ResolvedNode {
        let mut w = WidgetAsset::new();
        let mut node = w.new_node(Kind::Slider);
        node.set_prop("max", json!(10.0));
        node.set_prop("handle_size", json!(20.0));
        for (key, value) in props {
            node.set_prop(key, value.clone());
        }
        let id = node.id;
        let root = w.root.id;
        w.add(root, None, node).expect("added");
        w.node_mut(id).expect("node").set_slot(
            crate::model::schema::SlotKind::Canvas,
            "offsets",
            json!([100.0, 50.0, 200.0, 20.0]),
        );
        let mut tree = crate::resolve::resolve(&w, &NoWidgets);
        layout(&mut tree, Vec2::new(800.0, 600.0), &FixedMetrics);
        tree
    }

    fn at(tree: &ResolvedNode, x: f32, y: f32) -> Json {
        let key = tree.children[0].key.clone();
        let (node, p) = locate(tree, &key, Vec2::new(x, y)).expect("the slider");
        slider_value_at(node, p)
    }

    #[test]
    fn a_slider_is_set_where_its_handle_is_put() {
        let tree = slider(&[]);
        assert_eq!(at(&tree, 110.0, 60.0), json!(0.0));
        assert_eq!(at(&tree, 200.0, 60.0), json!(5.0));
        assert_eq!(at(&tree, 290.0, 60.0), json!(10.0));
        assert_eq!(at(&tree, 900.0, -40.0), json!(10.0), "past the end");
    }

    #[test]
    fn a_turned_slider_is_set_along_the_way_it_is_drawn() {
        // A quarter turn about its middle: its start is at the top.
        let tree = slider(&[("angle", json!(90.0))]);
        assert_eq!(at(&tree, 200.0, 60.0), json!(5.0));
        assert_eq!(at(&tree, 200.0, 150.0), json!(10.0));
    }

    #[test]
    fn a_step_rounds_and_the_ends_stay_in_reach() {
        let tree = slider(&[("step", json!(4.0))]);
        let node = &tree.children[0];
        assert_eq!(slider_value(node, 5.0), json!(4.0));
        assert_eq!(slider_value(node, 8.5), json!(8.0));
        assert_eq!(slider_value(node, 9.5), json!(10.0));
        assert_eq!(slider_value(node, -3.0), json!(0.0));
        assert_eq!(slider_step(node), 4.0);
        assert_eq!(slider_step(&slider(&[]).children[0]), 0.5);
        let none = slider(&[("min", json!(10.0))]);
        assert_eq!(slider_value(&none.children[0], 3.0), json!(10.0));
    }
}
