//! What the pointer and the keyboard do on the timeline. A drag is one undo
//! step, like everywhere in the editor.

use std::collections::BTreeSet;

use gpui::*;
use pulsar_keyframes::{seconds_to_ticks, ticks_to_seconds, Interp, Key, Tick};
use ui::menu::{PopupMenu, PopupMenuItem};
use ui::timeline::{Ev, HitKey, LaneEv, Pointer};
use ui::IconName;

use crate::model::animation::EASES;
use crate::model::{Animation, TrackTarget, WidgetAsset};

use super::super::motion::{span, Motion};
use super::{Drag, Lane, TimelinePanel};

/// What the shape of the segment after a key is called; `None` for the ones set
/// by hand, which this timeline does not offer.
pub(super) fn ease_label(interp: Interp) -> Option<String> {
    let key = match interp {
        Interp::Auto => "UiEditor.Ease.Smooth",
        Interp::Linear => "UiEditor.Ease.Linear",
        Interp::EaseIn => "UiEditor.Ease.In",
        Interp::EaseOut => "UiEditor.Ease.Out",
        Interp::Ease => "UiEditor.Ease.InOut",
        Interp::BackIn => "UiEditor.Ease.BackIn",
        Interp::BackOut => "UiEditor.Ease.BackOut",
        Interp::Step => "UiEditor.Ease.Hold",
        Interp::User | Interp::Break => return None,
    };
    Some(rust_i18n::t!(key).to_string())
}

/// Put the animation a drag changes back as it was, and nothing else.
fn restore(widget: &mut WidgetAsset, before: &Animation) {
    if let Some(now) = widget.animation_mut(before.id) {
        *now = before.clone();
    }
}

impl TimelinePanel {
    fn motion(&self, cx: &mut App, change: impl FnOnce(&mut Motion)) {
        self.ctx.motion.update(cx, |m, cx| {
            change(m);
            cx.notify();
        });
    }

    pub(super) fn select(&self, ids: BTreeSet<u32>, cx: &mut App) {
        self.motion(cx, |m| m.selected = ids);
    }

    fn selected_ids(&self, cx: &App) -> BTreeSet<u32> {
        self.ctx.motion.read(cx).selected.clone()
    }

    /// The keys and markers a hit stands for.
    fn hit_ids(&self, key: HitKey) -> Option<BTreeSet<u32>> {
        match key.kind {
            "key" | "mark" => Some([key.a].into()),
            "moment" => self.moments.get(key.a as usize).cloned(),
            _ => None,
        }
    }

    pub(super) fn on_canvas(
        &mut self,
        key: HitKey,
        ev: Ev,
        e: Pointer,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Held, keys land between frames too.
        self.lanes.snap = !e.mods.alt;
        if let Some(ids) = self.hit_ids(key) {
            return self.on_keys(ids, ev, e, cx);
        }
        let Some(event) = self.lanes.event(key, ev, e) else {
            return;
        };
        match event {
            LaneEv::Seek(t) => self.seek(t, cx),
            LaneEv::Pick(row) => match self.rows.get(row as usize).cloned() {
                Some(Lane::Group(Some(node))) => self.ctx.select(vec![node], cx),
                Some(Lane::Track(id)) => {
                    let track = self.ctx.animation(cx).and_then(|a| a.track(id));
                    let ids = track.map(|t| t.keys.iter().map(|k| k.id).collect());
                    let node = track.and_then(|t| t.target.node());
                    self.select(ids.unwrap_or_default(), cx);
                    if let Some(node) = node {
                        self.ctx.select(vec![node], cx);
                    }
                }
                _ => {}
            },
            LaneEv::Toggle(row) => {
                if let Some(Lane::Group(node)) = self.rows.get(row as usize) {
                    let node = *node;
                    if !self.shut.remove(&node) {
                        self.shut.insert(node);
                    }
                    cx.notify();
                }
            }
            LaneEv::Add(row) => match self.rows.get(row as usize) {
                Some(Lane::Markers) => self.add_marker(None, cx),
                Some(Lane::Track(id)) => {
                    let track = self.ctx.animation(cx).and_then(|a| a.track(*id));
                    if let Some(target) = track.map(|t| t.target.clone()) {
                        self.ctx.key_targets(&[target], cx);
                    }
                }
                _ => {}
            },
            LaneEv::Empty(_) if !e.mods.shift => self.select(BTreeSet::new(), cx),
            LaneEv::Double(row, t) => match self.rows.get(row as usize) {
                Some(Lane::Markers) => self.add_marker(Some(seconds_to_ticks(t.into())), cx),
                Some(Lane::Track(id)) => {
                    let id = *id;
                    self.key_track(id, seconds_to_ticks(t.into()), cx)
                }
                _ => {}
            },
            LaneEv::Box(done) => {
                let places = self.places.iter();
                let inside = places.filter(|(_, x, y)| self.lanes.in_box(*x, *y));
                let mut ids: BTreeSet<u32> = inside.map(|(id, ..)| *id).collect();
                if e.mods.shift {
                    ids.append(&mut self.selected_ids(cx));
                }
                if done {
                    self.lanes.marquee = None;
                }
                self.select(ids, cx);
            }
            LaneEv::Empty(_) | LaneEv::View => cx.notify(),
        }
    }

