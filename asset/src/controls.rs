//! The widgets that hold a value the player changes: which they are, the
//! property that is their value, and where their parts are drawn. Drawing
//! ([`crate::display`]) and a running game's input read the same geometry, so
//! a slider's handle is dragged where it is seen.

use serde_json::Value as Json;

use crate::display::{rotation_pivot, screen_rect};
use crate::layout::{panels, TextRequest};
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
    /// Its value is the number of the chosen option, from 0; -1 for none.
    ComboBox,
    /// Its value is how far it is scrolled. The player does not press it or
    /// give it the focus, so it is no [`is_operated`] one.
    ScrollBox,
}

impl ControlKind {
    pub fn of(kind: Kind) -> Option<Self> {
        match kind {
            Kind::Slider => Some(Self::Slider),
            Kind::CheckBox => Some(Self::CheckBox),
            Kind::TextInput => Some(Self::TextInput),
            Kind::ComboBox => Some(Self::ComboBox),
            Kind::ScrollBox => Some(Self::ScrollBox),
            _ => None,
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Self::Slider => Kind::Slider,
            Self::CheckBox => Kind::CheckBox,
            Self::TextInput => Kind::TextInput,
            Self::ComboBox => Kind::ComboBox,
            Self::ScrollBox => Kind::ScrollBox,
        }
    }

    /// The property that holds the value.
    pub fn prop(self) -> &'static str {
        match self {
            Self::Slider => "value",
            Self::CheckBox => "checked",
            Self::TextInput => "text",
            Self::ComboBox => "selected",
            Self::ScrollBox => "scroll_offset",
        }
    }

    pub fn class(self) -> ValueClass {
        match self {
            Self::Slider => ValueClass::Float,
            Self::CheckBox => ValueClass::Bool,
            Self::TextInput => ValueClass::Text,
            Self::ComboBox => ValueClass::Int,
            Self::ScrollBox => ValueClass::Float,
        }
    }
}

/// Whether the player operates `kind`: it can be pressed and have the focus.
pub fn is_operated(kind: Kind) -> bool {
    kind == Kind::Button || (kind != Kind::ScrollBox && ControlKind::of(kind).is_some())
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

/// The options of a combo box, as they are shown.
pub fn options(node: &ResolvedNode) -> Vec<String> {
    node.view()
        .text("options")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The list a combo box opened.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OpenList {
    /// The option the pointer or the keys are on.
    pub on: Option<usize>,
    /// The first option shown, when there are more than fit.
    pub first: usize,
}

/// The most options a list shows at once.
const LIST_ROWS: usize = 8;

/// Where the open list of a combo box is drawn, in widget space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListParts {
    pub rect: Rect,
    /// The height of one option.
    pub row: f32,
    /// Between the outline and the options.
    pub edge: f32,
    /// How many options there are, and how many fit.
    pub count: usize,
    pub rows: usize,
}

impl ListParts {
    /// Under the combo box `node`, or over it where `room` (the widget's own
    /// area) has more space there.
    pub fn of(node: &ResolvedNode, room: Rect) -> Self {
        let v = node.view();
        let k = node.world.uniform();
        let rect = screen_rect(node);
        let row = (v.f32("font_size") * 1.25 + 10.0) * k;
        let (edge, gap) = (4.0 * k, 4.0 * k);
        let count = options(node).len();
        let below = room.bottom() - rect.bottom() - gap;
        let above = rect.y - room.y - gap;
        let wanted = count.clamp(1, LIST_ROWS);
        let fit = |space: f32| ((space - edge * 2.0) / row).floor().max(0.0) as usize;
        let up = fit(below) < wanted && fit(above) > fit(below);
        // A widget too small for any list still shows one, past its edge.
        let rows = match fit(if up { above } else { below }) {
            0 => wanted,
            fits => wanted.min(fits),
        };
        let height = rows as f32 * row + edge * 2.0;
        let y = if up {
            rect.y - gap - height
        } else {
            rect.bottom() + gap
        };
        Self {
            rect: Rect::new(rect.x, y, rect.w, height),
            row,
            edge,
            count,
            rows,
        }
    }

    /// Where option `index` is drawn when `first` is the first one shown.
    pub fn option(&self, index: usize, first: usize) -> Rect {
        let at = index as f32 - first as f32;
        Rect::new(
            self.rect.x + self.edge,
            self.rect.y + self.edge + at * self.row,
            (self.rect.w - self.edge * 2.0).max(0.0),
            self.row,
        )
    }

    /// The option under `p`.
    pub fn at(&self, p: Vec2, first: usize) -> Option<usize> {
        if !self.rect.contains(p) {
            return None;
        }
        let row = ((p.y - self.rect.y - self.edge) / self.row).floor();
        let row = row.clamp(0.0, self.rows.saturating_sub(1) as f32) as usize;
        Some(first + row).filter(|index| *index < self.count)
    }

    /// The last option that can be the first one shown.
    pub fn last_first(&self) -> usize {
        self.count.saturating_sub(self.rows)
    }

    /// `first` moved as little as shows option `index`.
    pub fn showing(&self, index: usize, first: usize) -> usize {
        first
            .min(index)
            .max((index + 1).saturating_sub(self.rows))
            .min(self.last_first())
    }
}

/// Where the scrollbar of a scroll box is drawn, in widget space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarParts {
    pub thumb: Rect,
    pub horizontal: bool,
    /// How far the content goes (the property's units) for one unit the thumb
    /// is moved.
    pub ratio: f32,
}

