//! The UI feature (`pulsar.ui`): the passes that draw widgets.
//!
//! Two nodes at the display slot, after the tone map and the sprites, before
//! the performance overlay: the world widgets (`helio.pass.ui_world`, order
//! 12), then the screen layer over them (`helio.pass.ui_screen`, order 15).
//! Both draw at the output resolution, so a lowered render scale never blurs
//! the UI. What they draw is the [`helio_ui_api::UI_FRAME`] payload; their images come
//! from the materials' table (`helio_mats::MATERIAL_TABLE`) where one is
//! published.

pub mod heap;
pub mod pass;

pub use pass::{shader_source, SharedAtlas, UiLayerKind, UiNodePorts, UiPass, UiPorts};

use helio_feature_api::{pass_node, Feature, FeatureRegistrar, NodeBuild};
use helio_frame_api::{FrameNode, Slot};

/// The side of the atlas the passes allocate; the publisher's atlas must have
/// it.
pub const ATLAS_SIDE: u32 = 2048;

/// The widget passes.
pub struct UiFeature;

fn build_pass(build: &mut NodeBuild<'_, '_>, kind: UiLayerKind) -> Result<(), String> {
    let device = build.env.device.clone();
    let queue = build.env.queue.clone();
    let format = build.env.frame.surface_format;
    let atlas = build
        .env
        .shared(|| SharedAtlas::new(&device, ATLAS_SIDE))
        .clone();
    build
        .graph
        .add_pass(Box::new(UiPass::new(&device, &queue, kind, format, atlas)));
    Ok(())
}

/// The texture feedback of a layer ([`UiPass::feedback`]).
fn build_feedback(build: &mut NodeBuild<'_, '_>, kind: UiLayerKind) -> Result<(), String> {
    let layout = build
        .env
        .setting::<helio_mats::FeedbackLayout>()
        .copied()
        .unwrap_or_default();
    // Off: no kind registers a feedback pass (`helio_mats::FeedbackLayout`).
    if !layout.enabled {
        return Ok(());
    }
    let device = build.env.device.clone();
    let queue = build.env.queue.clone();
    let format = build.env.frame.surface_format;
    let atlas = build
        .env
        .shared(|| SharedAtlas::new(&device, ATLAS_SIDE))
        .clone();
    build.graph.add_pass(Box::new(UiPass::feedback(
        &device, &queue, kind, format, atlas, layout,
    )));
    Ok(())
}

impl Feature for UiFeature {
    fn id(&self) -> &'static str {
        "helio.ui"
    }

    fn register(&self, registrar: &mut FeatureRegistrar<'_>) {
        // The passes share the atlas texture: shader reload swaps them
        // together.
        registrar.swap_group(&[helio_core::graph::type_name_of::<UiPass>()]);
        registrar.node(
            pass_node(
                "ui_world",
                "Output: World Widgets",
                "Passes: Output",
                "Widgets placed in the world, at output resolution, depth-tested against the scene.",
                |build| build_pass(build, UiLayerKind::World),
            )
            .with_ports::<UiNodePorts<true, false>>()
            .with_marker_after()
            .in_slot(Slot::Display, 12),
        );
        registrar.node(
            pass_node(
                "ui_screen",
                "Output: Screen Widgets",
                "Passes: Output",
                "The screen-space widget layer (HUD, menus), at output resolution.",
                |build| build_pass(build, UiLayerKind::Screen),
            )
            .with_ports::<UiNodePorts<false, false>>()
            .with_marker_after()
            .in_slot(Slot::Display, 15),
        );
        // The layers' texture feedback (`helio_mats::feedback`): the widgets
        // again at a quarter of the output's resolution on each axis, into no
        // target, noting the images they read. The drawing passes record
        // nothing, so a shader with side effects does not slow them.
        registrar.node(
            pass_node(
                "ui_world_feedback",
                "Feedback: World Widget Textures",
                "Passes: Feedback",
                "The world widgets again at a fraction of the resolution, noting which mip of each image they read (texture streaming's demand) where the scene does not hide them. Draws no pixels.",
                |build| build_feedback(build, UiLayerKind::World),
            )
            .with_ports::<UiNodePorts<true, true>>()
            .in_slot(Slot::Feedback, 60),
        );
        registrar.node(
            pass_node(
                "ui_screen_feedback",
                "Feedback: Screen Widget Textures",
                "Passes: Feedback",
                "The screen-space widgets again at a fraction of the resolution, noting which mip of each image they read (texture streaming's demand). Draws no pixels.",
                |build| build_feedback(build, UiLayerKind::Screen),
            )
            .with_ports::<UiNodePorts<false, true>>()
            .in_slot(Slot::Feedback, 61),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate(source: &str) {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    /// Both layers' programs of both roles, as built for a device with texture
    /// binding arrays and for one with WebGPU's expanded bindings, are valid
    /// WGSL.
    #[test]
    fn the_shaders_are_valid() {
        use helio_mats::{MaterialBindingConfig, MaterialBindingMode, ProgramRole};
        for mode in [
            MaterialBindingMode::BindingArray,
            MaterialBindingMode::Expanded,
        ] {
            let binding = MaterialBindingConfig {
                mode,
                max_textures: 256,
            };
            for kind in [UiLayerKind::Screen, UiLayerKind::World] {
                for role in [ProgramRole::Shading, ProgramRole::Feedback] {
                    // The world shader's prelude is expanded by the shader loader.
                    let source = shader_source(kind, binding, role);
                    validate(&helio_core::shader::resolve(&source));
                }
            }
        }
    }
}
