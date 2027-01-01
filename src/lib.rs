//! UI (`pulsar.ui`): the plugin's root crate, the one place it registers
//! what it contributes.
//!
//! The plugin's other crates hold the code and register nothing: `widget_asset`
//! (the `.widget` file, instances and parameters, layout, drawing commands,
//! hit testing), `widget_text` (runtime text), `helio-ui-api` (the primitive
//! rows), `helio-pass-ui` (the screen and world passes) and `widget_component`
//! (the component, the retained runtime widgets and their interaction).
//!
//! - [`runtime`]: what a game links.
//! - With the `editor` feature: the widget editor (the `.widget` file type and
//!   its WYSIWYG editor) in the `editor` modules. A game links none of it.
//!
//! The asset's modules are re-exported here (`model`, `library`, `resolve`,
//! `layout`, `display`).

#![recursion_limit = "512"]

// The plugin's descriptor (`pulsar-plugin.toml`): linking the crate installs
// the plugin; a project enables it or not (`pulsar_plugins`).
pulsar_plugins::installed!("pulsar-plugin.toml", build);

// The editor's text, in the Interface Language (`locales/`).
#[cfg(feature = "editor")]
rust_i18n::i18n!("locales", fallback = "en");

pub use widget_asset::{arc, display, layout, library, model, parts, path, resolve};
pub use widget_component;

mod event_source;
/// The plugin's example widgets, served as `examples/` in its folder.
mod examples;
/// An animation as the frames of a movie.
#[cfg(feature = "gpu")]
pub mod movie;
#[cfg(feature = "gpu")]
mod rendering;
pub mod runtime;

#[cfg(feature = "editor")]
mod editor;
#[cfg(feature = "editor")]
mod editor_plugin;
#[cfg(feature = "editor")]
mod file_types;
#[cfg(feature = "editor")]
mod language_fonts;
#[cfg(feature = "editor")]
pub use editor_plugin::*;

/// The plugin's editor provider, registered by `build` (origin-gated).
#[cfg(all(feature = "editor", feature = "builtin"))]
mod builtin_provider;

#[cfg(all(test, feature = "editor"))]
mod render_tests;

/// Everything the plugin registers (runtime always; the editor provider with
/// `editor` and `builtin`).
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // The property categories, translated where shown (`locales/`).
    #[cfg(feature = "editor")]
    pulsar_plugins::translations!(p);
    // The icon the editor shows beside this plugin (Extensions window).
    #[cfg(feature = "editor")]
    p.add(pulsar_plugins::PluginIcon {
        origin: p.origin(),
        format: pulsar_plugins::IconFormat::Png,
        bytes: include_bytes!("../icon.png"),
    });
    // What the running widgets report (`widget_component::report`), translated.
    #[cfg(feature = "editor")]
    p.add(pulsar_findings::FindingTranslator {
        origin: p.origin(),
        id: "widgets",
        prefix: "UiEditor.Problem.",
        template: |key| rust_i18n::t!(key).into_owned(),
    });
    #[cfg(feature = "editor")]
    language_fonts::build(p);
    examples::build(p);
    runtime::build(p);
    // Packaging cooks a widget as a Nebula job.
    #[cfg(feature = "editor")]
    p.add(widget_component::assets::cook_builder(p.origin()));
    #[cfg(all(feature = "editor", feature = "builtin"))]
    builtin_provider::build(p);
}

// The plugin as a library of its own, loaded by the editor from `plugins/editor`
// (`cargo build -p <this package> --release --features dll`).
#[cfg(feature = "dll")]
plugin_editor_api::export_plugin_build!();
