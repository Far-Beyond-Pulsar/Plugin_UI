//! Text, number and colour inputs that live as long as their panel and are
//! pointed at whatever is selected at the moment they fire.
//!
//! A panel keeps one [`Fields`] and asks it for a field by key each time it
//! renders. The first request creates the input and wires it up; later ones
//! return it and bring its text up to date with the model, unless the user is
//! typing in it. Callbacks must therefore read the current selection from
//! the panel when they run, not capture it when the field is made.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::*;
use ui::color_picker::{ColorPickerEvent, ColorPickerState};
use ui::input::{InputEvent, InputState, NumberInputEvent, StepAction};
use ui_common::{AssetPickedEvent, AssetPicker, AssetQuery};

use super::common::document::Link;
use crate::model::Color;

/// Limits and display for a number field.
#[derive(Clone, Copy, Debug)]
pub struct NumberSpec {
    pub step: f32,
    pub min: f32,
    pub max: f32,
    pub decimals: usize,
}

/// A number as short text: no trailing zeros.
pub fn format_number(v: f32, decimals: usize) -> String {
    let text = format!("{v:.decimals$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    }
}

pub struct Fields<V: 'static> {
    inputs: HashMap<String, Entity<InputState>>,
    pickers: HashMap<String, Entity<ColorPickerState>>,
    images: HashMap<String, Entity<AssetPicker>>,
    /// The project the image picker searches.
    root: std::path::PathBuf,
    subscriptions: Vec<Subscription>,
    link: Link,
    /// What the inputs' names start with: the document item they edit.
    scope: String,
    /// The document revision and text each input last showed.
    shown: HashMap<String, (u64, String)>,
    _panel: std::marker::PhantomData<fn() -> V>,
}

impl<V: 'static> Default for Fields<V> {
    fn default() -> Self {
        Self {
            inputs: HashMap::new(),
            pickers: HashMap::new(),
            images: HashMap::new(),
            root: std::path::PathBuf::new(),
            subscriptions: Vec::new(),
            link: Link::default(),
            scope: String::new(),
            shown: HashMap::new(),
            _panel: std::marker::PhantomData,
        }
    }
}

