//! The retained widgets of a world.
//!
//! A [`WidgetScene`] follows the world's widget components through its own
//! change cursors, so a frame in which nothing changed reads no component,
//! lays nothing out, builds no primitive and allocates nothing. Each view (an
//! output size on screen; one shared view for world widgets, whose layout does
//! not depend on the view) keeps a resolved, laid-out tree per widget. A
//! changed parameter sets exactly the properties it drives in that tree, lays
//! the one widget out again only when its size can have changed, and rebuilds
//! only that widget's primitives.
//!
//! How others do it: Slate's invalidation panels and UI Toolkit's retained
//! visual tree repaint what was invalidated (paint, or layout when a desired
//! size moved) and cache the rest; Unity's uGUI rebuilds a whole canvas when
//! one element changes, which is the shape to avoid.

use pulsar_findings::Message;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};

use crate::scaling::{PlayerSizes, ScreenScaling};
use glam::{DMat4, DVec3, Vec3};
use helio_ui_api::{UiBatch, UiFrame, UiLayer, UiPlacement, UiPlacements};
use physics_api::world::{Physics, PhysicsHere};
use pulsar_keyframes::Tick;
use pulsar_localization::Language;
use pulsar_scenedb::gpu::TextureStore;
use pulsar_scenedb::{ChangeCursor, ChangeRead, ComponentChange, Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::owner_of;
use pulsar_world_registry::pulsar_scene_model::drawn_view::DrawnView;
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_world_registry::pulsar_scene_model::presentation::{self, LoadingScreen, Subtitle};
use pulsar_world_registry::pulsar_scene_model::shown::is_shown;
use pulsar_world_registry::pulsar_scene_model::{Parent, Transform, Visibility};
use serde_json::Value as Json;
use widget_asset::controls::{self, OpenList};
use widget_asset::display::{self, DisplayOptions, PreviewState};
use widget_asset::layout::{TextMetrics, layout, place_transforms, text_size};
use widget_asset::model::animation::Track;
use widget_asset::model::schema::{Kind, PropType, ValueClass};
use widget_asset::model::{AnimationId, NodeId, ParamId, TrackTarget, Vec2, WidgetAsset};
use widget_asset::parts::{Moving, Part};
use widget_asset::resolve::{ResolvedNode, drive, drive_slot, move_children, resolve_with};

use crate::animation::Playback;
use crate::assets::LoadedWidget;
use crate::component::{BoundImages, FocusRequest, WidgetComponent, WidgetParams};
use crate::controls::ControlValues;
use crate::field::Field;
use crate::happened::WidgetEvent;
use crate::interaction::FocusMemory;
use crate::paint::{self, Mapping};
use widget_asset::resolve::Scope;

/// A widget's loaded images, with how it wants them held.
fn images_of(component: &WidgetComponent) -> BoundImages {
    BoundImages {
        options: component.texture_options(),
        ..component.images.clone()
    }
}

/// Screen views kept (split viewports have one each).
const MAX_VIEWS: usize = 8;

/// Properties that change how a node looks but not any size, so its widget is
/// not laid out again.
const PAINT_ONLY: &[&str] = &[
    "color",
    "background",
    "gradient_to",
    "gradient_mid",
    "gradient_mid_at",
    "gradient_angle",
    "gradient_kind",
    "border_color",
    "border_style",
    "dash_length",
    "border_width",
    "corner_radius",
    "shadow_color",
    "shadow_offset",
    "shadow_blur",
    "outline_color",
    "outline_width",
    "opacity",
    "tint",
    "percent",
    "start_angle",
    "sweep_angle",
    "direction",
    "segments",
    "segment_gap",
    "caps",
    "stroke_width",
    "gradient_along",
    "trim_start",
    "trim_end",
    "trim_offset",
    "value",
    "min",
    "max",
    "step",
    "checked",
    "password",
    "max_length",
    "hint",
    "hint_color",
    "normal_color",
    "hover_color",
    "pressed_color",
    "disabled_color",
    "fill_color",
    "back_color",
    "track_color",
    "handle_color",
    "check_color",
    "box_color",
    "text_color",
    "enabled",
    "stretch",
    "slice",
    "source",
    "selected",
    "highlight_color",
    "scrollbar_visible",
    "scrollbar_color",
    "action",
    "focus_color",
    "focus_outline_color",
    "focus_outline_width",
    "focusable",
    "default_focus",
    "focus_up",
    "focus_down",
    "focus_left",
    "focus_right",
    "tooltip",
    "touch_key",
    "justify",
];

/// Properties that move a node as it is drawn. Its layout stays, so only the
/// transforms are worked out again.
const TRANSFORM_ONLY: &[&str] = &[
    "translate",
    "scale",
    "pivot",
    "angle",
    "follow_path",
    "follow_at",
    "follow_turn",
];

/// What the runtime did, for tests and measurements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Widgets resolved from their asset.
    pub resolves: u64,
    /// Widgets laid out.
    pub layouts: u64,
    /// Widgets whose primitives were rebuilt.
    pub paints: u64,
    /// Components re-read because they changed.
    pub reads: u64,
}

/// The component's fields that place and show the widget.
#[derive(Clone, PartialEq, Debug)]
pub struct Placing {
    pub visible: bool,
    pub z_order: i32,
    pub world_space: bool,
    pub anchor: [f32; 2],
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub scale: f32,
    /// On screen, at the object's place in the picture.
    pub follow: bool,
    pub keep_on_screen: bool,
    pub world_width: f32,
    pub face_camera: bool,
    pub constant_screen_size: bool,
    /// On screen while the HUD is hidden.
    pub stays: bool,
}

impl Placing {
    fn of(c: &WidgetComponent) -> Self {
        Self {
            visible: c.enabled
                && (!c.touch_only || cfg!(any(target_os = "android", target_os = "ios"))),
            z_order: c.z_order,
            world_space: c.world_space,
            anchor: c.screen_anchor,
            position: c.screen_position,
            size: c.screen_size,
            scale: c.screen_scale,
            follow: c.follow_object && !c.world_space,
            keep_on_screen: c.keep_on_screen,
            world_width: c.world_width,
            face_camera: c.face_camera,
            constant_screen_size: c.constant_screen_size,
            stays: c.stays_in_cutscenes,
        }
    }

    /// Whether where the object is matters.
    fn needs_pose(&self) -> bool {
        self.world_space || self.follow
    }
}

/// Where a widget's object is: its centre and axes in the world.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Pose {
    pub centre: DVec3,
    pub right: Vec3,
    pub down: Vec3,
    /// The object's horizontal scale.
    pub scale: f32,
}

/// One node of a widget, by its chain of ids.
pub type NodeKey = Vec<NodeId>;

/// One widget component of the world.
pub struct Instance {
    /// Names the widget in the layers.
    pub key: u64,
    /// The object the widget is on; the widget itself when it is on none.
    pub(crate) owner: Entity,
    /// Its placement row, while it is a world widget.
    pub slot: u32,
    pub placing: Placing,
    /// The owner object is shown.
    pub owner_visible: bool,
    pub asset_path: String,
    pub widget: Option<(u64, Arc<LoadedWidget>)>,
    pub parameters: WidgetParams,
    /// The values of the controls no parameter is linked to.
    pub controls: ControlValues,
    /// The animations that show a pose, the last started last.
    pub animations: Vec<Playback>,
    pub images: BoundImages,
    pub pose: Option<Pose>,
    /// Moves whenever what the widget draws can differ.
    pub revision: u64,
    pub hovered: Option<NodeKey>,
    pub pressed: Option<NodeKey>,
    /// The button or control with the keyboard and gamepad focus: at most one
    /// instance of the scene has one.
    pub focused: Option<NodeKey>,
}

