//! The Timeline panel: the keys and markers of an animation of the widget over
//! time, on the time surface the animation editors use ([`ui::timeline`]).
//!
//! Which animation is open and the time shown are the editor's
//! ([`super::motion`]), so the canvas and the other panels follow.

mod export;
mod input;
mod parts;
mod toolbar;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use gpui::*;
use pulsar_keyframes::{ticks_to_seconds, Interp, Key, Tick};
use ui::button::{Button, ButtonVariants};
use ui::timeline::{alpha, flag, mix, Canvas2d, CanvasSpec, HitKey, Lanes, Painter, Row, RULER};
use ui::{v_flex, ActiveTheme, IconName, Sizable};
use ui_common::chrome;

use crate::model::{Animation, AnimationId, NodeId, TrackTarget};

use super::commands::Ctx;
use super::fields::Fields;
use super::motion::{animated_nodes, span, target_label};
use ui_asset_editor::panel::dock_panel;

/// The width of the names beside the lanes.
const GUTTER: f32 = 190.0;

/// What a row of the timeline is for.
#[derive(Clone, Debug, PartialEq)]
enum Lane {
    Markers,
    /// A widget, or with `None` the parameters, with the tracks under it.
    Group(Option<NodeId>),
    Track(u32),
}

/// Keys and markers being dragged.
struct Drag {
    animation: AnimationId,
    before: Animation,
    ids: BTreeSet<u32>,
    /// Where the one under the pointer was, and how far from it the pointer is.
    from: Tick,
    grab: f32,
}

pub struct TimelinePanel {
    ctx: Ctx,
    lanes: Lanes,
    canvas: Entity<Canvas2d<Self>>,
    fields: Fields<Self>,
    /// The groups that are folded.
    shut: HashSet<Option<NodeId>>,
    /// The open animation and its rows, as drawn. A canvas draws without the
    /// app, so what it needs is put here first.
    scene: Option<(Animation, Vec<Row>)>,
    selected: BTreeSet<u32>,
    shown_at: f32,
    /// What each row drawn last is, by its id.
    rows: Vec<Lane>,
    /// The middle of every key drawn last, for the selection box.
    places: Vec<(u32, f32, f32)>,
    /// The keys behind each mark on the row of a group.
    moments: Vec<BTreeSet<u32>>,
    drag: Option<Drag>,
    copied: Vec<(TrackTarget, Key)>,
    was_playing: bool,
    focus_handle: FocusHandle,
    /// The Export dialog, with what was chosen in it last.
    export: Option<Entity<export::ExportDialog>>,
    _subscriptions: Vec<Subscription>,
}

impl TimelinePanel {
    /// Whether keys or markers are being dragged.
    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }
}

dock_panel!(
    TimelinePanel,
    "widget-timeline",
    rust_i18n::t!("UiEditor.Timeline.Title").to_string()
);

impl TimelinePanel {
    pub fn new(ctx: Ctx, cx: &mut Context<Self>) -> Self {
        let canvas = Canvas2d::new(
            &cx.entity(),
            CanvasSpec {
                id: "widget-timeline-lanes",
                base: Self::paint,
                over: |this: &mut Self, p| this.lanes.over(p, this.shown_at),
                event: Self::on_canvas,
                menu: Some(Self::menu),
                drop: None,
            },
            cx,
        );
        let subscriptions = vec![
            cx.observe(&ctx.doc, |_, _, cx| cx.notify()),
            cx.observe(&ctx.sel, |_, _, cx| cx.notify()),
            cx.observe(&ctx.motion, |this, motion, cx| {
                // While it plays only the playhead moves.
                let (playing, t) = (motion.read(cx).clock.playing, motion.read(cx).clock.t);
                this.shown_at = t;
                if playing && this.was_playing {
                    this.canvas.update(cx, |_, cx| cx.notify());
                } else {
                    cx.notify();
                }
                this.was_playing = playing;
            }),
        ];
        let mut lanes = Lanes::new(
            || rust_i18n::t!("UiEditor.Timeline.Frames").to_string(),
            GUTTER,
        );
        lanes.boxes = true;
        let fields = Fields::new(ctx.lib.read(cx).root().to_path_buf());
        Self {
            ctx,
            lanes,
            canvas,
            fields,
            shut: HashSet::new(),
            scene: None,
            selected: BTreeSet::new(),
            shown_at: 0.0,
            rows: Vec::new(),
            places: Vec::new(),
            moments: Vec::new(),
            drag: None,
            copied: Vec::new(),
            was_playing: false,
            focus_handle: cx.focus_handle(),
            export: None,
            _subscriptions: subscriptions,
        }
    }