    fn on_keys(&mut self, ids: BTreeSet<u32>, ev: Ev, e: Pointer, cx: &mut Context<Self>) {
        let mut selected = self.selected_ids(cx);
        match ev {
            Ev::Down if e.mods.shift || e.mods.secondary() => {
                if ids.is_subset(&selected) {
                    selected.retain(|id| !ids.contains(id));
                } else {
                    selected.extend(ids);
                }
                self.select(selected, cx);
            }
            Ev::Down if !ids.is_subset(&selected) => self.select(ids, cx),
            // Let go of one of several without a drag: only that one.
            Ev::Click if !e.mods.shift && !e.mods.secondary() => self.select(ids, cx),
            Ev::Drag => {
                if self.drag.is_none() {
                    self.drag = self.begin(&ids, e, cx);
                }
                self.drag_to(e.at.0, cx);
            }
            Ev::Drop => self.finish(true, cx),
            _ => {}
        }
    }

    fn begin(&self, ids: &BTreeSet<u32>, e: Pointer, cx: &App) -> Option<Drag> {
        let selected = self.selected_ids(cx);
        let animation = self.ctx.animation(cx)?;
        let mut keys = animation.tracks.iter().flat_map(|t| &t.keys);
        let from = keys
            .find(|k| ids.contains(&k.id))
            .map(|k| k.t)
            .or_else(|| {
                let marker = animation.markers.iter().find(|m| ids.contains(&m.id));
                marker.map(|m| m.t)
            })?;
        Some(Drag {
            animation: animation.id,
            before: animation.clone(),
            ids: if ids.is_subset(&selected) {
                selected
            } else {
                ids.clone()
            },
            from,
            grab: e.start.0 - self.lanes.x(ticks_to_seconds(from) as f32),
        })
    }

    fn drag_to(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        // Keys land on the playhead and on markers as well as on frames.
        let still = drag.before.markers.iter();
        let still = still.filter(|m| !drag.ids.contains(&m.id));
        let mut near: Vec<f32> = still.map(|m| ticks_to_seconds(m.t) as f32).collect();
        near.push(self.shown_at);
        let t = self.lanes.snapped(self.lanes.t(x - drag.grab), &near);
        let delta = seconds_to_ticks(t.into()) - drag.from;
        self.ctx.doc.update(cx, |doc, cx| {
            doc.live(cx, |w| {
                restore(w, &drag.before);
                if let Some(animation) = w.animation_mut(drag.animation) {
                    animation.move_by(&drag.ids, delta);
                }
            })
        });
    }

    /// End a drag: keep what it moved, as one undo step, or put it back.
    fn finish(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        self.ctx.doc.update(cx, |doc, cx| {
            let mut before = doc.snapshot();
            restore(&mut before, &drag.before);
            if keep {
                doc.commit_gesture(before, "UiEditor.Edit.MoveKeys", cx);
            } else {
                doc.cancel_gesture(before, cx);
            }
        });
    }

    // ── Commands ───────────────────────────────────────────────────────────

    pub(super) fn seek(&self, t: f32, cx: &mut App) {
        let Some(length) = self.ctx.animation(cx).map(|a| span(a).0) else {
            return;
        };
        self.motion(cx, |m| m.seek(t, length));
    }

    pub(super) fn step(&self, frames: i32, cx: &mut App) {
        if let Some(animation) = self.ctx.animation(cx).cloned() {
            self.motion(cx, |m| m.step(frames, &animation));
        }
    }

    pub(super) fn play_or_pause(&self, cx: &mut App) {
        if let Some(animation) = self.ctx.animation(cx).cloned() {
            self.motion(cx, |m| m.toggle(&animation));
        }
    }

