//! A widget's animations: named clips of keys that change its properties over
//! time, and the playhead that runs one.
//!
//! The keys, their curves and the evaluation are the engine's
//! ([`pulsar_keyframes`]), the ones a sequence has. Times are in ticks. This
//! module says what a track changes, turns a property's stored value into a
//! keyed one and back, and moves a playhead; it knows no world and no clock.

use pulsar_keyframes::{evaluate, Interp, Key, Tick, Value, TICKS_PER_SECOND};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use std::collections::HashSet;

use super::geom::{json_array2, json_array4, num, Color};
use super::id::{NodeId, ParamId};
use super::schema::{PropDef, PropType, ValueClass};
use super::widget::WidgetAsset;

/// An animation's id within its widget. Never reused, so the events and script
/// nodes that name it survive a rename.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct AnimationId(pub u32);

/// What happens at the end of an animation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayMode {
    /// Stops there and keeps the last pose.
    #[default]
    Once,
    Loop,
    /// Back and forth.
    PingPong,
}

/// Which time an animation runs on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationClock {
    /// Slows with the game.
    #[default]
    Game,
    /// Real time, for a menu over a slowed game.
    Real,
}

/// A named moment; reaching it raises an event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub id: u32,
    pub t: Tick,
    pub name: String,
}

/// What a track changes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TrackTarget {
    /// A property of a node.
    Prop { node: NodeId, prop: String },
    /// A property of the place a node has in its parent (its size and position
    /// on a canvas).
    Slot { node: NodeId, slot: String },
    /// A parameter, and so everything it drives.
    Param { param: ParamId },
}

