//! The steps `widget_edit` takes, and what they do to the nodes of a widget.
//!
//! They use the operations the palette, the hierarchy and the details use. All
//! of a call's steps are one edit: one that cannot be done leaves the widget as
//! it was.

use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value as Json};

use super::super::asset_format::fit;
use super::super::commands::{build_node, place, DropSpot};
use crate::library::{Entry, Library};
use crate::model::ops::OpError;
use crate::model::schema::PropDef;
use crate::model::validate::{would_cycle, WidgetSource};
use crate::model::{Kind, NodeId, SlotKind, WidgetAsset, WidgetId};

/// A node, as a step names it.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Named {
    Id(u32),
    /// Its name, when no other node has it.
    Name(String),
}

impl Named {
    fn find(&self, widget: &WidgetAsset) -> Result<NodeId, String> {
        let mut found = Vec::new();
        widget.root.walk(&mut |node| {
            let is_it = match self {
                Self::Id(id) => node.id.0 == *id,
                Self::Name(name) => node.name == *name,
            };
            if is_it {
                found.push(node.id);
            }
        });
        match (found.as_slice(), self) {
            ([only], _) => Ok(*only),
            ([], Self::Id(id)) => Err(format!("no node has the id {id}")),
            ([], Self::Name(name)) => Err(format!("no node is called `{name}`")),
            (several, _) => {
                let ids: Vec<_> = several.iter().map(|id| id.0.to_string()).collect();
                let ids = ids.join(", ");
                Err(format!("several nodes have that name; use an id: {ids}"))
            }
        }
    }
}

/// A node to add, with those under it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct New {
    kind: String,
    /// Of the kind `widget`: the one it shows.
    widget: Option<String>,
    name: Option<String>,
    #[serde(default)]
    props: Map<String, Json>,
    #[serde(default)]
    slot: Map<String, Json>,
    for_slot: Option<String>,
    #[serde(default)]
    overrides: Map<String, Json>,
    /// Left out, those a new node of the kind has: a button has a label.
    children: Option<Vec<New>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Step {
    Add {
        /// The root when left out.
        parent: Option<Named>,
        index: Option<usize>,
        node: New,
    },
    /// The node and those under it.
    Remove { node: Named },
    /// To another place in its parent, or into another one.
    Move {
        node: Named,
        parent: Option<Named>,
        /// Its place among the children afterwards; the end when left out.
        index: Option<usize>,
    },
    /// What is left out stays; null puts a value back to its default.
    Set {
        node: Named,
        name: Option<String>,
        #[serde(default)]
        props: Map<String, Json>,
        #[serde(default)]
        slot: Map<String, Json>,
        /// The inner `None` is null.
        #[serde(default, deserialize_with = "or_null")]
        for_slot: Option<Option<String>>,
        #[serde(default)]
        overrides: Map<String, Json>,
    },
}

/// A field that is there, so that null is not the same as one left out.
fn or_null<'de, D: Deserializer<'de>>(field: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(field).map(Some)
}

/// What a step sets on a node.
struct Values<'a> {
    props: &'a Map<String, Json>,
    slot: &'a Map<String, Json>,
    /// The inner `None` takes it out of its slot.
    for_slot: Option<Option<&'a str>>,
    overrides: &'a Map<String, Json>,
}

/// Do `steps`; the nodes they added. `widget` is only good to keep when all
/// could be done. `library` has the project's widgets.
pub(super) fn run(
    widget: &mut WidgetAsset,
    library: &Library,
    steps: &[Step],
) -> Result<Vec<NodeId>, String> {
    let mut added = Vec::new();
    for (n, step) in steps.iter().enumerate() {
        let made = one(widget, library, step).map_err(|why| format!("step {}: {why}", n + 1))?;
        added.extend(made);
    }
    Ok(added)
}

fn refused(why: OpError) -> String {
    why.to_string()
}

