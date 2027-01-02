//! The `.widget` file as a world asset.
//!
//! A component names its widget by path; the world loads it on a worker
//! thread ([`load`]) together with every widget it instances, and binds the
//! result into the component. In the editor the instanced widgets are found
//! by id through the project's widget library; a packaged widget carries the
//! paths of the ones it needs ([`COOKED_DEPENDENCIES`]), which [`cook`]
//! writes along with its image references rewritten to content paths.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_fs::project_path::{Access, in_project};
use plugin_editor_api::file_types::{CookOutput, CookedFile};
use pulsar_nebula::proto::LaneKind;
use pulsar_nebula::{Builder, JobContext, Resources};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use widget_asset::controls::ControlDecl;
use widget_asset::library::Library;
use widget_asset::model::animation::TrackTarget;
use widget_asset::model::schema::{Kind, ValueClass};
use widget_asset::model::validate::WidgetSource;
use widget_asset::model::{
    Animation, AnimationId, Arg, Asset, AssetPath, Node, NodeId, ParameterId, WidgetAsset, WidgetId,
};
use widget_asset::resolve::{AnimatedInstance, Scope, animated_instances};

/// The SceneDB asset kind of widgets.
pub const WIDGET_ASSET_KIND: &str = "widget";
/// The key under which a cooked widget lists the widgets it instances, by id.
pub const COOKED_DEPENDENCIES: &str = "cooked_dependencies";

/// A loaded widget with everything it instances.
#[derive(Debug)]
pub struct LoadedWidget {
    pub asset: Arc<WidgetAsset>,
    /// The instances under it whose widgets have animations.
    pub instances: Vec<AnimatedInstance>,
    /// Where each is in `instances`.
    instance_at: HashMap<Scope, usize>,
    /// The widgets reachable through instances, by id.
    pub library: HashMap<WidgetId, Arc<WidgetAsset>>,
    /// Every image path the widget and its instances name, sorted.
    pub images: Vec<String>,
    /// Its sliders, check boxes and text inputs, in tree order.
    pub controls: Vec<ControlDecl>,
}

impl LoadedWidget {
    /// The widget written at `scope`: itself, or one it instances that has
    /// animations.
    pub fn widget_at(&self, scope: &[NodeId]) -> Option<&WidgetAsset> {
        if scope.is_empty() {
            return Some(&self.asset);
        }
        let at = *self.instance_at.get(scope)?;
        Some(&self.instances[at].widget)
    }

    /// The animation a script names, and the scope it plays in. One of the
    /// widget's own is named by its name or `#<id>`
    /// ([`WidgetAsset::animation_ref`]). One of an instanced widget has the
    /// instance before it: by the names down to it (`Panel/Bar/Pulse`), or by
    /// its node ids (`4-7/#2@<this widget>`), which no rename breaks.
    pub fn find_animation(&self, reference: &str) -> Option<(Scope, &Animation)> {
        if let Some(own) = self.asset.animation_ref(reference) {
            return Some((Scope::from([]), own));
        }
        // An animation's name can hold a `/` itself, so every split is tried.
        reference.match_indices('/').find_map(|(at, _)| {
            let (path, name) = (&reference[..at], &reference[at + 1..]);
            self.instances.iter().find_map(|instance| {
                let animation = if instance.path == path {
                    instance.widget.animation_ref(name)
                } else if crate::events::button_id(&instance.scope) == path {
                    let by_id = ParameterId::parse(name)?;
                    let here = by_id.widget.is_none_or(|w| w == self.asset.id.as_str());
                    here.then(|| instance.widget.animation(AnimationId(by_id.id.0)))
                        .flatten()
                } else {
                    None
                };
                Some((instance.scope.clone(), animation?))
            })
        })
    }
}

