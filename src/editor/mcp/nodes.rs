//! The steps `widget_edit` takes, what they do to a widget, and what there is
//! to add: the kinds of node and their properties.
//!
//! They use the operations the widget editor uses. All of a call's steps are
//! one edit: one that cannot be done leaves the widget as it was.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value as Json};
use widget_component::assets::{check_image_on_disk, check_image_text};

use super::super::commands::{self, DropSpot, NotSet};
use crate::library::Library;
use crate::model::ops::sanitize_name;
use crate::model::schema::{Children, PropDef, PropType};
use crate::model::validate::would_cycle;
use crate::model::{Arg, Kind, Node, NodeId, ParamId, SlotKind, ValueClass, WidgetAsset, WidgetId};

/// How many nodes, and how many of anything else, one answer lists.
const MAX_NODES: usize = 200;
const MAX_LISTED: usize = 50;

/// The strings of a call that may not be an image's path, each with why
/// ([`refused`]).
pub(super) type Refused = HashMap<String, String>;

/// A node or a parameter, by id or by name.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Ref {
    Id(u32),
    Name(String),
}

type Values = Map<String, Json>;

/// Tell a field that is `null` from one that is left out.
fn given<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Step {
    Add {
        kind: String,
        /// The root when left out.
        parent: Option<Ref>,
        index: Option<usize>,
        name: Option<String>,
        #[serde(default)]
        props: Values,
        #[serde(default)]
        slot: Values,
        /// The widget an instance shows: its name, path or id.
        widget: Option<String>,
        for_slot: Option<String>,
    },
    Remove {
        node: Ref,
    },
    Move {
        node: Ref,
        parent: Option<Ref>,
        index: Option<usize>,
        for_slot: Option<String>,
    },
    Change {
        node: Ref,
        #[serde(default, deserialize_with = "given")]
        name: Option<Option<String>>,
        #[serde(default)]
        props: Values,
        #[serde(default)]
        slot: Values,
        /// What an instance passes for its widget's parameters.
        #[serde(default)]
        values: Values,
        /// `null` takes the node out of its slot.
        #[serde(default, deserialize_with = "given")]
        for_slot: Option<Option<String>>,
    },
    AddParam {
        name: String,
        #[serde(rename = "type")]
        class: String,
        default: Option<Json>,
        description: Option<String>,
    },
    ChangeParam {
        param: Ref,
        #[serde(default, deserialize_with = "given")]
        name: Option<Option<String>>,
        /// `null` is the default of the type.
        #[serde(default, deserialize_with = "given")]
        default: Option<Json>,
        /// `null` removes it.
        #[serde(default, deserialize_with = "given")]
        description: Option<Option<String>>,
    },
    RemoveParam {
        param: Ref,
    },
    Link {
        param: Ref,
        node: Ref,
        prop: String,
    },
    Unlink {
        node: Ref,
        prop: String,
    },
}

/// What the steps of one call have added.
#[derive(Debug, Default)]
pub(super) struct Added {
    nodes: Vec<NodeId>,
    params: Vec<ParamId>,
}

impl Added {
    /// The new nodes and parameters, as far as later steps have left them.
    pub(super) fn told(&self, widget: &WidgetAsset) -> Json {
        let nodes: Vec<Json> = self
            .nodes
            .iter()
            .filter_map(|&id| widget.node(id))
            .map(|n| json!({ "id": n.id, "name": n.name }))
            .collect();
        let params: Vec<Json> = self
            .params
            .iter()
            .filter_map(|&id| widget.parameter(id))
            .map(|p| json!({ "id": p.id, "name": p.name }))
            .collect();
        json!({ "nodes": nodes, "params": params })
    }
}

/// Do `steps` to `widget`, which is only good to keep when all could be done.
pub(super) fn run(
    widget: &mut WidgetAsset,
    library: &Library,
    refused: &Refused,
    steps: &[Step],
) -> Result<Added, String> {
    let mut added = Added::default();
    for (n, step) in steps.iter().enumerate() {
        one(widget, library, refused, step, &mut added)
            .map_err(|why| format!("step {}: {why}", n + 1))?;
    }
    Ok(added)
}

fn node(widget: &WidgetAsset, wanted: &Ref) -> Result<NodeId, String> {
    let name = match wanted {
        Ref::Id(id) => {
            let id = NodeId(*id);
            return match widget.node(id) {
                Some(_) => Ok(id),
                None => Err(format!("there is no node with the id {}", id.0)),
            };
        }
        Ref::Name(name) => name,
    };
    let mut found = Vec::new();
    widget.root.walk(&mut |n| {
        if n.name == *name {
            found.push(n.id);
        }
    });
    match found[..] {
        [id] => return Ok(id),
        [] => {}
        _ => return Err(format!("several nodes are called `{name}`; use an id")),
    }
    // `Play/0`: a child of a node, by its place.
    if let Some((parent, place)) = name.rsplit_once('/') {
        if let Ok(place) = place.parse::<usize>() {
            let parent = node(widget, &Ref::Name(parent.into()))?;
            let child = widget.node(parent).and_then(|p| p.children.get(place));
            return child
                .map(|c| c.id)
                .ok_or_else(|| format!("there is no node `{name}`"));
        }
    }
    Err(format!("there is no node called `{name}`"))
}

