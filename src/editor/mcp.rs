//! The widget editor as MCP tools, `widget_*`: a widget's nodes and animations
//! made, read and drawn by an assistant.
//!
//! A tool acts on an open [`WidgetEditor`] through the operations its panels
//! use, so a change is one step of the same undo history and is shown at once.
//! No tool edits a file behind an open editor's back.

mod nodes;
mod steps;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, Context, Entity, Global, WeakEntity};
use plugin_editor_api::live_call::{self, NoReply};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value as Json};

use super::asset_format;
use super::commands::Ctx;
use super::common::document::Status as SaveStatus;
use super::export::{Format, Settings, EXPORTS, MAX_SIDE};
use super::WidgetEditor;
use crate::model::{Animation, AnimationId, Color, Node, NodeId, WidgetAsset};

/// How long a call waits for the UI thread, and for the widget to be saved.
const UI_WAIT: Duration = Duration::from_secs(30);
/// How often a save or an export that is waited for is looked at.
const LOOK: Duration = Duration::from_millis(100);
/// The largest picture handed to the caller with the answer.
const MAX_IMAGE: u64 = 4 * 1024 * 1024;

// ── Open editors ────────────────────────────────────────────────────────────

/// The widget editors opened so far, newest last.
#[derive(Default)]
struct Opened(Vec<WeakEntity<WidgetEditor>>);

impl Global for Opened {}

pub(super) fn opened(editor: &Entity<WidgetEditor>, cx: &mut Context<WidgetEditor>) {
    let opened = cx.default_global::<Opened>();
    opened.0.retain(|editor| editor.upgrade().is_some());
    opened.0.push(editor.downgrade());
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// The open widget that `wanted` names, or the only one open.
fn pick(wanted: Option<&str>, cx: &mut App) -> Result<Ctx, String> {
    let editors = cx.default_global::<Opened>().0.clone();
    let mut open: Vec<(PathBuf, Ctx)> = editors
        .iter()
        .filter_map(|editor| {
            let ctx = editor.upgrade()?.read(cx).ctx.clone();
            let path = ctx.doc.read(cx).path()?.to_path_buf();
            Some((path, ctx))
        })
        .collect();
    if let Some(wanted) = wanted {
        let wanted = slashed(Path::new(wanted));
        open.retain(|(path, _)| {
            let path = slashed(path);
            path == wanted || path.ends_with(&format!("/{wanted}"))
        });
    }
    // One file in two windows is one thing to a caller.
    let mut paths: Vec<_> = open.iter().map(|(path, _)| path.clone()).collect();
    paths.sort();
    paths.dedup();
    let ctx = match (paths.len(), open.pop()) {
        (1, Some((_, ctx))) => ctx,
        (0, _) => return Err("no such widget is open; open its file with editor_open_file".into()),
        _ => {
            let paths: Vec<_> = paths.iter().map(|p| p.display().to_string()).collect();
            let paths = paths.join(", ");
            return Err(format!("several widgets are open, pass `widget`: {paths}"));
        }
    };
    match ctx.doc.read(cx).can_save() {
        true => Ok(ctx),
        false => Err("the widget is still opening, or its file cannot be read".into()),
    }
}

/// The animation `wanted` names, or the one open in the Timeline.
fn animation<'a>(ctx: &Ctx, wanted: Option<&str>, cx: &'a App) -> Result<&'a Animation, String> {
    let widget = ctx.widget(cx);
    match wanted {
        Some(wanted) => widget
            .animation_ref(wanted)
            .ok_or_else(|| format!("the widget has no animation `{wanted}`")),
        None => ctx
            .animation(cx)
            .ok_or_else(|| "the widget has no animations".into()),
    }
}

// ── Calls ───────────────────────────────────────────────────────────────────