impl Instance {
    pub fn is_shown(&self) -> bool {
        self.placing.visible && self.owner_visible && self.widget.is_some()
    }

    /// The effective value of every parameter, by id.
    fn values(&self, asset: &WidgetAsset) -> HashMap<ParamId, Json> {
        asset
            .parameters
            .iter()
            .map(|p| {
                let set = self
                    .parameters
                    .value_of(asset, p)
                    .and_then(|v| p.class.coerce(v));
                (p.id, set.unwrap_or_else(|| p.default.clone()))
            })
            .collect()
    }
}

/// A widget as one view shows it.
pub struct ViewItem {
    pub tree: ResolvedNode,
    asset_version: u64,
    /// The revision of the language its words are in.
    language: u64,
    values: HashMap<ParamId, Json>,
    /// The control values its tree shows.
    controls: ControlValues,
    /// What the animations change, one each, and which animations those are.
    tracks: Vec<BoundTrack>,
    animations: Vec<(Scope, AnimationId)>,
    /// The size it was laid out in, in widget units.
    pub layout_size: Vec2,
    /// Widget units to the view's layer.
    pub mapping: Mapping,
    built: u64,
    /// The scene's count when `primitives` last changed. No two views share
    /// one: a renderer keeps what it drew by batch key and revision, and its
    /// next layer can be another view's.
    pub revision: u64,
    pub primitives: Arc<[helio_ui_api::UiPrimitive]>,
}

/// The widgets as one output sees them.
#[derive(Default)]
pub struct View {
    pub items: HashMap<Entity, ViewItem>,
    pub layer: Arc<UiLayer>,
    /// Where the picture shows the objects of the widgets that follow one, in
    /// output pixels; a hidden widget has none.
    followed: HashMap<Entity, Vec2>,
    /// The scene revision and atlas epoch the layer was built at.
    built: Option<(u64, u64)>,
    /// The subtitle as painted for this view.
    subtitle: Option<PaintedSubtitle>,
    /// The loading screen as painted for this view.
    loading: Option<PaintedLoading>,
    last_used: u64,
}

struct PaintedSubtitle {
    /// The subtitle revision, atlas epoch, screen scale and language revision
    /// it was painted at.
    of: (u64, u64, u32, u64),
    revision: u64,
    primitives: Arc<[helio_ui_api::UiPrimitive]>,
}

struct PaintedLoading {
    /// The loading screen's revision and the screen scale it was painted at.
    of: (u64, u32),
    revision: u64,
    primitives: Arc<[helio_ui_api::UiPrimitive]>,
}

/// The layer key of the loading screen: no widget's either.
pub(crate) const LOADING_KEY: u64 = u64::MAX - 1;

/// The layer key of the subtitle: no widget's (they count up from 1).
const SUBTITLE_KEY: u64 = u64::MAX;

/// What a frame publishes, cached while nothing changes.
#[derive(Default)]
struct Published {
    frame: Option<Arc<UiFrame>>,
    placements: Arc<UiPlacements>,
    placements_at: Option<(u64, DVec3)>,
}

/// The camera of the view last published, for pointer rays.
#[derive(Clone, Copy, Debug)]
pub struct PointerCamera {
    /// Frame space (camera-relative) to clip.
    pub view_proj: glam::Mat4,
    /// Frame space to view.
    pub view: glam::Mat4,
    pub origin: DVec3,
}

/// An open list of a combo box.
pub(crate) struct Open {
    pub widget: Entity,
    pub node: NodeKey,
    pub list: OpenList,
    /// The pointer, or the accept key or button, went down on an option.
    pub pressed: bool,
}

/// A held scrollbar.
pub(crate) struct Thumb {
    pub widget: Entity,
    pub node: NodeKey,
    /// Where along the box it was taken hold of, and how far the box was
    /// scrolled then.
    pub grabbed: f32,
    pub offset: f32,
}

struct Cursors {
    widgets: ChangeCursor,
    visibility: ChangeCursor,
    parents: ChangeCursor,
    /// Opened while there are widgets that go by their object.
    placed: Option<(ChangeCursor, ChangeCursor)>,
    scratch: Vec<ComponentChange>,
}

/// See the module doc.
#[derive(Default)]
pub struct WidgetScene {
    cursors: Option<Cursors>,
    /// The simulated scene as of the last `sync`, which world widgets are
    /// hidden from the pointer by. `None` while nothing is simulated.
    pub(crate) physics: Option<Arc<dyn Physics>>,
    /// How screen widgets are scaled (`set_scaling`).
    scaling: ScreenScaling,
    /// The player's own sizes over it (`set_player_sizes`).
    sizes: PlayerSizes,
    /// The screen widgets that don't stay are not shown.
    hud_hidden: bool,
    /// The subtitle and its revision.
    subtitle: (u64, Option<Subtitle>),
    /// The loading screen and its revision.
    loading: (u64, Option<LoadingScreen>),
    /// What the words are shown in, as the world had it at the last `sync`.
    language: Arc<Language>,
    pub instances: HashMap<Entity, Instance>,
    /// Moves whenever any view's layers can differ.
    pub revision: u64,
    /// Moves when a world widget's placement can differ.
    placement_revision: u64,
    next: u64,
    free_slots: Vec<u32>,
    slots: u32,
    pub screen_views: HashMap<[u32; 2], View>,
    pub world_view: View,
    clock: u64,
    published: HashMap<[u32; 2], Published>,
    /// The store whose slots the painted images name. Weak: a lost device's
    /// store must be free to go, and its address is not reused meanwhile.
    textures: Weak<RwLock<TextureStore>>,
    /// The output size and camera last published: what pointer positions are
    /// in.
    pub pointer_view: Option<([u32; 2], PointerCamera)>,
    /// The newest focus a script asked for that is not yet carried out.
    pub(crate) focus_request: Option<(Entity, FocusRequest)>,
    /// The newest request taken in.
    focus_seq: u64,
    /// The button or check box the accept key or button holds down.
    pub(crate) accepting: Option<(Entity, NodeKey)>,
    /// The text input being typed into: the one with the focus.
    pub(crate) field: Option<Field>,
    /// What the player changed since the last `sync`, not yet written to the
    /// components.
    pub(crate) changed: HashMap<(Entity, NodeKey), Json>,
    /// The slider or text input the player is still changing.
    pub(crate) uncommitted: Option<(Entity, NodeKey)>,
    /// The combo box whose list is open.
    pub(crate) open: Option<Open>,
    /// The scrollbar the pointer holds.
    pub(crate) thumb: Option<Thumb>,
    /// Where the pointer last was, in output pixels, and whether the game
    /// holds the cursor there (it reports motion from the same place).
    pub(crate) pointer: Option<Vec2>,
    pub(crate) pointer_held: bool,
    /// What the player did in the last frame, for game code in Rust.
    pub(crate) happened: Vec<(Entity, WidgetEvent)>,
    /// What the focus was last checked against.
    pub(crate) focus_checked: Option<(u64, u64, u64, bool)>,
    /// A script let the focus go: no Focused First button takes it back until
    /// a key is pressed or another one is shown.
    pub(crate) focus_cleared: bool,
    /// The widgets with a Focused First button, as last checked.
    pub(crate) focus_offered: Vec<Entity>,
    /// The buttons sub-menus were opened from.
    pub(crate) focus_memory: FocusMemory,
    pub stats: Stats,
}

