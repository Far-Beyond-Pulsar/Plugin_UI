//! What the UI plugin registers for a game (and the editor), grouped by the
//! engine seam it plugs into.

use engine_backend::scene::game_hooks::GameSessionRegistration;
use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use helio_component::asset_component::{AssetLoaderRegistration, AssetReloadRegistration};
use pulsar_world_registry::systems::COMPONENTS;
use pulsar_world_registry::System;
use widget_component::WidgetComponent;

/// The `.widget` files' kind for hot reload.
const WIDGET_FILES: &str = "pulsar.ui.widget";

/// Moves the animations on.
const ANIMATION: System =
    System::new("pulsar.ui.animation", widget_component::animation::system).after(&[COMPONENTS]);
/// Takes the pointer events and raises the clicks as `on_action`.
#[cfg(feature = "gpu")]
const SYSTEMS: &[System] = &[
    ANIMATION,
    System::new(
        "pulsar.ui.interaction",
        widget_component::interaction::system,
    )
    .after(&[COMPONENTS, "pulsar.ui.animation"]),
];
/// A dedicated server has no pointer.
#[cfg(not(feature = "gpu"))]
const SYSTEMS: &[System] = &[ANIMATION];

fn is_widget_file(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(widget_asset::library::WIDGET_EXTENSION))
}

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // ── Component classes ───────────────────────────────────────────────────

    p.components().class::<WidgetComponent>(ClassSpec {
        systems: SYSTEMS,
        ..ClassSpec::default()
    });

    // The project's `ui` settings (screen scaling).
    p.add(pulsar_settings::project::ProjectSettingsRegistration {
        origin: p.origin(),
        name: "ui.screen",
        register: widget_component::scaling::register,
    });

    // What a new component's texture choice starts as: the project's.
    p.add(pulsar_settings::project::ProjectSettingsRegistration {
        origin: p.origin(),
        name: "ui.textures_settings",
        register: widget_component::register_texture_settings,
    });
    p.add(helio_component::asset_component::NewComponentRegistration {
        origin: p.origin(),
        class_name: widget_component::WIDGET_CLASS_NAME,
        seed: widget_component::seed_new,
    });

    // ── Script events ───────────────────────────────────────────────────────

    // Each button of the widget a component names has its own events: the
    // editor offers them from the asset, and a session declares them before
    // scripts link.
    p.add(crate::event_source::slot(p.origin()));
    p.add(crate::event_source::source(p.origin()));
    p.add(GameSessionRegistration {
        origin: p.origin(),
        name: "ui.button_events",
        begin: Some(|hub, root| {
            widget_component::events::declare_project_events(hub, root);
        }),
        possess: None,
        end: None,
    });
    p.add(engine_backend::scene::game_hooks::GameSessionPrepare {
        origin: p.origin(),
        name: "ui.button_events",
        prepare: widget_component::events::scan_ahead,
    });

    // ── Assets ──────────────────────────────────────────────────────────────

    p.add(AssetLoaderRegistration {
        origin: p.origin(),
        kind: widget_component::assets::WIDGET_ASSET_KIND,
        load: widget_component::assets::load,
        size: None,
        compose: None,
    });
    // A saved widget reloads in every scene showing it.
    p.add(engine_fs::watchers::AssetChangeKind {
        origin: p.origin(),
        id: "ui.widget_files",
        kind_of: |path| {
            is_widget_file(path).then(|| ui_types_common::AssetKind::Custom(WIDGET_FILES.into()))
        },
    });
    p.add(AssetReloadRegistration {
        origin: p.origin(),
        name: "ui.widgets.reload",
        kind: ui_types_common::AssetKind::Custom(String::from(WIDGET_FILES)),
        sources_for_file: widget_component::assets::sources_for_file,
    });

    #[cfg(feature = "gpu")]
    crate::rendering::build(p);

    // What `--render-movie` plays for a job that names a widget's animation.
    #[cfg(feature = "gpu")]
    p.add(pulsar_movie::MovieDriverRegistration {
        origin: p.origin(),
        id: crate::movie::DRIVER_ID,
        label: "Widget animation",
        create: crate::movie::WidgetDriver::create,
    });
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "gpu")]
    use engine_backend::subsystems::render::helio_renderer::render_features;

    #[cfg(feature = "gpu")]
    #[test]
    fn registers_the_widget_passes() {
        let features = render_features::plugin_features();
        assert!(
            features.ids().contains(&"helio.ui"),
            "features: {:?}",
            features.ids()
        );
    }

    #[test]
    fn registers_under_its_class_name() {
        assert_eq!(
            pulsar_world_registry::component_id_for_class("WidgetComponent"),
            Some(pulsar_scenedb::component_id::<
                widget_component::WidgetComponent,
            >())
        );
    }

    #[test]
    fn every_registration_resolves_to_the_plugin() {
        let ours: Vec<_> = pulsar_plugins::contributions()
            .into_iter()
            .filter(|summary| summary.origin == pulsar_plugins::origin!())
            .collect();
        assert!(ours.iter().any(|s| s.category == "component.class"));
        for summary in &ours {
            assert_eq!(
                pulsar_plugins::plugin_of(summary.origin).map(|plugin| plugin.id.as_str()),
                Some("pulsar.ui"),
                "{summary:?}"
            );
        }
    }
}
