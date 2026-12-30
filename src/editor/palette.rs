//! The palette (kinds of widget to add) and the library (the project's
//! widgets to nest inside this one).

use gpui::prelude::FluentBuilder;
use gpui::*;
use plugin_editor_api::OpenAsset;
use ui::button::{Button, ButtonVariants};
use ui::input::{InputEvent, InputState, TextInput};
use ui::menu::context_menu::ContextMenuExt;
use ui::scroll::ScrollbarAxis;
use ui::tag::Tag;
use ui::{h_flex, v_flex, ActiveTheme, Icon, IconName, Sizable, StyledExt};
use ui_common::{chrome, tokens};

use crate::library::ProblemKind;
use crate::model::validate::{would_cycle, WidgetSource};
use crate::model::Kind;

use super::commands::Ctx;
use super::common::panel::dock_panel;
use super::icons::{kind_icon, DragGhost, LibraryDrag, PaletteDrag, PALETTE_GROUPS};

const ROW_HEIGHT: f32 = 30.0;

// ── Palette ────────────────────────────────────────────────────────────────

pub struct PalettePanel {
    ctx: Ctx,
    search: Entity<InputState>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

dock_panel!(
    PalettePanel,
    "widget-palette",
    rust_i18n::t!("UiEditor.Palette.Title").to_string()
);

impl PalettePanel {
    pub fn new(ctx: Ctx, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(rust_i18n::t!("UiEditor.Palette.Search").to_string())
        });
        let subscriptions = vec![cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })];
        Self {
            ctx,
            search,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn item(&self, kind: Kind, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let info = kind.info();
        let ctx = self.ctx.clone();
        let description = info.description;
        h_flex()
            .id(SharedString::from(format!("palette-{}", kind.key())))
            .h(px(ROW_HEIGHT))
            .w_full()
            .px_2()
            .gap_2()
            .items_center()
            .rounded(theme.radius)
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .child(
                Icon::new(kind_icon(kind))
                    .size(tokens::ICON_BAR)
                    .text_color(theme.info),
            )
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(info.label),
            )
            .tooltip(move |window, cx| ui::tooltip::Tooltip::new(description).build(window, cx))
            .on_click(move |event, _, cx| {
                if event.click_count() >= 2 {
                    ctx.add_node(kind, None, cx);
                }
            })
            .on_drag(PaletteDrag { kind }, move |drag, _, _, cx| {
                cx.new(|_| DragGhost {
                    label: drag.kind.info().label.into(),
                    icon: kind_icon(drag.kind),
                })
            })
    }
}

impl Render for PalettePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let query = self.search.read(cx).value().trim().to_lowercase();

        let mut groups = Vec::new();
        for group in PALETTE_GROUPS {
            let kinds: Vec<Kind> = Kind::ALL
                .into_iter()
                .filter(|k| *k != Kind::Instance && k.info().category == group)
                .filter(|k| {
                    query.is_empty()
                        || k.info().label.to_lowercase().contains(&query)
                        || k.info().description.to_lowercase().contains(&query)
                })
                .collect();
            if kinds.is_empty() {
                continue;
            }
            groups.push(
                v_flex()
                    .w_full()
                    .px_1p5()
                    .pb_2()
                    .gap_0p5()
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child(group_label(group).to_uppercase()),
                    )
                    .children(
                        kinds
                            .into_iter()
                            .map(|k| self.item(k, cx).into_any_element()),
                    ),
            );
        }
        let empty = groups.is_empty();

        v_flex()
            .size_full()
            .bg(theme.sidebar)
            .track_focus(&self.focus_handle)
            .child(chrome::titled_header(
                IconName::Component,
                rust_i18n::t!("UiEditor.Palette.Title").to_string(),
                cx,
            ))
            .child(
                div()
                    .px_2()
                    .py_1p5()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.6))
                    .child(TextInput::new(&self.search).small().cleanable()),
            )
            .child(if empty {
                div()
                    .flex_1()
                    .child(chrome::empty_state(
                        IconName::Search,
                        rust_i18n::t!("UiEditor.Palette.NothingMatches").to_string(),
                        rust_i18n::t!("UiEditor.Palette.NoSuchKind").to_string(),
                        cx,
                    ))
                    .into_any_element()
            } else {
                v_flex()
                    .id("palette-scroll")
                    .flex_1()
                    .min_h_0()
                    .scrollable(ScrollbarAxis::Vertical)
                    .py_1()
                    .children(groups)
                    .into_any_element()
            })
            .child(
                div()
                    .px_3()
                    .py_1p5()
                    .border_t_1()
                    .border_color(theme.border.opacity(0.6))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(rust_i18n::t!("UiEditor.Palette.Hint").to_string()),
            )
    }
}

