//! The document behind an editor: one asset file, its edit history and its
//! saved/unsaved state.
//!
//! Every view of the file (the panels of one editor, a second editor window)
//! shares one `Entity<Document<A>>`. It notifies only when the asset changes,
//! so panels can read it in `render` without rebuilding on unrelated events.
//!
//! Editing is snapshot based: an edit stores the asset as it was, and undo and
//! redo swap it with the current one. Widgets are a few hundred kilobytes at
//! most, so this is simpler and safer than inverse commands. Consecutive edits
//! that share a merge key (a slider drag, typing in a field) collapse into one
//! undo step.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::*;
use plugin_editor_api::undo::lock;
use plugin_editor_api::{DocumentId, SharedHistory, UndoEntry, UndoService};
use ui::collab::{share_model, Change, ModelShare, SharedModel};
use ui::confirm::{ConfirmHost, Confirmation};
use ui::input::InputState;
use ui_common::document_io;

use crate::model::Asset;

/// What `before` to `after` changed, as saved.
fn record<A: Asset>(before: &A, after: &A) -> Change {
    let value = |asset: &A| -> serde_json::Value { asset.shared_value().unwrap_or_default() };
    Change::between(&value(before), &value(after))
}

/// Undo or redo `change` on the asset as it is now: fields others changed
/// since keep their values.
fn replay<A: Asset>(asset: &mut A, change: &Change, back: bool) {
    let now: serde_json::Value = asset.shared_value().unwrap_or_default();
    let next = if back {
        change.revert(&now)
    } else {
        change.redo(&now)
    };
    match asset.from_shared(next) {
        Ok(replayed) => *asset = replayed,
        Err(error) => tracing::warn!("couldn't undo or redo: {error}"),
    }
}

/// One undoable change: the fields this person changed.
pub struct AssetEdit<A> {
    change: Change,
    kind: std::marker::PhantomData<fn() -> A>,
    label: &'static str,
    key: Option<&'static str>,
    /// When the latest edit folded into this entry happened.
    at: Instant,
}

/// Edits closer together than this, with the same key, are one gesture.
const MERGE_WINDOW: Duration = Duration::from_millis(900);

impl<A: Send + 'static> UndoEntry for AssetEdit<A> {
    fn label(&self) -> String {
        rust_i18n::t!(self.label).to_string()
    }

    /// Edits with the same key in quick succession fold into the earliest,
    /// which then undoes the whole run.
    fn merge(&mut self, next: &Self) -> bool {
        let same_gesture = self.key.is_some()
            && self.key == next.key
            && next.at.saturating_duration_since(self.at) < MERGE_WINDOW;
        if same_gesture {
            self.at = next.at;
            self.change.merge(&next.change);
        }
        same_gesture
    }
}

/// How the last file operation went, for the status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Saved,
    Reverted,
    SaveFailed(String),
}

/// Tells every open editor that some file was saved, so the ones showing
/// other files that refer to it can look again.
pub struct SaveBus {
    pub revision: u64,
}

struct GlobalSaveBus(Entity<SaveBus>);

impl Global for GlobalSaveBus {}

impl SaveBus {
    /// The shared bus, made on first use.
    pub fn get(cx: &mut App) -> Entity<SaveBus> {
        if let Some(bus) = cx.try_global::<GlobalSaveBus>() {
            return bus.0.clone();
        }
        let bus = cx.new(|_| SaveBus { revision: 0 });
        cx.set_global(GlobalSaveBus(bus.clone()));
        bus
    }

    pub fn announce(cx: &mut App) {
        let bus = Self::get(cx);
        bus.update(cx, |bus, cx| {
            bus.revision += 1;
            cx.notify();
        });
    }
}

/// What a view needs to take part in shared editing of a document.
#[derive(Clone, Default)]
pub struct Link {
    share: Option<Rc<ModelShare>>,
    /// Changes whenever others' edits were taken into the document.
    pub revision: u64,
}

