//! Expanding a widget into the tree that is laid out and drawn.
//!
//! The stored tree has instances of other widgets by id and properties
//! driven by parameters. Resolving applies the parameter values, replaces each
//! instance with the widget it refers to (recursively, with that widget's
//! own parameters set from the instance's values), and fills named slots with
//! the content the instance supplies.
//!
//! Every resolved node remembers the node of the *edited* widget it belongs to
//! (its [`ResolvedNode::owner`]), so clicking inside an instance selects the
//! instance, and clicking slot content selects that content.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value as Json;

use crate::model::animation::TrackTarget;
use crate::model::geom::{Affine, Rect, Vec2};
use crate::model::node::{Arg, Props};
use crate::model::schema::{Kind, PropDef, SlotKind};
use crate::model::validate::WidgetSource;
use crate::model::{NodeId, ParamId, WidgetAsset, WidgetId};
use crate::parts::{Moving, Part};

/// How deep instances can nest before resolving stops (a guard against a
/// pathological library; real cycles are caught separately).
pub const MAX_INSTANCE_DEPTH: usize = 16;
/// The most instances one widget expands. Widgets that each hold several of the
/// next multiply at every level, long before they are too deep.
pub const MAX_INSTANCES: usize = 4096;

/// Which widget of the tree a node is written in: the keys of the instance
/// that expands it, empty for the edited widget.
pub type Scope = Arc<[NodeId]>;

/// A parameter of an instanced widget, and a property it drives.
pub type InnerDriver = (String, Scope, ParamId);

/// What became of an instance when resolving.
#[derive(Clone, Debug, PartialEq)]
pub enum InstanceStatus {
    Ok,
    /// No widget has this id.
    Missing {
        hint: String,
    },
    /// More than one file claims the id.
    Ambiguous {
        hint: String,
    },
    /// The widget would contain itself.
    Cycle {
        hint: String,
    },
    TooDeep,
}

#[derive(Clone, Debug)]
pub struct ResolvedNode {
    /// The node of the edited widget this belongs to: itself for the widget's
    /// own nodes, the instance for anything inside one.
    pub owner: NodeId,
    /// Unique among resolved nodes: the chain of node ids from the edited
    /// widget down.
    pub key: Vec<NodeId>,
    pub name: String,
    pub kind: Kind,
    /// Properties with parameter values applied.
    pub props: Props,
    pub slot: Props,
    /// Which slot properties `slot` holds (the parent's).
    pub slot_kind: SlotKind,
    pub children: Vec<ResolvedNode>,
    /// Hidden in the designer only.
    pub design_hidden: bool,
    /// Part of the edited widget itself (not inside an instance).
    pub own: bool,
    /// Present on instance nodes.
    pub status: Option<InstanceStatus>,
    /// The widget an instance node expanded.
    pub instance_of: Option<WidgetId>,
    /// The widget this node is written in, which is not that of its parent
    /// for the root of an instance and for the content of a named slot.
    pub scope: Scope,
    /// A named slot nothing fills.
    pub is_empty_slot: bool,
    /// Size the node wants, set by layout.
    pub desired: Vec2,
    /// Where layout put it, in its parent's space.
    pub rect: Rect,
    /// What its parent transforms it by (a scale box's scaling), in parent
    /// space.
    pub fitted: Affine,
    /// Its own render transform (and a scale box's scaling), in parent space.
    pub local: Affine,
    /// Parent space to widget space, set after layout.
    pub world: Affine,
    /// Degrees it is turned by the path it follows, on top of its own rotation.
    pub turned: f32,
    /// How an animation moves the letters, words and lines of this text.
    pub moving: Vec<Moving>,
    /// The properties of this node that a parameter of the *edited* widget
    /// drives, directly or through an instance's pass-through binding: setting
    /// that parameter changes exactly these, so a retained tree is updated in
    /// place instead of being resolved again.
    pub drivers: Vec<(String, ParamId)>,
    /// The same for the parameters of instanced widgets that their own
    /// animations change, each with the instance it is a parameter of.
    pub inner_drivers: Vec<InnerDriver>,
}

