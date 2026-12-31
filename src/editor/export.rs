//! What an export of an animation, or a picture of a widget at rest, is asked
//! to be, and the render that makes it.
//!
//! The render is the engine's ([`ui_build::movie`], [`crate::movie`]). It works
//! in a hidden folder beside the file asked for; when it has finished, what was
//! asked for is moved out of it, and either way the folder goes. So an export
//! that is cancelled or fails leaves nothing, and never replaces a file with
//! half of one.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use gpui::App;
use pulsar_movie::MovieJob;
use serde::Deserialize;
use ui_build::movie::{Render, Renders};

use super::commands::Ctx;
use crate::model::{Animation, AnimationId, WidgetAsset};
use crate::movie::{DRIVER_ID, STAGE_LEVEL};

/// The widget editors' exports: one at a time.
pub static EXPORTS: Renders = Renders::new("widgets");

/// What the files in the render's own folder are called.
const NAME: &str = "export";
/// The longest side a picture has.
pub const MAX_SIDE: u32 = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// One picture, of the moment at the playhead.
    Still,
    /// A folder of pictures, one a frame.
    Frames,
    Webm,
    Mp4,
}

impl Format {
    pub const ALL: [Self; 4] = [Self::Still, Self::Frames, Self::Webm, Self::Mp4];

    pub fn is_video(self) -> bool {
        matches!(self, Self::Webm | Self::Mp4)
    }

