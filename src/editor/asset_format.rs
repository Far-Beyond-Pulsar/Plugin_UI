//! The `.widget` file as the editor's `asset_*` tools read, check and write it
//! ([`AssetFormat`]).
//!
//! What a widget can hold is told from the schema's tables ([`crate::model::schema`])
//! and what is wrong with one by [`WidgetAsset::validate`]. Reading a widget is
//! lenient: what does not fit is dropped or repaired. An assistant has to hear of
//! that instead, so [`check`] refuses a text that would not come back as it was given.

use std::path::Path;

use gpui::{App, Context};
use plugin_editor_api::{
    AssetEditor, AssetFile, AssetFormat, AssetProblem, CheckedAsset, EditsAsset, OpenAssetState,
    ProblemLevel,
};
use serde_json::{json, Map, Value as Json};

use super::common::document::{Document, Status};
use crate::library::{Library, WIDGET_EXTENSION};
use crate::model::node::Table;
use crate::model::schema::{Children, PropDef, PropType, COMMON};
use crate::model::validate::WidgetSource;
use crate::model::widget::FORMAT;
use crate::model::{Asset, Color, Kind, Node, Severity, SlotKind, WidgetAsset, WidgetId, MAX_ID};

/// The format, for the plugin to register as `origin`.
pub fn format(origin: &'static str) -> AssetFormat {
    AssetFormat {
        origin,
        extension: WIDGET_EXTENSION,
        title: "Widget",
        summary: "A piece of a game's user interface, such as a menu, a health bar or a dialog: a tree of panels, texts, images and controls, with its parameters and animations.",
        describe,
        check,
        editor: Some(AssetEditor::of::<Document<WidgetAsset>>()),
    }
}

impl EditsAsset for Document<WidgetAsset> {
    fn asset_path(&self) -> Option<&Path> {
        self.path()
    }

    fn asset_state(&self, _cx: &App) -> OpenAssetState {
        if self.is_loading() {
            return OpenAssetState::Reading;
        }
        if let Some(why) = self.unreadable() {
            return OpenAssetState::Unreadable(why.to_owned());
        }
        OpenAssetState::Ready {
            text: self.asset().to_text(),
            saved: !self.is_dirty(),
            save_failed: match self.status() {
                Some(Status::SaveFailed(why)) => Some(why.clone()),
                _ => None,
            },
        }
    }

    fn replace_asset(&mut self, text: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let (widget, _) = WidgetAsset::parse(text)?;
        if !self.can_save() {
            return Err("the widget cannot be saved now".into());
        }
        self.replace("UiEditor.Edit.ChangeLayout", widget, cx);
        self.save(cx);
        Ok(())
    }
}

// ── Describing ──────────────────────────────────────────────────────────────

/// What a property takes, in words.
fn takes(ty: &PropType) -> String {
    match ty {
        PropType::Bool => "true or false".into(),
        PropType::Float { min, max, .. } => format!("a number, {min} to {max}"),
        PropType::Int { min, max } => format!("a whole number, {min} to {max}"),
        PropType::Text { multiline: false } => "a text".into(),
        PropType::Text { multiline: true } => "a text, may have several lines".into(),
        PropType::Color => "a color, #rrggbb or #rrggbbaa".into(),
        PropType::Vec2 => "[x, y]".into(),
        PropType::Insets => "[left, top, right, bottom]".into(),
        PropType::Corners => "[top left, top right, bottom right, bottom left]".into(),
        PropType::Offsets => "[x, y, width, height] from the anchor. On an axis where anchor_min and anchor_max differ, the margins from the two instead: left and right, or top and bottom".into(),
        PropType::Choice(options) => {
            let options: Vec<_> = options.iter().map(|(value, _)| *value).collect();
            format!("one of: {}", options.join(", "))
        }
        PropType::Image => "an image of the project, by its path from the project's folder".into(),
        PropType::Path => "SVG path data".into(),
    }
}

fn properties(defs: &[PropDef]) -> Json {
    let told = defs.iter().map(|def| {
        let mut told = json!({ "takes": takes(&def.ty) });
        if def.optional {
            told["default"] = json!("not set");
        } else {
            told["default"] = def.default.json();
        }
        if !def.tip.is_empty() {
            told["about"] = json!(def.tip);
        }
        (def.key.to_owned(), told)
    });
    Json::Object(told.collect())
}

