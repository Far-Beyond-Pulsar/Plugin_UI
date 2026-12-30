use pulsar_keyframes::{Tick, TICKS_PER_SECOND};
use serde_json::{json, Value as Json};

use super::*;
use crate::display::shown_text;
use crate::model::animation::to_key;
use crate::model::validate::NoWidgets;
use crate::model::{AnimationId, Asset as _, NodeId, TrackTarget, WidgetAsset};
use crate::resolve::{resolve, ResolvedNode};

const S: Tick = TICKS_PER_SECOND;

fn each(part: Part, order: Order) -> Each {
    Each {
        part,
        delay: 10,
        order,
        spread: false,
    }
}

/// A canvas with a widget of `kind` in it, whose `prop` an animation of one
/// second moves from `from` to `to`, a tenth of a second later for each part.
fn moved(
    kind: Kind,
    props: Json,
    prop: &str,
    [from, to]: [Json; 2],
    part: Option<Part>,
) -> (WidgetAsset, NodeId, AnimationId) {
    let mut w = WidgetAsset::new();
    let mut node = w.new_node(kind);
    for (key, value) in props.as_object().into_iter().flatten() {
        node.set_prop(key, value.clone());
    }
    let (id, root) = (node.id, w.root.id);
    w.add(root, None, node).unwrap();
    let show = w.add_animation("Show");
    let target = TrackTarget::Prop {
        node: id,
        prop: prop.to_string(),
    };
    let class = w.target_class(&target).unwrap();
    let animation = w.animation_mut(show).unwrap();
    let keys = [(0, from), (S, to)]
        .map(|(t, value)| animation.set_key(&target, t, to_key(class, &value).unwrap()));
    animation.set_interp(&keys.into(), pulsar_keyframes::Interp::Linear);
    animation.tracks[0].each = part.map(|part| Each {
        delay: S / 10,
        ..each(part, Order::Forward)
    });
    (w, id, show)
}

fn title(prop: &str, keys: [Json; 2], part: Part) -> (WidgetAsset, NodeId, AnimationId) {
    moved(
        Kind::Text,
        json!({"text": "Play now"}),
        prop,
        keys,
        Some(part),
    )
}

fn found(tree: &ResolvedNode, id: NodeId) -> &ResolvedNode {
    let mut found = None;
    tree.walk(&mut |n| {
        if n.owner == id && found.is_none() {
            found = Some(n);
        }
    });
    found.expect("the widget is there")
}

/// One line of glyphs, ten wide and twenty tall, from the corner.
fn glyphs(text: &str) -> Vec<GlyphBox> {
    let letters = text.char_indices().enumerate();
    let glyph = |(i, (byte, _)): (usize, (usize, char))| GlyphBox {
        byte,
        line: 0,
        left: i as f32 * 10.0,
        right: (i + 1) as f32 * 10.0,
        top: 0.0,
        bottom: 20.0,
    };
    letters.map(glyph).collect()
}

#[test]
fn each_order_starts_where_it_says() {
    let delays = |order, count| each(Part::Letter, order).delays(count);
    assert_eq!(delays(Order::Forward, 4), [0, 10, 20, 30]);
    assert_eq!(delays(Order::Backward, 4), [30, 20, 10, 0]);
    assert_eq!(delays(Order::Center, 5), [20, 10, 0, 10, 20]);
    assert_eq!(delays(Order::Center, 4), [10, 0, 0, 10]);
    assert_eq!(delays(Order::Edges, 5), [0, 10, 20, 10, 0]);
    let mut mixed = delays(Order::Random, 8);
    assert_eq!(mixed, delays(Order::Random, 8));
    assert_ne!(mixed, delays(Order::Forward, 8));
    mixed.sort();
    assert_eq!(mixed, delays(Order::Forward, 8));
    for order in [Order::Forward, Order::Center, Order::Edges, Order::Random] {
        assert!(delays(order, 0).is_empty());
        assert_eq!(delays(order, 1), [0]);
    }
}

#[test]
fn a_shared_delay_takes_as_long_for_any_text() {
    let each = Each {
        delay: 100,
        spread: true,
        ..each(Part::Letter, Order::Forward)
    };
    assert_eq!(each.delays(3), [0, 50, 100]);
    assert_eq!((each.last(2), each.last(41)), (100, 100));
}

#[test]
fn a_text_is_cut_into_letters_and_words_in_any_language() {
    let cut = |text: &'static str, part| -> Vec<&str> {
        split(text, part, &[])
            .into_iter()
            .map(|r| &text[r])
            .collect()
    };
    // An accent of its own and a joined emoji are one letter each.
    assert_eq!(
        cut("e\u{301}a 👩\u{200d}🚀", Part::Letter),
        ["e\u{301}", "a", "👩\u{200d}🚀"]
    );
    assert_eq!(
        cut("Don't stop, \"now\"!", Part::Word),
        ["Don't", "stop,", "\"now\"!"]
    );
    assert_eq!(cut("a\nb", Part::Word), ["a", "b"]);
    let chinese = cut("开始游戏。", Part::Word);
    assert!(
        chinese.len() > 1 && chinese.concat() == "开始游戏。",
        "{chinese:?}"
    );
}

