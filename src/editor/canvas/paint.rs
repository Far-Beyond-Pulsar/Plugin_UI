//! Painting a display list with GPUI.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::*;

use crate::arc;
use crate::display::{fit_image, Cmd, Fill, Justify, PlaceholderKind};
use crate::model::{Color, Rect, Vec2};

use super::metrics::paint_text;
use super::stroke::Stroke;

/// An image of the project, read through the project's filesystem. GPUI's own
/// path loader reads this machine's disk, where a remote project has no files.
enum ProjectImage {}

impl Asset for ProjectImage {
    type Source = PathBuf;
    type Output = Result<Arc<RenderImage>, SharedString>;

    fn load(
        path: PathBuf,
        cx: &mut App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let svg_renderer = cx.svg_renderer();
        async move {
            let failed =
                |error: &dyn std::fmt::Display| format!("{}: {error}", path.display()).into();
            let bytes = engine_fs::virtual_fs::read_file(&path).map_err(|error| failed(&error))?;
            // What the bytes say they are, whatever the file is called; an SVG says nothing.
            let Ok(format) = image::guess_format(&bytes) else {
                return svg_renderer
                    .render_single_frame(&bytes, 1.0, false)
                    .map_err(|error| failed(&error));
            };
            // The canvas shows the first frame of an animation.
            let picture = image::load_from_memory_with_format(&bytes, format)
                .map_err(|error| failed(&error))?;
            let frame = image::Frame::new(picture.into_rgba8());
            Ok(Arc::new(RenderImage::new(vec![frame])))
        }
    }
}

/// Where and how large the widget is drawn on the canvas.
#[derive(Clone, Copy, Debug)]
pub struct Surface {
    /// The canvas's top-left corner in window pixels.
    pub origin: Point<Pixels>,
    /// Window pixels per widget pixel.
    pub scale: f32,
    /// The widget's corner, in canvas pixels from `origin`.
    pub pan: Vec2,
}

impl Surface {
    pub fn point(&self, p: Vec2) -> Point<Pixels> {
        point(
            self.origin.x + px(self.pan.x + p.x * self.scale),
            self.origin.y + px(self.pan.y + p.y * self.scale),
        )
    }

    pub fn bounds(&self, r: Rect) -> Bounds<Pixels> {
        Bounds::new(
            self.point(r.origin()),
            size(px(r.w * self.scale), px(r.h * self.scale)),
        )
    }
}

pub fn hsla(c: Color) -> Hsla {
    Rgba {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
    .into()
}

fn corners(r: [f32; 4], k: f32) -> Corners<Pixels> {
    Corners {
        top_left: px(r[0] * k),
        top_right: px(r[1] * k),
        bottom_right: px(r[2] * k),
        bottom_left: px(r[3] * k),
    }
}

pub(super) fn background(fill: Fill) -> Background {
    match fill {
        Fill::Solid(c) => hsla(c).into(),
        Fill::Gradient { angle, from, to } => linear_gradient(
            angle,
            linear_color_stop(hsla(from), 0.0),
            linear_color_stop(hsla(to), 1.0),
        ),
        // GPUI draws two-stop linear gradients only: a radial or three-stop
        // fill is approximated in the designer (the game draws it exactly).
        Fill::Ramp {
            angle, from, to, ..
        } => linear_gradient(
            angle,
            linear_color_stop(hsla(from), 0.0),
            linear_color_stop(hsla(to), 1.0),
        ),
    }
}

/// A filled circle `width` across.
pub(super) fn dot(window: &mut Window, at: Point<Pixels>, width: f32, color: Hsla) {
    let half = px(width * 0.5);
    let bounds = Bounds::new(point(at.x - half, at.y - half), size(px(width), px(width)));
    window.paint_quad(fill(bounds, color).corner_radii(half));
}

/// Everything a painter needs besides the commands.
pub struct Painter<'a> {
    pub surface: Surface,
    pub font_family: SharedString,
    /// Where project-relative image paths are rooted.
    pub project_root: &'a Path,
    /// Colors for placeholders, from the theme.
    pub problem: Hsla,
    pub hint: Hsla,
    pub text: Hsla,
}

