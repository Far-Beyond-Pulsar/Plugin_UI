//! Each scene renderer's part: before the frame renders, it brings the
//! world's widgets up to date for the renderer's output and hands the UI
//! passes the frame. While no widget changed this is one runtime lookup, a few
//! revision compares and an `Arc` clone.

use pulsar_findings::Message;
use std::any::Any;
use std::sync::Arc;

use engine_backend::scene::SharedScene;
use engine_backend::subsystems::render::helio_renderer::RenderHostPart;
use helio_ui_api::{NO_TEXTURE, SCREEN_NODE, SCREEN_PASS_NAME, UI_FRAME, WORLD_PASS_NAME};
use pulsar_findings::{Category, Finding, Severity};
use pulsar_scenedb::gpu::GpuMirrorHandle;
use pulsar_settings::project::Watch;
use pulsar_world_registry::pulsar_scene_model::drawn_view::DrawnView;
use pulsar_world_registry::pulsar_scene_model::presentation;
use widget_asset::model::Vec2;

use crate::WidgetComponent;
use crate::component::BoundImages;
use crate::paint::Image;
use crate::runtime::{LOADING_KEY, PointerCamera, ensure_runtime, is_staged, runtime_of};
use crate::scaling::{PlayerSizes, ScreenScaling};

const PRESENCE_SOURCE: &str = "Widgets: render pipeline";

/// See the module doc.
#[derive(Default)]
pub struct UiHostPart {
    /// Reports a change of the project's screen scaling; made on the first
    /// frame.
    scaling: Option<Watch>,
    /// The same for the player's sizes.
    sizes: Option<Watch>,
    /// The pipeline whose passes were last checked, and what it lacked.
    checked: Option<(Option<String>, bool)>,
    /// The live textures' revision the widgets were painted at.
    live_revision: u64,
    /// Where the frame's picture shows the world.
    view: Option<DrawnView>,
}

/// The slot (uploading on first use) and size of a widget's loaded image.
pub fn image_slot(
    images: &BoundImages,
    path: &str,
    mirror: Option<&GpuMirrorHandle>,
) -> Option<Image> {
    // A live texture (`live:<name>`) is not loaded: something renders it, into
    // a slot of the scene's table.
    if let Some(name) = helio_component::live_textures::name_of(path) {
        let live = helio_component::live_textures::request(mirror?, name)?;
        return Some(Image {
            slot: live.handle,
            size: Vec2::new(live.size[0] as f32, live.size[1] as f32),
        });
    }
    let bound = images.images.get(path)?;
    let loaded = bound.image_for(helio_component::texture_assets::texture_asset_id_of(path))?;
    let slot = mirror.map_or(NO_TEXTURE, |mirror| {
        helio_component::texture_assets::texture_slot(bound, path, images.options, mirror, "widget")
    });
    Some(Image {
        slot,
        size: Vec2::new(loaded.width as f32, loaded.height as f32),
    })
}

impl UiHostPart {
    /// Say so when widgets exist and the pipeline draws none.
    fn check_pipeline(&mut self, renderer: &helio::Renderer, screen: bool, world: bool) {
        if !renderer.pipeline_status().is_ready() || renderer.pipeline_building().is_some() {
            return;
        }
        let id = renderer.pipeline_id();
        let seen = self
            .checked
            .as_ref()
            .is_some_and(|(checked, _)| checked.as_deref() == id);
        if !seen {
            let members = renderer.graph_members();
            let lacking =
                !(members.contains(&SCREEN_PASS_NAME) && members.contains(&WORLD_PASS_NAME));
            self.checked = Some((id.map(str::to_string), lacking));
        }
        let lacking = self.checked.as_ref().is_some_and(|(_, lacking)| *lacking);
        let findings = if lacking && (screen || world) {
            let title = Message::new(
                "UiEditor.Problem.PipelineTitle",
                "The render pipeline does not draw widgets",
            );
            let detail = Message::new("UiEditor.Problem.PipelineDetail", "The level has widgets, but %{pipeline} has no widget nodes, so they are not drawn. Add `Output: World Widgets` and `Output: Screen Widgets` (%{node}) after the tone map, or use a shipped pipeline.").with("node", SCREEN_NODE);
            let detail = match id {
                Some(pipeline) => detail.with("pipeline", pipeline),
                None => detail.with_part(
                    "pipeline",
                    Message::new("UiEditor.Problem.ActivePipeline", "the active pipeline"),
                ),
            };
            vec![
                Finding::said(
                    "ui-pass-missing",
                    Category::Project,
                    Severity::Warning,
                    title,
                )
                .detail_said(detail)
                .subject("Widgets"),
            ]
        } else {
            Vec::new()
        };
        // Publishing the same set again costs nothing.
        pulsar_findings::publish(PRESENCE_SOURCE, findings);
    }
}

