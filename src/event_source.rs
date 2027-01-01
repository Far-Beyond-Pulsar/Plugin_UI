//! The events and calls a `WidgetComponent` offers because of the widget it
//! names: one set of events per button and control (slider, check box, text
//! input, combo box, scroll box) of that `.widget`, instanced widgets' included, a set and a get call
//! per control, one of each per parameter of that widget, and the events and
//! calls of each of its animations.
//! The scripting editor draws a node from each
//! ([`engine_backend::AssetEventSource`]); how they are named, grouped and
//! described is decided here.

use engine_backend::{CatalogCall, CatalogEvent, ComponentEventCatalog, EventView, SourceCx};
use widget_asset::library::Library;
use widget_asset::model::{Animation, Asset, NodeId, ParameterId, ValueClass, WidgetAsset};
use widget_asset::resolve::animated_instances;
use widget_component::animation::Moment;
use widget_component::assets::WIDGET_ASSET_KIND;
use widget_component::events::{self, ButtonPhase, OperatedDecl};
use widget_component::ControlKind;

/// The widget asset kind's source.
pub(crate) fn source(origin: &'static str) -> engine_backend::AssetEventSource {
    engine_backend::AssetEventSource {
        origin,
        kind: WIDGET_ASSET_KIND,
        declare,
        node_title: Some(node_title),
    }
}

/// `WidgetComponent.widget_asset` is a path, so the plugin says what it names.
pub(crate) fn slot(origin: &'static str) -> engine_backend::AssetPathSlot {
    engine_backend::AssetPathSlot {
        origin,
        class_name: "WidgetComponent",
        property: "widget_asset",
        kind: WIDGET_ASSET_KIND,
    }
}

/// The title of a saved button or control event node, when the widget is not at
/// hand. What only a control raises says so; the name does not tell more.
fn node_title(event: &str) -> Option<String> {
    let rest = event.strip_prefix("widget::")?;
    if let Some((_, animation)) = rest.split_once(".anim.") {
        let (_, moment) = animation.split_once('.')?;
        return Some(if moment == "finished" {
            "On Animation Finished".to_owned()
        } else {
            "On Animation Marker".to_owned()
        });
    }
    let phase = ButtonPhase::from_key(rest.rsplit('.').next()?)?;
    let what = if phase.has_value() {
        "Control"
    } else {
        "Button"
    };
    Some(format!("On {what} {}", phase.label()))
}

fn declare(cx: &mut SourceCx<'_>, asset: &str) -> ComponentEventCatalog {
    let mut catalog = ComponentEventCatalog::default();
    let Some(path) = cx.resolve(WIDGET_ASSET_KIND, asset) else {
        return catalog;
    };
    let widget = match cx
        .read_to_string(&path)
        .and_then(|text| WidgetAsset::parse(&text).map_err(|error| error.to_string()))
    {
        Ok((widget, _notes)) => widget,
        Err(error) => {
            catalog.diagnostics.push((path, error));
            return catalog;
        }
    };
    // Only a widget that instances others needs the project's widgets, and
    // then any of their files can change its buttons.
    let library = if widget.dependencies().is_empty() {
        Library::empty(cx.root().to_path_buf())
    } else {
        cx.watch_extension(widget_asset::library::WIDGET_EXTENSION);
        Library::scan(cx.root())
    };
    let operated = events::operated(&widget, &library);
    catalog.events = present(&widget, &operated);
    let inner = animated_instances(&widget, &library);
    catalog.events.extend(animation_events(&widget));
    for instance in &inner {
        let (scope, path) = (&instance.scope[..], &instance.path);
        catalog
            .events
            .extend(animation_events_of(&widget, &instance.widget, scope, path));
    }
    let offered = calls(&widget, asset);
    for call in offered
        .into_iter()
        .chain(control_calls(&widget, &operated, asset))
        .chain(animation_calls(&widget, asset))
        .chain(inner.iter().flat_map(|instance| {
            let (scope, path) = (&instance.scope[..], &instance.path);
            animation_calls_of(&widget, &instance.widget, scope, path, asset)
        }))
    {
        cx.offer_call(call);
    }
    catalog
}