fn kinds() -> Json {
    let told = Kind::ALL.into_iter().map(|kind| {
        let info = kind.info();
        let mut told = json!({
            "about": info.description,
            "children": match info.children {
                Children::None => "none",
                Children::One => "one",
                Children::Many => "any number",
                Children::Slots => "one for each named slot of the widget it shows, named by the child's `for_slot`",
            },
            // Those after the ones that every kind has.
            "props": properties(info.props.get(COMMON.len()..).unwrap_or_default()),
        });
        if info.slot != SlotKind::None {
            told["slot_of_children"] = json!(info.slot.key());
        }
        (kind.key().to_owned(), told)
    });
    Json::Object(told.collect())
}

fn slots() -> Json {
    let used = Kind::ALL.into_iter().map(|kind| kind.info().slot);
    let used = used.filter(|slot| *slot != SlotKind::None);
    let told: Map<_, _> = used
        .map(|slot| (slot.key().to_owned(), properties(slot.props())))
        .collect();
    Json::Object(told)
}

/// The plugin's main menu, without the id that is its own.
fn example() -> Json {
    let text = include_str!("../../examples_assets/MainMenu.widget");
    let mut example: Json = serde_json::from_str(text).unwrap_or_default();
    if let Some(fields) = example.as_object_mut() {
        fields.remove("id");
    }
    example
}

fn describe() -> String {
    let second = pulsar_keyframes::TICKS_PER_SECOND;
    let told = json!({
        "file": {
            "id": "The widget's UUID, by which levels and other widgets refer to it. Leave it out to keep the one the file has, or to get a new one. Never copy it from another widget.",
            "format": "Written by the engine; may be left out.",
            "design_size": "[width, height] in pixels, the screen the layout is made for. Default: [1920, 1080].",
            "description": "What the widget is for.",
            "root": "Required. The node that fills the widget, usually a canvas. See `node`.",
            "parameters": "Values that whoever uses the widget can set. A list of {id: a number of its own, name, type (required): bool|number|integer|text|color|vec2|margins|choice|image, default, description, targets: [{node: id, prop: a property of the same type that it sets}]}.",
            "animations": format!("Make these with widget_animation_edit. Times in them are in ticks, {second} a second, and keys are sorted by time."),
            "next_node_id, next_param_id, next_animation_id": "Written by the engine; may be left out.",
        },
        "node": {
            "id": "A number of its own in the widget. Keep it when you change a node: parameters and animations name it. Leave it out for a new node.",
            "name": "Unique in the widget.",
            "kind": "Required. One of `kinds`.",
            "props": "What the node looks like and does: properties of its kind and those of `every_kind`. One that is left out has its default.",
            "slot": "Its place in its parent: properties of the slot that the parent's kind gives its children (`slot_of_children`, listed in `slots`).",
            "children": "A list of nodes. Later ones are drawn over earlier ones.",
            "widget": "Only for the kind `widget`: the id of the widget it shows.",
            "overrides": "Only for the kind `widget`: values for that widget's parameters, by parameter id. {\"bind\": id} passes on a parameter of this widget.",
            "for_slot": "Only for a child of a node of the kind `widget`: the named slot it fills.",
            "editor": "{hidden, locked, expanded}: how the editor shows it. The game ignores it.",
            "comment": "Kept, and used by nothing.",
        },
        "every_kind": properties(COMMON),
        "kinds": kinds(),
        "slots": slots(),
        "tools": "Change single nodes of a widget that is open in the editor with widget_edit. See a widget with widget_animation_export and at_rest.",
        "example": example(),
    });
    told.to_string()
}

// ── Checking ────────────────────────────────────────────────────────────────

