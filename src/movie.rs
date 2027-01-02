//! An animation of a widget as a movie: what `--render-movie` plays for a job
//! that names [`DRIVER_ID`].
//!
//! The level is the plugin's own stage ([`STAGE_LEVEL`]): a widget, a camera
//! and a pipeline that draws the screen's widgets and nothing else, so the
//! rest of the picture stays the job's background. Each frame puts the
//! animation at its time ([`WidgetComponent::seek_animation`]), which is the
//! pose the Timeline shows there and a game reaches.

use engine_fs::EmbeddedFile;
use pulsar_keyframes::ticks_to_seconds;
use pulsar_movie::{MovieDriver, Pose};
use pulsar_scenedb::{Entity, World};
use serde::Deserialize;
use widget_component::WidgetComponent;

use crate::model::{Animation, Asset, PlayMode, WidgetAsset};

/// What a job names (`MovieJob::driver`).
pub const DRIVER_ID: &str = "pulsar.ui.animation";
/// The level a job names with it.
pub const STAGE_LEVEL: &str = "plugins/UI/export/Stage.level";

/// The stage's files, by their path in the plugin's folder.
pub(crate) const STAGE: &[EmbeddedFile] = &[
    EmbeddedFile {
        path: "export/Stage.level",
        bytes: include_bytes!("../export_stage/Stage.level"),
    },
    EmbeddedFile {
        path: "export/Widgets.rendergraph",
        bytes: include_bytes!("../export_stage/Widgets.rendergraph"),
    },
];

/// The job's `driver_input`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    /// The `.widget` file, project-relative.
    widget: String,
    /// The animation: its name, or `#<id>`. Without one, the widget is drawn
    /// as it is.
    animation: Option<String>,
}

pub struct WidgetDriver {
    input: Input,
    entity: Option<Entity>,
    played: Option<Animation>,
    /// What else starts by itself, and would be seen as well.
    others: Vec<String>,
    /// What the instanced widgets play by themselves: part of the picture, so
    /// each is put at the same time.
    inner: Vec<(String, Animation)>,
}

/// How long one showing of `animation` is: there, and back again for one that
/// goes back and forth.
pub fn length(animation: &Animation) -> f64 {
    let once = ticks_to_seconds(animation.duration);
    match animation.mode {
        PlayMode::PingPong => once * 2.0,
        PlayMode::Once | PlayMode::Loop => once,
    }
}

/// The length of the showing of a widget without an animation: it does not
/// move, and a movie needs a length.
pub const STILL_LENGTH: f64 = 1.0;

/// Where one that started by itself is `time` seconds on, as a game has it.
fn running(animation: &Animation, time: f64) -> f64 {
    let once = ticks_to_seconds(animation.duration);
    match animation.mode {
        PlayMode::Once => time.min(once),
        PlayMode::Loop => time.rem_euclid(once),
        PlayMode::PingPong => place(animation, time.rem_euclid(once * 2.0)),
    }
}

/// Where `animation` is `time` seconds into its showing.
fn place(animation: &Animation, time: f64) -> f64 {
    let once = ticks_to_seconds(animation.duration);
    match animation.mode {
        PlayMode::PingPong if time > once => (once * 2.0 - time).max(0.0),
        _ => time.min(once),
    }
}

impl WidgetDriver {
    pub fn create(input: &serde_json::Value) -> Result<Box<dyn MovieDriver>, String> {
        let input: Input = serde_json::from_value(input.clone()).map_err(|e| {
            format!("`{DRIVER_ID}` needs driver_input.widget, and may have .animation: {e}")
        })?;
        Ok(Box::new(Self {
            input,
            entity: None,
            played: None,
            others: Vec::new(),
            inner: Vec::new(),
        }))
    }

    fn read(&self) -> Result<WidgetAsset, String> {
        let path = widget_component::assets::project_root().join(&self.input.widget);
        let shown = &self.input.widget;
        let text = engine_fs::virtual_fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {shown}: {e}"))?;
        let (widget, _) = WidgetAsset::parse(&text).map_err(|e| format!("{shown}: {e}"))?;
        Ok(widget)
    }
}

