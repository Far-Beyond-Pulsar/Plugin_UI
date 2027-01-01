//! The steps `widget_animation_edit` takes, and what they do to a widget.
//!
//! They use the operations the Timeline uses. All of a call's steps are one
//! edit: one that cannot be done leaves the widget as it was.

use std::collections::BTreeSet;

use pulsar_keyframes::{seconds_to_ticks, ticks_to_seconds, Interp, Tick};
use serde::Deserialize;
use serde_json::{json, Map, Value as Json};

use super::nodes::Refused;
use crate::model::animation::{can_animate, from_key, to_key, AnimationClock};
use crate::model::{Animation, AnimationId, NodeId, PlayMode, TrackTarget, WidgetAsset};
use crate::parts::{Each, Order, Part};

/// How the value leaves a key, in the editor's words.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Easing {
    Smooth,
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    BackIn,
    BackOut,
    Hold,
}

impl Easing {
    const ALL: [(Self, Interp, &'static str); 8] = [
        (Self::Smooth, Interp::Auto, "smooth"),
        (Self::Linear, Interp::Linear, "linear"),
        (Self::EaseIn, Interp::EaseIn, "ease_in"),
        (Self::EaseOut, Interp::EaseOut, "ease_out"),
        (Self::EaseInOut, Interp::Ease, "ease_in_out"),
        (Self::BackIn, Interp::BackIn, "back_in"),
        (Self::BackOut, Interp::BackOut, "back_out"),
        (Self::Hold, Interp::Step, "hold"),
    ];

    fn interp(self) -> Interp {
        let found = Self::ALL.iter().find(|(easing, ..)| *easing == self);
        found.map_or(Interp::Auto, |(_, interp, _)| *interp)
    }

    fn name(interp: Interp) -> &'static str {
        let found = Self::ALL.iter().find(|(_, i, _)| *i == interp);
        found.map_or("custom", |(.., name)| name)
    }
}

/// How an animation runs; what is left out stays.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Run {
    name: Option<String>,
    seconds: Option<f64>,
    fps: Option<u32>,
    mode: Option<PlayMode>,
    autoplay: Option<bool>,
    clock: Option<AnimationClock>,
}