fn check(at: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let mut given: Json = match text.trim() {
        "" => Json::Null,
        text => serde_json::from_str(text).map_err(|e| format!("It is not valid JSON: {e}."))?,
    };
    // A new file holds nothing yet.
    if given.is_null() {
        given = json!({});
    }
    let fields = given
        .as_object_mut()
        .ok_or("It is no widget: that is a JSON object.")?;
    let format = fields.get("format").and_then(Json::as_u64);
    if let Some(format) = format.filter(|format| *format > u64::from(FORMAT)) {
        return Err(format!(
            "A newer version of the engine wrote it (format {format}; this one knows {FORMAT}), and what only that version knows would be lost."
        ));
    }
    let missing = missing(fields);
    if !missing.is_empty() {
        return Err(format!(
            "It would not be read as it was meant. {}",
            missing.join(" ")
        ));
    }
    let held = engine_fs::virtual_fs::read_to_string(&at.path).ok();
    let mut held_id = None;
    if let Some((held, _)) = held.and_then(|text| WidgetAsset::parse(&text).ok()) {
        held_id = (!held.needs_stamp()).then(|| held.id.clone());
        if let (Some(id), false) = (&held_id, fields.contains_key("id")) {
            fields.insert("id".into(), json!(id));
        }
        // Before it is read: what has no id yet gets one from them.
        keep_counters(fields, &held.to_json());
    }
    let (widget, _) = WidgetAsset::parse(&given.to_string())?;
    let mut lost = Vec::new();
    find_lost(&given, &widget.to_json(), "", &mut lost);
    if !lost.is_empty() {
        return Err(format!("It would lose something. {}", lost.join(" ")));
    }

    let library = match widget.dependencies().is_empty() {
        true => Library::empty(at.project.clone()),
        false => Library::scan(&at.project),
    };
    let mut problems = problems(&widget, &library.with_current(&at.path, &widget));
    problems.extend(id_taken(at, &widget, held_id.as_ref()));
    problems.sort_by_key(|problem| problem.level);
    Ok(CheckedAsset {
        text: widget.to_text(),
        problems,
    })
}

/// The fields that a widget is read without, and then as something that was not
/// meant: without a root, all its nodes are gone.
fn missing(widget: &Map<String, Json>) -> Vec<String> {
    let mut missing = Vec::new();
    // `{}` is a new widget.
    if !widget.is_empty() && !widget.contains_key("root") {
        missing.push("`/root` is missing: the whole tree of nodes.".to_owned());
    }
    let parameters = widget.get("parameters").and_then(Json::as_array);
    for (n, parameter) in parameters.into_iter().flatten().enumerate() {
        if parameter.is_object() && parameter.get("type").is_none() {
            missing.push(format!("`/parameters/{n}/type` is missing."));
        }
    }
    if let Some(root) = widget.get("root") {
        missing_kinds(root, "/root", &mut missing);
    }
    missing
}

fn missing_kinds(node: &Json, at: &str, missing: &mut Vec<String>) {
    if node.is_object() && node.get("kind").is_none() {
        missing.push(format!("`{at}/kind` is missing."));
    }
    let children = node.get("children").and_then(Json::as_array);
    for (n, child) in children.into_iter().flatten().enumerate() {
        missing_kinds(child, &format!("{at}/children/{n}"), missing);
    }
}

/// Raise the counters of ids in `given` to those of `held`, the file as it is:
/// an id that something had is never given out again, or what still names the
/// old one would mean the new one.
fn keep_counters(given: &mut Map<String, Json>, held: &Json) {
    for key in ["next_node_id", "next_param_id", "next_animation_id"] {
        keep_counter(given, held, key);
    }
    let animations = given.get_mut("animations").and_then(Json::as_array_mut);
    for animation in animations.into_iter().flatten() {
        let mut others = held["animations"].as_array().into_iter().flatten();
        let held = others.find(|held| held.get("id") == animation.get("id"));
        if let (Some(animation), Some(held)) = (animation.as_object_mut(), held) {
            keep_counter(animation, held, "next_id");
        }
    }
}

fn keep_counter(given: &mut Map<String, Json>, held: &Json, key: &str) {
    let Some(held) = held.get(key).and_then(Json::as_u64) else {
        return;
    };
    let held = held.min(u64::from(MAX_ID));
    let raise = match given.get(key) {
        None => true,
        // One that is no number is told of later.
        Some(given) => given.as_u64().is_some_and(|given| given < held),
    };
    if raise {
        given.insert(key.to_owned(), json!(held));
    }
}

/// Another file that has the widget's id: then nothing can refer to either.
/// `held` is the id of the file as it is.
fn id_taken(at: &AssetFile, widget: &WidgetAsset, held: Option<&WidgetId>) -> Option<AssetProblem> {
    let here = plugin_editor_api::DocumentId::for_path(&at.path);
    let other = Library::indexed_paths_for_id(&at.project, &widget.id)
        .into_iter()
        .filter(|path| plugin_editor_api::DocumentId::for_path(path) != here)
        // The index can be behind the files.
        .find(|path| {
            let text = engine_fs::virtual_fs::read_to_string(path).ok();
            text.and_then(|text| WidgetAsset::peek_id(&text)).as_ref() == Some(&widget.id)
        })?;
    let other = other.strip_prefix(&at.project).unwrap_or(&other);
    Some(AssetProblem {
        // A copy that has it already can still be changed.
        level: match held == Some(&widget.id) {
            true => ProblemLevel::Warning,
            false => ProblemLevel::Error,
        },
        at: "/id".into(),
        message: format!(
            "{} has the same id, so nothing could refer to either widget. Give this one a UUID of its own.",
            other.display()
        ),
    })
}

