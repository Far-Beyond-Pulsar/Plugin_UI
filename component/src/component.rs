//! The widget component: one widget a game shows, on screen or in the world.
//!
//! The component reference is the handle a script holds: it has liveness,
//! reflected methods, level authoring and the component events every other
//! component has. Parameter values that differ from the asset's defaults are
//! part of the component, so they are saved with the level.

use pulsar_findings::Message;
use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_class_derive::{component_events, engine_class, world_component};
use pulsar_reflection::{ReflectError, ReflectResult};
use pulsar_scenedb::{AssetId, AssetView, Entity, World, component_methods};
use serde_json::{Value as Json, json};
use widget_asset::model::geom::{Color, json_array2, json_array4};
use widget_asset::model::schema::ValueClass;
use widget_asset::model::{Parameter, ParameterId, WidgetAsset};

use crate::animation::{Animations, Request};
use crate::assets::{LoadedWidget, WIDGET_ASSET_KIND, widget_asset_id};
use crate::controls::{ControlKind, ControlValues};

/// The class name scripts and level files use.
pub const WIDGET_CLASS_NAME: &str = "WidgetComponent";
/// The component event a clicked button or a changed control with an action
/// raises.
pub const ON_ACTION_EVENT: &str = "WidgetComponent.on_action";
/// The component event back raises.
pub const ON_BACK_EVENT: &str = "WidgetComponent.on_back";

pulsar_world_registry::asset_path_type! {
    /// A widget file.
    pub WidgetAssetPath, empty = "No widget", extensions = ["widget"]
}

/// Parameter values that differ from the asset's defaults, by parameter name.
/// A value set by id before the widget loaded is held under that id
/// ([`ParameterId`]) until a later set writes it under the name.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct WidgetParams(pub BTreeMap<String, Json>);

impl Deref for WidgetParams {
    type Target = BTreeMap<String, Json>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl WidgetParams {
    /// The keys that name `parameter` of `asset` by id.
    fn id_keys<'a>(
        &'a self,
        asset: &'a WidgetAsset,
        parameter: &'a Parameter,
    ) -> impl Iterator<Item = (&'a String, &'a Json)> {
        self.0.iter().filter(move |(key, _)| {
            ParameterId::parse(key).is_some_and(|by_id| {
                by_id.id == parameter.id
                    && by_id
                        .widget
                        .is_none_or(|widget| widget == asset.id.as_str())
            })
        })
    }

    /// The value set for `parameter` of `asset`: the one a script set by id
    /// before the widget loaded, else the one under its name.
    pub fn value_of<'a>(
        &'a self,
        asset: &'a WidgetAsset,
        parameter: &'a Parameter,
    ) -> Option<&'a Json> {
        self.id_keys(asset, parameter)
            .next()
            .map(|(_, value)| value)
            .or_else(|| self.0.get(&parameter.name))
    }
}

fn params_to_json(params: &WidgetParams) -> ReflectResult<Json> {
    Ok(Json::Object(
        params
            .0
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    ))
}

fn params_from_json(value: Json) -> ReflectResult<WidgetParams> {
    match value {
        Json::Object(map) => Ok(WidgetParams(map.into_iter().collect())),
        Json::Null => Ok(WidgetParams::default()),
        other => Err(ReflectError::TypeMismatch {
            expected: "an object of parameter values",
            found: format!("{other:?}"),
        }),
    }
}

#[pulsar_reflection::pulsar_type(
    serialize_json_with = params_to_json,
    deserialize_json_with = params_from_json
)]
#[allow(dead_code)]
type RegisteredWidgetParams = WidgetParams;

// The inspector edits the values as one line of JSON, such as
// `{"score": "12", "bar": "#ff0000"}`: the editor knows the property's value,
// not which widget it belongs to.
pulsar_reflection::inventory::submit! {
    ui_types_common::TextEditedType {
        type_id: std::any::TypeId::of::<WidgetParams>(),
        to_text: |value| {
            let params = value.downcast_ref::<WidgetParams>()?;
            serde_json::to_string(&params.0).ok()
        },
        from_text: |line| {
            let line = line.trim();
            if line.is_empty() {
                return Ok(Box::new(WidgetParams::default()));
            }
            serde_json::from_str::<WidgetParams>(line)
                .map(|params| Box::new(params) as Box<dyn std::any::Any + Send>)
                .map_err(|error| format!("not an object of parameter values: {error}"))
        },
    }
}

