//! The Export dialog: an animation as a picture, pictures or a video.
//!
//! It can be closed while an export runs; the Timeline's button shows how far
//! it is and opens it again.

use std::path::PathBuf;
use std::time::Duration;

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::*;
use ui::button::{Button, ButtonVariants};
use ui::color_picker::ColorPicker;
use ui::input::NumberInput;
use ui::menu::{DropdownMenu, PopupMenuItem};
use ui::progress::Progress;
use ui::switch::Switch;
use ui::{h_flex, v_flex, ActiveTheme, ContextModal, Disableable, Sizable, Size};
use ui_common::in_task::InTask as _;

use crate::model::{Animation, AnimationId, Color};

use super::super::commands::Ctx;
use super::super::common::document::Status as SaveStatus;
use super::super::export::{self, Format, Settings, EXPORTS, MAX_SIDE};
use super::super::fields::{Fields, NumberSpec};
use super::TimelinePanel;

/// How often a running export is looked at, and a save waited for.
const LOOK: Duration = Duration::from_millis(150);

fn text(key: &str) -> String {
    rust_i18n::t!(key).to_string()
}

fn format_label(format: Format) -> String {
    text(match format {
        Format::Still => "UiEditor.Export.Still",
        Format::Frames => "UiEditor.Export.Frames",
        Format::Webm => "UiEditor.Export.Webm",
        Format::Mp4 => "UiEditor.Export.Mp4",
    })
}

pub(super) struct ExportDialog {
    ctx: Ctx,
    fields: Fields<Self>,
    animation: AnimationId,
    /// How long its showing was when the range was last looked at.
    length: f64,
    settings: Settings,
    /// Whether this computer can make videos, once known.
    encoder: Option<bool>,
    /// What the last export made, or why it could not start.
    made: Option<PathBuf>,
    error: Option<String>,
    /// The widget is being saved for an export that is about to start.
    saving: bool,
    watching: bool,
}

impl ExportDialog {
    fn new(ctx: Ctx, animation: &Animation, cx: &mut Context<Self>) -> Self {
        let size = ctx.widget(cx).design_size;
        let length = crate::movie::length(animation);
        let side = |v: f32| (v.round() as u32).clamp(1, MAX_SIDE);
        Self {
            ctx,
            fields: Fields::default(),
            animation: animation.id,
            length,
            settings: Settings {
                format: Format::Still,
                width: side(size.x),
                height: side(size.y),
                fps: animation.fps,
                from: 0.0,
                to: length,
                transparent: true,
                background: [0; 3],
            },
            encoder: None,
            made: None,
            error: None,
            saving: false,
            watching: false,
        }
    }

    /// Get ready to be shown for `animation`. What was chosen last stays, but
    /// a range is an animation's own.
    fn show(&mut self, animation: &Animation, cx: &mut Context<Self>) {
        let length = crate::movie::length(animation);
        if self.animation != animation.id {
            self.animation = animation.id;
            self.settings.fps = animation.fps;
            (self.settings.from, self.settings.to) = (0.0, length);
        }
        // A range to the end stays one when the animation has got longer.
        if self.settings.to >= self.length || self.settings.to > length {
            self.settings.to = length;
        }
        self.length = length;
        self.settings.from = self.settings.from.min(self.settings.to);
        if !EXPORTS.status().running {
            (self.made, self.error) = (None, None);
        }
        cx.in_task(
            TaskDescription::new("Look for FFmpeg", "ui editor", TaskDuration::Short),
            |_| pulsar_movie::video::find_encoder().is_ok(),
            |this: &mut Self, found, cx| {
                this.encoder = Some(found);
                cx.notify();
            },
        )
        .detach();
    }

    fn change(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        change(&mut self.settings);
        self.error = None;
        cx.notify();
    }