impl TrackTarget {
    pub fn node(&self) -> Option<NodeId> {
        match self {
            Self::Prop { node, .. } | Self::Slot { node, .. } => Some(*node),
            Self::Param { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: u32,
    #[serde(flatten)]
    pub target: TrackTarget,
    /// Sorted by time, one at a time.
    #[serde(default)]
    pub keys: Vec<Key>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Animation {
    pub id: AnimationId,
    pub name: String,
    /// At least one tick.
    pub duration: Tick,
    /// Frames a second the editor snaps to; playback is continuous.
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default)]
    pub mode: PlayMode,
    /// Starts whenever the widget is enabled.
    #[serde(default)]
    pub autoplay: bool,
    #[serde(default)]
    pub clock: AnimationClock,
    /// Sorted by time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<Track>,
    /// The next id of a key, a track or a marker.
    #[serde(default)]
    next_id: u32,
}

fn default_fps() -> u32 {
    Animation::DEFAULT_FPS
}

impl Animation {
    pub const DEFAULT_FPS: u32 = 60;
    pub const DEFAULT_DURATION: Tick = TICKS_PER_SECOND;

    /// Its ticks a frame.
    pub fn frame(&self) -> Tick {
        (TICKS_PER_SECOND / i64::from(self.fps.max(1))).max(1)
    }

    /// An id nothing in this animation has had.
    pub fn alloc_id(&mut self) -> u32 {
        self.next_id = self.next_id.max(1);
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn track(&self, id: u32) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_mut(&mut self, id: u32) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }

    pub fn track_of(&self, target: &TrackTarget) -> Option<&Track> {
        self.tracks.iter().find(|t| &t.target == target)
    }

    /// Key `target` at `t`, with a new track if it has none; the key's id.
    pub fn set_key(&mut self, target: &TrackTarget, t: Tick, value: Value) -> u32 {
        let index = match self.tracks.iter().position(|k| &k.target == target) {
            Some(index) => index,
            None => {
                let id = self.alloc_id();
                self.tracks.push(Track {
                    id,
                    target: target.clone(),
                    keys: Vec::new(),
                });
                self.tracks.len() - 1
            }
        };
        let id = self.alloc_id();
        let t = t.clamp(0, self.duration);
        pulsar_keyframes::set_key(&mut self.tracks[index].keys, id, t, value)
    }

    /// Add a marker at `t`; its id.
    pub fn add_marker(&mut self, t: Tick, name: &str) -> u32 {
        let id = self.alloc_id();
        self.markers.push(Marker {
            id,
            t: t.clamp(0, self.duration),
            name: name.to_string(),
        });
        self.markers.sort_by_key(|m| m.t);
        id
    }

    /// Change the length. Keys and markers past the new end are dropped.
    pub fn set_duration(&mut self, duration: Tick) {
        self.duration = duration.max(1);
        let end = self.duration;
        self.markers.retain(|m| m.t <= end);
        for track in &mut self.tracks {
            track.keys.retain(|k| k.t <= end);
        }
    }

    /// Make what was read consistent: sorted, one key a time, ids of its own.
    fn repair(&mut self) {
        self.duration = self.duration.max(1);
        self.fps = self.fps.clamp(1, 240);
        let mut seen = HashSet::from([0]);
        let ids = |a: &Self| {
            let keys = a.tracks.iter().flat_map(|t| t.keys.iter().map(|k| k.id));
            let rest = a.tracks.iter().map(|t| t.id);
            keys.chain(rest).chain(a.markers.iter().map(|m| m.id)).max()
        };
        let mut next = self.next_id.max(ids(self).unwrap_or(0) + 1);
        let mut own = |id: &mut u32| {
            if !seen.insert(*id) {
                *id = next;
                seen.insert(next);
                next += 1;
            }
        };
        for track in &mut self.tracks {
            own(&mut track.id);
            track.keys.sort_by_key(|k| k.t);
            track.keys.dedup_by_key(|k| k.t);
            track.keys.iter_mut().for_each(|k| own(&mut k.id));
        }
        self.markers.sort_by_key(|m| m.t);
        self.markers.iter_mut().for_each(|m| own(&mut m.id));
        self.next_id = next;
    }

    pub(super) fn from_json(json: &Json, notes: &mut Vec<String>) -> Option<Self> {
        match serde_json::from_value::<Self>(json.clone()) {
            Ok(mut animation) => {
                animation.repair();
                Some(animation)
            }
            Err(error) => {
                let name = json.get("name").and_then(Json::as_str).unwrap_or("?");
                notes.push(format!(
                    "animation `{name}` could not be read and was left out: {error}"
                ));
                None
            }
        }
    }
}

// ── Values ─────────────────────────────────────────────────────────────────

/// Whether a property can be animated. What is read once, or says how other
/// properties are read, cannot.
pub fn can_animate(def: &PropDef) -> bool {
    !matches!(
        def.key,
        "localize"
            | "tooltip"
            | "action"
            | "focus_up"
            | "focus_down"
            | "focus_left"
            | "focus_right"
            | "default_focus"
    )
}

/// `json`, a stored value of `class`, as a key holds it. A colour becomes its
/// four channels, 0 to 1.
pub fn to_key(class: ValueClass, json: &Json) -> Option<Value> {
    let numbers = |list: &[f32]| Value::Vector(list.iter().map(|n| f64::from(*n)).collect());
    match class {
        ValueClass::Float | ValueClass::Int => json.as_f64().map(Value::Number),
        ValueClass::Vec2 => json_array2(json).map(|v| numbers(&v)),
        ValueClass::Quad => json_array4(json).map(|v| numbers(&v)),
        ValueClass::Color => {
            Color::from_hex(json.as_str()?).map(|c| numbers(&[c.r, c.g, c.b, c.a]))
        }
        ValueClass::Bool => json.as_bool().map(Value::Bool),
        ValueClass::Text | ValueClass::Choice | ValueClass::Image => {
            json.as_str().map(|s| Value::Text(s.to_string()))
        }
    }
}

/// A keyed value as a property of `class` stores it; `None` when it is not one.
pub fn from_key(class: ValueClass, value: &Value) -> Option<Json> {
    Some(match (class, value) {
        (ValueClass::Float, Value::Number(n)) => num(*n as f32),
        (ValueClass::Int, Value::Number(n)) => json!(n.round() as i64),
        (ValueClass::Vec2, Value::Vector(v)) if v.len() == 2 => {
            json!([num(v[0] as f32), num(v[1] as f32)])
        }
        (ValueClass::Quad, Value::Vector(v)) if v.len() == 4 => {
            Json::Array(v.iter().map(|n| num(*n as f32)).collect())
        }
        (ValueClass::Color, Value::Vector(v)) if v.len() == 4 => {
            let c = |i: usize| (v[i] as f32).clamp(0.0, 1.0);
            let color = Color {
                r: c(0),
                g: c(1),
                b: c(2),
                a: c(3),
            };
            json!(color.to_hex())
        }
        (ValueClass::Bool, Value::Bool(b)) => json!(b),
        (ValueClass::Text | ValueClass::Choice | ValueClass::Image, Value::Text(s)) => json!(s),
        _ => return None,
    })
}

impl Track {
    /// The value at `t` as a property of `ty` stores it. A curve that
    /// overshoots stays within the property's limits.
    pub fn sample(&self, ty: &PropType, t: Tick) -> Option<Json> {
        let mut value = evaluate(&self.keys, t)?;
        if let Value::Number(n) = &mut value {
            match *ty {
                PropType::Float { min, max, .. } => *n = n.clamp(min.into(), max.into()),
                PropType::Int { min, max } => *n = n.clamp(min.into(), max.into()),
                _ => {}
            }
        }
        from_key(ty.class(), &value)
    }

    /// The value at `t` as a parameter of `class` holds it.
    pub fn sample_class(&self, class: ValueClass, t: Tick) -> Option<Json> {
        from_key(class, &evaluate(&self.keys, t)?)
    }
}

// ── Playing ────────────────────────────────────────────────────────────────

/// Where an animation is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Playhead {
    /// In ticks, with the part of a tick a frame ended on.
    pub t: f64,
    /// On the way back of a [`PlayMode::PingPong`].
    pub back: bool,
    /// It has just been put at `t`: what is marked there has not happened yet.
    pub fresh: bool,
}

impl Playhead {
    /// Where playing `animation` starts: its end when it runs backwards.
    pub fn start(animation: &Animation, speed: f64) -> Self {
        Self {
            t: if speed < 0.0 {
                animation.duration as f64
            } else {
                0.0
            },
            back: false,
            fresh: true,
        }
    }

