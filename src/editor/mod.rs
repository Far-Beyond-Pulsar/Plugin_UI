//! The widget editor: a docked workspace of panels over one shared document.
//!
//! The designer (centre) draws the widget and is where it is edited by
//! direct manipulation. Around it: the palette and library of things to add,
//! the hierarchy, the details of whatever is selected, and below, the
//! widget's parameters, its animations and problems. All of them share one
//! [`common::document::Document`], so every edit is undoable and every panel
//! stays in step.

pub mod canvas;
pub mod commands;
pub mod common;
pub mod designer;
pub mod details;
pub mod export;
pub mod fields;
pub mod frame;
pub(crate) mod hand_over;
pub mod hierarchy;
pub mod icons;
pub mod issues;
pub mod keys;
#[cfg_attr(
    not(feature = "builtin"),
    expect(dead_code, reason = "only the builtin provider registers the tools")
)]
pub mod mcp;
pub mod menus;
pub mod motion;
pub mod palette;
pub mod parameters;
pub mod state;
pub mod timeline;
pub mod value_editor;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::*;
use plugin_editor_api::{EditorUndo, Redo, Undo, UndoService};
use ui::button::{Button, ButtonVariants};
use ui::confirm::ConfirmHost;
use ui::dock::{PanelEvent, PanelView};
use ui::tag::Tag;
use ui::workspace::Workspace;
use ui::{ActiveTheme, Icon, IconName, Sizable, StyledExt};
use ui_common::{chrome, tokens};

use crate::library;
use crate::model::{Severity, WidgetAsset};

use commands::Ctx;
use common::document::Document;
use common::toolbar::{document_controls, file_banners, status_tag};
use designer::DesignerPanel;
use details::DetailsPanel;
use hierarchy::HierarchyPanel;
use issues::IssuesPanel;
use palette::{LibraryPanel, PalettePanel};
use parameters::ParametersPanel;
use state::{LibraryModel, Selection, View};
use timeline::TimelinePanel;
use ui_asset_editor::panel::{build_workspace, Dock, Layout};

pub const EDITOR_ID: &str = "widget-editor";

/// Dock channel: panels only move between docks of the same editor kind.
const DOCK_CHANNEL: u32 = 9;

fn as_panel<P: PanelView + 'static>(panel: P) -> Arc<dyn PanelView> {
    Arc::new(panel)
}

pub struct WidgetEditor {
    pub(crate) ctx: Ctx,
    pub(crate) designer: Entity<DesignerPanel>,
    pub(crate) timeline: Entity<TimelinePanel>,
    workspace: Entity<Workspace>,
    focus_handle: FocusHandle,
    pub(crate) confirm: ConfirmHost,
    _subscriptions: Vec<Subscription>,
    /// What tools step this editor by; the host keeps no hold of it.
    _undo_hand_over: Option<Arc<dyn EditorUndo>>,
}

impl WidgetEditor {
    /// Whether the person holds a node, a point or a key with the mouse.
    pub(crate) fn dragging(&self, cx: &App) -> bool {
        self.designer.read(cx).dragging() || self.timeline.read(cx).dragging()
    }

