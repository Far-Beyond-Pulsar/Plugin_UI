// The screen layer's feedback pass (`UiPass::feedback`), appended to
// `ui_common.wgsl` and `ui_screen.wgsl` (whose vertex stage it shares) only in
// the feedback program: the same primitives at a quarter of the output's
// resolution on each axis, into no target, noting the images they read.
//
// A screen widget is drawn over the final image with no depth test, so it is
// visible wherever it draws: no guard (`texture_feedback.wgsl`).

@fragment
fn fs_feedback(in: UiVarying) {
    note_image(in, true);
}