/// Whether the engine counts this field up itself, so that it may change.
fn is_counter(holder: &str, key: &str) -> bool {
    match key {
        "format" | "next_node_id" | "next_param_id" | "next_animation_id" => holder.is_empty(),
        "next_id" => holder
            .strip_prefix("/animations/")
            .is_some_and(|rest| !rest.contains('/')),
        _ => false,
    }
}

/// Whether a field that is not written has the value it is read as without it.
fn is_default(holder: &str, key: &str, value: &Json) -> bool {
    match value {
        Json::Null => {
            holder.ends_with("/props")
                || holder.ends_with("/slot")
                || matches!(key, "each" | "tangents" | "for_slot")
        }
        Json::Bool(on) => match key {
            "hidden" | "locked" | "spread" => !on,
            "expanded" => *on,
            _ => false,
        },
        Json::Number(_) => false,
        Json::String(text) => text.is_empty() && matches!(key, "description" | "widget_name"),
        Json::Array(items) => {
            let known = ["children", "parameters", "targets"].contains(&key)
                || ["animations", "tracks", "markers"].contains(&key);
            items.is_empty() && known
        }
        Json::Object(fields) => match key {
            "props" | "slot" | "overrides" => fields.is_empty(),
            "editor" => fields.iter().all(|(key, value)| is_default("", key, value)),
            _ => false,
        },
    }
}

/// Whether `kept` is `given` as this build writes it.
fn is_same(given: &Json, kept: &Json) -> bool {
    if given == kept {
        return true;
    }
    match (given, kept) {
        // Two whole numbers that differ may be ids.
        (Json::Number(given), Json::Number(kept)) if !given.is_f64() && !kept.is_f64() => false,
        (Json::Number(given), Json::Number(kept)) => match (given.as_f64(), kept.as_f64()) {
            (Some(given), Some(kept)) => (given - kept).abs() <= 1e-6 * given.abs().max(1.0),
            _ => false,
        },
        (Json::String(given), Json::String(kept)) => {
            let color = Color::from_hex(given).map(|color| color.to_hex());
            let id = WidgetId::parse(given);
            color.as_ref() == Some(kept) || id.is_some_and(|id| id.as_str() == kept)
        }
        _ => false,
    }
}

/// Say what of `given` is not in `kept`, the same widget as it would be written.
fn find_lost(given: &Json, kept: &Json, at: &str, lost: &mut Vec<String>) {
    match (given, kept) {
        (Json::Object(given), Json::Object(kept)) => {
            for (key, value) in given {
                let here = format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
                if is_counter(at, key) {
                    if value.as_u64().is_none_or(|n| n > u64::from(MAX_ID)) {
                        lost.push(format!("`{here}` is no whole number from 0 to {MAX_ID}."));
                    }
                    continue;
                }
                match kept.get(key) {
                    Some(kept) => find_lost(value, kept, &here, lost),
                    None if is_default(at, key, value) => {}
                    None => lost.push(format!(
                        "`{here}` is no field this build knows there, or {value} does not fit it."
                    )),
                }
            }
        }
        (Json::Array(given), Json::Array(kept)) if given.len() == kept.len() => {
            for (n, (given, kept)) in given.iter().zip(kept).enumerate() {
                find_lost(given, kept, &format!("{at}/{n}"), lost);
            }
        }
        (Json::Array(given), Json::Array(kept)) => lost.push(format!(
            "Of the {} entries of `{at}`, only {} can be read.",
            given.len(),
            kept.len()
        )),
        _ if is_same(given, kept) => {}
        _ => lost.push(format!("`{at}` cannot be {given}; it would become {kept}.")),
    }
}

/// `value` as the property `def` stores it, or why it cannot hold it.
pub(super) fn fit(def: &PropDef, value: &Json) -> Result<Json, String> {
    let takes = || format!("`{}` takes {}, not {value}", def.key, takes(&def.ty));
    let fitting = def.ty.coerce(value).ok_or_else(takes)?;
    let (min, max) = match def.ty {
        PropType::Float { min, max, .. } => (min, max),
        PropType::Int { min, max } => (min as f32, max as f32),
        _ => return Ok(fitting),
    };
    match fitting.as_f64() {
        Some(number) if !(min..=max).contains(&(number as f32)) => Err(takes()),
        _ => Ok(fitting),
    }
}