fn pose_of(world: &World, instance: Entity) -> Option<Pose> {
    let owner = owner_of(world, instance).unwrap_or(instance);
    let matrix: DMat4 = world_matrix_of(world, owner)?;
    let x = matrix.x_axis.truncate().as_vec3();
    let y = matrix.y_axis.truncate().as_vec3();
    Some(Pose {
        centre: matrix.w_axis.truncate(),
        right: x.normalize_or(Vec3::X),
        down: -y.normalize_or(Vec3::Y),
        scale: x.length(),
    })
}

/// The changes since the cursor's last read, or `None` when everything must be
/// read again.
fn changes<'a>(
    world: &World,
    cursor: &mut ChangeCursor,
    scratch: &'a mut Vec<ComponentChange>,
) -> Option<&'a [ComponentChange]> {
    scratch.clear();
    match world.read_changes(cursor, scratch) {
        ChangeRead::Complete => Some(scratch),
        ChangeRead::Overflowed => None,
    }
}

impl WidgetScene {
    fn next(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Whether any widget is where its object is.
    fn has_placed(&self) -> bool {
        self.instances.values().any(|i| i.placing.needs_pose())
    }

    /// Take in what changed in `world` since the last call.
    pub fn sync(&mut self, world: &World) {
        self.follow_language(world);
        self.physics = world
            .query::<&PhysicsHere>()
            .next()
            .map(|(_, here)| Arc::clone(&here.0));
        let first = self.cursors.is_none();
        let mut cursors = self.cursors.take().unwrap_or_else(|| Cursors {
            widgets: world.open_change_cursor::<WidgetComponent>(),
            visibility: world.open_change_cursor::<Visibility>(),
            parents: world.open_change_cursor::<Parent>(),
            placed: None,
            scratch: Vec::new(),
        });
        let widgets = if first {
            None
        } else {
            changes(world, &mut cursors.widgets, &mut cursors.scratch)
        };
        match widgets {
            Some(changed) => {
                for change in changed {
                    self.refresh(world, change.entity);
                }
            }
            None => self.rescan(world),
        }

        if !self.instances.is_empty() {
            // What an owner is shown by: its flag and its place in the tree.
            let hidden = changes(world, &mut cursors.visibility, &mut cursors.scratch)
                .is_none_or(|c| !c.is_empty());
            let reparented = changes(world, &mut cursors.parents, &mut cursors.scratch)
                .is_none_or(|c| !c.is_empty());
            if hidden || reparented {
                self.refresh_visibility(world);
            }
        }

        // Transforms are followed only while a widget goes by its object.
        if self.has_placed() {
            let moved = match &mut cursors.placed {
                Some((transforms, parents)) => {
                    let a = changes(world, transforms, &mut cursors.scratch)
                        .is_none_or(|c| !c.is_empty());
                    let b =
                        changes(world, parents, &mut cursors.scratch).is_none_or(|c| !c.is_empty());
                    a || b
                }
                None => {
                    cursors.placed = Some((
                        world.open_change_cursor_coalesced::<Transform>(),
                        world.open_change_cursor::<Parent>(),
                    ));
                    true
                }
            };
            if moved {
                self.refresh_poses(world);
            }
        } else {
            cursors.placed = None;
        }
        self.cursors = Some(cursors);
    }

    /// Take the world's language. A change resolves the shown widgets again.
    fn follow_language(&mut self, world: &World) {
        let localization = pulsar_localization::of(world);
        let language = localization.language();
        // The empty language of a world nobody hosts is new in each world.
        if language.revision() == self.language.revision() {
            return;
        }
        crate::text_system().use_fonts(&localization.fonts(), language.code());
        self.language = language;
        self.revision += 1;
    }

    fn rescan(&mut self, world: &World) {
        let present: Vec<Entity> = world
            .query::<&WidgetComponent>()
            .map(|(entity, _)| entity)
            .collect();
        let gone: Vec<Entity> = self
            .instances
            .keys()
            .filter(|e| !present.contains(e))
            .copied()
            .collect();
        for entity in present.into_iter().chain(gone) {
            self.refresh(world, entity);
        }
    }

    fn refresh_visibility(&mut self, world: &World) {
        let mut changed = false;
        for (entity, instance) in &mut self.instances {
            let shown = is_shown(world, *entity);
            if shown != instance.owner_visible {
                instance.owner_visible = shown;
                self.next += 1;
                instance.revision = self.next;
                changed = true;
            }
        }
        if changed {
            self.revision += 1;
            self.placement_revision += 1;
        }
    }

    fn refresh_poses(&mut self, world: &World) {
        for (entity, instance) in &mut self.instances {
            if !instance.placing.needs_pose() {
                continue;
            }
            let pose = pose_of(world, *entity);
            if pose != instance.pose {
                instance.pose = pose;
                // Only world widgets have a placement row; a view looks up
                // where the others are itself.
                if instance.placing.world_space {
                    self.placement_revision += 1;
                }
            }
        }
    }

    /// Let go of what the player was doing to the widget on `entity`, which is
    /// gone: a widget that takes its place on the same entity must not be
    /// typed into, clicked or committed by it.
    fn forget(&mut self, entity: Entity) {
        let of = |at: &Option<(Entity, NodeKey)>| at.as_ref().is_some_and(|(e, _)| *e == entity);
        if of(&self.accepting) {
            self.accepting = None;
        }
        if of(&self.uncommitted) {
            self.uncommitted = None;
        }
        if self.field.as_ref().is_some_and(|f| f.widget == entity) {
            self.field = None;
        }
        if self.open.as_ref().is_some_and(|o| o.widget == entity) {
            self.open = None;
        }
        if self.thumb.as_ref().is_some_and(|t| t.widget == entity) {
            self.thumb = None;
        }
        if self
            .focus_request
            .as_ref()
            .is_some_and(|(e, _)| *e == entity)
        {
            self.focus_request = None;
        }
        self.changed.retain(|(e, _), _| *e != entity);
        self.focus_offered.retain(|e| *e != entity);
    }

    /// Read the component on `entity` again.
    fn refresh(&mut self, world: &World, entity: Entity) {
        let Some(component) = world.get::<WidgetComponent>(entity) else {
            if let Some(gone) = self.instances.remove(&entity) {
                self.free_slots.push(gone.slot);
                self.revision += 1;
                self.placement_revision += 1;
                self.forget(entity);
            }
            return;
        };
        self.stats.reads += 1;
        let placing = Placing::of(component);
        let widget = component.loaded().map(|(v, w)| (v, w.clone()));
        let path: &str = &component.widget_asset;
        if component.focus_request.seq > self.focus_seq {
            self.focus_seq = component.focus_request.seq;
            self.focus_request = Some((entity, component.focus_request.clone()));
            // A request alone changes nothing drawn: check the focus again.
            self.focus_checked = None;
        }
        let Some(instance) = self.instances.get_mut(&entity) else {
            let slot = self.free_slots.pop().unwrap_or_else(|| {
                self.slots += 1;
                self.slots - 1
            });
            let key = self.next();
            let pose = placing
                .needs_pose()
                .then(|| pose_of(world, entity))
                .flatten();
            let instance = Instance {
                key,
                owner: owner_of(world, entity).unwrap_or(entity),
                slot,
                placing,
                owner_visible: is_shown(world, entity),
                asset_path: path.to_string(),
                widget,
                parameters: component.parameters.clone(),
                controls: component.controls.clone(),
                animations: component.animations.posed().cloned().collect(),
                images: images_of(component),
                pose,
                revision: key,
                hovered: None,
                pressed: None,
                focused: None,
            };
            check_parameters(&instance);
            self.instances.insert(entity, instance);
            self.revision += 1;
            self.placement_revision += 1;
            return;
        };
        let mut changed = false;
        if instance.placing != placing {
            if placing.needs_pose() && !instance.placing.needs_pose() {
                instance.pose = pose_of(world, entity);
            }
            instance.placing = placing;
            self.placement_revision += 1;
            changed = true;
        }
        let version = widget.as_ref().map(|(v, _)| *v);
        let mut check = false;
        if instance.asset_path != path || instance.widget.as_ref().map(|(v, _)| *v) != version {
            instance.asset_path = path.to_string();
            instance.widget = widget;
            self.placement_revision += 1;
            changed = true;
            check = true;
        }
        if instance.parameters != component.parameters {
            instance.parameters = component.parameters.clone();
            changed = true;
            check = true;
        }
        if instance.controls != component.controls {
            instance.controls = component.controls.clone();
            changed = true;
        }
        if !component.animations.posed().eq(&instance.animations) {
            instance.animations.clear();
            instance
                .animations
                .extend(component.animations.posed().cloned());
            changed = true;
        }
        if instance.images.version != component.images.version
            || instance.images.options != component.texture_options()
        {
            instance.images = images_of(component);
            changed = true;
        }
        if check {
            check_parameters(instance);
        }
        if changed {
            self.next += 1;
            instance.revision = self.next;
            self.revision += 1;
        }
    }

    /// Whether the presentation keeps `instance`, a screen widget, off the
    /// screen: the HUD is hidden, or a loading screen shows that it does not
    /// draw over.
    pub(crate) fn is_put_away(&self, instance: &Instance) -> bool {
        let loading = self.loading.1.as_ref();
        (self.hud_hidden && !instance.placing.stays)
            || loading.is_some_and(|screen| !screen.over.contains(&instance.owner))
    }

    /// The laid-out tree of the widget on `entity`, while the game shows it in
    /// the view pointer and focus positions are in.
    pub(crate) fn shown_tree(&self, entity: Entity) -> Option<&ResolvedNode> {
        let instance = self.instances.get(&entity)?;
        let screen = !instance.placing.world_space;
        if !instance.is_shown() || (screen && self.is_put_away(instance)) {
            return None;
        }
        let view = if screen {
            self.screen_views.get(&self.pointer_view?.0)?
        } else {
            &self.world_view
        };
        view.items.get(&entity).map(|item| &item.tree)
    }

    /// Scale screen widgets as `scaling` says. A change relays the screen
    /// views out; the same scaling costs nothing.
    pub fn set_scaling(&mut self, scaling: ScreenScaling) {
        if self.scaling != scaling {
            self.scaling = scaling;
            self.revision += 1;
        }
    }

    /// Make screen widgets and the subtitle as large as the player chose. A
    /// change relays the screen views out; the same sizes cost nothing.
    pub fn set_player_sizes(&mut self, sizes: PlayerSizes) {
        if self.sizes != sizes {
            self.sizes = sizes;
            self.revision += 1;
        }
    }

    /// Hide the screen widgets but those that stay, and show `subtitle`,
    /// which changes with `revision`. The components are not touched; the same
    /// values again cost nothing.
    pub fn set_presentation(
        &mut self,
        hud_hidden: bool,
        revision: u64,
        subtitle: impl FnOnce() -> Option<Subtitle>,
    ) {
        if self.hud_hidden != hud_hidden {
            self.hud_hidden = hud_hidden;
            self.revision += 1;
        }
        if self.subtitle.0 != revision {
            self.subtitle = (revision, subtitle());
            self.revision += 1;
        }
    }

    /// Cover the screen with a loading screen, which changes with `revision`:
    /// only the widgets it names stay, over it. The same revision costs
    /// nothing.
    pub fn set_loading(&mut self, revision: u64, screen: impl FnOnce() -> Option<LoadingScreen>) {
        if self.loading.0 != revision {
            let screen = screen();
            if self.loading.1 != screen {
                self.revision += 1;
            }
            self.loading = (revision, screen);
        }
    }

    /// The images of the next frames have their slots in `store`. In another
    /// store than before (the GPU device was replaced) they have other slots,
    /// so the widgets paint again; the same store costs nothing.
    pub fn set_texture_store(&mut self, store: Option<&Arc<RwLock<TextureStore>>>) {
        let store = store.map_or_else(Weak::new, Arc::downgrade);
        if !self.textures.ptr_eq(&store) {
            self.textures = store;
            self.repaint_images();
        }
    }

    /// The images the widgets show changed size or slot: they paint again.
    pub fn repaint_images(&mut self) {
        for entity in self.instances.keys().copied().collect::<Vec<_>>() {
            self.touch(entity);
        }
    }

    /// Mark a widget's looks as changed (hover and press).
    pub fn touch(&mut self, entity: Entity) {
        let next = self.next();
        if let Some(instance) = self.instances.get_mut(&entity) {
            instance.revision = next;
            self.revision += 1;
        }
    }

    /// Look up where `drawn` shows the followed objects, in whole pixels;
    /// returns whether any differs from what `view` was built with.
    fn follow(
        instances: &HashMap<Entity, Instance>,
        view: &mut View,
        drawn: Option<&DrawnView>,
    ) -> bool {
        let mut moved = false;
        let mut seen = 0;
        for (entity, instance) in instances.iter().filter(|(_, i)| i.placing.follow) {
            let Some(at) = followed_point(instance, drawn) else {
                continue;
            };
            seen += 1;
            moved |= view.followed.insert(*entity, at) != Some(at);
        }
        if seen != view.followed.len() {
            view.followed.retain(|entity, _| {
                instances
                    .get(entity)
                    .is_some_and(|i| i.placing.follow && followed_point(i, drawn).is_some())
            });
            moved = true;
        }
        moved
    }

    /// Bring the screen layer for an output of `size` pixels up to date.
    /// `drawn`: where its picture shows the world, for the widgets that follow
    /// an object (hidden without it).
    pub fn build_screen(
        &mut self,
        size: [u32; 2],
        drawn: Option<&DrawnView>,
        images: ImageSlots<'_>,
    ) -> Arc<UiLayer> {
        self.clock += 1;
        // Nothing changed: no work, no allocation.
        let epoch = crate::text_system().atlas().epoch();
        let revision = self.revision;
        if let Some(view) = self.screen_views.get_mut(&size) {
            if Self::follow(&self.instances, view, drawn) {
                // Out of date; the epoch still says whether glyphs were evicted.
                view.built = view.built.map(|(_, epoch)| (u64::MAX, epoch));
            }
            if view.built == Some((revision, epoch)) {
                view.last_used = self.clock;
                return view.layer.clone();
            }
        }
        if !self.screen_views.contains_key(&size)
            && self.screen_views.len() >= MAX_VIEWS
            && let Some(oldest) = self
                .screen_views
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| *k)
        {
            self.screen_views.remove(&oldest);
            self.published.remove(&oldest);
        }
        let mut view = self.screen_views.remove(&size).unwrap_or_else(|| {
            let mut view = View::default();
            Self::follow(&self.instances, &mut view, drawn);
            view
        });
        view.last_used = self.clock;
        self.build(&mut view, Some(size), images);
        let layer = view.layer.clone();
        self.screen_views.insert(size, view);
        layer
    }

