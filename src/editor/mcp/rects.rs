//! Where the nodes of a widget are, for `widget_inspect` with `layout`: at
//! rest, at the design size, placed by the layout a game uses.

use std::collections::HashMap;

use serde_json::{json, Value as Json};

use super::nodes::MAX_NODES;
use crate::display::{rotation_pivot, screen_rect};
use crate::layout::{self, TextMetrics};
use crate::model::validate::WidgetSource;
use crate::model::{Affine, Node, NodeId, Rect, Vec2, WidgetAsset};
use crate::resolve::{self, ResolvedNode};

/// A node that the layout gave a place.
struct Placed {
    /// Before render transforms; a scale box's scaling is layout.
    rect: Rect,
    /// After them; the box around it when it is turned.
    shown: Rect,
    /// Degrees it is drawn turned, with what is above it.
    angle: f32,
    drawn: bool,
}

/// `rect` turned by `turns`, the outermost first: the box around the result.
fn turned(rect: Rect, turns: &[(f32, Vec2)]) -> Rect {
    if turns.is_empty() {
        return rect;
    }
    let corners = [
        Vec2::new(rect.x, rect.y),
        Vec2::new(rect.right(), rect.y),
        Vec2::new(rect.right(), rect.bottom()),
        Vec2::new(rect.x, rect.bottom()),
    ]
    .map(|corner| {
        turns.iter().rev().fold(corner, |p, &(degrees, pivot)| {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let (x, y) = (p.x - pivot.x, p.y - pivot.y);
            Vec2::new(pivot.x + cos * x - sin * y, pivot.y + sin * x + cos * y)
        })
    });
    let (mut low, mut high) = (corners[0], corners[0]);
    for corner in corners {
        low = Vec2::new(low.x.min(corner.x), low.y.min(corner.y));
        high = Vec2::new(high.x.max(corner.x), high.y.max(corner.y));
    }
    Rect::from_corners(low, high)
}

/// Where the edited widget's nodes are, or why one has no place.
type Found = HashMap<NodeId, Result<Placed, &'static str>>;

/// Note where `node` and what is under it are. `gone`: why what is above it
/// has no place. `fit`: the scale boxes above it.
fn place(
    node: &ResolvedNode,
    gone: Option<&'static str>,
    fit: Affine,
    drawn: bool,
    turns: &mut Vec<(f32, Vec2)>,
    found: &mut Found,
) {
    // Hidden with the designer's eye: the layout leaves it out, as a game's does.
    let gone = gone
        .or_else(|| node.design_hidden.then_some("hidden_in_designer"))
        .or_else(|| layout::is_collapsed(node).then_some("collapsed"));
    let fit = fit.after(&node.fitted);
    let drawn = drawn && layout::is_drawn(node);
    let angle = node.angle();
    if angle != 0.0 {
        turns.push((angle, rotation_pivot(node)));
    }
    // A node of the edited widget owns itself.
    if node.own && node.key.last() == Some(&node.owner) {
        let placed = match gone {
            Some(why) => Err(why),
            None => Ok(Placed {
                rect: fit.apply_rect(node.rect),
                shown: turned(screen_rect(node), turns),
                angle: turns.iter().map(|(degrees, _)| degrees).sum(),
                drawn,
            }),
        };
        found.insert(node.owner, placed);
    }
    for child in &node.children {
        place(child, gone, fit, drawn, turns, found);
    }
    if angle != 0.0 {
        turns.pop();
    }
}

/// `[x, y, width, height]`, to a hundredth.
fn numbers(r: Rect) -> Json {
    json!([r.x, r.y, r.w, r.h].map(|v| (f64::from(v) * 100.0).round() / 100.0))
}

fn told(node: &Node, placed: Option<&Result<Placed, &'static str>>) -> Json {
    let mut told = json!({ "id": node.id, "name": node.name, "kind": node.kind.key() });
    match placed {
        Some(Ok(placed)) => {
            told["rect"] = numbers(placed.rect);
            told["shown"] = numbers(placed.shown);
            if placed.angle != 0.0 {
                told["angle"] = json!(placed.angle);
            }
            if !placed.drawn {
                told["hidden"] = json!(true);
            }
        }
        Some(Err(why)) => told["not_laid_out"] = json!(why),
        // Content for a slot that the placed widget does not have, say.
        None => told["not_laid_out"] = json!("not_shown"),
    }
    told
}