/// The component methods that write and read a parameter of `class`.
fn methods(class: ValueClass) -> (&'static str, &'static str) {
    match class {
        ValueClass::Float => ("set_number", "get_number"),
        ValueClass::Int => ("set_integer", "get_integer"),
        ValueClass::Bool => ("set_bool", "get_bool"),
        ValueClass::Text => ("set_text", "get_text"),
        ValueClass::Color => ("set_color", "get_color"),
        ValueClass::Image => ("set_image", "get_image"),
        ValueClass::Vec2 => ("set_vec2", "get_vec2"),
        ValueClass::Choice => ("set_choice", "get_choice"),
        ValueClass::Quad => ("set_margins", "get_margins"),
    }
}

/// A set and a get call for each parameter of the widget. The key and the
/// argument hold the parameter's permanent id, so a rename keeps saved nodes.
fn calls(widget: &WidgetAsset, asset: &str) -> Vec<CatalogCall> {
    let mut calls = Vec::new();
    for parameter in &widget.parameters {
        let (set, get) = methods(parameter.class);
        let shared = widget
            .parameters
            .iter()
            .filter(|p| p.name == parameter.name)
            .count()
            > 1;
        let name = if shared {
            format!("{} #{}", parameter.name, parameter.id.0)
        } else {
            parameter.name.clone()
        };
        let reference = ParameterId {
            id: parameter.id,
            widget: Some(widget.id.as_str()),
        }
        .to_string();
        for (verb, title, method) in [("set", "Set", set), ("get", "Get", get)] {
            let mut description =
                format!("{title}s the {name} parameter of the widget the component shows.");
            if !parameter.description.is_empty() {
                description = format!("{description} {}", parameter.description);
            }
            calls.push(CatalogCall {
                key: format!(
                    "widget::{}.param.{}.{verb}",
                    widget.id.as_str(),
                    parameter.id.0
                ),
                label: format!("{title} {name}"),
                view: EventView {
                    group: format!("Parameters/{name}"),
                    documentation: format!(
                        "{description} Connect `component_ref` to choose the component \
                         when the class has more than one."
                    ),
                    description,
                    properties: vec![("widget".to_owned(), asset.to_owned())],
                },
                method: method.to_owned(),
                bound: vec![("name".to_owned(), reference.clone())],
            });
        }
    }
    calls
}