    /// Bring the world layer up to date.
    pub fn build_world(&mut self, images: ImageSlots<'_>) -> Arc<UiLayer> {
        let epoch = crate::text_system().atlas().epoch();
        if self.world_view.built == Some((self.revision, epoch)) {
            return self.world_view.layer.clone();
        }
        let mut view = std::mem::take(&mut self.world_view);
        self.build(&mut view, None, images);
        let layer = view.layer.clone();
        self.world_view = view;
        layer
    }

    /// `size`: the output of a screen view; `None` for the world view.
    fn build(&mut self, view: &mut View, size: Option<[u32; 2]>, images: ImageSlots<'_>) {
        let text = crate::text_system();
        let epoch = text.atlas().epoch();
        if view.built == Some((self.revision, epoch)) {
            return;
        }
        profiling::profile_scope!("Widgets::build_view");
        let evicted = view.built.is_some_and(|(_, e)| e != epoch);
        let world = size.is_none();
        let scaling = ScreenScaling {
            scale: self.scaling.scale * self.sizes.interface,
            ..self.scaling
        };
        let mut shown: Vec<(i32, u64, Entity)> = Vec::new();
        for (entity, instance) in &self.instances {
            if instance.placing.world_space != world || !instance.is_shown() {
                continue;
            }
            if !world && self.is_put_away(instance) {
                continue;
            }
            let at = view.followed.get(entity).copied();
            if instance.placing.follow && at.is_none() {
                continue;
            }
            update_item(
                view,
                *entity,
                instance,
                size,
                at,
                evicted,
                images,
                &mut self.stats,
                &mut self.next,
                scaling,
                &self.language,
                self.field.as_ref(),
                self.open.as_ref(),
            );
            shown.push((instance.placing.z_order, instance.key, *entity));
        }
        view.items.retain(|entity, _| {
            self.instances
                .get(entity)
                .is_some_and(|i| i.placing.world_space == world && i.widget.is_some())
        });
        shown.sort_unstable_by_key(|(z, key, _)| (*z, *key));
        // Under the widgets that stay.
        let loading = size.and_then(|output| self.loading_batch(view, output));
        let mut batches: Vec<UiBatch> = loading
            .into_iter()
            .chain(shown.iter().filter_map(|(_, key, entity)| {
                let item = view.items.get(entity)?;
                Some(UiBatch {
                    key: *key,
                    revision: item.revision,
                    primitives: item.primitives.clone(),
                    placement: self.instances.get(entity)?.slot,
                })
            }))
            .collect();
        // Over every widget.
        if let Some(output) = size {
            batches.extend(self.subtitle_batch(view, output, epoch));
        }
        let same = batches.len() == view.layer.batches.len()
            && batches
                .iter()
                .zip(&view.layer.batches)
                .all(|(a, b)| a.key == b.key && a.revision == b.revision);
        if !same || view.built.is_none() {
            let revision = self.next();
            view.layer = Arc::new(UiLayer { revision, batches });
        }
        // Painting may itself have evicted; the next call then repaints.
        view.built = Some((self.revision, epoch));
    }

