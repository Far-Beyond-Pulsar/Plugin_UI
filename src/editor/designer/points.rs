//! Drawing a path: the points of the selected path widget on the canvas.
//!
//! Each anchor is a square to drag. The one pressed last also shows its control
//! points. The command key pulls new control points out of an anchor, a double
//! click on the line adds an anchor, and an Alt click or Delete takes one out.
//! A drawing that is fitted to its box takes the box along, so it stays where it
//! is while one point moves.

use gpui::*;
use serde_json::json;

use crate::editor::canvas::geometry::{self, Snap};
use crate::editor::commands::set_canvas_rect;
use crate::editor::frame::Frame;
use crate::editor::motion::edit_shown;
use crate::model::animation::Keying;
use crate::model::{Affine, Kind, NodeId, Rect, SlotKind, Vec2, WidgetAsset};
use crate::path::{self, AnchorId, Part, Path};

use super::input::{distance, restore_slots, DRAG_THRESHOLD, SNAP_PIXELS};
use super::overlay::HANDLE_SIZE;
use super::{DesignerPanel, Gesture};

/// How near the pointer must be to a point or to the line, in canvas pixels.
const REACH: f32 = HANDLE_SIZE * 0.75;

/// The path of the one selected widget, as it can be edited.
#[derive(Clone, Debug)]
pub(crate) struct Drawn {
    id: NodeId,
    path: Path,
    /// From the path's units to drawn space.
    place: Affine,
    /// From the path's units to layout space and the rectangle of the parent,
    /// where the box is kept around the drawing.
    fitted: Option<(Affine, Rect)>,
    /// Its line is drawn in part, or without a width.
    hidden: bool,
}

/// What a drag does with a point.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pull {
    Move(Part),
    /// Both control points, out of the anchor.
    Bend,
}

pub(crate) struct PointGesture {
    before: WidgetAsset,
    keying: Option<Keying>,
    drawn: Drawn,
    anchor: AnchorId,
    pull: Pull,
    start_mouse: Vec2,
    /// From the pointer to the point, in canvas pixels.
    grab: Vec2,
    moved: bool,
}

/// The points to show: where each is in drawn space.
#[derive(Clone, Debug, Default)]
pub struct PointMarks {
    /// Every anchor, and whether it is the active one.
    pub anchors: Vec<(Vec2, bool)>,
    /// The control points of the active one, each with the anchor it belongs to.
    pub controls: Vec<(Vec2, Vec2)>,
    /// The whole line in straight pieces, where only a part of it is drawn.
    pub line: Vec<(Vec2, Vec2)>,
}

impl Drawn {
    /// Store `path`, and keep the box around it where the drawing fills it.
    fn write(&self, widget: &mut WidgetAsset, path: &Path) {
        if let Some(node) = widget.node_mut(self.id) {
            node.set_prop("path", json!(path.to_text()));
        }
        let (Some((fit, parent)), was, Some(now)) =
            (self.fitted, self.path.bounds(), path.bounds())
        else {
            return;
        };
        if was != Some(now) {
            set_canvas_rect(widget, self.id, parent, fit.apply_rect(now));
        }
    }

    /// The active anchor's points come first: they lie over the others.
    fn points(&self, active: Option<AnchorId>) -> Vec<(AnchorId, Part, Vec2)> {
        let mut out = Vec::new();
        if let Some((id, a)) = active.and_then(|id| Some((id, self.path.anchor(id)?))) {
            for (part, p) in [(Part::After, a.after), (Part::Before, a.before)] {
                if p != a.at {
                    out.push((id, part, self.place.apply(p)));
                }
            }
        }
        out.extend(
            self.path
                .anchors()
                .map(|(id, a)| (id, Part::At, self.place.apply(a.at))),
        );
        out
    }

    pub fn marks(&self, active: Option<AnchorId>) -> PointMarks {
        let mut marks = PointMarks::default();
        for (id, part, at) in self.points(active) {
            match part {
                Part::At => marks.anchors.push((at, active == Some(id))),
                _ => marks
                    .controls
                    .extend(self.path.anchor(id).map(|a| (at, self.place.apply(a.at)))),
            }
        }
        if self.hidden {
            let line = self.path.flatten(0.5);
            let pieces = line.pieces();
            let place = |at| self.place.apply(at);
            marks.line = pieces.map(|(a, b)| (place(a.at), place(b.at))).collect();
        }
        marks
    }
}