    pub fn new(
        path: PathBuf,
        undo: Option<&UndoService>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let project_root =
            library::editor_project_root(&path, &widget_component::assets::project_root());
        let doc = cx.new(|cx| {
            let mut doc = Document::<WidgetAsset>::open(Some(path), cx);
            if let Some(undo) = undo {
                doc.adopt_undo(undo);
            }
            doc
        });
        doc.update(cx, |d, cx| d.share(window, cx));
        let sel = cx.new(|_| Selection::default());
        let view = cx.new(|_| View::default());
        let lib = cx.new(|cx| LibraryModel::new(project_root.clone(), cx));
        let ctx = Ctx {
            doc: doc.clone(),
            sel: sel.clone(),
            view,
            lib,
            motion: cx.new(|_| motion::Motion::default()),
            frame: Rc::new(RefCell::new(None)),
        };

        // Undo and revert can remove the nodes that are selected.
        let subscriptions = vec![cx.observe(&doc, {
            let sel = sel.clone();
            move |_, doc, cx| {
                let widget = doc.read(cx).asset().clone();
                sel.update(cx, |s, cx| s.retain_existing(&widget, cx));
                cx.notify();
            }
        })];

        let designer = cx.new(|cx| DesignerPanel::new(ctx.clone(), project_root, cx));
        let hierarchy = cx.new(|cx| HierarchyPanel::new(ctx.clone(), window, cx));
        let palette = cx.new(|cx| PalettePanel::new(ctx.clone(), window, cx));
        let library_panel = cx.new(|cx| LibraryPanel::new(ctx.clone(), window, cx));
        let details = cx.new(|cx| DetailsPanel::new(ctx.clone(), window, cx));
        let parameters = cx.new(|cx| ParametersPanel::new(ctx.clone(), window, cx));
        let issues = cx.new(|cx| IssuesPanel::new(ctx.clone(), cx));

        let timeline = cx.new(|cx| TimelinePanel::new(ctx.clone(), cx));

        let layout = Layout {
            center: vec![as_panel(designer.clone())],
            left: Some(Dock::stacked(
                300.0,
                vec![
                    vec![as_panel(palette), as_panel(library_panel)],
                    vec![as_panel(hierarchy)],
                ],
            )),
            right: Some(Dock::new(350.0, vec![as_panel(details)])),
            // The issues stay in view beside either tab. The timeline needs the room.
            bottom: Some(
                Dock::grouped(
                    290.0,
                    vec![
                        vec![as_panel(parameters), as_panel(timeline.clone())],
                        vec![as_panel(issues)],
                    ],
                )
                .shares(vec![620.0, 280.0]),
            ),
        };
        let workspace = build_workspace("widget-workspace", DOCK_CHANNEL, layout, window, cx);

        mcp::opened(&cx.entity(), cx);
        let undo_hand_over = undo.map(|service| {
            let hand_over: Arc<dyn EditorUndo> = Arc::new(hand_over::HandOver {
                editor: cx.weak_entity(),
            });
            service.register_editor(cx.entity_id(), &hand_over);
            hand_over
        });
        Self {
            ctx,
            designer,
            timeline,
            workspace,
            focus_handle: cx.focus_handle(),
            confirm: ConfirmHost::new(cx),
            _subscriptions: subscriptions,
            _undo_hand_over: undo_hand_over,
        }
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let doc = self.ctx.doc.read(cx);
        let widget = doc.asset();
        let name = doc.file_name();
        let id = widget.id.clone();
        let library = self.ctx.library_now(cx);
        let issues = widget.validate(&library);
        let worst = issues.iter().map(|i| i.severity).max();
        let copy_id = id.to_string();

        chrome::toolbar(cx)
            .child(document_controls(
                "widget",
                &self.ctx.doc,
                &self.confirm,
                cx,
            ))
            .child(chrome::divider(cx))
            .child(
                Icon::new(IconName::Component)
                    .size(tokens::ICON_BAR)
                    .text_color(theme.info),
            )
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child(name),
            )
            .child(
                Button::new("widget-id")
                    .label(rust_i18n::t!("UiEditor.Editor.IdButton", id = id.short()).to_string())
                    .ghost()
                    .xsmall()
                    .tooltip(rust_i18n::t!("UiEditor.Editor.IdTip", id = id).to_string())
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_id.clone()))
                    }),
            )
            .child(div().flex_1())
            .children(worst.map(|w| {
                match w {
                    Severity::Error => Tag::danger()
                        .small()
                        .child(
                            rust_i18n::t!("UiEditor.Editor.IssueCount", count = issues.len())
                                .to_string(),
                        )
                        .into_any_element(),
                    Severity::Warning => Tag::warning()
                        .small()
                        .child(
                            rust_i18n::t!("UiEditor.Editor.IssueCount", count = issues.len())
                                .to_string(),
                        )
                        .into_any_element(),
                    Severity::Info => Tag::info()
                        .small()
                        .child(
                            rust_i18n::t!("UiEditor.Editor.NoteCount", count = issues.len())
                                .to_string(),
                        )
                        .into_any_element(),
                }
            }))
            .child(status_tag(&self.ctx.doc, cx))
    }

    /// A banner when another file claims this widget's id (a copied file).
    fn id_conflict_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let library = self.ctx.lib.read(cx).library();
        let doc = self.ctx.doc.read(cx);
        let id = &doc.asset().id;
        let others: Vec<String> = library
            .other_claimants(id, doc.path()?)
            .into_iter()
            .map(|e| {
                e.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        if others.is_empty() {
            return None;
        }
        let ctx = self.ctx.clone();
        Some(
            chrome::message(
                chrome::Severity::Warning,
                rust_i18n::t!("UiEditor.Banner.SharedId", names = others.join(", ")).to_string(),
                cx,
            )
            .child(
                Button::new("new-widget-id")
                    .label(rust_i18n::t!("UiEditor.Banner.GiveNewId").to_string())
                    .small()
                    .on_click(move |_, _, cx| {
                        ctx.doc.update(cx, |d, cx| {
                            d.edit("UiEditor.Edit.NewWidgetId", None, cx, |w| w.regenerate_id());
                            d.save(cx);
                        })
                    }),
            )
            .into_any_element(),
        )
    }
}