/// The widget the world loaded for the component's path. Never saved.
#[derive(Clone, Default)]
pub struct BoundWidget(Option<(AssetId, u64, Arc<LoadedWidget>)>);

impl BoundWidget {
    /// The loaded widget and its content version, when it is `expected`.
    pub fn get(&self, expected: AssetId) -> Option<(u64, &Arc<LoadedWidget>)> {
        self.0
            .as_ref()
            .filter(|(id, ..)| *id == expected && !expected.is_zero())
            .map(|(_, version, widget)| (*version, widget))
    }
}

impl std::fmt::Debug for BoundWidget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some((id, version, _)) => write!(f, "BoundWidget({:032x} v{version})", id.0),
            None => f.write_str("BoundWidget(none)"),
        }
    }
}

/// The images the widget shows, as the world loaded them. Never saved.
#[derive(Clone, Debug, Default)]
pub struct BoundImages {
    /// By the path the widget or a parameter names.
    pub images: BTreeMap<String, helio_component::texture_assets::BoundTexture>,
    /// Moves when an image is bound.
    pub version: u64,
    /// How the widget wants them held (its component's choice).
    pub options: helio_component::texture_options::TextureOptions,
}

#[engine_class(category = "UI", clone, debug, serialize, deserialize)]
#[category("Widget", category_color = "#9B7BFF")]
#[category("Screen", category_color = "#38BDF8")]
#[category("World", category_color = "#34D399")]
#[category("Parameters", category_color = "#FBBF24")]
#[serde(default)]
pub struct WidgetComponent {
    /// Hold the image compressed in video memory (see
    /// `helio_component::texture_options`).
    #[property(category = "World")]
    pub texture_compressed: bool,
    /// The largest side, in texels, the GPU holds the image at; 0 for no
    /// limit of this component's own.
    #[property(min = 0, max = 16384, category = "World")]
    pub texture_max_size: i32,
    /// Whether the widget is shown and takes clicks. Off until something turns
    /// it on, so a widget never covers the editor's viewport: the Blueprint of
    /// the class that holds it enables it (Set Enabled) when it wants it shown.
    #[property(category = "Widget")]
    pub enabled: bool,
    /// The widget file.
    #[property(category = "Widget")]
    pub widget_asset: WidgetAssetPath,
    /// Draw order among screen widgets: higher draws on top.
    #[property(min = -100000, max = 100000, category = "Widget")]
    pub z_order: i32,
    /// Off: on screen. On: in the world, at the object.
    #[property(category = "Widget")]
    pub world_space: bool,
    /// Screen: stay while a cutscene hides the HUD (a skip prompt, a pause
    /// menu).
    #[property(category = "Widget")]
    pub stays_in_cutscenes: bool,
    /// Shown only in a game on a phone or tablet (Android, iOS): for on-screen
    /// sticks and buttons.
    #[property(category = "Widget")]
    pub touch_only: bool,
    /// Screen: the point of the viewport (0 to 1) the widget is placed
    /// against, and the same point of the widget.
    #[property(category = "Screen")]
    pub screen_anchor: [f32; 2],
    /// Screen: moved from the anchor by this, in design units.
    #[property(category = "Screen")]
    pub screen_position: [f32; 2],
    /// Screen: the widget's size in design units; zero on an axis fills the
    /// viewport on it (see `follow_object` for a widget that follows).
    #[property(category = "Screen")]
    pub screen_size: [f32; 2],
    /// Screen: a factor on top of the scale that fits the design height to
    /// the viewport.
    #[property(min = 0.05, max = 20.0, step = 0.05, category = "Screen")]
    pub screen_scale: f32,
    /// Screen: stay on the object as the camera sees it. The widget's
    /// `screen_anchor` point sits on the object's place in the picture, moved
    /// by `screen_position`, and a size of zero is the widget's own design
    /// size. It is drawn over the scene, keeps its size at any distance and is
    /// hidden while the object is behind the camera.
    #[property(category = "Screen")]
    pub follow_object: bool,
    /// Screen, following its object: stop at the edge of the picture instead of
    /// leaving it, also for an object behind the camera (on the side it is on).
    #[property(category = "Screen")]
    pub keep_on_screen: bool,
    /// World: the widget's width in metres (its height follows the design
    /// size's proportions). With a constant screen size, its width one metre
    /// away.
    #[property(min = 0.001, max = 10000.0, step = 0.05, category = "World")]
    pub world_width: f32,
    /// World: turn to face the camera.
    #[property(category = "World")]
    pub face_camera: bool,
    /// World: keep the same size on screen at any distance.
    #[property(category = "World")]
    pub constant_screen_size: bool,
    /// Values for the widget's parameters, where they differ from the asset.
    #[property(category = "Parameters")]
    pub parameters: WidgetParams,
    /// The loaded widget. Never authored.
    #[serde(skip)]
    pub asset: BoundWidget,
    /// The loaded images. Never authored.
    #[serde(skip)]
    pub images: BoundImages,
    /// The values the player or a script gave the controls (sliders, check
    /// boxes, text inputs, combo boxes and scroll boxes) that no parameter is
    /// linked to. Never saved.
    #[serde(skip)]
    pub controls: ControlValues,
    /// The animations that play or hold a pose. Never saved.
    #[serde(skip)]
    pub animations: Animations,
    /// What a script asked of the focus. Never saved.
    #[serde(skip)]
    pub focus_request: FocusRequest,
    /// The button or control of this widget that has the focus, by name; empty when
    /// none does. Written by the interaction system. Never saved.
    #[serde(skip)]
    pub focused_button: String,
}

