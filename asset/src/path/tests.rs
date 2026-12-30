use super::*;
use crate::layout::{layout, place_transforms, FixedMetrics};
use crate::model::validate::NoWidgets;
use crate::model::{NodeId, SlotKind, WidgetAsset};
use crate::resolve::{drive, resolve};
use serde_json::{json, Value as Json};

fn near(a: Vec2, b: Vec2) -> bool {
    distance(a, b) < 0.02
}

fn line(text: &str) -> Line {
    Path::parse(text).expect("path data").flatten(0.05)
}

#[test]
fn every_command_is_read_and_ends_where_it_says() {
    for (text, end) in [
        ("M10 20L30 40", (30.0, 40.0)),
        ("m10 20l30 40", (40.0, 60.0)),
        ("M10,20 30,40", (30.0, 40.0)),
        ("M10 20h5v-5", (15.0, 15.0)),
        ("M10 20H5V-5", (5.0, -5.0)),
        ("M0 0C1 2 3 4 5 6S9 9 10 10", (10.0, 10.0)),
        ("M0 0q5 5 10 0t10 0", (20.0, 0.0)),
        ("M0 0a5 5 0 0110 0", (10.0, 0.0)),
        ("M0 0A5 5 0 1 0 10-3", (10.0, -3.0)),
        ("M1e1.5L-.5-.5", (-0.5, -0.5)),
    ] {
        let path = Path::parse(text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        let last = path.contours.last().and_then(|c| c.anchors.last());
        assert!(near(last.unwrap().at, Vec2::new(end.0, end.1)), "{text}");
    }
}

#[test]
fn what_is_no_path_says_where_it_stops_being_one() {
    assert_eq!(Path::parse("M 0 0 L 10"), Err(BadPath(10)));
    assert_eq!(Path::parse("L 0 0"), Err(BadPath(0)));
    assert_eq!(Path::parse("M 0 0 K 1"), Err(BadPath(6)));
    assert_eq!(Path::parse("hello"), Err(BadPath(0)));
    assert_eq!(Path::parse("M 0 0 L 1e30 0"), Err(BadPath(8)));
    assert_eq!(Path::parse("M 0 0 Z 5"), Err(BadPath(8)));
    assert_eq!(Path::parse(""), Ok(Path::default()));
    let endless = format!("M 0 0 {}", "L 1 1 ".repeat(MAX_ANCHORS + 1));
    assert!(Path::parse(&endless).is_err());
}

#[test]
fn a_path_reads_back_as_it_was_written() {
    for text in [
        "M 0 0 L 100 0",
        "M 0 40 C 30 0 70 80 100 40",
        "M 0 0 L 10 0 L 10 10 Z",
        "M 0 0 C 5 5 10 5 10 0 C 10 -5 5 -5 0 0 Z M 20 0 L 30.25 0",
    ] {
        assert_eq!(Path::parse(text).unwrap().to_text(), text);
    }
}

#[test]
fn a_circle_of_arcs_is_round() {
    let circle = line("M 0 50 A 50 50 0 1 1 100 50 A 50 50 0 1 1 0 50 Z");
    assert!((circle.length - std::f32::consts::TAU * 50.0).abs() < 0.3);
    for point in &circle.points {
        assert!((distance(point.at, Vec2::new(50.0, 50.0)) - 50.0).abs() < 0.06);
    }
    // A closed line has no ends.
    assert!(circle.points.iter().all(|p| !p.end));
}

#[test]
fn a_curve_stays_within_its_tolerance_and_its_box() {
    let path = Path::parse("M 0 0 C 0 100 100 100 100 0").unwrap();
    assert_eq!(path.bounds(), Some(Rect::new(0.0, 0.0, 100.0, 75.0)));
    let (rough, fine) = (path.flatten(0.5), path.flatten(0.01));
    assert!(rough.points.len() < fine.points.len());
    for point in &fine.points {
        assert!(rough.distance(point.at) <= 0.5);
    }
}

#[test]
fn a_point_is_found_by_its_part_of_the_length() {
    let corner = line("M 0 0 L 30 0 L 30 10");
    let (at, direction) = corner.at(0.5).unwrap();
    assert!(near(at, Vec2::new(20.0, 0.0)) && direction == 0.0);
    let (at, direction) = corner.at(2.0).unwrap();
    assert!(near(at, Vec2::new(30.0, 10.0)));
    assert!((direction - std::f32::consts::FRAC_PI_2).abs() < 1.0e-4);
    assert_eq!(Line::default().at(0.5), None);
    // A gap is no length.
    let gap = line("M 0 0 L 10 0 M 100 0 L 110 0");
    assert_eq!(gap.length, 20.0);
    assert!(near(gap.at(0.75).unwrap().0, Vec2::new(105.0, 0.0)));
}

#[test]
fn a_trim_keeps_its_part_and_goes_round_the_end() {
    assert_eq!(trim_ranges(0.0, 1.0, 0.3), [(0.0, 1.0)]);
    assert_eq!(trim_ranges(0.75, 0.25, 0.0), [(0.25, 0.75)]);
    assert!(trim_ranges(0.4, 0.4, 0.0).is_empty());
    let [(a, b), (c, d)] = trim_ranges(0.5, 1.0, 0.25)[..] else {
        panic!("two parts");
    };
    assert!(a == 0.0 && (b - 0.25).abs() < 1.0e-5 && (c - 0.75).abs() < 1.0e-5 && d == 1.0);

    let square = line("M 0 0 L 10 0 L 10 10 L 0 10 Z");
    let part = square.trimmed(&[(0.125, 0.375)]);
    let at: Vec<_> = part.points.iter().map(|p| (p.at.x, p.at.y)).collect();
    assert_eq!(at, [(5.0, 0.0), (10.0, 0.0), (10.0, 5.0)]);
    let ends: Vec<_> = part.points.iter().map(|p| (p.joined, p.end)).collect();
    assert_eq!(ends, [(true, true), (true, false), (false, true)]);
    // Round the start of a closed path only the two real ends are ends.
    let round = square.trimmed(&trim_ranges(0.5, 1.0, 0.25));
    assert_eq!(round.points.iter().filter(|p| p.end).count(), 2);
    let drawn: f32 = round.pieces().map(|(a, b)| distance(a.at, b.at)).sum();
    assert!((drawn - 20.0).abs() < 1.0e-3);
}

fn add(w: &mut WidgetAsset, parent: NodeId, kind: Kind, offsets: [f32; 4], props: Json) -> NodeId {
    let mut node = w.new_node(kind);
    for (key, value) in props.as_object().unwrap() {
        node.set_prop(key, value.clone());
    }
    if let Some(name) = props["name"].as_str() {
        node.name = name.into();
    }
    let id = node.id;
    w.add(parent, None, node).unwrap();
    let node = w.node_mut(id).unwrap();
    node.set_slot(SlotKind::Canvas, "offsets", json!(offsets));
    id
}

fn laid(w: &WidgetAsset) -> ResolvedNode {
    let mut tree = resolve(w, &NoWidgets);
    layout(&mut tree, Vec2::new(800.0, 600.0), &FixedMetrics);
    tree
}

#[test]
fn a_path_fills_its_box_as_it_is_asked_to() {
    let path = Path::parse("M 10 10 L 30 10 L 30 20").unwrap();
    let rect = Rect::new(100.0, 100.0, 200.0, 200.0);
    let placed = |how| {
        let fitted = fit(&path, how, rect);
        path.mapped(|p| fitted.apply(p)).bounds().unwrap()
    };
    assert_eq!(placed("none"), Rect::new(110.0, 110.0, 20.0, 10.0));
    assert_eq!(placed("fill"), rect);
    assert_eq!(placed("uniform"), Rect::new(100.0, 150.0, 200.0, 100.0));
    // A flat line has no height to stretch.
    let flat = Path::parse("M 0 0 L 50 0").unwrap();
    assert_eq!(
        fit(&flat, "uniform", rect).apply(Vec2::ZERO),
        Vec2::new(100.0, 200.0)
    );
}

/// Where the pivot of the node `name` is drawn, before its own rotation.
fn pivot_of(node: &ResolvedNode, name: &str) -> Option<(Vec2, f32)> {
    if node.name == name {
        return Some((rotation_pivot(node), node.angle()));
    }
    node.children.iter().find_map(|c| pivot_of(c, name))
}

#[test]
fn a_widget_that_follows_is_on_the_path_and_turns_with_it() {
    let mut w = WidgetAsset::new();
    let root = w.root.id;
    let road = json!({"name": "Road", "path": "M 0 0 L 100 0 L 100 100"});
    add(&mut w, root, Kind::Path, [200.0, 100.0, 100.0, 100.0], road);
    let car = json!({
        "name": "Car", "follow_path": "Road", "follow_at": 0.75, "follow_turn": true,
        "angle": 5.0,
    });
    add(&mut w, root, Kind::Button, [0.0, 0.0, 40.0, 20.0], car);
    let mut tree = laid(&w);
    let (at, angle) = pivot_of(&tree, "Car").unwrap();
    assert!(near(at, Vec2::new(300.0, 150.0)), "{at:?}");
    assert!((angle - 95.0).abs() < 1.0e-3);

    // Moving on needs no layout, and does not add up.
    for _ in 0..2 {
        assert!(drive(&mut tree.children[1], "follow_at", &json!(0.25)));
        place_transforms(&mut tree);
        let (at, angle) = pivot_of(&tree, "Car").unwrap();
        assert!(near(at, Vec2::new(250.0, 100.0)) && (angle - 5.0).abs() < 1.0e-3);
        drive(&mut tree.children[1], "follow_at", &json!(0.5));
    }
}

#[test]
fn a_widget_follows_through_the_transforms_around_the_path_and_around_it() {
    let mut w = WidgetAsset::new();
    let root = w.root.id;
    let turned = json!({"angle": 90.0, "scale": [2.0, 2.0]});
    let a = add(
        &mut w,
        root,
        Kind::Canvas,
        [100.0, 100.0, 100.0, 100.0],
        turned,
    );
    let road = json!({"name": "Road", "path": "M 0 0 L 100 0"});
    add(&mut w, a, Kind::Path, [0.0, 0.0, 100.0, 10.0], road);
    let moved = json!({"angle": 90.0, "translate": [30.0, 40.0], "scale": [0.5, 0.5]});
    let b = add(
        &mut w,
        root,
        Kind::Canvas,
        [400.0, 300.0, 100.0, 100.0],
        moved,
    );
    let car = json!({"name": "Car", "follow_path": "Road", "follow_at": 0.0, "follow_turn": true});
    add(&mut w, b, Kind::Button, [0.0, 0.0, 40.0, 20.0], car);
    let tree = laid(&w);
    // The path starts at the corner of the first canvas, which twice the size and
    // a quarter turn put at its top right.
    let holder = &tree.children[1];
    let (inner, angle) = pivot_of(holder, "Car").unwrap();
    let shown = turn(inner, rotation_pivot(holder), 90.0);
    assert!(near(shown, Vec2::new(250.0, 50.0)), "{shown:?}");
    // Down, as the path goes: a quarter turn in all.
    assert!((angle + 90.0 - 90.0).abs() < 1.0e-3, "{angle}");
}

#[test]
fn a_path_that_is_not_there_moves_nothing() {
    let mut w = WidgetAsset::new();
    let root = w.root.id;
    let lost = json!({"name": "Car", "follow_path": "Nowhere", "follow_turn": true});
    add(&mut w, root, Kind::Button, [10.0, 10.0, 40.0, 20.0], lost);
    let (at, angle) = pivot_of(&laid(&w), "Car").unwrap();
    assert_eq!((at, angle), (Vec2::new(30.0, 20.0), 0.0));
}

fn id(contour: usize, anchor: usize) -> AnchorId {
    AnchorId { contour, anchor }
}

#[test]
fn a_point_added_to_a_curve_keeps_its_shape() {
    let mut path = Path::parse("M 0 0 C 0 60 100 60 100 0 L 200 0").unwrap();
    let before = path.flatten(0.01);
    let (at, t, far) = path.nearest(Vec2::new(50.0, 50.0)).unwrap();
    assert_eq!(at, id(0, 0));
    assert!((t - 0.5).abs() < 1e-2 && (far - 5.0).abs() < 1e-2);
    let added = path.insert(at, t).unwrap();
    assert_eq!(added, id(0, 1));
    assert_eq!(path.contours[0].anchors.len(), 4);
    for i in 0..=10 {
        let (was, _) = before.at(i as f32 / 10.0).unwrap();
        assert!(path.flatten(0.01).distance(was) < 0.05);
    }
    // On a straight piece it is a corner, so the piece stays straight.
    let (at, t, _) = path.nearest(Vec2::new(150.0, 3.0)).unwrap();
    let added = path.insert(at, t).unwrap();
    let corner = *path.anchor(added).unwrap();
    assert_eq!(corner, Anchor::corner(corner.at));
    // Between the last point and the first of a closed one.
    let mut closed = Path::parse("M 0 0 L 100 0 L 100 100 Z").unwrap();
    let (at, t, _) = closed.nearest(Vec2::new(50.0, 50.0)).unwrap();
    assert_eq!(closed.insert(at, t), Some(id(0, 3)));
}

#[test]
fn control_points_turn_together_where_the_path_is_smooth() {
    let at = Vec2::new(50.0, 0.0);
    let mut path = Path::parse("M 0 0 C 0 0 30 0 50 0 C 60 0 100 0 100 0").unwrap();
    let was = path.clone();
    path.drag(id(0, 1), Part::After, Vec2::new(50.0, 40.0), false);
    let turned = *path.anchor(id(0, 1)).unwrap();
    assert!((turned.before - Vec2::new(50.0, -20.0)).x.abs() < 1e-3);
    assert!((turned.before.y + 20.0).abs() < 1e-3, "it keeps its length");
    path = was;
    path.drag(id(0, 1), Part::After, Vec2::new(50.0, 40.0), true);
    assert_eq!(path.anchor(id(0, 1)).unwrap().before, Vec2::new(30.0, 0.0));
    // The anchor takes both along, and bending one sets both.
    path.drag(id(0, 1), Part::At, at + Vec2::new(5.0, 5.0), false);
    assert_eq!(path.anchor(id(0, 1)).unwrap().before, Vec2::new(35.0, 5.0));
    path.bend(id(0, 0), Vec2::new(10.0, 10.0));
    assert_eq!(
        path.anchor(id(0, 0)).unwrap().before,
        Vec2::new(-10.0, -10.0)
    );
}

#[test]
fn removing_points_never_empties_a_path() {
    let mut path = Path::parse("M 0 0 L 100 0 L 100 100 M 5 5 L 6 6").unwrap();
    assert!(path.remove(id(1, 0)), "a line of two points goes with one");
    assert_eq!(path.to_text(), "M 0 0 L 100 0 L 100 100");
    assert!(path.remove(id(0, 1)));
    assert_eq!(path.to_text(), "M 0 0 L 100 100");
    assert!(!path.remove(id(0, 0)) && !path.remove(id(3, 0)));
    assert_eq!(path.to_text(), "M 0 0 L 100 100");
}