    /// The window position of the first key drawn, and the pixels a second.
    #[cfg(test)]
    pub(crate) fn key_on_screen(&self, cx: &App) -> Option<(Point<Pixels>, f32)> {
        let (_, x, y) = self.places.first()?;
        let origin = self.canvas.read(cx).origin();
        Some((origin + point(px(*x), px(*y)), self.lanes.pps))
    }

    // ── Drawing ────────────────────────────────────────────────────────────

    /// The rows of `animation`: its markers, then each widget and the
    /// parameters with their tracks.
    fn lay_out(&mut self, animation: &Animation, cx: &App) -> Vec<Row> {
        let widget = self.ctx.widget(cx);
        let selection = self.ctx.sel.read(cx);
        let markers = rust_i18n::t!("UiEditor.Timeline.Markers").to_string();
        let mut lanes = vec![Lane::Markers];
        let mut rows = vec![Row::new(0, markers, 26.0)
            .add(rust_i18n::t!("UiEditor.Timeline.AddMarkerTip").to_string())];

        let nodes = animated_nodes(widget, animation).into_iter();
        let mut groups: Vec<_> = nodes.map(|(id, name)| (Some(id), name)).collect();
        if animation.tracks.iter().any(|t| t.target.node().is_none()) {
            let name = rust_i18n::t!("UiEditor.Parameters.Title").to_string();
            groups.push((None, name));
        }
        for (node, name) in groups {
            let open = !self.shut.contains(&node);
            rows.push(
                Row::new(lanes.len() as u32, name, 24.0)
                    .header()
                    .open(open)
                    .dim(node.is_some_and(|id| widget.node(id).is_none()))
                    .selected(node.is_some_and(|id| selection.contains(id))),
            );
            lanes.push(Lane::Group(node));
            if !open {
                continue;
            }
            for track in animation.tracks.iter().filter(|t| t.target.node() == node) {
                let mut name = target_label(widget, &track.target);
                if let Some(each) = track.each {
                    name = format!("{name} \u{b7} {}", parts::part_label(Some(each.part)));
                }
                rows.push(
                    Row::new(lanes.len() as u32, name, 24.0)
                        .indent(1)
                        .dim(!widget.track_fits(track))
                        .add(rust_i18n::t!("UiEditor.Timeline.AddKeyTip").to_string()),
                );
                lanes.push(Lane::Track(track.id));
            }
        }
        self.rows = lanes;
        rows
    }

    fn paint(&mut self, p: &mut Painter) {
        let Some((animation, rows)) = self.scene.take() else {
            return;
        };
        let (length, fps) = span(&animation);
        let mut lanes = self.lanes.clone();
        self.places.clear();
        self.moments.clear();
        lanes.paint(p, length, fps, &rows, |p, l, row, y, h| {
            match self.rows.get(row) {
                Some(Lane::Markers) => {
                    for m in &animation.markers {
                        let on = self.selected.contains(&m.id);
                        let x = l.x(ticks_to_seconds(m.t) as f32);
                        flag(p, HitKey::new("mark", m.id, 0), x, y, h, &m.name, on);
                    }
                }
                Some(Lane::Group(node)) => {
                    let node = *node;
                    self.paint_group(p, l, &animation, node, y + h * 0.5)
                }
                Some(Lane::Track(id)) => {
                    let id = *id;
                    if let Some(track) = animation.track(id) {
                        self.paint_track(p, l, &track.keys, y + h * 0.5)
                    }
                }
                None => {}
            }
        });
        self.lanes = lanes;
        self.scene = Some((animation, rows));
    }

    /// Every moment a track of the group has a key at.
    fn paint_group(
        &mut self,
        p: &mut Painter,
        l: &Lanes,
        animation: &Animation,
        node: Option<NodeId>,
        y: f32,
    ) {
        let mut moments: BTreeMap<Tick, BTreeSet<u32>> = BTreeMap::new();
        for track in animation.tracks.iter().filter(|t| t.target.node() == node) {
            for key in &track.keys {
                moments.entry(key.t).or_default().insert(key.id);
            }
        }
        for (t, ids) in moments {
            let x = l.x(ticks_to_seconds(t) as f32);
            if x < l.gutter - 8.0 || x > p.w + 8.0 {
                continue;
            }
            let hit = HitKey::new("moment", self.moments.len() as u32, 0);
            let on = ids.is_subset(&self.selected);
            let hot = self.hit_key(p, hit, x, y);
            p.tip(rust_i18n::t!("UiEditor.Timeline.MomentTip").to_string());
            let look = p.look;
            let fill = if on {
                look.orange
            } else {
                mix(look.raised, look.fg, if hot { 0.5 } else { 0.25 })
            };
            p.diamond((x, y), 4.5, fill, alpha(look.fg, 0.6), 1.0);
            self.moments.push(ids);
        }
    }

