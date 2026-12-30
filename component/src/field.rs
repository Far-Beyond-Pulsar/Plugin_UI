//! Typing into the text input that has the focus: the caret and the selection,
//! what each editing key does, and where both are drawn.
//!
//! The characters come from the engine's `TextTyped` event, so they are what
//! the player's keyboard layout makes of a key; the keys here only move, delete
//! and use the clipboard. A caret stands between characters as a reader sees
//! them (graphemes), so an accent or an emoji is never cut in half.

use std::ops::Range;
use std::time::{Duration, Instant};

use pulsar_scenedb::Entity;
use unicode_segmentation::UnicodeSegmentation;
use widget_asset::controls::{self, FieldEdit};
use widget_asset::model::{Rect, Vec2};
use widget_asset::resolve::ResolvedNode;
use widget_text::CaretStop;

use crate::runtime::NodeKey;

/// How long the caret shows, and then does not.
const BLINK: Duration = Duration::from_millis(530);
/// How long a held key waits before it repeats, and then between repeats.
pub(crate) const REPEAT_DELAY: Duration = Duration::from_millis(400);
pub(crate) const REPEAT_EVERY: Duration = Duration::from_millis(33);

/// The keys held that change what another key does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    /// The Windows or Command key.
    pub system: bool,
}

impl Modifiers {
    /// Take a key (`pulsar_events::keycodes` name) going down or up.
    pub fn key(&mut self, name: &str, down: bool) {
        match name {
            "ShiftLeft" | "ShiftRight" => self.shift = down,
            "ControlLeft" | "ControlRight" => self.control = down,
            "AltLeft" | "AltRight" => self.alt = down,
            "SuperLeft" | "SuperRight" => self.system = down,
            _ => {}
        }
    }

    /// The key of the platform's shortcuts is held. AltGr reads as Ctrl and
    /// Alt together, and types.
    pub fn shortcut(self) -> bool {
        if cfg!(target_os = "macos") {
            self.system
        } else {
            self.control && !self.alt
        }
    }

    /// The key that makes the arrows go by words is held.
    fn by_word(self) -> bool {
        if cfg!(target_os = "macos") {
            self.alt
        } else {
            self.shortcut()
        }
    }

    /// Characters now are part of a shortcut, not text.
    pub fn hides_text(self) -> bool {
        self.system || (self.control && !self.alt)
    }
}

/// Where cut and copied text goes.
pub trait Clipboard {
    fn get(&mut self) -> Option<String>;
    fn set(&mut self, text: &str);
}

/// What a field allows.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rules {
    pub multiline: bool,
    pub password: bool,
    /// The most characters it takes; 0 for any number.
    pub max_length: usize,
}

impl Rules {
    pub fn of(node: &ResolvedNode) -> Self {
        let v = node.view();
        Self {
            multiline: v.bool("multiline"),
            password: v.bool("password"),
            max_length: usize::try_from(v.i32("max_length")).unwrap_or(0),
        }
    }
}

/// What a key did to the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    /// Not a key of the field: it moves the focus or goes back.
    Nothing,
    /// The caret or the selection moved, or could not.
    Moved,
    /// The text may have changed.
    Edited,
    /// Enter: the player is done.
    Committed,
}

/// Text with a caret and a selection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Typing {
    pub text: String,
    /// The byte the caret stands before.
    pub caret: usize,
    /// The other end of the selection; the caret when nothing is selected.
    pub anchor: usize,
}

impl Typing {
    /// `text`, all of it selected.
    pub fn new(text: String) -> Self {
        Self {
            caret: text.len(),
            anchor: 0,
            text,
        }
    }

    pub fn selection(&self) -> Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    /// Another text came in from outside: keep the caret where it can stand.
    pub fn replace(&mut self, text: String) {
        self.text = text;
        self.caret = self.standing(self.caret);
        self.anchor = self.standing(self.anchor);
    }