fn param(widget: &WidgetAsset, wanted: &Ref) -> Result<ParamId, String> {
    match wanted {
        Ref::Id(id) => widget
            .parameter(ParamId(*id))
            .map(|p| p.id)
            .ok_or_else(|| format!("there is no parameter with the id {id}")),
        Ref::Name(name) => widget
            .parameter_ref(name)
            .map(|p| p.id)
            .ok_or_else(|| format!("there is no parameter called `{name}`")),
    }
}

fn kind_of(key: &str) -> Result<Kind, String> {
    Kind::from_key(key).ok_or_else(|| {
        let all: Vec<_> = Kind::ALL.iter().map(|k| k.key()).collect();
        format!(
            "`{key}` is no kind of node; the kinds are {}",
            all.join(", ")
        )
    })
}

/// A name that no other node than `of` has.
fn free_name<'a>(widget: &WidgetAsset, of: NodeId, name: &'a str) -> Result<&'a str, String> {
    let name = name.trim();
    let mut taken = false;
    widget
        .root
        .walk(&mut |n| taken |= n.id != of && n.name == name);
    match taken {
        true => Err(format!("another node is called `{name}`")),
        false => Ok(name),
    }
}

/// Whether every number in `value` can be stored.
fn finite(value: &Json) -> bool {
    match value {
        Json::Number(n) => n.as_f64().is_some_and(|n| (n as f32).is_finite()),
        Json::Array(all) => all.iter().all(finite),
        Json::Object(all) => all.values().all(finite),
        _ => true,
    }
}

/// The strings in `given`, the steps of a call, that pass as an image's path
/// by their text but not by what the disk says about them in the project at
/// `root`. Not for the UI thread.
pub(super) fn refused(root: &Path, given: &Json) -> Refused {
    let mut found = Refused::new();
    let mut open = vec![given];
    while let Some(value) = open.pop() {
        match value {
            Json::String(text) => {
                if let Ok(Some(path)) = check_image_text(text) {
                    if let Err(why) = check_image_on_disk(root, &path) {
                        found.insert(text.clone(), why);
                    }
                }
            }
            Json::Array(all) => open.extend(all),
            Json::Object(all) => open.extend(all.values()),
            _ => {}
        }
    }
    found
}