    /// The loading screen in the screen view `view`, painted again only when it
    /// or the scale changed. It has no letters, so the glyph atlas is nothing
    /// to it.
    fn loading_batch(&mut self, view: &mut View, output: [u32; 2]) -> Option<UiBatch> {
        let Some(screen) = &self.loading.1 else {
            view.loading = None;
            return None;
        };
        let of = (self.loading.0, self.scaling.scale.to_bits());
        if view.loading.as_ref().is_none_or(|p| p.of != of) {
            let primitives = crate::loading::primitives(
                screen.progress,
                output,
                self.scaling.scale,
                crate::text_system(),
            );
            self.next += 1;
            view.loading = Some(PaintedLoading {
                of,
                revision: self.next,
                primitives: primitives.into(),
            });
        }
        view.loading.as_ref().map(|painted| UiBatch {
            key: LOADING_KEY,
            revision: painted.revision,
            primitives: painted.primitives.clone(),
            placement: 0,
        })
    }

    /// The subtitle in the screen view `view`, painted again only when it, the
    /// scale or the glyph atlas changed.
    fn subtitle_batch(&mut self, view: &mut View, output: [u32; 2], epoch: u64) -> Option<UiBatch> {
        let Some(subtitle) = &self.subtitle.1 else {
            view.subtitle = None;
            return None;
        };
        let scale = self.scaling.scale * self.sizes.subtitles;
        let of = (
            self.subtitle.0,
            epoch,
            scale.to_bits(),
            self.language.revision(),
        );
        if view.subtitle.as_ref().is_none_or(|p| p.of != of) {
            let primitives = crate::subtitle::primitives(
                subtitle,
                &self.language,
                output,
                scale,
                crate::text_system(),
            );
            self.next += 1;
            view.subtitle = Some(PaintedSubtitle {
                of,
                revision: self.next,
                primitives: primitives.into(),
            });
        }
        view.subtitle.as_ref().map(|painted| UiBatch {
            key: SUBTITLE_KEY,
            revision: painted.revision,
            primitives: painted.primitives.clone(),
            placement: 0,
        })
    }

    /// The placement rows, relative to `origin`.
    fn placements(&self) -> impl Iterator<Item = (u32, &Instance)> {
        self.instances
            .values()
            .filter(|i| i.placing.world_space)
            .map(|i| (i.slot, i))
    }

    /// The frame to draw on an output of `size` pixels whose frame origin is
    /// `origin` and whose picture shows the world as `drawn` says: the same `Arc`
    /// while nothing changed. `None` while there is
    /// no widget, subtitle or loading screen at all.
    pub fn frame(
        &mut self,
        size: [u32; 2],
        origin: DVec3,
        drawn: Option<&DrawnView>,
        images: ImageSlots<'_>,
    ) -> Option<Arc<UiFrame>> {
        if self.instances.is_empty() && self.subtitle.1.is_none() && self.loading.1.is_none() {
            self.published.clear();
            self.screen_views.clear();
            self.world_view = View::default();
            return None;
        }
        // One batch of glyph lookups for both layers.
        let epoch = {
            let mut atlas = crate::text_system().atlas();
            atlas.tick();
            atlas.epoch()
        };
        let mut screen = self.build_screen(size, drawn, images);
        let mut world = self.build_world(images);
        // Room for new letters was made while painting, which may have cleared
        // those of a widget that did not change and was not painted. Painting
        // everything again marks what is used, and nothing used is cleared
        // within the batch.
        if crate::text_system().atlas().epoch() != epoch {
            screen = self.build_screen(size, drawn, images);
            world = self.build_world(images);
        }
        let mut published = self.published.remove(&size).unwrap_or_default();
        let at = (self.placement_revision, origin);
        if published.placements_at != Some(at) {
            published.placements_at = Some(at);
            let mut rows = vec![UiPlacement::default(); self.slots as usize];
            for (slot, instance) in self.placements() {
                if let (Some(pose), Some((_, widget))) = (instance.pose, &instance.widget) {
                    rows[slot as usize] =
                        placement_row(&instance.placing, &pose, widget.asset.design_size, origin);
                }
            }
            if rows != published.placements.rows {
                let revision = self.next();
                published.placements = Arc::new(UiPlacements { revision, rows });
            }
        }
        let current = published.frame.as_ref().filter(|f| {
            Arc::ptr_eq(&f.screen, &screen)
                && Arc::ptr_eq(&f.world, &world)
                && Arc::ptr_eq(&f.placements, &published.placements)
        });
        if current.is_none() {
            published.frame = Some(Arc::new(UiFrame {
                screen,
                world,
                placements: published.placements.clone(),
                atlas: crate::text_system().clone(),
            }));
        }
        let frame = published.frame.clone();
        self.published.insert(size, published);
        frame
    }
}

/// A world widget's placement row.
pub fn placement_row(placing: &Placing, pose: &Pose, design: Vec2, origin: DVec3) -> UiPlacement {
    let centre = (pose.centre - origin).as_vec3();
    let per_unit = placing.world_width.max(0.0) * pose.scale / design.x.max(1.0);
    let mut flags = 0;
    if placing.face_camera {
        flags |= helio_ui_api::PLACE_BILLBOARD;
    }
    if placing.constant_screen_size {
        flags |= helio_ui_api::PLACE_CONSTANT_SIZE;
    }
    UiPlacement {
        centre: [centre.x, centre.y, centre.z, 0.0],
        right: [pose.right.x, pose.right.y, pose.right.z, flags as f32],
        down: [pose.down.x, pose.down.y, pose.down.z, per_unit],
        size: [design.x, design.y, 0.0, 0.0],
    }
}

