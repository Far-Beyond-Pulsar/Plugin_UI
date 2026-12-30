//! Where the focus goes: the buttons and controls (sliders, check boxes and text
//! inputs) of a laid-out widget that can have it, and which one a direction
//! leads to.
//!
//! "Button" below is any of them. A button is focusable while it is shown, enabled (and so is everything it is
//! in) and its Focusable property is on. Each of the four directions follows
//! the button's own rule: empty picks the nearest button that way, `stop` stays,
//! `wrap` comes back in from the far side when there is none, and anything else
//! names the button to go to (a name no button has counts as empty). Next and
//! Previous follow tree order and go round.
//!
//! What a scroll box has scrolled out of sight is reached from inside that box
//! only: there the way it scrolls leads through its content before it leads
//! out. From elsewhere a button counts as far as the box shows it.
//!
//! How others do it: Slate's widget navigation has the same escape, stop, wrap
//! and explicit rules per direction; Unity's automatic navigation picks the
//! nearest selectable that way.

use std::time::{Duration, Instant};

use pulsar_events::keycodes;
use widget_asset::controls::is_operated;
use widget_asset::display::screen_rect;
use widget_asset::model::Rect;
use widget_asset::model::schema::Kind;
use widget_asset::resolve::ResolvedNode;

use crate::runtime::NodeKey;

/// A way the focus can be asked to move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
    Next,
    Previous,
}

/// A button or control that can have the focus.
#[derive(Clone, Debug)]
pub struct Focusable {
    pub key: NodeKey,
    pub kind: Kind,
    pub name: String,
    /// Its `action`, for `on_action`.
    pub action: String,
    /// Where it is drawn, in the widget's units.
    pub rect: Rect,
    /// The scroll boxes it is in, the outermost first.
    pub boxes: Vec<Around>,
    /// Its Focused First property.
    pub first: bool,
    /// Its rules for up, down, left and right.
    pub rules: [String; 4],
}

/// A scroll box around a button.
#[derive(Clone, Debug)]
pub struct Around {
    key: NodeKey,
    rect: Rect,
    horizontal: bool,
}

/// The focusable buttons and controls of `tree`, in tree order.
pub fn focusables(tree: &ResolvedNode) -> Vec<Focusable> {
    fn go(node: &ResolvedNode, boxes: &mut Vec<Around>, out: &mut Vec<Focusable>) {
        let view = node.view();
        if widget_asset::layout::is_collapsed(node)
            || view.choice("visibility") == "hidden"
            || !view.bool("enabled")
        {
            return;
        }
        if is_operated(node.kind) && view.bool("focusable") {
            out.push(Focusable {
                key: node.key.clone(),
                kind: node.kind,
                name: node.name.clone(),
                action: view.text("action"),
                rect: screen_rect(node),
                boxes: boxes.clone(),
                first: view.bool("default_focus"),
                rules: ["focus_up", "focus_down", "focus_left", "focus_right"]
                    .map(|key| view.text(key)),
            });
        }
        let scrolls = node.kind == Kind::ScrollBox;
        if scrolls {
            boxes.push(Around {
                key: node.key.clone(),
                rect: screen_rect(node),
                horizontal: view.choice("orientation") == "horizontal",
            });
        }
        for child in &node.children {
            go(child, boxes, out);
        }
        if scrolls {
            boxes.pop();
        }
    }
    let mut out = Vec::new();
    go(tree, &mut Vec::new(), &mut out);
    out
}

/// The button that gets the focus first: the one marked Focused First, else the
/// first in the tree.
pub fn first(list: &[Focusable]) -> Option<usize> {
    list.iter()
        .position(|f| f.first)
        .or_else(|| (!list.is_empty()).then_some(0))
}