impl ScrollbarParts {
    /// `None` when all of the content fits, or the scrollbar is off.
    pub fn of(node: &ResolvedNode) -> Option<Self> {
        let v = node.view();
        let range = panels::scroll_range(node);
        if !v.bool("scrollbar_visible") || range <= 0.5 {
            return None;
        }
        let rect = screen_rect(node);
        let k = node.world.uniform();
        let horizontal = v.choice("orientation") == "horizontal";
        let room = if horizontal { rect.w } else { rect.h };
        let length = room * (panels::scroll_view(node) / panels::scroll_extent(node)).max(0.05);
        let free = room - length;
        if free <= 0.0 {
            return None;
        }
        let start = free * panels::scroll_offset(node) / range;
        let thickness = 6.0 * k;
        let edge = thickness + 2.0 * k;
        let thumb = if horizontal {
            Rect::new(rect.x + start, rect.bottom() - edge, length, thickness)
        } else {
            Rect::new(rect.right() - edge, rect.y + start, thickness, length)
        };
        Some(Self {
            thumb,
            horizontal,
            ratio: range / free,
        })
    }

    /// Whether a press at `p` takes hold of the thumb, which is thin: a little
    /// beside it counts.
    pub fn holds(&self, p: Vec2) -> bool {
        let beside = self.thickness();
        let t = self.thumb;
        let wide = if self.horizontal {
            Rect::new(t.x, t.y - beside, t.w, t.h + beside * 2.0)
        } else {
            Rect::new(t.x - beside, t.y, t.w + beside * 2.0, t.h)
        };
        wide.contains(p)
    }

    fn thickness(&self) -> f32 {
        self.thumb.w.min(self.thumb.h)
    }
}

/// The nodes from `root` down to the one at `key`, both included.
pub fn path<'a>(root: &'a ResolvedNode, key: &[NodeId]) -> Vec<&'a ResolvedNode> {
    let mut found = Vec::new();
    let mut node = root;
    loop {
        found.push(node);
        if node.key == key {
            return found;
        }
        match node.children.iter().find(|c| holds(c, key)) {
            Some(child) => node = child,
            None => return Vec::new(),
        }
    }
}

