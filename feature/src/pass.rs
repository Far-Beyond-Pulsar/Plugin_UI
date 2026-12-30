//! The UI pass: one pipeline, instanced quads, over the final image at output
//! resolution. [`UiLayerKind::Screen`] draws the screen layer in one draw
//! call; [`UiLayerKind::World`] draws one range per world widget, back to
//! front, each depth-tested in the shader against the scene.

use std::sync::{Arc, Mutex};

use helio_core::graph::ports::{Access, Io, Opt, Port, PortDecl, Ports, Texture, Value};
use helio_core::{
    DescriptorContext, PassContext, PortReads, PrepareContext, RenderPass, Result as HelioResult,
};
use helio_frame_api::gbuffer;
use helio_mats::{MaterialTable, MATERIAL_TABLE};
use helio_ui_api::{UiFrame, UiPlacement, UiPrimitive, UI_FRAME};

use crate::heap::Heap;

const PRIMITIVE_BYTES: u64 = std::mem::size_of::<UiPrimitive>() as u64;
const FIRST_PRIMITIVES: usize = 256;

/// The GPU copy of the glyph atlas, one for both passes of a graph.
#[derive(Clone)]
pub struct SharedAtlas(Arc<AtlasTexture>);

pub struct AtlasTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    /// The atlas version the texture holds.
    seen: Mutex<u64>,
}

impl SharedAtlas {
    pub fn new(device: &wgpu::Device, side: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("UI Glyph Atlas"),
            size: wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("UI Atlas Sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self(Arc::new(AtlasTexture {
            texture,
            view,
            sampler,
            seen: Mutex::new(0),
        }))
    }

    fn sync(&self, queue: &wgpu::Queue, frame: &UiFrame) {
        let side = frame.atlas.size();
        let mut seen = self
            .0
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *seen = frame
            .atlas
            .changes_since(*seen, &mut |x, y, region, texels| {
                let bytes = ((region - 1) * side + region) as usize * 4;
                helio_core::upload::write_texture(
                    queue,
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.0.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x, y, z: 0 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &texels[..bytes],
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(side * 4),
                        rows_per_image: Some(region),
                    },
                    wgpu::Extent3d {
                        width: region,
                        height: region,
                        depth_or_array_layers: 1,
                    },
                );
            });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiLayerKind {
    Screen,
    World,
}

/// The ports of a UI pass.
#[derive(Clone, Copy)]
pub struct UiPorts {
    frame: Opt<Value<UiFrame>>,
    textures: Opt<Value<MaterialTable>>,
    /// The surface the drawing passes draw over.
    target: Option<Port<Texture>>,
    /// The scene's depth: a world layer's test, and the feedback passes'
    /// attachment.
    depth: Option<Port<Texture>>,
}

impl UiPorts {
    fn declare_for(io: &mut Io, world: bool, feedback: bool) -> Self {
        let frame = io.payload(UI_FRAME);
        let textures = io.maybe("materials", MATERIAL_TABLE);
        let target = (!feedback).then(|| io.host_target("target", helio_core::host::TARGET));
        let depth = match (world, feedback) {
            (_, true) => Some(io.read_as("depth", gbuffer::DEPTH, Access::DepthAttachment)),
            (true, false) => Some(io.read("depth", gbuffer::DEPTH)),
            (false, false) => None,
        };
        Self {
            frame,
            textures,
            target,
            depth,
        }
    }
}

/// The ports of the node of one layer (`WORLD`) and role (`FEEDBACK`).
#[derive(Clone, Copy)]
pub struct UiNodePorts<const WORLD: bool, const FEEDBACK: bool>(pub UiPorts);

impl<const WORLD: bool, const FEEDBACK: bool> Ports for UiNodePorts<WORLD, FEEDBACK> {
    fn declare(io: &mut Io) -> Self {
        Self(UiPorts::declare_for(io, WORLD, FEEDBACK))
    }
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    output: [f32; 2],
    linear_output: u32,
    pad: u32,
}

