//! The `fix` step of `widget_edit`: the repairs the Issues panel offers, named
//! by their kind and what they are on.

use serde::Deserialize;
use serde_json::{json, Value as Json};

use super::super::commands;
use super::nodes::{node, Ref};
use crate::library::Library;
use crate::model::validate::WidgetFix;
use crate::model::{Issue, NodeId, ParamId, WidgetAsset};

/// How many repairs one step does at most. A repair can bring up another.
const MOST: usize = 1000;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Wanted {
    /// A kind of repair, or `all`.
    kind: String,
    node: Option<Ref>,
    param: Option<Ref>,
    animation: Option<String>,
    /// What the repair does, as a problem's `fix` says; so that it can be
    /// given back whole.
    #[serde(rename = "does")]
    _does: Option<String>,
}

fn kind(fix: &WidgetFix) -> &'static str {
    match fix {
        WidgetFix::RenameNode { .. } => "rename_node",
        WidgetFix::RenameParameter { .. } => "rename_parameter",
        WidgetFix::RemoveTarget { .. } => "remove_target",
        WidgetFix::RemoveOverride { .. } => "remove_override",
        WidgetFix::ResetParameterDefault { .. } => "reset_parameter_default",
        WidgetFix::AssignSlot { .. } => "assign_slot",
        WidgetFix::UpdateNameHint { .. } => "update_name_hint",
        WidgetFix::RemoveTrack { .. } => "remove_track",
        WidgetFix::LengthenAnimation { .. } => "lengthen_animation",
        WidgetFix::NewWidgetId => "new_widget_id",
    }
}

/// The node a repair is on, besides the one its problem is listed on.
fn node_of(fix: &WidgetFix) -> Option<NodeId> {
    match fix {
        WidgetFix::RenameNode { node, .. }
        | WidgetFix::RemoveTarget { node, .. }
        | WidgetFix::RemoveOverride { node, .. }
        | WidgetFix::AssignSlot { node, .. }
        | WidgetFix::UpdateNameHint { node, .. } => Some(*node),
        _ => None,
    }
}

/// The parameter a repair is on. For a removed override it is one of the widget
/// that the instance shows; for all others one of this widget.
fn param_of(fix: &WidgetFix) -> Option<ParamId> {
    match fix {
        WidgetFix::RenameParameter { param, .. }
        | WidgetFix::RemoveTarget { param, .. }
        | WidgetFix::RemoveOverride { param, .. }
        | WidgetFix::ResetParameterDefault { param } => Some(*param),
        _ => None,
    }
}

/// What a `fix` step needs to name this repair.
pub(super) fn describe(widget: &WidgetAsset, fix: &WidgetFix) -> Json {
    let mut told = json!({ "kind": kind(fix), "does": fix.label() });
    if let Some(id) = node_of(fix) {
        told["node"] = json!(id);
    }
    if let Some(id) = param_of(fix) {
        told["param"] = json!(id);
    }
    if let WidgetFix::RemoveTrack { animation, .. }
    | WidgetFix::LengthenAnimation { animation, .. } = fix
    {
        let found = widget.animation(*animation);
        told["animation"] = json!(found.map(|a| &a.name));
    }
    told
}

/// Whether `issue`, with the repair `fix`, is one that `wanted` names.
fn named(widget: &WidgetAsset, wanted: &Wanted, issue: &Issue<WidgetFix>, fix: &WidgetFix) -> bool {
    if kind(fix) != wanted.kind {
        return false;
    }
    if let Some(wanted) = &wanted.node {
        let on = [issue.node, node_of(fix)];
        let found = on.into_iter().flatten().any(|id| match wanted {
            Ref::Id(n) => id.0 == *n,
            // Two nodes may have the name that is to be repaired.
            Ref::Name(name) => {
                widget.node(id).is_some_and(|n| n.name == *name) || node(widget, wanted) == Ok(id)
            }
        });
        if !found {
            return false;
        }
    }
    if let Some(wanted) = &wanted.param {
        let found = param_of(fix).is_some_and(|id| match wanted {
            Ref::Id(n) => id.0 == *n,
            Ref::Name(name) => {
                !matches!(fix, WidgetFix::RemoveOverride { .. })
                    && widget.parameter(id).is_some_and(|p| p.name == *name)
            }
        });
        if !found {
            return false;
        }
    }
    match (&wanted.animation, fix) {
        (None, _) => true,
        (
            Some(wanted),
            WidgetFix::RemoveTrack { animation, .. }
            | WidgetFix::LengthenAnimation { animation, .. },
        ) => widget
            .animation_ref(wanted)
            .is_some_and(|a| a.id == *animation),
        _ => false,
    }
}