/// The component methods that write and read the value of a control of `kind`,
/// and what each does.
fn control_methods(kind: ControlKind) -> [(&'static str, &'static str, &'static str); 2] {
    match kind {
        ControlKind::Slider => [
            ("Set", "set_slider_value", "Moves the slider to a value."),
            ("Get", "get_slider_value", "The value of the slider."),
        ],
        ControlKind::CheckBox => [
            ("Set", "set_checked", "Ticks or unticks the check box."),
            ("Get", "is_checked", "Whether the check box is ticked."),
        ],
        ControlKind::TextInput => [
            ("Set", "set_input_text", "Sets what the text input holds."),
            ("Get", "get_input_text", "What the text input holds."),
        ],
        ControlKind::ComboBox => [
            (
                "Set",
                "set_selected_option",
                "Chooses an option of the combo box, by its number from 0; -1 for none.",
            ),
            (
                "Get",
                "get_selected_option",
                "The number of the chosen option, from 0; -1 when none is.",
            ),
        ],
        ControlKind::ScrollBox => [
            (
                "Set",
                "set_scroll_offset",
                "Scrolls the box to a distance from its start.",
            ),
            ("Get", "get_scroll_offset", "How far the box is scrolled."),
        ],
    }
}

/// A set and a get call for the value of each control. The key and the
/// argument hold its node ids, so a rename keeps saved nodes.
fn control_calls(widget: &WidgetAsset, operated: &[OperatedDecl], asset: &str) -> Vec<CatalogCall> {
    let mut calls = Vec::new();
    for node in operated {
        let Some(kind) = ControlKind::of(node.kind) else {
            continue;
        };
        let name = shown_name(operated, node);
        let reference = widget_component::controls::reference_in(&widget.id, &node.key);
        for (title, method, description) in control_methods(kind) {
            calls.push(CatalogCall {
                key: format!(
                    "widget::{}.control.{}.{}",
                    widget.id.as_str(),
                    events::button_id(&node.key),
                    title.to_lowercase()
                ),
                label: format!("{title} {name}"),
                view: EventView {
                    group: format!("Controls/{name}"),
                    description: description.to_owned(),
                    documentation: format!(
                        "{description} Setting it raises no event. Connect `component_ref` to \
                         choose the component when the class has more than one."
                    ),
                    properties: vec![("widget".to_owned(), asset.to_owned())],
                },
                method: method.to_owned(),
                bound: vec![("name".to_owned(), reference.clone())],
            });
        }
    }
    calls
}

/// The component methods an animation's calls make, and what each does. They
/// take whatever else the method does (a time, a speed) as pins.
const ANIMATION_METHODS: [(&str, &str, &str); 6] = [
    (
        "Play",
        "play_animation",
        "Plays the animation: from where it was paused, else from its start.",
    ),
    (
        "Pause",
        "pause_animation",
        "Holds the animation where it is.",
    ),
    (
        "Stop",
        "stop_animation",
        "Stops the animation and shows the widget without it.",
    ),
    (
        "Seek",
        "seek_animation",
        "Puts the animation at a time in seconds. It raises no marker event on the way.",
    ),
    (
        "Set Speed of",
        "set_animation_speed",
        "Sets how fast the animation plays: 1 as authored, below 0 backwards.",
    ),
    (
        "Is Playing",
        "is_animation_playing",
        "Whether the animation is playing.",
    ),
];

/// What `animation` is called in the palette.
fn animation_name(widget: &WidgetAsset, animation: &Animation) -> String {
    let same = widget
        .animations
        .iter()
        .filter(|a| a.name == animation.name);
    if same.count() > 1 {
        format!("{} #{}", animation.name, animation.id.0)
    } else {
        animation.name.clone()
    }
}

/// The calls of each of the widget's own animations.
fn animation_calls(widget: &WidgetAsset, asset: &str) -> Vec<CatalogCall> {
    animation_calls_of(widget, widget, &[], "", asset)
}

/// What `animation` of `of` is called, after the instance `path` it plays on.
fn placed_name(of: &WidgetAsset, animation: &Animation, path: &str) -> String {
    let name = animation_name(of, animation);
    match path {
        "" => name,
        path => format!("{path}/{name}"),
    }
}

/// The calls of each animation of `animated`, the widget at `scope` of
/// `widget`. The key and the argument hold permanent ids, so a rename keeps
/// saved nodes.
fn animation_calls_of(
    widget: &WidgetAsset,
    animated: &WidgetAsset,
    scope: &[NodeId],
    path: &str,
    asset: &str,
) -> Vec<CatalogCall> {
    let of = |animation: &Animation| {
        let name = placed_name(animated, animation, path);
        let id = animation.id.0;
        let root = widget.id.as_str();
        let (keyed, reference) = match scope {
            [] => (id.to_string(), format!("#{id}@{root}")),
            _ => {
                let at = events::button_id(scope);
                (format!("{at}_{id}"), format!("{at}/#{id}@{root}"))
            }
        };
        ANIMATION_METHODS.map(|(title, method, description)| CatalogCall {
            key: format!("widget::{root}.anim.{keyed}.{method}"),
            label: format!("{title} {name}"),
            view: EventView {
                group: format!("Animations/{name}"),
                description: description.to_owned(),
                documentation: format!(
                    "{description} Connect `component_ref` to choose the component when the \
                     class has more than one."
                ),
                properties: vec![("widget".to_owned(), asset.to_owned())],
            },
            method: method.to_owned(),
            bound: vec![("name".to_owned(), reference.clone())],
        })
    };
    animated.animations.iter().flat_map(of).collect()
}

/// The events of each of the widget's own animations.
fn animation_events(widget: &WidgetAsset) -> Vec<CatalogEvent> {
    animation_events_of(widget, widget, &[], "")
}

/// The events of each animation of `animated`, the widget at `scope` of
/// `widget`: its end, and each marker.
fn animation_events_of(
    widget: &WidgetAsset,
    animated: &WidgetAsset,
    scope: &[NodeId],
    path: &str,
) -> Vec<CatalogEvent> {
    let mut presented = Vec::new();
    for animation in &animated.animations {
        let name = placed_name(animated, animation, path);
        for moment in events::moments(animation) {
            let marker = match moment {
                Moment::Finished => None,
                Moment::Marker(id) => animation.markers.iter().find(|m| m.id == id),
            };
            let (label, description) = match marker {
                None => (
                    format!("{name} Finished"),
                    format!("Runs when the {name} animation comes to its end."),
                ),
                Some(marker) => (
                    format!("{name} {}", marker.name),
                    format!(
                        "Runs each time the {name} animation reaches its marker {}.",
                        marker.name
                    ),
                ),
            };
            let full =
                events::nested_animation_event_name(&widget.id, scope, animation.id, moment);
            presented.push(CatalogEvent {
                label,
                view: EventView {
                    group: format!("Animations/{name}"),
                    description,
                    documentation: format!(
                        "`{full}`: raised by the widget component that shows the widget, on \
                         the component's and its object's channels."
                    ),
                    properties: vec![("widget_animation".to_owned(), name.clone())],
                },
                descriptor: events::animation_descriptor(&widget.id, animation.id, moment),
            });
        }
    }
    presented
}

/// What `node` is called in the palette: two of one name (an instanced widget
/// used twice) are told apart by their ids.
fn shown_name(operated: &[OperatedDecl], node: &OperatedDecl) -> String {
    if operated.iter().filter(|b| b.name == node.name).count() > 1 {
        format!("{} {}", node.name, events::button_id(&node.key))
    } else {
        node.name.clone()
    }
}

/// When the event of a control of `kind` runs. The other events are worded as
/// a button's are.
fn control_event(kind: ControlKind, phase: ButtonPhase) -> Option<&'static str> {
    Some(match (kind, phase) {
        (ControlKind::Slider, ButtonPhase::Changed) => {
            "Runs each time the player moves the slider, all along a drag."
        }
        (ControlKind::Slider, ButtonPhase::Committed) => {
            "Runs once when the player lets go of the slider they moved."
        }
        (ControlKind::CheckBox, ButtonPhase::Changed) => {
            "Runs when the player ticks or unticks the check box."
        }
        (ControlKind::ComboBox, ButtonPhase::Changed) => {
            "Runs when the player chooses another option of the combo box."
        }
        (ControlKind::ScrollBox, ButtonPhase::Changed) => {
            "Runs each time the player scrolls the box."
        }
        (ControlKind::TextInput, ButtonPhase::Changed) => {
            "Runs at each change the player makes to the text."
        }
        (ControlKind::TextInput, ButtonPhase::Committed) => {
            "Runs when the player presses Enter in the text input, or leaves it after a change."
        }
        _ => return None,
    })
}