/// What is wrong with `widget`: what its own check finds, and what is in it that
/// this build does nothing with.
pub(super) fn problems(widget: &WidgetAsset, library: &dyn WidgetSource) -> Vec<AssetProblem> {
    let found = widget.validate(library).into_iter().map(|issue| {
        let level = match issue.severity {
            Severity::Error => ProblemLevel::Error,
            Severity::Warning => ProblemLevel::Warning,
            Severity::Info => ProblemLevel::Note,
        };
        match issue.node {
            Some(node) => AssetProblem {
                level,
                at: node.to_string(),
                message: format!("{}: {}", issue.subject, issue.message),
            },
            None => AssetProblem {
                level,
                at: issue.subject,
                message: issue.message,
            },
        }
    });
    let mut problems: Vec<_> = found.collect();
    problems.extend(widget.unknown_fields().map(|key| AssetProblem {
        level: ProblemLevel::Warning,
        at: format!("/{key}"),
        message: format!(
            "This build knows no field `{key}` of a widget. It is kept, and used by nothing."
        ),
    }));
    find_unused(&widget.root, SlotKind::None, &mut problems);
    problems.sort_by_key(|problem| problem.level);
    problems
}

/// What `node`, which is in a slot of the kind `slot`, and those under it hold
/// that this build does not know, or that is beyond a property's limits.
fn find_unused(node: &Node, slot: SlotKind, problems: &mut Vec<AssetProblem>) {
    let mut warn = |message: String| {
        problems.push(AssetProblem {
            level: ProblemLevel::Warning,
            at: node.id.to_string(),
            message: format!("{}: {message}", node.name),
        });
    };
    // Nothing is known of a kind that a newer version made.
    if node.kind != Kind::Unknown {
        let places = [
            ("props", &node.props, Table::Kind(node.info())),
            ("slot", &node.slot, Table::Slot(slot)),
        ];
        for (place, held, table) in places {
            for (key, value) in &held.0 {
                match table.def(key) {
                    Some(def) => {
                        if let Err(why) = fit(def, value) {
                            warn(why);
                        }
                    }
                    None => warn(format!(
                        "this build knows no `{key}` in its `{place}`. It is kept, and used by nothing."
                    )),
                }
            }
        }
        for key in node.extra.keys().filter(|key| *key != "comment") {
            warn(format!(
                "this build knows no field `{key}` of a node. It is kept, and used by nothing."
            ));
        }
    }
    for child in &node.children {
        find_unused(child, node.info().slot, problems);
    }
}

/// `problems` for an answer.
pub(super) fn told(problems: &[AssetProblem]) -> Json {
    let told = problems.iter().map(|problem| {
        let level = match problem.level {
            ProblemLevel::Error => "error",
            ProblemLevel::Warning => "warning",
            ProblemLevel::Note => "note",
        };
        json!({ "level": level, "at": problem.at, "message": problem.message })
    });
    told.collect()
}

#[cfg(test)]
mod tests {
    // Explicit imports: `super::*` would pull in gpui's own `test` macro.
    use super::{check, describe, Document};
    use crate::model::{Asset as _, WidgetAsset};
    use gpui::AppContext as _;
    use plugin_editor_api::{
        AssetFile, CheckedAsset, EditsAsset as _, OpenAssetState, ProblemLevel,
    };
    use serde_json::{json, Value as Json};
    use std::path::Path;

    fn file(project: &Path, name: &str) -> AssetFile {
        AssetFile {
            project: project.to_path_buf(),
            path: project.join(name),
            relative: name.to_owned(),
        }
    }

    fn save(at: &AssetFile, widget: &WidgetAsset) {
        engine_fs::virtual_fs::save_file(&at.path, widget.to_text().as_bytes()).unwrap();
    }

    /// Check `widget` as a file that is not there yet.
    fn checked(widget: &Json) -> Result<CheckedAsset, String> {
        let project = tempfile::tempdir().unwrap();
        check(&file(project.path(), "Menu.widget"), &widget.to_string())
    }

    fn with_text(props: Json) -> Json {
        json!({ "root": { "id": 1, "name": "Root", "kind": "canvas", "children": [
            { "id": 2, "name": "Title", "kind": "text", "props": props },
        ] } })
    }