/// The rectangles of `node` and everything under it, or of all nodes, in tree
/// order, leaving out the first `from`.
pub(super) fn describe(
    widget: &WidgetAsset,
    library: &dyn WidgetSource,
    node: Option<NodeId>,
    from: usize,
    metrics: &dyn TextMetrics,
) -> Result<Json, String> {
    let top = match node {
        Some(id) => widget
            .node(id)
            .ok_or_else(|| format!("the widget has no node {}", id.0))?,
        None => &widget.root,
    };
    let mut tree = resolve::resolve(widget, library);
    layout::layout(&mut tree, widget.design_size, metrics);
    let mut found = HashMap::new();
    place(
        &tree,
        None,
        Affine::IDENTITY,
        true,
        &mut Vec::new(),
        &mut found,
    );

    let mut nodes = Vec::new();
    top.walk(&mut |node| nodes.push(node));
    let total = nodes.len();
    let listed: Vec<Json> = nodes
        .into_iter()
        .skip(from)
        .take(MAX_NODES)
        .map(|node| told(node, found.get(&node.id)))
        .collect();
    let left = total.saturating_sub(from.saturating_add(listed.len()));
    let mut answer = json!({
        "design_size": [widget.design_size.x, widget.design_size.y],
        "nodes": total,
        "layout": listed,
    });
    if left > 0 {
        answer["layout_left_out"] = json!(left);
        answer["more"] = json!(format!(
            "call again with `from` {} for the next ones",
            from + MAX_NODES
        ));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::FixedMetrics;
    use crate::model::validate::NoWidgets;
    use crate::model::{Kind, SlotKind};

    /// A spacer on the root canvas.
    fn add(widget: &mut WidgetAsset, offsets: [f32; 4]) -> NodeId {
        let node = widget.new_node(Kind::Spacer);
        let id = node.id;
        let root = widget.root.id;
        widget.add(root, None, node).unwrap();
        let node = widget.node_mut(id).unwrap();
        node.set_slot(SlotKind::Canvas, "offsets", json!(offsets));
        node.set_prop("size", json!([offsets[2], offsets[3]]));
        id
    }

    fn set(widget: &mut WidgetAsset, id: NodeId, prop: &str, value: Json) {
        widget.node_mut(id).unwrap().set_prop(prop, value);
    }

    fn one(widget: &WidgetAsset, id: NodeId) -> Json {
        let answer = describe(widget, &NoWidgets, Some(id), 0, &FixedMetrics).unwrap();
        answer["layout"][0].clone()
    }

    #[test]
    fn a_render_transform_moves_what_is_shown_and_not_the_layout() {
        let mut widget = WidgetAsset::new();
        let id = add(&mut widget, [10.0, 20.0, 100.0, 50.0]);
        set(&mut widget, id, "translate", json!([5.0, 0.0]));
        let told = one(&widget, id);
        assert_eq!(told["rect"], json!([10.0, 20.0, 100.0, 50.0]));
        assert_eq!(told["shown"], json!([15.0, 20.0, 100.0, 50.0]));

        set(&mut widget, id, "translate", json!([0.0, 0.0]));
        set(&mut widget, id, "angle", json!(90.0));
        let told = one(&widget, id);
        assert_eq!(told["shown"], json!([35.0, -5.0, 50.0, 100.0]));
        assert_eq!(told["angle"], json!(90.0));
    }

    #[test]
    fn a_collapsed_node_has_no_rectangle_and_a_hidden_one_keeps_its_place() {
        let mut widget = WidgetAsset::new();
        let id = add(&mut widget, [0.0, 0.0, 10.0, 10.0]);
        set(&mut widget, id, "visibility", json!("collapsed"));
        let told = one(&widget, id);
        assert_eq!(told["not_laid_out"], "collapsed");
        assert!(told.get("rect").is_none());
        set(&mut widget, id, "visibility", json!("hidden"));
        let told = one(&widget, id);
        assert_eq!(
            (&told["hidden"], told.get("rect").is_some()),
            (&json!(true), true)
        );
    }

    #[test]
    fn a_scale_box_scales_the_rectangle_of_what_is_in_it() {
        let mut widget = WidgetAsset::new();
        let scale = widget.new_node(Kind::ScaleBox);
        let (scale_id, root) = (scale.id, widget.root.id);
        widget.add(root, None, scale).unwrap();
        widget.node_mut(scale_id).unwrap().set_slot(
            SlotKind::Canvas,
            "offsets",
            json!([0.0, 0.0, 200.0, 100.0]),
        );
        let inner = widget.new_node(Kind::Spacer);
        let id = inner.id;
        widget.add(scale_id, None, inner).unwrap();
        set(&mut widget, id, "size", json!([50.0, 50.0]));
        let told = one(&widget, id);
        assert_eq!(told["rect"], json!([50.0, 0.0, 100.0, 100.0]));
        assert_eq!(told["shown"], told["rect"]);
    }

    #[test]
    fn a_long_list_says_how_to_go_on() {
        let mut widget = WidgetAsset::new();
        for _ in 0..MAX_NODES {
            add(&mut widget, [0.0, 0.0, 1.0, 1.0]);
        }
        let answer = describe(&widget, &NoWidgets, None, 0, &FixedMetrics).unwrap();
        assert_eq!(answer["layout"].as_array().unwrap().len(), MAX_NODES);
        assert_eq!(answer["layout_left_out"], 1);
        let rest = describe(&widget, &NoWidgets, None, MAX_NODES, &FixedMetrics).unwrap();
        assert_eq!(rest["layout"].as_array().unwrap().len(), 1);
        assert!(rest.get("layout_left_out").is_none());
    }
}