impl MovieDriver for WidgetDriver {
    fn prepare(&mut self, world: &mut World) -> Result<(), String> {
        let widget = self.read()?;
        let Input {
            widget: path,
            animation: wanted,
        } = &self.input;
        let played = match wanted {
            Some(wanted) => Some(
                widget
                    .animation_ref(wanted)
                    .ok_or_else(|| format!("{path} has no animation `{wanted}`"))?,
            ),
            None => None,
        };
        let id = played.map(|a| a.id);
        self.others = widget
            .animations
            .iter()
            .filter(|a| a.autoplay && Some(a.id) != id)
            .map(|a| format!("#{}", a.id.0))
            .collect();
        self.played = played.cloned();
        let loaded =
            widget_component::assets::load_from(&widget_component::assets::project_root(), path)?;
        self.inner = loaded
            .instances
            .iter()
            .flat_map(|instance| {
                let at = widget_component::events::button_id(&instance.scope);
                let starting = instance.widget.animations.iter().filter(|a| a.autoplay);
                starting.map(move |a| (format!("{at}/#{}", a.id.0), a.clone()))
            })
            .collect();
        let entity = world
            .query::<&WidgetComponent>()
            .map(|(entity, _)| entity)
            .next()
            .ok_or_else(|| format!("the level has no widget: a job names {STAGE_LEVEL}"))?;
        let mut shown = world
            .get_mut::<WidgetComponent>(entity)
            .ok_or("the stage's widget is gone")?;
        shown.widget_asset = path.as_str().into();
        self.entity = Some(entity);
        Ok(())
    }

    fn length(&self) -> f64 {
        self.played.as_ref().map_or(STILL_LENGTH, length)
    }

    fn pose(&mut self, world: &mut World, time: f64) -> Result<Pose, String> {
        let Some(entity) = self.entity else {
            return Err("the widget was not prepared".into());
        };
        for other in &self.others {
            WidgetComponent::stop_animation(world, entity, other.clone())?;
        }
        for (name, animation) in &self.inner {
            // Stopped first: one still running would move on after the seek.
            WidgetComponent::stop_animation(world, entity, name.clone())?;
            let at = running(animation, time);
            WidgetComponent::seek_animation(world, entity, name.clone(), at)?;
        }
        if let Some(played) = &self.played {
            let name = format!("#{}", played.id.0);
            WidgetComponent::seek_animation(world, entity, name, place(played, time))?;
        }
        Ok(Pose::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_input_names_a_widget_and_an_animation() {
        let create = |input| WidgetDriver::create(&input).is_ok();
        assert!(create(
            serde_json::json!({"widget": "a.widget", "animation": "Show"})
        ));
        assert!(create(serde_json::json!({"widget": "a.widget"})));
        assert!(!create(serde_json::json!({"animation": "Show"})));
        assert!(!create(serde_json::Value::Null));
    }

    #[test]
    fn a_showing_that_goes_back_and_forth_ends_where_it_began() {
        let mut widget = WidgetAsset::new();
        let id = widget.add_animation("Show");
        let animation = widget.animation_mut(id).unwrap();
        animation.duration = pulsar_keyframes::seconds_to_ticks(2.0);
        assert_eq!((length(animation), place(animation, 1.5)), (2.0, 1.5));
        assert_eq!(place(animation, 3.0), 2.0);
        animation.mode = PlayMode::PingPong;
        assert_eq!((length(animation), place(animation, 3.0)), (4.0, 1.0));
        assert_eq!(place(animation, 4.0), 0.0);
        // What an instanced widget plays by itself goes on round.
        assert_eq!(running(animation, 5.0), 1.0);
        animation.mode = PlayMode::Loop;
        assert_eq!(running(animation, 5.0), 1.0);
        animation.mode = PlayMode::Once;
        assert_eq!(running(animation, 5.0), 2.0);
    }
}