    #[test]
    fn the_example_of_the_description_works() {
        let told: Json = serde_json::from_str(&describe()).unwrap();
        let checked = checked(&told["example"]).unwrap();
        assert!(checked.works());
        let bad = checked.problems.iter();
        let bad: Vec<_> = bad
            .filter(|problem| problem.level != plugin_editor_api::ProblemLevel::Note)
            .collect();
        assert!(bad.is_empty(), "{bad:?}");
        let kept: Json = serde_json::from_str(&checked.text).unwrap();
        let comment = &kept["root"]["comment"];
        assert_eq!(comment, &told["example"]["root"]["comment"]);
    }

    #[test]
    fn the_description_has_every_kind_with_its_properties_and_slots() {
        let told: Json = serde_json::from_str(&describe()).unwrap();
        for kind in crate::model::Kind::ALL {
            let one = &told["kinds"][kind.key()];
            assert!(one.is_object(), "{}", kind.key());
            for def in &kind.info().props {
                let known = [&one["props"], &told["every_kind"]];
                assert!(known.iter().any(|props| props.get(def.key).is_some()));
            }
            if let Some(slot) = one["slot_of_children"].as_str() {
                assert!(told["slots"][slot].is_object(), "{slot}");
            }
        }
        let justify = &told["kinds"]["text"]["props"]["justify"];
        assert_eq!(justify["takes"], "one of: left, center, right");
    }

    #[test]
    fn a_new_file_is_a_widget_with_an_id() {
        let project = tempfile::tempdir().unwrap();
        let checked = check(&file(project.path(), "Menu.widget"), "").unwrap();
        assert!(checked.works());
        assert!(WidgetAsset::peek_id(&checked.text).is_some());
    }

    #[test]
    fn a_text_without_an_id_keeps_the_one_of_the_file() {
        let project = tempfile::tempdir().unwrap();
        let held = WidgetAsset::new();
        let at = file(project.path(), "Menu.widget");
        save(&at, &held);
        let text = with_text(json!({ "text": "Hi" })).to_string();
        let checked = check(&at, &text).unwrap();
        assert_eq!(WidgetAsset::peek_id(&checked.text), Some(held.id));
    }

    /// A project with the widget `Menu`, a copy of it with the same id, and
    /// `Card` with its own; the text of the first.
    fn project_with_a_copy() -> (tempfile::TempDir, [AssetFile; 3], Json) {
        let project = tempfile::tempdir().unwrap();
        // The index tells files by the paths the disk has.
        let root = engine_fs::virtual_fs::canonicalize(project.path()).unwrap();
        let files = ["Menu.widget", "Copy.widget", "Card.widget"].map(|name| file(&root, name));
        let menu = WidgetAsset::new();
        save(&files[0], &menu);
        save(&files[1], &menu);
        save(&files[2], &WidgetAsset::new());
        // Puts the ids in the index, as an open editor does.
        crate::library::Library::scan(&root);
        (project, files, menu.to_json())
    }

    fn about_the_id(checked: &CheckedAsset) -> Vec<ProblemLevel> {
        let about = checked.problems.iter().filter(|p| p.at == "/id");
        about.map(|p| p.level).collect()
    }

    #[test]
    fn a_copied_widget_can_still_be_changed() {
        let (_project, [menu, copy, _], mut text) = project_with_a_copy();
        text["description"] = json!("Changed");
        let mut without = text.clone();
        without.as_object_mut().unwrap().remove("id");
        for at in [&menu, &copy] {
            for text in [&text, &without] {
                let checked = check(at, &text.to_string()).unwrap();
                assert!(checked.works(), "{:?}", checked.problems);
                assert_eq!(about_the_id(&checked), [ProblemLevel::Warning]);
            }
        }
        text["id"] = json!(crate::model::WidgetId::new());
        let checked = check(&copy, &text.to_string()).unwrap();
        assert!(checked.works());
        assert!(about_the_id(&checked).is_empty(), "it has its own now");
    }

    #[test]
    fn an_id_that_another_file_has_is_not_taken_over() {
        let (project, [_, _, card], text) = project_with_a_copy();
        let new = file(project.path(), "New.widget");
        for at in [&card, &new] {
            let checked = check(at, &text.to_string()).unwrap();
            assert!(!checked.works());
            assert_eq!(about_the_id(&checked), [ProblemLevel::Error]);
        }
    }