    /// Ask where to, save the widget when it has changes (the render reads the
    /// file), and start.
    fn export(&mut self, cx: &mut Context<Self>) {
        let Some(animation) = self.ctx.widget(cx).animation(self.animation) else {
            return;
        };
        let suggested = match self.settings.format.extension() {
            Some(extension) => format!("{}.{extension}", animation.name),
            None => animation.name.clone(),
        };
        let (id, mut settings) = (animation.id, self.settings.clone());
        if settings.format == Format::Still {
            settings.from = self.ctx.motion.read(cx).clock.t.into();
        }
        let root = self.ctx.lib.read(cx).root().to_path_buf();
        // Outside the project where possible: a picture written inside it is
        // offered for import.
        let folder = dirs::download_dir().unwrap_or_else(|| root.clone());
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let picked = match picked.await {
                Ok(Ok(Some(picked))) => picked,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => {
                    let _ = this.update(cx, |this, cx| this.fail(error.to_string(), cx));
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.saving = this.ctx.doc.read(cx).is_dirty();
                if this.saving {
                    this.ctx.doc.update(cx, |doc, cx| doc.save(cx));
                }
                cx.notify();
            });
            loop {
                let waits = this.update(cx, |this, cx| {
                    let doc = this.ctx.doc.read(cx);
                    if let (true, Some(SaveStatus::SaveFailed(why))) =
                        (doc.is_dirty(), doc.status())
                    {
                        let why = why.clone();
                        this.fail(why, cx);
                        return false;
                    }
                    if this.saving && doc.is_dirty() {
                        return true;
                    }
                    this.saving = false;
                    let widget = doc
                        .path()
                        .map(|path| path.strip_prefix(&root).unwrap_or(path))
                        .map(|path| path.to_string_lossy().replace('\\', "/"));
                    let started = widget.ok_or_else(String::new).and_then(|widget| {
                        let animation = format!("#{}", id.0);
                        export::start(root.clone(), &widget, &animation, &settings, &picked)
                    });
                    match started {
                        Ok(made) => {
                            (this.made, this.error) = (Some(made), None);
                            this.watch(cx);
                        }
                        Err(why) => this.fail(why, cx),
                    }
                    false
                });
                if !waits.unwrap_or(false) {
                    return;
                }
                cx.background_executor().timer(LOOK).await;
            }
        })
        .detach();
    }

    fn fail(&mut self, why: String, cx: &mut Context<Self>) {
        self.saving = false;
        self.error = Some(why);
        cx.notify();
    }

    /// Redraw with the export's progress until it has ended.
    fn watch(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if std::mem::replace(&mut self.watching, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut seen = EXPORTS.revision();
            loop {
                cx.background_executor().timer(LOOK).await;
                let running = EXPORTS.status().running;
                let revision = EXPORTS.revision();
                let there = this.update(cx, |this, cx| {
                    this.watching = running;
                    if std::mem::replace(&mut seen, revision) != revision || !running {
                        cx.notify();
                    }
                });
                if there.is_err() || !running {
                    return;
                }
            }
        })
        .detach();
    }

    fn number(
        &mut self,
        key: &str,
        spec: NumberSpec,
        get: fn(&Settings) -> f64,
        set: fn(&mut Settings, f64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let input = self.fields.number(
            key.to_string(),
            spec,
            Some(get(&self.settings) as f32),
            move |this, _| Some(get(&this.settings) as f32),
            move |this, value, cx| this.change(|s| set(s, f64::from(value)), cx),
            window,
            cx,
        );
        div().flex_1().child(NumberInput::new(&input).small())
    }

    fn row(label: &str, control: impl IntoElement, cx: &App) -> Div {
        h_flex()
            .w_full()
            .gap_2()
            .child(
                div()
                    .w_1_3()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(text(label)),
            )
            .child(control)
    }

    fn settings_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<Div> {
        let format = self.settings.format;
        let (me, no_video) = (cx.entity(), self.encoder == Some(false));
        let formats = Button::new("export-format")
            .label(format_label(format))
            .outline()
            .small()
            .popup_menu(move |mut menu, _, _| {
                for f in Format::ALL {
                    if no_video && f.is_video() {
                        menu = menu.label(format_label(f));
                        continue;
                    }
                    let me = me.clone();
                    menu = menu.item(
                        PopupMenuItem::new(format_label(f))
                            .checked(f == format)
                            .on_click(move |_, _, cx| {
                                me.update(cx, |this, cx| this.change(|s| s.format = f, cx))
                            }),
                    );
                }
                menu
            });
        let mut rows = vec![Self::row("UiEditor.Export.Format", formats, cx)];
        if no_video {
            rows.push(
                h_flex()
                    .text_color(cx.theme().muted_foreground)
                    .child(text("UiEditor.Export.NoEncoder")),
            );
        }

        let whole = |min: f32, max: f32| NumberSpec {
            step: 1.0,
            min,
            max,
            decimals: 0,
        };
        let side = whole(1.0, MAX_SIDE as f32);
        let width = self.number(
            "width",
            side,
            |s| s.width.into(),
            |s, v| s.width = v as u32,
            window,
            cx,
        );
        let height = self.number(
            "height",
            side,
            |s| s.height.into(),
            |s, v| s.height = v as u32,
            window,
            cx,
        );
        let size = h_flex().flex_1().gap_2().child(width).child(height);
        rows.push(Self::row("UiEditor.Export.Size", size, cx));

        if format == Format::Still {
            let t = self.ctx.motion.read(cx).clock.t;
            let at = rust_i18n::t!("UiEditor.Export.AtPlayhead", seconds = format!("{t:.2}"));
            rows.push(Self::row("UiEditor.Export.Moment", at.to_string(), cx));
        } else {
            let fps = self.number(
                "fps",
                whole(1.0, 240.0),
                |s| s.fps.into(),
                |s, v| s.fps = v as u32,
                window,
                cx,
            );
            rows.push(Self::row("UiEditor.Timeline.Fps", fps, cx));
            let animation = self.ctx.widget(cx).animation(self.animation);
            let length = animation.map_or(0.0, crate::movie::length);
            let time = NumberSpec {
                step: 0.1,
                min: 0.0,
                max: length as f32,
                decimals: 3,
            };
            let from = self.number("from", time, |s| s.from, |s, v| s.from = v, window, cx);
            let to = self.number("to", time, |s| s.to, |s, v| s.to = v, window, cx);
            let range = h_flex().flex_1().gap_2().child(from).child(to);
            rows.push(Self::row("UiEditor.Export.Range", range, cx));
        }

        let clear = self.settings.transparent && format != Format::Mp4;
        if format != Format::Mp4 {
            let me = cx.entity();
            let switch =
                Switch::new("export-transparent")
                    .checked(clear)
                    .on_click(move |on, _, cx| {
                        let on = *on;
                        me.update(cx, |this, cx| this.change(|s| s.transparent = on, cx));
                    });
            rows.push(Self::row("UiEditor.Export.Transparent", switch, cx));
        }
        if !clear {
            let colour = |s: &Settings| {
                let [r, g, b] = s.background.map(|v| f32::from(v) / 255.0);
                Color::rgba(r, g, b, 1.0)
            };
            let picker = self.fields.color(
                "background".into(),
                colour(&self.settings),
                move |this, _| Some(colour(&this.settings)),
                |this, c, cx| {
                    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                    this.change(|s| s.background = [c.r, c.g, c.b].map(byte), cx);
                },
                window,
                cx,
            );
            let picker = ColorPicker::new(&picker).size(Size::Small);
            rows.push(Self::row("UiEditor.Export.Background", picker, cx));
        }
        rows
    }

    /// Why this cannot be exported, before anything is asked.
    fn refusal(&self, cx: &App) -> Option<String> {
        let s = &self.settings;
        if !self.ctx.doc.read(cx).can_save() {
            return Some(text("UiEditor.Export.SaveFirst"));
        }
        if s.format != Format::Still && s.to <= s.from {
            return Some(text("UiEditor.Export.NoRange"));
        }
        if s.format.is_video() && (s.width % 2 != 0 || s.height % 2 != 0) {
            return Some(text("UiEditor.Export.EvenSides"));
        }
        None
    }
}

