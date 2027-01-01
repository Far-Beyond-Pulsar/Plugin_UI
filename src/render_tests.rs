//! Renders the real editor headlessly and drives it with the mouse and the
//! shared commands, drawing after every step. That runs every panel's
//! `render` against real state, which is where re-entrant entity borrows and
//! bad indices would show up.

use std::path::PathBuf;

use gpui::{point, px, Modifiers, MouseButton, TestAppContext, VisualTestContext};
use ui::dock::Panel;

use crate::editor::WidgetEditor;
use crate::model::{Asset, Kind, NodeId, SlotKind, Vec2, WidgetAsset};

fn temp_file(name: &str, content: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ui_editor_render_{}_{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

/// A few frames: docks size themselves over the first couple.
fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }
}

/// A widget with a panel holding a title, and a loose button on the canvas.
fn sample_file(name: &str) -> (PathBuf, NodeId, NodeId) {
    let mut w = WidgetAsset::new();
    let root = w.root.id;
    let mut panel = w.new_node(Kind::Border);
    panel.name = "Panel".into();
    panel.set_prop("background", serde_json::json!("#334455"));
    let panel_id = panel.id;
    w.add(root, None, panel).unwrap();
    w.node_mut(panel_id).unwrap().set_slot(
        SlotKind::Canvas,
        "offsets",
        serde_json::json!([200.0, 150.0, 400.0, 240.0]),
    );
    let mut button = w.new_node(Kind::Button);
    button.name = "Play".into();
    let button_id = button.id;
    w.add(root, None, button).unwrap();
    w.node_mut(button_id).unwrap().set_slot(
        SlotKind::Canvas,
        "offsets",
        serde_json::json!([800.0, 600.0, 160.0, 48.0]),
    );
    (temp_file(name, &w.to_text()), panel_id, button_id)
}

/// The window position of `id`'s centre, from the designer's own view of the world.
fn center_of(
    editor: &gpui::Entity<WidgetEditor>,
    id: NodeId,
    cx: &mut VisualTestContext,
) -> gpui::Point<gpui::Pixels> {
    let designer = editor.read_with(cx, |e, _| e.designer.clone());
    let (bounds, frame) = designer.read_with(cx, |d, _| (d.bounds.get(), d.frame.clone()));
    let frame = frame.expect("the designer has drawn");
    let rect = frame.screen[&id];
    let canvas = editor.read_with(cx, |e, cx| {
        e.ctx
            .view
            .read(cx)
            .to_canvas(Vec2::new(rect.center().x, rect.center().y))
    });
    point(
        bounds.origin.x + px(canvas.x),
        bounds.origin.y + px(canvas.y),
    )
}

#[gpui::test]
fn the_editor_renders_and_a_click_selects_the_widget_under_it(cx: &mut TestAppContext) {
    cx.update(ui::init);
    let (path, panel, button) = sample_file("select.widget");
    let (editor, cx) =
        cx.add_window_view(|window, cx| WidgetEditor::new(path.clone(), None, window, cx));
    draw(cx);
    assert_eq!(
        editor.read_with(cx, |e, cx| e.tab_name(cx)).as_deref(),
        Some("select")
    );

    let at = center_of(&editor, panel, cx);
    cx.simulate_click(at, Modifiers::none());
    draw(cx);
    assert_eq!(
        editor.read_with(cx, |e, cx| e.ctx.selected(cx)),
        vec![panel]
    );

    let at = center_of(&editor, button, cx);
    cx.simulate_click(at, Modifiers::none());
    draw(cx);
    assert_eq!(
        editor.read_with(cx, |e, cx| e.ctx.selected(cx)),
        vec![button]
    );

    // Shift-click adds to the selection.
    let at = center_of(&editor, panel, cx);
    cx.simulate_click(at, Modifiers::shift());
    draw(cx);
    assert_eq!(
        editor.read_with(cx, |e, cx| e.ctx.selected(cx)),
        vec![button, panel]
    );
}