    /// The nearest place at or before `at` where the caret can stand.
    fn standing(&self, at: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(start, _)| start)
            .chain([self.text.len()])
            .take_while(|start| *start <= at)
            .last()
            .unwrap_or(0)
    }

    pub fn go(&mut self, to: usize, select: bool) {
        self.caret = self.standing(to);
        if !select {
            self.anchor = self.caret;
        }
    }

    fn before(&self, by_word: bool) -> usize {
        let head = &self.text[..self.caret];
        if by_word {
            return head
                .unicode_word_indices()
                .next_back()
                .map_or(0, |(start, _)| start);
        }
        head.grapheme_indices(true)
            .next_back()
            .map_or(0, |(start, _)| start)
    }

    fn after(&self, by_word: bool) -> usize {
        let tail = &self.text[self.caret..];
        let length = if by_word {
            tail.unicode_word_indices()
                .next()
                .map(|(start, word)| start + word.len())
        } else {
            tail.graphemes(true).next().map(str::len)
        };
        self.caret + length.unwrap_or(tail.len())
    }

    /// Put `text` in place of the selection, as far as `rules` allow.
    pub fn insert(&mut self, text: &str, rules: Rules) {
        let selection = self.selection();
        let mut typed: String = text
            .replace("\r\n", "\n")
            .chars()
            .map(|c| match c {
                '\n' | '\r' if rules.multiline => '\n',
                '\n' | '\r' | '\t' => ' ',
                c => c,
            })
            .filter(|c| *c == '\n' || !c.is_control())
            .collect();
        if rules.max_length > 0 {
            let kept = self.text.chars().count() - self.text[selection.clone()].chars().count();
            let room = rules.max_length.saturating_sub(kept);
            typed = typed.chars().take(room).collect();
        }
        if typed.is_empty() {
            return;
        }
        let end = selection.start + typed.len();
        self.text.replace_range(selection, &typed);
        // Not `standing`: what was typed can join the character after it.
        self.caret = end;
        self.anchor = end;
    }

    fn remove(&mut self, range: Range<usize>) {
        self.caret = range.start;
        self.anchor = range.start;
        self.text.replace_range(range, "");
    }

    /// A key that is not up or down (those need the lines as drawn).
    pub fn key(
        &mut self,
        name: &str,
        held: Modifiers,
        rules: Rules,
        clipboard: &mut dyn Clipboard,
    ) -> Did {
        // The words of a password are not shown, so they are not stepped by.
        let word = held.by_word() && !rules.password;
        let whole = held.by_word() && rules.password;
        let selection = self.selection();
        let line = || {
            let start = self.text[..self.caret].rfind('\n').map_or(0, |at| at + 1);
            let end = self.text[self.caret..]
                .find('\n')
                .map_or(self.text.len(), |at| self.caret + at);
            start..end
        };
        let to = match name {
            "ArrowLeft" if !held.shift && !selection.is_empty() => Some(selection.start),
            "ArrowRight" if !held.shift && !selection.is_empty() => Some(selection.end),
            "ArrowLeft" | "ArrowRight" if whole => Some(if name == "ArrowLeft" {
                0
            } else {
                self.text.len()
            }),
            "ArrowLeft" => Some(self.before(word)),
            "ArrowRight" => Some(self.after(word)),
            "Home" if held.by_word() => Some(0),
            "End" if held.by_word() => Some(self.text.len()),
            "Home" => Some(line().start),
            "End" => Some(line().end),
            _ => None,
        };
        if let Some(to) = to {
            self.go(to, held.shift);
            return Did::Moved;
        }
        match name {
            "Backspace" | "Delete" => {
                let range = if !selection.is_empty() {
                    selection
                } else if name == "Backspace" {
                    (if whole { 0 } else { self.before(word) })..self.caret
                } else {
                    let end = if whole {
                        self.text.len()
                    } else {
                        self.after(word)
                    };
                    self.caret..end
                };
                self.remove(range);
                Did::Edited
            }
            "Enter" | "NumpadEnter" if rules.multiline => {
                self.insert("\n", rules);
                Did::Edited
            }
            "Enter" | "NumpadEnter" => Did::Committed,
            "KeyA" if held.shortcut() => {
                self.anchor = 0;
                self.caret = self.text.len();
                Did::Moved
            }
            "KeyC" | "KeyX" if held.shortcut() => {
                if rules.password || selection.is_empty() {
                    return Did::Moved;
                }
                clipboard.set(&self.text[selection.clone()]);
                if name == "KeyC" {
                    return Did::Moved;
                }
                self.remove(selection);
                Did::Edited
            }
            "KeyV" if held.shortcut() => {
                if let Some(text) = clipboard.get() {
                    self.insert(&text, rules);
                }
                Did::Edited
            }
            "Tab" | "Escape" | "ArrowUp" | "ArrowDown" => Did::Nothing,
            // Every other key is a character's, or does nothing here; none of
            // them presses a button.
            _ => Did::Moved,
        }
    }
}