impl<V: 'static> Fields<V> {
    /// The shared document the inputs made from now on edit, and the path of
    /// the item in it their keys are relative to (for others' carets).
    pub fn follow(&mut self, link: Link, scope: impl Into<String>) {
        self.link = link;
        self.scope = scope.into();
    }

    /// Bring `input` to showing `text`, unless it is being typed in. A change
    /// someone else made to this text shows even then.
    fn sync_text(
        &mut self,
        key: &str,
        input: &Entity<InputState>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        let name = format!("{}{key}", self.scope);
        let remote = self
            .shown
            .get(&name)
            .is_some_and(|(revision, was)| *revision != self.link.revision && was != text);
        self.shown
            .insert(name.clone(), (self.link.revision, text.to_string()));
        let focused = input.read(cx).focus_handle(cx).contains_focused(window, cx);
        if (remote || !focused) && input.read(cx).value().as_ref() != text {
            input.update(cx, |i, cx| i.set_value_silent(text.to_string(), window, cx));
        }
        self.link.caret(input, &name, window, cx);
    }

    /// Fields whose image pickers search the project at `root`.
    pub fn new(root: std::path::PathBuf) -> Self {
        Self {
            root,
            ..Self::default()
        }
    }

    /// An image picker: the project's images, searchable, with thumbnails.
    pub fn image(
        &mut self,
        key: String,
        current: &str,
        set: impl Fn(&mut V, String, &mut Context<V>) + 'static,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Entity<AssetPicker> {
        let current_path = resolve_image_path(&self.root, current);
        if !self.images.contains_key(&key) {
            let root = (!self.root.as_os_str().is_empty()).then(|| self.root.clone());
            let picker = cx.new(|cx| {
                AssetPicker::new(
                    current_path.clone(),
                    Vec::new(),
                    root,
                    AssetQuery::for_kind::<pulsar_reflection::ImageAssetKind>(),
                    window,
                    cx,
                )
            });
            self.subscriptions.push(cx.subscribe_in(
                &picker,
                window,
                move |this: &mut V, picker, _e: &AssetPickedEvent, _w, cx| {
                    let picker = picker.read(cx);
                    let chosen = picker
                        .selected_or_create_asset_ref::<pulsar_reflection::ImageAssetKind>()
                        .map(|reference| reference.as_str().to_owned())
                        .unwrap_or_else(|| picker.selected_path().to_owned());
                    set(this, chosen, cx);
                },
            ));
            self.images.insert(key.clone(), picker);
        }
        let picker = self.images[&key].clone();
        if picker.read(cx).selected_path() != current_path {
            picker.update(cx, |p, _| p.set_selected_path(current_path));
        }
        picker
    }

    /// A number field. `current` is what the model holds now (`None` to show nothing).
    /// `get` re-reads it when the field fires; `set` stores a new value.
    #[allow(clippy::too_many_arguments)]
    pub fn number(
        &mut self,
        key: String,
        spec: NumberSpec,
        current: Option<f32>,
        get: impl Fn(&V, &App) -> Option<f32> + 'static,
        set: impl Fn(&mut V, f32, &mut Context<V>) + 'static,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Entity<InputState> {
        if !self.inputs.contains_key(&key) {
            let input = cx.new(|cx| InputState::new(window, cx));
            let (get, set) = (Rc::new(get), Rc::new(set));

            let (g, s) = (get.clone(), set.clone());
            self.subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this: &mut V, input, event: &InputEvent, _w, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let text = input.read(cx).value().to_string();
                    let Ok(value) = text.trim().parse::<f32>() else {
                        return;
                    };
                    if !value.is_finite() {
                        return;
                    }
                    // Echo of the model's own value being shown: not an edit.
                    if g(this, cx).is_some_and(|c| format_number(c, spec.decimals) == text.trim()) {
                        return;
                    }
                    s(this, value.clamp(spec.min, spec.max), cx);
                },
            ));

            self.subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this: &mut V, _input, event: &NumberInputEvent, _w, cx| {
                    let NumberInputEvent::Step { action, fine } = event;
                    let step = if *fine { spec.step * 0.1 } else { spec.step };
                    let base = get(this, cx).unwrap_or(0.0);
                    let next = match action {
                        StepAction::Increment => base + step,
                        StepAction::Decrement => base - step,
                    };
                    set(this, next.clamp(spec.min, spec.max), cx);
                },
            ));
            self.inputs.insert(key.clone(), input);
        }
        let input = self.inputs[&key].clone();
        self.sync_text(
            &key,
            &input,
            &current
                .map(|v| format_number(v, spec.decimals))
                .unwrap_or_default(),
            window,
            cx,
        );
        input
    }

    /// A text field. `get` re-reads the model's text when the field fires.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        key: String,
        multiline: bool,
        placeholder: &str,
        current: &str,
        get: impl Fn(&V, &App) -> Option<String> + 'static,
        set: impl Fn(&mut V, String, &mut Context<V>) + 'static,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Entity<InputState> {
        if !self.inputs.contains_key(&key) {
            let placeholder = placeholder.to_string();
            let input = cx.new(|cx| {
                let state = InputState::new(window, cx);
                let state = if multiline {
                    state.multi_line().rows(3)
                } else {
                    state
                };
                state.placeholder(placeholder)
            });
            self.subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this: &mut V, input, event: &InputEvent, _w, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let text = input.read(cx).value().to_string();
                    if get(this, cx).is_some_and(|c| c == text) {
                        return;
                    }
                    set(this, text, cx);
                },
            ));
            self.inputs.insert(key.clone(), input);
        }
        let input = self.inputs[&key].clone();
        self.sync_text(&key, &input, current, window, cx);
        input
    }

    /// A colour field: a picker. `get` re-reads the model's colour when it fires.
    pub fn color(
        &mut self,
        key: String,
        current: Color,
        get: impl Fn(&V, &App) -> Option<Color> + 'static,
        set: impl Fn(&mut V, Color, &mut Context<V>) + 'static,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Entity<ColorPickerState> {
        let hsla: Hsla = Rgba {
            r: current.r,
            g: current.g,
            b: current.b,
            a: current.a,
        }
        .into();
        if !self.pickers.contains_key(&key) {
            let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(hsla));
            self.subscriptions.push(cx.subscribe_in(
                &picker,
                window,
                move |this: &mut V, _picker, event: &ColorPickerEvent, _w, cx| {
                    let ColorPickerEvent::Change(Some(value)) = event else {
                        return;
                    };
                    let rgba: Rgba = (*value).into();
                    let color = Color::rgba(rgba.r, rgba.g, rgba.b, rgba.a);
                    // The picker echoes values pushed into it; only differences are edits.
                    if get(this, cx).is_some_and(|c| c.to_hex() == color.to_hex()) {
                        return;
                    }
                    set(this, color, cx);
                },
            ));
            self.pickers.insert(key.clone(), picker);
        }
        let picker = self.pickers[&key].clone();
        let shown = picker.read(cx).value();
        let wanted = current.to_hex();
        let showing = shown.map(|h| {
            let r: Rgba = h.into();
            Color::rgba(r.r, r.g, r.b, r.a).to_hex()
        });
        if showing.as_deref() != Some(wanted.as_str()) {
            picker.update(cx, |p, cx| p.set_value(hsla, window, cx));
        }
        picker
    }
}