#[test]
fn letters_move_on_their_own_and_within_their_word() {
    let text = "ab cd";
    let still = place(&[], text, &glyphs(text), 1.0);
    assert!(still.iter().all(Drawn::is_in_place));

    let keys = [json!([0.0, 100.0]), json!([0.0, 0.0])];
    let (w, _, show) = title("translate", keys, Part::Letter);
    let moving = |t| w.moving(&w.animation(show).unwrap().tracks[0], t).unwrap();
    let drawn = place(&[moving(S / 2)], text, &glyphs(text), 2.0);
    let down: Vec<f32> = drawn.iter().map(|d| (d.to.y - d.from.y).round()).collect();
    // The space has no turn.
    assert_eq!(down, [100.0, 120.0, 0.0, 140.0, 160.0]);

    // A word turns about its own middle, and takes its letters along.
    let (w, _, show) = title("angle", [json!(90.0), json!(90.0)], Part::Word);
    let turning = w.moving(&w.animation(show).unwrap().tracks[0], S).unwrap();
    let drawn = place(&[turning], text, &glyphs(text), 1.0);
    let at = |i: usize| (drawn[i].to.x.round(), drawn[i].to.y.round());
    assert_eq!((at(0), at(1)), ((10.0, 5.0), (10.0, 15.0)));
    assert_eq!((at(3), at(4)), ((40.0, 5.0), (40.0, 15.0)));
    assert_eq!(drawn[4].angle, 90.0);
}

#[test]
fn the_whole_text_keeps_its_own_value_while_its_letters_move() {
    let keys = [json!(0.0), json!(1.0)];
    let (mut w, id, show) = title("opacity", keys, Part::Letter);
    w.node_mut(id).unwrap().set_prop("angle", json!(5.0));
    let posed = w.posed(w.animation(show).unwrap(), S / 2);
    let tree = resolve(&posed, &NoWidgets);
    let text = found(&tree, id);
    assert_eq!(text.view().f32("opacity"), 1.0);
    assert_eq!(text.view().f32("angle"), 5.0);
    let [moving] = text.moving.as_slice() else {
        panic!("one track moves the letters");
    };
    let values: Vec<Json> = moving.samples(2).flatten().collect();
    assert!((values[0].as_f64().unwrap() - 0.5).abs() < 1.0e-3);
    assert!((values[1].as_f64().unwrap() - 0.4).abs() < 1.0e-3);
}

#[test]
fn children_take_turns_and_a_collapsed_one_has_none() {
    let keys = [json!(0.0), json!(1.0)];
    let (mut w, stack, show) = moved(
        Kind::VerticalBox,
        json!({}),
        "opacity",
        keys,
        Some(Part::Child),
    );
    let mut rows = Vec::new();
    for visibility in ["visible", "collapsed", "visible"] {
        let mut row = w.new_node(Kind::Text);
        row.set_prop("visibility", json!(visibility));
        rows.push(row.id);
        w.add(stack, None, row).unwrap();
    }
    let tree = resolve(&w.posed(w.animation(show).unwrap(), S / 2), &NoWidgets);
    let opacity = |id| found(&tree, id).view().f32("opacity");
    assert!((opacity(rows[0]) - 0.5).abs() < 1.0e-3);
    assert_eq!(opacity(rows[1]), 1.0);
    assert!((opacity(rows[2]) - 0.4).abs() < 1.0e-3);
    assert_eq!(opacity(stack), 1.0);
}

#[test]
fn only_a_file_that_moves_parts_needs_this_build() {
    let keys = || [json!(0.0), json!(1.0)];
    let format = |w: &WidgetAsset| w.to_json()["format"].as_u64().unwrap();
    let (whole, ..) = moved(Kind::Text, json!({}), "opacity", keys(), None);
    assert_eq!(format(&whole), 2);
    let (w, ..) = title("opacity", keys(), Part::Word);
    assert_eq!(format(&w), 3);
    let read = WidgetAsset::parse(&w.to_text()).unwrap().0;
    assert_eq!(read.animations, w.animations);
}

#[test]
fn an_animation_too_short_for_its_last_part_is_reported_and_made_longer() {
    let keys = [json!(0.0), json!(1.0)];
    let (mut w, _, show) = title("opacity", keys, Part::Letter);
    w.animation_mut(show).unwrap().duration = S;
    let cut = |w: &WidgetAsset| {
        let issues = w.validate(&NoWidgets);
        let ends = "ends before the last";
        issues.into_iter().find(|i| i.message.contains(ends))
    };
    let fix = cut(&w)
        .and_then(|issue| issue.fix)
        .expect("it can be fixed");
    w.apply_fix(&fix);
    // Seven letters, so the last goes six tenths later.
    assert_eq!(w.animation(show).unwrap().duration, S + 6 * (S / 10));
    assert!(cut(&w).is_none());
}

#[test]
fn a_number_is_written_as_the_text_asks() {
    let mut w = WidgetAsset::new();
    let mut written = |props: Json| {
        let mut node = w.new_node(Kind::Text);
        for (key, value) in props.as_object().unwrap() {
            node.set_prop(key, value.clone());
        }
        shown_text(&node.view())
    };
    assert_eq!(written(json!({"text": "Score"})), "Score");
    assert_eq!(written(json!({"text": "Score", "number": 12.6})), "13");
    assert_eq!(
        written(json!({"text": "{number} coins", "number": 1234567, "number_format": "comma"})),
        "1,234,567 coins"
    );
    assert_eq!(
        written(json!({"number": -1234.56, "decimals": 1, "number_format": "period"})),
        "-1.234,6"
    );
    assert_eq!(
        written(json!({"number": 100, "number_format": "comma"})),
        "100"
    );
    assert_eq!(written(json!({"number": -0.2})), "0");
}
