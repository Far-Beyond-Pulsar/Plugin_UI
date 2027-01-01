//! Playing a widget's animations.
//!
//! What plays, and where each is, is part of the component
//! ([`Animations`]); [`system`] moves it on each frame and raises the events.
//! The retained tree takes the pose from there ([`crate::runtime`]). A frame
//! in which nothing plays and no widget changed reads no component.
//!
//! A widget plays its own animations and those of the widgets it instances,
//! at any depth, each on the instance it belongs to
//! ([`LoadedWidget::find_animation`]).
//!
//! An animation starts when a script plays it, or by itself whenever its
//! widget is enabled. What a script asks before the widget has loaded, or
//! while it is off, waits for it. A finished or paused one goes on holding its
//! pose until it is stopped; of two that change one thing, the one started
//! last is seen.

use pulsar_findings::Message;
use pulsar_keyframes::TICKS_PER_SECOND;
use pulsar_scenedb::{ChangeCursor, ChangeRead, ComponentChange, Entity, World};
use pulsar_world_registry::SystemContext;
use pulsar_world_registry::pulsar_scene_model::presentation;
use widget_asset::model::animation::{Animation, AnimationClock, AnimationId, Playhead};
use widget_asset::model::{NodeId, WidgetId};
use widget_asset::resolve::Scope;

use crate::assets::LoadedWidget;
use crate::component::WidgetComponent;
use crate::events;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Playing,
    Paused,
    /// At its end, holding the last pose.
    Finished,
    /// Shows nothing; only its speed is kept.
    Stopped,
}

/// One animation of a widget, or of one it instances.
#[derive(Clone, Debug, PartialEq)]
pub struct Playback {
    /// The instance it plays on; empty for the widget's own.
    pub scope: Scope,
    pub id: AnimationId,
    pub status: Status,
    pub head: Playhead,
    /// 1 is as authored; below 0 runs backwards.
    pub speed: f64,
}

/// What a script asks of an animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    /// Go on from where it was paused, else run from its start (its end when
    /// the speed is negative).
    Play,
    Pause,
    /// Stop, and show the widget as it is without it.
    Stop,
    /// Put it at this many seconds. One that was not playing holds there.
    Seek(f64),
    Speed(f64),
}

/// The animations of one widget component.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Animations {
    /// In the order they were started.
    playbacks: Vec<Playback>,
    /// Asked for while there was nothing to play it.
    waiting: Vec<(String, Request)>,
    /// The widget the playbacks are of, once it is loaded and enabled.
    of: Option<WidgetId>,
}

impl Animations {
    /// Those that show a pose, the last started last.
    pub fn posed(&self) -> impl Iterator<Item = &Playback> {
        let all = self.playbacks.iter();
        all.filter(|p| p.status != Status::Stopped)
    }

    /// The widget's own animation `id`.
    pub fn playback(&self, id: AnimationId) -> Option<&Playback> {
        self.playback_in(&[], id)
    }

    /// The animation `id` of the instance at `scope`.
    pub fn playback_in(&self, scope: &[NodeId], id: AnimationId) -> Option<&Playback> {
        let at = self.position(scope, id)?;
        self.playbacks.get(at)
    }

    fn position(&self, scope: &[NodeId], id: AnimationId) -> Option<usize> {
        let mut all = self.playbacks.iter();
        all.position(|p| p.id == id && *p.scope == *scope)
    }

    fn is_playing(&self) -> bool {
        self.playbacks.iter().any(|p| p.status == Status::Playing)
    }

    fn take(&mut self, scope: &Scope, animation: &Animation, request: Request) {
        let at = self.position(scope, animation.id);
        let mut playback = match at {
            Some(at) => self.playbacks[at].clone(),
            None => Playback {
                scope: scope.clone(),
                id: animation.id,
                status: Status::Stopped,
                head: Playhead::start(animation, 1.0),
                speed: 1.0,
            },
        };
        match request {
            Request::Play => {
                if playback.status != Status::Paused {
                    playback.head = Playhead::start(animation, playback.speed);
                    // The last started is seen over the others.
                    if let Some(at) = at {
                        self.playbacks.remove(at);
                    }
                    playback.status = Status::Playing;
                    self.playbacks.push(playback);
                    return;
                }
                playback.status = Status::Playing;
            }
            Request::Pause => {
                if playback.status == Status::Playing {
                    playback.status = Status::Paused;
                }
            }
            Request::Stop => playback.status = Status::Stopped,
            Request::Seek(seconds) => {
                playback.head = Playhead {
                    t: (seconds * TICKS_PER_SECOND as f64).clamp(0.0, animation.duration as f64),
                    back: false,
                    fresh: false,
                };
                if playback.status != Status::Playing {
                    playback.status = Status::Paused;
                }
            }
            Request::Speed(speed) => playback.speed = speed,
        }
        let is_default = playback.status == Status::Stopped && playback.speed == 1.0;
        match at {
            Some(at) if is_default => {
                self.playbacks.remove(at);
            }
            Some(at) => self.playbacks[at] = playback,
            None if is_default => {}
            None => self.playbacks.push(playback),
        }
    }

