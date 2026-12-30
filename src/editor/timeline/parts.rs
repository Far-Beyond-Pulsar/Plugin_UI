//! How a track moves the parts of its widget: together, or one after another.
//! The bar shows it for the track whose keys are selected, so a click on a
//! track's name brings it up.

use gpui::*;
use pulsar_keyframes::{seconds_to_ticks, ticks_to_seconds, Tick, TICKS_PER_SECOND};
use ui::button::{Button, ButtonVariants};
use ui::input::NumberInput;
use ui::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use ui::Sizable;

use crate::model::animation::Track;
use crate::model::Animation;
use crate::parts::{Each, Order, Part};

use super::super::commands::Ctx;
use super::super::fields::NumberSpec;
use super::toolbar::labelled;
use super::TimelinePanel;

/// How much later each part moves until the author says: quick enough for the
/// letters of a title.
const DELAY: Tick = TICKS_PER_SECOND / 20;

const ORDERS: [Order; 5] = [
    Order::Forward,
    Order::Backward,
    Order::Center,
    Order::Edges,
    Order::Random,
];

pub(super) fn part_label(part: Option<Part>) -> String {
    let key = match part {
        None => "UiEditor.Timeline.Whole",
        Some(Part::Letter) => "UiEditor.Timeline.Letters",
        Some(Part::Word) => "UiEditor.Timeline.Words",
        Some(Part::Line) => "UiEditor.Timeline.Lines",
        Some(Part::Child) => "UiEditor.Timeline.Children",
    };
    rust_i18n::t!(key).to_string()
}

fn order_label(order: Order) -> String {
    let key = match order {
        Order::Forward => "UiEditor.Timeline.Forward",
        Order::Backward => "UiEditor.Timeline.Backward",
        Order::Center => "UiEditor.Timeline.FromMiddle",
        Order::Edges => "UiEditor.Timeline.FromEnds",
        Order::Random => "UiEditor.Timeline.Mixed",
    };
    rust_i18n::t!(key).to_string()
}

fn set_each(ctx: &Ctx, track: u32, group: Option<&'static str>, each: Option<Each>, cx: &mut App) {
    ctx.edit_animation("UiEditor.Edit.TrackParts", group, cx, |a| {
        if let Some(track) = a.track_mut(track) {
            track.each = each;
        }
    });
}

impl TimelinePanel {
    /// The one track that all selected keys are on.
    fn selected_track<'a>(&self, animation: &'a Animation) -> Option<&'a Track> {
        let on = |t: &&Track| t.keys.iter().any(|k| self.selected.contains(&k.id));
        let mut tracks = animation.tracks.iter().filter(on);
        let track = tracks.next()?;
        tracks.next().is_none().then_some(track)
    }

    pub(super) fn parts(
        &mut self,
        animation: &Animation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(track) = self.selected_track(animation) else {
            return Vec::new();
        };
        let offered = self.ctx.widget(cx).parts_of(&track.target);
        if offered.is_empty() {
            return Vec::new();
        }
        let (id, each) = (track.id, track.each);
        let ctx = self.ctx.clone();
        let what = Button::new("motion-parts")
            .label(part_label(each.map(|each| each.part)))
            .outline()
            .small()
            .tooltip(rust_i18n::t!("UiEditor.Timeline.PartsTip").to_string())
            .popup_menu(move |menu, _, _| parts_menu(menu, &ctx, id, each, offered))
            .into_any_element();
        let Some(each) = each else {
            return vec![what];
        };
        let animation = animation.id;
        let seconds = |each: Each| ticks_to_seconds(each.delay) as f32;
        let now = move |this: &Self, cx: &App| {
            let animation = this.ctx.widget(cx).animation(animation)?;
            animation.track(id)?.each
        };
        let delay = self.fields.number(
            format!("ad:{}:{id}", animation.0),
            NumberSpec {
                step: 0.01,
                min: 0.0,
                max: 60.0,
                decimals: 3,
            },
            Some(seconds(each)),
            move |this, cx| now(this, cx).map(seconds),
            move |this, value, cx| {
                if let Some(each) = now(this, cx) {
                    let delay = seconds_to_ticks(value.into()).max(0);
                    let each = Some(Each { delay, ..each });
                    set_each(&this.ctx, id, Some("delay"), each, cx);
                }
            },
            window,
            cx,
        );
        let delay = labelled(
            rust_i18n::t!("UiEditor.Timeline.Delay").to_string(),
            div().w(px(96.0)).child(NumberInput::new(&delay).small()),
            cx,
        );
        vec![what, delay.into_any_element()]
    }
}

/// Which parts a track moves on their own, which goes first, and how they share
/// the time.
fn parts_menu(
    mut menu: PopupMenu,
    ctx: &Ctx,
    track: u32,
    now: Option<Each>,
    offered: &[Part],
) -> PopupMenu {
    let item = |label: String, on: bool, each: Option<Each>| {
        let ctx = ctx.clone();
        PopupMenuItem::new(label)
            .checked(on)
            .on_click(move |_, _, cx| set_each(&ctx, track, None, each, cx))
    };
    menu = menu.item(item(part_label(None), now.is_none(), None));
    for part in offered.iter().copied() {
        let each = now.unwrap_or(Each {
            part,
            delay: DELAY,
            order: Order::default(),
            spread: false,
        });
        let on = now.is_some_and(|each| each.part == part);
        menu = menu.item(item(
            part_label(Some(part)),
            on,
            Some(Each { part, ..each }),
        ));
    }
    let Some(now) = now else {
        return menu;
    };
    menu = menu.separator();
    for order in ORDERS {
        let each = Each { order, ..now };
        menu = menu.item(item(order_label(order), now.order == order, Some(each)));
    }
    let shared = Each {
        spread: !now.spread,
        ..now
    };
    let label = rust_i18n::t!("UiEditor.Timeline.ShareDelay").to_string();
    menu.separator().item(item(label, now.spread, Some(shared)))
}
