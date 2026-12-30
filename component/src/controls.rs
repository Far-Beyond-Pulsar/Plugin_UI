//! The values the player gives the controls of a widget (sliders, check boxes,
//! text inputs, combo boxes and scroll boxes), and how scripts read and set
//! them.
//!
//! A control linked to one of the widget's parameters has no value of its
//! own: the player's change sets the parameter, so whatever else the parameter
//! drives follows, and it is saved and read as every parameter is. The value
//! of any other control is held here, by the control's node ids, for as long as
//! the component lives. It is not saved with the level.

use std::collections::BTreeMap;

use pulsar_findings::Message;
use pulsar_scenedb::{Entity, World};
use serde_json::Value as Json;
pub use widget_asset::controls::{ControlDecl, ControlKind};
use widget_asset::model::{NodeId, WidgetId};

use crate::assets::LoadedWidget;
use crate::component::{WidgetComponent, WidgetParams};
use crate::events::button_id;

/// The values of the controls that differ from the file's. Keyed by the
/// control's [`reference`]; one set before the widget loaded is under what the
/// script called it until then.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControlValues {
    values: BTreeMap<String, Json>,
    /// The widget whose controls the references name: another widget's nodes
    /// can have the same ids.
    of: Option<WidgetId>,
}

/// What names the control at `key` whatever it is renamed to: `#<node ids>`.
pub fn reference(key: &[NodeId]) -> String {
    format!("#{}", button_id(key))
}

/// [`reference`] with the widget the control is in, as the editor's nodes hold
/// it.
pub fn reference_in(widget: &WidgetId, key: &[NodeId]) -> String {
    format!("{}@{}", reference(key), widget.as_str())
}

/// The control of `widget` that `name` calls: by its reference, else the first
/// with that name.
fn named<'a>(widget: &'a LoadedWidget, name: &str) -> Option<&'a ControlDecl> {
    let (id, of) = name.split_once('@').unwrap_or((name, ""));
    let here = of.is_empty() || of == widget.asset.id.as_str();
    let by_id = (here && id.starts_with('#'))
        .then(|| widget.controls.iter().find(|c| reference(&c.key) == id))
        .flatten();
    by_id.or_else(|| widget.controls.iter().find(|c| c.name == name))
}

/// The control at `key`.
pub fn at<'a>(widget: &'a LoadedWidget, key: &[NodeId]) -> Option<&'a ControlDecl> {
    widget.controls.iter().find(|c| c.key == key)
}

/// The value `control` has now.
pub fn value(
    widget: &LoadedWidget,
    control: &ControlDecl,
    parameters: &WidgetParams,
    values: &ControlValues,
) -> Json {
    let class = control.kind.class();
    let linked = control.parameter.and_then(|id| widget.asset.parameter(id));
    let held = match linked {
        Some(parameter) => Some(
            parameters
                .value_of(&widget.asset, parameter)
                .and_then(|v| parameter.class.coerce(v))
                .unwrap_or_else(|| parameter.default.clone()),
        ),
        None => values.values.get(&reference(&control.key)).cloned(),
    };
    held.and_then(|v| class.coerce(&v))
        .unwrap_or_else(|| control.value.clone())
}

/// `value` as `control` holds it: a control linked to a whole-number
/// parameter takes whole numbers. `None` when it is not a value for it.
pub fn stored(widget: &LoadedWidget, control: &ControlDecl, value: &Json) -> Option<Json> {
    let value = control.kind.class().coerce(value)?;
    match control.parameter.and_then(|id| widget.asset.parameter(id)) {
        Some(parameter) => parameter.class.coerce(&value),
        None => Some(value),
    }
}

impl ControlValues {
    /// The values held for controls, by key; those linked to a parameter are
    /// in the parameters.
    #[cfg(feature = "gpu")]
    pub(crate) fn of<'a>(
        &'a self,
        widget: &'a LoadedWidget,
    ) -> impl Iterator<Item = (&'a ControlDecl, &'a Json)> {
        widget
            .controls
            .iter()
            .filter(|c| c.parameter.is_none())
            .filter_map(|c| self.values.get(&reference(&c.key)).map(|v| (c, v)))
    }
}

fn no_control(name: &str) -> Message {
    Message::new(
        "UiEditor.Problem.NoControlNamed",
        "the widget has no control `%{name}` of this kind",
    )
    .with("name", name)
}

impl WidgetComponent {
    /// The value of the control `name` (its name in the widget, or a
    /// [`reference`]). A wrong name is reported once and reads as `None`, as
    /// does a control of a widget that is not loaded and that nothing set.
    pub fn control_value(&self, name: &str, kind: ControlKind) -> Option<Json> {
        let Some((_, widget)) = self.loaded() else {
            return self
                .controls
                .values
                .get(name)
                .and_then(|v| kind.class().coerce(v));
        };
        match named(widget, name).filter(|c| c.kind == kind) {
            Some(control) => Some(value(widget, control, &self.parameters, &self.controls)),
            None => {
                self.report_control(name, no_control(name));
                None
            }
        }
    }