impl Render for ExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = EXPORTS.status();
        let body = v_flex().w_full().gap_3().text_sm();
        if status.running {
            return body
                .child(text("UiEditor.Export.Running"))
                .child(Progress::new().value(status.progress * 100.0))
                .child(
                    h_flex().justify_end().child(
                        Button::new("export-cancel")
                            .label(text("UiEditor.Export.Cancel"))
                            .on_click(|_, _, _| {
                                EXPORTS.cancel();
                            }),
                    ),
                );
        }
        let refusal = self.refusal(cx);
        let blocked = self.settings.format.is_video() && self.encoder != Some(true);
        let failed = self
            .error
            .clone()
            .or(status.error)
            .filter(|e| !e.is_empty());
        // Nothing was made by an export that failed or was stopped.
        let made = self
            .made
            .clone()
            .filter(|_| failed.is_none() && !status.cancelled);
        let theme = cx.theme().clone();
        let label = match self.ctx.doc.read(cx).is_dirty() {
            true => "UiEditor.Export.SaveAndExport",
            false => "UiEditor.Export.Export",
        };
        let rows = self.settings_rows(window, cx);
        body.children(rows)
            .children(
                refusal
                    .clone()
                    .map(|why| div().text_color(theme.warning).child(why)),
            )
            .children(failed.map(|why| {
                let what = text("UiEditor.Export.Failed");
                div()
                    .text_color(theme.danger)
                    .child(format!("{what} {why}"))
            }))
            .children(made.map(|made| {
                let name = made.file_name().unwrap_or_default().to_string_lossy();
                let done = rust_i18n::t!("UiEditor.Export.Done", name = name).to_string();
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(done))
                    .child(
                        Button::new("export-show")
                            .label(text("UiEditor.Export.ShowFile"))
                            .ghost()
                            .small()
                            .on_click(move |_, _, cx| cx.reveal_path(&made)),
                    )
            }))
            .child(
                h_flex().justify_end().child(
                    Button::new("export-start")
                        .primary()
                        .label(text(label))
                        .disabled(refusal.is_some() || blocked || self.saving)
                        .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
                ),
            )
    }
}