    /// Mark a moment, the one shown if none is given, and select it.
    pub(super) fn add_marker(&self, t: Option<Tick>, cx: &mut App) {
        let t = t.unwrap_or_else(|| self.ctx.motion.read(cx).tick());
        let name = rust_i18n::t!("UiEditor.Timeline.NewMarker").to_string();
        let edit = "UiEditor.Edit.AddMarker";
        let made = self
            .ctx
            .edit_animation(edit, None, cx, |a| a.add_marker(t, &name));
        self.select(made.into_iter().collect(), cx);
    }

    /// Key a track at `t` with what it is there, which changes nothing until
    /// the key is.
    fn key_track(&self, id: u32, t: Tick, cx: &mut App) {
        let edit = "UiEditor.Edit.AddKey";
        let made = self.ctx.edit_animation(edit, None, cx, |a| {
            let track = a.track(id)?;
            let value = pulsar_keyframes::evaluate(&track.keys, t)?;
            let target = track.target.clone();
            Some(a.set_key(&target, t, value))
        });
        self.select(made.flatten().into_iter().collect(), cx);
    }

    pub(super) fn remove_selected(&self, cx: &mut App) {
        let ids = self.selected_ids(cx);
        self.ctx
            .edit_animation("UiEditor.Edit.RemoveKeys", None, cx, |a| a.remove(&ids));
        self.select(BTreeSet::new(), cx);
    }

    fn copy(&mut self, cx: &App) {
        let ids = self.selected_ids(cx);
        let Some(animation) = self.ctx.animation(cx) else {
            return;
        };
        let copied: Vec<(TrackTarget, Key)> = animation
            .tracks
            .iter()
            .flat_map(|t| t.keys.iter().map(|k| (t.target.clone(), k.clone())))
            .filter(|(_, k)| ids.contains(&k.id))
            .collect();
        if !copied.is_empty() {
            self.copied = copied;
        }
    }

    /// Put the copied keys in, the first of them at the playhead.
    fn paste(&self, cx: &mut App) {
        let Some(first) = self.copied.iter().map(|(_, k)| k.t).min() else {
            return;
        };
        let at = self.ctx.motion.read(cx).tick();
        let made = self
            .ctx
            .edit_animation("UiEditor.Edit.PasteKeys", None, cx, |a| {
                let mut made = BTreeSet::new();
                for (target, key) in &self.copied {
                    let t = at + key.t - first;
                    if t > a.duration {
                        continue;
                    }
                    let id = a.set_key(target, t, key.value.clone());
                    let tracks = a.tracks.iter_mut();
                    let mut keys = tracks.flat_map(|t| &mut t.keys);
                    if let Some(new) = keys.find(|k| k.id == id) {
                        new.interp = key.interp;
                        new.tangents = key.tangents.clone();
                    }
                    made.insert(id);
                }
                made
            });
        self.select(made.unwrap_or_default(), cx);
    }

    /// Key every track of the selected widgets, or every track with none
    /// selected, at the playhead.
    fn key_selection(&self, cx: &mut App) {
        let selected = self.ctx.selected(cx);
        let Some(animation) = self.ctx.animation(cx) else {
            return;
        };
        let tracks = animation.tracks.iter().map(|t| t.target.clone());
        let of_selected = |t: &TrackTarget| t.node().is_some_and(|n| selected.contains(&n));
        let targets: Vec<TrackTarget> = tracks
            .filter(|t| selected.is_empty() || of_selected(t))
            .collect();
        self.ctx.key_targets(&targets, cx);
    }