/// Calls `visit` with every value of `widget` that names an image: an Image
/// node's source, an image parameter's default, what an instance hands an image
/// parameter of the widget `find` gives for it, and the animation keys of any of
/// these.
fn visit_images(
    widget: &mut WidgetAsset,
    find: &dyn Fn(&WidgetId) -> Option<Arc<WidgetAsset>>,
    visit: &mut dyn FnMut(&mut Json),
) {
    fn walk(
        node: &mut Node,
        find: &dyn Fn(&WidgetId) -> Option<Arc<WidgetAsset>>,
        image_nodes: &mut Vec<NodeId>,
        visit: &mut dyn FnMut(&mut Json),
    ) {
        if node.kind == Kind::Image {
            image_nodes.push(node.id);
            if let Some(source) = node.props.0.get_mut("source") {
                visit(source);
            }
        }
        if let Some(instance) = &mut node.instance
            && let Some(target) = find(&instance.widget)
        {
            for (id, arg) in &mut instance.overrides {
                if let Arg::Value(value) = arg
                    && target
                        .parameter(*id)
                        .is_some_and(|p| p.class == ValueClass::Image)
                {
                    visit(value);
                }
            }
        }
        for child in &mut node.children {
            walk(child, find, image_nodes, visit);
        }
    }
    let mut image_nodes = Vec::new();
    walk(&mut widget.root, find, &mut image_nodes, visit);
    let mut image_params = Vec::new();
    for param in &mut widget.parameters {
        if param.class == ValueClass::Image {
            image_params.push(param.id);
            visit(&mut param.default);
        }
    }
    let tracks = widget.animations.iter_mut().flat_map(|a| &mut a.tracks);
    for track in tracks {
        let shows_images = match &track.target {
            TrackTarget::Prop { node, prop } => prop == "source" && image_nodes.contains(node),
            TrackTarget::Param { param } => image_params.contains(param),
            TrackTarget::Slot { .. } => false,
        };
        if !shows_images {
            continue;
        }
        for key in &mut track.keys {
            if let pulsar_keyframes::Value::Text(text) = &mut key.value {
                let mut value = json!(text);
                visit(&mut value);
                if let Some(new) = value.as_str() {
                    new.clone_into(text);
                }
            }
        }
    }
}

impl LoadedWidget {
    /// A widget with the instanced widgets `library` holds.
    pub fn new(asset: Arc<WidgetAsset>, library: HashMap<WidgetId, Arc<WidgetAsset>>) -> Self {
        let mut images = BTreeSet::new();
        let find = |id: &WidgetId| {
            if *id == asset.id {
                Some(asset.clone())
            } else {
                library.get(id).cloned()
            }
        };
        for widget in std::iter::once(&asset).chain(library.values()) {
            visit_images(&mut WidgetAsset::clone(widget), &find, &mut |value| {
                if let Some(path) = value.as_str().filter(|p| !p.trim().is_empty()) {
                    images.insert(path.to_string());
                }
            });
        }
        let controls = widget_asset::controls::controls(&asset, &library);
        let instances = animated_instances(&asset, &library);
        let instance_at = instances
            .iter()
            .enumerate()
            .map(|(at, instance)| (instance.scope.clone(), at))
            .collect();
        Self {
            asset,
            instances,
            instance_at,
            library,
            images: images.into_iter().collect(),
            controls,
        }
    }
}

/// The open project's folder, empty when there is none.
pub fn project_root() -> PathBuf {
    engine_state::get_project_path().map_or_else(PathBuf::new, PathBuf::from)
}

fn read_widget(path: &Path) -> Result<(WidgetAsset, Json), String> {
    let shown = path.display();
    let text = engine_fs::virtual_fs::read_to_string(path)
        .map_err(|error| format!("could not read '{shown}': {error}"))?;
    let (widget, _notes) =
        WidgetAsset::parse(&text).map_err(|error| format!("'{shown}': {error}"))?;
    let raw = serde_json::from_str(&text).unwrap_or(Json::Null);
    Ok((widget, raw))
}