impl Link {
    /// Show others' carets in `input`, which edits the field called `name`.
    pub fn caret<T: 'static>(
        &self,
        input: &Entity<InputState>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<T>,
    ) {
        if let Some(share) = &self.share {
            share.caret(input, name, window, cx);
        }
    }
}

impl<A: Asset> SharedModel for Document<A> {
    fn shared_file(&self, _cx: &App) -> Option<PathBuf> {
        self.path
            .clone()
            .filter(|_| self.unreadable.is_none() && !self.unread)
    }

    fn shared_snapshot(&self, _cx: &App) -> Option<serde_json::Value> {
        if self.unreadable.is_some() || self.unread {
            return None;
        }
        self.asset.shared_value()
    }

    fn shared_apply(
        &mut self,
        model: serde_json::Value,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.unreadable.is_some() || self.unread {
            return;
        }
        match self.asset.from_shared(model) {
            Ok(asset) => {
                if asset == self.asset {
                    return;
                }
                self.asset = asset;
                self.revision += 1;
                self.remote_revision += 1;
                self.remote_dirty = true;
                self.status = None;
                cx.notify();
            }
            Err(error) => tracing::warn!("ui editor: couldn't take a shared change: {error}"),
        }
    }
}

pub struct Document<A: Asset> {
    path: Option<PathBuf>,
    asset: A,
    history: SharedHistory<AssetEdit<A>>,
    /// Counts every change to the asset, so caches can tell when to rebuild.
    revision: u64,
    /// Things repaired while loading, shown once.
    load_notes: Vec<String>,
    /// Set when the file existed but couldn't be read as this asset. The file
    /// is left alone until the user chooses to start over.
    unreadable: Option<String>,
    status: Option<Status>,
    /// The running read of the file; dropping it skips it. While there is
    /// one, nothing edits or saves the document.
    loading: Option<Task<()>>,
    /// The file has not been read yet, so the document does not hold it.
    unread: bool,
    share: Option<Rc<ModelShare>>,
    /// Counts the times others' edits replaced the asset.
    remote_revision: u64,
    /// Others' edits are not in the undo history, but are not saved either.
    remote_dirty: bool,
}

