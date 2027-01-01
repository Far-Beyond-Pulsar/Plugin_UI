//! The widget editor as MCP tools, `widget_*`: a widget laid out, and its
//! animations made, read and exported, by an assistant.
//!
//! A tool acts on an open [`WidgetEditor`] through the operations its panels
//! use, so a change is one step of the same undo history and is shown at once.
//! No tool edits a file behind an open editor's back.

mod catalog;
mod fix;
mod nodes;
mod rects;
mod steps;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use gpui::{App, Context, Entity, Global, WeakEntity};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value as Json};

use super::commands::Ctx;
use super::export::{Format, Settings, EXPORTS, MAX_SIDE};
use super::WidgetEditor;
use crate::model::{Animation, AnimationId, Color, NodeId, WidgetAsset};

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

/// Do `work` on the UI thread.
fn on_ui<R: Send + 'static>(
    work: impl FnOnce(&mut App) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    ui_common::ui_call::call(UI_WAIT, work).and_then(|done| done)
}

fn answer(done: Result<Json, String>) -> ToolResult {
    match done {
        Ok(told) => ToolResult::json(&told),
        Err(why) => ToolResult::error(why),
    }
}

// ── Image paths ─────────────────────────────────────────────────────────────

/// What of the steps in `arguments` may not be an image's path. Whether a path
/// stays in the project is asked of the disk here, on the tool's thread.
fn refused_images(widget: Option<String>, arguments: &str) -> Result<nodes::Refused, String> {
    let root = on_ui(move |cx| {
        let ctx = pick(widget.as_deref(), cx)?;
        Ok(ctx.lib.read(cx).root().to_path_buf())
    })?;
    let given: Json = parse(arguments)?;
    Ok(nodes::refused(&root, &given["steps"]))
}

// ── widget_inspect ──────────────────────────────────────────────────────────

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Inspect {
    widget: Option<String>,
    node: Option<u32>,
    animation: Option<String>,
    kinds: bool,
    kind: Option<String>,
    from: usize,
    issues_from: usize,
    layout: bool,
    library: bool,
    filter: Option<String>,
    offset: usize,
}

fn inspect(args: &Inspect, cx: &mut App) -> Result<Json, String> {
    // The kinds are the same for every widget, so none has to be open.
    if let Some(kind) = &args.kind {
        return nodes::kind(kind);
    }
    if args.kinds {
        return Ok(nodes::kinds());
    }
    if !args.library && (args.filter.is_some() || args.offset != 0) {
        return Err("`filter` and `offset` go with `library`".into());
    }
    let ctx = pick(args.widget.as_deref(), cx)?;
    let widget = ctx.widget(cx);
    if args.library {
        let other = args.node.is_some() || args.animation.is_some();
        if other || args.from != 0 || args.issues_from != 0 {
            return Err("`library` goes with `widget`, `filter` and `offset` only".into());
        }
        return Ok(catalog::describe(
            &ctx.library_now(cx),
            ctx.lib.read(cx).is_scanning(),
            args.filter.as_deref(),
            args.offset,
        ));
    }
    if let Some(node) = args.node {
        let id = NodeId(node);
        let mut told = steps::animatable(widget, id)?;
        let library = ctx.library_now(cx);
        nodes::add_stored(widget, &library, id, &mut told);
        if let Some(found) = widget.node(id) {
            nodes::add_tree(&mut told, found, args.from);
        }
        nodes::add_issues(&mut told, widget, &library, Some(id), args.issues_from);
        return Ok(told);
    }
    if let Some(wanted) = &args.animation {
        let animation = animation(&ctx, Some(wanted), cx)?;
        return Ok(steps::describe(widget, animation));
    }
    let doc = ctx.doc.read(cx);
    let library = ctx.library_now(cx);
    let mut told = json!({
        "file": doc.path(),
        "unsaved": doc.is_dirty(),
        "design_size": [widget.design_size.x, widget.design_size.y],
    });
    let shared: Vec<_> = match doc.path() {
        Some(path) => library.other_claimants(&widget.id, path),
        None => Vec::new(),
    };
    if !shared.is_empty() {
        let paths = shared.iter().map(|e| json!(e.path));
        nodes::add_list(
            &mut told,
            "id_shared_with",
            paths.collect::<Vec<_>>().into_iter(),
        );
    }
    nodes::add_parameters(&mut told, widget);
    let animations = widget.animations.iter().map(steps::summary);
    nodes::add_list(&mut told, "animations", animations);
    nodes::add_tree(&mut told, &widget.root, args.from);
    nodes::add_issues(&mut told, widget, &library, None, args.issues_from);
    Ok(told)
}