/// Read the arguments, refusing one that is not known.
fn parse<T: DeserializeOwned>(arguments: &str) -> Result<T, String> {
    let arguments = match arguments.trim() {
        "" => "{}",
        given => given,
    };
    serde_json::from_str(arguments).map_err(|e| format!("the arguments do not fit: {e}"))
}

/// Do `work` on the UI thread. When it does not get to it in time the work is
/// withdrawn, so that a caller who tries again does not do it twice.
fn on_ui<R: Send + 'static>(
    work: impl FnOnce(&mut App) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    let (request, reply) = live_call::call();
    let asked = ui_common::ui_call::call(UI_WAIT, move |cx| {
        if let Some(reply) = request.take() {
            reply.send(work(cx));
        }
    });
    // It has been waited for already.
    let reply = reply.wait_until(Instant::now());
    reply.map_err(|none| match (none, asked) {
        (NoReply::Closed, Err(why)) => why,
        (none, _) => none.explain("The widget editor"),
    })?
}

fn answer(done: Result<Json, String>) -> ToolResult {
    match done {
        Ok(told) => ToolResult::json(&told),
        Err(why) => ToolResult::error(why),
    }
}

// ── widget_inspect ──────────────────────────────────────────────────────────

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Inspect {
    widget: Option<String>,
    node: Option<u32>,
    animation: Option<String>,
}

fn tree(node: &Node) -> Json {
    let mut told = json!({ "id": node.id, "name": node.name, "kind": node.info().label });
    if !node.children.is_empty() {
        told["children"] = node.children.iter().map(tree).collect();
    }
    told
}

fn inspect(args: &Inspect, cx: &mut App) -> Result<Json, String> {
    let ctx = pick(args.widget.as_deref(), cx)?;
    let widget = ctx.widget(cx);
    if let Some(node) = args.node {
        let mut told = steps::animatable(widget, NodeId(node))?;
        let mut stored = widget.node(NodeId(node)).map(Node::to_json);
        if let Some(stored) = stored.as_mut().and_then(Json::as_object_mut) {
            stored.remove("children");
        }
        told["stored"] = json!(stored);
        return Ok(told);
    }
    if let Some(wanted) = &args.animation {
        let animation = animation(&ctx, Some(wanted), cx)?;
        return Ok(steps::describe(widget, animation));
    }
    let doc = ctx.doc.read(cx);
    let parameters = widget.parameters.iter().map(
        |p| json!({ "id": p.id, "name": p.name, "type": p.class.label(), "default": p.default }),
    );
    Ok(json!({
        "file": doc.path(),
        "unsaved": doc.is_dirty(),
        "design_size": [widget.design_size.x, widget.design_size.y],
        "nodes": tree(&widget.root),
        "params": parameters.collect::<Vec<_>>(),
        "animations": widget.animations.iter().map(steps::summary).collect::<Vec<_>>(),
    }))
}

/// Put `edited` in place of the open widget, as one undo step; whether it is
/// another.
fn put(ctx: &Ctx, label: &'static str, edited: WidgetAsset, cx: &mut App) -> bool {
    ctx.doc.update(cx, |doc, cx| doc.replace(label, edited, cx))
}

// ── widget_edit ─────────────────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeEdit {
    widget: Option<String>,
    steps: Vec<nodes::Step>,
}

fn edit_nodes(args: &NodeEdit, cx: &mut App) -> Result<Json, String> {
    let ctx = pick(args.widget.as_deref(), cx)?;
    let mut edited: WidgetAsset = ctx.widget(cx).clone();
    let added = nodes::run(&mut edited, &ctx.library_now(cx), &args.steps)?;
    let changed = put(&ctx, "UiEditor.Edit.ChangeLayout", edited, cx);
    let widget = ctx.widget(cx);
    // A later step may have removed one.
    let added = added.into_iter().filter_map(|id| widget.node(id)).map(tree);
    Ok(json!({
        "changed": changed,
        "added": added.collect::<Vec<_>>(),
        "problems": asset_format::told(&asset_format::problems(widget, &ctx.library_now(cx))),
    }))
}