impl ResolvedNode {
    pub fn view(&self) -> crate::model::node::View<'_> {
        crate::model::node::View {
            props: &self.props,
            table: crate::model::node::Table::Kind(self.kind.info()),
        }
    }

    pub fn slot_view(&self) -> crate::model::node::View<'_> {
        crate::model::node::View {
            props: &self.slot,
            table: crate::model::node::Table::Slot(self.slot_kind),
        }
    }

    /// Degrees clockwise it is drawn turned about its pivot.
    pub fn angle(&self) -> f32 {
        self.view().f32("angle") + self.turned
    }

    /// Move the letters, words or lines of this text as `moving` says. They hold
    /// the property, and the text as a whole does not. Whether that is news.
    pub fn move_parts(&mut self, moving: &Moving) -> bool {
        self.props.remove(moving.prop);
        match self.moving.iter_mut().find(|m| m.prop == moving.prop) {
            Some(held) if held == moving => false,
            Some(held) => {
                held.clone_from(moving);
                true
            }
            None => {
                self.moving.push(moving.clone());
                true
            }
        }
    }

    pub fn walk<'a>(&'a self, visit: &mut impl FnMut(&'a ResolvedNode)) {
        visit(self);
        for child in &self.children {
            child.walk(visit);
        }
    }
}

type Env = HashMap<ParamId, Json>;

/// Which parameter of the edited widget each parameter of the widget being
/// expanded follows (itself at the top level).
type Sources = HashMap<ParamId, ParamId>;

/// For the nodes of one widget: the properties edited-widget parameters drive.
type Drivers = HashMap<NodeId, Vec<(String, ParamId)>>;

fn drivers_of(widget: &WidgetAsset, sources: &Sources) -> Drivers {
    let mut out = Drivers::new();
    for param in &widget.parameters {
        let Some(source) = sources.get(&param.id) else {
            continue;
        };
        for target in &param.targets {
            out.entry(target.node)
                .or_default()
                .push((target.prop.clone(), *source));
        }
    }
    out
}

/// Set `prop` of a retained node to a new parameter value. `false` when the
/// value is not valid for the property (which then keeps what it shows) or is
/// what the property holds already.
pub fn drive(node: &mut ResolvedNode, prop: &str, value: &Json) -> bool {
    put(&mut node.props, node.kind.info().def(prop), value)
}

/// Set `prop` of the place `node` has in its parent, as [`drive`] does.
pub fn drive_slot(node: &mut ResolvedNode, prop: &str, value: &Json) -> bool {
    put(&mut node.slot, node.slot_kind.def(prop), value)
}

fn put(props: &mut Props, def: Option<&PropDef>, value: &Json) -> bool {
    let Some((key, valid)) = def.and_then(|def| Some((def.key, def.ty.coerce(value)?))) else {
        return false;
    };
    match props.0.get_mut(key) {
        Some(held) if *held == valid => return false,
        Some(held) => *held = valid,
        None => {
            props.0.insert(key.to_string(), valid);
        }
    }
    true
}

struct Ctx<'a> {
    lib: &'a dyn WidgetSource,
    /// Widgets being expanded, outermost first.
    stack: Vec<WidgetId>,
    /// The followed parameters of each instance being expanded, innermost last.
    sources: Vec<Sources>,
    /// How many more instances may be expanded ([`MAX_INSTANCES`]).
    left: usize,
    /// For each parameter of each instance being expanded, innermost last:
    /// the instanced widgets' animated parameters it follows, itself included.
    followed: Vec<Followed>,
}

type Followed = HashMap<ParamId, Vec<(Scope, ParamId)>>;

/// For the nodes of one widget: the properties that instanced widgets'
/// animated parameters drive.
type InnerDrivers = HashMap<NodeId, Vec<InnerDriver>>;

fn inner_drivers_of(widget: &WidgetAsset, followed: &Followed) -> InnerDrivers {
    let mut out = InnerDrivers::new();
    for param in &widget.parameters {
        let sources = followed.get(&param.id).into_iter().flatten();
        for (scope, source) in sources {
            for target in &param.targets {
                out.entry(target.node).or_default().push((
                    target.prop.clone(),
                    scope.clone(),
                    *source,
                ));
            }
        }
    }
    out
}

