//! The sizes a player chooses for the interface and the subtitle.

mod common;

use common::*;
use glam::DVec3;
use pulsar_scenedb::World;
use pulsar_world_registry::pulsar_scene_model::presentation::Subtitle;
use widget_component::runtime::ensure_runtime;
use widget_component::scaling::PlayerSizes;

const VIEW: [u32; 2] = [1280, 720];

#[test]
fn the_players_sizes_enlarge_the_widgets_and_the_subtitle_apart() {
    let mut world = World::new();
    let path = write("hud_sizes.widget", &hud());
    spawn(&mut world, &path, [0.0; 3]);
    let runtime = ensure_runtime(&mut world).expect("widgets");
    let mut scene = runtime.lock();
    scene.sync(&world);
    scene.set_presentation(false, 1, || Some(Subtitle::new("Over here")));
    // The widget's and the subtitle's primitives.
    let mut drawn = |sizes: PlayerSizes| {
        scene.set_player_sizes(sizes);
        let frame = scene
            .frame(VIEW, DVec3::ZERO, None, &no_images)
            .expect("a frame");
        let batches = &frame.screen.batches;
        assert_eq!(batches.len(), 2);
        (batches[0].primitives.clone(), batches[1].primitives.clone())
    };
    let normal = drawn(PlayerSizes::default());
    let interface = drawn(PlayerSizes {
        interface: 1.5,
        subtitles: 1.0,
    });
    assert!(interface.0 != normal.0);
    assert!(interface.1 == normal.1);
    let subtitles = drawn(PlayerSizes {
        interface: 1.0,
        subtitles: 1.5,
    });
    assert!(subtitles.0 == normal.0);
    assert!(subtitles.1 != normal.1);
}
