//! The events of a widget's buttons and controls (sliders, check boxes,
//! text inputs, combo boxes and scroll boxes): each one of the widget a component shows raises its own
//! events, so a script binds each one separately.
//!
//! Which events a component offers depends on the `.widget` asset it names
//! (the root plugin registers the asset kind's source for the editor, see
//! `ui_editor_plugin`). Their names are
//! `widget::<widget id>.<node>.<phase>`: the widget's id and the button's or
//! control's node ids, so renaming the file, the node or its `action` breaks no
//! binding. `changed` and `committed` carry the control's value. They are delivered on the component's channel and its object's,
//! as every component event is. A session declares the events of every
//! widget of the project before scripts link ([`declare_project_events`]).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use pulsar_events::gamma::{DynValue, EventDescriptor, FieldType};
use pulsar_events::{EventCategory, EventHub};
use pulsar_scenedb::{Entity, World};
use serde_json::Value as Json;
use widget_asset::controls::ControlKind;
use widget_asset::library::Library;
use widget_asset::model::schema::Kind;
use widget_asset::model::validate::WidgetSource;
use widget_asset::model::{Animation, AnimationId, NodeId, PlayMode, WidgetAsset, WidgetId};
use widget_asset::resolve::animated_instances;

use crate::animation::Moment;

/// The namespace of the events.
pub const NAMESPACE: &str = "widget";

/// What happens to a button or a control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonPhase {
    /// Pressed and released over the button.
    Clicked,
    Pressed,
    /// The press ended, over the button or not.
    Released,
    /// The pointer came over the button.
    Hovered,
    Unhovered,
    /// The keyboard and gamepad focus came to the button.
    Focused,
    Unfocused,
    /// The player changed the control's value; a slider raises it all along a
    /// drag and a text input at each character.
    Changed,
    /// The player is done changing the value: let go of the slider, pressed
    /// Enter in the text input or left it.
    Committed,
}

impl ButtonPhase {
    pub const ALL: [ButtonPhase; 9] = [
        Self::Clicked,
        Self::Pressed,
        Self::Released,
        Self::Hovered,
        Self::Unhovered,
        Self::Focused,
        Self::Unfocused,
        Self::Changed,
        Self::Committed,
    ];

    /// What can happen to a node of `kind`.
    pub fn of(kind: Kind) -> &'static [ButtonPhase] {
        match ControlKind::of(kind) {
            _ if kind == Kind::Button => &[
                Self::Clicked,
                Self::Pressed,
                Self::Released,
                Self::Hovered,
                Self::Unhovered,
                Self::Focused,
                Self::Unfocused,
            ],
            // A tick or a choice is one change: there is nothing to be done with.
            Some(ControlKind::CheckBox | ControlKind::ComboBox) => &[
                Self::Changed,
                Self::Hovered,
                Self::Unhovered,
                Self::Focused,
                Self::Unfocused,
            ],
            Some(ControlKind::Slider | ControlKind::TextInput) => &[
                Self::Changed,
                Self::Committed,
                Self::Hovered,
                Self::Unhovered,
                Self::Focused,
                Self::Unfocused,
            ],
            Some(ControlKind::ScrollBox) => &[Self::Changed],
            None => &[],
        }
    }

    /// Whether the event carries the control's value.
    pub fn has_value(self) -> bool {
        matches!(self, Self::Changed | Self::Committed)
    }

    /// The last part of the event's name.
    pub fn key(self) -> &'static str {
        match self {
            Self::Clicked => "clicked",
            Self::Pressed => "pressed",
            Self::Released => "released",
            Self::Hovered => "hovered",
            Self::Unhovered => "unhovered",
            Self::Focused => "focused",
            Self::Unfocused => "unfocused",
            Self::Changed => "changed",
            Self::Committed => "committed",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Clicked => "Clicked",
            Self::Pressed => "Pressed",
            Self::Released => "Released",
            Self::Hovered => "Hovered",
            Self::Unhovered => "Unhovered",
            Self::Focused => "Focused",
            Self::Unfocused => "Unfocused",
            Self::Changed => "Changed",
            Self::Committed => "Committed",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|phase| phase.key() == key)
    }
}