/// What a script last asked of the focus. Never saved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FocusRequest {
    /// Counts up across every component, so the newest request wins.
    pub seq: u64,
    /// The button or control to focus (empty: the widget's first); `None` to
    /// let go.
    pub button: Option<String>,
}

impl FocusRequest {
    fn new(button: Option<String>) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        Self {
            seq: SEQ.fetch_add(1, Ordering::Relaxed) + 1,
            button,
        }
    }
}

/// The project settings new components of this kind take their texture
/// choice from.
pub const TEXTURE_SETTINGS_OWNER: &str = "widget_textures";

/// Registers [`TEXTURE_SETTINGS_OWNER`] (the plugin root submits it).
pub fn register_texture_settings(cfg: &'static engine_state::settings::ConfigManager) {
    helio_component::texture_options::register_settings(
        cfg,
        TEXTURE_SETTINGS_OWNER,
        "Widget Textures",
        "widgets",
    );
}

/// Gives a new component the project's texture choice (the plugin root
/// submits it as a `NewComponentRegistration`).
pub fn seed_new(value: &mut dyn std::any::Any) {
    if let Some(component) = value.downcast_mut::<WidgetComponent>() {
        let options =
            helio_component::texture_options::TextureOptions::from_project(TEXTURE_SETTINGS_OWNER);
        component.texture_compressed = options.compressed;
        component.texture_max_size = options.max_size as i32;
    }
}

impl WidgetComponent {
    /// How this component wants its images held.
    pub fn texture_options(&self) -> helio_component::texture_options::TextureOptions {
        helio_component::texture_options::TextureOptions::new(
            self.texture_compressed,
            self.texture_max_size,
        )
    }
}

impl Default for WidgetComponent {
    fn default() -> Self {
        Self {
            texture_compressed: true,
            texture_max_size: 0,
            enabled: false,
            widget_asset: Default::default(),
            z_order: 0,
            world_space: false,
            stays_in_cutscenes: false,
            touch_only: false,
            screen_anchor: [0.0, 0.0],
            screen_position: [0.0, 0.0],
            screen_size: [0.0, 0.0],
            screen_scale: 1.0,
            follow_object: false,
            keep_on_screen: false,
            world_width: 2.0,
            face_camera: true,
            constant_screen_size: false,
            parameters: Default::default(),
            asset: Default::default(),
            images: Default::default(),
            controls: Default::default(),
            animations: Default::default(),
            focus_request: Default::default(),
            focused_button: Default::default(),
        }
    }
}

