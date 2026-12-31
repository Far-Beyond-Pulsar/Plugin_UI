//! A world widget behind something solid cannot be pressed through it.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use glam::{DVec3, Mat4, Vec3};
use physics_api::world::{
    Blast, Filter, Found, Hit, LayerMask, Physics, PhysicsHere, Placed, Push, Ray,
};
use pulsar_scenedb::{Entity, World};
use serde_json::json;
use widget_asset::model::schema::Kind;
use widget_asset::model::{Asset, Vec2, WidgetAsset};
use widget_component::WidgetComponent;
use widget_component::interaction;
use widget_component::runtime::{PointerCamera, ensure_runtime};

const VIEW: [u32; 2] = [1280, 720];

/// Colliders met at these distances along every ray that reaches them.
#[derive(Default)]
struct Solids(Mutex<Vec<(f32, Option<Entity>)>>);

impl Solids {
    fn put(&self, at: &[(f32, Option<Entity>)]) {
        *self.0.lock().expect("lock") = at.to_vec();
    }
}

impl Physics for Solids {
    fn layers(&self, _names: &str) -> LayerMask {
        LayerMask::ALL
    }

    fn raycast(&self, ray: &Ray, filter: &Filter) -> Option<Hit> {
        self.raycast_all(ray, filter).into_iter().next()
    }

    fn raycast_all(&self, ray: &Ray, filter: &Filter) -> Vec<Hit> {
        let solids = self.0.lock().expect("lock");
        solids
            .iter()
            .filter(|(distance, object)| {
                *distance <= ray.length && !object.is_some_and(|o| filter.ignore.contains(&o))
            })
            .map(|&(distance, object)| Hit {
                found: Found {
                    object,
                    component: None,
                    layers: LayerMask::ALL,
                    surface: "default",
                },
                point: ray.origin,
                normal: Vec3::Z,
                distance,
            })
            .collect()
    }

    fn sweep(&self, _: &Placed, _: Vec3, _: f32, _: &Filter) -> Option<Hit> {
        None
    }

    fn overlaps(&self, _: &Placed, _: &Filter) -> Vec<Found> {
        Vec::new()
    }

    fn push(&self, _: Push) {}

    fn blast(&self, _: Blast) {}
}

#[test]
fn a_wall_in_front_of_a_world_widget_takes_the_pointer() {
    let mut world = World::new();
    let mut sign = WidgetAsset::new();
    sign.design_size = Vec2::new(200.0, 100.0);
    let root = sign.root.id;
    let button = add(
        &mut sign,
        root,
        Kind::Button,
        "Go",
        [0.0, 0.0, 200.0, 100.0],
    );
    set(&mut sign, button, "action", json!("go"));
    let path = write("sight_sign.widget", &sign);
    let entity = spawn(&mut world, &path, [0.0, 0.0, -5.0]);
    {
        let mut component = world.get_mut::<WidgetComponent>(entity).expect("widget");
        component.world_space = true;
        component.face_camera = false;
        component.world_width = 2.0;
    }
    let solids = Arc::new(Solids::default());
    let physics = world.spawn();
    world.insert(physics, PhysicsHere(solids.clone()));
    let runtime = ensure_runtime(&mut world).expect("widgets");

    let pressable = || {
        let mut scene = runtime.lock();
        scene.sync(&world);
        scene.frame(VIEW, DVec3::ZERO, None, &no_images);
        let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
        let proj = helio_core::depth::perspective(1.0, 16.0 / 9.0, 0.1);
        let view_proj: Mat4 = proj * view;
        scene.pointer_view = Some((
            VIEW,
            PointerCamera {
                view_proj,
                view,
                origin: DVec3::ZERO,
            },
        ));
        interaction::hit(&scene, Vec2::new(640.0, 360.0)).is_some()
    };

    assert!(pressable(), "nothing in the way");
    solids.put(&[(2.0, None)]);
    assert!(!pressable(), "a wall in front");
    assert!(
        !interaction::claims(&world, 640.0, 360.0),
        "the press is the game's"
    );
    solids.put(&[(8.0, None)]);
    assert!(pressable(), "a wall behind");
    solids.put(&[(4.89, None)]);
    assert!(pressable(), "the wall it hangs on");
    solids.put(&[(0.0, None)]);
    assert!(pressable(), "a collider around the camera");
    solids.put(&[(2.0, Some(entity))]);
    assert!(pressable(), "the object the widget is on");
}