fn cooked_dependencies(raw: &Json) -> Option<BTreeMap<String, String>> {
    raw.get(COOKED_DEPENDENCIES)
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// The widgets `widget` reaches through instances, from `find`.
fn closure(
    widget: &WidgetAsset,
    find: &mut dyn FnMut(&WidgetId) -> Option<Arc<WidgetAsset>>,
) -> HashMap<WidgetId, Arc<WidgetAsset>> {
    let mut library = HashMap::new();
    let mut pending: Vec<WidgetId> = widget.dependencies().into_iter().collect();
    while let Some(id) = pending.pop() {
        if id == widget.id || library.contains_key(&id) {
            continue;
        }
        let Some(found) = find(&id) else {
            continue;
        };
        pending.extend(found.dependencies());
        library.insert(id, found);
    }
    library
}

/// Load the widget at `source` (a project-relative or absolute path) of the
/// project at `root`.
pub fn load_from(root: &Path, source: &str) -> Result<LoadedWidget, String> {
    let path = helio_component::subsystems::resolve_asset_path(root, source);
    let (widget, raw) = read_widget(&path)?;
    let cooked = cooked_dependencies(&raw);
    let library = match cooked {
        // Each cooked widget names the files of the ones it instances itself.
        Some(mut paths) => closure(&widget, &mut |id| {
            let file = paths.get(id.as_str())?;
            let file = helio_component::subsystems::resolve_asset_path(root, file);
            let (found, raw) = read_widget(&file).ok()?;
            paths.extend(cooked_dependencies(&raw).unwrap_or_default());
            Some(Arc::new(found))
        }),
        None if widget.dependencies().is_empty() => HashMap::new(),
        None => {
            let scanned = Library::scan(root);
            closure(&widget, &mut |id| scanned.widget(id))
        }
    };
    Ok(LoadedWidget::new(Arc::new(widget), library))
}

/// The asset kind's loader.
pub fn load(source: &str) -> Result<pulsar_scenedb::AssetPayload, String> {
    profiling::profile_scope!("Widget::load");
    let loaded = load_from(&project_root(), source)?;
    Ok(Arc::new(loaded))
}

/// The asset id of the widget `path` names, declared so the world can load
/// it; zero for an empty path.
pub fn widget_asset_id(path: &str) -> pulsar_scenedb::AssetId {
    // How a component takes in what it names, registered before the first id
    // is made (SceneDB replaces a repeated registration).
    static BINDINGS: std::sync::Once = std::sync::Once::new();
    BINDINGS.call_once(crate::component::register_bindings);
    helio_component::asset_component::asset_source(path)
        .map_or(pulsar_scenedb::AssetId::ZERO, |source| {
            helio_component::asset_component::declared_asset_id(WIDGET_ASSET_KIND, &source)
        })
}

/// A changed `.widget` file reloads its asset.
pub fn sources_for_file(path: &Path) -> Vec<String> {
    helio_component::asset_component::asset_source(&path.to_string_lossy())
        .into_iter()
        .collect()
}

// ── Cooking ────────────────────────────────────────────────────────────────

/// What the text of `value` says about putting it, by a tool, into an image
/// property: nothing, a live texture and an image's id are taken as they are;
/// `Some` is a project-relative path, which [`check_image_on_disk`] still has
/// to look at.
pub fn check_image_text(value: &str) -> Result<Option<String>, String> {
    if value.is_empty() || AssetPath(value.to_string()).image_ref().is_some() {
        return Ok(None);
    }
    #[cfg(feature = "gpu")]
    if helio_textures::live_textures::name_of(value).is_some() {
        return Ok(None);
    }
    let path = value.replace('\\', "/");
    let relative = value == value.trim()
        && !path.starts_with('/')
        && !path
            .split('/')
            .any(|part| part == ".." || part.contains(':'));
    match relative {
        true => Ok(Some(path)),
        false => Err(format!(
            "`{value}` is a path outside the project; give a path relative to the project, or an \
             image's id"
        )),
    }
}

/// Whether the image `path` stays in the project at `root`, links followed.
/// This asks the disk, so it is not for the UI thread.
pub fn check_image_on_disk(root: &Path, path: &str) -> Result<(), String> {
    in_project(root, Path::new(path), Access::Read)
        .map(|_| ())
        .map_err(|why| why.to_string())
}

/// The project file a widget's image reference names: a picker id looked up
/// in the project's index, or a path as written.
fn image_file(root: &Path, value: &str) -> Option<String> {
    let reference = AssetPath(value.to_string());
    let Some(id) = reference.image_ref() else {
        return reference.legacy_path().map(str::to_string);
    };
    let found = engine_fs::open_project_file_index(root)
        .ok()
        .flatten()?
        .path_for_asset_id_kind("image", id.as_str())
        .ok()
        .flatten()?;
    let relative = found.strip_prefix(root).unwrap_or(&found);
    Some(relative.to_string_lossy().replace('\\', "/"))
}

/// Where the packaged game holds the project file `relative`: the packer files
/// it under `assets/` (the project's own `assets/` folder flattened), as it
/// rewrites a level's references. A cooked widget names its files that way,
/// because the game reads a reference as written.
fn shipped_path(relative: &str) -> String {
    format!(
        "assets/{}",
        relative.strip_prefix("assets/").unwrap_or(relative)
    )
}

/// What cooking one widget reads of the project, as bytes.
#[derive(Serialize, Deserialize)]
struct CookInput {
    content_path: PathBuf,
    text: String,
    /// The widgets it instances: by id, the project path and text of the file
    /// that has it.
    instances: BTreeMap<String, (String, String)>,
    /// The project file each image reference names, where there is one.
    images: BTreeMap<String, String>,
}

pub const COOK_BUILDER: &str = "ui.cook_widget";

/// The builder, as the plugin's root registers it.
pub const fn cook_builder(origin: &'static str) -> Builder {
    Builder {
        origin,
        id: COOK_BUILDER,
        version: 1,
        lane: LaneKind::Cpu,
        build: cook_build,
    }
}

static COOK: Builder = cook_builder(env!("CARGO_PKG_NAME"));

fn cook_build(_: &JobContext<'_>, _: &Resources, input: &[u8]) -> Result<Vec<u8>, String> {
    let input: CookInput = pulsar_nebula::decode(input)?;
    pulsar_nebula::encode(&transform(input)?)
}

/// The image reference `value` holds that is a file's to ship: a live texture
/// is no file.
fn shipped_image(value: &Json) -> Option<&str> {
    let text = value.as_str().filter(|t| !t.trim().is_empty())?;
    #[cfg(feature = "gpu")]
    if helio_textures::live_textures::name_of(text).is_some() {
        return None;
    }
    Some(text)
}

/// Find everything cooking the widget at `context.source_path` reads.
fn gather(context: &plugin_editor_api::CookContext<'_>) -> Result<CookInput, String> {
    let root = context.project_root;
    let shown = context.source_path.display();
    let text = engine_fs::virtual_fs::read_to_string(context.source_path)
        .map_err(|error| format!("could not read '{shown}': {error}"))?;
    let (mut widget, _) = read_widget(context.source_path)?;
    // Instanced widgets are found by id, which also says which of the values
    // handed to them are images.
    let scanned = (!widget.dependencies().is_empty()).then(|| Library::scan(root));
    let mut instances = BTreeMap::new();
    if let Some(scanned) = &scanned {
        for id in widget.dependencies() {
            let Some(path) = scanned.path_of(&id) else {
                return Err(format!(
                    "instances widget {id}, which no file in the project has (or two files claim)"
                ));
            };
            let relative = path
                .strip_prefix(root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let text = engine_fs::virtual_fs::read_to_string(path)
                .map_err(|error| format!("could not read '{}': {error}", path.display()))?;
            instances.insert(id.as_str().to_string(), (relative, text));
        }
    }
    let find = |id: &WidgetId| scanned.as_ref().and_then(|s| s.widget(id));
    let mut images = BTreeMap::new();
    visit_images(&mut widget, &find, &mut |value| {
        if let Some(text) = shipped_image(value)
            && let Some(file) = image_file(root, text)
        {
            images.insert(text.to_string(), file);
        }
    });
    Ok(CookInput {
        content_path: context.content_path.to_path_buf(),
        text,
        instances,
        images,
    })
}

/// The cooked widget and what it needs shipped.
fn transform(input: CookInput) -> Result<CookOutput, String> {
    let (mut widget, _notes) =
        WidgetAsset::parse(&input.text).map_err(|error| error.to_string())?;
    let raw: Json = serde_json::from_str(&input.text).unwrap_or(Json::Null);
    let mut instanced = HashMap::new();
    for (id, (_, text)) in &input.instances {
        let (found, _) = WidgetAsset::parse(text).map_err(|error| format!("{id}: {error}"))?;
        instanced.insert(id.clone(), Arc::new(found));
    }
    let find = |id: &WidgetId| instanced.get(id.as_str()).cloned();
    let mut dependencies = BTreeSet::new();
    visit_images(&mut widget, &find, &mut |value| {
        let Some(text) = shipped_image(value) else {
            return;
        };
        match input.images.get(text) {
            Some(file) => {
                dependencies.insert(file.clone());
                *value = json!(shipped_path(file));
            }
            // Shipped as written; the packer reports it as not found.
            None => {
                dependencies.insert(text.to_string());
            }
        }
    });

    let mut cooked = BTreeMap::new();
    for (id, (relative, _)) in &input.instances {
        cooked.insert(id.clone(), shipped_path(relative));
        dependencies.insert(relative.clone());
    }
    let mut value = widget.to_json();
    if let Some(object) = value.as_object_mut() {
        if let Some(stale) = raw.get(COOKED_DEPENDENCIES).filter(|_| cooked.is_empty()) {
            object.insert(COOKED_DEPENDENCIES.into(), stale.clone());
        } else if !cooked.is_empty() {
            object.insert(COOKED_DEPENDENCIES.into(), json!(cooked));
        }
    }
    let bytes = serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?;
    Ok(CookOutput::new(
        vec![CookedFile {
            path: input.content_path,
            bytes,
        }],
        dependencies.into_iter().collect(),
    ))
}

/// Cook a widget: its images become shipped paths, and it records the files
/// of the widgets it instances, so the packaged game needs no project scan.
/// Both are returned as dependencies, so the packer ships them.
///
/// Dependencies are reported as project paths (what the packer reads); the
/// widget itself names their [shipped paths](shipped_path). Finding what it
/// reads happens here; the rewrite is a Nebula job, here or on the cluster.
pub fn cook(context: &plugin_editor_api::CookContext<'_>) -> Result<CookOutput, String> {
    let input = gather(context)?;
    let title = format!("Cook {}", context.content_path.display());
    pulsar_nebula::call(&COOK, title, &input)
        .map_err(|error| format!("'{}': {error}", context.source_path.display()))
}
