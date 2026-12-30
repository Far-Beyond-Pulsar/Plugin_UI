//! The animation the editor has open: which one, the time shown, and where an
//! edit made at that time goes.
//!
//! While it is previewed, every panel shows the widget as it is at the
//! playhead, and an edit of something the animation changes sets a key there
//! ([`WidgetAsset::edit_at`]). Otherwise the editor shows and changes the
//! widget at rest.

use std::collections::BTreeSet;
use std::time::Instant;

use gpui::*;
use pulsar_keyframes::{seconds_to_ticks, ticks_to_seconds, Tick};
use serde_json::Value as Json;
use ui::button::{Button, ButtonVariants};
use ui::timeline::Clock;
use ui::{ActiveTheme, Icon, IconName, Sizable};

use crate::model::animation::{can_animate, Keying, Playhead};
use crate::model::{Animation, AnimationId, NodeId, PlayMode, SlotKind, TrackTarget, WidgetAsset};

use super::commands::Ctx;

pub type MotionState = Entity<Motion>;

pub struct Motion {
    /// The animation chosen; the first one while none is, or it is gone.
    chosen: Option<AnimationId>,
    /// Whether the editor shows the widget at the playhead, not at rest.
    preview: bool,
    /// Whether an edit keys what the animation did not change before.
    pub auto_key: bool,
    /// Its loop repeats an animation that plays once.
    pub clock: Clock,
    /// On the way back of an animation that goes back and forth.
    back: bool,
    /// The keys and markers selected, by their ids in the animation.
    pub selected: BTreeSet<u32>,
}

impl Default for Motion {
    fn default() -> Self {
        let mut clock = Clock::default();
        clock.looping = false;
        Self {
            chosen: None,
            preview: false,
            auto_key: false,
            clock,
            back: false,
            selected: BTreeSet::new(),
        }
    }
}

impl Motion {
    pub fn open<'a>(&self, widget: &'a WidgetAsset) -> Option<&'a Animation> {
        self.chosen
            .and_then(|id| widget.animation(id))
            .or_else(|| widget.animations.first())
    }

    pub fn tick(&self) -> Tick {
        seconds_to_ticks(self.clock.t.into())
    }

    pub fn preview(&self) -> bool {
        self.preview
    }

    pub fn choose(&mut self, id: AnimationId) {
        if self.chosen != Some(id) {
            self.chosen = Some(id);
            self.selected.clear();
            self.clock.playing = false;
            self.clock.t = 0.0;
        }
        self.preview = true;
    }

    /// Show the widget at rest again.
    pub fn rest(&mut self) {
        self.preview = false;
        self.clock.playing = false;
    }

    pub fn seek(&mut self, t: f32, length: f32) {
        self.clock.playing = false;
        self.clock.seek(t, length);
        self.preview = true;
    }

    pub fn step(&mut self, frames: i32, animation: &Animation) {
        let (length, fps) = span(animation);
        self.clock.step(frames, length, fps);
        self.preview = true;
    }

    pub fn toggle(&mut self, animation: &Animation) {
        let (length, fps) = span(animation);
        // Playing again what has played starts it over.
        if !self.clock.playing && animation.mode == PlayMode::Once && self.clock.t >= length {
            self.clock.t = 0.0;
        }
        self.back = false;
        self.clock.toggle(length, fps);
        self.preview = true;
    }

    /// Play on by `seconds`, as a game does.
    fn advance(&mut self, animation: &Animation, seconds: f32) {
        let mut head = Playhead {
            t: self.tick() as f64,
            back: self.back,
            fresh: false,
        };
        let ticks = seconds_to_ticks(f64::from(seconds * self.clock.rate)) as f64;
        if head.advance(animation, ticks, |_| {}) {
            if self.clock.looping {
                head = Playhead::start(animation, 1.0);
            } else {
                self.clock.playing = false;
            }
        }
        self.back = head.back;
        self.clock.t = ticks_to_seconds(head.tick()) as f32;
    }
}

/// The length of `animation` in seconds and its frames a second.
pub fn span(animation: &Animation) -> (f32, f32) {
    let length = ticks_to_seconds(animation.duration) as f32;
    (length, animation.fps as f32)
}

/// What a track of `target` is called.
pub fn target_label(widget: &WidgetAsset, target: &TrackTarget) -> String {
    let (key, def) = match target {
        TrackTarget::Param { param } => {
            return widget
                .parameter(*param)
                .map_or_else(|| format!("#{}", param.0), |p| p.name.clone())
        }
        TrackTarget::Prop { node, prop } => {
            (prop, widget.node(*node).and_then(|n| n.info().def(prop)))
        }
        TrackTarget::Slot { node, slot } => (slot, widget.slot_kind_of(*node).def(slot)),
    };
    def.map_or_else(|| key.clone(), |d| d.label.to_string())
}