impl RenderHostPart for UiHostPart {
    fn set_view(&mut self, view: &DrawnView) {
        self.view = Some(*view);
    }

    fn publish_frame(
        &mut self,
        scene: &SharedScene,
        renderer: &mut helio::Renderer,
        camera: Option<&helio::Camera>,
    ) {
        profiling::profile_scope!("Widgets::publish_frame");
        let found = {
            let store = scene.read();
            let found = runtime_of(&store.world);
            if found.is_none()
                && !is_staged(&store.world)
                && store.world.query::<&WidgetComponent>().next().is_none()
            {
                return;
            }
            found
        };
        let runtime = match found {
            Some(runtime) => runtime,
            None => match ensure_runtime(&mut scene.write().world) {
                Some(runtime) => runtime,
                None => return,
            },
        };
        let store = scene.read();
        let world = &store.world;
        let mirror = world.gpu_mirror();
        let size = [renderer.output_width(), renderer.output_height()];
        let origin = renderer.world_origin();
        let mut widgets = runtime.lock();
        let scaling = self.scaling.get_or_insert_with(|| {
            Watch::new(
                engine_state::settings::global_config(),
                crate::scaling::OWNER,
            )
        });
        if scaling.take() {
            widgets.set_scaling(ScreenScaling::from_config(
                engine_state::settings::global_config(),
            ));
        }
        let sizes = self.sizes.get_or_insert_with(|| {
            Watch::new(
                engine_state::settings::global_config(),
                crate::scaling::PLAYER_OWNER,
            )
        });
        if sizes.take() {
            widgets.set_player_sizes(PlayerSizes::from_config(
                engine_state::settings::global_config(),
            ));
        }
        widgets.sync(world);
        let textures = mirror.and_then(GpuMirrorHandle::texture_store);
        widgets.set_texture_store(textures.as_ref());
        match presentation::get(world) {
            Some(staged) => {
                widgets.set_presentation(staged.hud_hidden(), staged.subtitle_revision(), || {
                    staged.subtitle()
                });
                widgets.set_loading(staged.loading_revision(), || staged.loading());
            }
            // Its world was replaced: nothing is staged.
            None => {
                widgets.set_presentation(false, 0, || None);
                widgets.set_loading(0, || None);
            }
        }
        // A live picture that changed size is fitted again.
        let live_revision = helio_component::live_textures::revision();
        if std::mem::replace(&mut self.live_revision, live_revision) != live_revision {
            widgets.repaint_images();
        }
        let frame = widgets.frame(size, origin, self.view.as_ref(), &|images, path| {
            image_slot(images, path, mirror)
        });
        if let Some(camera) = camera {
            let view = camera.view_in(origin);
            widgets.pointer_view = Some((
                size,
                PointerCamera {
                    view_proj: camera.proj * view,
                    view,
                    origin,
                },
            ));
        }
        drop(widgets);
        let (screen, in_world) = frame.as_ref().map_or((false, false), |f| {
            // The engine's own loading screen is no widget of the project.
            let widgets = f.screen.batches.iter().any(|b| b.key != LOADING_KEY);
            (widgets, !f.world.batches.is_empty())
        });
        self.check_pipeline(renderer, screen, in_world);
        match frame {
            Some(frame) => {
                renderer.set_scene_payload::<helio_ui_api::UiFrame>(&UI_FRAME, Arc::clone(&frame));
            }
            // The renderer keeps a payload until told otherwise.
            None => renderer.clear_scene_payload::<helio_ui_api::UiFrame>(&UI_FRAME),
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
