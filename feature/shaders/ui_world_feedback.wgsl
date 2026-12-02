//!use texture_feedback
// The world layer's feedback pass (`UiPass::feedback`), appended to
// `ui_common.wgsl` and `ui_world.wgsl` (whose vertex stage and depth test it
// shares) only in the feedback program: the same widgets at a quarter of the
// output's resolution on each axis, into no target, noting the images they read
// where the scene does not hide them.
//
// The frame's depth is at the internal resolution and jittered, and a world
// widget is drawn at the output's, unjittered, so the shared guard
// (`texture_feedback_visible`, which indexes the frame's depth by the pass's
// own pixel) does not apply. The widget's own test, `visible_fraction`, does:
// the pass's viewport (`helio_mats::feedback::viewport`, over the output's size)
// puts each pixel's centre on the centre of one pixel of the output, so the
// test is asked at that pixel, which is what the shading pass shows there. Only
// the guard's parameters (which pixel of each block this frame) are used; the
// guard's own depth input is bound with them and not read.
@group(1) @binding(3) var texture_feedback_depth: texture_depth_2d;
@group(1) @binding(4) var<storage, read> texture_feedback: TextureFeedbackParams;

@fragment
fn fs_feedback(in: UiVarying) {
    // The centre of the output pixel this pixel of the pass stands for.
    let centre = vec2<f32>(texture_feedback_texel(in.position)) + vec2<f32>(0.5);
    let visible = visible_fraction(vec4<f32>(centre, in.position.z, in.position.w)) > 0.0;
    note_image(in, visible);
}