struct WorldBindings {
    layout: wgpu::BindGroupLayout,
    placements: wgpu::Buffer,
    capacity: usize,
    revision: Option<u64>,
    centres: Vec<[f32; 3]>,
    /// The bind group and the depth view and camera buffer it was made for.
    group: Option<(wgpu::TextureView, wgpu::Buffer, wgpu::BindGroup)>,
}

/// See the module doc.
pub struct UiPass {
    decls: Vec<PortDecl>,
    io: UiPorts,
    kind: UiLayerKind,
    /// What the pass is for: drawing the widgets, or the texture feedback pass
    /// that re-draws them at a reduced resolution to note which images they
    /// read ([`UiPass::feedback`], `helio_mats::feedback`).
    role: helio_mats::ProgramRole,
    /// The feedback pass's resolution (`helio_mats::FeedbackLayout`, the table's).
    feedback_layout: helio_mats::FeedbackLayout,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    textures_layout: wgpu::BindGroupLayout,
    material_binding: helio_mats::MaterialBindingConfig,
    atlas: SharedAtlas,
    globals: wgpu::Buffer,
    shown_globals: Option<Globals>,
    linear_output: bool,
    primitives: wgpu::Buffer,
    capacity: usize,
    heap: Heap,
    group: Option<wgpu::BindGroup>,
    /// The table's version, the depth a world layer's feedback pass was bound with, and
    /// the group.
    textures: Option<(u64, Option<wgpu::TextureView>, wgpu::BindGroup)>,
    /// Bound while no materials plugin publishes the texture table: text and
    /// shapes still draw.
    stand_in: helio_mats::MaterialStandIn,
    world: Option<WorldBindings>,
    /// World runs in draw order: `(squared distance, run index)`.
    order: Vec<(f32, u32)>,
    visible: bool,
}