impl EventEmitter<PanelEvent> for WidgetEditor {}

impl Focusable for WidgetEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.confirm
            .focus_handle(cx)
            .unwrap_or_else(|| self.focus_handle.clone())
    }
}

impl ui::dock::Panel for WidgetEditor {
    fn panel_name(&self) -> &'static str {
        EDITOR_ID
    }

    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        Some(self.ctx.doc.read(cx).file_name().into())
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(IconName::Component)
    }

    fn tab_unsaved(&self, cx: &App) -> bool {
        self.ctx.doc.read(cx).is_dirty()
    }

    fn can_save_tab(&self, cx: &App) -> bool {
        self.ctx.doc.read(cx).can_save()
    }

    fn save_tab(&mut self, _: &mut Window, cx: &mut App) -> ui::dock::SaveTab {
        self.ctx.doc.update(cx, |d, cx| d.save_then(cx))
    }

    fn panel_file_path(&self, cx: &App) -> Option<PathBuf> {
        self.ctx.doc.read(cx).path().map(PathBuf::from)
    }

    fn title(&self, _window: &Window, cx: &App) -> AnyElement {
        SharedString::from(self.ctx.doc.read(cx).file_name()).into_any_element()
    }
}

impl Render for WidgetEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.ctx.doc.read(cx).is_loading() {
            return ui_common::document_io::loading_view(cx);
        }
        let theme = cx.theme().clone();
        let toolbar = self.render_toolbar(cx);
        let banners = file_banners("widget", &self.ctx.doc, cx);
        let conflict = self.id_conflict_banner(cx);

        let content = div()
            .id("widget-editor")
            .key_context("WidgetEditor")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            // The host's shared Undo/Redo act on this file's history.
            .on_action(
                cx.listener(|this, _: &Undo, _, cx| this.ctx.doc.update(cx, |d, cx| d.undo(cx))),
            )
            .on_action(
                cx.listener(|this, _: &Redo, _, cx| this.ctx.doc.update(cx, |d, cx| d.redo(cx))),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.secondary() && event.keystroke.key == "s" {
                    this.ctx.doc.update(cx, |d, cx| d.save(cx));
                    cx.stop_propagation();
                }
            }))
            .child(toolbar)
            .children(banners)
            .children(conflict)
            .child(div().flex_1().min_h_0().child(self.workspace.clone()));
        self.confirm.wrap(content).into_any_element()
    }
}
