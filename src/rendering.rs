//! What the UI plugin registers for a game that draws (and the editor). A
//! dedicated server is built without it.

use engine_backend::scene::game_hooks::PointerClaimRegistration;
use engine_backend::subsystems::render::helio_renderer::RenderHostPartRegistration;
use engine_backend::subsystems::render::RenderFeatureRegistration;

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // The screen and world widget passes (display slot, output resolution).
    p.add(RenderFeatureRegistration {
        origin: p.origin(),
        features: widget_component::render_features,
        configure: |config| config,
    });

    // Each renderer lays the widgets out for its output and publishes the
    // frame the passes draw.
    p.add(RenderHostPartRegistration {
        origin: p.origin(),
        name: "ui.widgets",
        new: || Box::new(widget_component::host::UiHostPart::default()),
    });

    // The interface and subtitle sizes a player chooses
    // (`project.accessibility`).
    p.add(
        pulsar_settings::project::rendering::SettingsGroupRegistration {
            origin: p.origin(),
            group: &widget_component::scaling::ACCESSIBILITY,
        },
    );

    // A press on an on-screen button is the widgets', not gameplay's.
    p.add(PointerClaimRegistration {
        origin: p.origin(),
        name: "ui.buttons",
        claims: widget_component::interaction::claims,
    });
}