    #[test]
    fn what_would_be_lost_is_refused_with_the_place() {
        let refused = |widget: Json| checked(&widget).unwrap_err();
        let project = tempfile::tempdir().unwrap();
        let at = file(project.path(), "Menu.widget");
        assert!(check(&at, "{ nope").unwrap_err().contains("JSON"));
        assert!(check(&at, "[1]").is_err());
        assert!(refused(json!({ "format": 99 })).contains("newer version"));

        let why = refused(with_text(json!({ "justify": "sideways" })));
        assert!(why.contains("/root/children/0/props"), "{why}");
        assert!(why.contains("justify"), "{why}");
        let why = refused(with_text(json!({ "font_size": "huge" })));
        assert!(why.contains("huge"), "{why}");

        let mut widget = with_text(json!({}));
        widget["parameters"] = json!([
            { "id": 1, "name": "Title", "type": "text", "default": "Hi", "since": 5,
              "targets": [ { "node": 9, "prop": "text" } ] },
        ]);
        let why = refused(widget);
        assert!(why.contains("/parameters/0/since"), "{why}");
        assert!(why.contains("/parameters/0/targets"), "{why}");

        let mut widget = with_text(json!({}));
        widget["root"]["children"][0]["id"] = json!(1);
        assert!(refused(widget).contains("/root/children/0/id"));
        let mut widget = with_text(json!({}));
        widget["animations"] = json!([{ "name": "Show" }]);
        assert!(refused(widget).contains("/animations"));
    }