/// A button or control of a widget, instanced widgets' included.
#[derive(Clone, Debug, PartialEq)]
pub struct OperatedDecl {
    /// The chain of node ids from the widget down to it.
    pub key: Vec<NodeId>,
    pub name: String,
    pub kind: Kind,
}

/// Every button and control of `widget`, in tree order; `library` holds the widgets it
/// instances.
pub fn operated(widget: &WidgetAsset, library: &dyn WidgetSource) -> Vec<OperatedDecl> {
    let mut found = Vec::new();
    widget_asset::resolve::resolve(widget, library).walk(&mut |node| {
        if node.kind == Kind::Button || ControlKind::of(node.kind).is_some() {
            found.push(OperatedDecl {
                key: node.key.clone(),
                name: node.name.clone(),
                kind: node.kind,
            });
        }
    });
    found
}

/// A button's or control's stable part of its event names.
pub fn button_id(key: &[NodeId]) -> String {
    key.iter()
        .map(|id| id.0.to_string())
        .collect::<Vec<_>>()
        .join("-")
}

/// The event's name without its namespace.
fn local_name(widget: &WidgetId, key: &[NodeId], phase: ButtonPhase) -> String {
    format!("{}.{}.{}", widget.as_str(), button_id(key), phase.key())
}

/// The name the event is published under.
pub fn event_name(widget: &WidgetId, key: &[NodeId], phase: ButtonPhase) -> String {
    format!("{NAMESPACE}::{}", local_name(widget, key, phase))
}

/// The event's schema. A button's carries no values: which button and what
/// happened are the event itself. A control's change carries its value.
pub fn descriptor(
    widget: &WidgetId,
    key: &[NodeId],
    kind: Kind,
    phase: ButtonPhase,
) -> EventDescriptor {
    let value = match ControlKind::of(kind).filter(|_| phase.has_value()) {
        Some(ControlKind::Slider) => Some(("value", FieldType::F64)),
        Some(ControlKind::CheckBox) => Some(("checked", FieldType::Bool)),
        Some(ControlKind::TextInput) => Some(("text", FieldType::Str)),
        Some(ControlKind::ComboBox) => Some(("index", FieldType::I64)),
        Some(ControlKind::ScrollBox) => Some(("offset", FieldType::F64)),
        None => None,
    };
    EventDescriptor::dynamic_in(NAMESPACE, local_name(widget, key, phase), value)
        .expect("widget is a valid namespace")
}

/// The event of an animation, without its namespace. One of an instance at
/// `scope` names the instance by its node ids.
fn animation_local_name(
    widget: &WidgetId,
    scope: &[NodeId],
    animation: AnimationId,
    moment: Moment,
) -> String {
    let widget = widget.as_str();
    let id = match scope {
        [] => animation.0.to_string(),
        _ => format!("{}_{}", button_id(scope), animation.0),
    };
    match moment {
        Moment::Finished => format!("{widget}.anim.{id}.finished"),
        Moment::Marker(marker) => format!("{widget}.anim.{id}.marker.{marker}"),
    }
}

/// The name an animation's event is published under. It holds ids, so
/// renaming the animation or the marker breaks no binding.
pub fn animation_event_name(widget: &WidgetId, animation: AnimationId, moment: Moment) -> String {
    nested_animation_event_name(widget, &[], animation, moment)
}

/// [`animation_event_name`] for an animation of the instance at `scope` of
/// `widget` (the widget's own when empty).
pub fn nested_animation_event_name(
    widget: &WidgetId,
    scope: &[NodeId],
    animation: AnimationId,
    moment: Moment,
) -> String {
    let local = animation_local_name(widget, scope, animation, moment);
    format!("{NAMESPACE}::{local}")
}

/// The event's schema: what happened is the event itself.
pub fn animation_descriptor(
    widget: &WidgetId,
    animation: AnimationId,
    moment: Moment,
) -> EventDescriptor {
    nested_animation_descriptor(widget, &[], animation, moment)
}