#[gpui::test]
fn dragging_a_widget_moves_it_as_one_undo_step(cx: &mut TestAppContext) {
    cx.update(ui::init);
    let (path, _panel, button) = sample_file("drag.widget");
    let (editor, cx) =
        cx.add_window_view(|window, cx| WidgetEditor::new(path.clone(), None, window, cx));
    draw(cx);

    let offsets = |editor: &gpui::Entity<WidgetEditor>, cx: &mut VisualTestContext| {
        editor.read_with(cx, |e, cx| {
            e.ctx
                .widget(cx)
                .node(button)
                .unwrap()
                .slot_view(SlotKind::Canvas)
                .quad("offsets")
        })
    };
    let before = offsets(&editor, cx);
    let scale = editor.read_with(cx, |e, cx| e.ctx.view.read(cx).scale());

    let start = center_of(&editor, button, cx);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    // Move in several steps, as a real drag does, with no snapping to confuse the arithmetic.
    editor.update(cx, |e, cx| e.ctx.view.update(cx, |v, _| v.snap = false));
    for step in 1..=5 {
        cx.simulate_mouse_move(
            point(
                start.x + px(20.0 * step as f32),
                start.y + px(10.0 * step as f32),
            ),
            MouseButton::Left,
            Modifiers::none(),
        );
        draw(cx);
    }
    cx.simulate_mouse_up(
        point(start.x + px(100.0), start.y + px(50.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    draw(cx);

    let after = offsets(&editor, cx);
    assert!(
        (after[0] - before[0] - 100.0 / scale).abs() < 0.6,
        "{before:?} -> {after:?} at scale {scale}"
    );
    assert!((after[1] - before[1] - 50.0 / scale).abs() < 0.6);
    assert_eq!(
        (after[2], after[3]),
        (before[2], before[3]),
        "moving doesn't resize"
    );

    // The whole drag is one step.
    editor.update(cx, |e, cx| e.ctx.doc.update(cx, |d, cx| d.undo(cx)));
    draw(cx);
    assert_eq!(offsets(&editor, cx), before, "one undo puts it back");
    editor.update(cx, |e, cx| e.ctx.doc.update(cx, |d, cx| d.redo(cx)));
    draw(cx);
    assert_eq!(offsets(&editor, cx), after);
}

#[gpui::test]
fn commands_edit_the_widget_and_every_state_renders(cx: &mut TestAppContext) {
    cx.update(ui::init);
    let (path, panel, button) = sample_file("commands.widget");
    let (editor, cx) =
        cx.add_window_view(|window, cx| WidgetEditor::new(path.clone(), None, window, cx));
    draw(cx);
    let ctx = editor.read_with(cx, |e, _| e.ctx.clone());
    let count =
        |cx: &mut VisualTestContext| editor.read_with(cx, |e, cx| e.ctx.widget(cx).root.count());
    let start = count(cx);

    // Add every kind of widget, then take them all away again with undo.
    for kind in Kind::ALL {
        if kind == Kind::Instance {
            continue;
        }
        cx.update(|_, cx| {
            ctx.add_node(kind, None, cx);
        });
        draw(cx);
    }
    assert!(
        count(cx) > start + Kind::ALL.len() - 2,
        "every kind was added"
    );

    // Select things and exercise structure commands.
    cx.update(|_, cx| {
        ctx.select(vec![panel], cx);
        ctx.wrap_selected(Kind::Overlay, cx);
    });
    draw(cx);
    cx.update(|_, cx| ctx.unwrap_selected(cx));
    draw(cx);
    cx.update(|_, cx| {
        ctx.select(vec![button], cx);
        ctx.duplicate_selected(cx);
    });
    draw(cx);
    cx.update(|_, cx| {
        ctx.copy_selected(cx);
        ctx.paste(cx);
        ctx.delete_selected(cx);
    });
    draw(cx);
    cx.update(|_, cx| ctx.select_all(cx));
    draw(cx);
    cx.update(|_, cx| ctx.nudge_selected(Vec2::new(5.0, 5.0), cx));
    draw(cx);

    // Undo everything: each intermediate state must render, and the file is clean again.
    for _ in 0..200 {
        let can = editor.read_with(cx, |e, cx| e.ctx.doc.read(cx).can_undo());
        if !can {
            break;
        }
        editor.update(cx, |e, cx| e.ctx.doc.update(cx, |d, cx| d.undo(cx)));
        draw(cx);
    }
    assert_eq!(count(cx), start);
    assert!(!editor.read_with(cx, |e, cx| e.tab_unsaved(cx)));
}

#[gpui::test]
fn a_file_without_an_id_gets_one_on_open(cx: &mut TestAppContext) {
    cx.update(ui::init);
    let path = temp_file("fresh.widget", "");
    let (editor, cx) =
        cx.add_window_view(|window, cx| WidgetEditor::new(path.clone(), None, window, cx));
    draw(cx);
    let id = editor.read_with(cx, |e, cx| e.ctx.widget(cx).id.clone());
    let on_disk = WidgetAsset::peek_id(&std::fs::read_to_string(&path).unwrap());
    assert_eq!(on_disk, Some(id));
    assert!(!editor.read_with(cx, |e, cx| e.tab_unsaved(cx)));
}

#[gpui::test]
fn nested_widgets_parameters_and_details_render_for_every_kind(cx: &mut TestAppContext) {
    use crate::model::{Arg, ValueClass};
    cx.update(ui::init);
    let dir = std::env::temp_dir().join(format!("ui_editor_nested_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Pulsar.toml"), "").unwrap();

    // A card with a title parameter and a body slot.
    let mut card = WidgetAsset::new();
    let root = card.root.id;
    let mut title = card.new_node(Kind::Text);
    title.name = "Title".into();
    let title_id = title.id;
    card.add(root, None, title).unwrap();
    let mut slot = card.new_node(Kind::NamedSlot);
    slot.name = "Body".into();
    let sid = slot.id;
    card.add(root, None, slot).unwrap();
    card.node_mut(sid).unwrap().set_slot(
        SlotKind::Canvas,
        "offsets",
        serde_json::json!([0.0, 40.0, 200.0, 100.0]),
    );
    let param = card.add_parameter("Heading", ValueClass::Text);
    card.link_parameter(param, title_id, "text").unwrap();
    std::fs::write(dir.join("Card.widget"), card.to_text()).unwrap();

    // A menu that uses it twice.
    let mut menu = WidgetAsset::new();
    let root = menu.root.id;
    let mut first = menu.new_instance(card.id.clone(), "Card");
    first
        .instance
        .as_mut()
        .unwrap()
        .overrides
        .insert(param, Arg::Value(serde_json::json!("Sword")));
    let first_id = first.id;
    menu.add(root, None, first).unwrap();
    menu.node_mut(first_id).unwrap().set_slot(
        SlotKind::Canvas,
        "offsets",
        serde_json::json!([50.0, 50.0, 250.0, 150.0]),
    );
    let mut filler = menu.new_node(Kind::Button);
    filler.for_slot = Some("Body".into());
    let filler_id = filler.id;
    menu.add(first_id, None, filler).unwrap();
    let menu_path = dir.join("Menu.widget");
    std::fs::write(&menu_path, menu.to_text()).unwrap();

    let (editor, cx) =
        cx.add_window_view(|window, cx| WidgetEditor::new(menu_path.clone(), None, window, cx));
    draw(cx);
    let ctx = editor.read_with(cx, |e, _| e.ctx.clone());
    // The library also holds the plugin's example widgets, which are part of
    // every project (under `plugins/`), so it is asked for these two.
    let library = ctx.lib.read_with(cx, |l, _| l.library());
    for (id, file) in [(&card.id, "Card.widget"), (&menu.id, "Menu.widget")] {
        assert_eq!(
            library.path_of(id),
            Some(dir.join(file).as_path()),
            "both widgets are found by id"
        );
    }

    // Select the instance and its slot content, then one of every kind.
    for id in [first_id, filler_id] {
        cx.update(|_, cx| ctx.select(vec![id], cx));
        draw(cx);
    }
    for kind in Kind::ALL {
        if kind == Kind::Instance {
            continue;
        }
        let id = cx
            .update(|_, cx| ctx.add_node(kind, None, cx))
            .expect("added");
        cx.update(|_, cx| ctx.select(vec![id], cx));
        draw(cx);
    }
    // Make a parameter from a property, then drive it.
    let text = cx
        .update(|_, cx| ctx.add_node(Kind::Text, None, cx))
        .unwrap();
    let made = cx.update(|_, cx| ctx.parameterize(text, "text", cx));
    draw(cx);
    assert!(made.is_some());
    cx.update(|_, cx| ctx.select(Vec::new(), cx));
    draw(cx);

    // Moving the file keeps the reference good. The move goes through the
    // engine's filesystem, as the editor's does, which keeps the project file
    // index the library reads current.
    std::fs::create_dir_all(dir.join("moved")).unwrap();
    engine_fs::virtual_fs::rename(&dir.join("Card.widget"), &dir.join("moved/Renamed.widget"))
        .unwrap();
    ctx.lib.update(cx, |l, cx| l.refresh(cx));
    draw(cx);
    let library = ctx.lib.read_with(cx, |l, _| l.library());
    assert!(library.entry(&card.id).is_some());
    assert_eq!(library.entry(&card.id).unwrap().name, "Renamed");
    std::fs::remove_dir_all(&dir).ok();
}

#[gpui::test]
fn several_widgets_can_be_added_to_a_horizontal_box(cx: &mut TestAppContext) {
    cx.update(ui::init);
    let path = temp_file("hbox.widget", "");
    let (editor, cx) =
        cx.add_window_view(|window, cx| WidgetEditor::new(path.clone(), None, window, cx));
    draw(cx);
    let ctx = editor.read_with(cx, |e, _| e.ctx.clone());
    let hbox = cx
        .update(|_, cx| ctx.add_node(Kind::HorizontalBox, None, cx))
        .unwrap();
    draw(cx);
    // Keep adding with no explicit target, as the double-click on the palette does.
    for kind in [
        Kind::Text,
        Kind::Button,
        Kind::Border,
        Kind::Image,
        Kind::Slider,
    ] {
        cx.update(|_, cx| ctx.select(vec![hbox], cx));
        cx.update(|_, cx| ctx.add_node(kind, None, cx));
        draw(cx);
    }
    // And with the previous addition still selected.
    for kind in [Kind::Text, Kind::Border, Kind::Text] {
        cx.update(|_, cx| ctx.add_node(kind, None, cx));
        draw(cx);
    }
    let n = editor.read_with(cx, |e, cx| {
        e.ctx.widget(cx).node(hbox).unwrap().children.len()
    });
    assert_eq!(n, 8, "every addition lands in the box");
}

#[gpui::test]
fn reverting_unsaved_edits_asks_first(cx: &mut TestAppContext) {
    cx.update(ui::init);
    let (path, _, _) = sample_file("revert_asks.widget");
    let (editor, cx) =
        cx.add_window_view(|window, cx| WidgetEditor::new(path.clone(), None, window, cx));
    draw(cx);
    let (doc, confirm) = editor.read_with(cx, |e, _| (e.ctx.doc.clone(), e.confirm.clone()));
    // An unreadable or unchanged file asks nothing; starting over is a change.
    doc.update(cx, |d, cx| d.start_fresh(cx));
    cx.update(|window, cx| doc.update(cx, |d, cx| d.request_revert(&confirm, window, cx)));
    draw(cx);
    assert!(cx.update(|_, cx| confirm.is_open(cx)));
    assert!(doc.read_with(cx, |d, _| d.is_dirty()));

    cx.simulate_keystrokes("enter");
    draw(cx);
    assert!(!doc.read_with(cx, |d, _| d.is_dirty()));
}

/// The editor with an animation open at half a second.
fn animating<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (
    gpui::Entity<WidgetEditor>,
    NodeId,
    &'a mut VisualTestContext,
) {
    cx.update(ui::init);
    let (path, _, button) = sample_file(name);
    let text = std::fs::read_to_string(&path).unwrap();
    let mut w = WidgetAsset::parse(&text).unwrap().0;
    let id = w.add_animation("Show");
    std::fs::write(&path, w.to_text()).unwrap();
    let (editor, cx) = cx.add_window_view(|window, cx| WidgetEditor::new(path, None, window, cx));
    draw(cx);
    editor.update(cx, |e, cx| {
        e.ctx.motion.update(cx, |m, cx| {
            m.choose(id);
            m.seek(0.5, 1.0);
            cx.notify();
        })
    });
    draw(cx);
    (editor, button, cx)
}

fn left_of(asset: &WidgetAsset, id: NodeId) -> f32 {
    let node = asset.node(id).unwrap();
    node.slot_view(SlotKind::Canvas).quad("offsets")[0]
}

#[gpui::test]
fn dragging_with_auto_key_sets_keys_and_leaves_the_widget_as_it_was(cx: &mut TestAppContext) {
    let (editor, button, cx) = animating("autokey.widget", cx);
    editor.update(cx, |e, cx| {
        e.ctx.motion.update(cx, |m, _| m.auto_key = true)
    });
    let from = center_of(&editor, button, cx);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for step in 1..=4 {
        let to = point(from.x - px(10.0 * step as f32), from.y);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        draw(cx);
    }
    let end = point(from.x - px(40.0), from.y);
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    draw(cx);

    editor.read_with(cx, |e, cx| {
        let widget = e.ctx.widget(cx);
        assert_eq!(left_of(widget, button), 800.0, "the widget at rest");
        let tracks = &widget.animations[0].tracks;
        let times: Vec<_> = tracks[0].keys.iter().map(|k| k.t).collect();
        assert_eq!(times, [0, 24_000], "where it was, and where it was dragged");
        // The canvas shows the key, and so does Details.
        let posed = widget.posed(&widget.animations[0], 24_000);
        let drawn = e.ctx.frame().unwrap().layout[&button].x;
        assert!(left_of(&posed, button) < 790.0);
        assert!((drawn - left_of(&posed, button)).abs() < 0.5);
        // At rest again, everything shows the widget itself.
        assert!(e.ctx.keying(cx).is_some());
    });
    editor.update(cx, |e, cx| e.ctx.doc.update(cx, |d, cx| d.undo(cx)));
    draw(cx);
    editor.read_with(cx, |e, cx| {
        let tracks = &e.ctx.widget(cx).animations[0].tracks;
        assert!(tracks.is_empty(), "the drag is one undo step");
    });
}

#[gpui::test]
fn an_edit_keys_only_what_is_animated_without_auto_key(cx: &mut TestAppContext) {
    let (editor, button, cx) = animating("keyed.widget", cx);
    let shown = |e: &WidgetEditor, prop: &str, cx: &gpui::App| {
        let (node, prop) = (button, prop.to_string());
        let target = crate::model::TrackTarget::Prop { node, prop };
        (
            e.ctx.shown(&target, cx).unwrap(),
            e.ctx.widget(cx).target_value(&target).unwrap(),
        )
    };
    editor.update(cx, |e, cx| {
        e.ctx.select(vec![button], cx);
        let targets = e.ctx.selected_props("opacity", cx);
        e.ctx.key_targets(&targets, cx);
        e.ctx.set_prop("opacity", serde_json::json!(0.25), cx);
        e.ctx.set_prop("angle", serde_json::json!(30.0), cx);
    });
    draw(cx);
    editor.update(cx, |e, cx| {
        let widget = e.ctx.widget(cx);
        assert_eq!(widget.animations[0].tracks.len(), 1);
        assert_eq!(shown(e, "opacity", cx), (0.25.into(), 1.0.into()));
        assert_eq!(shown(e, "angle", cx), (30.0.into(), 30.0.into()));
        e.ctx.motion.update(cx, |m, cx| {
            m.rest();
            cx.notify();
        });
        assert_eq!(shown(e, "opacity", cx), (1.0.into(), 1.0.into()));
    });
    draw(cx);
}

/// Shows the timeline alone, as tall and wide as a dock.
struct Alone(gpui::Entity<crate::editor::timeline::TimelinePanel>);

impl gpui::Render for Alone {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _};
        gpui::div().w(px(1400.0)).h(px(300.0)).child(self.0.clone())
    }
}

#[gpui::test]
fn the_timeline_draws_drags_and_plays(cx: &mut TestAppContext) {
    let (editor, button, cx) = animating("timeline.widget", cx);
    let timeline = editor.read_with(cx, |e, _| e.timeline.clone());
    editor.update(cx, |e, cx| {
        e.ctx.select(vec![button], cx);
        let targets = e.ctx.selected_props("opacity", cx);
        e.ctx.key_targets(&targets, cx);
    });
    let (_, cx) = cx.add_window_view(|_, _| Alone(timeline.clone()));
    draw(cx);
    let times = |cx: &mut VisualTestContext| -> Vec<i64> {
        editor.read_with(cx, |e, cx| {
            let tracks = e.ctx.widget(cx).animations[0].tracks.iter();
            tracks.flat_map(|t| &t.keys).map(|k| k.t).collect()
        })
    };
    assert_eq!(times(cx), [24_000]);
    let (at, pps) = timeline.read_with(cx, |t, cx| t.key_on_screen(cx).unwrap());
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    for x in [0.05, 0.1] {
        let to = point(at.x + px(pps * x), at.y);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        draw(cx);
    }
    let to = point(at.x + px(pps * 0.1), at.y);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    draw(cx);
    assert_eq!(times(cx), [28_800], "on the frame a tenth of a second on");
    editor.update(cx, |e, cx| e.ctx.doc.update(cx, |d, cx| d.undo(cx)));
    assert_eq!(times(cx), [24_000]);

    cx.simulate_keystrokes("k m space");
    draw(cx);
    editor.read_with(cx, |e, cx| {
        assert_eq!(e.ctx.widget(cx).animations[0].markers.len(), 1);
        assert!(e.ctx.motion.read(cx).clock.playing);
    });
    cx.simulate_keystrokes("space delete");
    draw(cx);
    editor.read_with(cx, |e, cx| {
        assert!(e.ctx.widget(cx).animations[0].markers.is_empty());
        assert!(!e.ctx.motion.read(cx).clock.playing);
    });
}

#[gpui::test]
fn a_track_moves_the_letters_one_after_another(cx: &mut TestAppContext) {
    use crate::parts::{Each, Order, Part};
    let (editor, button, cx) = animating("letters.widget", cx);
    let title = editor.update(cx, |e, cx| {
        let made = e.ctx.doc.update(cx, |d, cx| {
            let mut made = None;
            d.edit("UiEditor.Edit.ChangeProperty", None, cx, |w| {
                let mut node = w.new_node(Kind::Text);
                node.set_prop("text", serde_json::json!("Two words,\nthen a line 🚀"));
                made = Some(node.id);
                w.add(w.root.id, None, node).unwrap();
            });
            made.unwrap()
        });
        e.ctx.select(vec![made], cx);
        let mut targets = e.ctx.selected_props("translate", cx);
        targets.extend(e.ctx.selected_props("opacity", cx));
        targets.extend(e.ctx.selected_props("color", cx));
        e.ctx.key_targets(&targets, cx);
        let widget = e.ctx.widget(cx);
        assert_eq!(targets.len(), 3);
        assert!(targets.iter().all(|t| widget.parts_of(t).len() == 3));
        assert!(widget
            .parts_of(&e.ctx.selected_props("font_size", cx)[0])
            .is_empty());
        made
    });
    assert_ne!(title, button);
    draw(cx);
    for part in [Part::Letter, Part::Word, Part::Line] {
        editor.update(cx, |e, cx| {
            e.ctx
                .edit_animation("UiEditor.Edit.TrackParts", None, cx, |a| {
                    for track in &mut a.tracks {
                        track.each = Some(Each {
                            part,
                            delay: 4_800,
                            order: Order::Random,
                            spread: true,
                        });
                    }
                });
            // One track's keys, as a click on its name selects them: the bar
            // then has its parts.
            let keys = &e.ctx.widget(cx).animations[0].tracks[0].keys;
            let keys = keys.iter().map(|k| k.id).collect();
            e.ctx.motion.update(cx, |m, cx| {
                m.selected = keys;
                m.seek(0.1, 1.0);
                cx.notify();
            });
        });
        draw(cx);
    }
    let timeline = editor.read_with(cx, |e, _| e.timeline.clone());
    let (_, cx) = cx.add_window_view(|_, _| Alone(timeline));
    draw(cx);
    editor.update(cx, |e, cx| e.ctx.doc.update(cx, |d, cx| d.undo(cx)));
    editor.read_with(cx, |e, cx| {
        let each = e.ctx.widget(cx).animations[0].tracks[0].each.unwrap();
        assert_eq!(each.part, Part::Word, "each choice is an undo step");
    });
}

/// Drag with the left button from one widget position to another, given in the
/// designer's own space.
fn drag(
    editor: &gpui::Entity<WidgetEditor>,
    from: Vec2,
    to: Vec2,
    modifiers: Modifiers,
    cx: &mut VisualTestContext,
) {
    let (from, to) = (window_point(editor, from, cx), window_point(editor, to, cx));
    cx.simulate_mouse_down(from, MouseButton::Left, modifiers);
    draw(cx);
    let half = point((from.x + to.x) * 0.5, (from.y + to.y) * 0.5);
    for at in [half, to] {
        cx.simulate_mouse_move(at, MouseButton::Left, modifiers);
        draw(cx);
    }
    cx.simulate_mouse_up(to, MouseButton::Left, modifiers);
    draw(cx);
}

fn window_point(
    editor: &gpui::Entity<WidgetEditor>,
    p: Vec2,
    cx: &mut VisualTestContext,
) -> gpui::Point<gpui::Pixels> {
    let designer = editor.read_with(cx, |e, _| e.designer.clone());
    let origin = designer.read_with(cx, |d, _| d.bounds.get().origin);
    let canvas = editor.read_with(cx, |e, cx| e.ctx.view.read(cx).to_canvas(p));
    point(origin.x + px(canvas.x), origin.y + px(canvas.y))
}

#[gpui::test]
fn the_points_of_a_path_are_edited_on_the_canvas(cx: &mut TestAppContext) {
    use crate::path::{AnchorId, Path};
    cx.update(ui::init);
    let mut w = WidgetAsset::new();
    let root = w.root.id;
    let mut line = w.new_node(Kind::Path);
    line.set_prop("path", serde_json::json!("M 0 0 L 200 0 L 200 200"));
    let id = line.id;
    w.add(root, None, line).unwrap();
    let offsets = serde_json::json!([800.0, 400.0, 200.0, 200.0]);
    let node = w.node_mut(id).unwrap();
    node.set_slot(SlotKind::Canvas, "offsets", offsets);
    let file = temp_file("path.widget", &w.to_text());
    let (editor, cx) = cx.add_window_view(|window, cx| WidgetEditor::new(file, None, window, cx));
    draw(cx);
    let ctx = editor.read_with(cx, |e, _| e.ctx.clone());
    cx.update(|_, cx| {
        ctx.view.update(cx, |v, _| v.snap = false);
        ctx.select(vec![id], cx);
    });
    draw(cx);
    let written = |cx: &mut VisualTestContext| {
        editor.read_with(cx, |e, cx| {
            e.ctx.widget(cx).node(id).unwrap().view().text("path")
        })
    };
    // Where an anchor is on the canvas of the widget.
    let shown = |anchor: usize, cx: &mut VisualTestContext| {
        let frame = editor.read_with(cx, |e, cx| e.designer.read(cx).frame.clone());
        let mut at = None;
        frame.unwrap().tree.walk(&mut |n| {
            if n.owner == id {
                let id = AnchorId { contour: 0, anchor };
                at = crate::path::placed(n).anchor(id).map(|a| a.at);
            }
        });
        at.unwrap()
    };
    let near = |a: Vec2, b: Vec2| (a.x - b.x).abs() < 1.0 && (a.y - b.y).abs() < 1.0;
    let undo = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| ctx.doc.update(cx, |d, cx| d.undo(cx)));
        draw(cx);
    };
    let start = written(cx);

    // The whole line shows under the points where only a part of it is drawn.
    let pieces = |cx: &mut VisualTestContext| {
        editor.read_with(cx, |e, cx| {
            let designer = e.designer.read(cx);
            let frame = designer.frame.as_ref().unwrap();
            designer
                .drawn_path(frame, cx)
                .unwrap()
                .marks(None)
                .line
                .len()
        })
    };
    assert_eq!(pieces(cx), 0);
    cx.update(|_, cx| ctx.set_prop("trim_end", serde_json::json!(0.25), cx));
    draw(cx);
    assert_eq!(pieces(cx), 2);
    undo(cx);

    // An anchor on the corner of the box moves; the widget is not resized.
    drag(
        &editor,
        Vec2::new(800.0, 400.0),
        Vec2::new(740.0, 360.0),
        Modifiers::none(),
        cx,
    );
    assert!(
        near(shown(0, cx), Vec2::new(740.0, 360.0)),
        "{}",
        written(cx)
    );
    assert!(near(shown(1, cx), Vec2::new(1000.0, 400.0)));
    undo(cx);
    assert_eq!(written(cx), start, "one step");

    // The command key bends the path there.
    let secondary = Modifiers::secondary_key();
    drag(
        &editor,
        Vec2::new(1000.0, 400.0),
        Vec2::new(1000.0, 480.0),
        secondary,
        cx,
    );
    assert!(written(cx).contains('C'), "{}", written(cx));
    // Its control point is there to drag, and Escape gives the drag up.
    let bent = written(cx);
    let handle = window_point(&editor, Vec2::new(1000.0, 480.0), cx);
    cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
    let away = point(handle.x + px(40.0), handle.y);
    cx.simulate_mouse_move(away, MouseButton::Left, Modifiers::none());
    draw(cx);
    assert_ne!(written(cx), bent);
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(written(cx), bent);
    cx.simulate_mouse_up(away, MouseButton::Left, Modifiers::none());
    undo(cx);
    assert_eq!(written(cx), start);

    // A double click adds a point, which Delete takes out again.
    let position = window_point(&editor, Vec2::new(900.0, 400.0), cx);
    cx.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
    draw(cx);
    let anchors = |cx: &mut VisualTestContext| {
        let path = Path::parse(&written(cx)).unwrap();
        path.contours[0].anchors.len()
    };
    assert_eq!(anchors(cx), 4);
    cx.simulate_keystrokes("delete");
    draw(cx);
    assert_eq!(written(cx), start);
    // An Alt click takes one out too, down to a line of two points.
    for _ in 0..2 {
        let first = shown(0, cx);
        let at = window_point(&editor, first, cx);
        cx.simulate_click(at, Modifiers::alt());
        draw(cx);
    }
    assert_eq!(anchors(cx), 2);
    undo(cx);
    assert_eq!(written(cx), start);

    // A drawing that fills its box takes the box along: the rest stays put.
    cx.update(|_, cx| {
        ctx.set_prop("fit", serde_json::json!("fill"), cx);
        ctx.doc.update(cx, |d, cx| {
            d.edit("UiEditor.Edit.Resize", None, cx, |w| {
                let wide = serde_json::json!([800.0, 400.0, 400.0, 200.0]);
                let node = w.node_mut(id).unwrap();
                node.set_slot(SlotKind::Canvas, "offsets", wide);
            })
        });
    });
    draw(cx);
    let (corner, end) = (shown(1, cx), shown(2, cx));
    assert!(near(corner, Vec2::new(1200.0, 400.0)));
    drag(
        &editor,
        Vec2::new(800.0, 400.0),
        Vec2::new(700.0, 350.0),
        Modifiers::none(),
        cx,
    );
    assert!(near(shown(0, cx), Vec2::new(700.0, 350.0)));
    assert!(near(shown(1, cx), corner) && near(shown(2, cx), end));
}