/// Report values the loaded widget cannot take (a level or a script that set
/// them before the widget loaded).
fn check_parameters(instance: &Instance) {
    let Some((_, widget)) = &instance.widget else {
        return;
    };
    let path = &instance.asset_path;
    for (name, value) in instance.parameters.iter() {
        let problem = match widget.asset.parameter_ref(name) {
            None => Message::new(
                "UiEditor.Problem.NoSuchParameter",
                "the widget has no such parameter",
            ),
            Some(p) if p.class.coerce(value).is_none() => Message::new(
                "UiEditor.Problem.NotAValue",
                "%{value} is not a %{class} value",
            )
            .with("value", value)
            .with_part("class", p.class.message()),
            Some(_) => continue,
        };
        crate::report::once(
            format!("parameter|{path}|{name}|{}", problem.english()),
            path,
            Message::new(
                "UiEditor.Problem.ParameterTitle",
                "Widget %{path}, parameter `%{name}`: %{problem}",
            )
            .with("path", path)
            .with("name", name)
            .with_part("problem", problem),
            Message::new(
                "UiEditor.Problem.DefaultShown",
                "A level or a script sets a parameter the widget cannot take; the asset's default is shown.",
            ),
        );
    }
}

/// The scene texture slot and pixel size of a loaded image of a widget.
pub type ImageSlots<'a> = &'a dyn Fn(&BoundImages, &str) -> Option<crate::paint::Image>;

/// What a changed property needs.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Dirty {
    Nothing,
    Paint,
    Transform,
    Layout,
    /// Whether its words are translated changed, or an animation let go of
    /// what it changed: resolved again, from the values as written.
    Resolve,
}

/// What `node` needs now that `prop` changed.
fn needs_of(node: &ResolvedNode, prop: &str, text: &dyn TextMetrics) -> Dirty {
    if PAINT_ONLY.contains(&prop) || (prop == "text" && node.kind == Kind::TextInput) {
        Dirty::Paint
    } else if TRANSFORM_ONLY.contains(&prop) {
        Dirty::Transform
    } else if prop == "localize" {
        Dirty::Resolve
    } else if matches!(prop, "text" | "number" | "decimals" | "number_format")
        && node.kind == Kind::Text
        && !node.view().bool("wrap")
    {
        // A new text that takes the room the old one did (a counter in a
        // face with tabular figures, a right-aligned number in a fixed
        // slot) moves nothing.
        let size = text_size(node, f32::INFINITY, text);
        if size == node.desired {
            Dirty::Paint
        } else {
            Dirty::Layout
        }
    } else {
        Dirty::Layout
    }
}

/// A track of a playing animation, and where in the resolved tree what it
/// changes is.
struct BoundTrack {
    /// Which of the instance's playbacks; the tracks are bound again when
    /// those change.
    playback: usize,
    track: usize,
    to: BoundTo,
}

enum BoundTo {
    /// A parameter of the widget itself, set with its other parameters.
    Param(ParamId, ValueClass),
    /// A parameter of an instanced widget: the properties it drives.
    InnerParam(ValueClass, Vec<(Vec<usize>, String)>),
    /// The child to take at each level from the root down.
    Prop(Vec<usize>, PropType),
    /// The letters, words, lines or children of a widget, one after another.
    Parts(Vec<usize>, Moving),
    Slot(Vec<usize>, PropType),
}

impl BoundTrack {
    /// The track, and the time its animation is at.
    fn at<'a>(
        &self,
        widget: &'a LoadedWidget,
        playbacks: &[Playback],
    ) -> Option<(&'a Track, Tick)> {
        let playback = playbacks.get(self.playback)?;
        let asset = widget.widget_at(&playback.scope)?;
        let track = asset.animation(playback.id)?.tracks.get(self.track)?;
        Some((track, playback.head.tick()))
    }
}

/// Where each node is in a resolved tree, by the widget it is written in and
/// its id there.
type Ways<'a> = HashMap<(&'a [NodeId], NodeId), Vec<usize>>;

fn ways<'a>(node: &'a ResolvedNode, way: &mut Vec<usize>, out: &mut Ways<'a>) {
    if let Some(id) = node.key.last() {
        out.entry((&node.scope, *id)).or_insert_with(|| way.clone());
    }
    for (index, child) in node.children.iter().enumerate() {
        way.push(index);
        ways(child, way, out);
        way.pop();
    }
}

/// The properties under `node` that `param` of the instance at `scope` drives,
/// without those a parameter in `taken` drives as well.
fn driven(
    node: &ResolvedNode,
    scope: &[NodeId],
    param: ParamId,
    taken: &HashSet<ParamId>,
    way: &mut Vec<usize>,
    out: &mut Vec<(Vec<usize>, String)>,
) {
    for (prop, of, id) in &node.inner_drivers {
        let over = node
            .drivers
            .iter()
            .any(|(other, outer)| other == prop && taken.contains(outer));
        if *id == param && **of == *scope && !over {
            out.push((way.clone(), prop.clone()));
        }
    }
    for (index, child) in node.children.iter().enumerate() {
        way.push(index);
        driven(child, scope, param, taken, way, out);
        way.pop();
    }
}

/// What `playbacks` change in `tree`: of two tracks for one thing, that of the
/// animation started last. A track with nothing to change is left out.
fn bind(widget: &LoadedWidget, playbacks: &[Playback], tree: &ResolvedNode) -> Vec<BoundTrack> {
    let mut nodes = Ways::new();
    if !playbacks.is_empty() {
        ways(tree, &mut Vec::new(), &mut nodes);
    }
    // The widget's own animated parameters are seen over an instance's.
    let own = playbacks.iter().filter(|p| p.scope.is_empty());
    let own_params: HashSet<ParamId> = own
        .filter_map(|p| widget.asset.animation(p.id))
        .flat_map(|a| &a.tracks)
        .filter_map(|t| match t.target {
            TrackTarget::Param { param } => Some(param),
            _ => None,
        })
        .collect();
    let mut taken = HashSet::new();
    let mut bound = Vec::new();
    for (at, playback) in playbacks.iter().enumerate().rev() {
        let scope: &[NodeId] = &playback.scope;
        let Some(asset) = widget.widget_at(scope) else {
            continue;
        };
        let Some(animation) = asset.animation(playback.id) else {
            continue;
        };
        for (index, track) in animation.tracks.iter().enumerate() {
            if track.keys.is_empty()
                || !asset.track_fits(track)
                || !taken.insert((scope, &track.target))
            {
                continue;
            }
            let way = |node: NodeId| nodes.get(&(scope, node)).cloned();
            let ty = asset.target_type(&track.target);
            let moving = asset.moving(track, 0);
            let to = match (&track.target, ty) {
                (TrackTarget::Param { param }, _) => asset.parameter(*param).map(|p| {
                    if scope.is_empty() {
                        return BoundTo::Param(*param, p.class);
                    }
                    let mut to = Vec::new();
                    driven(tree, scope, *param, &own_params, &mut Vec::new(), &mut to);
                    BoundTo::InnerParam(p.class, to)
                }),
                (TrackTarget::Prop { node, .. }, Some(ty)) => way(*node).map(|w| match moving {
                    Some(moving) => BoundTo::Parts(w, moving),
                    None => BoundTo::Prop(w, ty),
                }),
                (TrackTarget::Slot { node, .. }, Some(ty)) => {
                    way(*node).map(|w| BoundTo::Slot(w, ty))
                }
                _ => None,
            };
            if let Some(to) = to {
                bound.push(BoundTrack {
                    playback: at,
                    track: index,
                    to,
                });
            }
        }
    }
    // A property's own track is seen over a parameter that drives it, and a
    // child moved with the others is not also moved on its own.
    bound.sort_by_key(|bound| match bound.to {
        BoundTo::Param(..) | BoundTo::InnerParam(..) => 0,
        BoundTo::Prop(..) | BoundTo::Slot(..) => 1,
        BoundTo::Parts(..) => 2,
    });
    bound
}

