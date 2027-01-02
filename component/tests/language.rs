//! A game's widgets and subtitles in the player's language.

#![expect(clippy::disallowed_methods)]

mod common;

use common::*;
use glam::DVec3;
use pulsar_localization::{Files, Localization};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::presentation;
use serde_json::json;
use std::sync::{Arc, Once};
use widget_asset::model::WidgetAsset;
use widget_asset::model::schema::{Kind, ValueClass};
use widget_asset::resolve::ResolvedNode;
use widget_component::WidgetComponent;
use widget_component::runtime::{WidgetRuntime, ensure_runtime};

const VIEW: [u32; 2] = [1280, 720];

/// `world` in a game that has German.
fn german(world: &World) -> Arc<Localization> {
    // Once: another test may be reading it.
    static WRITTEN: Once = Once::new();
    WRITTEN.call_once(|| {
        let folder = project().join("localization");
        std::fs::create_dir_all(&folder).expect("folder");
        let texts = json!({
            "Pause": "Anhalten", "0": "Null", "Lives": "Leben", "Sound": "Ton",
            "Your name": "Dein Name", "Easy": "Leicht", "Hard": "Schwer",
            "Hello there": "Hallo", "Ada": "ADA",
        });
        std::fs::write(folder.join("de.json"), texts.to_string()).expect("file");
    });
    let localization = pulsar_localization::of(world);
    localization.install(Files::of(project()), "en", ["de"]);
    localization
}

fn frame(runtime: &WidgetRuntime, world: &World) -> Arc<helio_ui_api::UiFrame> {
    let mut scene = runtime.lock();
    scene.sync(world);
    scene
        .frame(VIEW, DVec3::ZERO, None, &no_images)
        .expect("a frame")
}

/// Every `prop` of a node of `kind` in the widget on `entity`, as shown.
fn shown(runtime: &WidgetRuntime, entity: Entity, kind: Kind, prop: &str) -> Vec<String> {
    fn collect(node: &ResolvedNode, kind: Kind, prop: &str, out: &mut Vec<String>) {
        if node.kind == kind {
            out.push(node.view().text(prop).to_string());
        }
        for child in &node.children {
            collect(child, kind, prop, out);
        }
    }
    let scene = runtime.lock();
    let mut out = Vec::new();
    let tree = &scene.screen_views[&VIEW].items[&entity].tree;
    collect(tree, kind, prop, &mut out);
    out
}

fn set_text(world: &mut World, entity: Entity, name: &str, value: &str) {
    WidgetComponent::set_parameter(world, entity, name, ValueClass::Text, json!(value))
        .expect("set");
}

#[test]
fn a_widget_shows_its_words_and_a_scripts_in_the_language_and_follows_a_change() {
    let mut world = World::new();
    let path = write("hud_language.widget", &hud());
    let hud = spawn(&mut world, &path, [0.0; 3]);
    let localization = german(&world);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    frame(&runtime, &world);
    let texts = |runtime: &WidgetRuntime| shown(runtime, hud, Kind::Text, "text");
    assert_eq!(texts(&runtime), ["Coin Town", "Null", "Anhalten"]);

    // A script's text is translated, in place, and read back as it was set.
    set_text(&mut world, hud, "score", "Lives");
    let before = frame(&runtime, &world);
    assert_eq!(texts(&runtime), ["Coin Town", "Leben", "Anhalten"]);
    assert_eq!(runtime.lock().stats.resolves, 1);
    let component = world.get::<WidgetComponent>(hud).expect("component");
    let read = component.parameter_value("score", ValueClass::Text);
    assert_eq!(read, json!("Lives"));
    assert!(Arc::ptr_eq(&before, &frame(&runtime, &world)), "at rest");

    localization.set("en").expect("the source language");
    let after = frame(&runtime, &world);
    assert_eq!(texts(&runtime), ["Coin Town", "Lives", "Pause"]);
    assert!(after.screen.batches[0].revision != before.screen.batches[0].revision);
    assert_eq!(runtime.lock().stats.resolves, 2, "once for the change");
    assert!(Arc::ptr_eq(&after, &frame(&runtime, &world)), "at rest");
}

#[test]
fn hints_labels_and_options_are_translated_and_what_a_player_wrote_is_not() {
    let mut widget = WidgetAsset::new();
    let root = widget.root.id;
    let slot = [10.0, 10.0, 200.0, 30.0];
    let sound = add(&mut widget, root, Kind::CheckBox, "Sound", slot);
    set(&mut widget, sound, "label", json!("Sound"));
    let name = add(&mut widget, root, Kind::TextInput, "Name", slot);
    set(&mut widget, name, "text", json!("Pause"));
    set(&mut widget, name, "hint", json!("Your name"));
    let level = add(&mut widget, root, Kind::ComboBox, "Level", slot);
    set(&mut widget, level, "options", json!("Easy\nNormal\nHard"));
    let player = add(&mut widget, root, Kind::Text, "Player", slot);
    set(&mut widget, player, "text", json!("Pause"));
    let translate = widget.add_parameter("translate", ValueClass::Bool);
    widget
        .link_parameter(translate, player, "localize")
        .expect("linked");
    widget.adopt_value(translate, json!(false));

    let mut world = World::new();
    let path = write("menu_language.widget", &widget);
    let menu = spawn(&mut world, &path, [0.0; 3]);
    german(&world);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    frame(&runtime, &world);
    let of = |kind, prop| shown(&runtime, menu, kind, prop);
    assert_eq!(of(Kind::CheckBox, "label"), ["Ton"]);
    assert_eq!(of(Kind::TextInput, "hint"), ["Dein Name"]);
    assert_eq!(of(Kind::TextInput, "text"), ["Pause"], "typed");
    assert_eq!(
        of(Kind::ComboBox, "options"),
        ["Leicht\nNormal\nSchwer"],
        "each option on its own"
    );
    assert_eq!(of(Kind::Text, "text"), ["Pause"], "turned off");

    // Turning it on by the parameter looks the words up.
    WidgetComponent::set_parameter(&mut world, menu, "translate", ValueClass::Bool, json!(true))
        .expect("set");
    frame(&runtime, &world);
    assert_eq!(shown(&runtime, menu, Kind::Text, "text"), ["Anhalten"]);
}

#[test]
fn a_subtitle_is_painted_again_when_the_language_changes() {
    let mut world = World::new();
    let staged = presentation::of(&mut world);
    let _line = staged.show_subtitle(presentation::Subtitle::new("Hello there").said_by("Ada"));
    let localization = german(&world);
    let runtime = ensure_runtime(&mut world).expect("a subtitle needs the runtime");
    let letters = |world: &World| {
        runtime
            .lock()
            .set_presentation(staged.hud_hidden(), staged.subtitle_revision(), || {
                staged.subtitle()
            });
        frame(&runtime, world).screen.batches[0].primitives.len() - 1
    };
    assert_eq!(letters(&world), "ADAHallo".len());
    localization.set("en").expect("the source language");
    assert_eq!(letters(&world), "AdaHellothere".len());
}