    fn paint_track(&mut self, p: &mut Painter, l: &Lanes, keys: &[Key], y: f32) {
        let look = p.look;
        for pair in keys.windows(2) {
            let x = |k: &Key| l.x(ticks_to_seconds(k.t) as f32);
            let (a, b) = (x(&pair[0]), x(&pair[1]));
            // Where the value changes there is a line; where it holds, none.
            let holds = pair[0].interp == Interp::Step || pair[0].value == pair[1].value;
            if !holds && b > l.gutter && a < p.w {
                p.line((a, y), (b, y), alpha(look.fg, 0.28), 2.0);
            }
        }
        for key in keys {
            let x = l.x(ticks_to_seconds(key.t) as f32);
            self.places.push((key.id, x, y));
            if x < l.gutter - 8.0 || x > p.w + 8.0 {
                continue;
            }
            let on = self.selected.contains(&key.id);
            let hot = self.hit_key(p, HitKey::new("key", key.id, 0), x, y);
            let fill = if on {
                look.orange
            } else {
                mix(look.dim, look.fg, if hot { 0.9 } else { 0.35 })
            };
            let line = if on { look.fg } else { look.bg };
            match key.interp {
                Interp::Linear => p.diamond((x, y), 5.5, fill, line, 1.0),
                Interp::Step => p.card(x - 4.0, y - 4.0, 8.0, 8.0, 1.0, fill, line, 1.0),
                _ => p.ring((x, y), 4.8, fill, line, 1.0),
            }
        }
    }

    fn hit_key(&self, p: &mut Painter, key: HitKey, x: f32, y: f32) -> bool {
        let cursor = CursorStyle::ResizeLeftRight;
        p.hit(key, x - 6.0, y - 9.0, 12.0, 18.0, cursor)
    }

    /// What to do next, over the lanes while there is no track.
    fn no_tracks(cx: &App) -> Div {
        div()
            .absolute()
            .left(px(GUTTER))
            .right_0()
            .bottom_0()
            .top(px(RULER * 2.0))
            .flex()
            .items_center()
            .justify_center()
            .px_4()
            .text_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .w_full()
                    .child(rust_i18n::t!("UiEditor.Timeline.NoTracks").to_string()),
            )
    }

    fn new_animation(&self, cx: &mut App) {
        let mut made = None;
        let name = rust_i18n::t!("UiEditor.Timeline.NewName").to_string();
        self.ctx.doc.update(cx, |d, cx| {
            d.edit("UiEditor.Edit.AddAnimation", None, cx, |w| {
                made = Some(w.add_animation(&name));
            })
        });
        self.choose(made, cx);
    }

    fn choose(&self, id: Option<AnimationId>, cx: &mut App) {
        let Some(id) = id else { return };
        self.ctx.motion.update(cx, |m, cx| {
            m.choose(id);
            cx.notify();
        });
    }
}

impl Render for TimelinePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fields.follow(self.ctx.doc.read(cx).link(), "");
        let animation = self.ctx.animation(cx).cloned();
        let body = match &animation {
            Some(animation) => {
                let rows = self.lay_out(animation, cx);
                self.scene = Some((animation.clone(), rows));
                self.selected = self.ctx.motion.read(cx).selected.clone();
                self.shown_at = self.ctx.motion.read(cx).clock.t;
                let toolbar = self.toolbar(animation, window, cx);
                let hint = animation.tracks.is_empty().then(|| Self::no_tracks(cx));
                v_flex()
                    .size_full()
                    .child(toolbar)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(self.canvas.clone())
                            .children(hint),
                    )
                    .into_any_element()
            }
            None => chrome::empty_state(
                IconName::Keyframes,
                rust_i18n::t!("UiEditor.Timeline.Empty").to_string(),
                rust_i18n::t!("UiEditor.Timeline.EmptyNext").to_string(),
                cx,
            )
            .child(
                Button::new("first-animation")
                    .icon(IconName::Plus)
                    .label(rust_i18n::t!("UiEditor.Timeline.New").to_string())
                    .primary()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.new_animation(cx))),
            )
            .into_any_element(),
        };
        div()
            .id("widget-timeline")
            .key_context("WidgetTimeline")
            .track_focus(&self.focus_handle)
            .size_full()
            .on_key_down(cx.listener(Self::on_key))
            .child(body)
    }
}