impl Painter<'_> {
    pub fn paint(&self, cmds: &[Cmd], window: &mut Window, cx: &mut App) {
        let mut at = 0;
        self.run(cmds, &mut at, window, cx);
    }

    /// Run commands until the clip this call was opened by ends (or the list does).
    fn run(&self, cmds: &[Cmd], at: &mut usize, window: &mut Window, cx: &mut App) {
        while *at < cmds.len() {
            let cmd = &cmds[*at];
            *at += 1;
            match cmd {
                Cmd::PushClip(rect) => {
                    let mask = ContentMask {
                        bounds: self.surface.bounds(*rect),
                    };
                    window.with_content_mask(Some(mask), |window| self.run(cmds, at, window, cx));
                }
                Cmd::PopClip => return,
                // GPUI cannot rotate quads and text: the designer shows them
                // unrotated.
                Cmd::PushRotation { .. } | Cmd::PopRotation | Cmd::ClipRadii(_) => {}
                other => self.draw(other, window, cx),
            }
        }
    }

    fn draw(&self, cmd: &Cmd, window: &mut Window, cx: &mut App) {
        let k = self.surface.scale;
        match cmd {
            Cmd::PushClip(_)
            | Cmd::PopClip
            | Cmd::PushRotation { .. }
            | Cmd::PopRotation
            | Cmd::ClipRadii(_) => {}
            Cmd::Shadow {
                rect,
                radii,
                blur,
                color,
            } => {
                window.paint_shadows(
                    self.surface.bounds(*rect),
                    corners(*radii, k),
                    &[BoxShadow {
                        color: hsla(*color),
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(blur * k),
                        spread_radius: px(0.0),
                    }],
                );
            }
            Cmd::Quad {
                rect,
                radii,
                fill,
                border,
                dash,
            } => {
                let (width, color) = border.unwrap_or((0.0, Color::TRANSPARENT));
                window.paint_quad(PaintQuad {
                    bounds: self.surface.bounds(*rect),
                    corner_radii: corners(*radii, k),
                    background: background(*fill),
                    border_widths: Edges::all(px(width * k)),
                    border_color: hsla(color),
                    border_style: if *dash > 0.0 {
                        BorderStyle::Dashed
                    } else {
                        BorderStyle::Solid
                    },
                });
            }
            Cmd::Text {
                rect,
                text,
                size,
                weight,
                italic,
                color,
                justify,
                wrap,
                line_height,
                font,
                spacing: _,
                outline: _,
                moving,
            } => {
                let mono = SharedString::from("JetBrains Mono");
                let family = if font == "mono" {
                    &mono
                } else {
                    &self.font_family
                };
                let align = match justify {
                    Justify::Left => TextAlign::Left,
                    Justify::Center => TextAlign::Center,
                    Justify::Right => TextAlign::Right,
                };
                paint_text(
                    window,
                    cx,
                    family,
                    self.surface.bounds(*rect),
                    text,
                    size * k,
                    weight,
                    *italic,
                    hsla(*color),
                    align,
                    *wrap,
                    *line_height,
                    Some((moving, k)),
                );
            }
            Cmd::Image {
                rect,
                path,
                tint,
                stretch,
                radii,
                natural,
                slice: _,
                slice_scale: _,
            } => self.draw_image(*rect, path, *tint, stretch, *radii, *natural, window, cx),
            Cmd::Check { rect, color } => {
                let b = self.surface.bounds(*rect);
                let (x, y, w, h) = (
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                );
                let mut path = PathBuilder::stroke(px((w * 0.16).max(1.5)));
                path.move_to(gpui::point(px(x + w * 0.05), px(y + h * 0.55)));
                path.line_to(gpui::point(px(x + w * 0.38), px(y + h * 0.88)));
                path.line_to(gpui::point(px(x + w * 0.95), px(y + h * 0.15)));
                if let Ok(path) = path.build() {
                    window.paint_path(path, hsla(*color));
                }
            }
            Cmd::Chevron {
                center,
                size: s,
                color,
            } => {
                let c = self.surface.point(*center);
                let (cx0, cy0, r) = (f32::from(c.x), f32::from(c.y), s * k);
                let mut path = PathBuilder::stroke(px((r * 0.32).max(1.2)));
                path.move_to(gpui::point(px(cx0 - r), px(cy0 - r * 0.5)));
                path.line_to(gpui::point(px(cx0), px(cy0 + r * 0.5)));
                path.line_to(gpui::point(px(cx0 + r), px(cy0 - r * 0.5)));
                if let Ok(path) = path.build() {
                    window.paint_path(path, hsla(*color));
                }
            }
            Cmd::Arc {
                center,
                radius,
                thickness,
                track,
                fill,
                round,
                fill_color,
                track_color,
            } => {
                let centre = self.surface.point(*center);
                let (radius, thickness) = (radius * k, thickness * k);
                // Points about two pixels apart on the outer edge.
                let step = 2.0 / (radius + thickness * 0.5).max(1.0);
                for (part, color) in [(Some(*track), track_color), (*fill, fill_color)] {
                    let Some(part) = part.filter(|_| color.a > 0.0) else {
                        continue;
                    };
                    let mut path = PathBuilder::fill();
                    for polygon in arc::outline(part, radius, thickness, *round, step) {
                        let points: Vec<_> = polygon
                            .iter()
                            .map(|[x, y]| point(centre.x + px(*x), centre.y + px(*y)))
                            .collect();
                        path.add_polygon(&points, true);
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, hsla(*color));
                    }
                }
            }
            Cmd::Path {
                path,
                width,
                round,
                trim,
                fill,
                rect: _,
            } => Stroke {
                path,
                width: *width,
                round: *round,
                trim,
                fill,
            }
            .paint(&self.surface, window),
            Cmd::Placeholder { rect, label, kind } => {
                let color = if *kind == PlaceholderKind::Problem {
                    self.problem
                } else {
                    self.hint
                };
                let b = self.surface.bounds(*rect);
                window.paint_quad(PaintQuad {
                    bounds: b,
                    corner_radii: Corners::all(px(4.0 * k)),
                    background: color.opacity(0.08).into(),
                    border_widths: Edges::all(px(1.0)),
                    border_color: color.opacity(0.9),
                    border_style: BorderStyle::Dashed,
                });
                let pad = 6.0 * k;
                paint_text(
                    window,
                    cx,
                    &self.font_family,
                    Bounds::new(
                        point(b.origin.x + px(pad), b.origin.y + px(pad)),
                        size(
                            (b.size.width - px(pad * 2.0)).max(px(0.0)),
                            (b.size.height - px(pad * 2.0)).max(px(0.0)),
                        ),
                    ),
                    label,
                    (12.0 * k).max(1.0),
                    "medium",
                    false,
                    color,
                    TextAlign::Center,
                    true,
                    1.2,
                    None,
                );
            }
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn draw_image(
        &self,
        rect: Rect,
        path: &str,
        tint: Color,
        stretch: &str,
        radii: [f32; 4],
        natural: Vec2,
        window: &mut Window,
        cx: &mut App,
    ) {
        let k = self.surface.scale;
        let image = (!path.is_empty()).then(|| {
            let full = pulsar_reflection::ImageRef::parse(path)
                .and_then(|reference| {
                    engine_fs::project_file_index_for_path(self.project_root).and_then(|index| {
                        index
                            .path_for_asset_id_kind("image", reference.as_str())
                            .ok()
                            .flatten()
                    })
                })
                .unwrap_or_else(|| self.project_root.join(path));
            window.use_asset::<AssetLogger<ProjectImage>>(&full, cx)
        });
        match image {
            Some(Some(Ok(data))) => {
                let size = data.size(0);
                let natural = Vec2::new(size.width.0 as f32, size.height.0 as f32);
                let dest = fit_image(rect, natural, stretch);
                let _ = tint;
                // Parts beyond the box (cover mode) are clipped to it.
                let mask = ContentMask {
                    bounds: self.surface.bounds(rect),
                };
                window.with_content_mask(Some(mask), |window| {
                    let _ = window.paint_image(
                        self.surface.bounds(dest),
                        corners(radii, k),
                        data.clone(),
                        0,
                        false,
                    );
                });
            }
            // Loading: nothing yet; the asset system re-renders when it arrives.
            Some(None) => {}
            // No image chosen or it can't be read: a hatched stand-in.
            _ => {
                let b = self.surface.bounds(fit_image(rect, natural, stretch));
                window.paint_quad(PaintQuad {
                    bounds: b,
                    corner_radii: corners(radii, k),
                    background: self.hint.opacity(0.10).into(),
                    border_widths: Edges::all(px(1.0)),
                    border_color: self.hint.opacity(0.6),
                    border_style: BorderStyle::Dashed,
                });
                let (x, y, w, h) = (
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                );
                let mut line = PathBuilder::stroke(px(1.0));
                line.move_to(gpui::point(px(x), px(y)));
                line.line_to(gpui::point(px(x + w), px(y + h)));
                line.move_to(gpui::point(px(x + w), px(y)));
                line.line_to(gpui::point(px(x), px(y + h)));
                if let Ok(path) = line.build() {
                    window.paint_path(path, self.hint.opacity(0.35));
                }
            }
        }
        let _ = &self.text;
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use anyhow::Result;
    use engine_fs::{FsEntry, FsMetadata, FsProvider, LocalFsProvider};
    // By name: `gpui::*` has a `test` that would shadow the one `gpui::test` writes.
    use gpui::TestAppContext;

    use super::ProjectImage;

    const PICTURE: &str = "/a-remote-project/picture.svg";
    const SVG: &[u8] =
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2"><rect width="4" height="2"/></svg>"#;

    /// A project whose one picture is not on this machine's disk. Everything else
    /// is, for the tests that run beside this one.
    struct RemotePicture(LocalFsProvider);

    impl FsProvider for RemotePicture {
        fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
            if path == Path::new(PICTURE) {
                return Ok(SVG.to_vec());
            }
            self.0.read_file(path)
        }
        fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
            self.0.write_file(path, content)
        }
        fn write_file_atomically(&self, path: &Path, content: &[u8]) -> Result<()> {
            self.0.write_file_atomically(path, content)
        }
        fn create_file(&self, path: &Path, content: &[u8]) -> Result<()> {
            self.0.create_file(path, content)
        }
        fn delete_path(&self, path: &Path) -> Result<()> {
            self.0.delete_path(path)
        }
        fn rename(&self, from: &Path, to: &Path) -> Result<()> {
            self.0.rename(from, to)
        }
        fn list_dir(&self, path: &Path) -> Result<Vec<FsEntry>> {
            self.0.list_dir(path)
        }
        fn create_dir_all(&self, path: &Path) -> Result<()> {
            self.0.create_dir_all(path)
        }
        fn exists(&self, path: &Path) -> Result<bool> {
            self.0.exists(path)
        }
        fn metadata(&self, path: &Path) -> Result<FsMetadata> {
            self.0.metadata(path)
        }
    }

    #[gpui::test]
    async fn a_picture_loads_from_the_projects_filesystem(cx: &mut TestAppContext) {
        engine_fs::virtual_fs::set_provider(Arc::new(RemotePicture(LocalFsProvider::new())));
        let load = |path: &str, cx: &mut TestAppContext| {
            cx.update(|cx| cx.fetch_asset::<ProjectImage>(&path.into()).0)
        };
        let picture = load(PICTURE, cx).await;
        let missing = load("/a-remote-project/none.png", cx).await;
        engine_fs::virtual_fs::reset_to_local();

        // An SVG is drawn at twice its size, for smooth edges.
        let size = picture.expect("the picture loads").size(0);
        let scale = gpui::SMOOTH_SVG_SCALE_FACTOR as i32;
        assert_eq!((size.width.0, size.height.0), (4 * scale, 2 * scale));
        let error = missing.expect_err("no such file");
        assert!(error.contains("none.png"), "{error}");
    }
}