    fn wait(&mut self, name: String, request: Request) {
        // Only what still matters is kept, so asking each frame adds nothing.
        self.waiting.retain(|(of, earlier)| {
            let undone = match request {
                Request::Play | Request::Stop => !matches!(earlier, Request::Speed(_)),
                _ => std::mem::discriminant(earlier) == std::mem::discriminant(&request),
            };
            *of != name || !undone
        });
        self.waiting.push((name, request));
    }
}

impl WidgetComponent {
    /// Ask `request` of the animation `name` (its name, or `#<id>`) of the
    /// widget on `entity`. A wrong name is reported once and changes nothing.
    pub fn animate(
        world: &mut World,
        entity: Entity,
        name: &str,
        request: Request,
    ) -> Result<(), String> {
        if let Request::Seek(n) | Request::Speed(n) = request
            && !n.is_finite()
        {
            return Err(format!("{n} is not a time or speed for `{name}`"));
        }
        let component = world
            .get::<WidgetComponent>(entity)
            .ok_or("the object has no widget component")?;
        let ready = component.animations.of.is_some() && component.enabled;
        let Some((_, widget)) = component.loaded().filter(|_| ready) else {
            let mut component = world
                .get_mut::<WidgetComponent>(entity)
                .ok_or("the object has no widget component")?;
            component.animations.wait(name.to_owned(), request);
            return Ok(());
        };
        let widget = widget.clone();
        let Some((scope, animation)) = widget.find_animation(name) else {
            component.report_animation(name);
            return Ok(());
        };
        let held = component.animations.playback_in(&scope, animation.id);
        let speed = held.map_or(1.0, |p| p.speed);
        let has_effect = match request {
            Request::Speed(to) => to != speed,
            Request::Stop => held.is_some_and(|p| p.status != Status::Stopped),
            Request::Pause => held.is_some_and(|p| p.status == Status::Playing),
            Request::Play | Request::Seek(_) => true,
        };
        if has_effect && let Some(mut component) = world.get_mut::<WidgetComponent>(entity) {
            component.animations.take(&scope, animation, request);
        }
        Ok(())
    }

    /// Whether the animation `name` is running, or will as soon as the widget
    /// is loaded and enabled.
    pub fn is_animating(&self, name: &str) -> bool {
        let Some((_, widget)) = self.loaded().filter(|_| self.animations.of.is_some()) else {
            let asked = self.animations.waiting.iter().rev();
            let last = asked
                .filter(|(of, _)| of == name)
                .find(|(_, r)| matches!(r, Request::Play | Request::Pause | Request::Stop));
            return last.is_some_and(|(_, r)| *r == Request::Play);
        };
        match widget.find_animation(name) {
            Some((scope, animation)) => self
                .animations
                .playback_in(&scope, animation.id)
                .is_some_and(|p| p.status == Status::Playing),
            None => {
                self.report_animation(name);
                false
            }
        }
    }

    fn report_animation(&self, name: &str) {
        let asset: &str = &self.widget_asset;
        crate::report::once(
            format!("animation|{asset}|{name}"),
            asset,
            Message::new(
                "UiEditor.Problem.NoAnimationNamed",
                "Widget %{path} has no animation `%{name}`",
            )
            .with("path", asset)
            .with("name", name),
            Message::new(
                "UiEditor.Problem.AnimationIgnored",
                "A script plays or reads an animation the widget does not have; it was ignored.",
            ),
        );
    }

    /// Whether [`settle`] has anything to do.
    fn animations_differ(&self) -> bool {
        let widget = self.loaded().filter(|_| self.enabled);
        self.animations.of.as_ref() != widget.map(|(_, w)| &w.asset.id)
    }