/// How the events of each button and control are filed and described.
fn present(widget: &WidgetAsset, operated: &[OperatedDecl]) -> Vec<CatalogEvent> {
    let mut presented = Vec::new();
    for node in operated {
        let name = shown_name(operated, node);
        let control = ControlKind::of(node.kind);
        let (folder, noun, property) = match control {
            None => ("Buttons", "button", "widget_button"),
            Some(ControlKind::Slider) => ("Controls", "slider", "widget_control"),
            Some(ControlKind::CheckBox) => ("Controls", "check box", "widget_control"),
            Some(ControlKind::TextInput) => ("Controls", "text input", "widget_control"),
            Some(ControlKind::ComboBox) => ("Controls", "combo box", "widget_control"),
            Some(ControlKind::ScrollBox) => ("Controls", "scroll box", "widget_control"),
        };
        for &phase in ButtonPhase::of(node.kind) {
            let full = events::event_name(&widget.id, &node.key, phase);
            let description = match control.and_then(|kind| control_event(kind, phase)) {
                Some(text) => text.to_owned(),
                None => format!(
                    "Runs when the {name} {noun} of this widget is {}.",
                    phase.key()
                ),
            };
            presented.push(CatalogEvent {
                label: format!("{name} {}", phase.label()),
                view: EventView {
                    group: format!("{folder}/{name}"),
                    description,
                    documentation: format!(
                        "`{full}`: raised by the widget component that shows the widget, on \
                         the component's and its object's channels. Connect `component_ref` \
                         to choose the component when the class has more than one."
                    ),
                    properties: vec![(property.to_owned(), name.clone())],
                },
                descriptor: events::descriptor(&widget.id, &node.key, node.kind, phase),
            });
        }
    }
    presented
}