/// `widget_inspect` with `layout`. The widget and the library are copied on the
/// UI thread; its text is shaped and it is laid out here.
fn inspect_layout(args: &Inspect) -> Result<Json, String> {
    let other = args.kind.is_some() || args.animation.is_some() || args.issues_from != 0;
    let other = other || args.library || args.filter.is_some() || args.offset != 0;
    if args.kinds || other {
        return Err("`layout` goes with `widget`, `node` and `from` only".into());
    }
    let wanted = args.widget.clone();
    let (widget, library) = on_ui(move |cx| {
        let ctx = pick(wanted.as_deref(), cx)?;
        Ok((ctx.widget(cx).clone(), ctx.library_now(cx)))
    })?;
    rects::describe(
        &widget,
        &library,
        args.node.map(NodeId),
        args.from,
        // What a game measures its text with.
        widget_component::text_system().as_ref(),
    )
}

fn inspect_tool(arguments: &str) -> ToolResult {
    answer(
        parse::<Inspect>(arguments).and_then(|args| match args.layout {
            true => inspect_layout(&args),
            false => on_ui(move |cx| inspect(&args, cx)),
        }),
    )
}

// ── widget_save ─────────────────────────────────────────────────────────────

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Save {
    widget: Option<String>,
}

const CHANGED_ON_DISK: &str =
    "the widget's file changed on disk; the person is asked in its tab which version to keep";

fn save_tool(arguments: &str) -> ToolResult {
    answer(parse::<Save>(arguments).and_then(|args| {
        // The same file again, should another widget be opened in between.
        let file = save(args.widget, true)?;
        let name = Some(file.to_string_lossy().into_owned());
        let unsaved = on_ui(move |cx| {
            let ctx = pick(name.as_deref(), cx)?;
            Ok(ctx.doc.read(cx).is_dirty())
        });
        let mut told = json!({ "saved": file });
        // `unsaved`: it was changed again while it was written. The file is
        // written all the same when its editor can no longer be asked.
        if let Ok(unsaved) = unsaved {
            told["unsaved"] = json!(unsaved);
        }
        Ok(told)
    }))
}

// ── widget_edit ─────────────────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    widget: Option<String>,
    steps: Vec<nodes::Step>,
}

/// Whether the person is dragging in any editor of `ctx`'s file.
fn dragged(ctx: &Ctx, cx: &mut App) -> bool {
    let editors = cx.default_global::<Opened>().0.clone();
    let path = ctx.doc.read(cx).path();
    editors
        .iter()
        .filter_map(WeakEntity::upgrade)
        .any(|editor| {
            let editor = editor.read(cx);
            editor.ctx.doc.read(cx).path() == path && editor.dragging(cx)
        })
}

fn layout(args: &Layout, refused: &nodes::Refused, cx: &mut App) -> Result<Json, String> {
    let ctx = pick(args.widget.as_deref(), cx)?;
    if ctx.doc.read(cx).changed_on_disk() {
        return Err(
            "the file changed on disk and the editor is asking about it; the person has to \
             answer first"
                .into(),
        );
    }
    // A drag that ends would take the change into its own undo step, or undo it.
    if dragged(&ctx, cx) {
        return Err("the person is dragging in the editor; try again".into());
    }
    let library = ctx.library_now(cx);
    let mut edited: WidgetAsset = ctx.widget(cx).clone();
    let added = nodes::run(&mut edited, &library, refused, &args.steps)?;
    let changed = edited != *ctx.widget(cx);
    // The selection is not touched; the editor drops the nodes that are gone.
    ctx.doc.update(cx, |doc, cx| {
        doc.edit("UiEditor.Edit.ChangeLayout", None, cx, |widget| {
            *widget = edited;
        })
    });
    let widget = ctx.widget(cx);
    let library = ctx.library_now(cx);
    let mut told = json!({
        "id": widget.id.as_str(),
        "changed": changed,
        "added": added.told(widget),
    });
    added.add_replaced(&mut told);
    nodes::add_parameters(&mut told, widget);
    nodes::add_tree(&mut told, &widget.root, 0);
    nodes::add_issues(&mut told, widget, &library, None, 0);
    Ok(told)
}