impl WidgetComponent {
    /// The loaded widget and its version, once the world loaded the path's.
    pub fn loaded(&self) -> Option<(u64, &Arc<LoadedWidget>)> {
        self.asset.get(widget_asset_id(&self.widget_asset))
    }

    /// Why `value` cannot be set as `class` parameter `name` of the loaded
    /// widget, or the value as stored. Unchecked (accepted as given) while
    /// the widget is not loaded; the runtime checks it when it loads.
    pub fn check_parameter(
        &self,
        name: &str,
        class: ValueClass,
        value: &Json,
    ) -> Result<Json, Message> {
        let stored = class.coerce(value).ok_or_else(|| {
            Message::new(
                "UiEditor.Problem.NotAValue",
                "%{value} is not a %{class} value",
            )
            .with("value", value)
            .with_part("class", class.message())
        })?;
        let Some((_, widget)) = self.loaded() else {
            return Ok(stored);
        };
        let Some(parameter) = widget.asset.parameter_ref(name) else {
            return Err(Message::new(
                "UiEditor.Problem.NoParameterNamed",
                "the widget has no parameter `%{name}`",
            )
            .with("name", name));
        };
        if parameter.class != class {
            return Err(Message::new(
                "UiEditor.Problem.UsedAs",
                "parameter `%{name}` is %{is} and was used as %{used}",
            )
            .with("name", name)
            .with_part("is", parameter.class.message())
            .with_part("used", class.message()));
        }
        Ok(stored)
    }

    fn report(&self, name: &str, problem: Message) {
        let asset: &str = &self.widget_asset;
        crate::report::once(
            format!("parameter|{asset}|{name}|{}", problem.english()),
            asset,
            Message::new(
                "UiEditor.Problem.ParameterTitle",
                "Widget %{path}, parameter `%{name}`: %{problem}",
            )
            .with("path", asset)
            .with("name", name)
            .with_part("problem", problem),
            Message::new(
                "UiEditor.Problem.ValueIgnored",
                "A script or a level sets a parameter the widget cannot take; the value was ignored.",
            ),
        );
    }

    /// Set a parameter of the widget on `entity`. Setting the value it
    /// already has writes nothing.
    pub fn set_parameter(
        world: &mut World,
        entity: Entity,
        name: &str,
        class: ValueClass,
        value: Json,
    ) -> Result<(), String> {
        let component = world
            .get::<WidgetComponent>(entity)
            .ok_or("the object has no widget component")?;
        let stored = match component.check_parameter(name, class, &value) {
            Ok(stored) => stored,
            Err(problem) => {
                component.report(name, problem);
                return Ok(());
            }
        };
        // Once the widget is loaded the value goes under the parameter's name,
        // whichever way it was named, replacing what was held under its id.
        let (key, held_by_id, current) = match component.loaded() {
            Some((_, widget)) => match widget.asset.parameter_ref(name) {
                Some(p) => (
                    p.name.clone(),
                    component
                        .parameters
                        .id_keys(&widget.asset, p)
                        .map(|(key, _)| key.clone())
                        .collect::<Vec<_>>(),
                    Some(
                        component
                            .parameters
                            .value_of(&widget.asset, p)
                            .unwrap_or(&p.default),
                    ),
                ),
                // `check_parameter` has refused this already.
                None => return Ok(()),
            },
            None => (name.to_string(), Vec::new(), component.parameters.get(name)),
        };
        if current == Some(&stored) {
            return Ok(());
        }
        let mut component = world
            .get_mut::<WidgetComponent>(entity)
            .ok_or("the object has no widget component")?;
        for held in held_by_id {
            component.parameters.0.remove(&held);
        }
        component.parameters.0.insert(key, stored);
        Ok(())
    }