/// The button `direction` leads to from `from`; `None` when the focus stays.
pub fn step(list: &[Focusable], from: usize, direction: Direction) -> Option<usize> {
    let current = list.get(from)?;
    let rule = match direction {
        Direction::Next => return other(from, (from + 1) % list.len()),
        Direction::Previous => return other(from, (from + list.len() - 1) % list.len()),
        Direction::Up => &current.rules[0],
        Direction::Down => &current.rules[1],
        Direction::Left => &current.rules[2],
        Direction::Right => &current.rules[3],
    };
    let wrap = match rule.trim() {
        "stop" => return None,
        "wrap" => true,
        "" => false,
        name => {
            if let Some(named) = list.iter().position(|f| f.name == name) {
                return other(from, named);
            }
            false
        }
    };
    nearest(list, from, direction).or_else(|| wrap.then(|| farthest(list, from, direction))?)
}

fn other(from: usize, to: usize) -> Option<usize> {
    (from != to).then_some(to)
}

/// How far `rect` is from `from` along `direction` (centre to centre, positive
/// ahead), and the gap between them across it.
fn measure(from: Rect, rect: Rect, direction: Direction) -> (f32, f32) {
    let centre = |r: Rect| (r.x + r.w * 0.5, r.y + r.h * 0.5);
    let gap = |a: f32, a_size: f32, b: f32, b_size: f32| {
        (b - (a + a_size)).max(a - (b + b_size)).max(0.0)
    };
    let (ax, ay) = centre(from);
    let (bx, by) = centre(rect);
    let across_x = gap(from.x, from.w, rect.x, rect.w);
    let across_y = gap(from.y, from.h, rect.y, rect.h);
    match direction {
        Direction::Up => (ay - by, across_x),
        Direction::Down => (by - ay, across_x),
        Direction::Left => (ax - bx, across_y),
        _ => (bx - ax, across_y),
    }
}

/// The part of `rect` inside `around`; without size at the nearest edge when it
/// is outside.
fn confined(rect: Rect, around: Rect) -> Rect {
    let x = rect.x.clamp(around.x, around.right());
    let y = rect.y.clamp(around.y, around.bottom());
    let right = rect.right().clamp(around.x, around.right());
    let bottom = rect.bottom().clamp(around.y, around.bottom());
    Rect::new(x, y, right - x, bottom - y)
}

/// `of`'s place as `other` sees it: as far as the scroll boxes that only `of`
/// is in show it.
fn seen_from(of: &Focusable, other: &Focusable) -> Rect {
    of.boxes
        .iter()
        .filter(|around| !other.boxes.iter().any(|b| b.key == around.key))
        .fold(of.rect, |rect, around| confined(rect, around.rect))
}

/// How far the button at `index` is from the one at `from` ([`measure`]);
/// `None` when it is scrolled out of sight.
fn distance(
    list: &[Focusable],
    from: usize,
    index: usize,
    direction: Direction,
) -> Option<(f32, f32)> {
    let (origin, target) = (&list[from], &list[index]);
    let rect = seen_from(target, origin);
    let hidden = |now: f32, whole: f32| now <= 0.0 && whole > 0.0;
    if index == from || hidden(rect.w, target.rect.w) || hidden(rect.h, target.rect.h) {
        return None;
    }
    Some(measure(seen_from(origin, target), rect, direction))
}