/// The values every parameter of `widget` has when nothing sets them.
pub fn default_env(widget: &WidgetAsset) -> Env {
    widget
        .parameters
        .iter()
        .map(|p| (p.id, p.default.clone()))
        .collect()
}

/// Resolve `widget` for display, with its parameters at their defaults.
pub fn resolve(widget: &WidgetAsset, lib: &dyn WidgetSource) -> ResolvedNode {
    resolve_with(widget, &default_env(widget), lib)
}

/// Resolve `widget` with the given parameter values.
pub fn resolve_with(widget: &WidgetAsset, env: &Env, lib: &dyn WidgetSource) -> ResolvedNode {
    let mut ctx = Ctx {
        lib,
        stack: vec![widget.id.clone()],
        sources: vec![widget.parameters.iter().map(|p| (p.id, p.id)).collect()],
        left: MAX_INSTANCES,
        followed: vec![Followed::new()],
    };
    let mut tree = widget.root.clone();
    apply_parameters(widget, env, &mut tree);
    let frame = Frame {
        owner: None,
        prefix: Vec::new(),
        fills: HashMap::new(),
        drivers: drivers_of(widget, &ctx.sources[0]),
        inner_drivers: InnerDrivers::new(),
        scope: Scope::from([]),
    };
    expand(&tree, widget, env, &mut ctx, SlotKind::None, &frame)
}

fn apply_parameters(widget: &WidgetAsset, env: &Env, tree: &mut crate::model::Node) {
    for param in &widget.parameters {
        let value = env.get(&param.id).unwrap_or(&param.default);
        for target in &param.targets {
            let Some(node) = tree.find_mut(target.node) else {
                continue;
            };
            let Some(def) = node.info().def(&target.prop) else {
                continue;
            };
            if let Some(valid) = def.ty.coerce(value) {
                node.props.0.insert(target.prop.clone(), valid);
            }
        }
    }
}

/// Where in the nesting a node is being expanded.
struct Frame {
    /// The edited widget's node everything here belongs to; `None` at the top
    /// level, where each node owns itself.
    owner: Option<NodeId>,
    /// Chain of node ids leading to this level.
    prefix: Vec<NodeId>,
    /// Slot content supplied by the instance one level up, by slot name.
    fills: HashMap<String, Vec<ResolvedNode>>,
    /// The driven properties of the widget these nodes are from.
    drivers: Drivers,
    inner_drivers: InnerDrivers,
    scope: Scope,
}

fn expand(
    node: &crate::model::Node,
    widget: &WidgetAsset,
    env: &Env,
    ctx: &mut Ctx,
    slot_kind: SlotKind,
    frame: &Frame,
) -> ResolvedNode {
    let owner = frame.owner.unwrap_or(node.id);
    let mut key = frame.prefix.clone();
    key.push(node.id);
    let mut out = ResolvedNode {
        owner,
        key: key.clone(),
        name: node.name.clone(),
        kind: node.kind,
        props: node.props.clone(),
        slot: node.slot.clone(),
        slot_kind,
        children: Vec::new(),
        design_hidden: frame.owner.is_none() && node.editor.hidden,
        own: frame.owner.is_none(),
        status: None,
        instance_of: None,
        scope: frame.scope.clone(),
        is_empty_slot: false,
        desired: Vec2::ZERO,
        rect: Rect::default(),
        fitted: Affine::IDENTITY,
        local: Affine::IDENTITY,
        world: Affine::IDENTITY,
        turned: 0.0,
        moving: Vec::new(),
        drivers: frame.drivers.get(&node.id).cloned().unwrap_or_default(),
        inner_drivers: frame
            .inner_drivers
            .get(&node.id)
            .cloned()
            .unwrap_or_default(),
    };

    match node.kind {
        Kind::Instance => expand_instance(node, widget, env, ctx, frame, &key, &mut out),
        Kind::NamedSlot => {
            // Content supplied by an enclosing instance, else an empty hole.
            match frame.fills.get(&node.name) {
                Some(content) if !content.is_empty() => out.children = content.clone(),
                _ => out.is_empty_slot = true,
            }
        }
        _ => {
            let child_slot = node.info().slot;
            let inner = Frame {
                owner: frame.owner,
                prefix: key,
                fills: frame.fills.clone(),
                drivers: frame.drivers.clone(),
                inner_drivers: frame.inner_drivers.clone(),
                scope: frame.scope.clone(),
            };
            out.children = node
                .children
                .iter()
                .map(|c| expand(c, widget, env, ctx, child_slot, &inner))
                .collect();
        }
    }
    for (moving, rest) in &node.moving {
        match rest {
            Some(rest) => out.props.0.insert(moving.prop.to_string(), rest.clone()),
            None => out.props.remove(moving.prop),
        };
        if moving.each.part == Part::Child {
            move_children(&mut out, moving, |_, _| {});
        } else {
            out.move_parts(moving);
        }
    }
    out
}