/// Refuse a value that no property, parameter or key of `class` may take in.
pub(super) fn usable(refused: &Refused, class: ValueClass, value: &Json) -> Result<(), String> {
    if !finite(value) {
        return Err(format!("{value} has a number that is too large"));
    }
    match value.as_str() {
        Some(text) if class == ValueClass::Image => {
            check_image_text(text)?;
            match refused.get(text) {
                Some(why) => Err(why.clone()),
                None => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

/// `value` as the property of `def` stores it.
fn checked(refused: &Refused, def: &PropDef, value: &Json) -> Result<Json, String> {
    let key = def.key;
    usable(refused, def.ty.class(), value)?;
    let valid = def.ty.coerce(value).ok_or_else(|| {
        let mut why = format!("{value} is no {} for `{key}`", def.ty.class().label());
        if let PropType::Choice(options) = def.ty {
            let options: Vec<_> = options.iter().map(|(value, _)| *value).collect();
            why = format!("{why}; it can be {}", options.join(", "));
        }
        why
    })?;
    let range = match def.ty {
        PropType::Float { min, max, .. } => Some((f64::from(min), f64::from(max))),
        PropType::Int { min, max } => Some((f64::from(min), f64::from(max))),
        _ => None,
    };
    match (range, valid.as_f64()) {
        (Some((min, max)), Some(v)) if !(min..=max).contains(&v) => {
            Err(format!("`{key}` must be {min} to {max}"))
        }
        _ => Ok(valid),
    }
}

/// Set the node's own properties, then its properties in its parent.
fn set(
    widget: &mut WidgetAsset,
    refused: &Refused,
    id: NodeId,
    props: &Values,
    slot: &Values,
) -> Result<(), String> {
    for (key, value) in props {
        let found = widget.node(id).ok_or("the node is gone")?;
        let info = found.info();
        let def = info.def(key).ok_or_else(|| {
            format!(
                "{} has no property `{key}`; widget_inspect with `kind` lists them",
                info.label
            )
        })?;
        let value = match value.is_null() {
            true => Json::Null,
            false => checked(refused, def, value)?,
        };
        let driver = widget.driver_of(id, key).map(|p| p.id);
        let done = match (driver, value.is_null()) {
            (Some(param), _) => Err(NotSet::Driven(param)),
            (None, true) => {
                widget
                    .node_mut(id)
                    .ok_or("the node is gone")?
                    .reset_prop(key);
                Ok(())
            }
            (None, false) => commands::put_prop(widget, id, key, &value),
        };
        done.map_err(|why| match why {
            NotSet::Driven(param) => {
                let name = widget.parameter(param).map_or("", |p| p.name.as_str());
                format!(
                    "`{key}` is set by the parameter `{name}`; change its default, or unlink it"
                )
            }
            _ => format!("`{key}` could not be set"),
        })?;
    }
    if slot.is_empty() {
        return Ok(());
    }
    let kind = widget.slot_kind_of(id);
    for (key, value) in slot {
        let def = kind.def(key).ok_or_else(|| {
            let has: Vec<_> = kind.props().iter().map(|d| d.key).collect();
            match has.is_empty() {
                true => "this node has no layout properties".to_string(),
                false => format!(
                    "this node has no layout property `{key}`; it has {}",
                    has.join(", ")
                ),
            }
        })?;
        let found = widget.node_mut(id).ok_or("the node is gone")?;
        match value.is_null() {
            true => {
                found.slot.remove(key);
            }
            false => {
                let value = checked(refused, def, value)?;
                found.set_slot(kind, key, value);
            }
        }
    }
    Ok(())
}

/// Let `id`, a child of an instance, fill the named slot `name` of its widget.
fn fill(widget: &mut WidgetAsset, library: &Library, id: NodeId, name: &str) -> Result<(), String> {
    let parent = widget.parent_of(id).and_then(|p| widget.node(p));
    let instance = parent
        .and_then(|p| p.instance.as_ref())
        .ok_or("`for_slot` is only for a child of an instance")?;
    let used = library
        .entry(&instance.widget)
        .ok_or("the instance's widget is not there")?;
    let slots = used.widget.slot_names();
    if !slots.iter().any(|slot| slot == name) {
        return Err(format!(
            "that widget has no slot `{name}`; its slots are: {}",
            slots.join(", ")
        ));
    }
    widget.node_mut(id).ok_or("the node is gone")?.for_slot = Some(name.into());
    Ok(())
}

/// The id of the widget that `wanted` names, if this one may show it.
fn target(widget: &WidgetAsset, library: &Library, wanted: &str) -> Result<WidgetId, String> {
    let slashed = |path: &str| path.replace('\\', "/").to_lowercase();
    let (by_id, path) = (WidgetId::parse(wanted), slashed(wanted));
    let mut found: Vec<WidgetId> = library
        .entries()
        .into_iter()
        .filter(|e| {
            let at = slashed(&e.path.to_string_lossy());
            Some(&e.id) == by_id.as_ref()
                || e.name == wanted
                || at == path
                || at.ends_with(&format!("/{path}"))
        })
        .map(|e| e.id.clone())
        .collect();
    found.dedup();
    let [id] = &found[..] else {
        return Err(match found.is_empty() {
            true => format!("the project has no widget `{wanted}`"),
            false => format!("several widgets are `{wanted}`; use a path"),
        });
    };
    if library.entry(id).is_none() {
        return Err(format!("several files have the id of `{wanted}`"));
    }
    if would_cycle(library, &widget.id, id) {
        return Err(format!("`{wanted}` would make widgets contain each other"));
    }
    Ok(id.clone())
}

/// Set what the instance `id` passes for the parameter `name` of its widget.
fn pass(
    widget: &mut WidgetAsset,
    library: &Library,
    refused: &Refused,
    id: NodeId,
    name: &str,
    value: &Json,
) -> Result<(), String> {
    let instance = widget
        .node(id)
        .and_then(|n| n.instance.as_ref())
        .ok_or("`values` is only for an instance of a widget")?;
    let used = library
        .entry(&instance.widget)
        .ok_or("the instance's widget is not there")?;
    let found = used
        .widget
        .parameter_ref(name)
        .ok_or_else(|| format!("that widget has no parameter `{name}`"))?;
    let (of, class) = (found.id, found.class);
    usable(refused, class, value)?;
    let bound = value.as_object().and_then(|o| o.get("bind"));
    let arg = match bound {
        _ if value.is_null() => None,
        Some(bound) => {
            let wanted: Ref = serde_json::from_value(bound.clone())
                .map_err(|_| "`bind` takes a parameter's name or id")?;
            let outer = param(widget, &wanted)?;
            if widget.parameter(outer).map(|p| p.class) != Some(class) {
                return Err(format!("`{name}` takes a {}", class.label()));
            }
            Some(Arg::Bind(outer))
        }
        None => Some(Arg::Value(class.coerce(value).ok_or_else(|| {
            format!("{value} is no {} for `{name}`", class.label())
        })?)),
    };
    commands::put_override(widget, id, of, arg);
    Ok(())
}

/// The default `value` for a parameter of `class`.
fn default_of(refused: &Refused, class: ValueClass, value: &Json) -> Result<Json, String> {
    usable(refused, class, value)?;
    class
        .coerce(value)
        .ok_or_else(|| format!("{value} is no {}", class.label()))
}

fn one(
    widget: &mut WidgetAsset,
    library: &Library,
    refused: &Refused,
    step: &Step,
    added: &mut Added,
) -> Result<(), String> {
    match step {
        Step::Add {
            kind,
            parent,
            index,
            name,
            props,
            slot,
            widget: shown,
            for_slot,
        } => {
            let kind = kind_of(kind)?;
            let container = match parent {
                Some(parent) => node(widget, parent)?,
                None => widget.root.id,
            };
            let drop = DropSpot {
                container,
                index: *index,
                at: None,
            };
            let id = match (kind, shown) {
                (Kind::Instance, Some(shown)) => {
                    let of = target(widget, library, shown)?;
                    let hint = library.entry(&of).map_or("Widget", |e| e.name.as_str());
                    commands::insert_instance(widget, of, hint, drop)
                }
                (Kind::Instance, None) => {
                    return Err("say which `widget` the instance shows".into())
                }
                (_, Some(_)) => return Err("`widget` is only for the kind widget".into()),
                (_, None) => commands::insert(widget, kind, drop),
            }
            .map_err(|e| e.to_string())?;
            if let Some(name) = name {
                let name = free_name(widget, id, name)?;
                widget.rename(id, name).map_err(|e| e.to_string())?;
            }
            if let Some(slot_name) = for_slot {
                fill(widget, library, id, slot_name)?;
            }
            set(widget, refused, id, props, slot)?;
            added.nodes.push(id);
        }
        Step::Remove { node: wanted } => {
            let id = node(widget, wanted)?;
            widget.remove(id).map_err(|e| e.to_string())?;
        }
        Step::Move {
            node: wanted,
            parent,
            index,
            for_slot,
        } => {
            let id = node(widget, wanted)?;
            let parent = match parent {
                Some(parent) => node(widget, parent)?,
                // The root has no parent, and the move says so.
                None => widget.parent_of(id).unwrap_or(widget.root.id),
            };
            let was = widget.slot_kind_of(id);
            widget
                .move_node(id, parent, *index)
                .map_err(|e| e.to_string())?;
            if was != SlotKind::Canvas && widget.slot_kind_of(id) == SlotKind::Canvas {
                commands::give_canvas_size(widget, id);
            }
            if let Some(name) = for_slot {
                fill(widget, library, id, name)?;
            }
        }
        Step::Change {
            node: wanted,
            name,
            props,
            slot,
            values,
            for_slot,
        } => {
            let id = node(widget, wanted)?;
            if let Some(name) = name {
                let name = name
                    .as_deref()
                    .ok_or("`name` cannot be null; leave it out to keep the name")?;
                let name = free_name(widget, id, name)?;
                widget.rename(id, name).map_err(|e| e.to_string())?;
            }
            match for_slot {
                Some(Some(slot_name)) => fill(widget, library, id, slot_name)?,
                Some(None) => widget.node_mut(id).ok_or("the node is gone")?.for_slot = None,
                None => {}
            }
            set(widget, refused, id, props, slot)?;
            for (name, value) in values {
                pass(widget, library, refused, id, name, value)?;
            }
        }
        Step::AddParam {
            name,
            class,
            default,
            description,
        } => {
            let class = ValueClass::from_key(class).ok_or_else(|| {
                format!(
                    "`{class}` is no type; use bool, number, integer, text, color, vec2, margins, choice or image"
                )
            })?;
            let default = default
                .as_ref()
                .map(|v| default_of(refused, class, v))
                .transpose()?;
            if name.trim().is_empty() {
                return Err("names can't be empty".into());
            }
            // Later steps name it, so it may not be given another name.
            let name = sanitize_name(name, "Parameter");
            if widget.parameter_named(&name).is_some() {
                return Err(format!("another parameter is called `{name}`"));
            }
            let id = widget.add_parameter(&name, class);
            if let Some(found) = widget.parameters.iter_mut().find(|p| p.id == id) {
                found.default = default.unwrap_or_else(|| found.default.clone());
                found.description = description.clone().unwrap_or_default();
            }
            added.params.push(id);
        }
        Step::ChangeParam {
            param: wanted,
            name,
            default,
            description,
        } => {
            let id = param(widget, wanted)?;
            let name = match name {
                Some(None) => {
                    return Err("`name` cannot be null; leave it out to keep the name".into())
                }
                Some(Some(name)) if name.trim().is_empty() => {
                    return Err("names can't be empty".into())
                }
                Some(Some(name)) => Some(sanitize_name(name, "Parameter")),
                None => None,
            };
            if let Some(name) = &name {
                if widget.parameter_named(name).is_some_and(|p| p.id != id) {
                    return Err(format!("another parameter is called `{name}`"));
                }
            }
            let found = widget.parameters.iter_mut().find(|p| p.id == id);
            let found = found.ok_or("the parameter is gone")?;
            if let Some(default) = default {
                found.default = match default.is_null() {
                    true => found.class.default_value(),
                    false => default_of(refused, found.class, default)?,
                };
            }
            if let Some(name) = name {
                found.name = name;
            }
            if let Some(description) = description {
                found.description = description.clone().unwrap_or_default();
            }
        }
        Step::RemoveParam { param: wanted } => {
            let id = param(widget, wanted)?;
            widget.remove_parameter(id);
        }
        Step::Link {
            param: wanted,
            node: on,
            prop,
        } => {
            let (param, id) = (param(widget, wanted)?, node(widget, on)?);
            widget
                .link_parameter(param, id, prop)
                .map_err(|e| format!("`{prop}` cannot be linked to that parameter: {e}"))?;
        }
        Step::Unlink { node: on, prop } => {
            let id = node(widget, on)?;
            if widget.driver_of(id, prop).is_none() {
                return Err(format!("no parameter sets `{prop}` of that node"));
            }
            widget.unlink_property(id, prop);
        }
    }
    Ok(())
}

// ── Telling ─────────────────────────────────────────────────────────────────

fn children(children: Children) -> &'static str {
    match children {
        Children::None => "none",
        Children::One => "one",
        Children::Many => "many",
        Children::Slots => "one for each named slot",
    }
}

fn property(def: &PropDef) -> Json {
    let mut told = json!({
        "key": def.key,
        "type": def.ty.class().key(),
        "default": def.default.json(),
    });
    match def.ty {
        PropType::Float { min, max, .. } => {
            told["min"] = json!(min);
            told["max"] = json!(max);
        }
        PropType::Int { min, max } => {
            told["min"] = json!(min);
            told["max"] = json!(max);
        }
        PropType::Choice(options) => {
            told["values"] = options.iter().map(|(value, _)| *value).collect();
        }
        PropType::Insets => told["order"] = json!("left, top, right, bottom"),
        PropType::Corners => {
            told["order"] = json!("top left, top right, bottom right, bottom left");
        }
        PropType::Path => told["format"] = json!("SVG path data"),
        _ => {}
    }
    if !def.tip.is_empty() {
        told["tip"] = json!(def.tip);
    }
    told
}

/// Every kind of node, without its properties.
pub(super) fn kinds() -> Json {
    let kinds: Vec<Json> = Kind::ALL
        .iter()
        .map(|kind| {
            let info = kind.info();
            json!({
                "kind": kind.key(),
                "about": info.description,
                "children": children(info.children),
            })
        })
        .collect();
    json!({ "kinds": kinds })
}

/// The properties of one kind, and the layout properties its children have.
pub(super) fn kind(key: &str) -> Result<Json, String> {
    let info = kind_of(key)?.info();
    Ok(json!({
        "kind": key,
        "about": info.description,
        "children": children(info.children),
        "props": info.props.iter().map(property).collect::<Vec<_>>(),
        "child_slot": info.slot.props().iter().map(property).collect::<Vec<_>>(),
    }))
}

/// Add to what is told of the node `id` what is stored on it.
pub(super) fn add_stored(widget: &WidgetAsset, library: &Library, id: NodeId, told: &mut Json) {
    let Some(found) = widget.node(id) else { return };
    let object = |values: &std::collections::BTreeMap<String, Json>| {
        Json::Object(values.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    };
    told["set"] = json!({ "props": object(&found.props.0), "slot": object(&found.slot.0) });
    if let Some(name) = &found.for_slot {
        told["for_slot"] = json!(name);
    }
    if let Some(instance) = &found.instance {
        let values = instance.overrides.iter().map(|(param, arg)| {
            let value = match arg {
                Arg::Value(value) => value.clone(),
                Arg::Bind(outer) => json!({ "bind": outer }),
            };
            (format!("#{}", param.0), value)
        });
        told["widget"] = json!(instance.widget.as_str());
        told["values"] = Json::Object(values.collect());
        if let Some(used) = library.entry(&instance.widget) {
            let parameters = used.widget.parameters.iter().map(|p| {
                json!({ "id": p.id, "name": p.name, "type": p.class.key(), "default": p.default })
            });
            add_list(told, "widget_params", parameters);
            told["widget_slots"] = json!(used.widget.slot_names());
        }
    }
}

/// Put into `told`, as `key`, the first of `all` up to the limit, and how many
/// are left out.
pub(super) fn add_list(told: &mut Json, key: &str, all: impl ExactSizeIterator<Item = Json>) {
    let left = all.len().saturating_sub(MAX_LISTED);
    if left > 0 {
        told[format!("{key}_left_out")] = json!(left);
    }
    told[key] = all.take(MAX_LISTED).collect();
}

/// Put into `told` the widget's parameters, with the properties each one sets.
pub(super) fn add_parameters(told: &mut Json, widget: &WidgetAsset) {
    let parameters = widget.parameters.iter().map(|p| {
        let targets: Vec<Json> = p
            .targets
            .iter()
            .map(|t| json!({ "node": t.node, "prop": t.prop }))
            .collect();
        json!({
            "id": p.id,
            "name": p.name,
            "type": p.class.key(),
            "default": p.default,
            "targets": targets,
        })
    });
    add_list(told, "params", parameters);
}

/// Put into `told` what the editor's issues panel lists, up to the limit: of
/// the node `on`, or of the whole widget, without the first `from`.
pub(super) fn add_issues(
    told: &mut Json,
    widget: &WidgetAsset,
    library: &Library,
    on: Option<NodeId>,
    from: usize,
) {
    let mut found = widget.validate(library);
    found.retain(|issue| on.is_none() || issue.node == on);
    let listed: Vec<Json> = found
        .iter()
        .skip(from)
        .take(MAX_LISTED)
        .map(|issue| {
            json!({
                "severity": issue.severity,
                "node": issue.node,
                "subject": issue.subject,
                "message": issue.message,
            })
        })
        .collect();
    let left = found
        .len()
        .saturating_sub(from.saturating_add(listed.len()));
    if left > 0 {
        told["issues_left_out"] = json!(left);
    }
    told["issues"] = json!(listed);
}

/// Put into `told` the tree under `top`, level by level up to the limit,
/// without the first `from` children of `top`.
pub(super) fn add_tree(told: &mut Json, top: &Node, from: usize) {
    let skipped = from.min(top.children.len());
    let mut queue: VecDeque<&Node> = top.children[skipped..].iter().collect();
    let total = 1 + queue.iter().map(|n| n.count()).sum::<usize>();
    let mut listed = HashSet::from([top.id]);
    while listed.len() < MAX_NODES {
        let Some(node) = queue.pop_front() else { break };
        listed.insert(node.id);
        queue.extend(&node.children);
    }
    told["nodes"] = outline(top, skipped, &listed);
    if total > listed.len() {
        told["nodes_left_out"] = json!(total - listed.len());
        told["more"] = json!(
            "widget_inspect with `node` lists the tree under a node, and with `from` goes on \
             after that many of its children"
        );
    }
}

fn outline(node: &Node, skipped: usize, listed: &HashSet<NodeId>) -> Json {
    let mut told = json!({ "id": node.id, "name": node.name, "kind": node.kind.key() });
    let rest = &node.children[skipped..];
    let children: Vec<Json> = rest
        .iter()
        .filter(|child| listed.contains(&child.id))
        .map(|child| outline(child, 0, listed))
        .collect();
    if children.len() < rest.len() {
        told["children_left_out"] = json!(rest.len() - children.len());
    }
    if !children.is_empty() {
        told["children"] = json!(children);
    }
    told
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn library() -> Library {
        Library::empty(PathBuf::from("project"))
    }

    fn steps(json: Json) -> Vec<Step> {
        serde_json::from_value(json).unwrap()
    }

    fn do_all(widget: &mut WidgetAsset, json: Json) -> Result<Added, String> {
        run(widget, &library(), &Refused::new(), &steps(json))
    }

    fn why(widget: &WidgetAsset, json: Json) -> String {
        do_all(&mut widget.clone(), json).unwrap_err()
    }

    #[test]
    fn an_image_is_named_within_the_project() {
        let mut widget = WidgetAsset::new();
        do_all(
            &mut widget,
            json!([
                {"add": {"kind": "image", "name": "Logo", "props": {"source": "ui/a.png"}}},
                {"add_param": {"name": "Icon", "type": "image",
                               "default": "6f1f0a52-3a79-4a0c-9d2a-9e5b0e3a1c11"}},
            ]),
        )
        .unwrap();
        for path in [
            "../a.png",
            "ui/../../a.png",
            "ui\\..\\a.png",
            "/a.png",
            "C:/a.png",
            "C:a.png",
            "\\\\server\\share\\a.png",
        ] {
            let steps = [
                json!([{"change": {"node": "Logo", "props": {"source": path}}}]),
                json!([{"change_param": {"param": "Icon", "default": path}}]),
                json!([{"add_param": {"name": "Other", "type": "image", "default": path}}]),
            ];
            for step in steps {
                let why = why(&widget, step);
                assert!(why.contains("outside the project"), "{path}: {why}");
            }
        }
        let mut card = WidgetAsset::new();
        card.add_parameter("Icon", ValueClass::Image);
        let library = library().with_current(Path::new("project/Card.widget"), &card);
        let add = steps(json!([
            {"add": {"kind": "widget", "widget": "Card", "name": "First"}},
            {"change": {"node": "First", "values": {"Icon": "../a.png"}}},
        ]));
        let why = run(&mut widget, &library, &Refused::new(), &add).unwrap_err();
        assert!(why.contains("outside the project"), "{why}");
    }

    #[test]
    fn what_the_disk_refuses_is_refused_for_images_alone() {
        let mut widget = WidgetAsset::new();
        do_all(
            &mut widget,
            json!([
                {"add": {"kind": "image", "name": "Logo"}},
                {"add": {"kind": "text", "name": "Label"}},
            ]),
        )
        .unwrap();
        let refused = Refused::from([("ui/a.png".to_string(), "it leads elsewhere".to_string())]);
        let mut change = |node: &str, prop: &str, value: &str| {
            let step = json!([{"change": {"node": node, "props": {prop: value}}}]);
            run(&mut widget, &library(), &refused, &steps(step)).map(|_| ())
        };
        let told = change("Logo", "source", "ui/a.png").unwrap_err();
        assert!(told.contains("it leads elsewhere"), "{told}");
        change("Logo", "source", "ui/b.png").unwrap();
        change("Label", "text", "ui/a.png").unwrap();
        change("Label", "text", "../a: b").unwrap();
    }

    #[test]
    fn a_long_answer_says_what_it_leaves_out() {
        let mut widget = WidgetAsset::new();
        let root = widget.root.id;
        for _ in 0..MAX_NODES + 10 {
            let mut text = widget.new_node(Kind::Text);
            text.name = "Same".into();
            widget.add(root, None, text).unwrap();
        }
        let mut told = json!({});
        add_tree(&mut told, &widget.root, 0);
        assert_eq!(
            told["nodes"]["children"].as_array().unwrap().len(),
            MAX_NODES - 1
        );
        assert_eq!(told["nodes"]["children_left_out"], json!(11));
        assert_eq!(told["nodes_left_out"], json!(11));
        add_tree(&mut told, &widget.root, MAX_NODES - 1);
        assert_eq!(told["nodes"]["children"].as_array().unwrap().len(), 11);

        let mut told = json!({});
        add_issues(&mut told, &widget, &library(), None, 0);
        assert_eq!(told["issues"].as_array().unwrap().len(), MAX_LISTED);
        assert!(told["issues_left_out"].as_u64().unwrap() > 0);

        for _ in 0..MAX_LISTED + 3 {
            widget.add_parameter("Value", ValueClass::Float);
        }
        add_parameters(&mut told, &widget);
        assert_eq!(told["params"].as_array().unwrap().len(), MAX_LISTED);
        assert_eq!(told["params_left_out"], json!(3));
    }

    #[test]
    fn a_taken_parameter_name_is_refused() {
        let mut widget = WidgetAsset::new();
        widget.add_parameter("My_Title", ValueClass::Text);
        let told = why(
            &widget,
            json!([{"add_param": {"name": "My Title", "type": "text"}}]),
        );
        assert!(told.contains("another parameter"), "{told}");
    }

    #[test]
    fn a_number_too_large_to_store_is_refused() {
        let mut widget = WidgetAsset::new();
        do_all(
            &mut widget,
            json!([{"add": {"kind": "text", "name": "Label"}}]),
        )
        .unwrap();
        for step in [
            json!({"change": {"node": "Label", "props": {"letter_spacing": 1e39}}}),
            json!({"change": {"node": "Label", "props": {"shadow_offset": [0, 1e39]}}}),
            json!({"change": {"node": "Label", "slot": {"offsets": [0, 0, 1e39, 1]}}}),
            json!({"add_param": {"name": "Big", "type": "number", "default": 1e39}}),
        ] {
            let told = why(&widget, json!([step]));
            assert!(told.contains("too large"), "{told}");
        }
    }

    #[test]
    fn a_null_is_obeyed_or_refused() {
        let mut widget = WidgetAsset::new();
        do_all(
            &mut widget,
            json!([
                {"add": {"kind": "text", "name": "Label"}},
                {"add_param": {"name": "Size", "type": "number", "default": 4,
                               "description": "How big"}},
            ]),
        )
        .unwrap();
        for step in [
            json!({"change": {"node": "Label", "name": null}}),
            json!({"change_param": {"param": "Size", "name": null}}),
        ] {
            let told = why(&widget, json!([step]));
            assert!(told.contains("cannot be null"), "{told}");
        }
        do_all(
            &mut widget,
            json!([
                {"change_param": {"param": "Size", "default": null, "description": null}},
                {"change": {"node": "Label", "for_slot": null}},
            ]),
        )
        .unwrap();
        assert_eq!(
            widget.parameters[0].default,
            ValueClass::Float.default_value()
        );
        assert!(widget.parameters[0].description.is_empty());
    }

    fn named<'a>(widget: &'a WidgetAsset, name: &str) -> &'a crate::model::Node {
        widget
            .node(node(widget, &Ref::Name(name.into())).unwrap())
            .unwrap()
    }

    #[test]
    fn a_menu_is_laid_out_in_one_call() {
        let mut widget = WidgetAsset::new();
        let added = do_all(
            &mut widget,
            json!([
                {"add": {"kind": "vertical_box", "name": "Menu",
                         "slot": {"offsets": [10, 20, 300, 200]}}},
                {"add": {"kind": "button", "parent": "Menu", "name": "Play"}},
                {"change": {"node": "Play/0", "name": "PlayText", "props": {"text": "Play"}}},
                {"add": {"kind": "text", "parent": "Menu", "name": "Title", "index": 0}},
                {"add_param": {"name": "Heading", "type": "text", "default": "Game"}},
                {"link": {"param": "Heading", "node": "Title", "prop": "text"}},
                {"move": {"node": "Title"}},
            ]),
        )
        .unwrap();
        assert_eq!(added.nodes.len(), 3);
        assert_eq!(added.params.len(), 1);
        let menu = named(&widget, "Menu");
        assert_eq!(menu.children[0].name, "Play");
        assert_eq!(menu.children[1].name, "Title");
        assert_eq!(
            menu.slot_view(SlotKind::Canvas).quad("offsets"),
            [10.0, 20.0, 300.0, 200.0]
        );
        assert_eq!(named(&widget, "PlayText").view().text("text"), "Play");
        assert_eq!(widget.parameters[0].targets.len(), 1);

        do_all(&mut widget, json!([{"remove": {"node": "Title"}}])).unwrap();
        assert!(widget.parameters[0].targets.is_empty());
    }

    #[test]
    fn what_cannot_be_done_says_why_and_which_step() {
        let mut widget = WidgetAsset::new();
        do_all(
            &mut widget,
            json!([
                {"add": {"kind": "vertical_box", "name": "Box"}},
                {"add": {"kind": "overlay", "parent": "Box", "name": "Inner"}},
                {"add": {"kind": "text", "name": "Label"}},
            ]),
        )
        .unwrap();
        let wrong = |json: Json| do_all(&mut widget.clone(), json).unwrap_err();
        let add = |step: Json| json!([{"add": {"kind": "text"}}, step]);
        assert!(wrong(add(json!({"add": {"kind": "hologram"}}))).starts_with("step 2"));
        assert!(
            wrong(add(json!({"add": {"kind": "text", "parent": "Nothing"}})))
                .contains("no node called")
        );
        assert!(
            wrong(add(json!({"add": {"kind": "text", "parent": "Label"}}))).contains("can't hold")
        );
        assert!(wrong(add(
            json!({"change": {"node": "Label", "props": {"glow": 1}}})
        ))
        .contains("no property `glow`"));
        assert!(wrong(add(
            json!({"change": {"node": "Label", "props": {"font_size": "big"}}})
        ))
        .contains("is no Number"));
        assert!(wrong(add(
            json!({"change": {"node": "Label", "props": {"font_size": 9000}}})
        ))
        .contains("must be 4 to 512"));
        assert!(
            wrong(add(json!({"move": {"node": "Box", "parent": "Inner"}})))
                .contains("inside itself")
        );
        assert!(wrong(add(json!({"remove": {"node": "Root"}}))).contains("root"));
        assert!(
            wrong(add(json!({"add": {"kind": "text", "name": "Label"}}))).contains("another node")
        );
    }

    #[test]
    fn a_node_that_comes_onto_a_canvas_gets_a_size() {
        let mut widget = WidgetAsset::new();
        do_all(
            &mut widget,
            json!([
                {"add": {"kind": "vertical_box", "name": "Box"}},
                {"add": {"kind": "image", "parent": "Box", "name": "Logo"}},
                {"move": {"node": "Logo", "parent": "Root"}},
            ]),
        )
        .unwrap();
        let logo = named(&widget, "Logo");
        assert_eq!(
            logo.slot_view(SlotKind::Canvas).quad("offsets"),
            [32.0, 32.0, 128.0, 128.0]
        );
    }

    #[test]
    fn an_instance_takes_values_for_the_parameters_of_its_widget() {
        let mut card = WidgetAsset::new();
        card.add_parameter("Title", ValueClass::Text);
        let library = library().with_current(Path::new("project/Card.widget"), &card);
        let mut widget = WidgetAsset::new();
        let add = steps(json!([
            {"add": {"kind": "widget", "widget": "Card", "name": "First"}},
            {"change": {"node": "First", "values": {"Title": "Sword"}}},
        ]));
        run(&mut widget, &library, &Refused::new(), &add).unwrap();
        let instance = named(&widget, "First").instance.as_ref().unwrap();
        assert_eq!(instance.widget, card.id);
        assert_eq!(instance.overrides.len(), 1);

        let add = steps(json!([{"add": {"kind": "widget", "widget": "Card"}}]));
        let why = run(&mut card.clone(), &library, &Refused::new(), &add).unwrap_err();
        assert!(why.contains("contain each other"), "{why}");
    }

    #[test]
    fn the_kinds_are_listed_apart_from_their_properties() {
        let all = kinds();
        assert_eq!(all["kinds"].as_array().unwrap().len(), Kind::ALL.len());
        let canvas = kind("canvas").unwrap();
        assert!(canvas["child_slot"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["key"] == "offsets"));
        assert!(kind("unknown").is_err());
    }
}