/// Put back what a drag of a point changes.
fn restore(widget: &mut WidgetAsset, g: &PointGesture) {
    let id = g.drawn.id;
    restore_slots(widget, &g.before, &[id], g.keying);
    if let (Some(old), Some(node)) = (g.before.node(id), widget.node_mut(id)) {
        match old.props.get("path") {
            Some(path) => node.set_prop("path", path.clone()),
            None => node.reset_prop("path"),
        }
    }
}

impl DesignerPanel {
    /// The path being edited: that of the only selected widget, unless it is
    /// locked or a parameter gives it.
    pub(crate) fn drawn_path(&self, frame: &Frame, cx: &App) -> Option<Drawn> {
        let sel = self.ctx.sel.read(cx);
        let id = sel.primary().filter(|_| sel.len() == 1)?;
        let widget = self.ctx.widget(cx);
        let node = widget.node(id)?;
        if node.kind != Kind::Path || node.editor.locked || widget.driver_of(id, "path").is_some() {
            return None;
        }
        let mut shown = None;
        frame.tree.walk(&mut |n| {
            if n.own && n.owner == id && n.key.last() == Some(&id) {
                shown = Some(n);
            }
        });
        let shown = shown?;
        let path = path::written(shown);
        if path.is_empty() {
            return None;
        }
        let how = node.view().choice("fit");
        let parent = widget
            .parent_of(id)
            .filter(|_| how != "none" && widget.slot_kind_of(id) == SlotKind::Canvas)
            .and_then(|p| frame.layout.get(&p).copied());
        let v = shown.view();
        let whole = v.f32("trim_start") <= 0.0 && v.f32("trim_end") >= 1.0;
        Some(Drawn {
            id,
            hidden: !whole || v.f32("stroke_width") <= 0.0,
            place: path::placement(shown, &path),
            fitted: parent.map(|p| (path::fit(&path, &how, shown.rect), p)),
            path,
        })
    }

    /// The active point of `id`, if it still has it.
    pub(super) fn active_point(&self, drawn: &Drawn) -> Option<AnchorId> {
        let (_, anchor) = self.point.filter(|(id, _)| *id == drawn.id)?;
        drawn.path.anchor(anchor).map(|_| anchor)
    }