#[gpui::test]
fn saving_a_widget_looks_through_the_library_again(cx: &mut TestAppContext) {
    cx.update(ui::init);
    let (path, _panel, _button) = sample_file("saved.widget");
    let (editor, cx) =
        cx.add_window_view(|window, cx| WidgetEditor::new(path.clone(), None, window, cx));
    draw(cx);
    let revision =
        |cx: &mut VisualTestContext| editor.read_with(cx, |e, cx| e.ctx.lib.read(cx).revision());
    let before = revision(cx);
    editor.update(cx, |e, cx| {
        e.ctx.doc.update(cx, |doc, cx| doc.save(cx));
    });
    // The file is written, and the library read, on other threads.
    for _ in 0..500 {
        draw(cx);
        if revision(cx) > before {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the library was not looked through again");
}

/// `editor_undo` and `editor_redo` step a widget through what it hands over.
#[gpui::test]
fn the_handed_over_undo_steps_the_widget_and_says_when_there_is_nothing(cx: &mut TestAppContext) {
    use plugin_editor_api::{EditorUndo, UndoStep};

    cx.update(ui::init);
    let (path, _panel, button) = sample_file("hand_over.widget");
    let (editor, cx) =
        cx.add_window_view(|window, cx| WidgetEditor::new(path.clone(), None, window, cx));
    draw(cx);
    let hand_over = crate::editor::hand_over::HandOver {
        editor: editor.downgrade(),
    };
    let first = cx.update(|_, cx| hand_over.state(cx)).unwrap();
    assert_eq!((&first.undo, &first.redo), (&None, &None));
    let nothing = cx.update(|window, cx| hand_over.step(UndoStep::Undo, window, cx));
    assert!(nothing.is_err());

    let doc = editor.read_with(cx, |e, _| e.ctx.doc.clone());
    doc.update(cx, |doc, cx| {
        doc.edit("UiEditor.Edit.ChangeLayout", None, cx, |widget| {
            widget.node_mut(button).unwrap().name = "Start".into();
        })
    });
    let name = |cx: &mut VisualTestContext| {
        doc.read_with(cx, |d, _| d.asset().node(button).unwrap().name.clone())
    };
    let edited = cx.update(|_, cx| hand_over.state(cx)).unwrap();
    assert!(edited.undo.is_some() && edited.revision != first.revision);

    cx.update(|window, cx| hand_over.step(UndoStep::Undo, window, cx))
        .unwrap();
    assert_eq!(name(cx), "Play");
    let undone = cx.update(|_, cx| hand_over.state(cx)).unwrap();
    assert!(undone.redo.is_some() && undone.revision != edited.revision);
    cx.update(|window, cx| hand_over.step(UndoStep::Redo, window, cx))
        .unwrap();
    assert_eq!(name(cx), "Start");
}