impl<A: Asset> Document<A> {
    /// Take part in shared editing of this file.
    pub fn share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.share = Some(Rc::new(share_model(A::SHARED_FIELDS, window, cx)));
    }

    pub fn link(&self) -> Link {
        Link {
            share: self.share.clone(),
            revision: self.remote_revision,
        }
    }

    /// A document for the file at `path`. A file that can't be read doesn't
    /// stop the editor opening: it shows the problem and refuses to save
    /// over it until [`Self::start_fresh`].
    ///
    /// The file is read off the UI thread: until then the document is loading
    /// ([`Self::is_loading`]).
    pub fn open(path: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut doc = Self {
            path,
            asset: A::new_default(),
            history: Default::default(),
            revision: 0,
            load_notes: Vec::new(),
            unreadable: None,
            status: None,
            loading: None,
            unread: false,
            share: None,
            remote_revision: 0,
            remote_dirty: false,
        };
        if doc.path.is_some() {
            doc.unread = true;
            doc.load(false, cx);
        }
        doc
    }

    /// Read the file, off the UI thread, and take what it holds; `reverting`
    /// also drops the history. A later read replaces one still running.
    fn load(&mut self, reverting: bool, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            self.loaded(FileRead::Missing, reverting, cx);
            return;
        };
        self.loading = Some(document_io::read(
            cx,
            &path,
            read_file::<A>,
            move |doc, read, cx| doc.loaded(read, reverting, cx),
        ));
        cx.notify();
    }

    fn loaded(&mut self, read: FileRead<A>, reverting: bool, cx: &mut Context<Self>) {
        self.loading = None;
        self.unread = false;
        match read {
            FileRead::Asset(asset, notes) => {
                self.asset = asset;
                self.load_notes = notes;
                self.unreadable = None;
            }
            FileRead::Missing => {}
            FileRead::Unreadable(error) => self.unreadable = Some(error),
        }
        if reverting {
            lock(&self.history).clear();
            self.remote_dirty = false;
            self.status = Some(Status::Reverted);
        }
        // Text boxes show what was read, as they do others' edits.
        self.remote_revision += 1;
        self.revision += 1;
        cx.notify();
    }

    /// Whether the file is being read.
    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    // ── Reading ────────────────────────────────────────────────────────────

    pub fn asset(&self) -> &A {
        &self.asset
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn file_name(&self) -> String {
        self.path.as_ref().and_then(|p| p.file_stem()).map_or_else(
            || rust_i18n::t!("UiEditor.Document.NewWidget").to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    pub fn load_notes(&self) -> &[String] {
        &self.load_notes
    }

    pub fn dismiss_load_notes(&mut self, cx: &mut Context<Self>) {
        self.load_notes.clear();
        cx.notify();
    }

    pub fn unreadable(&self) -> Option<&str> {
        self.unreadable.as_deref()
    }

    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref()
    }

    pub fn is_dirty(&self) -> bool {
        self.remote_dirty || lock(&self.history).is_dirty()
    }

    pub fn can_undo(&self) -> bool {
        lock(&self.history).can_undo()
    }

    pub fn can_redo(&self) -> bool {
        lock(&self.history).can_redo()
    }

    pub fn undo_label(&self) -> Option<String> {
        lock(&self.history).undo_label()
    }

    pub fn redo_label(&self) -> Option<String> {
        lock(&self.history).redo_label()
    }

    pub fn can_save(&self) -> bool {
        self.path.is_some() && self.unreadable.is_none() && self.loading.is_none()
    }

    /// Share this file's history with every other view of it.
    pub fn adopt_undo(&mut self, service: &UndoService) {
        if let Some(path) = &self.path {
            service.adopt(&DocumentId::for_path(path), &mut self.history);
        }
    }

    // ── Editing ────────────────────────────────────────────────────────────

    /// Change the asset with `change`. Does nothing, and records nothing,
    /// when the asset comes out the same.
    pub fn edit(
        &mut self,
        label: &'static str,
        merge_key: Option<&'static str>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut A),
    ) {
        if self.loading.is_some() {
            return;
        }
        let before = self.asset.clone();
        change(&mut self.asset);
        if self.asset == before {
            return;
        }
        self.status = None;
        self.revision += 1;
        lock(&self.history).push(AssetEdit {
            change: record(&before, &self.asset),
            kind: Default::default(),
            label,
            key: merge_key,
            at: Instant::now(),
        });
        cx.notify();
    }

    /// Hold `asset` instead, as one step that the editor's own controls did not
    /// make: a text box shows it even while it is being typed in. Whether
    /// anything changed.
    pub fn replace(&mut self, label: &'static str, asset: A, cx: &mut Context<Self>) -> bool {
        let before = self.revision;
        self.edit(label, None, cx, |held| *held = asset);
        let changed = self.revision != before;
        if changed {
            self.remote_revision += 1;
        }
        changed
    }

    // ── Gestures ───────────────────────────────────────────────────────────
    //
    // A drag changes the asset many times but should undo as one step. The
    // gesture takes a snapshot first, changes the asset live without
    // recording anything, and records one undo step at the end (or puts the
    // snapshot back if cancelled).

    /// The asset as it is now, to hand to [`Self::commit_gesture`] or
    /// [`Self::cancel_gesture`].
    pub fn snapshot(&self) -> A {
        self.asset.clone()
    }

    /// Change the asset without recording history.
    pub fn live(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut A)) {
        if self.loading.is_some() {
            return;
        }
        change(&mut self.asset);
        self.revision += 1;
        cx.notify();
    }

    /// Record the change since `before` as one undo step.
    pub fn commit_gesture(&mut self, before: A, label: &'static str, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        if self.asset == before {
            return;
        }
        self.status = None;
        lock(&self.history).push(AssetEdit {
            change: record(&before, &self.asset),
            kind: Default::default(),
            label,
            key: None,
            at: Instant::now(),
        });
        cx.notify();
    }

    /// Put the asset back as it was at the start of the gesture.
    pub fn cancel_gesture(&mut self, before: A, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        self.asset = before;
        self.revision += 1;
        cx.notify();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        let history = self.history.clone();
        let asset = &mut self.asset;
        let done = lock(&history)
            .undo(|edit| {
                replay(asset, &edit.change, true);
                true
            })
            .is_some();
        if done {
            self.status = None;
            self.revision += 1;
            self.remote_revision += 1;
            cx.notify();
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        let history = self.history.clone();
        let asset = &mut self.asset;
        let done = lock(&history)
            .redo(|edit| {
                replay(asset, &edit.change, false);
                true
            })
            .is_some();
        if done {
            self.status = None;
            self.revision += 1;
            self.remote_revision += 1;
            cx.notify();
        }
    }

    /// Replace the unreadable file's contents with a fresh asset (the user
    /// chose to give up on what was there).
    pub fn start_fresh(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            return;
        }
        self.unreadable = None;
        self.remote_dirty = false;
        self.asset = A::new_default();
        self.revision += 1;
        lock(&self.history).clear();
        // Differs from the (unreadable) file on disk, so it's unsaved.
        lock(&self.history).push(AssetEdit {
            change: Change::default(),
            kind: Default::default(),
            label: "UiEditor.Edit.StartOver",
            key: None,
            at: Instant::now(),
        });
        cx.notify();
    }

    // ── Files ──────────────────────────────────────────────────────────────

    /// Write the file, off the UI thread. The document stays unsaved until
    /// the file has it, and when the write fails.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone().filter(|_| self.can_save()) else {
            return;
        };
        let written = self.asset.clone();
        let text = written.to_text();
        document_io::write(
            cx,
            path,
            move |path| {
                check_not_newer(path, A::FORMAT_KEY, A::FORMAT_VERSION)?;
                engine_fs::virtual_fs::save_file(path, text.as_bytes())
                    .map_err(|error| error.to_string())
            },
            move |doc, result, cx| doc.saved(&written, result, cx),
        );
    }

    /// The write of `written` ended.
    fn saved(&mut self, written: &A, result: Result<(), String>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => {
                if self.asset == *written {
                    lock(&self.history).mark_saved();
                    self.remote_dirty = false;
                    self.status = Some(Status::Saved);
                } else {
                    // Changed since: the file has an older state than the one
                    // shown.
                    self.remote_dirty = true;
                }
            }
            Err(error) => self.status = Some(Status::SaveFailed(error)),
        }
        cx.notify();
    }

    /// [`Self::revert`], asking first when there are unsaved changes to lose.
    pub fn request_revert(
        &mut self,
        confirm: &ConfirmHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_dirty() {
            self.revert(cx);
            return;
        }
        let what = Confirmation::discard_unsaved(&[self.file_name().into()]);
        confirm.ask(what, window, cx, |doc, _, cx| doc.revert(cx));
    }

    /// Throw away unsaved changes and read the file again.
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.load(true, cx);
    }
}