// ── widget_animation_edit ───────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    widget: Option<String>,
    animation: Option<String>,
    steps: Vec<steps::Step>,
}

fn edit(args: &Edit, cx: &mut App) -> Result<Json, String> {
    let ctx = pick(args.widget.as_deref(), cx)?;
    let on = match &args.animation {
        Some(wanted) => Some(animation(&ctx, Some(wanted), cx)?.id),
        None => None,
    };
    let mut edited: WidgetAsset = ctx.widget(cx).clone();
    let left = steps::run(&mut edited, on, &args.steps)?;
    let changed = put(&ctx, "UiEditor.Edit.AnimationSetting", edited, cx);
    let widget = ctx.widget(cx);
    let left = left.and_then(|id| widget.animation(id));
    Ok(json!({
        "changed": changed,
        "animation": left.map(|animation| steps::describe(widget, animation)),
    }))
}

// ── widget_animation_sample ─────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    widget: Option<String>,
    animation: Option<String>,
    seconds: Vec<f64>,
    #[serde(default)]
    show: bool,
}

fn sample(args: &Sample, cx: &mut App) -> Result<Json, String> {
    let ctx = pick(args.widget.as_deref(), cx)?;
    let animation = animation(&ctx, args.animation.as_deref(), cx)?;
    let (id, length) = (animation.id, super::motion::span(animation).0);
    let widget = ctx.widget(cx);
    let at = args.seconds.iter();
    let told: Vec<_> = at.map(|t| steps::sample(widget, animation, *t)).collect();
    if let (true, Some(last)) = (args.show, args.seconds.last()) {
        ctx.motion.update(cx, |motion, cx| {
            motion.choose(id);
            motion.seek(*last as f32, length);
            cx.notify();
        });
    }
    Ok(json!(told))
}

// ── widget_animation_export ─────────────────────────────────────────────────

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    #[default]
    Start,
    Status,
    Cancel,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Export {
    action: Action,
    widget: Option<String>,
    animation: Option<String>,
    at_rest: bool,
    path: Option<PathBuf>,
    format: Option<Format>,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    from: Option<f64>,
    to: Option<f64>,
    background: Option<String>,
    overwrite: bool,
    wait_seconds: Option<u64>,
}

impl Export {
    /// Whether to draw the widget as it is without an animation: that was asked
    /// for, or it has none.
    fn is_at_rest(&self, widget: &WidgetAsset) -> Result<bool, String> {
        if self.at_rest && self.animation.is_some() {
            return Err("pass `animation` or `at_rest`, not both".into());
        }
        Ok(self.at_rest || (self.animation.is_none() && widget.animations.is_empty()))
    }

    /// `animation` is `None` for the widget at rest.
    fn settings(
        &self,
        widget: &WidgetAsset,
        animation: Option<&Animation>,
    ) -> Result<Settings, String> {
        let mut settings = match animation {
            Some(animation) => Settings::new(widget, animation),
            None => Settings::at_rest(widget),
        };
        settings.format = self.format.unwrap_or(settings.format);
        if animation.is_none() && settings.format != Format::Still {
            return Err("a widget without an animation is drawn as a still only".into());
        }
        settings.width = self.width.unwrap_or(settings.width);
        settings.height = self.height.unwrap_or(settings.height);
        settings.fps = self.fps.unwrap_or(settings.fps);
        let sides = [settings.width, settings.height];
        if sides.iter().any(|side| !(1..=MAX_SIDE).contains(side)) {
            return Err(format!("a side must be 1 to {MAX_SIDE}"));
        }
        if !(1..=240).contains(&settings.fps) {
            return Err("`fps` must be 1 to 240".into());
        }
        let length = settings.to;
        settings.from = self.from.unwrap_or(settings.from);
        settings.to = self.to.unwrap_or(settings.to);
        let still = settings.format == Format::Still;
        let fits = settings.from >= 0.0
            && settings.from <= length
            && (still || (settings.from < settings.to && settings.to <= length));
        if !fits {
            return Err(format!(
                "`from` and `to` must be in order and within 0 to {length} s"
            ));
        }
        if let Some(hex) = &self.background {
            let colour =
                Color::from_hex(hex).ok_or_else(|| format!("`{hex}` is no #rrggbb colour"))?;
            settings.transparent = false;
            settings.background = [colour.r, colour.g, colour.b].map(|v| (v * 255.0).round() as u8);
        }
        Ok(settings)
    }
}