    /// The value parameter `name` has: what was set, else the asset's
    /// default. A wrong name or class is reported once and reads as the
    /// class's default.
    pub fn parameter_value(&self, name: &str, class: ValueClass) -> Json {
        let set = self.parameters.get(name);
        if let Some((_, widget)) = self.loaded() {
            match widget.asset.parameter_ref(name) {
                Some(p) if p.class == class => {
                    return self
                        .parameters
                        .value_of(&widget.asset, p)
                        .and_then(|v| class.coerce(v))
                        .unwrap_or_else(|| p.default.clone());
                }
                Some(p) => self.report(
                    name,
                    Message::new(
                        "UiEditor.Problem.ReadAs",
                        "it is %{is} and was read as %{used}",
                    )
                    .with_part("is", p.class.message())
                    .with_part("used", class.message()),
                ),
                None => self.report(
                    name,
                    Message::new(
                        "UiEditor.Problem.NoSuchParameter",
                        "the widget has no such parameter",
                    ),
                ),
            }
            return class.default_value();
        }
        set.and_then(|v| class.coerce(v))
            .unwrap_or_else(|| class.default_value())
    }
}

#[component_methods]
impl WidgetComponent {
    /// Set a number parameter.
    #[world_method(category = "Widget")]
    fn set_number(
        world: &mut World,
        entity: Entity,
        name: String,
        value: f64,
    ) -> Result<(), String> {
        Self::set_parameter(world, entity, &name, ValueClass::Float, json!(value))
    }

    /// Set an integer parameter.
    #[world_method(category = "Widget")]
    fn set_integer(
        world: &mut World,
        entity: Entity,
        name: String,
        value: i64,
    ) -> Result<(), String> {
        Self::set_parameter(world, entity, &name, ValueClass::Int, json!(value))
    }

    /// Set a text parameter.
    #[world_method(category = "Widget")]
    fn set_text(
        world: &mut World,
        entity: Entity,
        name: String,
        value: String,
    ) -> Result<(), String> {
        Self::set_parameter(world, entity, &name, ValueClass::Text, json!(value))
    }

    /// Set a boolean parameter.
    #[world_method(category = "Widget")]
    fn set_bool(
        world: &mut World,
        entity: Entity,
        name: String,
        value: bool,
    ) -> Result<(), String> {
        Self::set_parameter(world, entity, &name, ValueClass::Bool, json!(value))
    }

    /// Set a colour parameter, as `#rrggbb` or `#rrggbbaa`.
    #[world_method(category = "Widget")]
    fn set_color(
        world: &mut World,
        entity: Entity,
        name: String,
        value: String,
    ) -> Result<(), String> {
        Self::set_parameter(world, entity, &name, ValueClass::Color, json!(value))
    }

    /// Set an image parameter to a project-relative image path.
    #[world_method(category = "Widget")]
    fn set_image(
        world: &mut World,
        entity: Entity,
        name: String,
        value: String,
    ) -> Result<(), String> {
        Self::set_parameter(world, entity, &name, ValueClass::Image, json!(value))
    }

    /// Set a two-number parameter.
    #[world_method(category = "Widget")]
    fn set_vec2(
        world: &mut World,
        entity: Entity,
        name: String,
        x: f64,
        y: f64,
    ) -> Result<(), String> {
        Self::set_parameter(world, entity, &name, ValueClass::Vec2, json!([x, y]))
    }

    /// Set a margins parameter: its four numbers, as the Details panel lists
    /// them (left, top, right and bottom for a padding).
    #[world_method(category = "Widget")]
    fn set_margins(
        world: &mut World,
        entity: Entity,
        name: String,
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
    ) -> Result<(), String> {
        let value = json!([left, top, right, bottom]);
        Self::set_parameter(world, entity, &name, ValueClass::Quad, value)
    }

    /// Set a choice parameter to one of its values.
    #[world_method(category = "Widget")]
    fn set_choice(
        world: &mut World,
        entity: Entity,
        name: String,
        value: String,
    ) -> Result<(), String> {
        Self::set_parameter(world, entity, &name, ValueClass::Choice, json!(value))
    }

    /// Give the keyboard and gamepad focus to the button or control with this
    /// name, or to the widget's first one when the name is empty.
    #[world_method(category = "Widget")]
    fn set_focus(world: &mut World, entity: Entity, button: String) -> Result<(), String> {
        Self::ask_focus(world, entity, Some(button))
    }

    /// Take the focus away from this widget.
    #[world_method(category = "Widget")]
    fn clear_focus(world: &mut World, entity: Entity) -> Result<(), String> {
        Self::ask_focus(world, entity, None)
    }