fn one(widget: &mut WidgetAsset, library: &Library, step: &Step) -> Result<Option<NodeId>, String> {
    match step {
        Step::Add {
            parent,
            index,
            node,
        } => {
            let parent = match parent {
                Some(parent) => parent.find(widget)?,
                None => widget.root.id,
            };
            return add(widget, library, parent, *index, node).map(Some);
        }
        Step::Remove { node } => {
            let id = node.find(widget)?;
            widget.remove(id).map_err(refused)?;
        }
        Step::Move {
            node,
            parent,
            index,
        } => {
            let id = node.find(widget)?;
            let old = widget
                .parent_of(id)
                .ok_or_else(|| refused(OpError::IsRoot))?;
            let parent = match parent {
                Some(parent) => parent.find(widget)?,
                None => old,
            };
            // `move_node` counts the places with the node still in its old one.
            let was = widget.index_in_parent(id).filter(|_| parent == old);
            let index = index.map(|index| match was {
                Some(was) if index > was => index.saturating_add(1),
                _ => index,
            });
            widget.move_node(id, parent, index).map_err(refused)?;
        }
        Step::Set {
            node,
            name,
            props,
            slot,
            for_slot,
            overrides,
        } => {
            let id = node.find(widget)?;
            if let Some(name) = name {
                widget.rename(id, name).map_err(refused)?;
            }
            let values = Values {
                props,
                slot,
                for_slot: for_slot.as_ref().map(Option::as_deref),
                overrides,
            };
            set(widget, library, id, &values)?;
        }
    }
    Ok(None)
}

fn add(
    widget: &mut WidgetAsset,
    library: &Library,
    parent: NodeId,
    index: Option<usize>,
    new: &New,
) -> Result<NodeId, String> {
    let kind = Kind::from_key(&new.kind).ok_or_else(|| {
        let kinds: Vec<_> = Kind::ALL.iter().map(|kind| kind.key()).collect();
        let kinds = kinds.join(", ");
        format!("`{}` is no kind of node; there are {kinds}", new.kind)
    })?;
    let mut node = match (kind, &new.widget) {
        (Kind::Instance, Some(wanted)) => {
            let used = project_widget(library, &widget.id, wanted)?;
            widget.new_instance(used.id.clone(), &used.name)
        }
        (Kind::Instance, None) => {
            return Err("a node of the kind `widget` needs `widget`, the one to show".into())
        }
        (_, Some(_)) => return Err("`widget` is only for a node of the kind `widget`".into()),
        (_, None) => build_node(widget, kind),
    };
    if new.children.is_some() {
        node.children.clear();
    }
    if let Some(name) = &new.name {
        node.name = match name.trim() {
            "" => return Err(refused(OpError::BadName)),
            name => name.to_owned(),
        };
    }
    let id = node.id;
    let spot = DropSpot {
        container: parent,
        index,
        at: None,
    };
    place(widget, node, spot).map_err(refused)?;
    // A size that was asked for is not that of the content.
    if new.slot.contains_key("offsets") {
        if let Some(node) = widget.node_mut(id) {
            node.slot.remove("auto_size");
        }
    }
    let values = Values {
        props: &new.props,
        slot: &new.slot,
        for_slot: new.for_slot.as_deref().map(Some),
        overrides: &new.overrides,
    };
    set(widget, library, id, &values)?;
    if new.slot.get("offsets").is_none_or(Json::is_null) {
        fill_stretched(widget, id);
    }
    for child in new.children.iter().flatten() {
        add(widget, library, id, None, child)?;
    }
    Ok(id)
}

/// Take away the margins of the node `id` on the axes on which it stretches with
/// its canvas: the usual place and size of a new node would be read as margins
/// there. On the other axis they stay.
fn fill_stretched(widget: &mut WidgetAsset, id: NodeId) {
    if widget.slot_kind_of(id) != SlotKind::Canvas {
        return;
    }
    let Some(node) = widget.node_mut(id) else {
        return;
    };
    let slot = node.slot_view(SlotKind::Canvas);
    let (min, max) = (slot.vec2("anchor_min"), slot.vec2("anchor_max"));
    let [mut left, mut top, mut right, mut bottom] = slot.quad("offsets");
    let (wide, tall) = (min.x != max.x, min.y != max.y);
    if wide {
        (left, right) = (0.0, 0.0);
    }
    if tall {
        (top, bottom) = (0.0, 0.0);
    }
    if wide || tall {
        let offsets = json!([left, top, right, bottom]);
        node.set_slot(SlotKind::Canvas, "offsets", offsets);
    }
}