fn node_at<'a>(tree: &'a mut ResolvedNode, way: &[usize]) -> &'a mut ResolvedNode {
    way.iter()
        .fold(tree, |node, index| &mut node.children[*index])
}

/// Put the parts of `node` where `moving` has them; returns what that needs.
fn pose_parts(node: &mut ResolvedNode, moving: &Moving, text: &dyn TextMetrics) -> Dirty {
    if moving.each.part != Part::Child {
        return if node.move_parts(moving) {
            Dirty::Paint
        } else {
            Dirty::Nothing
        };
    }
    let mut dirty = Dirty::Nothing;
    move_children(node, moving, |child, prop| {
        let needs = needs_of(child, prop, text);
        if needs > dirty {
            dirty = needs;
        }
    });
    dirty
}

fn most(a: Dirty, b: Dirty) -> Dirty {
    if b > a { b } else { a }
}

/// Put what the animations change where they have it now; returns what that
/// needs. The parameters are set with the others, not here.
fn pose(
    tree: &mut ResolvedNode,
    tracks: &[BoundTrack],
    widget: &LoadedWidget,
    playbacks: &[Playback],
    language: &Language,
    text: &dyn TextMetrics,
) -> Dirty {
    let mut dirty = Dirty::Nothing;
    for bound in tracks {
        let (way, ty) = match &bound.to {
            BoundTo::Prop(way, ty) | BoundTo::Slot(way, ty) => (way, ty),
            BoundTo::Parts(way, moving) => {
                let Some((_, t)) = bound.at(widget, playbacks) else {
                    continue;
                };
                let moving = Moving {
                    t,
                    ..moving.clone()
                };
                let needs = pose_parts(node_at(tree, way), &moving, text);
                if needs > dirty {
                    dirty = needs;
                }
                continue;
            }
            BoundTo::InnerParam(class, driven) => {
                let value = bound
                    .at(widget, playbacks)
                    .and_then(|(track, t)| track.sample_class(*class, t));
                let Some(value) = value else {
                    continue;
                };
                for (way, prop) in driven {
                    let node = node_at(tree, way);
                    let shown = crate::language::shown(node, prop, &value, language);
                    if drive(node, prop, &shown) {
                        dirty = most(dirty, needs_of(node, prop, text));
                    }
                }
                continue;
            }
            BoundTo::Param(..) => continue,
        };
        let Some((track, t)) = bound.at(widget, playbacks) else {
            continue;
        };
        let Some(value) = track.sample(ty, t) else {
            continue;
        };
        let node = node_at(tree, way);
        let needs = match &track.target {
            TrackTarget::Prop { prop, .. } => {
                let shown = crate::language::shown(node, prop, &value, language);
                if !drive(node, prop, &shown) {
                    continue;
                }
                needs_of(node, prop, text)
            }
            TrackTarget::Slot { slot, .. } => {
                if !drive_slot(node, slot, &value) {
                    continue;
                }
                // The order children are drawn in moves none of them.
                if slot == "z_order" {
                    Dirty::Paint
                } else {
                    Dirty::Layout
                }
            }
            TrackTarget::Param { .. } => continue,
        };
        if needs > dirty {
            dirty = needs;
        }
    }
    dirty
}

/// Set the properties `param` drives under `node`; returns what that needs.
fn apply(
    node: &mut ResolvedNode,
    param: ParamId,
    value: &Json,
    language: &Language,
    text: &dyn TextMetrics,
) -> Dirty {
    let mut dirty = Dirty::Nothing;
    for index in 0..node.drivers.len() {
        if node.drivers[index].1 != param {
            continue;
        }
        let prop = node.drivers[index].0.clone();
        let shown = crate::language::shown(node, &prop, value, language);
        if !drive(node, &prop, &shown) {
            continue;
        }
        let needs = needs_of(node, &prop, text);
        if needs > dirty {
            dirty = needs;
        }
    }
    for child in &mut node.children {
        let needs = apply(child, param, value, language, text);
        if needs > dirty {
            dirty = needs;
        }
    }
    dirty
}

/// Where the picture shows the object `instance` follows, in whole output
/// pixels (so its text keeps the glyph images it has); `None` while the widget
/// is hidden with it.
fn followed_point(instance: &Instance, drawn: Option<&DrawnView>) -> Option<Vec2> {
    let drawn = drawn?;
    let mut seen = drawn.project(instance.pose?.centre);
    if !seen.in_front {
        if !instance.placing.keep_on_screen {
            return None;
        }
        // Behind the camera only the side is known: out to the edge on it, and
        // to the bottom for what is straight behind.
        let from_centre = seen.position - 0.5;
        let reach = from_centre.abs().max_element();
        seen.position = if reach > 1.0e-3 {
            from_centre * (0.5 / reach).max(1.0) + 0.5
        } else {
            glam::Vec2::new(0.5, 1.0)
        };
    }
    // Far outside the picture is all the same place.
    let limit = 1.0e5;
    let at = drawn
        .pixels(&seen)
        .round()
        .clamp(glam::Vec2::splat(-limit), glam::Vec2::splat(limit));
    Some(Vec2::new(at.x, at.y))
}

/// The layout size and mapping of `instance` in a view. `at`: where on it the
/// object the widget follows is, in output pixels.
fn layout_of(
    instance: &Instance,
    design: Vec2,
    size: Option<[u32; 2]>,
    at: Option<Vec2>,
    scaling: ScreenScaling,
) -> (Vec2, Mapping) {
    let placing = &instance.placing;
    let Some(output) = size else {
        return (
            design,
            Mapping {
                scale: 1.0,
                origin: Vec2::ZERO,
                pixels: false,
                placement: instance.slot,
            },
        );
    };
    // One scale for both axes, fitted as the project says.
    let scale = (scaling.pixels_per_unit(design, output) * placing.scale).max(0.01);
    let viewport = Vec2::new(output[0] as f32 / scale, output[1] as f32 / scale);
    let unset = if at.is_some() { design } else { viewport };
    let or_unset = |size: f32, unset: f32| if size > 0.0 { size } else { unset };
    let width = or_unset(placing.size[0], unset.x);
    let height = or_unset(placing.size[1], unset.y);
    let along = |axis: usize, viewport: f32, size: f32, at: Option<f32>| {
        let Some(at) = at else {
            return placing.anchor[axis] * (viewport - size) + placing.position[axis];
        };
        let start = at / scale - placing.anchor[axis] * size + placing.position[axis];
        if placing.keep_on_screen {
            // A widget larger than the picture keeps its start in it.
            start.min(viewport - size).max(0.0)
        } else {
            start
        }
    };
    let origin = Vec2::new(
        along(0, viewport.x, width, at.map(|p| p.x)),
        along(1, viewport.y, height, at.map(|p| p.y)),
    );
    (
        Vec2::new(width, height),
        Mapping {
            scale,
            origin,
            pixels: true,
            placement: 0,
        },
    )
}