    /// The name of this widget's focused button or control; empty when none
    /// is.
    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_focus(&self) -> String {
        self.focused_button.clone()
    }

    /// Move the slider with this name to a value.
    #[world_method(category = "Widget")]
    pub fn set_slider_value(
        world: &mut World,
        entity: Entity,
        name: String,
        value: f64,
    ) -> Result<(), String> {
        Self::set_control(world, entity, &name, ControlKind::Slider, &json!(value))
    }

    /// The value of the slider with this name.
    #[reflect_method(side_effect_free, category = "Widget")]
    pub fn get_slider_value(&self, name: String) -> f64 {
        self.control_value(&name, ControlKind::Slider)
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
    }

    /// Tick or untick the check box with this name.
    #[world_method(category = "Widget")]
    pub fn set_checked(
        world: &mut World,
        entity: Entity,
        name: String,
        checked: bool,
    ) -> Result<(), String> {
        Self::set_control(world, entity, &name, ControlKind::CheckBox, &json!(checked))
    }

    /// Whether the check box with this name is ticked.
    #[reflect_method(side_effect_free, category = "Widget")]
    pub fn is_checked(&self, name: String) -> bool {
        self.control_value(&name, ControlKind::CheckBox)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Set what the text input with this name holds.
    #[world_method(category = "Widget")]
    pub fn set_input_text(
        world: &mut World,
        entity: Entity,
        name: String,
        text: String,
    ) -> Result<(), String> {
        Self::set_control(world, entity, &name, ControlKind::TextInput, &json!(text))
    }

    /// What the text input with this name holds.
    #[reflect_method(side_effect_free, category = "Widget")]
    pub fn get_input_text(&self, name: String) -> String {
        self.control_value(&name, ControlKind::TextInput)
            .map(text_of)
            .unwrap_or_default()
    }

    /// Choose an option of the combo box with this name, by its number from 0;
    /// -1 for none.
    #[world_method(category = "Widget")]
    pub fn set_selected_option(
        world: &mut World,
        entity: Entity,
        name: String,
        index: i64,
    ) -> Result<(), String> {
        Self::set_control(world, entity, &name, ControlKind::ComboBox, &json!(index))
    }

    /// The number of the chosen option of the combo box with this name, from
    /// 0; -1 when none is.
    #[reflect_method(side_effect_free, category = "Widget")]
    pub fn get_selected_option(&self, name: String) -> i64 {
        self.control_value(&name, ControlKind::ComboBox)
            .and_then(|v| v.as_i64())
            .unwrap_or(-1)
    }

    /// Scroll the scroll box with this name to a distance from its start.
    #[world_method(category = "Widget")]
    pub fn set_scroll_offset(
        world: &mut World,
        entity: Entity,
        name: String,
        offset: f64,
    ) -> Result<(), String> {
        Self::set_control(world, entity, &name, ControlKind::ScrollBox, &json!(offset))
    }

    /// How far the scroll box with this name is scrolled.
    #[reflect_method(side_effect_free, category = "Widget")]
    pub fn get_scroll_offset(&self, name: String) -> f64 {
        self.control_value(&name, ControlKind::ScrollBox)
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
    }

    /// Play the animation with this name: from where it was paused, else from
    /// its start (from its end when its speed is negative).
    #[world_method(category = "Widget")]
    pub fn play_animation(world: &mut World, entity: Entity, name: String) -> Result<(), String> {
        Self::animate(world, entity, &name, Request::Play)
    }

    /// Hold the animation with this name where it is.
    #[world_method(category = "Widget")]
    pub fn pause_animation(world: &mut World, entity: Entity, name: String) -> Result<(), String> {
        Self::animate(world, entity, &name, Request::Pause)
    }

    /// Stop the animation with this name, and show the widget without it.
    #[world_method(category = "Widget")]
    pub fn stop_animation(world: &mut World, entity: Entity, name: String) -> Result<(), String> {
        Self::animate(world, entity, &name, Request::Stop)
    }

    /// Put the animation with this name at a time in seconds. It raises no
    /// marker event on the way, and one that was not playing holds there.
    #[world_method(category = "Widget")]
    pub fn seek_animation(
        world: &mut World,
        entity: Entity,
        name: String,
        seconds: f64,
    ) -> Result<(), String> {
        Self::animate(world, entity, &name, Request::Seek(seconds))
    }

    /// Set how fast the animation with this name plays: 1 as authored, 2 twice
    /// as fast, below 0 backwards.
    #[world_method(category = "Widget")]
    pub fn set_animation_speed(
        world: &mut World,
        entity: Entity,
        name: String,
        speed: f64,
    ) -> Result<(), String> {
        Self::animate(world, entity, &name, Request::Speed(speed))
    }

    /// Whether the animation with this name is playing.
    #[reflect_method(side_effect_free, category = "Widget")]
    pub fn is_animation_playing(&self, name: String) -> bool {
        self.is_animating(&name)
    }

    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_number(&self, name: String) -> f64 {
        self.parameter_value(&name, ValueClass::Float)
            .as_f64()
            .unwrap_or(0.0)
    }

    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_integer(&self, name: String) -> i64 {
        self.parameter_value(&name, ValueClass::Int)
            .as_i64()
            .unwrap_or(0)
    }

    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_text(&self, name: String) -> String {
        text_of(self.parameter_value(&name, ValueClass::Text))
    }

    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_bool(&self, name: String) -> bool {
        self.parameter_value(&name, ValueClass::Bool)
            .as_bool()
            .unwrap_or(false)
    }

    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_color(&self, name: String) -> String {
        let value = text_of(self.parameter_value(&name, ValueClass::Color));
        Color::from_hex(&value).map_or(value, |c| c.to_hex())
    }

    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_image(&self, name: String) -> String {
        text_of(self.parameter_value(&name, ValueClass::Image))
    }

    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_vec2(&self, name: String) -> glam::Vec2 {
        json_array2(&self.parameter_value(&name, ValueClass::Vec2))
            .map_or(glam::Vec2::ZERO, glam::Vec2::from_array)
    }

    /// The four numbers of a margins parameter: left, top, right and bottom
    /// of a padding are `x`, `y`, `z` and `w`.
    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_margins(&self, name: String) -> glam::Vec4 {
        json_array4(&self.parameter_value(&name, ValueClass::Quad))
            .map_or(glam::Vec4::ZERO, glam::Vec4::from_array)
    }

    #[reflect_method(side_effect_free, category = "Widget")]
    fn get_choice(&self, name: String) -> String {
        text_of(self.parameter_value(&name, ValueClass::Choice))
    }
}

impl WidgetComponent {
    /// What the `set_focus` and `clear_focus` script methods do: ask the
    /// interaction system for the focus (`Some` button name, empty for the
    /// widget's first) or to let go of it (`None`).
    pub fn ask_focus(
        world: &mut World,
        entity: Entity,
        button: Option<String>,
    ) -> Result<(), String> {
        world
            .get_mut::<WidgetComponent>(entity)
            .ok_or("the object has no widget component")?
            .focus_request = FocusRequest::new(button);
        Ok(())
    }
}

fn text_of(value: Json) -> String {
    match value {
        Json::String(text) => text,
        _ => String::new(),
    }
}

#[world_component]
impl WidgetComponent {}

/// What `on_action` carries: which button was clicked, or which control the
/// player changed.
#[engine_class(no_register)]
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WidgetAction {
    /// Its `action` property.
    #[property]
    pub action: String,
    /// Its name in the widget.
    #[property]
    pub node: String,
}

#[component_events(class = "WidgetComponent")]
pub trait WidgetEvents {
    #[bp_event]
    fn on_action() -> WidgetAction {}

