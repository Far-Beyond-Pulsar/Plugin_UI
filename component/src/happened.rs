//! What the player did to a widget, for game code in Rust.
//!
//! A Blueprint binds each button's and control's own event
//! ([`crate::events`]). A Rust class instead asks each frame, in its `tick`,
//! what happened since the frame before ([`WidgetComponent::events`]).

use pulsar_scenedb::{Entity, World};
use serde_json::Value as Json;

use crate::component::WidgetComponent;
use crate::events::ButtonPhase;

/// One thing the player did.
#[derive(Clone, Debug, PartialEq)]
pub struct WidgetEvent {
    /// The button's or control's name in the widget; for back, that of the
    /// one with the focus, if any.
    pub name: String,
    pub what: Happened,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Happened {
    /// Something happened to a button or a control. `value` is the control's
    /// new value when it was changed or committed.
    To {
        phase: ButtonPhase,
        value: Option<Json>,
    },
    /// The player asked to go back.
    Back,
}

impl WidgetEvent {
    /// The button `name` was clicked, or pressed with a key or a controller.
    pub fn clicked(&self, name: &str) -> bool {
        self.name == name
            && matches!(
                self.what,
                Happened::To {
                    phase: ButtonPhase::Clicked,
                    ..
                }
            )
    }

    /// The new value of the control `name`, when the player changed it.
    pub fn changed(&self, name: &str) -> Option<&Json> {
        self.value(name, ButtonPhase::Changed)
    }

    /// The value of the slider or text input `name`, when the player is done
    /// changing it.
    pub fn committed(&self, name: &str) -> Option<&Json> {
        self.value(name, ButtonPhase::Committed)
    }

    /// The player asked to go back.
    pub fn is_back(&self) -> bool {
        self.what == Happened::Back
    }

    fn value(&self, name: &str, wanted: ButtonPhase) -> Option<&Json> {
        match &self.what {
            Happened::To { phase, value } if *phase == wanted && self.name == name => {
                value.as_ref()
            }
            _ => None,
        }
    }
}

impl WidgetComponent {
    /// What the player did to the widget component `widget` in the last frame,
    /// in order. Each event is there for one frame. A server, which shows no
    /// widgets, has none.
    pub fn events(world: &World, widget: Entity) -> Vec<WidgetEvent> {
        #[cfg(feature = "gpu")]
        if let Some(runtime) = crate::runtime::runtime_of(world) {
            return runtime
                .lock()
                .happened
                .iter()
                .filter(|(of, _)| *of == widget)
                .map(|(_, event)| event.clone())
                .collect();
        }
        let _ = (world, widget);
        Vec::new()
    }
}