/// The widget of the project that `wanted` names, for the widget `this` to show.
fn project_widget<'a>(
    library: &'a Library,
    this: &WidgetId,
    wanted: &str,
) -> Result<&'a Entry, String> {
    let path = wanted.replace('\\', "/");
    let id = WidgetId::parse(wanted);
    let mut found = library.entries();
    found.retain(|entry| {
        let relative = entry.path.strip_prefix(library.root());
        let relative = relative.map(|path| path.to_string_lossy().replace('\\', "/"));
        id.as_ref() == Some(&entry.id)
            || entry.name == wanted
            || relative.is_ok_and(|relative| relative == path)
    });
    let [entry] = found.as_slice() else {
        return Err(format!(
            "{} widgets of the project are `{wanted}`; name one by its path from the project's folder, such as ui/Card.widget",
            found.len()
        ));
    };
    if would_cycle(library, this, &entry.id) {
        return Err(format!(
            "`{wanted}` is this widget or shows it, so it would contain itself"
        ));
    }
    Ok(*entry)
}

/// What to store for `value` in the property `key` of `defs`; `None` puts it
/// back to its default.
fn value_of(
    defs: &[PropDef],
    owner: &str,
    key: &str,
    value: &Json,
) -> Result<Option<Json>, String> {
    let Some(def) = defs.iter().find(|def| def.key == key) else {
        let keys: Vec<_> = defs.iter().map(|def| def.key).collect();
        return Err(match keys.is_empty() {
            true => format!("{owner} has no `{key}`, nor anything else"),
            false => format!("{owner} has no `{key}`; it has {}", keys.join(", ")),
        });
    };
    match value {
        Json::Null => Ok(None),
        value => fit(def, value).map(Some),
    }
}

const GONE: &str = "the node is gone";