/// Whether a held key goes on doing what it did.
pub(crate) fn repeats(name: &str) -> bool {
    matches!(
        name,
        "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Backspace" | "Delete"
    )
}

/// The text input being typed into.
#[derive(Clone, Debug)]
pub struct Field {
    pub widget: Entity,
    pub node: NodeKey,
    pub typing: Typing,
    /// What is drawn of it now.
    pub shown: FieldEdit,
    /// The caret when it does not blink off.
    caret: Rect,
    /// When the caret last moved: it shows from then on.
    since: Instant,
}

impl Field {
    pub fn new(widget: Entity, node: NodeKey, text: String) -> Self {
        Self {
            widget,
            node,
            typing: Typing::new(text),
            shown: FieldEdit::default(),
            caret: Rect::default(),
            since: Instant::now(),
        }
    }

    /// Where the caret can stand in what is drawn, by the byte of the text.
    fn stops(&self, node: &ResolvedNode) -> (Rect, f32, Vec<CaretStop>) {
        let text = &self.typing.text;
        let password = Rules::of(node).password;
        let drawn = if password {
            controls::masked(text)
        } else {
            text.clone()
        };
        let (inner, request) = controls::field_text(node, drawn);
        let mut stops = crate::text_system().caret_stops(&request);
        if password {
            let starts: Vec<usize> = text
                .char_indices()
                .map(|(at, _)| at)
                .chain([text.len()])
                .collect();
            for stop in &mut stops {
                let nth = stop.index / controls::MASK.len_utf8();
                stop.index = starts.get(nth).copied().unwrap_or(text.len());
            }
        }
        (inner, request.size * request.line_height, stops)
    }

    /// Where the caret stands: at a place the text wraps, on the later line.
    fn standing(&self, stops: &[CaretStop]) -> CaretStop {
        stops
            .iter()
            .rfind(|s| s.index == self.typing.caret)
            .or_else(|| stops.iter().rfind(|s| s.index <= self.typing.caret))
            .copied()
            .unwrap_or(CaretStop {
                index: 0,
                x: 0.0,
                line: 0,
            })
    }

    /// Work out what is drawn, after the text, the caret or the box changed.
    pub fn place(&mut self, node: &ResolvedNode) {
        let (inner, height, stops) = self.stops(node);
        let at = self.standing(&stops);
        let width = (height * 0.07).max(0.5);
        let caret = Rect::new(at.x, at.line as f32 * height, width, height);
        let lines = stops.last().map_or(0, |s| s.line) + 1;
        let widest = stops.iter().map(|s| s.x).fold(0.0, f32::max) + width;
        // As little as brings the caret in, and never past the end.
        let along = |scroll: f32, at: f32, size: f32, room: f32, all: f32| {
            scroll
                .max(at + size - room)
                .min(at)
                .min(all - room)
                .max(0.0)
        };
        let scroll = self.shown.scroll;
        let selection = self.typing.selection();
        self.shown.scroll = Vec2::new(
            along(scroll.x, caret.x, caret.w, inner.w, widest),
            along(scroll.y, caret.y, caret.h, inner.h, lines as f32 * height),
        );
        self.shown.selection = (0..lines)
            .filter_map(|line| {
                let on_line = stops
                    .iter()
                    .filter(|s| s.line == line)
                    .filter(|s| (selection.start..=selection.end).contains(&s.index));
                let (from, to) = on_line.fold((f32::MAX, f32::MIN), |(from, to), s| {
                    (from.min(s.x), to.max(s.x))
                });
                (to > from).then(|| Rect::new(from, line as f32 * height, to - from, height))
            })
            .collect();
        self.caret = caret;
        self.shown.caret = Some(caret);
        self.since = Instant::now();
    }