#[cfg(test)]
mod tests {
    use super::*;
    use widget_asset::model::{Kind, Node};

    fn widget_with_buttons() -> WidgetAsset {
        let mut widget = WidgetAsset::new();
        for name in ["Play", "Quit"] {
            let id = widget.alloc_id();
            widget.root.children.push(Node::new(id, name, Kind::Button));
        }
        widget
    }

    #[test]
    fn every_button_of_the_widget_gets_its_own_events() {
        let widget = widget_with_buttons();
        let library = Library::empty(std::path::PathBuf::new());
        let offered = present(&widget, &events::operated(&widget, &library));
        assert_eq!(offered.len(), 2 * ButtonPhase::of(Kind::Button).len());
        let play = offered.iter().find(|e| e.label == "Play Clicked").unwrap();
        let quit = offered.iter().find(|e| e.label == "Quit Clicked").unwrap();
        assert_ne!(play.descriptor.name, quit.descriptor.name);
        assert_eq!(play.view.group, "Buttons/Play");
    }

    #[test]
    fn renaming_a_button_keeps_its_events() {
        let mut widget = widget_with_buttons();
        let library = Library::empty(std::path::PathBuf::new());
        let before = events::operated(&widget, &library);
        widget.root.children[0].name = "Start".into();
        let after = events::operated(&widget, &library);
        assert_eq!(before[0].key, after[0].key);
    }

    #[test]
    fn a_control_offers_its_value_in_events_and_calls() {
        let mut widget = WidgetAsset::new();
        for (name, kind) in [
            ("Volume", Kind::Slider),
            ("Invert", Kind::CheckBox),
            ("Name", Kind::TextInput),
            ("Quality", Kind::ComboBox),
            ("Credits", Kind::ScrollBox),
        ] {
            let id = widget.alloc_id();
            widget.root.children.push(Node::new(id, name, kind));
        }
        let library = Library::empty(std::path::PathBuf::new());
        let operated = events::operated(&widget, &library);
        let offered = present(&widget, &operated);
        for (label, field) in [
            ("Volume Changed", "value"),
            ("Volume Committed", "value"),
            ("Invert Changed", "checked"),
            ("Name Changed", "text"),
            ("Name Committed", "text"),
            ("Quality Changed", "index"),
            ("Credits Changed", "offset"),
        ] {
            let event = offered.iter().find(|e| e.label == label).expect(label);
            assert_eq!(event.descriptor.fields.len(), 1, "{label}");
            assert_eq!(event.descriptor.fields[0].0, field, "{label}");
        }
        assert!(!offered.iter().any(|e| e.label == "Volume Clicked"));
        assert!(!offered.iter().any(|e| e.label == "Invert Committed"));
        // A scroll box has no focus and is not pressed.
        assert!(!offered.iter().any(|e| e.label == "Credits Focused"));

        let calls = control_calls(&widget, &operated, "ui/Options.widget");
        assert_eq!(calls.len(), 10);
        // The node goes on working when the control is renamed.
        widget.root.children[0].name = "Loudness".into();
        let renamed = control_calls(
            &widget,
            &events::operated(&widget, &library),
            "ui/Options.widget",
        );
        assert_eq!(renamed[0].label, "Set Loudness");
        assert_eq!(
            (&renamed[0].key, &renamed[0].bound),
            (&calls[0].key, &calls[0].bound)
        );
        // Every method is one the component has, as a script calls it.
        let class = pulsar_world_registry::component_id_for_class("WidgetComponent").unwrap();
        for call in &calls {
            assert!(
                pulsar_scenedb::find_component_method(class, &call.method).is_some(),
                "{}",
                call.method
            );
        }
    }