/// How far each scroll box around the node at `key` has to be scrolled for it
/// to be seen, the innermost first; those that show it are left out.
pub fn reveal(root: &ResolvedNode, key: &[NodeId]) -> Vec<(Vec<NodeId>, f32)> {
    let path = path(root, key);
    let Some((node, around)) = path.split_last() else {
        return Vec::new();
    };
    let mut target = screen_rect(node);
    let mut moves = Vec::new();
    for scroll in around.iter().rev().filter(|n| n.kind == Kind::ScrollBox) {
        let k = scroll.world.uniform();
        if k <= 0.0 {
            continue;
        }
        let rect = screen_rect(scroll);
        let horizontal = scroll.view().choice("orientation") == "horizontal";
        let (from, to, start, end) = if horizontal {
            (target.x, target.right(), rect.x, rect.right())
        } else {
            (target.y, target.bottom(), rect.y, rect.bottom())
        };
        // Room for the focus ring. The start wins when it is longer than the box.
        let margin = 8.0 * k;
        let by = if from - margin < start || to - from > end - start {
            from - margin - start
        } else {
            (to + margin - end).max(0.0)
        };
        let now = panels::scroll_offset(scroll);
        let offset = (now + by / k).clamp(0.0, panels::scroll_range(scroll));
        if (offset - now).abs() > 0.01 {
            let moved = (offset - now) * k;
            target = target.translate(if horizontal {
                Vec2::new(-moved, 0.0)
            } else {
                Vec2::new(0.0, -moved)
            });
            moves.push((scroll.key.clone(), offset));
        }
    }
    moves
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

    /// A tree with one `kind` at `offsets` in a widget 800 by 600.
    fn one(kind: Kind, offsets: [f32; 4], props: &[(&str, Json)]) -> ResolvedNode {
        let mut w = WidgetAsset::new();
        let mut node = w.new_node(kind);
        for (key, value) in props {
            node.set_prop(key, value.clone());
        }
        let id = node.id;
        let root = w.root.id;
        w.add(root, None, node).expect("added");
        w.node_mut(id).expect("node").set_slot(
            crate::model::schema::SlotKind::Canvas,
            "offsets",
            json!(offsets),
        );
        if kind == Kind::ScrollBox {
            for _ in 0..10 {
                let mut row = w.new_node(Kind::Spacer);
                row.set_prop("size", json!([50.0, 50.0]));
                w.add(id, None, row).expect("added");
            }
        }
        let mut tree = crate::resolve::resolve(&w, &NoWidgets);
        layout(&mut tree, Vec2::new(800.0, 600.0), &FixedMetrics);
        tree
    }

    #[test]
    fn a_list_opens_where_there_is_room_and_scrolls_when_it_is_long() {
        let options = |count: usize| json!(vec!["Option"; count].join("\n"));
        let list = |y: f32, count: usize| {
            let tree = one(
                Kind::ComboBox,
                [100.0, y, 200.0, 40.0],
                &[("options", options(count)), ("font_size", json!(16.0))],
            );
            (
                ListParts::of(&tree.children[0], screen_rect(&tree)),
                screen_rect(&tree.children[0]),
            )
        };
        let (under, combo) = list(50.0, 3);
        assert_eq!((under.rows, under.row), (3, 30.0));
        assert!(under.rect.y > combo.bottom());
        let (over, combo) = list(550.0, 3);
        assert_eq!(over.rows, 3);
        assert!(over.rect.bottom() < combo.y);

        let (long, _) = list(50.0, 20);
        assert_eq!((long.rows, long.count, long.last_first()), (8, 20, 12));
        assert_eq!(long.showing(10, 0), 3);
        assert_eq!(long.showing(2, 5), 2);
        let middle = long.option(4, 3).center();
        assert_eq!(long.at(middle, 3), Some(4));
        assert_eq!(long.at(Vec2::new(0.0, 0.0), 3), None);
    }

    #[test]
    fn a_scroll_box_stops_at_its_ends_and_shows_what_is_asked_for() {
        let at = |offset: f32| {
            one(
                Kind::ScrollBox,
                [0.0, 0.0, 300.0, 200.0],
                &[("scroll_offset", json!(offset))],
            )
        };
        let tree = at(10_000.0);
        let scroll = &tree.children[0];
        assert_eq!(panels::scroll_extent(scroll), 500.0);
        assert_eq!(panels::scroll_offset(scroll), 300.0);
        assert_eq!(screen_rect(&scroll.children[9]).bottom(), 200.0);
        let bar = ScrollbarParts::of(scroll).expect("a scrollbar");
        assert!((bar.thumb.bottom() - 200.0).abs() < 0.01);
        // The thumb goes 120 for the 300 the content does.
        assert!((bar.ratio - 2.5).abs() < 0.01);

        let tree = at(0.0);
        let scroll = &tree.children[0];
        assert!(reveal(&tree, &scroll.children[1].key).is_empty());
        let moves = reveal(&tree, &scroll.children[5].key);
        assert_eq!(moves, [(scroll.key.clone(), 108.0)]);
        assert_eq!(reveal(&tree, &scroll.children[9].key)[0].1, 300.0);
    }
}