/// Do the repairs `wanted` names. A new id is not saved here.
pub(super) fn run(
    widget: &mut WidgetAsset,
    library: &Library,
    wanted: &Wanted,
) -> Result<(), String> {
    let on_something =
        wanted.node.is_some() || wanted.param.is_some() || wanted.animation.is_some();
    match wanted.kind.as_str() {
        "all" if on_something => return Err("`all` takes no node, parameter or animation".into()),
        "all" => {
            commands::fix_all(widget, library);
            return Ok(());
        }
        // Asked for by a banner, not by a problem in the list.
        "new_widget_id" => {
            if library.claimants(&widget.id).len() < 2 {
                return Err("no other file has this widget's id".into());
            }
            widget.regenerate_id();
            return Ok(());
        }
        _ => {}
    }
    let matching = |widget: &WidgetAsset| -> Vec<WidgetFix> {
        widget
            .validate(library)
            .into_iter()
            .filter_map(|issue| {
                let fix = issue.fix.clone()?;
                named(widget, wanted, &issue, &fix).then_some(fix)
            })
            .collect()
    };
    let found = matching(widget);
    if found.is_empty() {
        return Err(
            "no problem offers that repair; widget_inspect lists each problem's `fix`".into(),
        );
    }
    if !on_something && found.len() > 1 {
        return Err(format!(
            "{} problems offer `{}`; say the node, parameter or animation",
            found.len(),
            wanted.kind
        ));
    }
    // One at a time, as each repair can change what the next one should do.
    for _ in 0..MOST {
        let Some(fix) = matching(widget).into_iter().next() else {
            break;
        };
        let before = widget.clone();
        widget.apply_fix(&fix);
        if *widget == before {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::model::{Kind, ValueClass};

    fn library() -> Library {
        Library::empty(PathBuf::from("project"))
    }

    fn wanted(json: Json) -> Wanted {
        serde_json::from_value(json).unwrap()
    }

    fn twice_named() -> WidgetAsset {
        let mut widget = WidgetAsset::new();
        let root = widget.root.id;
        for _ in 0..3 {
            let mut text = widget.new_node(Kind::Text);
            text.name = "Same".into();
            widget.add(root, None, text).unwrap();
        }
        widget
    }

    #[test]
    fn a_repair_is_named_by_its_kind_and_what_it_is_on() {
        let widget = twice_named();
        let refuse = |json: Json| run(&mut widget.clone(), &library(), &wanted(json)).unwrap_err();
        assert!(refuse(json!({"kind": "rename_node"})).contains("say the node"));
        assert!(refuse(json!({"kind": "assign_slot"})).contains("no problem"));
        assert!(refuse(json!({"kind": "all", "node": 1})).contains("takes no"));

        let mut one = widget.clone();
        let second = one.root.children[1].id;
        run(
            &mut one,
            &library(),
            &wanted(json!({"kind": "rename_node", "node": second.0})),
        )
        .unwrap();
        assert_ne!(one.root.children[1].name, "Same");
        assert_eq!(one.root.children[2].name, "Same");

        let mut all = widget.clone();
        run(
            &mut all,
            &library(),
            &wanted(json!({"kind": "rename_node", "node": "Same"})),
        )
        .unwrap();
        let names: std::collections::HashSet<_> =
            all.root.children.iter().map(|c| &c.name).collect();
        assert_eq!(names.len(), 3);

        let mut all = widget.clone();
        run(&mut all, &library(), &wanted(json!({"kind": "all"}))).unwrap();
        assert!(all.validate(&library()).iter().all(|i| i.fix.is_none()));
    }

    #[test]
    fn a_child_of_a_placed_widget_is_given_its_slot() {
        let mut card = WidgetAsset::new();
        let mut slot = card.new_node(Kind::NamedSlot);
        slot.name = "Body".into();
        let root = card.root.id;
        card.add(root, None, slot).unwrap();
        let library = library().with_current(Path::new("project/Card.widget"), &card);
        let mut widget = WidgetAsset::new();
        let instance = widget.new_instance(card.id.clone(), "Card");
        let (root, on) = (widget.root.id, instance.id);
        widget.add(root, None, instance).unwrap();
        let mut text = widget.new_node(Kind::Text);
        text.name = "Inside".into();
        let child = text.id;
        widget.add(on, None, text).unwrap();

        run(
            &mut widget,
            &library,
            &wanted(json!({"kind": "assign_slot", "node": "Inside"})),
        )
        .unwrap();
        assert_eq!(
            widget.node(child).unwrap().for_slot.as_deref(),
            Some("Body")
        );
    }

    #[test]
    fn only_a_copied_file_gets_a_new_id() {
        let widget = WidgetAsset::new();
        let one = library().with_current(Path::new("project/A.widget"), &widget);
        let new_id = wanted(json!({"kind": "new_widget_id"}));
        let mut edited = widget.clone();
        assert!(run(&mut edited, &one, &new_id).is_err());

        let both = one.with_current(Path::new("project/B.widget"), &widget);
        run(&mut edited, &both, &new_id).unwrap();
        assert_ne!(edited.id, widget.id);
    }

    #[test]
    fn a_problem_says_how_to_name_its_repair() {
        let mut widget = WidgetAsset::new();
        let id = widget.add_parameter("Size", ValueClass::Float);
        widget.parameters[0].default = json!("big");
        let issues = widget.validate(&library());
        let fix = issues.iter().find_map(|i| i.fix.as_ref()).unwrap();
        let told = describe(&widget, fix);
        assert_eq!(told["kind"], json!("reset_parameter_default"));
        assert_eq!(told["param"], json!(id));

        // Given back as it was told.
        let step = wanted(told);
        run(&mut widget, &library(), &step).unwrap();
        assert_eq!(
            widget.parameters[0].default,
            ValueClass::Float.default_value()
        );
    }
}