    /// Put the caret where the pointer is: `at`, as the field sees it.
    pub fn point(&mut self, node: &ResolvedNode, at: Vec2, select: bool) {
        let (inner, height, stops) = self.stops(node);
        let p = at - inner.origin() + self.shown.scroll;
        if let Some(index) = closest(&stops, p.x, (p.y / height).floor() as i64) {
            self.typing.go(index, select);
        }
    }

    /// Up or down a line; `false` when there is none that way.
    pub fn line(&mut self, node: &ResolvedNode, down: bool, select: bool) -> bool {
        let (_, _, stops) = self.stops(node);
        let at = self.standing(&stops);
        let to = i64::from(at.line) + if down { 1 } else { -1 };
        if to < 0 || to > stops.last().map_or(0, |s| i64::from(s.line)) {
            return false;
        }
        if let Some(index) = closest(&stops, at.x, to) {
            self.typing.go(index, select);
        }
        true
    }

    /// Show or hide the caret as time passes; `true` when that changed.
    pub fn blink(&mut self, now: Instant) -> bool {
        let passed = now.saturating_duration_since(self.since).as_millis();
        let on = (passed / BLINK.as_millis()).is_multiple_of(2);
        let changed = on != self.shown.caret.is_some();
        self.shown.caret = on.then_some(self.caret);
        changed
    }
}

/// The place on `line` (the nearest there is) closest to `x`.
fn closest(stops: &[CaretStop], x: f32, line: i64) -> Option<usize> {
    let last = stops.last().map_or(0, |s| i64::from(s.line));
    let line = line.clamp(0, last);
    stops
        .iter()
        .filter(|s| i64::from(s.line) == line)
        .min_by(|a, b| (a.x - x).abs().total_cmp(&(b.x - x).abs()))
        .map(|s| s.index)
}

