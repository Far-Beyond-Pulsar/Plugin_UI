//! The events and calls a `WidgetComponent` offers because of the widget it
//! names: one set of events per button of that `.widget`, instanced widgets'
//! buttons included, and a set and a get call per parameter of that widget.
//! The scripting editor draws a node from each
//! ([`engine_backend::AssetEventSource`]); how they are named, grouped and
//! described is decided here.

use engine_backend::{CatalogCall, CatalogEvent, ComponentEventCatalog, EventView, SourceCx};
use widget_asset::library::Library;
use widget_asset::model::{Asset, ParameterId, ValueClass, WidgetAsset};
use widget_component::assets::WIDGET_ASSET_KIND;
use widget_component::events::{self, ButtonPhase};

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

/// The title of a saved button event node, when the widget is not at hand.
fn node_title(event: &str) -> Option<String> {
    let rest = event.strip_prefix("widget::")?;
    let phase = ButtonPhase::from_key(rest.rsplit('.').next()?)?;
    Some(format!("On Button {}", phase.label()))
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
    catalog.events = present(&widget, &events::buttons(&widget, &library));
    for call in calls(&widget, asset) {
        cx.offer_call(call);
    }
    catalog
}

/// The component methods that write and read a parameter of `class`. `None`
/// where scripts have no method for the class (margins).
fn methods(class: ValueClass) -> Option<(&'static str, &'static str)> {
    Some(match class {
        ValueClass::Float => ("set_number", "get_number"),
        ValueClass::Int => ("set_integer", "get_integer"),
        ValueClass::Bool => ("set_bool", "get_bool"),
        ValueClass::Text => ("set_text", "get_text"),
        ValueClass::Color => ("set_color", "get_color"),
        ValueClass::Image => ("set_image", "get_image"),
        ValueClass::Vec2 => ("set_vec2", "get_vec2"),
        ValueClass::Choice => ("set_choice", "get_choice"),
        ValueClass::Quad => return None,
    })
}

/// A set and a get call for each parameter of the widget. The key and the
/// argument hold the parameter's permanent id, so a rename keeps saved nodes.
fn calls(widget: &WidgetAsset, asset: &str) -> Vec<CatalogCall> {
    let mut calls = Vec::new();
    for parameter in &widget.parameters {
        let Some((set, get)) = methods(parameter.class) else {
            continue;
        };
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

/// How each button's events are filed and described.
fn present(widget: &WidgetAsset, buttons: &[events::ButtonDecl]) -> Vec<CatalogEvent> {
    let mut presented = Vec::new();
    for button in buttons {
        // Two buttons of one name (an instanced widget used twice) are told
        // apart by their ids.
        let shared = buttons.iter().filter(|b| b.name == button.name).count() > 1;
        let name = if shared {
            format!("{} {}", button.name, events::button_id(&button.key))
        } else {
            button.name.clone()
        };
        for phase in ButtonPhase::ALL {
            let full = events::event_name(&widget.id, &button.key, phase);
            presented.push(CatalogEvent {
                label: format!("{name} {}", phase.label()),
                view: EventView {
                    group: format!("Buttons/{name}"),
                    description: format!(
                        "Runs when the {name} button of this widget is {}.",
                        phase.key()
                    ),
                    documentation: format!(
                        "`{full}`: raised by the widget component that shows the widget, on \
                         the component's and its object's channels. Connect `component_ref` \
                         to choose the component when the class has more than one."
                    ),
                    properties: vec![("widget_button".to_owned(), name.clone())],
                },
                descriptor: events::descriptor(&widget.id, &button.key, phase),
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
        let offered = present(&widget, &events::buttons(&widget, &library));
        assert_eq!(offered.len(), 2 * ButtonPhase::ALL.len());
        let play = offered.iter().find(|e| e.label == "Play Clicked").unwrap();
        let quit = offered.iter().find(|e| e.label == "Quit Clicked").unwrap();
        assert_ne!(play.descriptor.name, quit.descriptor.name);
        assert_eq!(play.view.group, "Buttons/Play");
    }

    #[test]
    fn renaming_a_button_keeps_its_events() {
        let mut widget = widget_with_buttons();
        let library = Library::empty(std::path::PathBuf::new());
        let before = events::buttons(&widget, &library);
        widget.root.children[0].name = "Start".into();
        let after = events::buttons(&widget, &library);
        assert_eq!(before[0].key, after[0].key);
    }

    #[test]
    fn every_parameter_class_scripts_have_yields_its_set_and_get_calls() {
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
        ];
        for (class, name) in classes {
            widget.add_parameter(name, class);
        }
        widget.add_parameter("margins", ValueClass::Quad);
        let offered = calls(&widget, "ui/Hud.widget");
        assert_eq!(offered.len(), 2 * classes.len(), "margins has no method");
        for (class, name) in classes {
            let (set, get) = methods(class).unwrap();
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
        assert_eq!(node_title("montage::m1.hit"), None);
    }
}