/// The closest button ahead; one in line counts before one off to the side,
/// and one in the same scroll box before any outside it along the way it
/// scrolls.
fn nearest(list: &[Focusable], from: usize, direction: Direction) -> Option<usize> {
    let sideways = matches!(direction, Direction::Left | Direction::Right);
    let closest = |within: Option<&Around>| {
        list.iter()
            .enumerate()
            .filter(|(_, f)| within.is_none_or(|a| f.boxes.iter().any(|b| b.key == a.key)))
            .filter_map(|(i, _)| {
                let (ahead, across) = distance(list, from, i, direction)?;
                (ahead > 0.5).then_some((i, ahead + across * 2.0))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    list[from]
        .boxes
        .iter()
        .rev()
        .filter(|around| around.horizontal == sideways)
        .find_map(|around| closest(Some(around)))
        .or_else(|| closest(None))
}

/// Where `wrap` comes back in: of the buttons behind, the most in line, then
/// the farthest.
fn farthest(list: &[Focusable], from: usize, direction: Direction) -> Option<usize> {
    (0..list.len())
        .filter_map(|i| {
            let (ahead, across) = distance(list, from, i, direction)?;
            (ahead < -0.5).then_some((i, across, ahead))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)))
        .map(|(i, _, _)| i)
}

// ── The devices ────────────────────────────────────────────────────────────

/// What a key or a controller asks of the widgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Move(Direction),
    AcceptDown,
    AcceptUp,
    Back,
}

/// How long a held direction waits before it repeats, and then between
/// repeats. Real time: a menu is moved through while the game is paused.
const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(100);
/// How far a stick is pushed to count as a direction, and how far back it
/// comes to let go.
const STICK_ON: f64 = 0.6;
const STICK_OFF: f64 = 0.4;

/// One control that is held: a key code, or a controller's control and the
/// side of it (a stick's axis has two).
#[derive(Clone, PartialEq, Debug)]
enum Held {
    Key(i64),
    Control(String, bool),
}

/// Which keys and controls are down, and what that asks as time passes.
#[derive(Default)]
pub struct Devices {
    down: Vec<Held>,
    /// The direction repeating, what holds it and when it is due.
    repeat: Option<(Held, Direction, Instant)>,
}

impl Devices {
    /// A physical key went down or up (`pulsar_events::keycodes`).
    pub fn key(&mut self, code: i64, down: bool, now: Instant) -> Option<Nav> {
        let name = keycodes::info_for_code(code)?.name;
        let shift = self.down.iter().any(|held| {
            matches!(held, Held::Key(code) if keycodes::info_for_code(*code)
                .is_some_and(|k| k.name.starts_with("Shift")))
        });
        let direction = match name {
            "ArrowUp" => Some(Direction::Up),
            "ArrowDown" => Some(Direction::Down),
            "ArrowLeft" => Some(Direction::Left),
            "ArrowRight" => Some(Direction::Right),
            "Tab" if shift => Some(Direction::Previous),
            "Tab" => Some(Direction::Next),
            _ => None,
        };
        let accept = matches!(name, "Enter" | "NumpadEnter" | "Space");
        self.press(
            Held::Key(code),
            down,
            direction,
            accept,
            name == "Escape",
            now,
        )
    }

    /// A controller's control changed (`Gamepad.FaceBottom`).
    pub fn control(&mut self, control: &str, value: f64, now: Instant) -> Option<Nav> {
        let name = control.strip_prefix("Gamepad.")?;
        if let "LeftStickX" | "LeftStickY" = name {
            let (positive, negative) = if name == "LeftStickX" {
                (Direction::Right, Direction::Left)
            } else {
                (Direction::Up, Direction::Down)
            };
            let mut asked = None;
            for (side, along, direction) in [(true, value, positive), (false, -value, negative)] {
                let held = Held::Control(control.to_string(), side);
                let was = self.down.contains(&held);
                let is = along >= if was { STICK_OFF } else { STICK_ON };
                if is != was {
                    let nav = self.press(held, is, Some(direction), false, false, now);
                    asked = asked.or(nav);
                }
            }
            return asked;
        }
        let direction = match name {
            "DpadUp" => Some(Direction::Up),
            "DpadDown" => Some(Direction::Down),
            "DpadLeft" => Some(Direction::Left),
            "DpadRight" => Some(Direction::Right),
            _ => None,
        };
        self.press(
            Held::Control(control.to_string(), true),
            value > 0.5,
            direction,
            name == "FaceBottom",
            name == "FaceRight",
            now,
        )
    }

    fn press(
        &mut self,
        held: Held,
        down: bool,
        direction: Option<Direction>,
        accept: bool,
        back: bool,
        now: Instant,
    ) -> Option<Nav> {
        if direction.is_none() && !accept && !back {
            // Only Shift is remembered, for Shift+Tab.
            let shift = matches!(&held, Held::Key(code) if keycodes::info_for_code(*code)
                .is_some_and(|k| k.name.starts_with("Shift")));
            if !shift {
                return None;
            }
        }
        let was = self.down.contains(&held);
        if down == was {
            // The system's own key repeat, or a release never pressed.
            return None;
        }
        if down {
            self.down.push(held.clone());
            if let Some(direction) = direction {
                self.repeat = Some((held, direction, now + REPEAT_DELAY));
                return Some(Nav::Move(direction));
            }
            if accept {
                return Some(Nav::AcceptDown);
            }
            return back.then_some(Nav::Back);
        }
        self.down.retain(|other| other != &held);
        if self.repeat.as_ref().is_some_and(|(h, ..)| *h == held) {
            self.repeat = None;
        }
        accept.then_some(Nav::AcceptUp)
    }

    /// Whether a direction is held.
    pub fn is_moving(&self) -> bool {
        self.repeat.is_some()
    }

    /// The held direction, when it is due again.
    pub fn repeat(&mut self, now: Instant) -> Option<Nav> {
        let (_, direction, due) = self.repeat.as_mut()?;
        if now < *due {
            return None;
        }
        *due = now + REPEAT_EVERY;
        Some(Nav::Move(*direction))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use widget_asset::model::NodeId;

    fn button(name: &str, x: f32, y: f32) -> Focusable {
        Focusable {
            key: Vec::new(),
            kind: Kind::Button,
            name: name.into(),
            action: String::new(),
            rect: Rect::new(x, y, 100.0, 30.0),
            boxes: Vec::new(),
            first: false,
            rules: Default::default(),
        }
    }

    fn name_after(list: &[Focusable], from: usize, direction: Direction) -> Option<&str> {
        step(list, from, direction).map(|i| list[i].name.as_str())
    }

    /// A column of three with one button beside the middle one.
    fn menu() -> Vec<Focusable> {
        vec![
            button("Play", 0.0, 0.0),
            button("Options", 0.0, 40.0),
            button("Quit", 0.0, 80.0),
            button("Help", 200.0, 40.0),
        ]
    }

    #[test]
    fn directions_pick_the_nearest_button_in_line() {
        let list = menu();
        assert_eq!(name_after(&list, 0, Direction::Down), Some("Options"));
        assert_eq!(name_after(&list, 2, Direction::Up), Some("Options"));
        assert_eq!(name_after(&list, 1, Direction::Right), Some("Help"));
        assert_eq!(name_after(&list, 3, Direction::Left), Some("Options"));
        assert_eq!(name_after(&list, 0, Direction::Up), None);
        assert_eq!(name_after(&list, 1, Direction::Left), None);
    }

    /// A box 100 high at 100 that shows 40 of each row, scrolled by `offset`,
    /// between a button above and one right below it.
    fn scrolled(offset: f32) -> Vec<Focusable> {
        let mut list = vec![button("Above", 0.0, 0.0), button("Under", 0.0, 40.0)];
        for row in 0..5 {
            let mut inside = button(
                &format!("Row{row}"),
                0.0,
                100.0 + row as f32 * 40.0 - offset,
            );
            inside.boxes.push(Around {
                key: vec![NodeId(1)],
                rect: Rect::new(0.0, 100.0, 100.0, 100.0),
                horizontal: false,
            });
            list.push(inside);
        }
        list.push(button("Below", 0.0, 201.0));
        list
    }

    #[test]
    fn what_is_scrolled_out_of_sight_is_reached_from_its_box_only() {
        // Row0 and Row1 are drawn nowhere, where Above and Under are.
        let list = scrolled(100.0);
        assert_eq!(name_after(&list, 0, Direction::Down), Some("Under"));
        assert_eq!(name_after(&list, 1, Direction::Down), Some("Row2"));
        assert_eq!(name_after(&list, 4, Direction::Up), Some("Row1"));
        assert_eq!(name_after(&list, 2, Direction::Up), Some("Under"));
        assert_eq!(name_after(&list, 7, Direction::Up), Some("Row4"));
        // Its content before what is right below the box.
        let list = scrolled(0.0);
        assert_eq!(name_after(&list, 4, Direction::Down), Some("Row3"));
        // Also when the last row is itself scrolled away.
        assert_eq!(name_after(&list, 6, Direction::Down), Some("Below"));
        assert_eq!(name_after(&list, 7, Direction::Up), Some("Row2"));
    }

    #[test]
    fn rules_stop_wrap_and_name_a_button() {
        let mut list = menu();
        list[0].rules[0] = "wrap".into();
        list[0].rules[1] = "stop".into();
        list[2].rules[1] = "Help".into();
        list[1].rules[1] = "Nobody".into();
        assert_eq!(name_after(&list, 0, Direction::Up), Some("Quit"));
        assert_eq!(name_after(&list, 0, Direction::Down), None);
        assert_eq!(name_after(&list, 2, Direction::Down), Some("Help"));
        assert_eq!(name_after(&list, 1, Direction::Down), Some("Quit"));
    }

    #[test]
    fn next_and_previous_go_round_in_tree_order() {
        let list = menu();
        assert_eq!(name_after(&list, 3, Direction::Next), Some("Play"));
        assert_eq!(name_after(&list, 0, Direction::Previous), Some("Help"));
        assert_eq!(step(&list[..1], 0, Direction::Next), None);
    }

    fn code(name: &str) -> i64 {
        keycodes::info_for_name(name).expect("a key").code
    }

    #[test]
    fn keys_ask_to_move_accept_and_go_back() {
        let mut devices = Devices::default();
        let now = Instant::now();
        let down = Nav::Move(Direction::Down);
        assert_eq!(devices.key(code("ArrowDown"), true, now), Some(down));
        // The system's repeat is not another press.
        assert_eq!(devices.key(code("ArrowDown"), true, now), None);
        assert_eq!(devices.repeat(now), None);
        assert_eq!(devices.repeat(now + REPEAT_DELAY), Some(down));
        assert_eq!(devices.key(code("ArrowDown"), false, now), None);
        assert_eq!(devices.repeat(now + REPEAT_DELAY * 3), None);
        assert_eq!(devices.key(code("Enter"), true, now), Some(Nav::AcceptDown));
        assert_eq!(devices.key(code("Enter"), false, now), Some(Nav::AcceptUp));
        assert_eq!(devices.key(code("Escape"), true, now), Some(Nav::Back));
        assert_eq!(devices.key(code("ShiftLeft"), true, now), None);
        assert_eq!(
            devices.key(code("Tab"), true, now),
            Some(Nav::Move(Direction::Previous))
        );
        assert_eq!(devices.key(code("KeyW"), true, now), None);
    }

    #[test]
    fn a_stick_moves_once_until_it_comes_back() {
        let mut devices = Devices::default();
        let now = Instant::now();
        let stick = "Gamepad.LeftStickY";
        assert_eq!(devices.control(stick, 0.5, now), None);
        assert_eq!(
            devices.control(stick, 0.9, now),
            Some(Nav::Move(Direction::Up))
        );
        assert_eq!(devices.control(stick, 0.5, now), None);
        assert_eq!(devices.control(stick, 0.1, now), None);
        assert_eq!(
            devices.control(stick, -1.0, now),
            Some(Nav::Move(Direction::Down))
        );
        assert_eq!(
            devices.control("Gamepad.FaceRight", 1.0, now),
            Some(Nav::Back)
        );
    }

    #[test]
    fn the_first_focus_is_the_marked_button() {
        let mut list = menu();
        assert_eq!(first(&list), Some(0));
        list[2].first = true;
        assert_eq!(first(&list), Some(2));
        assert_eq!(first(&[]), None);
    }
}
