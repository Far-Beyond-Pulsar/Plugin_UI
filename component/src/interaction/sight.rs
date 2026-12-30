//! Whether something solid stands between the camera and a world widget, so a
//! panel behind a wall cannot be pressed through it. What is solid is what the
//! physics plugin simulates: its colliders, and ground.

use physics_api::world::{Filter, Ray};
use pulsar_scenedb::Entity;
use widget_asset::model::Vec2;

use super::pointer_ray;
use crate::runtime::{PointerCamera, WidgetScene};

/// Metres in front of the widget that do not count: a panel mounted on a wall
/// touches the wall.
const CLEARANCE: f32 = 0.02;

/// Whether a collider is in front of the point `distance` metres along the ray
/// under `pointer`, where it meets the widget on `widget`.
///
/// The widget's own object does not count, and neither does a collider the
/// camera is inside of (the player's own, in first person).
pub(super) fn blocked(
    scene: &WidgetScene,
    widget: Entity,
    camera: &PointerCamera,
    output: [u32; 2],
    pointer: Vec2,
    distance: f32,
) -> bool {
    let (Some(physics), Some(instance)) = (&scene.physics, scene.instances.get(&widget)) else {
        return false;
    };
    let length = distance - CLEARANCE;
    if length <= 0.0 {
        return false;
    }
    let (near, direction) = pointer_ray(camera, output, pointer);
    let ray = Ray::new(camera.origin + near.as_dvec3(), direction, length);
    let own = [instance.owner];
    let filter = Filter {
        ignore: &own,
        ..Filter::default()
    };
    physics
        .raycast_all(&ray, &filter)
        .iter()
        .any(|hit| hit.distance > 0.0)
}