/// Save the widget if it has changes: an export reads the file.
fn save(wanted: Option<String>) -> Result<(), String> {
    let first = wanted.clone();
    on_ui(move |cx| {
        let ctx = pick(first.as_deref(), cx)?;
        ctx.doc.update(cx, |doc, cx| {
            if doc.is_dirty() {
                doc.save(cx);
            }
        });
        Ok(())
    })?;
    let until = Instant::now() + UI_WAIT;
    loop {
        let wanted = wanted.clone();
        let saved = on_ui(move |cx| {
            let ctx = pick(wanted.as_deref(), cx)?;
            let doc = ctx.doc.read(cx);
            match doc.status() {
                Some(SaveStatus::SaveFailed(why)) if doc.is_dirty() => {
                    Err(format!("the widget could not be saved: {why}"))
                }
                _ => Ok(!doc.is_dirty()),
            }
        })?;
        if saved {
            return Ok(());
        }
        if Instant::now() > until {
            return Err("the widget is still being saved; try again".into());
        }
        std::thread::sleep(LOOK);
    }
}

fn export_status() -> Json {
    let status = EXPORTS.status();
    json!({
        "running": status.running,
        "progress": status.progress,
        "step": status.line,
        "error": status.error,
        "cancelled": status.cancelled,
    })
}

fn start_export(args: Export) -> Result<ToolResult, String> {
    let picked = args.path.clone().ok_or("`path` is required")?;
    if args.format.unwrap_or(Format::Still).is_video() {
        pulsar_movie::video::find_encoder()?;
    }
    save(args.widget.clone())?;
    let wait = Duration::from_secs(args.wait_seconds.unwrap_or(60).min(600));
    let still = args.format.unwrap_or(Format::Still) == Format::Still;
    let made = on_ui(move |cx| {
        let ctx = pick(args.widget.as_deref(), cx)?;
        let widget = ctx.widget(cx);
        let animation = match args.is_at_rest(widget)? {
            true => None,
            false => Some(animation(&ctx, args.animation.as_deref(), cx)?),
        };
        let id: Option<AnimationId> = animation.map(|animation| animation.id);
        let settings = args.settings(widget, animation)?;
        let picked = ctx.lib.read(cx).root().join(&picked);
        ctx.export(id, &settings, &picked, args.overwrite, cx)
    })?;
    let until = Instant::now() + wait;
    while EXPORTS.status().running && Instant::now() < until {
        std::thread::sleep(LOOK);
    }
    let status = EXPORTS.status();
    if let Some(why) = status.error {
        return Err(why);
    }
    let mut told = export_status();
    told["path"] = json!(made);
    let mut result = ToolResult::json(&told);
    if still && !status.running && !status.cancelled {
        let size = std::fs::metadata(&made).map_or(u64::MAX, |file| file.len());
        if size <= MAX_IMAGE {
            let bytes = engine_fs::virtual_fs::read_file(&made)
                .map_err(|e| format!("cannot read {}: {e}", made.display()))?;
            result = result.with_image("image/png", &bytes);
        }
    }
    Ok(result)
}

fn export(arguments: &str) -> ToolResult {
    let done = parse::<Export>(arguments).and_then(|args| match args.action {
        Action::Start => start_export(args),
        Action::Status => Ok(ToolResult::json(&export_status())),
        Action::Cancel => Ok(ToolResult::json(&json!({ "cancelling": EXPORTS.cancel() }))),
    });
    done.unwrap_or_else(ToolResult::error)
}