    pub fn tick(&self) -> Tick {
        self.t.round() as Tick
    }

    /// Run on by `ticks` of `animation` (negative runs backwards), giving
    /// `reached` each marker it comes to, in order. Returns whether it came to
    /// the end of an animation that plays once.
    pub fn advance(
        &mut self,
        animation: &Animation,
        ticks: f64,
        mut reached: impl FnMut(&Marker),
    ) -> bool {
        if ticks == 0.0 || !ticks.is_finite() {
            return false;
        }
        let end = animation.duration.max(1) as f64;
        self.t = self.t.clamp(0.0, end);
        let mut left = ticks.abs();
        // After a hitch many rounds long, each marker is reached once or twice
        // and not hundreds of times.
        let round = match animation.mode {
            PlayMode::Once => f64::INFINITY,
            PlayMode::Loop => end,
            PlayMode::PingPong => end * 2.0,
        };
        if left > round * 2.0 {
            left = left % round + round;
        }
        loop {
            let forward = (ticks > 0.0) != self.back;
            let room = if forward { end - self.t } else { self.t };
            let step = left.min(room);
            let to = if forward {
                self.t + step
            } else {
                self.t - step
            };
            let (from, fresh) = (self.t, self.fresh);
            let passed = |m: &Marker| {
                let t = m.t as f64;
                let leaving = t == from && fresh;
                leaving
                    || if forward {
                        t > from && t <= to
                    } else {
                        t < from && t >= to
                    }
            };
            if forward {
                animation
                    .markers
                    .iter()
                    .filter(|m| passed(m))
                    .for_each(&mut reached);
            } else {
                let back = animation.markers.iter().rev();
                back.filter(|m| passed(m)).for_each(&mut reached);
            }
            self.t = to;
            self.fresh = false;
            left -= step;
            if step < room {
                return false;
            }
            match animation.mode {
                PlayMode::Once => return true,
                PlayMode::Loop => {
                    self.t = if forward { 0.0 } else { end };
                    self.fresh = true;
                }
                PlayMode::PingPong => self.back = !self.back,
            }
            if left <= 0.0 {
                return false;
            }
        }
    }
}

// ── Editing ────────────────────────────────────────────────────────────────

impl WidgetAsset {
    pub fn animation(&self, id: AnimationId) -> Option<&Animation> {
        self.animations.iter().find(|a| a.id == id)
    }

    pub fn animation_mut(&mut self, id: AnimationId) -> Option<&mut Animation> {
        self.animations.iter_mut().find(|a| a.id == id)
    }

    /// The animation a script names: by `#<id>`, `#<id>@<widget id>` or by its
    /// name. An id of another widget names nothing here.
    pub fn animation_ref(&self, reference: &str) -> Option<&Animation> {
        match super::ParameterId::parse(reference) {
            Some(by_id) => match by_id.widget {
                Some(widget) if widget != self.id.as_str() => None,
                _ => self.animation(AnimationId(by_id.id.0)),
            },
            None => self.animations.iter().find(|a| a.name == reference),
        }
    }

