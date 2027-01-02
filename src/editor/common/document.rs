//! The widget editor's document: [`ui_asset_editor::document`] with what is
//! the widget editor's own.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use gpui::App;
use ui_asset_editor::document::{Kind, Text};

use crate::model::Asset;

pub use ui_asset_editor::document::{Link, Status};

/// The widget editor's [`Kind`] of every widget asset type.
pub struct Editors;

pub type Document<A> = ui_asset_editor::document::Document<Editors, A>;

pub type SaveBus = ui_asset_editor::document::SaveBus<Editors>;

impl<A: Asset> Kind<A> for Editors {
    const LOG_NAME: &'static str = "ui editor";
    const START_OVER: &'static str = "UiEditor.Edit.StartOver";

    fn shared_fields() -> &'static [&'static str] {
        A::SHARED_FIELDS
    }

    fn new_default() -> A {
        A::new_default()
    }

    fn parse(text: &str) -> Result<(A, Vec<String>), String> {
        A::parse(text)
    }

    fn to_text(asset: &A) -> String {
        asset.to_text()
    }

    fn shared_value(asset: &A) -> Option<serde_json::Value> {
        asset.shared_value()
    }

    fn from_shared(current: &A, value: serde_json::Value) -> Result<A, String> {
        current.from_shared(value)
    }

    fn stamp(asset: &mut A) -> bool {
        asset.stamp()
    }

    fn format() -> Option<(&'static str, u32)> {
        Some((A::FORMAT_KEY, A::FORMAT_VERSION))
    }

    fn text(text: Text<'_>) -> String {
        match text {
            Text::NewDocument => rust_i18n::t!("UiEditor.Document.NewWidget").to_string(),
            Text::Edit(label) => rust_i18n::t!(label).to_string(),
            Text::Save => rust_i18n::t!("UiEditor.Toolbar.Save").to_string(),
            Text::SaveTip => rust_i18n::t!("UiEditor.Toolbar.SaveTip").to_string(),
            Text::RevertTip => rust_i18n::t!("UiEditor.Toolbar.RevertTip").to_string(),
            Text::Undo => rust_i18n::t!("UiEditor.Toolbar.Undo").to_string(),
            Text::UndoNamed(name) => {
                rust_i18n::t!("UiEditor.Toolbar.UndoNamed", name = name).to_string()
            }
            Text::Redo => rust_i18n::t!("UiEditor.Toolbar.Redo").to_string(),
            Text::RedoNamed(name) => {
                rust_i18n::t!("UiEditor.Toolbar.RedoNamed", name = name).to_string()
            }
            Text::StatusUnreadable => rust_i18n::t!("UiEditor.Status.Unreadable").to_string(),
            Text::StatusSaveFailed => rust_i18n::t!("UiEditor.Status.SaveFailed").to_string(),
            Text::StatusUnsaved => rust_i18n::t!("UiEditor.Status.Unsaved").to_string(),
            Text::StatusNotOnDisk => rust_i18n::t!("UiEditor.Status.NotOnDisk").to_string(),
            Text::StatusReloaded => rust_i18n::t!("UiEditor.Status.Reloaded").to_string(),
            Text::StatusSaved => rust_i18n::t!("UiEditor.Status.Saved").to_string(),
            Text::BannerUnreadable(error) => {
                rust_i18n::t!("UiEditor.Banner.Unreadable", error = error).to_string()
            }
            Text::StartOver => rust_i18n::t!("UiEditor.Banner.StartOver").to_string(),
            Text::BannerSaveFailed(error) => {
                rust_i18n::t!("UiEditor.Banner.SaveFailed", error = error).to_string()
            }
            Text::BannerRepaired(notes) => {
                rust_i18n::t!("UiEditor.Banner.Repaired", notes = notes).to_string()
            }
            Text::Dismiss => rust_i18n::t!("UiEditor.Banner.Dismiss").to_string(),
            Text::BannerChangedOnDisk => rust_i18n::t!("UiEditor.Banner.ChangedOnDisk").to_string(),
            Text::KeepMine => rust_i18n::t!("UiEditor.Banner.KeepMine").to_string(),
            Text::LoadTheirs => rust_i18n::t!("UiEditor.Banner.LoadTheirs").to_string(),
            Text::CancelSave => rust_i18n::t!("UiEditor.Banner.CancelSave").to_string(),
        }
    }

    fn saved(cx: &mut App) {
        SaveBus::announce(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Document, Editors};
    use crate::model::WidgetAsset;
    use ui_asset_editor::document::{record, replay};

    /// A document whose file has been read.
    fn open<A: crate::model::Asset>(
        cx: &mut gpui::TestAppContext,
        path: std::path::PathBuf,
    ) -> gpui::Entity<Document<A>> {
        use gpui::AppContext as _;
        let doc = cx.new(|cx| Document::open(Some(path), cx));
        cx.run_until_parked();
        doc
    }

    #[gpui::test]
    fn a_missing_file_is_new_a_broken_one_is_protected_and_an_idless_one_is_stamped(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = std::env::temp_dir().join(format!("ui_editor_doc_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let missing = open::<WidgetAsset>(cx, dir.join("nope.widget"));
        assert!(missing.read_with(cx, |d, _| d.unreadable().is_none()));
        assert!(missing.read_with(cx, |d, _| d.can_save()));

        let broken = dir.join("broken.widget");
        std::fs::write(&broken, "{ definitely not json").unwrap();
        let doc = open::<WidgetAsset>(cx, broken.clone());
        assert!(doc.read_with(cx, |d, _| d.unreadable().is_some()));
        assert!(
            !doc.read_with(cx, |d, _| d.can_save()),
            "must not overwrite a file it couldn't read"
        );
        assert_eq!(
            std::fs::read_to_string(&broken).unwrap(),
            "{ definitely not json"
        );

        // A file created from the template has no id; opening it writes one.
        let fresh = dir.join("fresh.widget");
        std::fs::write(&fresh, "").unwrap();
        let doc = open::<WidgetAsset>(cx, fresh.clone());
        let on_disk = WidgetAsset::peek_id(&std::fs::read_to_string(&fresh).unwrap());
        assert_eq!(
            on_disk.as_ref(),
            Some(&doc.read_with(cx, |d, _| d.asset().id.clone())),
            "the id is written when the file is opened"
        );
        assert!(
            !doc.read_with(cx, |d, _| d.is_dirty()),
            "stamping an id is not an unsaved change"
        );

        // Opening it again keeps the id.
        let again = open::<WidgetAsset>(cx, fresh);
        assert_eq!(
            again.read_with(cx, |d, _| d.asset().id.clone()),
            doc.read_with(cx, |d, _| d.asset().id.clone())
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn undo_keeps_what_others_changed() {
        let mut asset = WidgetAsset::new();
        let before = asset.clone();
        asset.design_size.x = 900.0;
        let change = record::<Editors, _>(&before, &asset);
        // Someone else then edits another field.
        asset.description = "theirs".into();
        replay::<Editors, _>(&mut asset, &change, true);
        assert_eq!(asset.design_size.x, before.design_size.x);
        assert_eq!(asset.description, "theirs");
        replay::<Editors, _>(&mut asset, &change, false);
        assert_eq!(
            (asset.design_size.x, asset.description.as_str()),
            (900.0, "theirs")
        );
    }
}