    /// The ending of the file made; `None` for a folder.
    pub fn extension(self) -> Option<&'static str> {
        match self {
            Self::Still => Some("png"),
            Self::Frames => None,
            Self::Webm => Some("webm"),
            Self::Mp4 => Some("mp4"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub format: Format,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// The part shown, in seconds of a showing. A still has only the start.
    pub from: f64,
    pub to: f64,
    /// Clear where the widget draws nothing. An MP4 never is.
    pub transparent: bool,
    /// What is behind the widget otherwise: sRGB.
    pub background: [u8; 3],
}

impl Settings {
    /// A clear still of the start of `animation`, at the size and frame rate
    /// that were chosen for it.
    pub fn new(widget: &WidgetAsset, animation: &Animation) -> Self {
        Self {
            fps: animation.fps,
            to: crate::movie::length(animation),
            ..Self::at_rest(widget)
        }
    }

    /// A clear still of `widget` with no animation, at its design size.
    pub fn at_rest(widget: &WidgetAsset) -> Self {
        let side = |v: f32| (v.round() as u32).clamp(1, MAX_SIDE);
        Self {
            format: Format::Still,
            width: side(widget.design_size.x),
            height: side(widget.design_size.y),
            fps: Animation::DEFAULT_FPS,
            from: 0.0,
            to: 0.0,
            transparent: true,
            background: [0; 3],
        }
    }

    /// The first and the last frame.
    fn frames(&self) -> (u64, u64) {
        let fps = f64::from(self.fps);
        if self.format == Format::Still {
            let frame = (self.from * fps).round().max(0.0) as u64;
            return (frame, frame);
        }
        let first = (self.from * fps + 1e-6).floor().max(0.0) as u64;
        let end = (self.to * fps - 1e-6).ceil().max(0.0) as u64;
        (first, end.saturating_sub(1).max(first))
    }

    /// The job that draws `animation` (its `#<id>`) of `widget`, or `widget` at
    /// rest.
    pub fn job(&self, widget: &str, animation: Option<&str>) -> Result<MovieJob, String> {
        let (first, last) = self.frames();
        let [r, g, b] = self.background;
        let background = match self.transparent && self.format != Format::Mp4 {
            true => [0; 4],
            false => [r, g, b, 255],
        };
        let job: MovieJob = serde_json::from_value(serde_json::json!({
            "level": STAGE_LEVEL,
            "driver": DRIVER_ID,
            "driver_input": { "widget": widget, "animation": animation },
            "output": ".",
            "name": NAME,
            "width": self.width,
            "height": self.height,
            "frame_rate": { "numerator": self.fps },
            "first_frame": first,
            "last_frame": last,
            // The pose is set, not reached: one frame to load what it shows.
            "warmup_frames": 1,
            "background": background,
            "video": self.format == Format::Mp4,
            "webm": self.format == Format::Webm,
            "overwrite": true,
        }))
        .map_err(|e| e.to_string())?;
        job.check()?;
        Ok(job)
    }

    /// `picked` with the ending of the format.
    pub fn target(&self, picked: &Path) -> PathBuf {
        match self.format.extension() {
            Some(extension) if picked.extension().is_none_or(|e| e != extension) => {
                let mut name = picked.file_name().unwrap_or_default().to_owned();
                name.push(".");
                name.push(extension);
                picked.with_file_name(name)
            }
            _ => picked.to_path_buf(),
        }
    }
}

fn shown(path: &Path) -> std::path::Display<'_> {
    path.display()
}

/// Whether a file or a folder with something in it is at `target` already.
fn is_taken(target: &Path) -> bool {
    match virtual_fs::list_dir_whole(target) {
        Ok(entries) => !entries.is_empty(),
        Err(_) => virtual_fs::exists(target).unwrap_or(true),
    }
}

impl Ctx {
    /// Export `animation` of the open widget, or the widget at rest, as its file
    /// has it, to the place `picked`; the file or folder that will be made.
    /// `replace`: whoever picked it has agreed to replace that file.
    pub fn export(
        &self,
        animation: Option<AnimationId>,
        settings: &Settings,
        picked: &Path,
        replace: bool,
        cx: &App,
    ) -> Result<PathBuf, String> {
        let root = self.lib.read(cx).root().to_path_buf();
        let path = self.doc.read(cx).path().ok_or("the widget has no file")?;
        let widget = path.strip_prefix(&root).unwrap_or(path);
        let widget = widget.to_string_lossy().replace('\\', "/");
        let animation = animation.map(|id| format!("#{}", id.0));
        start(
            root,
            &widget,
            animation.as_deref(),
            settings,
            picked,
            replace,
        )
    }
}

fn start(
    project: PathBuf,
    widget: &str,
    animation: Option<&str>,
    settings: &Settings,
    picked: &Path,
    replace: bool,
) -> Result<PathBuf, String> {
    let target = settings.target(picked);
    let made = target.clone();
    // The file that was picked, not the one its ending makes of it, nor a
    // folder's pictures.
    let replace = replace && target == picked && settings.format != Format::Frames;
    let name = target
        .file_name()
        .ok_or("the export needs a file name")?
        .to_string_lossy()
        .into_owned();
    let work = target.with_file_name(format!(".{name}.export"));
    let job = settings.job(widget, animation)?;
    let (format, first, folder) = (settings.format, job.first_frame, work.clone());
    let wanted = target.clone();
    let render = Render {
        name,
        folder: work.clone(),
        job: Box::new(move || {
            if !replace && is_taken(&wanted) {
                return Err(format!("{} exists already", shown(&wanted)));
            }
            // What an editor that was closed during an export left.
            remove(&work)?;
            Ok(job)
        }),
        end: Some(Box::new(move |finished| {
            let moved = match finished {
                true => take_out(&folder, format, first, &target),
                false => Ok(()),
            };
            moved.and(remove(&folder))
        })),
    };
    EXPORTS.start(project, vec![render])?;
    Ok(made)
}

fn remove(folder: &Path) -> Result<(), String> {
    if !virtual_fs::exists(folder).unwrap_or(true) {
        return Ok(());
    }
    virtual_fs::delete_path(folder).map_err(|e| format!("cannot remove {}: {e}", shown(folder)))
}

/// Move what was asked for out of the render's folder.
fn take_out(work: &Path, format: Format, first: u64, target: &Path) -> Result<(), String> {
    let take = |from: PathBuf, to: &Path| {
        virtual_fs::rename(&from, to).map_err(|e| format!("cannot write {}: {e}", shown(to)))
    };
    let file = match format {
        Format::Still => format!("{NAME}.{first:06}.png"),
        Format::Webm => format!("{NAME}.webm"),
        Format::Mp4 => format!("{NAME}.mp4"),
        Format::Frames => {
            let fail = |e| format!("cannot write {}: {e}", shown(target));
            virtual_fs::create_dir_all(target).map_err(fail)?;
            let name = target.file_name().unwrap_or_default().to_string_lossy();
            for entry in virtual_fs::list_dir_whole(work).map_err(fail)? {
                let Some(number) = entry.name.strip_prefix(NAME) else {
                    continue;
                };
                if number.ends_with(".png") {
                    take(
                        work.join(&entry.name),
                        &target.join(format!("{name}{number}")),
                    )?;
                }
            }
            return Ok(());
        }
    };
    take(work.join(file), target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(format: Format) -> Settings {
        Settings {
            format,
            width: 1280,
            height: 720,
            fps: 60,
            from: 0.0,
            to: 0.5,
            transparent: true,
            background: [1, 2, 3],
        }
    }

    #[test]
    fn the_range_is_whole_frames() {
        let mut s = settings(Format::Frames);
        assert_eq!(s.frames(), (0, 29));
        s.from = 0.1;
        assert_eq!(s.frames(), (6, 29));
        s.to = 0.1;
        assert_eq!(s.frames(), (6, 6), "one frame at least");
        s.format = Format::Still;
        s.from = 0.5;
        assert_eq!(s.frames(), (30, 30), "the end can be a still");
    }

    #[test]
    fn only_what_keeps_alpha_is_clear() {
        let job = |format| settings(format).job("a.widget", Some("#1")).unwrap();
        assert_eq!(job(Format::Webm).background, Some([0; 4]));
        assert_eq!(job(Format::Still).background, Some([0; 4]));
        assert_eq!(job(Format::Mp4).background, Some([1, 2, 3, 255]));
        let mut odd = settings(Format::Mp4);
        odd.width = 1281;
        assert!(odd.job("a.widget", Some("#1")).is_err());
    }

    #[test]
    fn a_widget_at_rest_is_one_frame_of_its_design_size() {
        let settings = Settings::at_rest(&WidgetAsset::new());
        let job = settings.job("a.widget", None).unwrap();
        assert_eq!((job.width, job.height), (1920, 1080));
        assert_eq!((job.first_frame, job.last_frame), (0, Some(0)));
        let driver = crate::movie::WidgetDriver::create(&job.driver_input).unwrap();
        assert_eq!(job.frames(driver.length()).unwrap(), 0..1);
    }

    #[test]
    fn the_file_has_the_ending_of_its_format() {
        let target = |format, path: &str| settings(format).target(Path::new(path));
        assert_eq!(target(Format::Webm, "a/menu"), Path::new("a/menu.webm"));
        assert_eq!(
            target(Format::Webm, "a/menu.webm"),
            Path::new("a/menu.webm")
        );
        assert_eq!(target(Format::Still, "a/v1.2"), Path::new("a/v1.2.png"));
        assert_eq!(target(Format::Frames, "a/menu"), Path::new("a/menu"));
    }

    #[test]
    fn frames_are_moved_out_under_the_folder_s_name() {
        let dir = tempfile::tempdir().unwrap();
        let (work, target) = (dir.path().join(".menu.export"), dir.path().join("menu"));
        virtual_fs::create_dir_all(&work).unwrap();
        for file in ["export.000006.png", "export.000007.png", "export.job.json"] {
            virtual_fs::write_file(&work.join(file), b"x").unwrap();
        }
        assert!(!is_taken(&target));
        take_out(&work, Format::Frames, 6, &target).unwrap();
        assert!(is_taken(&target));
        let mut names: Vec<_> = virtual_fs::list_dir_whole(&target).unwrap();
        names.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = names.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["menu.000006.png", "menu.000007.png"]);
        remove(&work).unwrap();
        assert!(!work.exists());
    }
}
