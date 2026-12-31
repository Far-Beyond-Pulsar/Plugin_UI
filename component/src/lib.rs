//! Runtime widgets (`pulsar.ui`): widgets a game draws.
//!
//! A widget on screen or in the world is an object with a
//! [`WidgetComponent`]: the component reference is the handle a script holds.
//!
//! | Module | What |
//! |--------|------|
//! | [`component`] | the component: the asset it shows, where, its parameter values, script methods and the `on_action` event |
//! | [`controls`] | the values of the sliders, check boxes and text inputs |
//! | [`animation`] | playing the widget's animations, and their events |
//! | [`assets`] | the `.widget` file as a world asset (loaded off the frame thread) and its cook handler |
//! | [`runtime`] | the retained widgets of a world: what changed, and the per-view laid-out trees |
//! | [`paint`] | a laid-out widget's drawing commands as UI primitives |
//! | [`host`] | each renderer's part: lays the widgets out for its view and publishes the frame the UI passes draw |
//! | [`interaction`] | hover, press, click, focus and changed values, from the engine's input events |
//! | [`field`] | typing into the text input that has the focus |
//! | [`navigation`] | which button or control a key or a controller moves the focus to |
//! | [`happened`] | the last frame's events, for game code in Rust |
//! | [`events`] | each button's and control's own events (`widget::<widget>.<button>.<phase>`), and each animation's |
//! | `language` | the words of a widget in the game's language |
//! | [`subtitle`] | the world's subtitle on screen |
//!
//! This crate registers nothing but its type's attachments; the plugin's root
//! submits the class, the feature, the loader, the host part and the rest.

pub mod animation;
pub mod assets;
pub mod component;
pub mod controls;
pub mod events;
#[cfg(feature = "gpu")]
pub mod field;
pub mod happened;
#[cfg(feature = "gpu")]
pub mod host;
#[cfg(feature = "gpu")]
pub mod interaction;
#[cfg(feature = "gpu")]
mod language;
#[cfg(feature = "gpu")]
pub mod loading;
#[cfg(feature = "gpu")]
pub mod navigation;
#[cfg(feature = "gpu")]
pub mod paint;
#[cfg(feature = "gpu")]
mod path;
pub mod report;
#[cfg(feature = "gpu")]
pub mod runtime;
pub mod scaling;
#[cfg(feature = "gpu")]
pub mod subtitle;
#[cfg(feature = "gpu")]
pub mod touch;

pub use component::{
    FocusRequest, WIDGET_CLASS_NAME, WidgetAction, WidgetAssetPath, WidgetComponent, WidgetParams,
    register_texture_settings, seed_new,
};
pub use controls::{ControlKind, ControlValues};
pub use happened::{Happened, WidgetEvent};

#[cfg(feature = "gpu")]
use std::sync::{Arc, OnceLock};

/// The process's runtime text system: fonts, shaping and the glyph atlas.
/// Static: one atlas serves every world and renderer of the process, and the
/// loaders, scripts and render threads that reach it have no context to carry
/// it in.
#[cfg(feature = "gpu")]
pub fn text_system() -> &'static Arc<widget_text::TextSystem> {
    static TEXT: OnceLock<Arc<widget_text::TextSystem>> = OnceLock::new();
    TEXT.get_or_init(|| Arc::new(widget_text::TextSystem::new()))
}

/// The UI feature: the screen and world passes.
#[cfg(feature = "gpu")]
pub fn render_features() -> helio_feature_api::FeatureSet {
    helio_feature_api::FeatureSet::new().with(helio_pass_ui::UiFeature)
}