    /// A new, empty animation named `name` (made unique).
    pub fn add_animation(&mut self, name: &str) -> AnimationId {
        let id = AnimationId(self.alloc_animation_id());
        let name = self.unique_animation_name(name);
        self.animations.push(Animation {
            id,
            name,
            duration: Animation::DEFAULT_DURATION,
            fps: Animation::DEFAULT_FPS,
            mode: PlayMode::Once,
            autoplay: false,
            clock: AnimationClock::Game,
            markers: Vec::new(),
            tracks: Vec::new(),
            next_id: 1,
        });
        id
    }

    pub fn duplicate_animation(&mut self, id: AnimationId) -> Option<AnimationId> {
        let at = self.animations.iter().position(|a| a.id == id)?;
        let mut copy = self.animations[at].clone();
        copy.id = AnimationId(self.alloc_animation_id());
        copy.name = self.unique_animation_name(&copy.name);
        let id = copy.id;
        self.animations.insert(at + 1, copy);
        Some(id)
    }

    pub fn remove_animation(&mut self, id: AnimationId) {
        self.animations.retain(|a| a.id != id);
    }

    /// Give it a name no other has. An empty one changes nothing.
    pub fn rename_animation(&mut self, id: AnimationId, name: &str) {
        if name.trim().is_empty() || self.animation(id).is_none_or(|a| a.name == name.trim()) {
            return;
        }
        let name = self.unique_animation_name(name);
        if let Some(animation) = self.animation_mut(id) {
            animation.name = name;
        }
    }

    fn unique_animation_name(&self, name: &str) -> String {
        let taken: HashSet<String> = self.animations.iter().map(|a| a.name.clone()).collect();
        super::ops::next_free(&super::ops::sanitize_name(name, "Animation"), &taken)
    }

    /// The type of what `target` changes; `None` when it is not there, or
    /// cannot be animated.
    pub fn target_type(&self, target: &TrackTarget) -> Option<PropType> {
        match target {
            TrackTarget::Prop { node, prop } => {
                let def = self.node(*node)?.info().def(prop)?;
                can_animate(def).then_some(def.ty)
            }
            TrackTarget::Slot { node, slot } => Some(self.slot_kind_of(*node).def(slot)?.ty),
            TrackTarget::Param { .. } => None,
        }
    }

    /// The class of what `target` changes; `None` when it is not there.
    pub fn target_class(&self, target: &TrackTarget) -> Option<ValueClass> {
        match target {
            TrackTarget::Param { param } => Some(self.parameter(*param)?.class),
            other => Some(self.target_type(other)?.class()),
        }
    }

    /// What `target` holds while nothing animates it.
    pub fn target_value(&self, target: &TrackTarget) -> Option<Json> {
        match target {
            TrackTarget::Param { param } => Some(self.parameter(*param)?.default.clone()),
            TrackTarget::Prop { node, prop } => {
                Some(self.node(*node)?.view().json(prop).into_owned())
            }
            TrackTarget::Slot { node, slot } => {
                let kind = self.slot_kind_of(*node);
                Some(self.node(*node)?.slot_view(kind).json(slot).into_owned())
            }
        }
    }

    /// Whether the keys of `track` are values of what it changes.
    pub fn track_fits(&self, track: &Track) -> bool {
        self.target_class(&track.target).is_some_and(|class| {
            track
                .keys
                .iter()
                .all(|k| from_key(class, &k.value).is_some())
        })
    }

    /// Drop the tracks `gone` says have lost their target.
    pub(super) fn drop_tracks(&mut self, gone: impl Fn(&TrackTarget) -> bool) {
        for animation in &mut self.animations {
            animation.tracks.retain(|t| !gone(&t.target));
        }
    }