/// What reading a document's file gave.
enum FileRead<A> {
    Asset(A, Vec<String>),
    /// A file that doesn't exist yet is a new asset.
    Missing,
    Unreadable(String),
}

/// Refuses to write over a file of a format above `supported` (the number in
/// `key`): a newer version of the plugin wrote it, and a save would lose what
/// only that version knows. A missing or unreadable file passes.
fn check_not_newer(path: &Path, key: &str, supported: u32) -> Result<(), String> {
    let found = engine_fs::virtual_fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|file| file.get(key)?.as_u64());
    match found {
        Some(found) if found > u64::from(supported) => Err(format!(
            "not saved: a newer version wrote this file (format {found}; this one writes {supported})"
        )),
        _ => Ok(()),
    }
}

/// Read and parse the file at `path`. Blocks: not for the UI thread.
fn read_file<A: Asset>(path: &Path) -> FileRead<A> {
    match engine_fs::virtual_fs::read_to_string(path) {
        Ok(text) => match A::parse(&text) {
            Ok((asset, notes)) => {
                let mut asset = asset;
                // A file that had no id has been given one; it has to be on
                // disk before anything can refer to it.
                if asset.stamp() && check_not_newer(path, A::FORMAT_KEY, A::FORMAT_VERSION).is_ok()
                {
                    if let Err(error) =
                        engine_fs::virtual_fs::save_file(path, asset.to_text().as_bytes())
                    {
                        tracing::error!(
                            "couldn't write the new id into {}: {error}",
                            path.display()
                        );
                    }
                }
                FileRead::Asset(asset, notes)
            }
            Err(error) => FileRead::Unreadable(error),
        },
        Err(_) if !engine_fs::virtual_fs::exists(path).unwrap_or(true) => FileRead::Missing,
        Err(error) => FileRead::Unreadable(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    // Explicit imports: `super::*` would pull in `gpui::*`, whose own `test`
    // macro shadows the built-in `#[test]` attribute.
    use super::{record, replay, AssetEdit, Document, Instant, MERGE_WINDOW};
    use crate::model::WidgetAsset;
    use plugin_editor_api::undo::lock;
    use plugin_editor_api::SharedHistory;
    use std::time::Duration;

    fn swap_back(history: &SharedHistory<AssetEdit<WidgetAsset>>, asset: &mut WidgetAsset) {
        lock(history).undo(|edit| {
            replay(asset, &edit.change, true);
            true
        });
    }

    /// The history logic without GPUI: the same operations on the pieces.
    #[test]
    fn edits_undo_and_merge_by_key() {
        let history: SharedHistory<AssetEdit<WidgetAsset>> = Default::default();
        let mut asset = WidgetAsset::new();
        let push = |asset: &mut WidgetAsset, key: Option<&'static str>, width: f32| {
            let before = asset.clone();
            asset.design_size.x = width;
            lock(&history).push(AssetEdit {
                change: record(&before, asset),
                kind: Default::default(),
                label: "size",
                key,
                at: Instant::now(),
            });
        };
        push(&mut asset, Some("w"), 1000.0);
        push(&mut asset, Some("w"), 1100.0);
        push(&mut asset, Some("w"), 1200.0);
        assert_eq!(lock(&history).len(), 1, "a drag is one undo step");
        std::thread::sleep(MERGE_WINDOW + Duration::from_millis(50));
        push(&mut asset, Some("w"), 1300.0);
        assert_eq!(lock(&history).len(), 2);
        swap_back(&history, &mut asset);
        assert_eq!(asset.design_size.x, 1200.0);
        swap_back(&history, &mut asset);
        assert_eq!(
            asset.design_size.x,
            WidgetAsset::DEFAULT_SIZE.x,
            "undo restores the state before the whole drag"
        );
    }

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
        let change = record(&before, &asset);
        // Someone else then edits another field.
        asset.description = "theirs".into();
        replay(&mut asset, &change, true);
        assert_eq!(asset.design_size.x, before.design_size.x);
        assert_eq!(asset.description, "theirs");
        replay(&mut asset, &change, false);
        assert_eq!(
            (asset.design_size.x, asset.description.as_str()),
            (900.0, "theirs")
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_widget_from_a_newer_version_is_not_written_over() {
        let path = std::env::temp_dir().join(format!("{}-newer-Menu.widget", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert!(super::check_not_newer(&path, "format", 1).is_ok());
        std::fs::write(&path, r#"{"format":2}"#).unwrap();
        assert!(super::check_not_newer(&path, "format", 1).is_err());
        std::fs::write(&path, r#"{"format":1}"#).unwrap();
        assert!(super::check_not_newer(&path, "format", 1).is_ok());
        let _ = std::fs::remove_file(&path);
    }
}