    #[test]
    fn a_widget_without_what_it_needs_is_refused() {
        let project = tempfile::tempdir().unwrap();
        let at = file(project.path(), "Menu.widget");
        save(&at, &WidgetAsset::new());
        let why = check(&at, r#"{ "description": "The menu" }"#).unwrap_err();
        assert!(why.contains("/root"), "{why}");
        for new in ["", "null", "{}"] {
            assert!(check(&at, new).unwrap().works(), "{new:?} is a new widget");
        }

        let mut widget = with_text(json!({}));
        widget["parameters"] = json!([{ "id": 1, "name": "Title", "default": "Hi" }]);
        let text = widget["root"]["children"][0].as_object_mut().unwrap();
        text.remove("kind");
        let why = checked(&widget).unwrap_err();
        assert!(why.contains("/root/children/0/kind"), "{why}");
        assert!(why.contains("/parameters/0/type"), "{why}");
    }

    #[test]
    fn an_id_that_was_used_is_not_given_out_again() {
        let project = tempfile::tempdir().unwrap();
        let at = file(project.path(), "Menu.widget");
        let mut held = with_text(json!({}));
        held["next_node_id"] = json!(8);
        held["next_param_id"] = json!(5);
        let (mut held, _) = WidgetAsset::parse(&held.to_string()).unwrap();
        let animation = held.add_animation("Show");
        held.animation_mut(animation).unwrap().add_marker(0, "Go");
        held.remove_animation(animation);
        let animation = held.add_animation("Show");
        held.animation_mut(animation).unwrap().add_marker(0, "Go");
        save(&at, &held);
        let held = held.to_json();

        // Without the counters, and with new things that have no id yet.
        let mut widget = with_text(json!({}));
        let text = widget["root"]["children"][0].as_object_mut().unwrap();
        text.remove("id");
        widget["parameters"] = json!([{ "name": "Title", "type": "text" }]);
        widget["animations"] = held["animations"].clone();
        let show = widget["animations"][0].as_object_mut().unwrap();
        show.remove("next_id");
        show.remove("markers");
        let checked = check(&at, &widget.to_string()).unwrap();
        let kept: Json = serde_json::from_str(&checked.text).unwrap();
        assert_eq!(kept["root"]["children"][0]["id"], 8);
        assert_eq!(kept["next_node_id"], 9);
        assert_eq!(kept["parameters"][0]["id"], 5);
        assert_eq!(kept["next_param_id"], 6);
        assert_eq!(kept["next_animation_id"], held["next_animation_id"]);
        let next = &held["animations"][0]["next_id"];
        assert_eq!(&kept["animations"][0]["next_id"], next);
    }

    #[test]
    fn numbers_that_do_not_fit_are_refused() {
        for id in [json!(u32::MAX), json!(4_294_967_297_u64)] {
            for key in ["next_node_id", "next_param_id", "next_animation_id"] {
                let mut widget = with_text(json!({}));
                widget[key] = id.clone();
                assert!(checked(&widget).unwrap_err().contains(key));
            }
            let mut widget = with_text(json!({}));
            widget["root"]["children"][0]["id"] = id.clone();
            let why = checked(&widget).unwrap_err();
            assert!(why.contains("/root/children/0/id"), "{why}");
            let mut widget = with_text(json!({}));
            widget["parameters"] = json!([{ "id": id, "name": "Title", "type": "text" }]);
            let why = checked(&widget).unwrap_err();
            assert!(why.contains("/parameters/0/id"), "{why}");
        }
        // Two with one id, of which the second would get the next.
        let mut widget = with_text(json!({}));
        widget["root"]["id"] = json!(3_000_000);
        widget["root"]["children"][0]["id"] = json!(3_000_000);
        assert!(checked(&widget).is_err());
        assert!(checked(&with_text(json!({ "font_size": 1e40 }))).is_err());
    }

    #[test]
    fn a_known_field_that_holds_its_default_may_be_given() {
        let mut widget = with_text(json!({ "font_size": 16, "color": "#FFF", "number": null }));
        widget["description"] = json!("");
        widget["parameters"] = json!([]);
        widget["next_node_id"] = json!(1);
        widget["next_param_id"] = json!(1);
        let text = &mut widget["root"]["children"][0];
        text["children"] = json!([]);
        text["slot"] = json!({});
        text["editor"] = json!({ "hidden": false, "expanded": true });
        let checked = checked(&widget).unwrap();
        assert!(checked.works(), "{:?}", checked.problems);
    }

    #[test]
    fn unknown_fields_are_kept_and_told() {
        let mut widget = with_text(json!({ "colour": "red", "font_size": 4000 }));
        widget["future"] = json!({ "a": 1 });
        widget["root"]["children"][0]["later"] = json!([1, null]);
        let checked = checked(&widget).unwrap();
        assert!(checked.works());
        let kept: Json = serde_json::from_str(&checked.text).unwrap();
        assert_eq!(kept["future"], json!({ "a": 1 }));
        let text = &kept["root"]["children"][0];
        assert_eq!(text["later"], json!([1, null]));
        assert_eq!(text["props"]["colour"], "red");
        for name in ["future", "later", "colour", "font_size"] {
            let told = |p: &plugin_editor_api::AssetProblem| p.message.contains(name);
            assert!(checked.problems.iter().any(told), "{name}");
        }
    }

    #[test]
    fn what_the_widget_s_own_check_finds_is_told() {
        let widget = json!({ "root": { "id": 1, "name": "Root", "kind": "button", "children": [
            { "id": 2, "name": "A", "kind": "text" }, { "id": 3, "name": "B", "kind": "text" },
        ] } });
        let checked = checked(&widget).unwrap();
        assert!(!checked.works(), "a button holds one");
        assert_eq!(checked.problems[0].at, "#1");
    }

    #[gpui::test]
    fn replacing_an_open_widget_is_one_undo_step(cx: &mut gpui::TestAppContext) {
        // The file is written on a thread of its own.
        cx.executor().allow_parking();
        let project = tempfile::tempdir().unwrap();
        let at = file(project.path(), "Menu.widget");
        save(&at, &WidgetAsset::new());
        let doc = cx.new(|cx| Document::<WidgetAsset>::open(Some(at.path.clone()), cx));
        let state = |cx: &mut gpui::TestAppContext| doc.read_with(cx, |d, cx| d.asset_state(cx));
        assert_eq!(state(cx), OpenAssetState::Reading);
        cx.run_until_parked();
        let before = doc.read_with(cx, |d, _| d.asset().clone());
        let shown = doc.read_with(cx, |d, _| d.link().revision);
        let text = check(&at, &with_text(json!({ "text": "Hi" })).to_string()).unwrap();
        doc.update(cx, |d, cx| d.replace_asset(&text.text, cx))
            .unwrap();
        ui_common::document_io::wait_for_writes();
        cx.run_until_parked();
        let OpenAssetState::Ready {
            text: held, saved, ..
        } = state(cx)
        else {
            panic!("the widget is open");
        };
        assert_eq!(held, text.text);
        assert!(saved, "it is saved too");
        let now = doc.read_with(cx, |d, _| d.link().revision);
        assert_ne!(now, shown, "a text box being typed in shows it");
        doc.update(cx, |d, cx| d.undo(cx));
        doc.read_with(cx, |d, _| {
            assert_eq!(d.asset().root, before.root);
            assert!(!d.can_undo(), "it was one step");
        });
    }
}
