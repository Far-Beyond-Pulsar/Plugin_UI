//! The widget format as typed data: ids, the property schema, the node tree,
//! the asset file, editing operations and validation.
//!
//! Nothing here knows about GPUI, so all of it is unit-tested. A game runtime
//! can load widgets with this module and draw them with [`crate::layout`] and
//! [`crate::display`] without the editor.

pub mod animation;
pub mod geom;
pub mod id;
pub mod node;
pub mod ops;
pub mod schema;
pub mod validate;
pub mod widget;

pub use animation::{Animation, AnimationClock, AnimationId, PlayMode, TrackTarget};
pub use geom::{Affine, Color, Insets, Rect, Vec2};
pub use id::{AssetPath, NodeId, ParamId, WidgetId, MAX_ID};
pub use node::{Arg, Instance, Node, Props};
use pulsar_findings::Message;
pub use schema::{Kind, SlotKind, ValueClass};
pub use widget::{Parameter, ParameterId, Target, WidgetAsset};

use serde::{Deserialize, Serialize};

/// How serious a validation finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Severity {
    /// Worth knowing, nothing is wrong.
    Info,
    /// Legal, but probably not what was meant.
    Warning,
    /// The widget will not work as built.
    Error,
}

/// One validation finding.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue<F> {
    pub severity: Severity,
    /// The node it concerns, when there is one.
    pub node: Option<NodeId>,
    /// What it concerns, for grouping and display.
    pub subject: String,
    /// The subject, when it is a sentence an editor translates.
    pub subject_text: Option<Message>,
    /// In English; an editor translates [`Self::text`].
    pub message: String,
    pub text: Message,
    /// A one-click repair, when there is an obvious one.
    pub fix: Option<F>,
}

impl<F> Issue<F> {
    pub fn new(severity: Severity, subject: impl Into<String>, text: Message) -> Self {
        Self {
            severity,
            node: None,
            subject: subject.into(),
            subject_text: None,
            message: text.english(),
            text,
            fix: None,
        }
    }

    /// Name the subject with a sentence an editor translates.
    pub fn named(mut self, subject: Message) -> Self {
        self.subject = subject.english();
        self.subject_text = Some(subject);
        self
    }

    pub fn on(mut self, node: NodeId) -> Self {
        self.node = Some(node);
        self
    }

    pub fn with_fix(mut self, fix: F) -> Self {
        self.fix = Some(fix);
        self
    }
}

/// An asset the document layer can load, save and diff.
pub trait Asset: Clone + PartialEq + Send + 'static {
    /// What the file type is called in messages.
    const KIND: &'static str;

    /// The key of the file's format number, and the format this build writes.
    const FORMAT_KEY: &'static str;
    const FORMAT_VERSION: u32;

    /// The fields that replicate between people editing the file (`*` is one
    /// path segment, `**` the rest), as they appear in [`Self::shared_value`].
    const SHARED_FIELDS: &'static [&'static str];

    /// The asset as shared editing sees it: what is saved, less what is each
    /// person's own view of it.
    fn shared_value(&self) -> Option<serde_json::Value> {
        serde_json::from_str(&self.to_text()).ok()
    }

    /// `self` with others' changes: the asset `value` describes, keeping this
    /// person's view state.
    fn from_shared(&self, value: serde_json::Value) -> Result<Self, String> {
        Self::parse(&value.to_string()).map(|(asset, _)| asset)
    }

    /// A fresh asset, as the "new file" template creates one.
    fn new_default() -> Self;

    /// Parse the file's text, with notes about anything repaired on the way.
    /// `Err` only when the text isn't usable at all.
    fn parse(text: &str) -> Result<(Self, Vec<String>), String>;

    /// The file's text.
    fn to_text(&self) -> String;

    /// Called after loading. Returns `true` when loading made a change that
    /// belongs on disk straight away (an id assigned to a file that had
    /// none), so the document writes the file without an undoable edit.
    fn stamp(&mut self) -> bool {
        false
    }
}