    /// The widget was enabled or loaded, or is no more.
    fn settle_animations(&mut self) {
        let widget = self
            .loaded()
            .filter(|_| self.enabled)
            .map(|(_, w)| w.clone());
        let animations = &mut self.animations;
        animations.playbacks.clear();
        animations.of = widget.as_ref().map(|w| w.asset.id.clone());
        let Some(widget) = widget else {
            return;
        };
        // The widget's own last: what it changes is seen over an instance's.
        let inner = widget.instances.iter().map(|i| (i.scope.clone(), &i.widget));
        for (scope, asset) in inner.chain([(Scope::from([]), &widget.asset)]) {
            for animation in asset.animations.iter().filter(|a| a.autoplay) {
                animations.take(&scope, animation, Request::Play);
            }
        }
        for (name, request) in std::mem::take(&mut animations.waiting) {
            match widget.find_animation(&name) {
                Some((scope, animation)) => self.animations.take(&scope, animation, request),
                None => self.report_animation(&name),
            }
        }
    }
}

/// An event of an animation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    Finished,
    /// The marker with this id was reached.
    Marker(u32),
}

/// What the system keeps between frames.
#[derive(Default)]
struct Motion {
    widgets: Option<ChangeCursor>,
    changed: Vec<ComponentChange>,
    playing: Vec<Entity>,
    happened: Vec<(Scope, AnimationId, Moment)>,
}

/// Move every playing animation on and raise what it comes to.
pub fn system(context: &mut SystemContext<'_>) {
    let motion = context
        .runtime
        .scope_mut()
        .get_or_insert_with(Motion::default);
    let world = &mut *context.world;
    motion.changed.clear();
    let all = match &mut motion.widgets {
        None => {
            motion.widgets = Some(world.open_change_cursor::<WidgetComponent>());
            true
        }
        Some(cursor) => world.read_changes(cursor, &mut motion.changed) != ChangeRead::Complete,
    };
    if all {
        motion.playing.clear();
        let widgets: Vec<Entity> = world
            .query::<&WidgetComponent>()
            .map(|(entity, _)| entity)
            .collect();
        for entity in widgets {
            look(world, entity, &mut motion.playing);
        }
    } else {
        for change in &motion.changed {
            look(world, change.entity, &mut motion.playing);
        }
    }
    if motion.playing.is_empty() {
        return;
    }
    let game = f64::from(context.delta_seconds);
    let real = presentation::get(world).map_or(game, |p| f64::from(p.unscaled_delta_seconds()));
    let happened = &mut motion.happened;
    motion.playing.retain(|entity| {
        let Some(mut component) = world.get_mut::<WidgetComponent>(*entity) else {
            return false;
        };
        let Some(widget) = component.loaded().map(|(_, w)| w.clone()) else {
            return false;
        };
        happened.clear();
        run(
            &mut component.animations,
            &widget,
            [game, real],
            happened,
        );
        let goes_on = component.animations.is_playing();
        drop(component);
        for (scope, id, moment) in happened.iter() {
            let name = events::nested_animation_event_name(&widget.asset.id, scope, *id, *moment);
            pulsar_world_registry::queue_component_event(world, *entity, name, Vec::new());
        }
        goes_on
    });
}

/// Take in a changed widget.
fn look(world: &mut World, entity: Entity, playing: &mut Vec<Entity>) {
    let differs = world
        .get::<WidgetComponent>(entity)
        .is_some_and(WidgetComponent::animations_differ);
    if differs && let Some(mut component) = world.get_mut::<WidgetComponent>(entity) {
        component.settle_animations();
    }
    let plays = world
        .get::<WidgetComponent>(entity)
        .is_some_and(|c| c.animations.is_playing());
    if plays && !playing.contains(&entity) {
        playing.push(entity);
    }
}

fn run(
    animations: &mut Animations,
    widget: &LoadedWidget,
    [game, real]: [f64; 2],
    happened: &mut Vec<(Scope, AnimationId, Moment)>,
) {
    // A changed file can have lost an animation.
    let playbacks = &mut animations.playbacks;
    let animation_of = |p: &Playback| widget.widget_at(&p.scope)?.animation(p.id);
    playbacks.retain(|p| animation_of(p).is_some());
    for playback in playbacks.iter_mut() {
        let Some(animation) = animation_of(playback) else {
            continue;
        };
        if playback.status != Status::Playing {
            continue;
        }
        let seconds = match animation.clock {
            AnimationClock::Game => game,
            AnimationClock::Real => real,
        };
        let ticks = seconds * playback.speed * TICKS_PER_SECOND as f64;
        let done = playback.head.advance(animation, ticks, |marker| {
            let moment = Moment::Marker(marker.id);
            happened.push((playback.scope.clone(), animation.id, moment));
        });
        if done {
            playback.status = Status::Finished;
            happened.push((playback.scope.clone(), animation.id, Moment::Finished));
        }
    }
}
