//! A packaged game shows a widget's texture and its language's font from the
//! pak. A binary of its own: the content is the process's.

// std::fs allowed: the test makes the project files it then loads
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use glam::DVec3;
use pulsar_content::pak::{ContentKey, PackSettings, write_pak_set};
use pulsar_content::{ContentRoot, install_content_key};
use pulsar_localization::Files;
use pulsar_scenedb::World;
use serde_json::json;
use widget_asset::model::schema::{Kind, SlotKind};
use widget_asset::model::{Asset, NodeId, WidgetAsset};
use widget_component::WidgetComponent;
use widget_component::paint::Image;
use widget_component::runtime::ensure_runtime;

const PICTURE: &str = "assets/ui/coin.bmp";

/// A 3 by 2 picture, every texel `rgb`.
fn bmp(rgb: [u8; 3]) -> Vec<u8> {
    let (width, height) = (3u32, 2u32);
    let row = (width * 3).next_multiple_of(4);
    let size = 54 + row * height;
    let mut out = b"BM".to_vec();
    for v in [size, 0, 54, 40, width, height] {
        out.extend(v.to_le_bytes());
    }
    out.extend(1u16.to_le_bytes());
    out.extend(24u16.to_le_bytes());
    out.resize(54, 0);
    for _ in 0..height {
        for _ in 0..width {
            out.extend([rgb[2], rgb[1], rgb[0]]);
        }
        out.resize(out.len() + (row - width * 3) as usize, 0);
    }
    out
}

fn write(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    std::fs::write(path, bytes).expect("write");
}

fn child(widget: &mut WidgetAsset, kind: Kind, offsets: [f32; 4]) -> NodeId {
    let node = widget.new_node(kind);
    let (id, root) = (node.id, widget.root.id);
    widget.add(root, None, node).expect("added");
    let node = widget.node_mut(id).expect("node");
    node.set_slot(SlotKind::Canvas, "offsets", json!(offsets));
    id
}

#[test]
fn a_widget_picture_and_a_language_font_come_out_of_the_pak() {
    // The project, and the pak the packager's rules make of it: the cooked
    // widget and its picture under `assets/`, the translations and fonts as
    // they are.
    let project = tempfile::tempdir().expect("a temp dir");
    let mut widget = WidgetAsset::new();
    let image = child(&mut widget, Kind::Image, [0.0, 0.0, 64.0, 64.0]);
    let node = widget.node_mut(image).expect("node");
    node.set_prop("source", json!(PICTURE));
    let label = child(&mut widget, Kind::Text, [0.0, 80.0, 400.0, 60.0]);
    let node = widget.node_mut(label).expect("node");
    node.set_prop("text", json!("Play"));
    write(
        project.path(),
        "assets/ui/hud.widget",
        widget.to_text().as_bytes(),
    );
    write(project.path(), PICTURE, &bmp([200, 100, 50]));
    write(
        project.path(),
        "localization/ja.json",
        "{\"Play\": \"始める\"}".as_bytes(),
    );
    let font =
        std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../fonts/ja.ttf")).expect("font");
    write(project.path(), "localization/fonts/ja.ttf", &font);

    let cooked = widget_component::assets::cook(&plugin_editor_api::CookContext {
        project_root: project.path(),
        source_path: &project.path().join("assets/ui/hud.widget"),
        content_path: Path::new("assets/ui/hud.widget"),
        optimization: Default::default(),
    })
    .expect("cooks");
    assert_eq!(cooked.dependencies, [PICTURE]);
    let mut files = BTreeMap::new();
    files.insert(
        "assets/ui/hud.widget".to_owned(),
        cooked.files[0].bytes.clone(),
    );
    for name in [PICTURE, "localization/ja.json", "localization/fonts/ja.ttf"] {
        files.insert(
            name.to_owned(),
            std::fs::read(project.path().join(name)).expect("read"),
        );
    }
    let shipped = tempfile::tempdir().expect("a temp dir");
    let key = ContentKey([7; 32]);
    write_pak_set(
        shipped.path(),
        &files,
        key,
        PackSettings::DEV,
        &mut |_| {},
        &|| false,
    )
    .expect("packed");
    // Nothing of the project is left to read.
    drop(project);

    // As the game starts: the pak is the filesystem under its content, and
    // the assets its loaders open are unpacked beside.
    install_content_key(key);
    let content = ContentRoot::open(shipped.path()).expect("content");
    assert!(content.pak().is_some());
    content.install();
    let cache = tempfile::tempdir().expect("a temp dir");
    let assets = content.asset_root_in(cache.path()).expect("unpacked");
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(assets.display().to_string());
    pulsar_scenedb::register_loader(
        widget_component::assets::WIDGET_ASSET_KIND,
        widget_component::assets::load,
    );
    assert!(
        !shipped.path().join("localization").exists(),
        "only in the pak"
    );

    let mut world = World::new();
    let entity = world.spawn();
    world.insert(
        entity,
        WidgetComponent {
            enabled: true,
            widget_asset: "assets/ui/hud.widget".into(),
            ..Default::default()
        },
    );
    let id = helio_textures::texture_assets::texture_asset_id_of(PICTURE);
    let until = Instant::now() + Duration::from_secs(20);
    let picture = loop {
        world.pump_assets();
        let component = world.get::<WidgetComponent>(entity).expect("component");
        let bound = component.images.images.get(PICTURE);
        if let Some(image) = bound.and_then(|b| b.image_for(id)) {
            break image.clone();
        }
        assert!(Instant::now() < until, "the picture did not load");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!((picture.width, picture.height), (3, 2));
    assert_eq!(picture.alpha().expect("decoded"), [255; 6]);

    let localization = pulsar_localization::of(&world);
    localization.install(Files::of(content.root()), "en", ["ja"]);
    let names: Vec<_> = localization
        .fonts()
        .iter()
        .map(|f| f.name().to_owned())
        .collect();
    assert_eq!(names, ["ja.ttf"]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let mut scene = runtime.lock();
    scene.sync(&world);
    let frame = scene
        .frame([1920, 1080], DVec3::ZERO, None, &|images, path| {
            let image = images.images.get(path)?.image_for(id)?;
            Some(Image {
                slot: 5,
                size: widget_asset::model::Vec2::new(image.width as f32, image.height as f32),
            })
        })
        .expect("a frame");
    let primitives = &frame.screen.batches[0].primitives;
    let of = |kind: u32| primitives.iter().filter(move |p| p.info[0] & 0xff == kind);
    assert_eq!(
        of(helio_ui_api::KIND_IMAGE)
            .map(|p| p.info[1])
            .collect::<Vec<_>>(),
        [5]
    );
    // Three Japanese letters, each with its own shape (a missing one would be
    // the same box three times).
    let glyphs: Vec<_> = of(helio_ui_api::KIND_GLYPH)
        .map(|p| p.uv.map(f32::to_bits))
        .collect();
    assert_eq!(glyphs.len(), 3);
    assert!(glyphs[0] != glyphs[1] && glyphs[1] != glyphs[2]);
    let shaped = widget_component::text_system().shape(&widget_asset::layout::TextRequest {
        text: "始める".into(),
        size: 24.0,
        weight: "regular".into(),
        italic: false,
        wrap_width: None,
        line_height: 1.25,
        font: "sans".into(),
        spacing: 0.0,
    });
    assert!(
        shaped.glyphs.iter().all(|g| g.glyph != 0),
        "letters are missing"
    );
}
