//! Cooking widgets that instance widgets that instance widgets. A binary of
//! its own: cooking indexes the project's files, and the project is shared by
//! the tests of one binary.

#![expect(clippy::disallowed_methods)]

mod common;

use common::*;
use serde_json::json;
use widget_asset::model::schema::{Kind, ValueClass};
use widget_asset::model::{Arg, ParamId, Parameter, WidgetAsset};

/// A menu that instances a row that instances a button keeps the button, and
/// its own icon, once cooked and read with no library to scan.
#[test]
fn a_cooked_widget_loads_what_its_instances_instance_and_the_images_handed_to_them() {
    let mut button = WidgetAsset::new();
    let root = button.root.id;
    add(
        &mut button,
        root,
        Kind::Image,
        "Icon",
        [0.0, 0.0, 32.0, 32.0],
    );
    let mut icon = Parameter::new(ParamId(1), "icon", ValueClass::Image);
    icon.default = json!("");
    button.parameters.push(icon);
    write("deep/button.widget", &button);

    let mut row = WidgetAsset::new();
    let mut instance = row.new_instance(button.id.clone(), "Button");
    instance
        .instance
        .as_mut()
        .expect("instance")
        .overrides
        .insert(ParamId(1), Arg::Value(json!("deep/star.png")));
    let root = row.root.id;
    row.add(root, None, instance).expect("instance");
    write("deep/row.widget", &row);
    std::fs::write(project().join("deep/star.png"), b"not really").expect("image");

    let mut menu = WidgetAsset::new();
    let instance = menu.new_instance(row.id.clone(), "Row");
    let root = menu.root.id;
    menu.add(root, None, instance).expect("instance");
    write("deep/menu.widget", &menu);

    let elsewhere = tempfile::tempdir().expect("a temp dir");
    let shipped = elsewhere.path();
    std::fs::create_dir_all(shipped.join("assets/deep")).expect("dirs");
    for name in ["button", "row", "menu"] {
        let source = project().join(format!("deep/{name}.widget"));
        let content = format!("assets/deep/{name}.widget");
        let cooked = widget_component::assets::cook(&plugin_editor_api::CookContext {
            project_root: project(),
            source_path: &source,
            content_path: std::path::Path::new(&content),
            optimization: Default::default(),
        })
        .expect("cooks");
        if name == "row" {
            let expected = ["deep/button.widget", "deep/star.png"].map(String::from);
            assert_eq!(cooked.dependencies, expected);
        }
        std::fs::write(shipped.join(content), &cooked.files[0].bytes).expect("write");
    }
    let packaged =
        widget_component::assets::load_from(shipped, "assets/deep/menu.widget").expect("loads");
    assert_eq!(packaged.library.len(), 2);
    assert_eq!(packaged.images, vec!["assets/deep/star.png".to_string()]);
}