    /// Back (Escape, the controller's right face button) was pressed on this
    /// widget.
    #[bp_event]
    fn on_back() -> WidgetAction {}
}

/// Queue `on_action` of the widget on `instance`; it is delivered on the
/// instance's and its object's channels at the next flush.
pub fn queue_action(world: &mut World, instance: Entity, action: WidgetAction) {
    queue_widget_event(world, instance, ON_ACTION_EVENT, action);
}

/// Queue `on_back` of the widget on `instance`, as [`queue_action`] does.
pub fn queue_back(world: &mut World, instance: Entity, back: WidgetAction) {
    queue_widget_event(world, instance, ON_BACK_EVENT, back);
}

fn queue_widget_event(world: &mut World, instance: Entity, event: &str, action: WidgetAction) {
    let encoded =
        pulsar_world_registry::pulsar_script_vm::TypeRegistry::global().encode_event_value(
            &pulsar_world_registry::pulsar_script_vm::Object::new("WidgetAction", action),
        );
    match encoded {
        Ok(bytes) => pulsar_world_registry::queue_component_event(
            world,
            instance,
            event,
            vec![pulsar_events::gamma::DynValue::Bytes(bytes)],
        ),
        Err(error) => tracing::warn!(%error, "a widget action could not be encoded"),
    }
}

// ── Assets ─────────────────────────────────────────────────────────────────

/// Every image path the component shows: the loaded widget's, then the image
/// parameters set on it.
pub fn image_paths(component: &WidgetComponent) -> Vec<String> {
    let Some((_, widget)) = component.loaded() else {
        return Vec::new();
    };
    let mut paths = widget.images.clone();
    for parameter in &widget.asset.parameters {
        if parameter.class == ValueClass::Image {
            if let Some(path) = component
                .parameters
                .value_of(&widget.asset, parameter)
                .and_then(Json::as_str)
                .filter(|p| !p.trim().is_empty())
            {
                if !paths.iter().any(|p| p == path) {
                    paths.push(path.to_string());
                }
            }
        }
    }
    paths
}

/// The world counts the widget and the images it shows as the component's
/// references, whatever wrote the value, and binds them when they load.
fn collect_widget_handles(
    value: *const (),
    out: &mut Vec<pulsar_scenedb::handle_ledger::HandleId>,
) {
    // SAFETY: SceneDB reaches this only through `WidgetComponent`'s own
    // `ComponentId`, with a pointer to a live value.
    let component = unsafe { &*(value as *const WidgetComponent) };
    out.push(widget_asset_id(&component.widget_asset).handle());
    for path in image_paths(component) {
        helio_component::texture_assets::collect_texture(&path, out);
    }
}

pulsar_scenedb::pulsar_reflection::inventory::submit! {
    pulsar_scenedb::handle_ledger::HandleLedgerRegistration {
        component_id: pulsar_scenedb::component_id::<WidgetComponent>,
        collect_from_value: collect_widget_handles,
    }
}

fn bind_widget(component: &mut WidgetComponent, view: &AssetView) {
    if view.id.is_zero() || view.id != widget_asset_id(&component.widget_asset) {
        return;
    }
    match view.payload::<LoadedWidget>() {
        Some(widget) => {
            component.asset = BoundWidget(Some((view.id, view.version, widget)));
            component.take_waiting_controls();
        }
        None => {
            let path: &str = &component.widget_asset;
            crate::report::once(
                format!("load|{path}"),
                path,
                Message::new(
                    "UiEditor.Problem.NotLoaded",
                    "Widget %{path} did not load: %{state}",
                )
                .with("path", path)
                .with("state", format!("{:?}", view.state)),
                Message::new(
                    "UiEditor.Problem.FileUnreadable",
                    "The widget file is missing or unreadable.",
                ),
            );
            component.asset = BoundWidget(None);
        }
    }
}

#[cfg(feature = "gpu")]
fn bind_image(component: &mut WidgetComponent, view: &AssetView) {
    for path in image_paths(component) {
        if helio_component::texture_assets::texture_asset_id_of(&path) != view.id {
            continue;
        }
        let mut bound = component.images.images.remove(&path).unwrap_or_default();
        helio_component::texture_assets::bind_texture(&mut bound, &path, view, "widget");
        component.images.images.insert(path, bound);
        component.images.version += 1;
    }
}

/// Registers how a widget component takes in its loaded widget and images.
pub(crate) fn register_bindings() {
    pulsar_scenedb::register_binding::<WidgetComponent>(WIDGET_ASSET_KIND, bind_widget);
    #[cfg(feature = "gpu")]
    pulsar_scenedb::register_binding::<WidgetComponent>(
        helio_component::texture_assets::TEXTURE_ASSET_KIND,
        bind_image,
    );
}