    /// Give the control `name` of the widget on `entity` a value, as if the
    /// player had, but without raising an event. Before the widget is loaded
    /// the value waits for it. A wrong name is reported once and changes
    /// nothing.
    pub fn set_control(
        world: &mut World,
        entity: Entity,
        name: &str,
        kind: ControlKind,
        to: &Json,
    ) -> Result<(), String> {
        let component = world
            .get::<WidgetComponent>(entity)
            .ok_or("the object has no widget component")?;
        let Some(to) = kind.class().coerce(to) else {
            return Err(format!("{to} is not a value for `{name}`"));
        };
        let Some((_, widget)) = component.loaded() else {
            if component.controls.values.get(name) != Some(&to) {
                Self::hold(world, entity, name.to_owned(), to);
            }
            return Ok(());
        };
        let Some(control) = named(widget, name).filter(|c| c.kind == kind) else {
            component.report_control(name, no_control(name));
            return Ok(());
        };
        let key = control.key.clone();
        Self::write_control(world, entity, &key, &to)
    }

    /// Write the value of the control at `key` of the loaded widget. The value
    /// it already has writes nothing.
    pub(crate) fn write_control(
        world: &mut World,
        entity: Entity,
        key: &[NodeId],
        to: &Json,
    ) -> Result<(), String> {
        let component = world
            .get::<WidgetComponent>(entity)
            .ok_or("the object has no widget component")?;
        let Some((_, widget)) = component.loaded() else {
            return Ok(());
        };
        let Some(control) = at(widget, key) else {
            return Ok(());
        };
        let Some(to) = stored(widget, control, to) else {
            return Ok(());
        };
        if let Some(parameter) = control.parameter.and_then(|id| widget.asset.parameter(id)) {
            let (name, class) = (format!("#{}", parameter.id.0), parameter.class);
            return Self::set_parameter(world, entity, &name, class, to);
        }
        if value(widget, control, &component.parameters, &component.controls) != to {
            Self::hold(world, entity, reference(key), to);
        }
        Ok(())
    }

    fn hold(world: &mut World, entity: Entity, key: String, to: Json) {
        if let Some(mut component) = world.get_mut::<WidgetComponent>(entity) {
            let of = component.loaded().map(|(_, w)| w.asset.id.clone());
            component.controls.of = of.or(component.controls.of.take());
            component.controls.values.insert(key, to);
        }
    }

    /// The widget loaded: the values that waited for it go to its controls.
    pub(crate) fn take_waiting_controls(&mut self) {
        let Some(widget) = self.loaded().map(|(_, widget)| widget.clone()) else {
            return;
        };
        let id = Some(widget.asset.id.clone());
        if self.controls.values.is_empty() {
            return;
        }
        if self.controls.of != id {
            if self.controls.of.is_some() {
                self.controls
                    .values
                    .retain(|key, _| !key.starts_with('#') || key.contains('@'));
            }
            self.controls.of = id;
        }
        let known = |key: &String| widget.controls.iter().any(|c| reference(&c.key) == *key);
        let waiting: Vec<String> = self
            .controls
            .values
            .keys()
            .filter(|key| !known(key) || self.is_linked(&widget, key))
            .cloned()
            .collect();
        for name in waiting {
            let Some(held) = self.controls.values.remove(&name) else {
                continue;
            };
            let Some(control) = named(&widget, &name) else {
                // A reload of a changed file can have lost the control; only
                // a name a script used is worth a word.
                if !name.starts_with('#') {
                    self.report_control(&name, no_control(&name));
                }
                continue;
            };
            let Some(held) = stored(&widget, control, &held) else {
                self.report_control(
                    &name,
                    Message::new(
                        "UiEditor.Problem.NotAValue",
                        "%{value} is not a %{class} value",
                    )
                    .with("value", held)
                    .with_part("class", control.kind.class().message()),
                );
                continue;
            };
            match control.parameter.and_then(|id| widget.asset.parameter(id)) {
                Some(parameter) => {
                    self.parameters.0.insert(parameter.name.clone(), held);
                }
                None => {
                    self.controls.values.insert(reference(&control.key), held);
                }
            }
        }
    }

    fn is_linked(&self, widget: &LoadedWidget, key: &str) -> bool {
        named(widget, key).is_some_and(|c| c.parameter.is_some())
    }

    fn report_control(&self, name: &str, problem: Message) {
        let asset: &str = &self.widget_asset;
        crate::report::once(
            format!("control|{asset}|{name}|{}", problem.english()),
            asset,
            Message::new(
                "UiEditor.Problem.ControlTitle",
                "Widget %{path}, control `%{name}`: %{problem}",
            )
            .with("path", asset)
            .with("name", name)
            .with_part("problem", problem),
            Message::new(
                "UiEditor.Problem.ControlIgnored",
                "A script reads or sets a control the widget does not have; it was ignored.",
            ),
        );
    }
}