/// Give each child of `node` what `moving` has for it, and `changed` those that
/// did not hold it. A collapsed one has no turn.
pub fn move_children(
    node: &mut ResolvedNode,
    moving: &Moving,
    mut changed: impl FnMut(&ResolvedNode, &str),
) {
    let there = |child: &&mut ResolvedNode| child.view().choice("visibility") != "collapsed";
    let count = node.children.iter_mut().filter(there).count();
    let children = node.children.iter_mut().filter(there);
    for (child, value) in children.zip(moving.samples(count)) {
        if value.is_some_and(|value| drive(child, moving.prop, &value)) {
            changed(child, moving.prop);
        }
    }
}

fn expand_instance(
    node: &crate::model::Node,
    widget: &WidgetAsset,
    env: &Env,
    ctx: &mut Ctx,
    frame: &Frame,
    key: &[NodeId],
    out: &mut ResolvedNode,
) {
    let Some(instance) = &node.instance else {
        out.status = Some(InstanceStatus::Missing {
            hint: String::new(),
        });
        return;
    };
    let hint = if instance.name_hint.is_empty() {
        String::new()
    } else {
        instance.name_hint.clone()
    };
    let target = if ctx.lib.is_ambiguous(&instance.widget) {
        out.status = Some(InstanceStatus::Ambiguous { hint });
        return;
    } else if ctx.stack.contains(&instance.widget) {
        out.status = Some(InstanceStatus::Cycle { hint });
        return;
    } else if ctx.stack.len() >= MAX_INSTANCE_DEPTH || ctx.left == 0 {
        out.status = Some(InstanceStatus::TooDeep);
        return;
    } else {
        match ctx.lib.widget(&instance.widget) {
            Some(target) => target,
            None => {
                out.status = Some(InstanceStatus::Missing { hint });
                return;
            }
        }
    };
    ctx.left -= 1;
    out.status = Some(InstanceStatus::Ok);
    out.instance_of = Some(target.id.clone());

    // The target's parameter values: what the instance sets, else defaults.
    let mut inner_env = Env::new();
    for param in &target.parameters {
        let value = match instance.overrides.get(&param.id) {
            Some(Arg::Value(v)) => param.class.coerce(v),
            Some(Arg::Bind(outer)) => {
                let outer_value = env
                    .get(outer)
                    .or_else(|| widget.parameter(*outer).map(|p| &p.default));
                outer_value.and_then(|v| param.class.coerce(v))
            }
            None => None,
        };
        inner_env.insert(param.id, value.unwrap_or_else(|| param.default.clone()));
    }

    // Content for the target's named slots is resolved in this widget's context.
    let content_frame = Frame {
        owner: frame.owner,
        prefix: key.to_vec(),
        fills: frame.fills.clone(),
        drivers: frame.drivers.clone(),
        inner_drivers: frame.inner_drivers.clone(),
        scope: frame.scope.clone(),
    };
    let mut fills: HashMap<String, Vec<ResolvedNode>> = HashMap::new();
    for child in &node.children {
        let Some(slot) = &child.for_slot else {
            continue;
        };
        let mut resolved = expand(child, widget, env, ctx, SlotKind::Single, &content_frame);
        // Content of an instance is selectable as itself, even inside another instance.
        if frame.owner.is_none() {
            resolved.own = true;
        }
        fills.entry(slot.clone()).or_default().push(resolved);
    }

    // A parameter of the target follows an edited-widget parameter when the
    // instance passes one through to it.
    let mut inner_sources = Sources::new();
    for (inner_param, arg) in &instance.overrides {
        let Arg::Bind(outer) = arg else {
            continue;
        };
        if let Some(source) = ctx.sources.last().and_then(|s| s.get(outer)) {
            inner_sources.insert(*inner_param, *source);
        }
    }

    let scope = Scope::from(key);
    let mut followed = Followed::new();
    for track in target.animations.iter().flat_map(|a| &a.tracks) {
        if let TrackTarget::Param { param } = track.target {
            let own = (scope.clone(), param);
            let list = followed.entry(param).or_default();
            if !list.contains(&own) {
                list.push(own);
            }
        }
    }
    for (inner_param, arg) in &instance.overrides {
        let Arg::Bind(outer) = arg else {
            continue;
        };
        if let Some(outer) = ctx.followed.last().and_then(|f| f.get(outer)) {
            followed
                .entry(*inner_param)
                .or_default()
                .extend(outer.clone());
        }
    }

    let mut tree = target.root.clone();
    apply_parameters(&target, &inner_env, &mut tree);
    let drivers = drivers_of(&target, &inner_sources);
    let inner_drivers = inner_drivers_of(&target, &followed);
    ctx.sources.push(inner_sources);
    ctx.followed.push(followed);
    ctx.stack.push(target.id.clone());
    let inner = Frame {
        owner: Some(frame.owner.unwrap_or(node.id)),
        prefix: key.to_vec(),
        fills,
        drivers,
        inner_drivers,
        scope,
    };
    let root = expand(&tree, &target, &inner_env, ctx, SlotKind::Single, &inner);
    ctx.stack.pop();
    ctx.sources.pop();
    ctx.followed.pop();
    out.children.push(root);
}

