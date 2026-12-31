//! The bar over the lanes: which animation, playing it, what to add to it, and
//! how it runs.

use gpui::*;
use pulsar_keyframes::{seconds_to_ticks, ticks_to_seconds};
use ui::button::{Button, ButtonVariants};
use ui::input::{NumberInput, TextInput};
use ui::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use ui::switch::Switch;
use ui::timeline::RATES;
use ui::{h_flex, ActiveTheme, Disableable, IconName, Selectable, Sizable};
use ui_common::chrome;

use crate::model::animation::Marker;
use crate::model::{Animation, AnimationClock, AnimationId, PlayMode, TrackTarget};

use super::super::fields::NumberSpec;
use super::super::motion::free_targets;
use super::TimelinePanel;

fn mode_label(mode: PlayMode) -> String {
    let key = match mode {
        PlayMode::Once => "UiEditor.Timeline.Once",
        PlayMode::Loop => "UiEditor.Timeline.Loop",
        PlayMode::PingPong => "UiEditor.Timeline.PingPong",
    };
    rust_i18n::t!(key).to_string()
}

fn clock_label(clock: AnimationClock) -> String {
    let key = match clock {
        AnimationClock::Game => "UiEditor.Timeline.GameTime",
        AnimationClock::Real => "UiEditor.Timeline.RealTime",
    };
    rust_i18n::t!(key).to_string()
}

/// A number with what it is before it.
pub(super) fn labelled(label: String, control: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .flex_none()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(control)
}

impl TimelinePanel {
    pub(super) fn toolbar(
        &mut self,
        animation: &Animation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let picker = self.picker(animation, window, cx);
        let transport = self.transport(cx);
        let adding = self.adding(animation, cx);
        let selected = self.selected_marker(animation).cloned();
        let marker = selected.map(|m| self.marker_name(animation.id, &m, window, cx));
        let parts = self.parts(animation, window, cx);
        let settings = self.settings(animation, window, cx);
        let export = Button::new("motion-export")
            .icon(IconName::MediaVideo)
            .label(self.export_label(cx))
            .ghost()
            .small()
            .tooltip(rust_i18n::t!("UiEditor.Export.OpenTip").to_string())
            .on_click(cx.listener(|this, _, window, cx| this.open_export(window, cx)));
        chrome::toolbar(cx)
            .flex_wrap()
            .child(picker)
            .child(chrome::divider(cx))
            .child(transport)
            .child(chrome::divider(cx))
            .child(adding)
            .children(marker)
            .children(parts)
            .child(chrome::divider(cx))
            .children(settings)
            .child(chrome::divider(cx))
            .child(export)
            .into_any_element()
    }