impl TimelinePanel {
    /// What the button says: how far a running export is, or what it opens.
    pub(super) fn export_label(&self, cx: &App) -> String {
        let status = EXPORTS.status();
        let ours = self.export.as_ref().is_some_and(|e| e.read(cx).watching);
        if ours && status.running {
            return format!("{:.0} %", status.progress * 100.0);
        }
        text("UiEditor.Export.Open")
    }

    pub(super) fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(animation) = self.ctx.animation(cx).cloned() else {
            return;
        };
        let dialog = match &self.export {
            Some(dialog) => dialog.clone(),
            None => {
                let ctx = self.ctx.clone();
                let dialog = cx.new(|cx| ExportDialog::new(ctx, &animation, cx));
                let seen = cx.observe(&dialog, |_, _, cx| cx.notify());
                self._subscriptions.push(seen);
                self.export = Some(dialog.clone());
                dialog
            }
        };
        dialog.update(cx, |dialog, cx| {
            dialog.show(&animation, cx);
            if EXPORTS.status().running {
                dialog.watch(cx);
            }
        });
        let title = rust_i18n::t!("UiEditor.Export.Title", name = animation.name).to_string();
        window.open_modal(cx, move |modal, _, _| {
            modal
                .width(px(420.0))
                .title(title.clone())
                .show_close(true)
                .overlay_closable(true)
                .child(dialog.clone())
        });
    }
}