fn primitive_buffer(device: &wgpu::Device, primitives: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("UI Primitives"),
        size: primitives as u64 * PRIMITIVE_BYTES,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn placement_buffer(device: &wgpu::Device, rows: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("UI Placements"),
        size: (rows * std::mem::size_of::<UiPlacement>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn storage_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// The shader of `kind` for a device's texture table, for a pass of `role`.
/// The feedback program is the drawing program with the feedback entry
/// appended: the entry reads the guard's inputs, which only that pass binds.
pub fn shader_source(
    kind: UiLayerKind,
    binding: helio_mats::MaterialBindingConfig,
    role: helio_mats::ProgramRole,
) -> String {
    let common = include_str!("../shaders/ui_common.wgsl");
    let body = match kind {
        UiLayerKind::Screen => include_str!("../shaders/ui_screen.wgsl"),
        UiLayerKind::World => include_str!("../shaders/ui_world.wgsl"),
    };
    let source = match role {
        // The drawing pass records nothing (`helio_mats::without_texture_demand`).
        helio_mats::ProgramRole::Shading => {
            helio_mats::without_texture_demand(&format!("{common}\n{body}"))
        }
        helio_mats::ProgramRole::Feedback => {
            let feedback = match kind {
                UiLayerKind::Screen => include_str!("../shaders/ui_screen_feedback.wgsl"),
                UiLayerKind::World => include_str!("../shaders/ui_world_feedback.wgsl"),
            };
            // The demand snippet goes in here: the program carries its own recording note.
            helio_mats::inline_texture_demand(&format!("{common}\n{body}\n{feedback}"))
        }
    };
    let source = binding.lower_scene_texture_table(&source);
    // The rows and, for the world, the frame's camera come first.
    let prelude = match kind {
        UiLayerKind::Screen => "",
        UiLayerKind::World => "//!use helio_prelude\n",
    };
    let enable = if binding.uses_binding_arrays() {
        "enable wgpu_binding_array;\n"
    } else {
        ""
    };
    format!("{enable}{prelude}{}\n{source}", helio_ui_api::UI_WGSL)
}

impl UiPass {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        kind: UiLayerKind,
        target: wgpu::TextureFormat,
        atlas: SharedAtlas,
    ) -> Self {
        Self::build(
            device,
            queue,
            kind,
            target,
            atlas,
            helio_mats::ProgramRole::Shading,
            helio_mats::FeedbackLayout::default(),
        )
    }

    /// The texture feedback pass of a layer (`helio_mats::feedback`): the same
    /// primitives drawn again, in the frame's `Slot::Feedback`, at a quarter
    /// of the output's resolution on each axis into no target, with a fragment
    /// shader that only notes the images they read (`texture_demand.wgsl`).
    /// The drawing pass records nothing, so it is not slowed by a shader with
    /// side effects. What counts as visible is the layer's: a screen widget
    /// draws over the final image with no depth test, so it is visible
    /// wherever it draws; a world widget is visible where the scene's depth
    /// does not hide it, the test its drawing pass applies.
    pub fn feedback(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        kind: UiLayerKind,
        target: wgpu::TextureFormat,
        atlas: SharedAtlas,
        layout: helio_mats::FeedbackLayout,
    ) -> Self {
        Self::build(
            device,
            queue,
            kind,
            target,
            atlas,
            helio_mats::ProgramRole::Feedback,
            layout,
        )
    }

    fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        kind: UiLayerKind,
        target: wgpu::TextureFormat,
        atlas: SharedAtlas,
        role: helio_mats::ProgramRole,
        feedback_layout: helio_mats::FeedbackLayout,
    ) -> Self {
        let feedback = role == helio_mats::ProgramRole::Feedback;
        let (decls, io) = match (kind == UiLayerKind::World, feedback) {
            (false, false) => ports_of::<false, false>(),
            (false, true) => ports_of::<false, true>(),
            (true, false) => ports_of::<true, false>(),
            (true, true) => ports_of::<true, true>(),
        };
        let material_binding = helio_mats::MaterialBindingConfig::for_device(device);
        let source = shader_source(kind, material_binding, role);
        let label = match (kind, feedback) {
            (UiLayerKind::Screen, false) => "UI Screen Shader",
            (UiLayerKind::World, false) => "UI World Shader",
            (UiLayerKind::Screen, true) => "UI Screen Feedback Shader",
            (UiLayerKind::World, true) => "UI World Feedback Shader",
        };
        let shader = helio_core::shader::module(device, label, source.as_str());
        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("UI Layer"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: both,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                storage_entry(1, both),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let mut entries = Vec::new();
        material_binding.append_layout_entries(&mut entries, 0, wgpu::ShaderStages::FRAGMENT);
        // Only the feedback pass records. A world layer's also binds the
        // guard's inputs (it reads the parameters; its visibility test is its
        // own, `ui_world_feedback.wgsl`); a screen layer's needs the buffer
        // alone.
        if feedback {
            match kind {
                UiLayerKind::Screen => material_binding.append_demand_layout_entry(
                    &mut entries,
                    0,
                    wgpu::ShaderStages::FRAGMENT,
                ),
                UiLayerKind::World => material_binding.append_feedback_layout_entries(
                    &mut entries,
                    0,
                    wgpu::ShaderStages::FRAGMENT,
                ),
            }
        }
        let textures_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("UI Textures"),
            entries: &entries,
        });
        let world = (kind == UiLayerKind::World).then(|| WorldBindings {
            layout: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("UI World"),
                entries: &[
                    storage_entry(0, both),
                    storage_entry(1, wgpu::ShaderStages::VERTEX),
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            }),
            placements: placement_buffer(device, 8),
            capacity: 8,
            revision: None,
            centres: Vec::new(),
            group: None,
        });
        let mut layouts = vec![Some(&layout), Some(&textures_layout)];
        if let Some(world) = &world {
            layouts.push(Some(&world.layout));
        }
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("UI"),
            bind_group_layouts: &layouts,
            immediate_size: 0,
        });
        let color_targets = [Some(wgpu::ColorTargetState {
            format: target,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        })];
        let feedback_constants = helio_mats::feedback::fragment_constants_for(feedback_layout);
        let pipeline = helio_core::shader::create_render_pipeline(
            device,
            wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                primitive: wgpu::PrimitiveState::default(),
                // The feedback pass attaches the frame's depth only because a
                // pass needs an attachment: no test, no write.
                depth_stencil: feedback.then(helio_mats::feedback::depth_stencil_state),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(if feedback { "fs_feedback" } else { "fs_main" }),
                    // The feedback pass draws into no target.
                    targets: if feedback { &[] } else { &color_targets },
                    compilation_options: wgpu::PipelineCompilationOptions {
                        // The pass's pixels are larger than the output's, which
                        // the footprints it notes are measured in.
                        constants: if feedback { &feedback_constants } else { &[] },
                        ..Default::default()
                    },
                }),
                multiview_mask: None,
                cache: None,
            },
        );
        Self {
            decls,
            io,
            kind,
            role,
            feedback_layout,
            pipeline,
            layout,
            textures_layout,
            material_binding,
            atlas,
            globals: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("UI Globals"),
                size: std::mem::size_of::<Globals>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            shown_globals: None,
            linear_output: helio_core::output::takes_linear(target),
            primitives: primitive_buffer(device, FIRST_PRIMITIVES),
            capacity: FIRST_PRIMITIVES,
            heap: Heap::default(),
            group: None,
            textures: None,
            stand_in: helio_mats::MaterialStandIn::new(device, queue),
            world,
            order: Vec::new(),
            visible: false,
        }
    }

    fn prepare_layer(&mut self, ctx: &PrepareContext, frame: &UiFrame) {
        let layer = match self.kind {
            UiLayerKind::Screen => &frame.screen,
            UiLayerKind::World => &frame.world,
        };
        if self.heap.is_stale(layer) {
            // Room for the worst case: every batch rewritten into new runs.
            let required = Heap::required(layer).max(self.heap.len() as usize);
            if required > self.capacity {
                self.capacity = required.next_power_of_two();
                self.primitives = primitive_buffer(ctx.device, self.capacity);
                self.heap.invalidate();
                self.group = None;
            }
            let buffer = &self.primitives;
            self.heap.sync(layer, &mut |write| {
                ctx.write_buffer(
                    buffer,
                    u64::from(write.start) * PRIMITIVE_BYTES,
                    bytemuck::cast_slice(write.primitives),
                );
            });
        }
        if let Some(world) = &mut self.world {
            if world.revision != Some(frame.placements.revision) {
                world.revision = Some(frame.placements.revision);
                let rows = &frame.placements.rows;
                if rows.len() > world.capacity {
                    world.capacity = rows.len().next_power_of_two();
                    world.placements = placement_buffer(ctx.device, world.capacity);
                    world.group = None;
                }
                if !rows.is_empty() {
                    ctx.write_buffer(&world.placements, 0, bytemuck::cast_slice(rows));
                }
                world.centres.clear();
                world
                    .centres
                    .extend(rows.iter().map(|r| [r.centre[0], r.centre[1], r.centre[2]]));
            }
            // The feedback pass blends nothing: its draws need no order.
            if self.role == helio_mats::ProgramRole::Feedback {
                return;
            }
            // Back to front: translucent widgets blend over the ones behind.
            let eye = ctx.camera_data.position_near;
            self.order.clear();
            for (index, run) in self.heap.runs().iter().enumerate() {
                let centre = world
                    .centres
                    .get(run.placement as usize)
                    .copied()
                    .unwrap_or_default();
                let d: f32 = (0..3).map(|i| (centre[i] - eye[i]).powi(2)).sum();
                self.order.push((d, index as u32));
            }
            self.order
                .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        }
    }
}