    fn selected_marker<'a>(&self, animation: &'a Animation) -> Option<&'a Marker> {
        let mut ids = self.selected.iter();
        let (id, None) = (ids.next()?, ids.next()) else {
            return None;
        };
        animation.markers.iter().find(|m| m.id == *id)
    }

    /// The open animation's name, and the menu of all of them.
    fn picker(
        &mut self,
        animation: &Animation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = animation.id;
        let name = self.fields.text(
            format!("an:{}", id.0),
            false,
            &rust_i18n::t!("UiEditor.Timeline.Name"),
            &animation.name,
            move |this, cx| this.ctx.widget(cx).animation(id).map(|a| a.name.clone()),
            move |this, text, cx| {
                this.ctx.doc.update(cx, |d, cx| {
                    d.edit(
                        "UiEditor.Edit.RenameAnimation",
                        Some("animation"),
                        cx,
                        |w| w.rename_animation(id, &text),
                    )
                })
            },
            window,
            cx,
        );
        let (me, ctx) = (cx.entity(), self.ctx.clone());
        h_flex()
            .flex_none()
            .gap_1()
            .child(div().w(px(150.0)).child(TextInput::new(&name).small()))
            .child(
                Button::new("animations")
                    .icon(IconName::ChevronDown)
                    .ghost()
                    .small()
                    .tooltip(rust_i18n::t!("UiEditor.Timeline.PickTip").to_string())
                    .popup_menu(move |mut menu, _, cx| {
                        for a in &ctx.widget(cx).animations {
                            let (me, pick) = (me.clone(), a.id);
                            menu = menu.item(
                                PopupMenuItem::new(a.name.clone())
                                    .checked(pick == id)
                                    .on_click(move |_, _, cx| {
                                        me.update(cx, |this, cx| this.choose(Some(pick), cx))
                                    }),
                            );
                        }
                        let (new, copy, remove) = (me.clone(), me.clone(), ctx.clone());
                        menu.separator()
                            .menu_handler_with_icon(
                                rust_i18n::t!("UiEditor.Timeline.New").to_string(),
                                IconName::Plus,
                                move |_, cx| new.update(cx, |this, cx| this.new_animation(cx)),
                            )
                            .menu_handler_with_icon(
                                rust_i18n::t!("UiEditor.Menu.Duplicate").to_string(),
                                IconName::Copy,
                                move |_, cx| copy.update(cx, |this, cx| this.duplicate(id, cx)),
                            )
                            .menu_handler_with_icon(
                                rust_i18n::t!("UiEditor.Menu.Delete").to_string(),
                                IconName::Trash,
                                move |_, cx| {
                                    remove.doc.update(cx, |d, cx| {
                                        d.edit("UiEditor.Edit.RemoveAnimation", None, cx, |w| {
                                            w.remove_animation(id)
                                        })
                                    })
                                },
                            )
                    }),
            )
            .into_any_element()
    }

    fn duplicate(&self, id: AnimationId, cx: &mut App) {
        let mut made = None;
        self.ctx.doc.update(cx, |d, cx| {
            d.edit("UiEditor.Edit.DuplicateAnimation", None, cx, |w| {
                made = w.duplicate_animation(id);
            })
        });
        self.choose(made, cx);
    }

    fn tool(
        id: &'static str,
        icon: IconName,
        tip: &str,
        cx: &mut Context<Self>,
        run: fn(&mut Self, &mut Context<Self>),
    ) -> Button {
        Button::new(id)
            .icon(icon)
            .ghost()
            .small()
            .tooltip(rust_i18n::t!(tip).to_string())
            .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
    }

    fn transport(&self, cx: &mut Context<Self>) -> AnyElement {
        let clock = self.ctx.motion.read(cx).clock;
        let play = if clock.playing {
            IconName::Pause
        } else {
            IconName::Play
        };
        let motion = self.ctx.motion.clone();
        h_flex()
            .flex_none()
            .gap_1()
            .child(Self::tool(
                "motion-start",
                IconName::SkipPrev,
                "UiEditor.Timeline.StartTip",
                cx,
                |this, cx| this.seek(0.0, cx),
            ))
            .child(Self::tool(
                "motion-back",
                IconName::ChevronLeft,
                "UiEditor.Timeline.BackTip",
                cx,
                |this, cx| this.step(-1, cx),
            ))
            .child(Self::tool(
                "motion-play",
                play,
                "UiEditor.Timeline.PlayTip",
                cx,
                |this, cx| this.play_or_pause(cx),
            ))
            .child(Self::tool(
                "motion-forward",
                IconName::ChevronRight,
                "UiEditor.Timeline.ForwardTip",
                cx,
                |this, cx| this.step(1, cx),
            ))
            .child(
                Self::tool(
                    "motion-repeat",
                    IconName::Repeat,
                    "UiEditor.Timeline.RepeatTip",
                    cx,
                    |this, cx| {
                        this.ctx.motion.update(cx, |m, cx| {
                            m.clock.looping = !m.clock.looping;
                            cx.notify();
                        })
                    },
                )
                .selected(clock.looping),
            )
            .child(
                Button::new("motion-rate")
                    .label(format!("{}\u{d7}", clock.rate))
                    .ghost()
                    .small()
                    .tooltip(rust_i18n::t!("UiEditor.Timeline.RateTip").to_string())
                    .popup_menu(move |mut menu, _, _| {
                        for rate in RATES {
                            let motion = motion.clone();
                            menu = menu.item(
                                PopupMenuItem::new(format!("{rate}\u{d7}"))
                                    .checked(rate == clock.rate)
                                    .on_click(move |_, _, cx| {
                                        motion.update(cx, |m, cx| {
                                            m.clock.rate = rate;
                                            cx.notify();
                                        })
                                    }),
                            );
                        }
                        menu
                    }),
            )
            .into_any_element()
    }

    fn adding(&self, animation: &Animation, cx: &mut Context<Self>) -> AnyElement {
        let auto = self.ctx.motion.read(cx).auto_key;
        let (me, eases) = (cx.entity(), cx.entity());
        let keys = animation.tracks.iter().flat_map(|t| &t.keys);
        let any = keys.into_iter().any(|k| self.selected.contains(&k.id));
        h_flex()
            .flex_none()
            .gap_1()
            .child(
                Self::tool(
                    "motion-auto",
                    IconName::Keyframes,
                    "UiEditor.Timeline.AutoKeyTip",
                    cx,
                    |this, cx| {
                        let t = this.ctx.motion.read(cx).clock.t;
                        this.ctx.motion.update(cx, |m, _| m.auto_key = !m.auto_key);
                        // Keys go where the widget is shown.
                        this.seek(t, cx);
                    },
                )
                .label(rust_i18n::t!("UiEditor.Timeline.AutoKey").to_string())
                .selected(auto),
            )
            .child(
                Button::new("motion-track")
                    .icon(IconName::Plus)
                    .label(rust_i18n::t!("UiEditor.Timeline.Track").to_string())
                    .ghost()
                    .small()
                    .tooltip(rust_i18n::t!("UiEditor.Timeline.TrackTip").to_string())
                    .popup_menu(move |menu, window, cx| {
                        let ctx = me.read(cx).ctx.clone();
                        track_menu(&ctx, menu, window, cx)
                    }),
            )
            .child(
                Self::tool(
                    "motion-marker",
                    IconName::TriangleFlag,
                    "UiEditor.Timeline.AddMarkerTip",
                    cx,
                    |this, cx| this.add_marker(None, cx),
                )
                .label(rust_i18n::t!("UiEditor.Timeline.Marker").to_string()),
            )
            .child(
                Button::new("motion-ease")
                    .icon(IconName::EaseCurveControlPoints)
                    .label(rust_i18n::t!("UiEditor.Timeline.Easing").to_string())
                    .ghost()
                    .small()
                    .disabled(!any)
                    .tooltip(rust_i18n::t!("UiEditor.Timeline.EasingTip").to_string())
                    .popup_menu(move |menu, _, cx| eases.read(cx).ease_items(menu, cx)),
            )
            .into_any_element()
    }

    fn marker_name(
        &mut self,
        animation: AnimationId,
        marker: &Marker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = marker.id;
        let name = self.fields.text(
            format!("mk:{}:{id}", animation.0),
            false,
            &rust_i18n::t!("UiEditor.Timeline.MarkerName"),
            &marker.name,
            move |this, cx| {
                let animation = this.ctx.widget(cx).animation(animation)?;
                let marker = animation.markers.iter().find(|m| m.id == id);
                marker.map(|m| m.name.clone())
            },
            move |this, text, cx| {
                let edit = "UiEditor.Edit.RenameMarker";
                this.ctx
                    .edit_animation(edit, Some("marker"), cx, |a| a.rename_marker(id, &text));
            },
            window,
            cx,
        );
        div()
            .flex_none()
            .w(px(130.0))
            .child(TextInput::new(&name).small())
            .into_any_element()
    }

    /// Length, frame rate, what happens at the end, and which time it runs on.
    /// Each wraps on its own where the panel is narrow.
    fn settings(
        &mut self,
        animation: &Animation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [AnyElement; 5] {
        let id = animation.id;
        let read = move |this: &Self, cx: &App, f: fn(&Animation) -> f32| {
            this.ctx.widget(cx).animation(id).map(f)
        };
        let seconds = |a: &Animation| ticks_to_seconds(a.duration) as f32;
        let length = self.fields.number(
            format!("al:{}", id.0),
            NumberSpec {
                step: 0.1,
                min: 0.01,
                max: 3600.0,
                decimals: 3,
            },
            Some(seconds(animation)),
            move |this, cx| read(this, cx, seconds),
            |this, value, cx| {
                let edit = "UiEditor.Edit.AnimationLength";
                this.ctx.edit_animation(edit, Some("length"), cx, |a| {
                    a.duration = seconds_to_ticks(value.into()).max(1)
                });
            },
            window,
            cx,
        );
        let fps = self.fields.number(
            format!("af:{}", id.0),
            NumberSpec {
                step: 1.0,
                min: 1.0,
                max: 240.0,
                decimals: 0,
            },
            Some(animation.fps as f32),
            move |this, cx| read(this, cx, |a| a.fps as f32),
            |this, value, cx| {
                let edit = "UiEditor.Edit.AnimationSetting";
                this.ctx
                    .edit_animation(edit, Some("fps"), cx, |a| a.fps = value.round() as u32);
            },
            window,
            cx,
        );
        let (modes, clocks, auto) = (self.ctx.clone(), self.ctx.clone(), self.ctx.clone());
        let (mode, clock) = (animation.mode, animation.clock);
        let text = |key: &str| rust_i18n::t!(key).to_string();
        [
            labelled(
                text("UiEditor.Timeline.Length"),
                div().w(px(96.0)).child(NumberInput::new(&length).small()),
                cx,
            )
            .into_any_element(),
            labelled(
                text("UiEditor.Timeline.Fps"),
                div().w(px(80.0)).child(NumberInput::new(&fps).small()),
                cx,
            )
            .into_any_element(),
            Button::new("motion-mode")
                .label(mode_label(mode))
                .outline()
                .small()
                .tooltip(text("UiEditor.Timeline.ModeTip"))
                .popup_menu(move |mut menu, _, _| {
                    for m in [PlayMode::Once, PlayMode::Loop, PlayMode::PingPong] {
                        let ctx = modes.clone();
                        let item = PopupMenuItem::new(mode_label(m)).checked(m == mode);
                        menu = menu.item(item.on_click(move |_, _, cx| {
                            let edit = "UiEditor.Edit.AnimationSetting";
                            ctx.edit_animation(edit, None, cx, |a| a.mode = m);
                        }));
                    }
                    menu
                })
                .into_any_element(),
            Button::new("motion-clock")
                .label(clock_label(clock))
                .outline()
                .small()
                .tooltip(text("UiEditor.Timeline.ClockTip"))
                .popup_menu(move |mut menu, _, _| {
                    for c in [AnimationClock::Game, AnimationClock::Real] {
                        let ctx = clocks.clone();
                        let item = PopupMenuItem::new(clock_label(c)).checked(c == clock);
                        menu = menu.item(item.on_click(move |_, _, cx| {
                            let edit = "UiEditor.Edit.AnimationSetting";
                            ctx.edit_animation(edit, None, cx, |a| a.clock = c);
                        }));
                    }
                    menu
                })
                .into_any_element(),
            Switch::new("motion-autoplay")
                .checked(animation.autoplay)
                .label(text("UiEditor.Timeline.Autoplay"))
                .tooltip(text("UiEditor.Timeline.AutoplayTip"))
                .on_click(move |on, _, cx| {
                    let on = *on;
                    let edit = "UiEditor.Edit.AnimationSetting";
                    auto.edit_animation(edit, None, cx, |a| a.autoplay = on);
                })
                .into_any_element(),
        ]
    }
}