/// [`animation_descriptor`] for an animation of the instance at `scope`.
pub fn nested_animation_descriptor(
    widget: &WidgetId,
    scope: &[NodeId],
    animation: AnimationId,
    moment: Moment,
) -> EventDescriptor {
    let name = animation_local_name(widget, scope, animation, moment);
    EventDescriptor::dynamic_in(NAMESPACE, name, None::<(&str, FieldType)>)
        .expect("widget is a valid namespace")
}

/// Every event `animation` raises.
pub fn moments(animation: &Animation) -> impl Iterator<Item = Moment> + '_ {
    // One that goes round has no end.
    let ends = animation.mode == PlayMode::Once;
    let markers = animation.markers.iter().map(|m| Moment::Marker(m.id));
    ends.then_some(Moment::Finished).into_iter().chain(markers)
}

/// A scan made before a session starts, off the thread that starts it.
static AHEAD: Mutex<Option<(PathBuf, Library)>> = Mutex::new(None);

/// Scan `root` now for the next [`declare_project_events`] of it.
pub fn scan_ahead(root: &Path) {
    let library = Library::scan(root);
    *AHEAD.lock().unwrap_or_else(PoisonError::into_inner) = Some((root.to_path_buf(), library));
}

fn take_ahead(root: &Path) -> Option<Library> {
    let mut ahead = AHEAD.lock().unwrap_or_else(PoisonError::into_inner);
    ahead
        .take_if(|(kept_root, _)| kept_root.as_path() == root)
        .map(|(_, library)| library)
}

/// Declare the button, control and animation events of every widget of the project at `root` on
/// `hub` (idempotent), before any script links: a class can handle a button
/// of a widget that has not been shown yet. Returns how many buttons and
/// controls.
pub fn declare_project_events(hub: &EventHub, root: &Path) -> usize {
    profiling::profile_scope!("Widget::declare_project_events");
    let library = take_ahead(root).unwrap_or_else(|| Library::scan(root));
    let mut count = 0;
    for entry in library.entries() {
        let widget = &entry.widget;
        let inner = animated_instances(widget, &library);
        let inner = inner.iter().map(|i| (&i.scope[..], &*i.widget));
        for (scope, asset) in inner.chain([(&[][..], &**widget)]) {
            for animation in &asset.animations {
                for moment in moments(animation) {
                    let declared = hub.register(
                        nested_animation_descriptor(&widget.id, scope, animation.id, moment),
                        EventCategory::Custom("Widgets".into()),
                    );
                    if let Err(error) = declared {
                        tracing::warn!(%error, animation = %animation.name, "an animation's event could not be declared");
                    }
                }
            }
        }
        for node in operated(widget, &library) {
            count += 1;
            for &phase in ButtonPhase::of(node.kind) {
                let declared = hub.register(
                    descriptor(&widget.id, &node.key, node.kind, phase),
                    EventCategory::Custom("Widgets".into()),
                );
                if let Err(error) = declared {
                    tracing::warn!(%error, node = %node.name, "a widget's event could not be declared");
                }
            }
        }
    }
    count
}

/// Queue the button event of the widget component `instance`; it is delivered
/// at the next flush.
pub fn queue_button_event(
    world: &mut World,
    instance: Entity,
    widget: &WidgetId,
    key: &[NodeId],
    phase: ButtonPhase,
) {
    pulsar_world_registry::queue_component_event(
        world,
        instance,
        event_name(widget, key, phase),
        Vec::new(),
    );
}

/// Queue the event of a control that `value` was given to, as
/// [`queue_button_event`] does; `phase` is one that carries a value.
pub fn queue_value_event(
    world: &mut World,
    instance: Entity,
    widget: &WidgetId,
    key: &[NodeId],
    kind: ControlKind,
    phase: ButtonPhase,
    value: &Json,
) {
    let value = match value {
        Json::Bool(checked) => DynValue::Bool(*checked),
        Json::String(text) => DynValue::Str(text.clone()),
        number if kind == ControlKind::ComboBox => DynValue::I64(number.as_i64().unwrap_or(-1)),
        number => DynValue::F64(number.as_f64().unwrap_or(0.0)),
    };
    pulsar_world_registry::queue_component_event(
        world,
        instance,
        event_name(widget, key, phase),
        vec![value],
    );
}