fn ports_of<const WORLD: bool, const FEEDBACK: bool>() -> (Vec<PortDecl>, UiPorts) {
    let (decls, ports) = UiNodePorts::<WORLD, FEEDBACK>::declared(Vec::new());
    (decls, ports.0)
}

impl RenderPass for UiPass {
    fn ports(&self) -> &[PortDecl] {
        &self.decls
    }

    fn name(&self) -> &'static str {
        match (self.kind, self.role) {
            (UiLayerKind::Screen, helio_mats::ProgramRole::Shading) => {
                helio_ui_api::SCREEN_PASS_NAME
            }
            (UiLayerKind::World, helio_mats::ProgramRole::Shading) => helio_ui_api::WORLD_PASS_NAME,
            (UiLayerKind::Screen, helio_mats::ProgramRole::Feedback) => "UiScreenFeedback",
            (UiLayerKind::World, helio_mats::ProgramRole::Feedback) => "UiWorldFeedback",
        }
    }

    fn prepare(&mut self, ctx: &PrepareContext) -> HelioResult<()> {
        let frame = ctx.try_value(self.io.frame);
        self.visible = false;
        let Some(frame) = frame else {
            return Ok(());
        };
        self.prepare_layer(ctx, &frame);
        self.visible = !self.heap.runs().is_empty();
        // The feedback pass samples no glyph: the drawing pass keeps the atlas.
        if self.visible && self.role == helio_mats::ProgramRole::Shading {
            self.atlas.sync(ctx.queue, &frame);
        }
        Ok(())
    }

    fn render_pass_descriptor<'a>(
        &'a self,
        ctx: &DescriptorContext<'a>,
        storage: &'a mut helio_core::RenderFrameStorage,
    ) -> Option<wgpu::RenderPassDescriptor<'a>> {
        if self.role == helio_mats::ProgramRole::Feedback {
            let depth = self.io.depth.expect("a feedback pass has depth");
            let table = ctx.ports.try_value(self.io.textures);
            // A render the pass does not run in opens no render pass at all.
            if helio_mats::feedback::skips(ctx.ports.texture(depth), table.as_deref()) {
                return None;
            }
            // No target: the frame's depth, read-only (a world layer samples
            // it as well), is the one attachment a pass needs.
            return Some(wgpu::RenderPassDescriptor {
                label: Some("UI Feedback Pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(helio_mats::feedback::depth_attachment(
                    ctx.ports.view(depth),
                )),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        let target = ctx
            .ports
            .view(self.io.target.expect("a drawing pass has a target"));
        let attachments: &'a [Option<wgpu::RenderPassColorAttachment<'a>>] = storage
            .retain_boxed_slice(Box::new([Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })]));
        Some(wgpu::RenderPassDescriptor {
            label: Some("UI Pass"),
            color_attachments: attachments,
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
    }

    fn execute(&mut self, ctx: &mut PassContext) -> HelioResult<()> {
        if !self.visible {
            return Ok(());
        }
        let table = ctx.try_value(self.io.textures);
        let views = table
            .as_ref()
            .map(|table| table.view_refs())
            .unwrap_or_default();
        let textures = match &table {
            Some(table) => table.bindings(&views),
            None => self.stand_in.textures(),
        };
        let depth = self.io.depth.map(|depth| ctx.view(depth));
        let size = ctx.target.texture().size();
        let globals = Globals {
            output: [size.width as f32, size.height as f32],
            linear_output: u32::from(self.linear_output),
            pad: 0,
        };
        if self.shown_globals != Some(globals) {
            self.shown_globals = Some(globals);
            helio_core::upload::write_buffer(
                ctx.queue,
                &self.globals,
                0,
                bytemuck::bytes_of(&globals),
            );
        }
        // The group follows the table's version and, for a world layer's
        // feedback pass, the depth it was bound with.
        let bound_depth = (self.role == helio_mats::ProgramRole::Feedback
            && self.kind == UiLayerKind::World)
            .then(|| depth.clone())
            .flatten();
        if self.textures.as_ref().map(|t| (t.0, t.1.clone()))
            != Some((textures.version, bound_depth.clone()))
        {
            let mut entries = Vec::new();
            self.material_binding.append_bind_group_entries(
                &mut entries,
                0,
                textures.texture_views,
                textures.sampler,
                textures.entries,
                textures.graph_textures,
            );
            // Only the feedback pass records (see `UiPass::build`).
            if self.role == helio_mats::ProgramRole::Feedback {
                match self.kind {
                    UiLayerKind::Screen => self.material_binding.append_demand_bind_group_entry(
                        &mut entries,
                        0,
                        textures.demand,
                    ),
                    UiLayerKind::World => self.material_binding.append_feedback_bind_group_entries(
                        &mut entries,
                        0,
                        &textures,
                        depth.as_ref().expect("a feedback pass has depth"),
                    ),
                }
            }
            let group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("UI Textures"),
                layout: &self.textures_layout,
                entries: &entries,
            });
            self.textures = Some((textures.version, bound_depth, group));
        }
        if self.group.is_none() {
            self.group = Some(ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("UI Layer"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.globals.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.primitives.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.atlas.0.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.atlas.0.sampler),
                    },
                ],
            }));
        }
        if let Some(world) = &mut self.world {
            let depth = depth.as_ref().expect("a world layer has depth");
            let stale = world
                .group
                .as_ref()
                .is_none_or(|(bound, camera, _)| bound != depth || camera != ctx.camera);
            if stale {
                let group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("UI World"),
                    layout: &world.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: ctx.camera.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: world.placements.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(depth),
                        },
                    ],
                });
                world.group = Some((depth.clone(), ctx.camera.clone(), group));
            }
        }
        let count = self.heap.len();
        let origin = textures.feedback_origin;
        let depth_texture = self.io.depth.and_then(|depth| ctx.texture(depth));
        if self.role == helio_mats::ProgramRole::Feedback
            && helio_mats::feedback::skips(depth_texture.as_ref(), table.as_deref())
        {
            // Not a render the feedback pass runs in (its cadence, off, or a multiview frame).
            return Ok(());
        }
        let Some(mut rp) = ctx.render_cmds() else {
            return Ok(());
        };
        if self.role == helio_mats::ProgramRole::Feedback {
            // A quarter of the output's resolution on each axis, each pixel
            // standing for one pixel of its block of the output this frame
            // (`helio_mats::feedback`): the layout units, the footprints and
            // the world layer's depth test are the output's.
            let [x, y, width, height] = helio_mats::feedback::viewport_for(
                self.feedback_layout,
                size.width,
                size.height,
                origin,
            );
            rp.set_viewport(x, y, width, height, 0.0, 1.0);
            helio_mats::feedback::note_drawn_at(table.as_deref(), self.feedback_layout.divisor);
        }
        rp.set_pipeline(&self.pipeline);
        let (Some(group), Some((_, _, textures))) = (&self.group, &self.textures) else {
            return Ok(());
        };
        rp.set_bind_group(0, group, &[]);
        rp.set_bind_group(1, textures, &[]);
        match &self.world {
            None => rp.draw(0..6, 0..count),
            Some(world) => {
                let Some((_, _, group)) = &world.group else {
                    return Ok(());
                };
                rp.set_bind_group(2, group, &[]);
                if self.role == helio_mats::ProgramRole::Feedback {
                    // Nothing blends: every widget in one draw.
                    rp.draw(0..6, 0..count);
                    return Ok(());
                }
                for (_, index) in &self.order {
                    let run = self.heap.runs()[*index as usize];
                    rp.draw(0..6, run.start..run.start + run.len);
                }
            }
        }
        Ok(())
    }
}
