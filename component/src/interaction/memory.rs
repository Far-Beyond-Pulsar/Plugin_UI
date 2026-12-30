//! Which button the focus goes back to when a sub-menu closes: the ones it
//! was on when another widget or panel took over, the newest last.

use pulsar_scenedb::Entity;

use crate::runtime::NodeKey;

type At = (Entity, NodeKey);

/// How many menus deep the way back is kept.
const DEEPEST: usize = 16;

#[derive(Default)]
pub(crate) struct FocusMemory {
    /// The buttons sub-menus were opened from.
    openers: Vec<At>,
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
        self.openers.retain(|other| other != &from);
        if self.openers.len() == DEEPEST {
            self.openers.remove(0);
        }
        self.openers.push(from);
    }

    /// Whether the way back goes through `widget`.
    pub(super) fn knows(&self, widget: Entity) -> bool {
        self.openers
            .iter()
            .chain(&self.left)
            .any(|at| at.0 == widget)
    }

    /// The newest button on the way back that `usable` takes, forgetting it
    /// and all that came after it.
    pub(super) fn restore(&mut self, usable: impl Fn(&At) -> bool) -> Option<At> {
        if self.left.as_ref().is_some_and(&usable) {
            return self.left.take();
        }
        let found = self.openers.iter().rposition(usable)?;
        self.left = None;
        self.openers.truncate(found + 1);
        self.openers.pop()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.openers.is_empty() && self.left.is_none()
    }

    pub(super) fn clear(&mut self) {
        self.openers.clear();
        self.left = None;
    }
}