/// The system's clipboard, opened when first used and kept open: on Linux what
/// was copied goes with the program's connection.
#[derive(Default)]
pub(crate) struct SystemClipboard {
    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    open: Option<arboard::Clipboard>,
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
impl SystemClipboard {
    fn board(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.open.is_none() {
            match arboard::Clipboard::new() {
                Ok(board) => self.open = Some(board),
                Err(error) => tracing::warn!(%error, "the clipboard could not be opened"),
            }
        }
        self.open.as_mut()
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
impl Clipboard for SystemClipboard {
    fn get(&mut self) -> Option<String> {
        // An error here is most often a picture on the clipboard.
        self.board()?.get_text().ok()
    }

    fn set(&mut self, text: &str) {
        if let Some(Err(error)) = self.board().map(|board| board.set_text(text)) {
            tracing::warn!(%error, "the text could not be copied");
        }
    }
}

#[cfg(any(target_os = "android", target_os = "ios", target_arch = "wasm32"))]
impl Clipboard for SystemClipboard {
    fn get(&mut self) -> Option<String> {
        None
    }

    fn set(&mut self, _: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Board(Option<String>);

    impl Clipboard for Board {
        fn get(&mut self) -> Option<String> {
            self.0.clone()
        }

        fn set(&mut self, text: &str) {
            self.0 = Some(text.into());
        }
    }

    const NONE: Modifiers = Modifiers {
        shift: false,
        control: false,
        alt: false,
        system: false,
    };

    fn shortcut() -> Modifiers {
        let mut held = NONE;
        if cfg!(target_os = "macos") {
            held.system = true;
        } else {
            held.control = true;
        }
        held
    }

    fn at_end(text: &str) -> Typing {
        let mut typing = Typing::new(text.into());
        typing.go(text.len(), false);
        typing
    }

    #[test]
    fn typing_replaces_what_the_focus_selected() {
        let mut t = Typing::new("Player".into());
        t.insert("Ada", Rules::default());
        assert_eq!((t.text.as_str(), t.caret), ("Ada", 3));
    }

    #[test]
    fn the_caret_never_splits_a_character() {
        // An "e" with a separate accent, and a family of three.
        let mut t = at_end("e\u{301}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}");
        let mut board = Board::default();
        t.key("ArrowLeft", NONE, Rules::default(), &mut board);
        assert_eq!(t.caret, 3);
        t.key("Backspace", NONE, Rules::default(), &mut board);
        assert_eq!(t.caret, 0);
        t.key("Delete", NONE, Rules::default(), &mut board);
        assert_eq!(t.text, "");
        assert_eq!(
            t.key("Delete", NONE, Rules::default(), &mut board),
            Did::Edited
        );
    }

    #[test]
    fn shift_selects_and_the_arrows_leave_at_its_ends() {
        let mut t = at_end("abcd");
        let mut board = Board::default();
        let shift = Modifiers {
            shift: true,
            ..NONE
        };
        t.key("ArrowLeft", shift, Rules::default(), &mut board);
        t.key("ArrowLeft", shift, Rules::default(), &mut board);
        assert_eq!(t.selection(), 2..4);
        t.key("ArrowLeft", NONE, Rules::default(), &mut board);
        assert_eq!((t.caret, t.anchor), (2, 2));
        t.key("Home", shift, Rules::default(), &mut board);
        t.key("Backspace", NONE, Rules::default(), &mut board);
        assert_eq!(t.text, "cd");
    }

    #[test]
    fn cut_copy_and_paste_go_through_the_clipboard() {
        let mut board = Board::default();
        let mut t = Typing::new("one".into());
        t.key("KeyX", shortcut(), Rules::default(), &mut board);
        assert_eq!((t.text.as_str(), board.0.as_deref()), ("", Some("one")));
        board.0 = Some("two\r\nlines".into());
        t.key("KeyV", shortcut(), Rules::default(), &mut board);
        assert_eq!(t.text, "two lines", "one line stays one line");

        // A password is not copied.
        let hidden = Rules {
            password: true,
            ..Default::default()
        };
        t.key("KeyA", shortcut(), hidden, &mut board);
        t.key("KeyX", shortcut(), hidden, &mut board);
        assert_eq!(t.text, "two lines");
        assert_eq!(board.0.as_deref(), Some("two\r\nlines"));
    }

    #[test]
    fn the_longest_text_counts_what_is_replaced() {
        let rules = Rules {
            max_length: 4,
            ..Default::default()
        };
        let mut t = at_end("abc");
        t.insert("de", rules);
        assert_eq!(t.text, "abcd");
        t.insert("x", rules);
        assert_eq!(t.text, "abcd");
        t.anchor = 0;
        t.insert("wxyz!", rules);
        assert_eq!(t.text, "wxyz");
    }

    #[test]
    fn enter_ends_a_line_only_where_there_can_be_more() {
        let mut board = Board::default();
        let mut t = at_end("a");
        assert_eq!(
            t.key("Enter", NONE, Rules::default(), &mut board),
            Did::Committed
        );
        let lines = Rules {
            multiline: true,
            ..Default::default()
        };
        assert_eq!(t.key("Enter", NONE, lines, &mut board), Did::Edited);
        assert_eq!(t.text, "a\n");
        assert_eq!(t.key("Tab", NONE, lines, &mut board), Did::Nothing);
        assert_eq!(t.key("Escape", NONE, lines, &mut board), Did::Nothing);
    }

    #[test]
    fn words_are_stepped_over_whole() {
        let mut board = Board::default();
        let mut held = shortcut();
        if cfg!(target_os = "macos") {
            held = Modifiers { alt: true, ..NONE };
        }
        let mut t = at_end("save the game");
        t.key("ArrowLeft", held, Rules::default(), &mut board);
        assert_eq!(t.caret, 9);
        t.key("Backspace", held, Rules::default(), &mut board);
        assert_eq!(t.text, "save game");
        t.key("ArrowRight", held, Rules::default(), &mut board);
        assert_eq!(t.caret, 9);
    }

    #[test]
    fn altgr_types_and_control_does_not() {
        let mut held = NONE;
        held.key("ControlLeft", true);
        assert!(held.hides_text());
        held.key("AltRight", true);
        assert!(!held.hides_text());
    }
}