fn resolve_image_path(root: &std::path::Path, value: &str) -> String {
    let Some(reference) = pulsar_reflection::ImageRef::parse(value) else {
        return value.to_owned();
    };
    engine_fs::project_file_index_for_path(root)
        .and_then(|index| {
            index
                .path_for_asset_id_kind("image", reference.as_str())
                .ok()
                .flatten()
        })
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    // By name: `gpui::*` has a `test` that would shadow the one `gpui::test` writes.
    use super::super::common::document::Document;
    use super::{format_number, Fields};
    use crate::model::WidgetAsset;
    use gpui::{
        div, AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _,
        Render, Styled as _, TestAppContext, VisualTestContext, Window,
    };

    #[test]
    fn numbers_print_without_trailing_zeros() {
        assert_eq!(format_number(16.0, 2), "16");
        assert_eq!(format_number(1.5, 2), "1.5");
        assert_eq!(format_number(0.126, 2), "0.13");
        assert_eq!(format_number(-0.0, 1), "-0");
        assert_eq!(format_number(100.0, 0), "100");
    }

    /// A panel with one text box: the widget's description.
    struct Panel {
        doc: Entity<Document<WidgetAsset>>,
        fields: Fields<Self>,
    }

    impl Render for Panel {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let doc = self.doc.read(cx);
            let (link, text) = (doc.link(), doc.asset().description.clone());
            self.fields.follow(link, "");
            let input = self.fields.text(
                "description".into(),
                false,
                "",
                &text,
                |this, cx| Some(this.doc.read(cx).asset().description.clone()),
                |this, text, cx| {
                    this.doc.update(cx, |doc, cx| {
                        doc.edit("UiEditor.Edit.EditDescription", None, cx, |widget| {
                            widget.description = text
                        })
                    })
                },
                window,
                cx,
            );
            div().size_full().child(ui::input::TextInput::new(&input))
        }
    }

    /// The panel in a window with the keys the host binds, its box in focus with
    /// the text "Menu".
    fn typing(cx: &mut TestAppContext) -> (Entity<Panel>, &mut VisualTestContext) {
        cx.update(|cx| {
            ui::init(cx);
            plugin_editor_api::bind_undo_keys(cx);
        });
        let mut panel = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let doc = cx.new(|cx| {
                let mut doc = Document::<WidgetAsset>::open(None, cx);
                doc.edit("UiEditor.Edit.EditDescription", None, cx, |widget| {
                    widget.description = "Menu".into()
                });
                doc
            });
            let made = cx.new(|cx| {
                cx.observe(&doc, |_, _, cx| cx.notify()).detach();
                Panel {
                    doc,
                    fields: Fields::default(),
                }
            });
            panel = Some(made.clone());
            ui::Root::new(made.into(), window, cx)
        });
        let panel = panel.unwrap();
        draw(cx);
        panel.update_in(cx, |panel, window, cx| {
            let input = panel.fields.inputs["description"].clone();
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        draw(cx);
        assert_eq!(texts(&panel, cx), ["Menu", "Menu"]);
        (panel, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
    }

    fn type_in(text: &str, cx: &mut VisualTestContext) {
        cx.simulate_input(text);
        draw(cx);
    }

    /// The text in the box, which has to be in focus still, and in the document.
    fn texts(panel: &Entity<Panel>, cx: &mut VisualTestContext) -> [String; 2] {
        panel.update_in(cx, |panel, window, cx| {
            let input = panel.fields.inputs["description"].read(cx);
            assert!(input.focus_handle(cx).is_focused(window));
            let held = panel.doc.read(cx).asset().description.clone();
            [input.value().to_string(), held]
        })
    }

    #[gpui::test]
    fn undone_text_does_not_come_back_with_the_next_key(cx: &mut TestAppContext) {
        let (panel, cx) = typing(cx);
        let doc = panel.read_with(cx, |panel, _| panel.doc.clone());
        type_in("s", cx);
        assert_eq!(texts(&panel, cx), ["Menus", "Menus"]);

        doc.update(cx, |doc, cx| doc.undo(cx));
        draw(cx);
        assert_eq!(texts(&panel, cx), ["Menu", "Menu"]);
        doc.update(cx, |doc, cx| doc.redo(cx));
        draw(cx);
        assert_eq!(texts(&panel, cx), ["Menus", "Menus"]);
        doc.update(cx, |doc, cx| doc.undo(cx));
        draw(cx);
        type_in("x", cx);
        assert_eq!(texts(&panel, cx), ["Menux", "Menux"]);
    }

    #[gpui::test]
    fn the_undo_key_in_a_box_keeps_its_cursor(cx: &mut TestAppContext) {
        let (panel, cx) = typing(cx);
        cx.simulate_keystrokes("home");
        type_in("x", cx);
        assert_eq!(texts(&panel, cx), ["xMenu", "xMenu"]);
        cx.simulate_keystrokes("secondary-z");
        draw(cx);
        assert_eq!(texts(&panel, cx), ["Menu", "Menu"]);
        type_in("y", cx);
        assert_eq!(texts(&panel, cx), ["yMenu", "yMenu"], "where it was typed");
    }
}