    #[test]
    fn every_parameter_class_yields_its_set_and_get_calls() {
        let mut widget = WidgetAsset::new();
        let classes = [
            (ValueClass::Float, "number"),
            (ValueClass::Int, "integer"),
            (ValueClass::Bool, "bool"),
            (ValueClass::Text, "text"),
            (ValueClass::Color, "color"),
            (ValueClass::Image, "image"),
            (ValueClass::Vec2, "vec2"),
            (ValueClass::Choice, "choice"),
            (ValueClass::Quad, "margins"),
        ];
        for (class, name) in classes {
            widget.add_parameter(name, class);
        }
        let offered = calls(&widget, "ui/Hud.widget");
        assert_eq!(offered.len(), 2 * classes.len());
        let component = pulsar_world_registry::component_id_for_class("WidgetComponent").unwrap();
        for call in &offered {
            assert!(
                pulsar_scenedb::find_component_method(component, &call.method).is_some(),
                "{}",
                call.method
            );
        }
        for (class, name) in classes {
            let (set, get) = methods(class);
            assert_eq!(set, format!("set_{name}"));
            assert_eq!(get, format!("get_{name}"));
            let label = format!("Set {name}");
            let call = offered.iter().find(|c| c.label == label).unwrap();
            assert_eq!(call.method, set);
            let reference = &call.bound[0].1;
            assert_eq!(widget.parameter_ref(reference).unwrap().name, name);
        }
    }

    #[test]
    fn an_animation_offers_its_calls_and_events_and_a_rename_keeps_them() {
        let mut widget = WidgetAsset::new();
        let id = widget.add_animation("Show");
        widget.animation_mut(id).unwrap().add_marker(10, "Land");
        let calls = animation_calls(&widget, "ui/Menu.widget");
        let events = animation_events(&widget);
        let labels: Vec<_> = events.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["Show Finished", "Show Land"]);
        assert_eq!(calls[0].label, "Play Show");
        let class = pulsar_world_registry::component_id_for_class("WidgetComponent").unwrap();
        for call in &calls {
            assert!(
                pulsar_scenedb::find_component_method(class, &call.method).is_some(),
                "{}",
                call.method
            );
            let named = widget.animation_ref(&call.bound[0].1);
            assert_eq!(named.map(|a| a.id), Some(id));
        }
        widget.rename_animation(id, "Open");
        let renamed = animation_calls(&widget, "ui/Menu.widget");
        assert_eq!(renamed[0].label, "Play Open");
        assert_eq!(renamed[0].key, calls[0].key);
        assert_eq!(renamed[0].bound, calls[0].bound);
        for (before, after) in events.iter().zip(animation_events(&widget)) {
            assert_eq!(before.descriptor.name, after.descriptor.name);
        }
        for moment in events::moments(&widget.animations[0]) {
            let event = events::animation_event_name(&widget.id, id, moment);
            assert!(node_title(&event).is_some_and(|t| t.starts_with("On Animation")));
        }
    }

    #[test]
    fn a_renamed_parameter_keeps_its_key_and_id() {
        let mut widget = WidgetAsset::new();
        widget.add_parameter("Percent", ValueClass::Float);
        let before = calls(&widget, "ui/Hud.widget");
        widget.parameters[0].name = "Fill".into();
        let after = calls(&widget, "ui/Hud.widget");
        assert_eq!(before[0].key, after[0].key);
        assert_eq!(before[0].bound, after[0].bound);
        assert_eq!(after[0].label, "Set Fill");
    }

    #[test]
    fn a_saved_node_is_titled_by_what_it_listens_to() {
        assert_eq!(
            node_title("widget::abc.1-3.clicked").as_deref(),
            Some("On Button Clicked")
        );
        assert_eq!(
            node_title("widget::abc.1-3.changed").as_deref(),
            Some("On Control Changed")
        );
        assert_eq!(node_title("montage::m1.hit"), None);
    }
}
