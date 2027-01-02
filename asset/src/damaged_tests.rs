//! Damaged `.widget` files: read, checked and laid out without a panic.

use serde_json::json;

use crate::layout::{layout, FixedMetrics};
use crate::model::geom::Vec2;
use crate::model::schema::{Kind, ValueClass};
use crate::model::validate::NoWidgets;
use crate::model::{Asset, WidgetAsset};
use crate::path::Path;
use crate::resolve::resolve;

/// A widget with a child, a parameter and an animation with a marker.
fn widget() -> WidgetAsset {
    let mut widget = WidgetAsset::new();
    let root = widget.root.id;
    let mut text = widget.new_node(Kind::Text);
    text.set_prop("text", json!("Hello"));
    let text_id = text.id;
    widget
        .add(root, None, text)
        .expect("the root takes a child");
    let parameter = widget.add_parameter("Title", ValueClass::Text);
    widget
        .link_parameter(parameter, text_id, "text")
        .expect("text takes text");
    let animation = widget.add_animation("In");
    widget
        .animations
        .iter_mut()
        .find(|a| a.id == animation)
        .expect("just added")
        .add_marker(0, "start");
    widget
}

fn read(bytes: &[u8]) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    let Ok((widget, _notes)) = WidgetAsset::parse(text) else {
        return;
    };
    let _issues = widget.validate(&NoWidgets);
    let mut tree = resolve(&widget, &NoWidgets);
    layout(&mut tree, Vec2::new(800.0, 600.0), &FixedMetrics);
}

#[test]
fn a_damaged_widget_is_refused_or_repaired() {
    let valid = widget().to_text().into_bytes();
    pulsar_fuzz::survives(&pulsar_fuzz::json(&valid), read);
    pulsar_fuzz::survives(&pulsar_fuzz::bytes(&valid, 200), read);
}

#[test]
fn an_id_at_the_end_of_its_range_is_replaced() {
    let mut value = widget().to_json();
    value["root"]["id"] = json!(u32::MAX);
    value["next_node_id"] = json!(u32::MAX);
    value["next_param_id"] = json!(u32::MAX);
    value["next_animation_id"] = json!(u32::MAX);
    value["parameters"][0]["id"] = json!(u32::MAX);
    let (mut widget, _notes) = WidgetAsset::parse(&value.to_string()).expect("it still opens");
    assert!(widget.root.id.0 < u32::MAX / 2 + 100);
    let next = widget.new_node(Kind::Text).id;
    assert!(widget.node(next).is_none(), "a new id is free");
}

#[test]
fn damaged_path_data_is_refused() {
    let valid = b"M0 0 L10 0 H5 V5 C1 2 3 4 5 6 S1 2 3 4 Q1 2 3 4 T5 5 A5 5 0 0 1 9 9 Z";
    pulsar_fuzz::survives(&pulsar_fuzz::bytes(valid, 400), |bytes| {
        if let Ok(text) = std::str::from_utf8(bytes) {
            let _ = Path::parse(text);
        }
    });
}