fn set(widget: &mut WidgetAsset, library: &Library, id: NodeId, to: &Values) -> Result<(), String> {
    let slot = widget.slot_kind_of(id);
    let info = widget.node(id).ok_or(GONE)?.info();
    for (key, value) in to.props {
        let value = value_of(&info.props, info.label, key, value)?;
        if let Some(parameter) = widget.driver_of(id, key) {
            return Err(format!(
                "`{key}` of node {} is set by the parameter `{}`; change the parameter's default in the file",
                id.0, parameter.name
            ));
        }
        let node = widget.node_mut(id).ok_or(GONE)?;
        match value {
            Some(value) => node.set_prop(key, value),
            None => node.reset_prop(key),
        }
    }
    for (key, value) in to.slot {
        let value = value_of(slot.props(), "its slot in its parent", key, value)?;
        let node = widget.node_mut(id).ok_or(GONE)?;
        match value {
            Some(value) => node.set_slot(slot, key, value),
            None => {
                node.slot.remove(key);
            }
        }
    }
    if let Some(Some(name)) = to.for_slot {
        let parent = widget.parent_of(id).and_then(|parent| widget.node(parent));
        let shown = parent
            .and_then(|parent| parent.instance.as_ref())
            .ok_or("`for_slot` is only for a child of a node of the kind `widget`")?;
        let shown = library.widget(&shown.widget);
        let names = shown.map(|shown| shown.slot_names()).unwrap_or_default();
        if !names.iter().any(|slot| slot == name) {
            let names = names.join(", ");
            return Err(format!(
                "that widget has no slot `{name}`; its named slots: [{names}]"
            ));
        }
    }
    if let Some(name) = to.for_slot {
        widget.node_mut(id).ok_or(GONE)?.for_slot = name.map(str::to_owned);
    }
    if to.overrides.is_empty() {
        return Ok(());
    }
    let node = widget.node_mut(id).ok_or(GONE)?;
    let instance = node
        .instance
        .as_mut()
        .ok_or("`overrides` are only for a node of the kind `widget`")?;
    let shown = library
        .widget(&instance.widget)
        .ok_or("the widget it shows is not in the project")?;
    for (key, value) in to.overrides {
        let parameters = &shown.parameters;
        let parameter = parameters
            .iter()
            .find(|parameter| parameter.name == *key || parameter.id.0.to_string() == *key)
            .ok_or_else(|| {
                let names: Vec<_> = parameters.iter().map(|p| p.name.as_str()).collect();
                let names = names.join(", ");
                format!("that widget has no parameter `{key}`; its parameters: [{names}]")
            })?;
        if value.is_null() {
            instance.overrides.remove(&parameter.id);
            continue;
        }
        let class = parameter.class;
        let value = class
            .coerce(value)
            .ok_or_else(|| format!("`{key}` is of the type {}, not {value}", class.label()))?;
        let value = crate::model::Arg::Value(value);
        instance.overrides.insert(parameter.id, value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::schema::ValueClass;
    use crate::model::Asset as _;
    use std::path::Path;

    fn steps(json: Json) -> Vec<Step> {
        serde_json::from_value(json).unwrap()
    }

    fn no_others() -> Library {
        Library::empty("project".into())
    }

    fn done(widget: &mut WidgetAsset, json: Json) -> Vec<NodeId> {
        run(widget, &no_others(), &steps(json)).unwrap()
    }

    fn menu() -> Json {
        json!([
            { "add": { "node": {
                "kind": "border", "name": "Panel", "props": { "background": "#1b1f2acc" },
                "slot": { "anchor_min": [0.5, 0.5], "anchor_max": [0.5, 0.5],
                          "alignment": [0.5, 0.5], "offsets": [0, 0, 420, 300] },
                "children": [ { "kind": "vertical_box", "name": "Menu", "children": [
                    { "kind": "text", "name": "Title", "props": { "text": "My game", "font_size": 44 } },
                    { "kind": "button", "name": "Quit", "props": { "action": "menu.quit" } },
                ] } ],
            } } },
            { "add": { "parent": "Menu", "index": 1, "node": {
                "kind": "button", "name": "Play", "props": { "action": "menu.play" },
                "slot": { "padding": [0, 0, 0, 12] },
                "children": [ { "kind": "text", "name": "PlayLabel", "props": { "text": "Play" } } ],
            } } },
        ])
    }

    fn names(widget: &WidgetAsset, parent: &str) -> Vec<String> {
        let id = Named::Name(parent.into()).find(widget).unwrap();
        let children = widget.node(id).unwrap().children.iter();
        children.map(|child| child.name.clone()).collect()
    }

    #[test]
    fn a_menu_is_built_from_nothing() {
        let mut widget = WidgetAsset::new();
        let added = done(&mut widget, menu());
        assert_eq!(added.len(), 2);
        assert_eq!(names(&widget, "Root"), ["Panel"]);
        assert_eq!(names(&widget, "Menu"), ["Title", "Play", "Quit"]);
        assert_eq!(names(&widget, "Play"), ["PlayLabel"]);
        assert_eq!(names(&widget, "Quit").len(), 1, "a button has a label");
        let panel = widget.node(added[0]).unwrap();
        let slot = panel.slot_view(crate::model::SlotKind::Canvas);
        assert_eq!(slot.quad("offsets"), [0.0, 0.0, 420.0, 300.0]);
        let found = widget.validate(&no_others());
        assert!(found.is_empty(), "{found:?}");
        let (again, notes) = WidgetAsset::parse(&widget.to_text()).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(again, widget);
    }

    #[test]
    fn a_text_on_a_canvas_has_the_size_that_was_asked_for() {
        let mut widget = WidgetAsset::new();
        let added = done(
            &mut widget,
            json!([
                { "add": { "node": { "kind": "text" } } },
                { "add": { "node": { "kind": "text", "slot": { "offsets": [0, 0, 300, 50] } } } },
            ]),
        );
        let sized = |id: NodeId| {
            let slot = crate::model::SlotKind::Canvas;
            widget.node(id).unwrap().slot_view(slot).bool("auto_size")
        };
        assert_eq!((sized(added[0]), sized(added[1])), (true, false));
    }

    #[test]
    fn a_node_fills_the_axes_it_stretches_on() {
        let mut widget = WidgetAsset::new();
        let mut offsets = |slot: Json| {
            let node = json!({ "kind": "border", "slot": slot });
            let added = done(&mut widget, json!([{ "add": { "node": node } }]));
            let node = widget.node(added[0]).unwrap();
            node.slot_view(SlotKind::Canvas).quad("offsets")
        };
        let [x, y, width, height] = offsets(json!({}));
        assert!(x > 0.0 && y > 0.0 && width > 0.0 && height > 0.0);
        let both = json!({ "anchor_max": [1, 1] });
        assert_eq!(offsets(both), [0.0; 4]);
        let across = json!({ "anchor_max": [1, 0] });
        assert_eq!(offsets(across), [0.0, y, 0.0, height]);
        let down = json!({ "anchor_min": [0.5, 0], "anchor_max": [0.5, 1] });
        assert_eq!(offsets(down), [x, 0.0, width, 0.0]);
        let named = json!({ "anchor_max": [1, 1], "offsets": [8, 8, 8, 8] });
        assert_eq!(offsets(named), [8.0; 4]);
    }

    #[test]
    fn a_moved_node_ends_at_the_index() {
        let mut widget = WidgetAsset::new();
        done(&mut widget, menu());
        for (index, order) in [
            (2, ["Play", "Quit", "Title"]),
            (1, ["Play", "Title", "Quit"]),
            (1, ["Play", "Title", "Quit"]),
            (0, ["Title", "Play", "Quit"]),
        ] {
            done(
                &mut widget,
                json!([{ "move": { "node": "Title", "index": index } }]),
            );
            assert_eq!(names(&widget, "Menu"), order);
        }
        done(
            &mut widget,
            json!([{ "move": { "node": "Title", "parent": "Root", "index": 0 } }]),
        );
        assert_eq!(names(&widget, "Root"), ["Title", "Panel"]);
    }

    #[test]
    fn a_node_is_changed_put_back_and_removed() {
        let mut widget = WidgetAsset::new();
        done(&mut widget, menu());
        let title = Named::Name("Title".into()).find(&widget).unwrap();
        let odd = widget.node_mut(title).unwrap();
        odd.extra.insert("later".into(), json!({ "a": 1 }));
        done(
            &mut widget,
            json!([{ "set": { "node": title, "name": "Heading",
                "props": { "color": "#FF0000", "font_size": null }, "slot": { "h_align": "center" } } }]),
        );
        let node = widget.node(title).unwrap().to_json();
        assert_eq!(node["name"], "Heading");
        assert_eq!(
            node["props"],
            json!({ "text": "My game", "color": "#ff0000" })
        );
        assert_eq!(node["slot"], json!({ "h_align": "center" }));
        assert_eq!(node["later"], json!({ "a": 1 }), "unknown fields survive");
        done(&mut widget, json!([{ "remove": { "node": "Heading" } }]));
        assert_eq!(names(&widget, "Menu"), ["Play", "Quit"]);
    }

    #[test]
    fn what_cannot_be_done_says_why() {
        let mut widget = WidgetAsset::new();
        done(&mut widget, menu());
        let play = Named::Name("Play".into()).find(&widget).unwrap();
        let parameter = widget.add_parameter("Action", ValueClass::Text);
        widget.link_parameter(parameter, play, "action").unwrap();
        let wrong = |json: Json| run(&mut widget.clone(), &no_others(), &steps(json)).unwrap_err();
        let set = |props: Json| wrong(json!([{ "set": { "node": "Title", "props": props } }]));
        assert!(set(json!({ "colour": "red" })).contains("letter_spacing"));
        assert!(set(json!({ "color": "red" })).contains("#rrggbb"));
        assert!(set(json!({ "font_size": 4000 })).contains("4 to 512"));
        assert!(set(json!({ "justify": "middle" })).contains("center"));
        assert!(set(json!({ "font_size": 1e40 })).contains("4 to 512"));
        let large = json!([{ "set": { "node": "Panel", "slot": { "offsets": [0, 0, 1e40, 1] } } }]);
        assert!(wrong(large).contains("offsets"));
        let driven = json!([{ "set": { "node": play, "props": { "action": "x" } } }]);
        assert!(wrong(driven).contains("parameter `Action`"));
        let slot = json!([{ "set": { "node": "Title", "slot": { "offsets": [0, 0, 1, 1] } } }]);
        assert!(wrong(slot).contains("size_rule"));

        let add = |parent: &str, node: Json| {
            wrong(json!([
                { "set": { "node": "Title" } },
                { "add": { "parent": parent, "node": node } },
            ]))
        };
        let why = add("Play", json!({ "kind": "text" }));
        assert!(why.starts_with("step 2") && why.contains("only one"));
        assert!(add("Root", json!({ "kind": "label" })).contains("vertical_box"));
        assert!(add("Nobody", json!({ "kind": "text" })).contains("Nobody"));
        assert!(wrong(json!([{ "remove": { "node": "Root" } }])).contains("root"));
        let inside = json!([{ "move": { "node": "Panel", "parent": "Menu" } }]);
        assert!(wrong(inside).contains("inside itself"));
        // A name that is not known is refused, not left out in silence.
        let odd = json!([{ "set": { "node": 1, "color": "#ffffff" } }]);
        assert!(serde_json::from_value::<Vec<Step>>(odd).is_err());
    }

    #[test]
    fn another_widget_is_shown_with_its_values_and_slots() {
        let mut card = WidgetAsset::new();
        done(
            &mut card,
            json!([{ "add": { "node": { "kind": "named_slot", "name": "Body" } } }]),
        );
        card.add_parameter("Title", ValueClass::Text);
        card.add_parameter("Size", ValueClass::Float);
        card.add_parameter("Count", ValueClass::Int);
        let library = no_others().with_current(Path::new("project/ui/Card.widget"), &card);
        let mut widget = WidgetAsset::new();
        let node = json!({ "kind": "widget", "widget": "ui/Card.widget",
            "overrides": { "Title": "Sword" },
            "children": [ { "kind": "text", "for_slot": "Body" } ] });
        let added = run(
            &mut widget,
            &library,
            &steps(json!([{ "add": { "node": node } }])),
        );
        let shown = widget.node(added.unwrap()[0]).unwrap();
        assert_eq!(shown.instance.as_ref().unwrap().widget, card.id);
        assert_eq!(shown.to_json()["overrides"], json!({ "1": "Sword" }));
        assert_eq!(shown.children[0].for_slot.as_deref(), Some("Body"));

        let (shown, child) = (shown.id, shown.children[0].id);
        for (name, large) in [("Size", 1e40), ("Count", 1e30)] {
            let large = json!([{ "set": { "node": shown, "overrides": { name: large } } }]);
            let why = run(&mut widget, &library, &steps(large)).unwrap_err();
            assert!(why.contains(name), "{why}");
        }
        for (step, slot) in [
            (json!({ "node": child }), Some("Body")),
            (json!({ "node": child, "for_slot": null }), None),
            (json!({ "node": child, "for_slot": "Body" }), Some("Body")),
        ] {
            run(&mut widget, &library, &steps(json!([{ "set": step }]))).unwrap();
            assert_eq!(widget.node(child).unwrap().for_slot.as_deref(), slot);
        }

        let own = json!([{ "add": { "node": { "kind": "widget", "widget": "Card" } } }]);
        let why = run(&mut card, &library, &steps(own)).unwrap_err();
        assert!(why.contains("contain itself"), "{why}");
        let none = json!([{ "add": { "node": { "kind": "widget", "widget": "Sword" } } }]);
        assert!(run(&mut widget, &library, &steps(none)).is_err());
    }
}