impl Run {
    fn apply(&self, animation: &mut Animation) -> Result<(), String> {
        if let Some(seconds) = self.seconds {
            if !(0.01..=3600.0).contains(&seconds) {
                return Err("`seconds` must be 0.01 to 3600".into());
            }
            animation.duration = seconds_to_ticks(seconds).max(1);
        }
        if let Some(fps) = self.fps {
            if !(1..=240).contains(&fps) {
                return Err("`fps` must be 1 to 240".into());
            }
            animation.fps = fps;
        }
        animation.mode = self.mode.unwrap_or(animation.mode);
        animation.autoplay = self.autoplay.unwrap_or(animation.autoplay);
        animation.clock = self.clock.unwrap_or(animation.clock);
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Step {
    /// A new animation, which the steps after it change.
    Create(Run),
    /// How the animation runs, and its name.
    Set(Run),
    /// A copy, which the steps after it change.
    Duplicate {},
    /// The animation itself.
    Remove {},
    Key {
        target: TrackTarget,
        seconds: f64,
        /// As the property stores it; left out, what it is at rest.
        value: Option<Json>,
        easing: Option<Easing>,
    },
    Marker {
        seconds: f64,
        name: String,
    },
    /// Take keys and markers out.
    RemoveKeys {
        ids: BTreeSet<u32>,
    },
    /// Move keys and markers together.
    Move {
        ids: BTreeSet<u32>,
        by_seconds: f64,
    },
    Ease {
        ids: BTreeSet<u32>,
        easing: Easing,
    },
    RemoveTrack {
        track: u32,
    },
    /// Letters, words, lines or children one after another; without `part`,
    /// the widget as a whole again.
    Parts {
        track: u32,
        part: Option<Part>,
        #[serde(default)]
        delay_seconds: f64,
        #[serde(default)]
        order: Order,
        #[serde(default)]
        spread: bool,
    },
}

fn ticks(seconds: f64) -> Result<Tick, String> {
    if !seconds.is_finite() || seconds.abs() > 3600.0 {
        return Err(format!("{seconds} is no time in seconds"));
    }
    Ok(seconds_to_ticks(seconds))
}

/// Refuse ids that are not of a key or a marker of `animation`.
fn known(animation: &Animation, ids: &BTreeSet<u32>) -> Result<(), String> {
    let keys = animation.tracks.iter().flat_map(|t| &t.keys).map(|k| k.id);
    let all: BTreeSet<u32> = keys.chain(animation.markers.iter().map(|m| m.id)).collect();
    match ids.iter().find(|id| !all.contains(id)) {
        Some(id) => Err(format!("no key or marker has the id {id}")),
        None => Ok(()),
    }
}

/// Why `target` cannot be animated, if it cannot.
fn check_target(widget: &WidgetAsset, target: &TrackTarget) -> Result<(), String> {
    if let TrackTarget::Prop { node, prop } = target {
        if let Some(parameter) = widget.driver_of(*node, prop) {
            let (name, id) = (&parameter.name, parameter.id.0);
            return Err(format!(
                "`{prop}` of node {} is set by the parameter `{name}`: animate {{\"param\": {id}}}",
                node.0
            ));
        }
    }
    match widget.target_class(target) {
        Some(_) => Ok(()),
        None => Err(format!(
            "{} is not there or cannot be animated; widget_inspect with `node` lists what can",
            json!(target)
        )),
    }
}

/// Do `steps` to the animation `on`; the one they ended with, if it is left.
/// `widget` is only good to keep when all could be done. `refused` is what
/// [`super::nodes::refused`] says of the steps.
pub(super) fn run(
    widget: &mut WidgetAsset,
    refused: &Refused,
    mut on: Option<AnimationId>,
    steps: &[Step],
) -> Result<Option<AnimationId>, String> {
    for (n, step) in steps.iter().enumerate() {
        on = one(widget, refused, on, step).map_err(|why| format!("step {}: {why}", n + 1))?;
    }
    Ok(on)
}

fn one(
    widget: &mut WidgetAsset,
    refused: &Refused,
    on: Option<AnimationId>,
    step: &Step,
) -> Result<Option<AnimationId>, String> {
    if let Step::Create(run) = step {
        let id = widget.add_animation(run.name.as_deref().unwrap_or("Animation"));
        run.apply(widget.animation_mut(id).ok_or("it was not made")?)?;
        return Ok(Some(id));
    }
    let id = on.ok_or("say which `animation`, or begin with `create`")?;
    let changed = |widget: &mut WidgetAsset, change: &dyn Fn(&mut Animation)| {
        widget.animation_mut(id).map(change);
    };
    let animation = widget.animation(id).ok_or("the animation is gone")?;
    match step {
        Step::Create(_) => {}
        Step::Set(run) => {
            if let Some(name) = &run.name {
                widget.rename_animation(id, name);
            }
            run.apply(widget.animation_mut(id).ok_or("the animation is gone")?)?;
        }
        Step::Duplicate {} => return Ok(widget.duplicate_animation(id)),
        Step::Remove {} => {
            widget.remove_animation(id);
            return Ok(None);
        }
        Step::Key {
            target,
            seconds,
            value,
            easing,
        } => {
            check_target(widget, target)?;
            let t = ticks(*seconds)?;
            if !(0..=animation.duration).contains(&t) {
                let end = ticks_to_seconds(animation.duration);
                return Err(format!(
                    "{seconds} s is outside the animation, 0 to {end} s"
                ));
            }
            let class = widget.target_class(target).ok_or("it is not there")?;
            if let Some(value) = value {
                super::nodes::usable(refused, class, value)?;
            }
            let value = value.clone().or_else(|| widget.target_value(target));
            let value = value.unwrap_or_default();
            let key = to_key(class, &value).ok_or_else(|| {
                let (now, name) = (widget.target_value(target), class.label());
                let now = now.unwrap_or_default();
                format!("{value} is no {name}; at rest it is {now}")
            })?;
            changed(widget, &|a| {
                let key = a.set_key(target, t, key.clone());
                if let Some(easing) = easing {
                    a.set_interp(&[key].into(), easing.interp());
                }
            });
        }
        Step::Marker { seconds, name } => {
            let t = ticks(*seconds)?;
            changed(widget, &|a| {
                a.add_marker(t, name);
            });
        }
        Step::RemoveKeys { ids } => {
            known(animation, ids)?;
            changed(widget, &|a| a.remove(ids));
        }
        Step::Move { ids, by_seconds } => {
            known(animation, ids)?;
            let by = ticks(*by_seconds)?;
            changed(widget, &|a| a.move_by(ids, by));
        }
        Step::Ease { ids, easing } => {
            known(animation, ids)?;
            changed(widget, &|a| a.set_interp(ids, easing.interp()));
        }
        Step::RemoveTrack { track } => {
            animation.track(*track).ok_or("no such track")?;
            changed(widget, &|a| a.tracks.retain(|t| t.id != *track));
        }
        Step::Parts {
            track,
            part,
            delay_seconds,
            order,
            spread,
        } => {
            let found = animation.track(*track).ok_or("no such track")?;
            let can = widget.parts_of(&found.target);
            if let Some(part) = part.filter(|part| !can.contains(part)) {
                return Err(format!(
                    "this track cannot move {}; it can move {}",
                    json!(part),
                    json!(can)
                ));
            }
            let delay = ticks(*delay_seconds)?.max(0);
            let each = part.map(|part| Each {
                part,
                delay,
                order: *order,
                spread: *spread,
            });
            changed(widget, &|a| {
                if let Some(track) = a.track_mut(*track) {
                    track.each = each;
                }
            });
        }
    }
    Ok(Some(id))
}

// ── Telling ─────────────────────────────────────────────────────────────────

/// An animation with every track, key and marker; times in seconds.
pub(super) fn describe(widget: &WidgetAsset, animation: &Animation) -> Json {
    let tracks: Vec<Json> = animation
        .tracks
        .iter()
        .map(|track| {
            let class = widget.target_class(&track.target);
            let keys: Vec<Json> = track
                .keys
                .iter()
                .map(|key| {
                    json!({
                        "id": key.id,
                        "seconds": ticks_to_seconds(key.t),
                        "value": class.and_then(|class| from_key(class, &key.value)),
                        "easing": Easing::name(key.interp),
                    })
                })
                .collect();
            let mut told = json!({ "id": track.id, "target": track.target, "keys": keys });
            if let Some(each) = track.each {
                told["parts"] = json!({
                    "part": each.part,
                    "delay_seconds": ticks_to_seconds(each.delay),
                    "order": each.order,
                    "spread": each.spread,
                });
            }
            if !widget.track_fits(track) {
                told["problem"] = json!("its keys do not fit what it changes, so it does nothing");
            }
            told
        })
        .collect();
    let markers = animation.markers.iter().map(|marker| {
        json!({ "id": marker.id, "seconds": ticks_to_seconds(marker.t), "name": marker.name })
    });
    let mut told = summary(animation);
    told["tracks"] = json!(tracks);
    told["markers"] = markers.collect();
    told
}

/// How an animation is named and runs.
pub(super) fn summary(animation: &Animation) -> Json {
    json!({
        "id": format!("#{}", animation.id.0),
        "name": animation.name,
        "seconds": ticks_to_seconds(animation.duration),
        "fps": animation.fps,
        "mode": animation.mode,
        "autoplay": animation.autoplay,
        "clock": animation.clock,
    })
}

/// What of `node` can be animated, with what it holds at rest.
pub(super) fn animatable(widget: &WidgetAsset, node: NodeId) -> Result<Json, String> {
    let found = widget.node(node).ok_or("no such node")?;
    let one = |target: TrackTarget| -> Option<(String, Json)> {
        let class = widget.target_class(&target)?;
        let key = match &target {
            TrackTarget::Prop { prop, .. } => prop.clone(),
            TrackTarget::Slot { slot, .. } => slot.clone(),
            TrackTarget::Param { .. } => return None,
        };
        let mut told = json!({ "type": class.label(), "value": widget.target_value(&target) });
        let parts = widget.parts_of(&target);
        if !parts.is_empty() {
            told["parts"] = json!(parts);
        }
        if let TrackTarget::Prop { node, prop } = &target {
            if let Some(parameter) = widget.driver_of(*node, prop) {
                told["set_by_param"] = json!(parameter.id);
            }
        }
        Some((key, told))
    };
    let props = found.info().props.iter().filter(|def| can_animate(def));
    let props: Map<_, _> = props
        .filter_map(|def| {
            let prop = def.key.to_string();
            one(TrackTarget::Prop { node, prop })
        })
        .collect();
    let slots = widget.slot_kind_of(node).props().iter();
    let slots: Map<_, _> = slots
        .filter_map(|def| {
            let slot = def.key.to_string();
            one(TrackTarget::Slot { node, slot })
        })
        .collect();
    Ok(
        json!({ "id": node, "name": found.name, "kind": found.kind.key(), "prop": props, "slot": slots }),
    )
}

/// What each track of `animation` gives its target at `t`.
pub(super) fn sample(widget: &WidgetAsset, animation: &Animation, seconds: f64) -> Json {
    let t = seconds_to_ticks(seconds).clamp(0, animation.duration);
    let values = animation.tracks.iter().map(|track| {
        json!({
            "track": track.id,
            "target": track.target,
            "value": widget.track_value(track, t),
        })
    });
    json!({ "seconds": ticks_to_seconds(t), "values": values.collect::<Vec<_>>() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::schema::ValueClass;
    use crate::model::{Asset as _, Kind};

    fn text() -> (WidgetAsset, u32) {
        let mut widget = WidgetAsset::new();
        let node = widget.new_node(Kind::Text);
        let (id, root) = (node.id, widget.root.id);
        widget.add(root, None, node).unwrap();
        (widget, id.0)
    }

    fn steps(json: Json) -> Result<Vec<Step>, String> {
        serde_json::from_value(json).map_err(|e| e.to_string())
    }

    #[test]
    fn a_title_that_comes_in_letter_by_letter_is_one_call() {
        let (mut widget, node) = text();
        let steps = steps(json!([
            {"create": {"name": "Show", "seconds": 2, "autoplay": true}},
            {"key": {"target": {"node": node, "prop": "opacity"}, "seconds": 0, "value": 0, "easing": "ease_out"}},
            {"key": {"target": {"node": node, "prop": "opacity"}, "seconds": 0.5}},
            {"parts": {"track": 1, "part": "letter", "delay_seconds": 0.05}},
            {"marker": {"seconds": 0.5, "name": "Landed"}},
        ]))
        .unwrap();
        let id = run(&mut widget, &Refused::new(), None, &steps)
            .unwrap()
            .unwrap();
        let animation = widget.animation(id).unwrap();
        let told = describe(&widget, animation);
        assert_eq!(
            (&told["name"], &told["seconds"]),
            (&json!("Show"), &json!(2.0))
        );
        let track = &told["tracks"][0];
        assert_eq!(track["keys"][0]["easing"], "ease_out");
        assert_eq!(track["keys"][1]["value"], json!(1.0), "what it is at rest");
        assert_eq!(track["parts"]["part"], "letter");
        assert_eq!(told["markers"][0]["name"], "Landed");
        let half = sample(&widget, animation, 0.25);
        let value = half["values"][0]["value"].as_f64().unwrap();
        assert!(value > 0.5 && value < 1.0, "{value}");
        let again = WidgetAsset::parse(&widget.to_text()).unwrap().0;
        assert_eq!(again.animations, widget.animations);
    }

    #[test]
    fn what_cannot_be_done_says_why() {
        let (mut widget, node) = text();
        let mut wrong = |json: Json| {
            let steps = steps(json).unwrap();
            run(&mut widget, &Refused::new(), None, &steps).unwrap_err()
        };
        let key = |prop: &str, seconds: f64, value: Json| json!([{"create": {}}, {"key": {"target": {"node": node, "prop": prop}, "seconds": seconds, "value": value}}]);
        assert!(wrong(key("opacity", 0.0, json!("red"))).contains("is no Number"));
        assert!(wrong(key("opacity", 2.0, json!(1))).contains("outside"));
        assert!(wrong(key("localize", 0.0, json!(true))).contains("cannot be animated"));
        assert!(wrong(json!([{"create": {}}, {"remove_keys": {"ids": [9]}}])).contains("step 2"));
        assert!(wrong(json!([{"remove": {}}])).contains("which `animation`"));
        // A name that is not known is refused, not left out in silence.
        assert!(steps(json!([{"set": {"speed": -1}}])).is_err());
        assert!(
            steps(json!([{"key": {"target": {"param": 1}, "seconds": 0, "ease": "x"}}])).is_err()
        );
    }

    #[test]
    fn an_image_key_is_named_within_the_project() {
        let mut widget = WidgetAsset::new();
        let node = widget.new_node(Kind::Image);
        let (id, root) = (node.id, widget.root.id);
        widget.add(root, None, node).unwrap();
        let steps = steps(json!([
            {"create": {}},
            {"key": {"target": {"node": id.0, "prop": "source"}, "seconds": 0, "value": "../a.png"}},
        ]))
        .unwrap();
        let why = run(&mut widget, &Refused::new(), None, &steps).unwrap_err();
        assert!(why.contains("outside the project"), "{why}");
    }

    #[test]
    fn a_property_set_by_a_parameter_points_at_the_parameter() {
        let (mut widget, node) = text();
        let told = animatable(&widget, NodeId(node)).unwrap();
        assert_eq!(told["prop"]["opacity"]["type"], "Number");
        assert!(told["prop"].get("localize").is_none());
        let parameter = widget.add_parameter("Fade", ValueClass::Float);
        widget.link_parameter(parameter, NodeId(node), "opacity");
        let steps = steps(json!([
            {"create": {}},
            {"key": {"target": {"node": node, "prop": "opacity"}, "seconds": 0}},
        ]))
        .unwrap();
        let why = run(&mut widget, &Refused::new(), None, &steps).unwrap_err();
        assert!(why.contains("Fade"), "{why}");
    }
}