    /// `self` as `animation` shows it at `t`: the tree a designer previews.
    pub fn posed(&self, animation: &Animation, t: Tick) -> Self {
        let mut posed = self.clone();
        for track in &animation.tracks {
            match &track.target {
                TrackTarget::Param { param } => {
                    let Some(p) = posed.parameters.iter_mut().find(|p| p.id == *param) else {
                        continue;
                    };
                    if let Some(value) = track.sample_class(p.class, t) {
                        p.default = value;
                    }
                }
                target => {
                    let Some(value) = self.target_type(target).and_then(|ty| track.sample(&ty, t))
                    else {
                        continue;
                    };
                    let kind = target.node().map(|n| self.slot_kind_of(n));
                    let node = target.node().and_then(|n| posed.node_mut(n));
                    match (target, node, kind) {
                        (TrackTarget::Prop { prop, .. }, Some(node), _) => {
                            node.set_prop(prop, value)
                        }
                        (TrackTarget::Slot { slot, .. }, Some(node), Some(kind)) => {
                            node.set_slot(kind, slot, value)
                        }
                        _ => {}
                    }
                }
            }
        }
        posed
    }
}

/// The shapes a segment can be given, in the order an editor offers them.
pub const INTERPS: [Interp; 6] = [
    Interp::Auto,
    Interp::Ease,
    Interp::Linear,
    Interp::Step,
    Interp::User,
    Interp::Break,
];

#[cfg(test)]
mod tests {
    use super::super::{Asset, Kind};
    use super::*;

    const S: Tick = TICKS_PER_SECOND;

    fn clip(mode: PlayMode) -> Animation {
        let mut widget = WidgetAsset::new();
        let id = widget.add_animation("Show");
        let mut animation = widget.animation(id).unwrap().clone();
        animation.mode = mode;
        for (t, name) in [(0, "start"), (S / 2, "half"), (S, "end")] {
            animation.add_marker(t, name);
        }
        animation
    }

    fn run(a: &Animation, head: &mut Playhead, seconds: f64) -> (Vec<String>, bool) {
        let mut names = Vec::new();
        let done = head.advance(a, seconds * S as f64, |m| names.push(m.name.clone()));
        (names, done)
    }

    #[test]
    fn each_marker_is_reached_once_on_the_way() {
        let a = clip(PlayMode::Once);
        let mut head = Playhead::start(&a, 1.0);
        assert_eq!(
            run(&a, &mut head, 0.5),
            (vec!["start".into(), "half".into()], false)
        );
        assert_eq!(run(&a, &mut head, 0.25), (vec![], false));
        assert_eq!(run(&a, &mut head, 5.0), (vec!["end".into()], true));
        assert_eq!(head.tick(), S);

        let mut head = Playhead::start(&a, -1.0);
        let all = vec!["end".into(), "half".into(), "start".into()];
        assert_eq!(run(&a, &mut head, -1.0), (all, true));
        assert_eq!(head.tick(), 0);
    }

    #[test]
    fn loops_and_ping_pongs_go_on_from_where_the_end_was() {
        let a = clip(PlayMode::Loop);
        let mut head = Playhead::start(&a, 1.0);
        let (names, done) = run(&a, &mut head, 1.25);
        assert_eq!(names, ["start", "half", "end", "start"]);
        assert!(!done);
        assert_eq!(head.tick(), S / 4);
        // Exactly to the end: the start is still to come, and comes once.
        run(&a, &mut head, 0.75);
        assert_eq!(run(&a, &mut head, 0.1).0, ["start"]);

        let a = clip(PlayMode::PingPong);
        let mut head = Playhead::start(&a, 1.0);
        let (names, _) = run(&a, &mut head, 1.75);
        assert_eq!(names, ["start", "half", "end", "half"]);
        assert_eq!(head.tick(), S / 4);
        assert_eq!(run(&a, &mut head, 0.5).0, ["start"]);
        assert_eq!(head.tick(), S / 4);
        // Backwards undoes it.
        assert_eq!(run(&a, &mut head, -0.5).0, ["start"]);
        assert_eq!(head.tick(), S / 4);
    }

    #[test]
    fn a_long_hitch_does_not_repeat_markers_for_every_round() {
        let a = clip(PlayMode::Loop);
        let mut head = Playhead::start(&a, 1.0);
        let (names, _) = run(&a, &mut head, 10_000.25);
        assert!(names.len() <= 7, "{names:?}");
        assert_eq!(head.tick(), S / 4);
    }