// ── widget_animation_edit ───────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    widget: Option<String>,
    animation: Option<String>,
    steps: Vec<steps::Step>,
}

fn edit(args: &Edit, refused: &nodes::Refused, cx: &mut App) -> Result<Json, String> {
    let ctx = pick(args.widget.as_deref(), cx)?;
    let on = match &args.animation {
        Some(wanted) => Some(animation(&ctx, Some(wanted), cx)?.id),
        None => None,
    };
    let mut edited: WidgetAsset = ctx.widget(cx).clone();
    let left = steps::run(&mut edited, refused, on, &args.steps)?;
    let changed = edited != *ctx.widget(cx);
    ctx.doc.update(cx, |doc, cx| {
        doc.edit("UiEditor.Edit.AnimationSetting", None, cx, |widget| {
            *widget = edited;
        })
    });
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
    fn settings(
        &self,
        widget: &WidgetAsset,
        animation: Option<&Animation>,
    ) -> Result<Settings, String> {
        let mut settings = Settings::new(widget, animation);
        settings.format = self.format.unwrap_or(settings.format);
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
        if animation.is_none() && !still {
            return Err("a widget without animations can only be a still".into());
        }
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

/// Save the widget and wait until its file is written; the file. `always`:
/// write it even without changes, as Save does; else only when there are some,
/// as an export needs.
fn save(wanted: Option<String>, always: bool) -> Result<PathBuf, String> {
    let (send, written) = mpsc::channel();
    let (file, writing) = on_ui(move |cx| {
        let ctx = pick(wanted.as_deref(), cx)?;
        // A save would write half of what the person is doing.
        if always && dragged(&ctx, cx) {
            return Err("the person is dragging in the editor; try again".into());
        }
        let doc = ctx.doc.read(cx);
        if doc.changed_on_disk() {
            return Err(CHANGED_ON_DISK.into());
        }
        let file = doc.path().ok_or("the widget has no file")?.to_path_buf();
        if !always && !doc.is_dirty() {
            return Ok((file, false));
        }
        let write = ctx.doc.update(cx, |doc, cx| doc.save_then(cx));
        cx.foreground_executor()
            .spawn(async move {
                let _ = send.send(write.await);
            })
            .detach();
        Ok((file, true))
    })?;
    if !writing {
        return Ok(file);
    }
    match written.recv_timeout(UI_WAIT) {
        Ok(Ok(())) => Ok(file),
        Ok(Err(why)) => {
            // The write may just have found another version in the way.
            let name = Some(file.to_string_lossy().into_owned());
            let changed = on_ui(move |cx| {
                let ctx = pick(name.as_deref(), cx)?;
                Ok(ctx.doc.read(cx).changed_on_disk())
            });
            Err(match changed {
                Ok(true) => CHANGED_ON_DISK.into(),
                _ => format!("the widget could not be saved: {why}"),
            })
        }
        Err(RecvTimeoutError::Timeout) => Err(
            "the widget is not written yet; the save may still finish. widget_inspect says \
             whether it is unsaved"
                .into(),
        ),
        Err(RecvTimeoutError::Disconnected) => {
            Err("the editor closed before it said whether the widget was saved".into())
        }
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
    save(args.widget.clone(), false)?;
    let wait = Duration::from_secs(args.wait_seconds.unwrap_or(60).min(600));
    let still = args.format.unwrap_or(Format::Still) == Format::Still;
    let made = on_ui(move |cx| {
        let ctx = pick(args.widget.as_deref(), cx)?;
        // A widget without animations is drawn as it is.
        let animation = match &args.animation {
            None if ctx.widget(cx).animations.is_empty() => None,
            wanted => Some(animation(&ctx, wanted.as_deref(), cx)?),
        };
        let id: Option<AnimationId> = animation.map(|a| a.id);
        let settings = args.settings(ctx.widget(cx), animation)?;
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
        let size = engine_fs::virtual_fs::metadata(&made).map_or(u64::MAX, |file| file.size);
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

/// The tool `$call` with steps of the type `$args`: the disk is asked about
/// their image paths first, then the steps are done on the UI thread.
macro_rules! with_steps {
    ($args:ty, $call:path) => {
        |arguments: &str| {
            let done = parse::<$args>(arguments).and_then(|args| {
                let refused = refused_images(args.widget.clone(), arguments)?;
                on_ui(move |cx| $call(&args, &refused, cx))
            });
            answer(done)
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
            description: "Read the widget open in the widget editor (open its file with editor_open_file): its tree of nodes with their ids, its parameters, its animations and the problems found in it. With `node`, the tree under that node, the properties and layout properties stored on it, what of it can be animated, with the value at rest, and for an instance the parameters and slots of its widget. Long lists are cut and say how much is left out; `from` and `issues_from` go on. With `animation`, all tracks, keys and markers of it. With `library`, the project's widgets that can be placed, each with its id, path, parameters and named slots, 200 at a time; `filter` and `offset` reach the rest. With `layout`, where every node is (or those under `node`), at rest and at the design size: `rect` before render transforms and `shown` after them, as [x, y, width, height]. With `kinds`, the kinds of node there are; with `kind`, the properties of one kind and the layout properties its children have. Neither needs an open widget.",
            input_schema: schema!(
                "",
                r#""node":{"type":"integer","description":"A node's id."},"animation":{"type":"string","description":"An animation's name or #id."},"kinds":{"type":"boolean","description":"List the kinds of node."},"kind":{"type":"string","description":"A kind of node, such as text or vertical_box: list its properties."},"from":{"type":"integer","description":"Leave out this many of the first children of `node`, or of the root."},"issues_from":{"type":"integer","description":"Leave out this many of the first problems."},"layout":{"type":"boolean","description":"Give the rectangles of the nodes instead. With it, `from` skips this many nodes of that list."},"library":{"type":"boolean","description":"List the project's widgets instead."},"filter":{"type":"string","description":"With `library`: only widgets whose name or path has this."},"offset":{"type":"integer","description":"With `library`: leave out this many of the first widgets."}"#
            ),
            annotations: Annotations::READ_ONLY,
            call: inspect_tool,
        },
        McpToolRegistration {
            origin,
            name: "widget_save",
            title: "Save a widget",
            description: "Write the open widget to its file, as Save in its editor does, and answer when the file is written. Refused while the widget is opening, while the person is dragging, and while the editor asks what to do about a file that changed on disk. After 30 seconds it gives up; the save may still finish. A written file cannot be undone.",
            input_schema: r#"{"type":"object","additionalProperties":false,"properties":{"widget":{"type":"string","description":"Which open widget: its file path or name. Optional when one is open."}}}"#,
            annotations: Annotations::DESTRUCTIVE,
            call: save_tool,
        },
        McpToolRegistration {
            origin,
            name: "widget_edit",
            title: "Lay out a widget",
            description: "Add, remove, move and change the nodes and parameters of the open widget. All `steps` are one undo step, and when one cannot be done nothing changes. Each step is an object with one of these fields: add {kind, parent, index, name, props, slot, widget, for_slot}; remove {node}; move {node, parent, index, for_slot}; change {node, name, props, slot, widget, values, for_slot}; add_param {name, type, default, description}; change_param {param, name, default, description}; remove_param {param}; link {param, node, prop}; unlink {node, prop}; make_parameter {node, prop, name}; duplicate {node}; reset {node, props, slot}; set_widget {design_size, description}; fix {kind, node, param, animation}. A node is its id or its name, and `Play/0` is the first child of Play (a new button has its text there), so later steps can use nodes that earlier steps added. `parent` is the root when left out of add, and stays when left out of move; `index` counts the children as they are before the step, and the end is used when it is left out. `props` belong to the node's kind, `slot` is its layout in its parent, and null puts a property back to its default; widget_inspect with `kind` lists both. On a canvas, offsets are x, y, width, height (margins at both ends on an axis where anchor_min and anchor_max differ), and the size counts only with auto_size false. `widget` is the widget that an instance (kind widget) shows, by name, path or id (widget_inspect with `library` lists them); in change it replaces that widget, which drops the values passed to the old one, and the answer lists them. A child of an instance is shown only with `for_slot` naming one of its widget's slots. `values` sets that widget's parameters, each by name or #id, to a value, to {\"bind\": param} of this widget, or to null. A linked property takes the parameter's value. make_parameter makes a parameter with the property's value and links it. duplicate copies a node and what is inside it to just after it. In reset, `props` and `slot` are lists of keys. `design_size` is [width, height], each 1 to 16384. fix does the repair that a problem offers: `kind` and the node, parameter or animation are in the problem's `fix`; `kind` all is Fix all. The kind new_widget_id gives a widget whose file was copied (`id_shared_with`) a new id, which widget_save then writes. An image is a project-relative path or an image's id. In change, a null `for_slot` takes the node out of its slot; in change_param, a null `default` is the default of the type and a null `description` removes it. A `name` cannot be null, and a new parameter's name must be free. The answer has the ids and names of what was added, the tree, the parameters and the problems found; long lists are cut and say how much was left out. The selection stays. Nothing is saved.",
            input_schema: schema!(
                r#""steps""#,
                r#""steps":{"type":"array","description":"The changes, applied in order as one undo step; each is an object with one field.","minItems":1,"items":{"type":"object","minProperties":1,"maxProperties":1}}"#
            ),
            annotations: Annotations::DESTRUCTIVE,
            call: with_steps!(Layout, layout),
        },
        McpToolRegistration {
            origin,
            name: "widget_animation_edit",
            title: "Animate a widget",
            description: "Change an animation of the open widget. All `steps` are one undo step, and when one cannot be done nothing changes. Each step is an object with one of these fields: create {name, seconds, fps, mode: once|loop|ping_pong, autoplay, clock: game|real}; set (the same fields); duplicate {}; remove {}; key {target, seconds, value, easing}; marker {seconds, name}; remove_keys {ids}; move {ids, by_seconds}; ease {ids, easing}; remove_track {track}; parts {track, part: letter|word|line|child or null, delay_seconds, order: forward|backward|center|edges|random, spread}. A target is {node, prop}, {node, slot} or {param}, from widget_inspect. A key without a value takes the value at rest; its easing shapes the way to the next key: smooth, linear, ease_in, ease_out, ease_in_out, back_in, back_out or hold. Steps after create or duplicate change the new animation. The answer has the ids of all tracks and keys. Nothing is saved.",
            input_schema: schema!(
                r#""steps""#,
                r#""animation":{"type":"string","description":"The name or #id of the animation to change; not needed when the first step is create."},"steps":{"type":"array","description":"The changes, applied in order as one undo step; each is an object with one field.","minItems":1,"items":{"type":"object","minProperties":1,"maxProperties":1}}"#
            ),
            annotations: Annotations::DESTRUCTIVE,
            call: with_steps!(Edit, edit),
        },
        McpToolRegistration {
            origin,
            name: "widget_animation_sample",
            title: "Sample a widget animation",
            description: "What each track of an animation gives its target at the given times: the same values that the editor, a game and an export show. With `show`, the editor also shows the widget at the last of them.",
            input_schema: schema!(
                r#""seconds""#,
                r#""animation":{"type":"string","description":"Name or #id; the one open in the Timeline when left out."},"seconds":{"type":"array","description":"The times to sample, in seconds.","items":{"type":"number"},"minItems":1},"show":{"type":"boolean","description":"Also show the widget in the editor at the last of the times."}"#
            ),
            annotations: Annotations::WRITES_IDEMPOTENT,
            call: on_widget!(Sample, sample),
        },
        McpToolRegistration {
            origin,
            name: "widget_animation_export",
            title: "Export a widget animation",
            description: "Draw an animation with the game's renderer into a file: format still (a PNG of the moment `from`, which also comes back as an image; a widget without animations can be drawn as it is this way), frames (a folder of PNG files), webm (may be transparent) or mp4. Saves the widget first if it has changes. The background is transparent unless `background` is given; an mp4 is black then. start waits up to `wait_seconds` and returns the path and the status; status follows a longer export, cancel stops it and leaves no files. Videos need ffmpeg on the PATH.",
            input_schema: schema!(
                "",
                r##""action":{"type":"string","enum":["start","status","cancel"],"description":"start when left out."},"animation":{"type":"string","description":"Name or #id; the one open in the Timeline when left out."},"path":{"type":"string","description":"The file, or the folder for frames: absolute or project-relative. Required for start."},"format":{"type":"string","enum":["still","frames","webm","mp4"],"description":"still when left out."},"width":{"type":"integer","description":"The design size when left out."},"height":{"type":"integer","description":"The design size when left out."},"fps":{"type":"integer","description":"The animation's when left out."},"from":{"type":"number","description":"Seconds; 0 when left out."},"to":{"type":"number","description":"Seconds; the end when left out."},"background":{"type":"string","description":"#rrggbb."},"overwrite":{"type":"boolean","description":"Replace the file at `path`. A folder with files in it is never written to."},"wait_seconds":{"type":"integer","description":"60 when left out, at most 600."}"##
            ),
            annotations: Annotations::DESTRUCTIVE,
            call: export,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