    pub(super) fn on_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A name being typed in the toolbar is not a shortcut.
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let length = self.ctx.animation(cx).map_or(0.0, |a| span(a).0);
        let stroke = &event.keystroke;
        match (stroke.key.as_str(), stroke.modifiers.secondary()) {
            ("space", false) => self.play_or_pause(cx),
            ("," | "left", false) => self.step(-1, cx),
            ("." | "right", false) => self.step(1, cx),
            ("home", false) => self.seek(0.0, cx),
            ("end", false) => self.seek(length, cx),
            ("k", false) => self.key_selection(cx),
            ("m", false) => self.add_marker(None, cx),
            ("f", false) => {
                self.lanes.fit();
                cx.notify();
            }
            ("delete" | "backspace", false) => self.remove_selected(cx),
            ("c", true) => self.copy(cx),
            ("v", true) => self.paste(cx),
            ("a", true) => {
                let animation = self.ctx.animation(cx);
                let tracks = animation.iter().flat_map(|a| &a.tracks);
                let ids = tracks.flat_map(|t| &t.keys).map(|k| k.id).collect();
                self.select(ids, cx);
            }
            ("escape", false) if self.drag.is_some() => self.finish(false, cx),
            ("escape", false) => self.select(BTreeSet::new(), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ── Menus ──────────────────────────────────────────────────────────────

    /// The shapes for the segments after the selected keys.
    pub(super) fn ease_items(&self, mut menu: PopupMenu, cx: &App) -> PopupMenu {
        let ids = self.selected_ids(cx);
        let animation = self.ctx.animation(cx);
        let keys = animation.iter().flat_map(|a| &a.tracks);
        let keys = keys
            .flat_map(|t| &t.keys)
            .filter(|k| ids.contains(&k.id))
            .map(|k| k.interp);
        let now: Vec<Interp> = keys.collect();
        for interp in EASES {
            let Some(label) = ease_label(interp) else {
                continue;
            };
            let (ctx, ids) = (self.ctx.clone(), ids.clone());
            let all = !now.is_empty() && now.iter().all(|i| *i == interp);
            menu = menu.item(
                PopupMenuItem::new(label)
                    .checked(all)
                    .on_click(move |_, _, cx| {
                        ctx.edit_animation("UiEditor.Edit.SetEasing", None, cx, |a| {
                            a.set_interp(&ids, interp)
                        });
                    }),
            );
        }
        menu
    }

    /// The menu of what was pressed with the right button.
    pub(super) fn menu(
        &mut self,
        key: HitKey,
        e: Pointer,
        mut menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> PopupMenu {
        let me = cx.entity();
        let run = |f: fn(&mut Self, &mut Context<Self>)| {
            let me = me.clone();
            move |_: &mut Window, cx: &mut App| me.update(cx, f)
        };
        if let Some(ids) = self.hit_ids(key) {
            if !ids.is_subset(&self.selected_ids(cx)) {
                self.select(ids, cx);
            }
            if key.kind != "mark" {
                menu = self.ease_items(menu, cx).separator();
                menu = menu.menu_handler_with_icon(
                    rust_i18n::t!("UiEditor.Menu.Copy").to_string(),
                    IconName::Copy,
                    run(|this, cx| this.copy(cx)),
                );
            }
            return menu.menu_handler_with_icon(
                rust_i18n::t!("UiEditor.Menu.Delete").to_string(),
                IconName::Trash,
                run(|this, cx| this.remove_selected(cx)),
            );
        }
        let lane = self.rows.get(key.a as usize).cloned();
        let lane = lane.filter(|_| matches!(key.kind, "lane" | "row" | "twist" | "add"));
        let end = self.ctx.animation(cx).map_or(0, |a| a.duration);
        // On a name there is no moment under the pointer: the one shown.
        let t = if e.at.0 > self.lanes.gutter {
            seconds_to_ticks(self.lanes.snapped(self.lanes.t(e.at.0), &[]).into())
        } else {
            self.ctx.motion.read(cx).tick()
        }
        .clamp(0, end);
        menu = menu.menu_handler_with_icon_and_disabled(
            rust_i18n::t!("UiEditor.Menu.Paste").to_string(),
            IconName::PasteClipboard,
            self.copied.is_empty(),
            run(|this, cx| this.paste(cx)),
        );
        match lane {
            Some(Lane::Markers) => {
                let me = me.clone();
                menu.menu_handler_with_icon(
                    rust_i18n::t!("UiEditor.Timeline.AddMarker").to_string(),
                    IconName::Plus,
                    move |_, cx| me.update(cx, |this, cx| this.add_marker(Some(t), cx)),
                )
            }
            Some(Lane::Track(id)) => {
                let (adds, ctx) = (me.clone(), self.ctx.clone());
                menu.menu_handler_with_icon(
                    rust_i18n::t!("UiEditor.Timeline.AddKey").to_string(),
                    IconName::KeyframePlus,
                    move |_, cx| adds.update(cx, |this, cx| this.key_track(id, t, cx)),
                )
                .separator()
                .menu_handler_with_icon(
                    rust_i18n::t!("UiEditor.Timeline.RemoveTrack").to_string(),
                    IconName::Trash,
                    move |_, cx| {
                        ctx.edit_animation("UiEditor.Edit.RemoveTrack", None, cx, |a| {
                            a.tracks.retain(|t| t.id != id)
                        });
                    },
                )
            }
            Some(Lane::Group(node)) => {
                let ctx = self.ctx.clone();
                menu.separator().menu_handler_with_icon(
                    rust_i18n::t!("UiEditor.Timeline.RemoveTracks").to_string(),
                    IconName::Trash,
                    move |_, cx| {
                        ctx.edit_animation("UiEditor.Edit.RemoveTrack", None, cx, |a| {
                            a.tracks.retain(|t| t.target.node() != node)
                        });
                    },
                )
            }
            None => menu,
        }
    }
}