/// An instance, at any depth, of a widget that has animations.
#[derive(Clone, Debug)]
pub struct AnimatedInstance {
    /// The instance's key: what its nodes have as their [`Scope`].
    pub scope: Scope,
    /// The names of the instances down to it, as `Panel/Bar`.
    pub path: String,
    /// The widget it expands.
    pub widget: Arc<WidgetAsset>,
}

/// Every instance under `widget` of a widget with animations, in tree order.
/// They are what `widget` can play besides its own.
pub fn animated_instances(widget: &WidgetAsset, lib: &dyn WidgetSource) -> Vec<AnimatedInstance> {
    let mut found = Vec::new();
    // Resolving is only worth it for a widget that instances others.
    if widget.dependencies().is_empty() {
        return found;
    }
    let mut paths: HashMap<Scope, String> = HashMap::new();
    resolve(widget, lib).walk(&mut |node| {
        let Some(id) = &node.instance_of else {
            return;
        };
        let path = match paths.get(&node.scope) {
            Some(outer) => format!("{outer}/{}", node.name),
            None => node.name.clone(),
        };
        let scope = Scope::from(node.key.as_slice());
        paths.insert(scope.clone(), path.clone());
        if let Some(widget) = lib.widget(id).filter(|w| !w.animations.is_empty()) {
            found.push(AnimatedInstance {
                scope,
                path,
                widget,
            });
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::schema::ValueClass;
    use crate::model::validate::NoWidgets;
    use serde_json::json;
    use std::sync::Arc;

    type Lib = HashMap<WidgetId, Arc<WidgetAsset>>;

    fn lib_of(widgets: &[&WidgetAsset]) -> Lib {
        widgets
            .iter()
            .map(|w| (w.id.clone(), Arc::new((*w).clone())))
            .collect()
    }

    /// A card: a border holding a text driven by the `Title` parameter, and a
    /// named slot called `Body`.
    fn card() -> (WidgetAsset, ParamId) {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let v = w.new_node(Kind::VerticalBox);
        let v_id = v.id;
        w.add(root, None, v).unwrap();
        let mut text = w.new_node(Kind::Text);
        text.set_prop("text", json!("Default title"));
        let text_id = text.id;
        w.add(v_id, None, text).unwrap();
        let mut slot = w.new_node(Kind::NamedSlot);
        slot.name = "Body".into();
        w.add(v_id, None, slot).unwrap();
        let p = w.add_parameter("Title", ValueClass::Text);
        w.link_parameter(p, text_id, "text").unwrap();
        w.adopt_value(p, json!("Default title"));
        (w, p)
    }

    fn find<'a>(tree: &'a ResolvedNode, name: &str) -> &'a ResolvedNode {
        let mut found = None;
        tree.walk(&mut |n| {
            if n.name == name && found.is_none() {
                found = Some(n);
            }
        });
        found.unwrap_or_else(|| panic!("no node named {name}"))
    }

    #[test]
    fn widgets_that_multiply_at_every_level_expand_a_bounded_number_of_times() {
        let mut widgets = vec![WidgetAsset::new()];
        for _ in 0..14 {
            let inner = widgets.last().unwrap().id.clone();
            let mut w = WidgetAsset::new();
            let root = w.root.id;
            let v = w.new_node(Kind::VerticalBox);
            let v_id = v.id;
            w.add(root, None, v).unwrap();
            for _ in 0..4 {
                let instance = w.new_instance(inner.clone(), "Inner");
                w.add(v_id, None, instance).unwrap();
            }
            widgets.push(w);
        }
        let lib = lib_of(&widgets.iter().collect::<Vec<_>>());
        let tree = resolve(widgets.last().unwrap(), &lib);
        let mut instances = 0;
        tree.walk(&mut |n| {
            instances += usize::from(n.status == Some(InstanceStatus::Ok));
        });
        assert_eq!(instances, MAX_INSTANCES);
    }

    #[test]
    fn a_widget_resolves_to_its_own_tree_with_parameter_defaults_applied() {
        let (mut card, p) = card();
        card.parameters[0].default = json!("From default");
        let tree = resolve(&card, &NoWidgets);
        assert_eq!(find(&tree, "Text").view().text("text"), "From default");
        assert!(tree.own);
        assert_eq!(p, card.parameters[0].id);
    }

    #[test]
    fn an_instance_expands_the_referenced_widget_with_its_values() {
        let (card, p) = card();
        let mut host = WidgetAsset::new();
        let mut inst = host.new_instance(card.id.clone(), "Card");
        inst.instance
            .as_mut()
            .unwrap()
            .overrides
            .insert(p, Arg::Value(json!("Sword")));
        let inst_id = inst.id;
        let root = host.root.id;
        host.add(root, None, inst).unwrap();

        let lib = lib_of(&[&card]);
        let tree = resolve(&host, &lib);
        let text = find(&tree, "Text");
        assert_eq!(text.view().text("text"), "Sword");
        assert_eq!(
            text.owner, inst_id,
            "clicking inside an instance selects the instance"
        );
        assert!(!text.own);
        assert_eq!(find(&tree, "Card").status, Some(InstanceStatus::Ok));
    }

    #[test]
    fn bound_values_pass_the_outer_parameter_through() {
        let (card, card_title) = card();
        let mut menu = WidgetAsset::new();
        let heading = menu.add_parameter("Heading", ValueClass::Text);
        menu.parameters[0].default = json!("Menu default");
        let mut inst = menu.new_instance(card.id.clone(), "Card");
        inst.instance
            .as_mut()
            .unwrap()
            .overrides
            .insert(card_title, Arg::Bind(heading));
        let root = menu.root.id;
        menu.add(root, None, inst).unwrap();

        let lib = lib_of(&[&card]);
        assert_eq!(
            find(&resolve(&menu, &lib), "Text").view().text("text"),
            "Menu default"
        );

        // Someone instancing the menu sets Heading; it reaches the card's text.
        let mut screen = WidgetAsset::new();
        let mut m = screen.new_instance(menu.id.clone(), "Menu");
        m.instance
            .as_mut()
            .unwrap()
            .overrides
            .insert(heading, Arg::Value(json!("Inventory")));
        let root = screen.root.id;
        screen.add(root, None, m).unwrap();
        let lib = lib_of(&[&card, &menu]);
        assert_eq!(
            find(&resolve(&screen, &lib), "Text").view().text("text"),
            "Inventory"
        );
    }

    #[test]
    fn named_slots_are_filled_with_the_instances_children() {
        let (card, _) = card();
        let mut host = WidgetAsset::new();
        let inst = host.new_instance(card.id.clone(), "Card");
        let inst_id = inst.id;
        let root = host.root.id;
        host.add(root, None, inst).unwrap();
        let mut content = host.new_node(Kind::Button);
        content.name = "Buy".into();
        content.for_slot = Some("Body".into());
        let content_id = content.id;
        host.add(inst_id, None, content).unwrap();

        let lib = lib_of(&[&card]);
        let tree = resolve(&host, &lib);
        let buy = find(&tree, "Buy");
        assert_eq!(
            buy.owner, content_id,
            "slot content is selectable as itself"
        );
        assert!(buy.own);
        let slot = find(&tree, "Body");
        assert!(!slot.is_empty_slot);
        assert_eq!(slot.children.len(), 1);

        // Without content the slot is an empty hole.
        let mut bare = WidgetAsset::new();
        let inst = bare.new_instance(card.id.clone(), "Card");
        let root = bare.root.id;
        bare.add(root, None, inst).unwrap();
        assert!(find(&resolve(&bare, &lib), "Body").is_empty_slot);
    }

    #[test]
    fn missing_ambiguous_and_cyclic_instances_become_placeholders() {
        let mut host = WidgetAsset::new();
        let ghost = host.new_instance(WidgetId::new(), "Ghost");
        let root = host.root.id;
        host.add(root, None, ghost).unwrap();
        let tree = resolve(&host, &NoWidgets);
        assert!(
            matches!(find(&tree, "Ghost").status, Some(InstanceStatus::Missing { ref hint }) if hint == "Ghost")
        );

        // a contains b contains a.
        let mut a = WidgetAsset::new();
        let mut b = WidgetAsset::new();
        let to_b = a.new_instance(b.id.clone(), "B");
        let r = a.root.id;
        a.add(r, None, to_b).unwrap();
        let to_a = b.new_instance(a.id.clone(), "A");
        let r = b.root.id;
        b.add(r, None, to_a).unwrap();
        let lib = lib_of(&[&a, &b]);
        let tree = resolve(&a, &lib);
        let mut cycles = 0;
        tree.walk(&mut |n| {
            if matches!(n.status, Some(InstanceStatus::Cycle { .. })) {
                cycles += 1;
            }
        });
        assert_eq!(cycles, 1, "the loop is cut where it closes");
    }

    #[test]
    fn invalid_values_fall_back_to_the_parameters_default() {
        let (card, p) = card();
        let mut host = WidgetAsset::new();
        let mut inst = host.new_instance(card.id.clone(), "Card");
        inst.instance
            .as_mut()
            .unwrap()
            .overrides
            .insert(p, Arg::Value(json!(42)));
        let root = host.root.id;
        host.add(root, None, inst).unwrap();
        let lib = lib_of(&[&card]);
        assert_eq!(
            find(&resolve(&host, &lib), "Text").view().text("text"),
            "Default title"
        );
    }

    #[test]
    fn keys_are_unique_across_repeated_instances() {
        let (card, _) = card();
        let mut host = WidgetAsset::new();
        for _ in 0..3 {
            let inst = host.new_instance(card.id.clone(), "Card");
            let root = host.root.id;
            host.add(root, None, inst).unwrap();
        }
        let lib = lib_of(&[&card]);
        let tree = resolve(&host, &lib);
        let mut keys = std::collections::HashSet::new();
        tree.walk(&mut |n| assert!(keys.insert(n.key.clone()), "duplicate key {:?}", n.key));
    }
}