/// `widget` with its parameters at `values` and its words in `language`.
fn words_tree(
    widget: &LoadedWidget,
    values: &HashMap<ParamId, Json>,
    language: &Language,
) -> ResolvedNode {
    let mut tree = resolve_with(&widget.asset, values, &widget.library);
    crate::language::translate_tree(&mut tree, language);
    tree
}

#[expect(clippy::too_many_arguments)]
fn update_item(
    view: &mut View,
    entity: Entity,
    instance: &Instance,
    size: Option<[u32; 2]>,
    at: Option<Vec2>,
    evicted: bool,
    images: ImageSlots<'_>,
    stats: &mut Stats,
    next: &mut u64,
    scaling: ScreenScaling,
    language: &Language,
    field: Option<&Field>,
    open: Option<&Open>,
) {
    let Some((version, widget)) = &instance.widget else {
        return;
    };
    let text = crate::text_system();
    let design = widget.asset.design_size;
    let (layout_size, mapping) = layout_of(instance, design, size, at, scaling);
    let fresh = view
        .items
        .get(&entity)
        .is_none_or(|item| item.asset_version != *version || item.language != language.revision());
    let mut dirty = Dirty::Nothing;
    if fresh {
        let values = instance.values(&widget.asset);
        let tree = words_tree(widget, &values, language);
        stats.resolves += 1;
        view.items.insert(
            entity,
            ViewItem {
                tree,
                asset_version: *version,
                language: language.revision(),
                values,
                controls: ControlValues::default(),
                tracks: Vec::new(),
                animations: Vec::new(),
                layout_size,
                mapping,
                built: 0,
                revision: 0,
                primitives: Arc::from([]),
            },
        );
        dirty = Dirty::Layout;
    }
    let Some(item) = view.items.get_mut(&entity) else {
        return;
    };
    if item.built == instance.revision
        && !evicted
        && dirty == Dirty::Nothing
        && item.mapping == mapping
    {
        return;
    }
    let playbacks = &instance.animations;
    let playing =
        |(scope, id): &(Scope, AnimationId), p: &Playback| *id == p.id && *scope == p.scope;
    let same = item.animations.len() == playbacks.len()
        && item
            .animations
            .iter()
            .zip(playbacks)
            .all(|(a, p)| playing(a, p));
    if fresh || !same {
        let goes_on = |a: &(Scope, AnimationId)| playbacks.iter().any(|p| playing(a, p));
        // Another animation can move as a whole what this one moved in parts.
        let in_parts = |bound: &BoundTrack| matches!(bound.to, BoundTo::Parts(..));
        if !item.animations.iter().all(goes_on) || item.tracks.iter().any(in_parts) {
            dirty = Dirty::Resolve;
        }
        item.animations.clear();
        let now = playbacks.iter().map(|p| (p.scope.clone(), p.id));
        item.animations.extend(now);
        item.tracks = bind(widget, playbacks, &item.tree);
    }
    if !fresh || !item.tracks.is_empty() {
        for parameter in &widget.asset.parameters {
            let set = instance.parameters.value_of(&widget.asset, parameter);
            let animated = item.tracks.iter().find_map(|bound| match bound.to {
                BoundTo::Param(id, class) if id == parameter.id => {
                    let (track, t) = bound.at(widget, playbacks)?;
                    track.sample_class(class, t)
                }
                _ => None,
            });
            let value = animated
                .or_else(|| set.and_then(|v| parameter.class.coerce(v)))
                .unwrap_or_else(|| parameter.default.clone());
            if item.values.get(&parameter.id) != Some(&value) {
                let needs = apply(
                    &mut item.tree,
                    parameter.id,
                    &value,
                    language,
                    text.as_ref(),
                );
                if needs > dirty {
                    dirty = needs;
                }
                item.values.insert(parameter.id, value);
            }
        }
        if dirty == Dirty::Resolve {
            item.tree = words_tree(widget, &item.values, language);
            item.controls = ControlValues::default();
            stats.resolves += 1;
            dirty = Dirty::Layout;
        }
        if item.layout_size != layout_size {
            item.layout_size = layout_size;
            dirty = Dirty::Layout;
        }
    }
    if item.controls != instance.controls {
        // Only a scroll box's value moves anything.
        for (control, value) in instance.controls.of(widget) {
            if let Some(node) = controls::find_mut(&mut item.tree, &control.key)
                && drive(node, control.kind.prop(), value)
                && node.kind == Kind::ScrollBox
            {
                dirty = Dirty::Layout;
            }
        }
        item.controls = instance.controls.clone();
    }
    let needs = pose(
        &mut item.tree,
        &item.tracks,
        widget,
        playbacks,
        language,
        text.as_ref(),
    );
    if needs > dirty {
        dirty = needs;
    }
    item.mapping = mapping;
    if dirty >= Dirty::Layout {
        layout(&mut item.tree, layout_size, text.as_ref());
        stats.layouts += 1;
    } else if dirty == Dirty::Transform {
        place_transforms(&mut item.tree);
    }
    item.built = instance.revision;

    let mut commands = Vec::new();
    let options = DisplayOptions {
        state: PreviewState::Normal,
        placeholders: false,
        time: 0.0,
    };
    display::build_into(
        &item.tree,
        &options,
        &|node| {
            if !controls::is_operated(node.kind) {
                None
            } else if instance.pressed.as_ref() == Some(&node.key) {
                Some(PreviewState::Pressed)
            } else if instance.hovered.as_ref() == Some(&node.key) {
                Some(PreviewState::Hovered)
            } else if instance.focused.as_ref() == Some(&node.key) {
                Some(PreviewState::Focused)
            } else {
                None
            }
        },
        &|node| instance.focused.as_ref() == Some(&node.key),
        &|node| {
            field
                .filter(|f| f.widget == entity && f.node == node.key)
                .map(|f| f.shown.clone())
        },
        open.filter(|open| open.widget == entity)
            .map(|open| (open.node.as_slice(), &open.list)),
        &mut commands,
    );
    let mut primitives = Vec::with_capacity(item.primitives.len());
    paint::primitives(
        &commands,
        mapping,
        text,
        &mut |path| images(&instance.images, path),
        &mut primitives,
    );
    stats.paints += 1;
    if fresh || *item.primitives != *primitives {
        item.primitives = primitives.into();
        *next += 1;
        item.revision = *next;
    }
}

// ── The world's runtime ────────────────────────────────────────────────────

/// The runtime widgets of a world, kept on an entity of its own, so every
/// renderer of the world and its interaction see the same widgets.
#[derive(Clone, Default)]
pub struct WidgetRuntime(Arc<Mutex<WidgetScene>>);

impl WidgetRuntime {
    pub fn lock(&self) -> MutexGuard<'_, WidgetScene> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// `world`'s widget runtime, if one was made.
pub fn runtime_of(world: &World) -> Option<WidgetRuntime> {
    world
        .query::<&WidgetRuntime>()
        .next()
        .map(|(_, runtime)| runtime.clone())
}

/// Whether something staging the game shows a picture of its own on screen: a
/// subtitle or a loading screen.
pub(crate) fn is_staged(world: &World) -> bool {
    presentation::get(world)
        .is_some_and(|staged| staged.subtitle().is_some() || staged.loading().is_some())
}

/// `world`'s widget runtime, made if it has something to show and none yet.
pub fn ensure_runtime(world: &mut World) -> Option<WidgetRuntime> {
    if let Some(runtime) = runtime_of(world) {
        return Some(runtime);
    }
    if !is_staged(world) {
        world.query::<&WidgetComponent>().next()?;
    }
    let runtime = WidgetRuntime::default();
    let entity = world.spawn();
    world.insert(entity, runtime.clone());
    Some(runtime)
}