/// The shown name of a palette group (the group itself matches a kind's category).
fn group_label(group: &str) -> String {
    let key = match group {
        "Common" => "UiEditor.Group.Common",
        "Input" => "UiEditor.Group.Input",
        "Display" => "UiEditor.Group.Display",
        "Layout" => "UiEditor.Group.Layout",
        "Special" => "UiEditor.Group.Special",
        other => return other.to_string(),
    };
    rust_i18n::t!(key).to_string()
}

// ── Library ────────────────────────────────────────────────────────────────

pub struct LibraryPanel {
    ctx: Ctx,
    search: Entity<InputState>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

dock_panel!(
    LibraryPanel,
    "widget-library",
    rust_i18n::t!("UiEditor.Library.Title").to_string()
);

impl LibraryPanel {
    pub fn new(ctx: Ctx, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(rust_i18n::t!("UiEditor.Library.Search").to_string())
        });
        let subscriptions = vec![
            cx.observe(&ctx.lib, |_, _, cx| cx.notify()),
            cx.observe(&ctx.doc, |_, _, cx| cx.notify()),
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            ctx,
            search,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }
}

impl Render for LibraryPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let library = self.ctx.lib.read(cx).library();
        let scanning = self.ctx.lib.read(cx).is_scanning();
        let this_id = self.ctx.widget(cx).id.clone();
        let current = self.ctx.library_now(cx);
        let usage = library.usage_counts();
        let query = self.search.read(cx).value().trim().to_lowercase();

        let entries: Vec<_> = library
            .entries()
            .into_iter()
            .filter(|e| query.is_empty() || e.name.to_lowercase().contains(&query))
            .collect();
        let conflicts = library.conflicts().len();
        let needs_id: Vec<std::path::PathBuf> = library
            .problems()
            .iter()
            .filter(|p| p.kind == ProblemKind::NoId)
            .map(|p| p.path.clone())
            .collect();
        let root = library.root().to_path_buf();

        let rows: Vec<AnyElement> = entries
            .iter()
            .map(|entry| {
                let id = entry.id.clone();
                let name = entry.name.clone();
                let is_self = entry.id == this_id;
                let cycles = !is_self && would_cycle(&current, &this_id, &entry.id);
                let ambiguous = library.is_ambiguous(&entry.id);
                let blocked = is_self || cycles || ambiguous;
                let used = usage.get(&entry.id).copied().unwrap_or(0);
                let relative = entry
                    .path
                    .strip_prefix(&root)
                    .unwrap_or(&entry.path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let path = entry.path.clone();
                let ctx = self.ctx.clone();
                let (open_path, copy_id) = (entry.path.clone(), entry.id.to_string());
                let tip = if is_self {
                    rust_i18n::t!("UiEditor.Library.IsSelf").to_string()
                } else if cycles {
                    rust_i18n::t!("UiEditor.Library.Cycle").to_string()
                } else if ambiguous {
                    rust_i18n::t!("UiEditor.Library.DuplicateId").to_string()
                } else {
                    rust_i18n::t!("UiEditor.Library.ItemTip", path = relative).to_string()
                };

                h_flex()
                    .id(SharedString::from(format!("library-{}", entry.id)))
                    .w_full()
                    .h(px(ROW_HEIGHT + 4.0))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded(theme.radius)
                    .when(!blocked, |d| {
                        d.cursor_pointer().hover(|s| s.bg(theme.list_hover))
                    })
                    .opacity(if blocked { 0.5 } else { 1.0 })
                    .child(
                        Icon::new(IconName::Component)
                            .size(tokens::ICON_BAR)
                            .text_color(if is_self { theme.warning } else { theme.info }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(relative),
                            ),
                    )
                    .children((used > 0).then(|| Tag::secondary().small().child(format!("{used}"))))
                    .tooltip(move |window, cx| {
                        ui::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .on_click({
                        let id = id.clone();
                        let name = name.clone();
                        move |event, _, cx| {
                            if event.click_count() >= 2 && !blocked {
                                ctx.add_instance(&id, &name, None, cx);
                            }
                        }
                    })
                    .when(!blocked, |d| {
                        let (id, name) = (id.clone(), name.clone());
                        d.on_drag(
                            LibraryDrag {
                                id: id.clone(),
                                name: name.clone(),
                            },
                            move |drag, _, _, cx| {
                                cx.new(|_| DragGhost {
                                    label: drag.name.clone().into(),
                                    icon: IconName::Component,
                                })
                            },
                        )
                    })
                    .context_menu(move |menu, _, _| {
                        let (p, id_text) = (open_path.clone(), copy_id.clone());
                        let _ = &path;
                        menu.menu_handler(
                            rust_i18n::t!("UiEditor.Library.Open").to_string(),
                            move |window, cx| {
                                window.dispatch_action(Box::new(OpenAsset { path: p.clone() }), cx)
                            },
                        )
                        .menu_handler(
                            rust_i18n::t!("UiEditor.Library.CopyId").to_string(),
                            move |_, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(id_text.clone()))
                            },
                        )
                    })
                    .into_any_element()
            })
            .collect();

        let refresh = {
            let lib = self.ctx.lib.clone();
            Button::new("library-refresh")
                .icon(IconName::Refresh)
                .ghost()
                .small()
                .tooltip(rust_i18n::t!("UiEditor.Library.Refresh").to_string())
                .on_click(move |_, _, cx| lib.update(cx, |l, cx| l.refresh(cx)))
        };

        let stamp = (!needs_id.is_empty()).then(|| {
            let lib = self.ctx.lib.clone();
            let paths = needs_id.clone();
            v_flex()
                .w_full()
                .px_3()
                .py_2()
                .gap_1p5()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground.opacity(0.9))
                        .child(
                            rust_i18n::t!("UiEditor.Library.NeedsId", count = paths.len())
                                .to_string(),
                        ),
                )
                .child(
                    Button::new("library-assign-ids")
                        .label(rust_i18n::t!("UiEditor.Library.GiveIds").to_string())
                        .small()
                        .on_click(move |_, _, cx| {
                            // Every file listed is read and rewritten: on the
                            // writer thread, then the library is read again.
                            let paths = paths.clone();
                            ui_common::close_hooks::wait_for_writes_on_quit(cx);
                            let files = paths.clone();
                            let stamped = editor_task_queue::writes::write_to(
                                files,
                                "Give widgets ids",
                                move || {
                                    for p in &paths {
                                        if let Err(error) = crate::library::stamp_file(p) {
                                            tracing::warn!(
                                                "couldn't give {} an id: {error}",
                                                p.display()
                                            );
                                        }
                                    }
                                },
                            );
                            let lib = lib.downgrade();
                            cx.spawn(async move |cx| {
                                // The files left without an id stay listed.
                                let _ = stamped.await;
                                let _ = lib.update(cx, |l, cx| l.refresh(cx));
                            })
                            .detach();
                        }),
                )
        });

        v_flex()
            .size_full()
            .bg(theme.sidebar)
            .track_focus(&self.focus_handle)
            .child(
                chrome::titled_header(
                    IconName::Component,
                    rust_i18n::t!("UiEditor.Library.Title").to_string(),
                    cx,
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .children(scanning.then(|| {
                            Tag::info()
                                .small()
                                .child(rust_i18n::t!("UiEditor.Library.Scanning").to_string())
                        }))
                        .children((conflicts > 0).then(|| {
                            Tag::warning().small().child(
                                rust_i18n::t!("UiEditor.Library.Conflicts", count = conflicts)
                                    .to_string(),
                            )
                        }))
                        .child(refresh),
                ),
            )
            .child(
                div()
                    .px_2()
                    .py_1p5()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.6))
                    .child(TextInput::new(&self.search).small().cleanable()),
            )
            .child(if rows.is_empty() {
                div()
                    .flex_1()
                    .child(chrome::empty_state(
                        IconName::Component,
                        if query.is_empty() {
                            rust_i18n::t!("UiEditor.Library.NoOthers").to_string()
                        } else {
                            rust_i18n::t!("UiEditor.Hierarchy.NothingMatches").to_string()
                        },
                        if query.is_empty() {
                            rust_i18n::t!("UiEditor.Library.CreateMore").to_string()
                        } else {
                            rust_i18n::t!("UiEditor.Hierarchy.NoSuchName").to_string()
                        },
                        cx,
                    ))
                    .into_any_element()
            } else {
                v_flex()
                    .id("library-scroll")
                    .flex_1()
                    .min_h_0()
                    .scrollable(ScrollbarAxis::Vertical)
                    .p_1p5()
                    .gap_0p5()
                    .children(rows)
                    .into_any_element()
            })
            .children(stamp)
    }
}