// ── Tools ───────────────────────────────────────────────────────────────────

/// The tool `$call` with the arguments `$args`, on the UI thread.
macro_rules! on_widget {
    ($args:ty, $call:path) => {
        |arguments: &str| {
            let args = parse::<$args>(arguments);
            answer(args.and_then(|args| on_ui(move |cx| $call(&args, cx))))
        }
    };
}

/// The schema of a tool's arguments; every one takes `widget`.
macro_rules! schema {
    ($required:literal, $properties:literal) => {
        concat!(
            r#"{"type":"object","additionalProperties":false,"properties":{"widget":{"type":"string","description":"Which open widget: its file path or name. Optional when one is open."},"#,
            $properties,
            r#"},"required":["#,
            $required,
            "]}"
        )
    };
}

/// Every tool, for the plugin to register as `origin`.
pub fn tools(origin: &'static str) -> Vec<McpToolRegistration> {
    vec![
        McpToolRegistration {
            origin,
            name: "widget_inspect",
            title: "Inspect a widget",
            description: "Read the widget open in the widget editor (open its file with editor_open_file): its tree of nodes with their ids, its parameters and its animations. With `node`, that node as it is stored (`stored`: what differs from the defaults) and what of it can be animated, with the value at rest. With `animation`, all tracks, keys and markers of it.",
            input_schema: schema!(
                "",
                r#""node":{"type":"integer","description":"A node's id."},"animation":{"type":"string","description":"An animation's name or #id."}"#
            ),
            annotations: Annotations::READ_ONLY,
            call: on_widget!(Inspect, inspect),
        },
        McpToolRegistration {
            origin,
            name: "widget_edit",
            title: "Change a widget's nodes",
            description: "Add, remove, move and change nodes of the open widget. All `steps` are one undo step, and when one cannot be done nothing changes. Each step is an object with one of these fields: add {parent, index, node: {kind, name, props, slot, children, widget, overrides, for_slot}}; remove {node}, with all under it; move {node, parent, index}; set {node, name, props, slot, overrides, for_slot}. `node` and `parent` are an id or a name that only one node has, also of a node that an earlier step added; the parent is the root when add leaves it out, and stays when move does. `index` is the node's place among the children afterwards, the end when left out. asset_describe_type with widget lists the kinds, their props and the slot props that each parent gives its children. What set leaves out stays, and null puts a value back to its default. A button that is added without children gets a text as its label. On a canvas a new node without slot.offsets is put near the top left corner at a usual size, and fills the canvas on an axis where its anchors differ. For kind widget, `widget` is another widget of the project (path, name or id), `overrides` has values for its parameters by name, and each child names the slot it fills in `for_slot`. The answer has the added nodes with their ids and the widget's problems. Nothing is saved. To see it, call widget_animation_export with at_rest.",
            input_schema: schema!(
                r#""steps""#,
                r#""steps":{"type":"array","minItems":1,"items":{"type":"object","minProperties":1,"maxProperties":1}}"#
            ),
            annotations: Annotations::DESTRUCTIVE,
            call: on_widget!(NodeEdit, edit_nodes),
        },
        McpToolRegistration {
            origin,
            name: "widget_animation_edit",
            title: "Animate a widget",
            description: "Change an animation of the open widget. All `steps` are one undo step, and when one cannot be done nothing changes. Each step is an object with one of these fields: create {name, seconds, fps, mode: once|loop|ping_pong, autoplay, clock: game|real}; set (the same fields); duplicate {}; remove {}; key {target, seconds, value, easing}; marker {seconds, name}; remove_keys {ids}; move {ids, by_seconds}; ease {ids, easing}; remove_track {track}; parts {track, part: letter|word|line|child or null, delay_seconds, order: forward|backward|center|edges|random, spread}. A target is {node, prop}, {node, slot} or {param}, from widget_inspect. A key without a value takes the value at rest; its easing shapes the way to the next key: smooth, linear, ease_in, ease_out, ease_in_out, back_in, back_out or hold. Steps after create or duplicate change the new animation. The answer has the ids of all tracks and keys. Nothing is saved.",
            input_schema: schema!(
                r#""steps""#,
                r#""animation":{"type":"string","description":"The name or #id of the animation to change; not needed when the first step is create."},"steps":{"type":"array","minItems":1,"items":{"type":"object","minProperties":1,"maxProperties":1}}"#
            ),
            annotations: Annotations::DESTRUCTIVE,
            call: on_widget!(Edit, edit),
        },
        McpToolRegistration {
            origin,
            name: "widget_animation_sample",
            title: "Sample a widget animation",
            description: "What each track of an animation gives its target at the given times: the same values that the editor, a game and an export show. With `show`, the editor also shows the widget at the last of them.",
            input_schema: schema!(
                r#""seconds""#,
                r#""animation":{"type":"string","description":"Name or #id; the one open in the Timeline when left out."},"seconds":{"type":"array","items":{"type":"number"},"minItems":1},"show":{"type":"boolean"}"#
            ),
            annotations: Annotations::WRITES_IDEMPOTENT,
            call: on_widget!(Sample, sample),
        },
        McpToolRegistration {
            origin,
            name: "widget_animation_export",
            title: "Draw a widget or its animation",
            description: "Draw a widget with the game's renderer into a file: with `at_rest`, or when it has no animations, one picture (a PNG, which also comes back as an image) of the widget as it is without any; otherwise an animation, in the format still (a PNG of the moment `from`, which also comes back as an image), frames (a folder of PNG files), webm (may be transparent) or mp4. Saves the widget first if it has changes. The background is transparent unless `background` is given; an mp4 is black then. start waits up to `wait_seconds` and returns the path and the status; status follows a longer export, cancel stops it and leaves no files. Videos need ffmpeg on the PATH.",
            input_schema: schema!(
                "",
                r##""action":{"type":"string","enum":["start","status","cancel"],"description":"start when left out."},"animation":{"type":"string","description":"Name or #id; the one open in the Timeline when left out."},"at_rest":{"type":"boolean","description":"Draw the widget without any animation, as a still."},"path":{"type":"string","description":"The file, or the folder for frames: absolute or project-relative. Required for start."},"format":{"type":"string","enum":["still","frames","webm","mp4"],"description":"still when left out."},"width":{"type":"integer","description":"The design size when left out."},"height":{"type":"integer"},"fps":{"type":"integer","description":"The animation's when left out."},"from":{"type":"number","description":"Seconds; 0 when left out."},"to":{"type":"number","description":"Seconds; the end when left out."},"background":{"type":"string","description":"#rrggbb."},"overwrite":{"type":"boolean","description":"Replace the file at `path`. A folder with files in it is never written to."},"wait_seconds":{"type":"integer","description":"60 when left out, at most 600."}"##
            ),
            annotations: Annotations::DESTRUCTIVE,
            call: export,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Asset as _;

    #[test]
    fn every_schema_is_json_and_names_what_is_read() {
        for tool in tools("test") {
            let schema: Json = serde_json::from_str(tool.input_schema).expect(tool.name);
            assert_eq!(schema["type"], "object");
            assert!(tool.name.starts_with("widget_"));
        }
        assert!(parse::<Export>(r#"{"colour":"red"}"#).is_err());
        assert!(parse::<Inspect>("").is_ok());
    }

    #[test]
    fn export_arguments_go_over_what_the_animation_has() {
        let mut widget = WidgetAsset::new();
        let id = widget.add_animation("Show");
        let animation = widget.animation(id).unwrap().clone();
        let settings = |json: &str| {
            let args: Export = parse(json).unwrap();
            args.settings(&widget, Some(&animation))
        };
        let still = settings("{}").unwrap();
        assert!(still.transparent && still.format == Format::Still);
        let video = settings(r##"{"format":"mp4","fps":30,"to":0.5,"background":"#ff0000"}"##);
        let video = video.unwrap();
        assert_eq!((video.fps, video.background), (30, [255, 0, 0]));
        assert!(!video.transparent);
        assert!(settings(r#"{"format":"webm","from":0.5,"to":0.5}"#).is_err());
        assert!(settings(r#"{"from":1.5}"#).is_err(), "past the end");
        assert!(settings(r#"{"width":0}"#).is_err());
    }

    #[test]
    fn a_widget_without_an_animation_is_drawn_at_rest() {
        let mut widget = WidgetAsset::new();
        let args = |json: &str| parse::<Export>(json).unwrap();
        assert_eq!(args("{}").is_at_rest(&widget), Ok(true));
        let named = args(r#"{"animation":"Show"}"#);
        assert_eq!(named.is_at_rest(&widget), Ok(false), "it is told apart");
        widget.add_animation("Show");
        assert_eq!(args("{}").is_at_rest(&widget), Ok(false));
        assert_eq!(args(r#"{"at_rest":true}"#).is_at_rest(&widget), Ok(true));
        let both = args(r#"{"at_rest":true,"animation":"Show"}"#);
        assert!(both.is_at_rest(&widget).is_err());
        let still = args(r#"{"width":640}"#).settings(&widget, None).unwrap();
        assert_eq!((still.format, still.width), (Format::Still, 640));
        let video = args(r#"{"format":"mp4"}"#).settings(&widget, None);
        assert!(video.is_err());
    }

    #[gpui::test]
    fn the_steps_of_a_call_undo_together(cx: &mut gpui::TestAppContext) {
        cx.update(ui::init);
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("Menu.widget");
        let text = WidgetAsset::new().to_text();
        engine_fs::virtual_fs::save_file(&path, text.as_bytes()).unwrap();
        let (editor, cx) =
            cx.add_window_view(|window, cx| WidgetEditor::new(path.clone(), None, window, cx));
        cx.run_until_parked();
        let doc = editor.read_with(cx, |editor, _| editor.ctx.doc.clone());
        let before = doc.read_with(cx, |doc, _| doc.asset().root.clone());
        let shown = doc.read_with(cx, |doc, _| doc.link().revision);

        let menu = |last: &str| {
            let steps = json!({ "widget": "Menu.widget", "steps": [
                { "add": { "node": { "kind": "vertical_box", "name": "Menu" } } },
                { "add": { "parent": "Menu", "node": { "kind": "button", "name": "Play" } } },
                { "set": { "node": last, "props": { "action": "menu.play" } } },
            ] });
            parse::<NodeEdit>(&steps.to_string()).unwrap()
        };
        let why = cx.update(|_, cx| edit_nodes(&menu("Nobody"), cx));
        assert!(why.unwrap_err().starts_with("step 3"));
        doc.read_with(cx, |doc, _| {
            assert_eq!(doc.asset().root, before, "none of the steps was done");
            assert!(!doc.can_undo());
        });

        let told = cx.update(|_, cx| edit_nodes(&menu("Play"), cx)).unwrap();
        assert_eq!(told["changed"], true);
        assert_eq!(told["added"][1]["name"], "Play");
        let after = doc.read_with(cx, |doc, _| doc.asset().root.clone());
        assert_eq!(after.children[0].children[0].name, "Play");
        let now = doc.read_with(cx, |doc, _| doc.link().revision);
        assert_ne!(now, shown, "a text box being typed in shows it");
        doc.update(cx, |doc, cx| {
            doc.undo(cx);
            assert_eq!(doc.asset().root, before);
            assert!(!doc.can_undo(), "it was one step");
            doc.redo(cx);
            assert_eq!(doc.asset().root, after);
        });
    }
}