/// What can get a track: the properties of the selected widget by category,
/// and the parameters.
fn track_menu(
    ctx: &super::Ctx,
    mut menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(animation) = ctx.animation(cx) else {
        return menu;
    };
    let widget = ctx.widget(cx);
    let mut groups = match ctx.primary(cx) {
        Some(node) => free_targets(widget, animation, node),
        None => Vec::new(),
    };
    let none = groups.is_empty();
    let params: Vec<_> = widget
        .parameters
        .iter()
        .map(|p| (TrackTarget::Param { param: p.id }, p.name.clone()))
        .filter(|(target, _)| animation.track_of(target).is_none())
        .collect();
    if !params.is_empty() {
        groups.push((
            rust_i18n::t!("UiEditor.Parameters.Title").to_string(),
            params,
        ));
    }
    if none {
        menu = menu.label(rust_i18n::t!("UiEditor.Timeline.SelectFirst").to_string());
    }
    for (name, targets) in groups {
        let ctx = ctx.clone();
        menu = menu.submenu(name, window, cx, move |mut menu, _, _| {
            for (target, label) in &targets {
                let (ctx, target) = (ctx.clone(), target.clone());
                menu = menu.menu_handler(label.clone(), move |_, cx| {
                    ctx.key_targets(&[target.clone()], cx)
                });
            }
            menu
        });
    }
    menu
}