impl Ctx {
    /// The animation in the timeline, if the widget has any.
    pub fn animation<'a>(&self, cx: &'a App) -> Option<&'a Animation> {
        self.motion.read(cx).open(self.widget(cx))
    }

    /// The animation and the time the editor shows, unless it shows the widget
    /// at rest.
    pub fn posed_at<'a>(&self, cx: &'a App) -> Option<(&'a Animation, Tick)> {
        let motion = self.motion.read(cx);
        let animation = motion.open(self.widget(cx)).filter(|_| motion.preview)?;
        Some((animation, motion.tick().clamp(0, animation.duration)))
    }

    /// Where an edit of a value goes now; `None` for the widget itself.
    pub fn keying(&self, cx: &App) -> Option<Keying> {
        self.posed_at(cx).map(|(animation, t)| Keying {
            animation: animation.id,
            t,
            every: self.motion.read(cx).auto_key,
        })
    }

    /// What `target` holds as the editor shows it.
    pub fn shown(&self, target: &TrackTarget, cx: &App) -> Option<Json> {
        let widget = self.widget(cx);
        self.posed_at(cx)
            .and_then(|(animation, t)| widget.track_value(animation.track_of(target)?, t))
            .or_else(|| widget.target_value(target))
    }

    /// Edit values (not the tree): of the widget, or at the time shown.
    pub(super) fn edit_values(
        &self,
        label: &'static str,
        merge_key: Option<&'static str>,
        cx: &mut App,
        change: impl FnOnce(&mut WidgetAsset),
    ) {
        let keying = self.keying(cx);
        self.doc.update(cx, |d, cx| {
            d.edit(label, merge_key, cx, |w| edit_shown(w, keying, change))
        });
    }

    /// Change the open animation as one undo step.
    pub fn edit_animation<R>(
        &self,
        label: &'static str,
        merge_key: Option<&'static str>,
        cx: &mut App,
        change: impl FnOnce(&mut Animation) -> R,
    ) -> Option<R> {
        let id = self.animation(cx)?.id;
        let mut out = None;
        self.doc.update(cx, |d, cx| {
            d.edit(label, merge_key, cx, |w| {
                out = w.animation_mut(id).map(change);
            })
        });
        out
    }

    /// Key every one of `targets` at the time shown with the value shown.
    pub fn key_targets(&self, targets: &[TrackTarget], cx: &mut App) {
        self.motion.update(cx, |m, _| m.preview = true);
        let Some((animation, t)) = self.posed_at(cx) else {
            return;
        };
        let id = animation.id;
        let widget = self.widget(cx);
        let keys: Vec<_> = targets
            .iter()
            .filter_map(|target| {
                let class = widget.target_class(target)?;
                let value = self.shown(target, cx)?;
                let key = crate::model::animation::to_key(class, &value)?;
                Some((target.clone(), key))
            })
            .collect();
        self.doc.update(cx, |d, cx| {
            d.edit("UiEditor.Edit.AddKey", None, cx, |w| {
                let Some(animation) = w.animation_mut(id) else {
                    return;
                };
                for (target, value) in keys {
                    animation.set_key(&target, t, value);
                }
            })
        });
        self.motion.update(cx, |_, cx| cx.notify());
    }

    /// The keys of `targets` at the time shown.
    fn keys_here(&self, targets: &[TrackTarget], cx: &App) -> BTreeSet<u32> {
        let Some((animation, t)) = self.posed_at(cx) else {
            return BTreeSet::new();
        };
        targets
            .iter()
            .filter_map(|target| animation.track_of(target))
            .filter_map(|track| track.keys.iter().find(|k| k.t == t))
            .map(|k| k.id)
            .collect()
    }

    /// The button beside a value that keys it at the playhead, or removes the
    /// key there. `None` when there is no animation or it cannot be animated.
    pub fn key_button(&self, targets: Vec<TrackTarget>, cx: &App) -> Option<AnyElement> {
        let animation = self.animation(cx)?;
        let last = targets.last()?;
        self.widget(cx).target_class(last)?;
        let theme = cx.theme();
        let here = self.keys_here(&targets, cx);
        let (icon, tip) = if here.is_empty() {
            let tip = rust_i18n::t!("UiEditor.Timeline.AddKeyTip");
            (IconName::KeyframePlus, tip)
        } else {
            let tip = rust_i18n::t!("UiEditor.Timeline.RemoveKeyTip");
            (IconName::KeyframeMinus, tip)
        };
        let color = match animation.track_of(last) {
            Some(_) => theme.info,
            None => theme.muted_foreground,
        };
        let ctx = self.clone();
        Some(
            Button::new(SharedString::from(format!("key-{last:?}")))
                .icon(Icon::new(icon).text_color(color))
                .ghost()
                .xsmall()
                .tooltip(tip.to_string())
                .on_click(move |_, _, cx| {
                    if here.is_empty() {
                        ctx.key_targets(&targets, cx);
                    } else {
                        ctx.edit_animation("UiEditor.Edit.RemoveKeys", None, cx, |a| {
                            a.remove(&here)
                        });
                    }
                })
                .into_any_element(),
        )
    }

    /// `key` of every selected widget that has it and can animate it.
    pub fn selected_props(&self, key: &str, cx: &App) -> Vec<TrackTarget> {
        let widget = self.widget(cx);
        self.selected(cx)
            .into_iter()
            .filter(|&id| widget.driver_of(id, key).is_none())
            .filter(|&id| {
                let def = widget.node(id).and_then(|n| n.info().def(key));
                def.is_some_and(can_animate)
            })
            .map(|node| TrackTarget::Prop {
                node,
                prop: key.to_string(),
            })
            .collect()
    }

    /// Layout property `key` of every selected widget whose parent gives it.
    pub fn selected_slots(&self, key: &str, cx: &App) -> Vec<TrackTarget> {
        let widget = self.widget(cx);
        self.selected(cx)
            .into_iter()
            .filter(|&id| widget.slot_kind_of(id).def(key).is_some())
            .map(|node| TrackTarget::Slot {
                node,
                slot: key.to_string(),
            })
            .collect()
    }

    /// Move the playhead on while playing. Called once a frame by what draws
    /// the widget.
    pub fn play_on(&self, cx: &mut App) {
        let doc = self.doc.clone();
        self.motion.update(cx, |motion, cx| {
            if !motion.clock.playing {
                return;
            }
            let seconds = motion.clock.delta(Instant::now());
            match motion.open(doc.read(cx).asset()) {
                Some(animation) => motion.advance(animation, seconds),
                None => motion.rest(),
            }
            cx.notify();
        });
    }
}