    #[test]
    fn every_class_of_value_goes_into_a_key_and_back() {
        for (class, value) in [
            (ValueClass::Float, json!(0.5)),
            (ValueClass::Int, json!(7)),
            (ValueClass::Vec2, json!([1.0, 2.0])),
            (ValueClass::Quad, json!([1.0, 2.0, 3.0, 4.0])),
            (ValueClass::Color, json!("#336699cc")),
            (ValueClass::Bool, json!(true)),
            (ValueClass::Text, json!("Play")),
            (ValueClass::Choice, json!("hidden")),
            (ValueClass::Image, json!("ui/a.png")),
        ] {
            let stored = class.coerce(&value).unwrap();
            let key = to_key(class, &stored).unwrap();
            assert_eq!(from_key(class, &key), Some(stored), "{class:?}");
        }
        assert_eq!(from_key(ValueClass::Vec2, &Value::Number(1.0)), None);
    }

    fn animated() -> (WidgetAsset, NodeId, AnimationId) {
        let mut w = WidgetAsset::new();
        let text = w.new_node(Kind::Text);
        let node = text.id;
        w.add(w.root.id, None, text).unwrap();
        let id = w.add_animation("Show");
        let opacity = TrackTarget::Prop {
            node,
            prop: "opacity".into(),
        };
        let place = TrackTarget::Slot {
            node,
            slot: "offsets".into(),
        };
        let a = w.animation_mut(id).unwrap();
        a.set_key(&opacity, 0, Value::Number(0.0));
        a.set_key(&opacity, S, Value::Number(1.0));
        a.set_key(&place, 0, Value::Vector(vec![0.0, 0.0, 10.0, 10.0]));
        a.add_marker(S / 2, "Half");
        (w, node, id)
    }

    #[test]
    fn animations_round_trip_and_an_unanimated_file_keeps_its_format() {
        let (w, _, _) = animated();
        assert_eq!(w.to_json()["format"], json!(2));
        let (back, notes) = WidgetAsset::parse(&w.to_text()).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(back, w);
        let still = WidgetAsset::new().to_json();
        assert_eq!(still["format"], json!(1));
        assert!(still.get("animations").is_none());
    }

    #[test]
    fn an_animation_that_cannot_be_read_is_reported_and_the_rest_kept() {
        let (w, _, _) = animated();
        let mut json = w.to_json();
        json["animations"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "name": "Odd" }));
        json["animations"][0]["tracks"][0]["keys"][1]["id"] = json!(2);
        let (back, notes) = WidgetAsset::parse(&json.to_string()).unwrap();
        assert_eq!(back.animations.len(), 1);
        assert!(notes.iter().any(|n| n.contains("Odd")), "{notes:?}");
        let mut ids = HashSet::new();
        for key in back.animations[0].tracks.iter().flat_map(|t| &t.keys) {
            assert!(ids.insert(key.id), "ids are unique");
        }
    }

    #[test]
    fn ids_are_not_used_again_and_a_removed_target_takes_its_tracks() {
        let (mut w, node, id) = animated();
        w.remove_animation(id);
        assert_ne!(w.add_animation("Show"), id);
        let (mut w, _, id) = (animated().0, node, id);
        let undone = w.remove(node).unwrap();
        assert_eq!(undone.id, node);
        assert!(w.animation(id).unwrap().tracks.is_empty());
    }

    #[test]
    fn a_pose_shows_the_animation_without_changing_the_widget() {
        let (w, node, id) = animated();
        let posed = w.posed(w.animation(id).unwrap(), 0);
        assert_eq!(posed.node(node).unwrap().view().f32("opacity"), 0.0);
        let offsets = TrackTarget::Slot {
            node,
            slot: "offsets".into(),
        };
        assert_eq!(
            posed.target_value(&offsets),
            Some(json!([0.0, 0.0, 10.0, 10.0]))
        );
        assert_eq!(w.node(node).unwrap().view().f32("opacity"), 1.0);
    }

    #[test]
    fn a_curve_that_overshoots_stays_within_the_property() {
        let (mut w, node, id) = animated();
        let target = TrackTarget::Prop {
            node,
            prop: "opacity".into(),
        };
        let ty = w.target_type(&target).unwrap();
        let a = w.animation_mut(id).unwrap();
        let key = a.tracks[0].keys[1].id;
        pulsar_keyframes::set_tangent(
            &mut a.tracks[0].keys,
            key,
            0,
            pulsar_keyframes::Side::Arrive,
            -20.0,
        );
        for t in 0..=10 {
            let v = a.tracks[0].sample(&ty, t * S / 10).unwrap();
            assert!((0.0..=1.0).contains(&v.as_f64().unwrap()), "{v}");
        }
    }
}
