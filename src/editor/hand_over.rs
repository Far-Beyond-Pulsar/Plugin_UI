//! The widget editor's Undo and Redo as the host hands them to tools
//! (`editor_undo`, `editor_redo`): the same history its keys and toolbar step.

use gpui::{App, Entity, WeakEntity, Window};
use plugin_editor_api::{EditorUndo, EditorUndoState, UndoStep};

use super::common::document::Document;
use super::WidgetEditor;
use crate::model::WidgetAsset;

pub(crate) struct HandOver {
    pub editor: WeakEntity<WidgetEditor>,
}

impl HandOver {
    /// The editor and its document, once the file is read.
    fn open(
        &self,
        cx: &App,
    ) -> Result<(Entity<WidgetEditor>, Entity<Document<WidgetAsset>>), String> {
        let editor = self
            .editor
            .upgrade()
            .ok_or_else(|| "the editor was closed; nothing was changed".to_owned())?;
        let doc = editor.read(cx).ctx.doc.clone();
        if !doc.read(cx).can_save() {
            return Err(
                "the widget is still opening, or its file cannot be read; nothing was changed"
                    .to_owned(),
            );
        }
        Ok((editor, doc))
    }
}

impl EditorUndo for HandOver {
    fn state(&self, cx: &mut App) -> Result<EditorUndoState, String> {
        let (_, doc) = self.open(cx)?;
        let doc = doc.read(cx);
        Ok(EditorUndoState {
            revision: doc.revision(),
            undo: doc.undo_label(),
            redo: doc.redo_label(),
        })
    }

    fn step(&self, step: UndoStep, _: &mut Window, cx: &mut App) -> Result<(), String> {
        let (editor, doc) = self.open(cx)?;
        // A drag that ends would take the step into its own, or undo it.
        if editor.read(cx).dragging(cx) {
            return Err(
                "the person is dragging in the editor, so nothing was changed; try again"
                    .to_owned(),
            );
        }
        let back = step == UndoStep::Undo;
        let label = match back {
            true => doc.read(cx).undo_label(),
            false => doc.read(cx).redo_label(),
        };
        let Some(label) = label else {
            return Err("there is nothing to step; nothing was changed".to_owned());
        };
        let before = doc.read(cx).asset().clone();
        doc.update(cx, |doc, cx| match back {
            true => doc.undo(cx),
            false => doc.redo(cx),
        });
        // Neither says what it did: a step that no longer applies is dropped.
        if *doc.read(cx).asset() == before {
            return Err(format!(
                "\"{label}\" changed nothing: what it changed was changed again since. The \
                 widget is as it was, but the history has moved past that step. Call without \
                 `revision` to see what the next one is."
            ));
        }
        Ok(())
    }
}