/// Run `change` on `widget`: on itself, or as it is at a time of an animation.
pub fn edit_shown(
    widget: &mut WidgetAsset,
    keying: Option<Keying>,
    change: impl FnOnce(&mut WidgetAsset),
) {
    match keying {
        Some(at) => widget.edit_at(at, change),
        None => change(widget),
    }
}

/// The nodes with tracks in `animation`, in the order of the tree, each with
/// what it is called; then what is no longer there.
pub fn animated_nodes(widget: &WidgetAsset, animation: &Animation) -> Vec<(NodeId, String)> {
    let mut nodes: Vec<NodeId> = animation
        .tracks
        .iter()
        .filter_map(|t| t.target.node())
        .collect();
    nodes.sort_unstable();
    nodes.dedup();
    let mut out = Vec::new();
    widget.root.walk(&mut |n| {
        if let Ok(at) = nodes.binary_search(&n.id) {
            nodes.remove(at);
            out.push((n.id, n.name.clone()));
        }
    });
    let gone = rust_i18n::t!("UiEditor.Timeline.Missing").to_string();
    out.extend(nodes.into_iter().map(|id| (id, gone.clone())));
    out
}

/// What can still get a track in `animation`: for `node` by category, its
/// layout last.
pub fn free_targets(
    widget: &WidgetAsset,
    animation: &Animation,
    node: NodeId,
) -> Vec<(String, Vec<(TrackTarget, String)>)> {
    let Some(n) = widget.node(node) else {
        return Vec::new();
    };
    let free = |t: &TrackTarget| animation.track_of(t).is_none();
    let mut out: Vec<(String, Vec<(TrackTarget, String)>)> = Vec::new();
    for def in n.info().props.iter().filter(|d| can_animate(d)) {
        let target = TrackTarget::Prop {
            node,
            prop: def.key.to_string(),
        };
        if !free(&target) || widget.driver_of(node, def.key).is_some() {
            continue;
        }
        let item = (target, def.label.to_string());
        match out.iter_mut().find(|(c, _)| c == def.category) {
            Some((_, list)) => list.push(item),
            None => out.push((def.category.to_string(), vec![item])),
        }
    }
    let kind = widget.slot_kind_of(node);
    let layout: Vec<_> = (kind != SlotKind::None)
        .then(|| kind.props())
        .into_iter()
        .flatten()
        .map(|def| {
            let slot = def.key.to_string();
            (TrackTarget::Slot { node, slot }, def.label.to_string())
        })
        .filter(|(target, _)| free(target))
        .collect();
    if !layout.is_empty() {
        let name = rust_i18n::t!("UiEditor.Details.Layout").to_string();
        out.push((name, layout));
    }
    out
}