    /// A press on the path being edited: whether it was on one of its points or
    /// did something to its line.
    pub(super) fn press_point(
        &mut self,
        event: &MouseDownEvent,
        mouse: Vec2,
        frame: &Frame,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drawn) = self.drawn_path(frame, cx) else {
            self.point = None;
            return false;
        };
        let view = self.ctx.view.read(cx);
        let canvas = |p: Vec2| {
            let scale = view.scale();
            Vec2::new(p.x * scale + view.pan.x, p.y * scale + view.pan.y)
        };
        let hit = drawn
            .points(self.active_point(&drawn))
            .into_iter()
            .map(|(id, part, at)| (id, part, canvas(at)))
            .find(|(_, _, at)| distance(*at, mouse) <= REACH);
        if let Some((anchor, part, at)) = hit {
            if event.modifiers.alt && part == Part::At {
                self.remove_point(&drawn, anchor, cx);
                return true;
            }
            self.point = Some((drawn.id, anchor));
            let pull = match part {
                Part::At if event.modifiers.secondary() => Pull::Bend,
                part => Pull::Move(part),
            };
            self.gesture = Some(Gesture::Point(PointGesture {
                before: self.ctx.doc.read(cx).snapshot(),
                keying: self.ctx.keying(cx),
                drawn,
                anchor,
                pull,
                start_mouse: mouse,
                grab: at - mouse,
                moved: false,
            }));
            return true;
        }
        if event.click_count >= 2 {
            let shown = drawn.path.mapped(|p| canvas(drawn.place.apply(p)));
            let near = shown.nearest(mouse).filter(|(_, _, far)| *far <= REACH);
            if let Some((from, t, _)) = near {
                let mut path = drawn.path.clone();
                let added = path.insert(from, t);
                self.write_points("UiEditor.Edit.AddPoint", &drawn, &path, cx);
                self.point = added.map(|anchor| (drawn.id, anchor));
                return true;
            }
        }
        self.point = None;
        false
    }

    fn write_points(&self, label: &'static str, drawn: &Drawn, path: &Path, cx: &mut App) {
        self.ctx
            .edit_values(label, None, cx, |w| drawn.write(w, path));
    }

    fn remove_point(&mut self, drawn: &Drawn, anchor: AnchorId, cx: &mut Context<Self>) {
        let mut path = drawn.path.clone();
        if path.remove(anchor) {
            self.point = None;
            self.write_points("UiEditor.Edit.RemovePoint", drawn, &path, cx);
        }
    }

    /// Delete and Escape while a point is active are about the point. Whether
    /// `key` was.
    pub(super) fn point_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(frame) = self.frame.clone().filter(|_| self.point.is_some()) else {
            return false;
        };
        let Some(drawn) = self.drawn_path(&frame, cx) else {
            return false;
        };
        let Some(anchor) = self.active_point(&drawn) else {
            return false;
        };
        match key {
            "delete" | "backspace" => self.remove_point(&drawn, anchor, cx),
            "escape" => self.point = None,
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn drag_point(
        &mut self,
        g: &mut PointGesture,
        mouse: Vec2,
        frame: &Frame,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if !g.moved && distance(mouse, g.start_mouse) < DRAG_THRESHOLD {
            return;
        }
        g.moved = true;
        let view = self.ctx.view.read(cx);
        let mut to = view.to_widget(mouse + g.grab);
        self.guides.clear();
        if g.pull == Pull::Move(Part::At) {
            let start = g.drawn.path.anchor(g.anchor).map(|a| a.at);
            let start = start.map_or(to, |p| g.drawn.place.apply(p));
            if modifiers.shift {
                // Hold to one axis.
                if (to.x - start.x).abs() >= (to.y - start.y).abs() {
                    to.y = start.y;
                } else {
                    to.x = start.x;
                }
            }
            if view.snap && !modifiers.alt {
                let dot = |p: Vec2| Rect::new(p.x, p.y, 0.0, 0.0);
                let others: Vec<Rect> = g
                    .drawn
                    .path
                    .anchors()
                    .filter(|(id, _)| *id != g.anchor)
                    .map(|(_, a)| dot(g.drawn.place.apply(a.at)))
                    .collect();
                let parent = self.ctx.widget(cx).parent_of(g.drawn.id);
                let bounds = parent.and_then(|p| frame.screen.get(&p)).copied();
                let snap = Snap {
                    grid: Some(view.grid_size),
                    tolerance: SNAP_PIXELS / view.scale(),
                };
                let bounds = bounds.unwrap_or_else(|| dot(to));
                let (fix, guides) = geometry::snap_move(dot(to), &others, bounds, snap);
                to = to + fix;
                self.guides = guides;
            }
        }
        let to = g.drawn.place.inverse().apply(to);
        let mut path = g.drawn.path.clone();
        match g.pull {
            Pull::Move(part) => path.drag(g.anchor, part, to, modifiers.alt),
            Pull::Bend => path.bend(g.anchor, to),
        }
        let gesture = &*g;
        self.ctx.doc.update(cx, |doc, cx| {
            doc.live(cx, |w| {
                restore(w, gesture);
                edit_shown(w, gesture.keying, |w| gesture.drawn.write(w, &path));
            })
        });
    }

    pub(super) fn drop_point(&mut self, g: &PointGesture, cx: &mut Context<Self>) {
        if g.moved {
            self.ctx.doc.update(cx, |d, cx| {
                let mut before = d.snapshot();
                restore(&mut before, g);
                d.commit_gesture(before, "UiEditor.Edit.MovePoint", cx)
            });
        }
    }

    pub(super) fn cancel_point(&mut self, g: &PointGesture, cx: &mut Context<Self>) {
        self.ctx.doc.update(cx, |d, cx| {
            let mut before = d.snapshot();
            restore(&mut before, g);
            d.cancel_gesture(before, cx)
        });
    }
}
