//! Which button the focus goes back to when a sub-menu closes: the ones it
//! was on when another widget or panel took over, or a script moved it on,
//! the newest last.

use pulsar_scenedb::Entity;

use crate::runtime::NodeKey;

type At = (Entity, NodeKey);

/// How many menus deep the way back is kept.
const DEEPEST: usize = 16;

struct Opener {
    at: At,
    /// A script moved the focus on within the same widget, so this is not a
    /// sign that the widget was left for another one.
    within: bool,
}

#[derive(Default)]
pub(crate) struct FocusMemory {
    /// The buttons sub-menus were opened from.
    openers: Vec<Opener>,
    /// The button the focus was last taken from, until it is known where it
    /// went.
    left: Option<At>,
}

impl FocusMemory {
    /// The focus was taken from `from`: it was hidden, disabled or covered.
    pub(super) fn lost(&mut self, from: At) {
        self.left = Some(from);
    }

    /// The focus went on to `to`, not back: what it was taken from is on the
    /// way back.
    pub(super) fn moved_to(&mut self, to: &At) {
        let Some(from) = self.left.take().filter(|from| from != to) else {
            return;
        };
        self.remember(from, false);
    }

    /// A script moved the focus from `from` to another button of the same
    /// widget, as it does when it opens a panel over the buttons.
    pub(super) fn moved_within(&mut self, from: At) {
        self.remember(from, true);
    }

    fn remember(&mut self, at: At, mut within: bool) {
        if let Some(index) = self.openers.iter().position(|other| other.at == at) {
            within &= self.openers.remove(index).within;
        }
        if self.openers.len() == DEEPEST {
            self.openers.remove(0);
        }
        self.openers.push(Opener { at, within });
    }

    /// Whether `widget` was left for another one that the way back goes
    /// through.
    pub(super) fn knows(&self, widget: Entity) -> bool {
        self.openers
            .iter()
            .filter(|opener| !opener.within)
            .map(|opener| &opener.at)
            .chain(&self.left)
            .any(|at| at.0 == widget)
    }

    /// The newest button on the way back that `usable` takes, forgetting it
    /// and all that came after it.
    pub(super) fn restore(&mut self, usable: impl Fn(&At) -> bool) -> Option<At> {
        if self.left.as_ref().is_some_and(&usable) {
            return self.left.take();
        }
        let found = self.openers.iter().rposition(|opener| usable(&opener.at))?;
        self.left = None;
        self.openers.truncate(found + 1);
        self.openers.pop().map(|opener| opener.at)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.openers.is_empty() && self.left.is_none()
    }

    pub(super) fn clear(&mut self) {
        self.openers.clear();
        self.left = None;
    }
}
