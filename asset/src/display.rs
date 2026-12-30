//! Turning a laid-out widget into a list of drawing commands.
//!
//! The list is plain data in widget space with every render transform,
//! opacity and enabled state already applied. A painter only has to turn each
//! command into pixels and map widget space onto its surface (the editor's
//! canvas paints with GPUI; a game would paint with its own renderer). The
//! same list answers "what did this draw" in tests.

use crate::arc::{Arc, Ring, Segment};
use crate::controls::{self, FieldEdit, ListParts, OpenList, ScrollbarParts, SliderParts};
use crate::layout::{self, draw_order, is_drawn};
use crate::model::geom::{Color, Rect, Vec2};
use crate::model::node::View;
use crate::model::schema::Kind;
use crate::model::NodeId;
use crate::parts::Moving;
use crate::path::{self, Path};
use crate::resolve::{InstanceStatus, ResolvedNode};

/// How a shape is filled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fill {
    Solid(Color),
    /// A linear gradient; `angle` in degrees, 180 runs top to bottom.
    Gradient {
        angle: f32,
        from: Color,
        to: Color,
    },
    /// A radial gradient (centre to edge), or any gradient with a middle
    /// stop at `mid.0` (0 to 1).
    Ramp {
        radial: bool,
        angle: f32,
        from: Color,
        mid: Option<(f32, Color)>,
        to: Color,
    },
}

impl Fill {
    pub fn is_visible(&self) -> bool {
        match self {
            Fill::Solid(c) => c.a > 0.0,
            Fill::Gradient { from, to, .. } => from.a > 0.0 || to.a > 0.0,
            Fill::Ramp { from, mid, to, .. } => {
                from.a > 0.0 || to.a > 0.0 || mid.is_some_and(|(_, c)| c.a > 0.0)
            }
        }
    }
}

/// How the letters, words and lines of a text are moved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MovingText {
    /// Empty for a text that is drawn as a whole.
    pub parts: Vec<Moving>,
    /// Widget units to one of the text's own.
    pub unit: f32,
    /// The opacity a colour that they bring is drawn with.
    pub fade: f32,
}

/// How a path's line is coloured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathFill {
    /// Over its box, as a shape is filled.
    Box(Fill),
    /// From its start to its end, with an optional colour between.
    Along {
        from: Color,
        mid: Option<(f32, Color)>,
        to: Color,
    },
}

impl PathFill {
    /// The colour at `t`, 0 to 1 along the path; the first one of a box's.
    pub fn along(&self, t: f32) -> Color {
        match *self {
            PathFill::Box(
                Fill::Solid(color)
                | Fill::Gradient { from: color, .. }
                | Fill::Ramp { from: color, .. },
            ) => color,
            PathFill::Along { from, mid, to } => match mid {
                Some((at, mid)) if t < at => from.lerp(mid, t / at.max(1.0e-4)),
                Some((at, mid)) => mid.lerp(to, (t - at) / (1.0 - at).max(1.0e-4)),
                None => from.lerp(to, t),
            },
        }
    }

    pub fn is_visible(&self) -> bool {
        match self {
            PathFill::Box(fill) => fill.is_visible(),
            PathFill::Along { from, mid, to } => {
                from.a > 0.0 || to.a > 0.0 || mid.is_some_and(|(_, c)| c.a > 0.0)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Left,
    Center,
    Right,
}

/// What a placeholder stands for, so the painter can tone it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceholderKind {
    /// A named slot nothing fills.
    EmptySlot,
    /// A widget that can't be shown.
    Problem,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    /// Restrict drawing to `Rect` until the matching [`Cmd::PopClip`].
    PushClip(Rect),
    PopClip,
    /// The corner radii of the clip the preceding [`Cmd::PushClip`] opened.
    ClipRadii([f32; 4]),
    Shadow {
        rect: Rect,
        radii: [f32; 4],
        blur: f32,
        color: Color,
    },
    Quad {
        rect: Rect,
        radii: [f32; 4],
        fill: Fill,
        border: Option<(f32, Color)>,
        /// The outline's dash length; 0 draws it solid.
        dash: f32,
    },
    Text {
        rect: Rect,
        text: String,
        size: f32,
        weight: String,
        italic: bool,
        color: Color,
        justify: Justify,
        wrap: bool,
        line_height: f32,
        /// `sans` or `mono`.
        font: String,
        /// Extra space after each letter, in widget units.
        spacing: f32,
        outline: Option<(f32, Color)>,
        moving: MovingText,
    },
    Image {
        rect: Rect,
        path: String,
        tint: Color,
        stretch: String,
        radii: [f32; 4],
        natural: Vec2,
        /// Nine-slice margins in image pixels; zero stretches the whole image.
        slice: [f32; 4],
        /// Widget units per image pixel for the unstretched margins.
        slice_scale: f32,
    },
    /// Rotate what follows by `degrees` clockwise about `pivot` (composed
    /// with the enclosing rotations) until the matching [`Cmd::PopRotation`].
    PushRotation {
        degrees: f32,
        pivot: Vec2,
    },
    PopRotation,
    /// A tick mark filling `rect`.
    Check {
        rect: Rect,
        color: Color,
    },
    /// A downward chevron.
    Chevron {
        center: Vec2,
        size: f32,
        color: Color,
    },
    /// A piece of a ring: its track, and over it what is filled.
    Arc {
        center: Vec2,
        /// Radius of the middle of the band.
        radius: f32,
        thickness: f32,
        track: Arc,
        fill: Option<Arc>,
        round: bool,
        fill_color: Color,
        track_color: Color,
    },
    /// A line along a path.
    Path {
        /// In widget space.
        path: Path,
        width: f32,
        round: bool,
        /// The parts of its length that are drawn.
        trim: Vec<(f32, f32)>,
        fill: PathFill,
        /// The box a linear or radial gradient spans.
        rect: Rect,
    },
    /// A dashed outline with a label, drawn where something is missing.
    Placeholder {
        rect: Rect,
        label: String,
        kind: PlaceholderKind,
    },
}

/// The look interactive widgets are previewed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewState {
    #[default]
    Normal,
    Hovered,
    Pressed,
    /// Has the keyboard and gamepad focus.
    Focused,
    Disabled,
}

impl PreviewState {
    pub const ALL: [PreviewState; 5] = [
        PreviewState::Normal,
        PreviewState::Hovered,
        PreviewState::Pressed,
        PreviewState::Focused,
        PreviewState::Disabled,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PreviewState::Normal => "Normal",
            PreviewState::Hovered => "Hovered",
            PreviewState::Pressed => "Pressed",
            PreviewState::Focused => "Focused",
            PreviewState::Disabled => "Disabled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayOptions {
    pub state: PreviewState,
    /// Draw stand-ins for empty slots and unresolved widgets (design time).
    pub placeholders: bool,
    /// Seconds, for animated looks such as an indeterminate progress bar.
    pub time: f32,
}

impl Default for DisplayOptions {
    fn default() -> Self {
        Self {
            state: PreviewState::Normal,
            placeholders: true,
            time: 0.0,
        }
    }
}

/// The drawing commands for a laid-out tree.
pub fn build(root: &ResolvedNode, options: &DisplayOptions) -> Vec<Cmd> {
    let mut out = Vec::new();
    paint(
        root,
        options,
        &|_| None,
        &|_| false,
        &|_| None,
        1.0,
        &mut out,
    );
    out
}

/// What state one node is in, when it differs from the options' state: how a
/// running widget shows one button hovered and another disabled.
pub type NodeState<'a> = &'a dyn Fn(&ResolvedNode) -> Option<PreviewState>;

/// Which node has the keyboard and gamepad focus: its ring is drawn whatever
/// look the node is in (a focused button that is pressed keeps it).
pub type NodeFocus<'a> = &'a dyn Fn(&ResolvedNode) -> bool;

/// The caret and selection of the text input being typed into.
pub type NodeEdit<'a> = &'a dyn Fn(&ResolvedNode) -> Option<FieldEdit>;

/// The combo box whose list is open.
pub type NodeList<'a> = Option<(&'a [NodeId], &'a OpenList)>;

/// [`build`] with each node's own state, focus and typing and the open list,
/// appended to `out`.
pub fn build_into(
    root: &ResolvedNode,
    options: &DisplayOptions,
    state: NodeState<'_>,
    focused: NodeFocus<'_>,
    edit: NodeEdit<'_>,
    list: NodeList<'_>,
    out: &mut Vec<Cmd>,
) {
    paint(root, options, state, focused, edit, 1.0, out);
    // Over everything else, and past the edge of what holds the combo box.
    if let Some((key, open)) = list {
        paint_list(root, key, open, out);
    }
}

fn radii(v: [f32; 4], k: f32) -> [f32; 4] {
    [v[0] * k, v[1] * k, v[2] * k, v[3] * k]
}

/// `rect` of `node` as drawn: layout space through the node's world transform.
pub fn screen_rect(node: &ResolvedNode) -> Rect {
    node.world.apply_rect(node.rect)
}

fn paint(
    node: &ResolvedNode,
    o: &DisplayOptions,
    state: NodeState<'_>,
    focused: NodeFocus<'_>,
    edit: NodeEdit<'_>,
    parent_alpha: f32,
    out: &mut Vec<Cmd>,
) {
    if !is_drawn(node) {
        return;
    }
    let v = node.view();
    let mut alpha = parent_alpha * v.f32("opacity");
    if !v.bool("enabled") {
        alpha *= 0.45;
    }
    if alpha <= 0.0 {
        return;
    }
    let rect = screen_rect(node);
    let k = node.world.uniform();
    let angle = node.angle();
    if angle != 0.0 {
        out.push(Cmd::PushRotation {
            degrees: angle,
            pivot: rotation_pivot(node),
        });
    }
    let clip = v.bool("clip") || node.kind == Kind::ScrollBox;
    if clip {
        out.push(Cmd::PushClip(rect));
        if matches!(node.kind, Kind::Border | Kind::Button) {
            let corners = radii(v.quad("corner_radius"), k);
            if corners != [0.0; 4] {
                out.push(Cmd::ClipRadii(corners));
            }
        }
    }

    match node.kind {
        Kind::Border => paint_border(node, rect, k, alpha, out),
        Kind::Button => paint_button(
            node,
            rect,
            k,
            alpha,
            state(node).or(node.own.then_some(o.state)),
            focused(node),
            out,
        ),
        Kind::Text => paint_text(node, rect, k, alpha, out),
        Kind::Image => paint_image(node, rect, k, alpha, out),
        Kind::CheckBox => paint_check_box(node, rect, k, alpha, out),
        Kind::Slider => paint_slider(node, rect, k, alpha, out),
        Kind::ProgressBar => paint_progress(node, rect, k, alpha, o, out),
        Kind::RingProgress => paint_ring(node, rect, k, alpha, out),
        Kind::Path => paint_path(node, rect, k, alpha, out),
        Kind::TextInput => paint_text_input(node, rect, k, alpha, edit(node), out),
        Kind::ComboBox => paint_combo(node, rect, k, alpha, out),
        Kind::Instance => {
            if let Some(status) = &node.status {
                if *status != InstanceStatus::Ok && o.placeholders {
                    out.push(Cmd::Placeholder {
                        rect,
                        label: problem_label(status),
                        kind: PlaceholderKind::Problem,
                    });
                }
            }
        }
        Kind::NamedSlot if node.is_empty_slot && node.own && o.placeholders => {
            out.push(Cmd::Placeholder {
                rect,
                label: node.name.clone(),
                kind: PlaceholderKind::EmptySlot,
            });
        }
        _ => {}
    }

    // A button draws its own ring, under its content.
    if node.kind != Kind::Button && controls::is_operated(node.kind) && v.bool("enabled") {
        let shown = state(node).or(node.own.then_some(o.state));
        if focused(node) || shown == Some(PreviewState::Focused) {
            paint_control_focus(node, rect, k, alpha, out);
        }
    }

    for child in draw_order(node) {
        paint(child, o, state, focused, edit, alpha, out);
    }

    if node.kind == Kind::ScrollBox {
        paint_scrollbar(node, alpha, out);
    }
    if clip {
        out.push(Cmd::PopClip);
    }
    if angle != 0.0 {
        out.push(Cmd::PopRotation);
    }
}

/// The point a node's rotation turns about, in widget space.
pub fn rotation_pivot(node: &ResolvedNode) -> Vec2 {
    let rect = screen_rect(node);
    let pivot = node.view().vec2("pivot");
    Vec2::new(rect.x + pivot.x * rect.w, rect.y + pivot.y * rect.h)
}

pub fn problem_label(status: &InstanceStatus) -> String {
    let named = |hint: &str, what: &str| {
        if hint.is_empty() {
            what.to_string()
        } else {
            format!("{what}: {hint}")
        }
    };
    match status {
        InstanceStatus::Ok => String::new(),
        InstanceStatus::Missing { hint } => named(hint, "Missing widget"),
        InstanceStatus::Ambiguous { hint } => named(hint, "Ambiguous widget"),
        InstanceStatus::Cycle { hint } => named(hint, "Widget contains itself"),
        InstanceStatus::TooDeep => "Nested too deeply".to_string(),
    }
}

fn middle_stop(v: &View<'_>, alpha: f32) -> Option<(f32, Color)> {
    v.is_set("gradient_mid").then(|| {
        (
            v.f32("gradient_mid_at").clamp(0.0, 1.0),
            v.color("gradient_mid").faded(alpha),
        )
    })
}

/// The gradient `v` describes, starting with `from`.
fn gradient(v: &View<'_>, from: Color, radial: bool, alpha: f32) -> Fill {
    let angle = v.f32("gradient_angle");
    let to = v.color("gradient_to").faded(alpha);
    let mid = middle_stop(v, alpha);
    if radial || mid.is_some() {
        Fill::Ramp {
            radial,
            angle,
            from,
            mid,
            to,
        }
    } else {
        Fill::Gradient { angle, from, to }
    }
}

fn paint_border(node: &ResolvedNode, rect: Rect, k: f32, alpha: f32, out: &mut Vec<Cmd>) {
    let v = node.view();
    let r = radii(v.quad("corner_radius"), k);
    let shadow = v.color("shadow_color").faded(alpha);
    if shadow.a > 0.0 {
        let offset = v.vec2("shadow_offset");
        out.push(Cmd::Shadow {
            rect: rect.translate(offset * k),
            radii: r,
            blur: v.f32("shadow_blur") * k,
            color: shadow,
        });
    }
    let bg = v.color("background").faded(alpha);
    let fill = if v.is_set("gradient_to") {
        gradient(&v, bg, v.choice("gradient_kind") == "radial", alpha)
    } else {
        Fill::Solid(bg)
    };
    let width = v.f32("border_width") * k;
    let border_color = v.color("border_color").faded(alpha);
    let border = (width > 0.0 && border_color.a > 0.0).then_some((width, border_color));
    if fill.is_visible() || border.is_some() {
        let dash = if v.choice("border_style") == "dashed" {
            v.f32("dash_length") * k
        } else {
            0.0
        };
        out.push(Cmd::Quad {
            rect,
            radii: r,
            fill,
            border,
            dash,
        });
    }
}

fn paint_button(
    node: &ResolvedNode,
    rect: Rect,
    k: f32,
    alpha: f32,
    shown: Option<PreviewState>,
    focused: bool,
    out: &mut Vec<Cmd>,
) {
    let v = node.view();
    let state = if !v.bool("enabled") {
        PreviewState::Disabled
    } else {
        shown.unwrap_or_default()
    };
    let color = match state {
        PreviewState::Normal => v.color("normal_color"),
        PreviewState::Hovered => v.color("hover_color"),
        PreviewState::Pressed => v.color("pressed_color"),
        PreviewState::Focused => v.color("focus_color"),
        PreviewState::Disabled => v.color("disabled_color"),
    }
    .faded(alpha);
    let width = v.f32("border_width") * k;
    let border_color = v.color("border_color").faded(alpha);
    out.push(Cmd::Quad {
        rect,
        radii: radii(v.quad("corner_radius"), k),
        fill: Fill::Solid(color),
        border: (width > 0.0 && border_color.a > 0.0).then_some((width, border_color)),
        dash: 0.0,
    });
    // The focus ring, over the outline.
    if state != PreviewState::Disabled && (focused || state == PreviewState::Focused) {
        focus_ring(&v, rect, radii(v.quad("corner_radius"), k), k, alpha, out);
    }
}

fn focus_ring(
    v: &crate::model::node::View<'_>,
    rect: Rect,
    radii: [f32; 4],
    k: f32,
    alpha: f32,
    out: &mut Vec<Cmd>,
) {
    let width = v.f32("focus_outline_width") * k;
    let color = v.color("focus_outline_color").faded(alpha);
    if width > 0.0 && color.a > 0.0 {
        out.push(Cmd::Quad {
            rect,
            radii,
            fill: Fill::Solid(Color::TRANSPARENT),
            border: Some((width, color)),
            dash: 0.0,
        });
    }
}

/// The focus ring of a control: on the outline of one that has it, and a little
/// outside a check box or a slider, which have none.
fn paint_control_focus(node: &ResolvedNode, rect: Rect, k: f32, alpha: f32, out: &mut Vec<Cmd>) {
    let v = node.view();
    if matches!(node.kind, Kind::TextInput | Kind::ComboBox) {
        let corners = radii(v.quad("corner_radius"), k);
        return focus_ring(&v, rect, corners, k, alpha, out);
    }
    let gap = (v.f32("focus_outline_width") + 2.0) * k;
    let around = Rect::new(
        rect.x - gap,
        rect.y - gap,
        rect.w + gap * 2.0,
        rect.h + gap * 2.0,
    );
    focus_ring(&v, around, [6.0 * k; 4], k, alpha, out);
}

/// What a text shows: its words, with its number where they say `{number}`, or
/// that alone.
pub fn shown_text(v: &View<'_>) -> String {
    let text = v.text("text");
    let Some(number) = v.opt_f32("number") else {
        return text;
    };
    let decimals = usize::try_from(v.i32("decimals")).unwrap_or(0);
    let number = written_number(number, decimals, &v.choice("number_format"));
    if text.contains(NUMBER) {
        text.replace(NUMBER, &number)
    } else {
        number
    }
}

/// Where a text has its number.
pub const NUMBER: &str = "{number}";

/// `number` as `format` writes it ([`NUMBER_FORMAT`](crate::model::schema::NUMBER_FORMAT)).
fn written_number(number: f32, decimals: usize, format: &str) -> String {
    let written = format!("{:.decimals$}", number.abs());
    let (whole, part) = written.split_once('.').unwrap_or((&written, ""));
    let (group, point) = match format {
        "comma" => (",", "."),
        "period" => (".", ","),
        // A narrow space that no line is broken at.
        "space" => ("\u{202f}", ","),
        _ => ("", "."),
    };
    let mut out = String::new();
    // Nothing is left of a small negative number but its sign.
    if number < 0.0 && written.bytes().any(|b| matches!(b, b'1'..=b'9')) {
        out.push('-');
    }
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            out.push_str(group);
        }
        out.push(digit);
    }
    if !part.is_empty() {
        out.push_str(point);
        out.push_str(part);
    }
    out
}

fn paint_text(node: &ResolvedNode, rect: Rect, k: f32, alpha: f32, out: &mut Vec<Cmd>) {
    let v = node.view();
    let text = shown_text(&v);
    if text.is_empty() {
        return;
    }
    let justify = match v.choice("justify").as_str() {
        "center" => Justify::Center,
        "right" => Justify::Right,
        _ => Justify::Left,
    };
    let outline_color = v.color("outline_color").faded(alpha);
    let outline_width = v.f32("outline_width") * k;
    let outline =
        (outline_width > 0.0 && outline_color.a > 0.0).then_some((outline_width, outline_color));
    let moving = |coloured: bool| MovingText {
        parts: node
            .moving
            .iter()
            .filter(|m| coloured || m.prop != "color")
            .cloned()
            .collect(),
        unit: k,
        fade: alpha,
    };
    let cmd = |rect: Rect, color: Color, outline: Option<(f32, Color)>, coloured: bool| Cmd::Text {
        moving: moving(coloured),
        font: v.choice("font"),
        spacing: v.f32("letter_spacing") * k,
        outline,
        rect,
        text: text.clone(),
        size: v.f32("font_size") * k,
        weight: v.choice("weight"),
        italic: v.bool("italic"),
        color,
        justify,
        wrap: v.bool("wrap"),
        line_height: v.f32("line_height"),
    };
    let shadow = v.color("shadow_color").faded(alpha);
    if shadow.a > 0.0 {
        out.push(cmd(
            rect.translate(v.vec2("shadow_offset") * k),
            shadow,
            None,
            false,
        ));
    }
    out.push(cmd(rect, v.color("color").faded(alpha), outline, true));
}

/// Where an image of `natural` size goes in `rect` for a stretch mode.
pub fn fit_image(rect: Rect, natural: Vec2, stretch: &str) -> Rect {
    if natural.x <= 0.0 || natural.y <= 0.0 {
        return rect;
    }
    let (kx, ky) = (rect.w / natural.x, rect.h / natural.y);
    let scale = match stretch {
        "uniform" => Vec2::new(kx.min(ky), kx.min(ky)),
        "uniform_fill" => Vec2::new(kx.max(ky), kx.max(ky)),
        "none" => Vec2::new(1.0, 1.0),
        _ => return rect,
    };
    let size = Vec2::new(natural.x * scale.x, natural.y * scale.y);
    Rect::new(
        rect.x + (rect.w - size.x) * 0.5,
        rect.y + (rect.h - size.y) * 0.5,
        size.x,
        size.y,
    )
}

fn paint_image(node: &ResolvedNode, rect: Rect, k: f32, alpha: f32, out: &mut Vec<Cmd>) {
    let v = node.view();
    out.push(Cmd::Image {
        rect,
        path: v.image("source").0,
        tint: v.color("tint").faded(alpha),
        stretch: v.choice("stretch"),
        radii: radii(v.quad("corner_radius"), k),
        natural: v.vec2("image_size"),
        slice: v.quad("slice"),
        slice_scale: k,
    });
}

fn paint_check_box(node: &ResolvedNode, rect: Rect, k: f32, alpha: f32, out: &mut Vec<Cmd>) {
    let v = node.view();
    let size = v.f32("box_size") * k;
    let box_rect = Rect::new(rect.x, rect.y + (rect.h - size) * 0.5, size, size);
    let checked = v.bool("checked");
    let accent = v.color("check_color").faded(alpha);
    out.push(Cmd::Quad {
        rect: box_rect,
        radii: [4.0 * k; 4],
        fill: Fill::Solid(if checked {
            accent
        } else {
            v.color("box_color").faded(alpha)
        }),
        border: Some((
            1.0 * k,
            if checked {
                accent
            } else {
                Color::WHITE.with_alpha(0.22 * alpha)
            },
        )),
        dash: 0.0,
    });
    if checked {
        out.push(Cmd::Check {
            rect: box_rect.inset(crate::model::Insets::new(
                size * 0.22,
                size * 0.22,
                size * 0.22,
                size * 0.22,
            )),
            color: Color::WHITE.with_alpha(alpha),
        });
    }
    let label_x = rect.x + size + v.f32("spacing") * k;
    let label = v.text("label");
    // In the middle, as the box is.
    let height = v.f32("font_size") * k * 1.25 * label.lines().count().max(1) as f32;
    out.push(Cmd::Text {
        rect: Rect::new(
            label_x,
            rect.y + (rect.h - height) * 0.5,
            (rect.right() - label_x).max(0.0),
            height,
        ),
        text: label,
        size: v.f32("font_size") * k,
        weight: "regular".into(),
        italic: false,
        color: v.color("text_color").faded(alpha),
        justify: Justify::Left,
        wrap: false,
        line_height: 1.25,
        font: "sans".into(),
        spacing: 0.0,
        outline: None,
            moving: MovingText::default(),
    });
}

fn paint_slider(node: &ResolvedNode, rect: Rect, k: f32, alpha: f32, out: &mut Vec<Cmd>) {
    let v = node.view();
    let (min, max) = (v.f32("min"), v.f32("max"));
    let t = if max > min {
        ((v.f32("value") - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let SliderParts {
        track,
        handle,
        vertical,
    } = SliderParts::of(node);
    let center = rect.center();
    let (thickness, fill, handle_center) = if vertical {
        let y = track.bottom() - t * track.h;
        (
            track.w,
            Rect::new(track.x, y, track.w, track.bottom() - y),
            Vec2::new(center.x, y),
        )
    } else {
        let x = track.x + t * track.w;
        (
            track.h,
            Rect::new(track.x, track.y, x - track.x, track.h),
            Vec2::new(x, center.y),
        )
    };
    let r = [thickness * 0.5; 4];
    out.push(Cmd::Quad {
        rect: track,
        radii: r,
        fill: Fill::Solid(v.color("track_color").faded(alpha)),
        border: None,
        dash: 0.0,
    });
    out.push(Cmd::Quad {
        rect: fill,
        radii: r,
        fill: Fill::Solid(v.color("fill_color").faded(alpha)),
        border: None,
        dash: 0.0,
    });
    out.push(Cmd::Shadow {
        rect: Rect::new(
            handle_center.x - handle * 0.5,
            handle_center.y - handle * 0.5 + 1.0 * k,
            handle,
            handle,
        ),
        radii: [handle * 0.5; 4],
        blur: 4.0 * k,
        color: Color::BLACK.with_alpha(0.35 * alpha),
    });
    out.push(Cmd::Quad {
        rect: Rect::new(
            handle_center.x - handle * 0.5,
            handle_center.y - handle * 0.5,
            handle,
            handle,
        ),
        radii: [handle * 0.5; 4],
        fill: Fill::Solid(v.color("handle_color").faded(alpha)),
        border: None,
        dash: 0.0,
    });
}

fn paint_progress(
    node: &ResolvedNode,
    rect: Rect,
    k: f32,
    alpha: f32,
    o: &DisplayOptions,
    out: &mut Vec<Cmd>,
) {
    let v = node.view();
    let vertical = v.choice("orientation") == "vertical";
    let thickness = v.f32("thickness") * k;
    let bar = if vertical {
        Rect::new(rect.center().x - thickness * 0.5, rect.y, thickness, rect.h)
    } else {
        Rect::new(rect.x, rect.center().y - thickness * 0.5, rect.w, thickness)
    };
    let radius = (v.f32("corner_radius") * k).min(thickness * 0.5);
    out.push(Cmd::Quad {
        rect: bar,
        radii: [radius; 4],
        fill: Fill::Solid(v.color("back_color").faded(alpha)),
        border: None,
        dash: 0.0,
    });

    let (start, len) = if v.bool("indeterminate") {
        let phase = (o.time * 0.8).fract();
        let seg = 0.35;
        let start = -seg + phase * (1.0 + seg);
        (start.max(0.0), (start + seg).min(1.0) - start.max(0.0))
    } else {
        (0.0, v.f32("percent").clamp(0.0, 1.0))
    };
    if len > 0.0 {
        let fill = if vertical {
            Rect::new(
                bar.x,
                bar.bottom() - (start + len) * bar.h,
                bar.w,
                len * bar.h,
            )
        } else {
            Rect::new(bar.x + start * bar.w, bar.y, len * bar.w, bar.h)
        };
        out.push(Cmd::Quad {
            rect: fill,
            radii: [radius; 4],
            fill: Fill::Solid(v.color("fill_color").faded(alpha)),
            border: None,
            dash: 0.0,
        });
    }
}

/// The largest ring that fits `rect`, one command a segment.
fn paint_ring(node: &ResolvedNode, rect: Rect, k: f32, alpha: f32, out: &mut Vec<Cmd>) {
    let v = node.view();
    let outer = rect.w.min(rect.h) * 0.5;
    let thickness = (v.f32("thickness") * k).min(outer);
    let ring = Ring {
        radius: outer - thickness * 0.5,
        thickness,
        start: v.f32("start_angle").to_radians(),
        sweep: v.f32("sweep_angle").to_radians(),
        counter_clockwise: v.choice("direction") == "counter_clockwise",
        fraction: v.f32("percent"),
        segments: v.i32("segments").clamp(1, 256) as u32,
        gap: v.f32("segment_gap").to_radians(),
        round: v.choice("caps") == "round",
    };
    let fill_color = v.color("fill_color").faded(alpha);
    let track_color = v.color("back_color").faded(alpha);
    for Segment { track, fill } in ring.segments() {
        out.push(Cmd::Arc {
            center: rect.center(),
            radius: ring.radius,
            thickness,
            track,
            fill,
            round: ring.round,
            fill_color,
            track_color,
        });
    }
}

fn paint_path(node: &ResolvedNode, rect: Rect, k: f32, alpha: f32, out: &mut Vec<Cmd>) {
    let v = node.view();
    let width = v.f32("stroke_width") * k;
    let trim = path::trim_ranges(v.f32("trim_start"), v.f32("trim_end"), v.f32("trim_offset"));
    let from = v.color("color").faded(alpha);
    let fill = if !v.is_set("gradient_to") {
        PathFill::Box(Fill::Solid(from))
    } else if v.choice("gradient_along") == "along" {
        PathFill::Along {
            from,
            mid: middle_stop(&v, alpha),
            to: v.color("gradient_to").faded(alpha),
        }
    } else {
        let radial = v.choice("gradient_along") == "radial";
        PathFill::Box(gradient(&v, from, radial, alpha))
    };
    if width <= 0.0 || trim.is_empty() || !fill.is_visible() {
        return;
    }
    let path = path::placed(node);
    if !path.is_empty() {
        out.push(Cmd::Path {
            path,
            width,
            round: v.choice("caps") == "round",
            trim,
            fill,
            rect,
        });
    }
}

fn field_frame(
    v: &crate::model::node::View<'_>,
    rect: Rect,
    k: f32,
    alpha: f32,
    out: &mut Vec<Cmd>,
) {
    let width = v.f32("border_width") * k;
    out.push(Cmd::Quad {
        rect,
        radii: radii(v.quad("corner_radius"), k),
        fill: Fill::Solid(v.color("background").faded(alpha)),
        border: (width > 0.0).then(|| (width, v.color("border_color").faded(alpha))),
        dash: 0.0,
    });
}

fn paint_text_input(
    node: &ResolvedNode,
    rect: Rect,
    k: f32,
    alpha: f32,
    edit: Option<FieldEdit>,
    out: &mut Vec<Cmd>,
) {
    let v = node.view();
    field_frame(&v, rect, k, alpha, out);
    let text = v.text("text");
    let (shown, color) = if text.is_empty() {
        (v.text("hint"), v.color("hint_color"))
    } else if v.bool("password") {
        (controls::masked(&text), v.color("color"))
    } else {
        (text, v.color("color"))
    };
    if shown.is_empty() && edit.is_none() {
        return;
    }
    let (inner, request) = controls::field_text(node, shown);
    let edit = edit.unwrap_or_default();
    let origin = inner.origin() - edit.scroll;
    // Text longer than the box ends at its edge.
    out.push(Cmd::PushClip(inner));
    for part in &edit.selection {
        out.push(Cmd::Quad {
            rect: part.translate(origin),
            radii: [0.0; 4],
            fill: Fill::Solid(v.color("focus_outline_color").faded(alpha * 0.35)),
            border: None,
            dash: 0.0,
        });
    }
    if !request.text.is_empty() {
        out.push(Cmd::Text {
            rect: Rect::new(origin.x, origin.y, inner.w, inner.h),
            text: request.text,
            size: request.size,
            weight: request.weight,
            italic: request.italic,
            color: color.faded(alpha),
            justify: Justify::Left,
            wrap: request.wrap_width.is_some(),
            line_height: request.line_height,
            font: request.font,
            spacing: request.spacing,
            outline: None,
            moving: MovingText::default(),
        });
    }
    if let Some(caret) = edit.caret {
        out.push(Cmd::Quad {
            rect: caret.translate(origin),
            radii: [0.0; 4],
            fill: Fill::Solid(v.color("color").faded(alpha)),
            border: None,
            dash: 0.0,
        });
    }
    out.push(Cmd::PopClip);
}

fn paint_combo(node: &ResolvedNode, rect: Rect, k: f32, alpha: f32, out: &mut Vec<Cmd>) {
    let v = node.view();
    field_frame(&v, rect, k, alpha, out);
    let p = v.insets("padding");
    let options = v.text("options");
    let selected = usize::try_from(v.i32("selected"))
        .ok()
        .and_then(|i| options.lines().nth(i))
        .unwrap_or("")
        .to_string();
    let arrow = 28.0 * k;
    if !selected.is_empty() {
        out.push(Cmd::Text {
            rect: Rect::new(
                rect.x + p.left * k,
                rect.y + p.top * k,
                (rect.w - arrow - p.left * k).max(0.0),
                (rect.h - p.vertical() * k).max(0.0),
            ),
            text: selected,
            size: v.f32("font_size") * k,
            weight: "regular".into(),
            italic: false,
            color: v.color("color").faded(alpha),
            justify: Justify::Left,
            wrap: false,
            line_height: 1.25,
            font: "sans".into(),
            spacing: 0.0,
            outline: None,
            moving: MovingText::default(),
        });
    }
    out.push(Cmd::Chevron {
        center: Vec2::new(rect.right() - arrow * 0.5, rect.center().y),
        size: 5.0 * k,
        color: v.color("color").faded(alpha * 0.8),
    });
}

/// The open list of the combo box at `key`.
fn paint_list(root: &ResolvedNode, key: &[NodeId], open: &OpenList, out: &mut Vec<Cmd>) {
    let path = controls::path(root, key);
    let Some(node) = path.last() else {
        return;
    };
    let turned: Vec<_> = path.iter().filter(|n| n.angle() != 0.0).collect();
    for around in &turned {
        out.push(Cmd::PushRotation {
            degrees: around.angle(),
            pivot: rotation_pivot(around),
        });
    }
    let v = node.view();
    let k = node.world.uniform();
    let list = ListParts::of(node, screen_rect(root));
    let corners = radii(v.quad("corner_radius"), k);
    out.push(Cmd::Shadow {
        rect: list.rect.translate(Vec2::new(0.0, 4.0 * k)),
        radii: corners,
        blur: 12.0 * k,
        color: Color::BLACK.with_alpha(0.45),
    });
    field_frame(&v, list.rect, k, 1.0, out);
    let selected = usize::try_from(v.i32("selected")).ok();
    let pad = (v.insets("padding").left * k - list.edge).max(0.0);
    let options = controls::options(node);
    for (index, option) in options.iter().enumerate().skip(open.first).take(list.rows) {
        let row = list.option(index, open.first);
        if open.on == Some(index) {
            out.push(Cmd::Quad {
                rect: row,
                radii: [4.0 * k; 4],
                fill: Fill::Solid(v.color("highlight_color")),
                border: None,
                dash: 0.0,
            });
        }
        let size = v.f32("font_size") * k;
        let inner = Rect::new(
            row.x + pad,
            row.y + (row.h - size * 1.25) * 0.5,
            (row.w - pad * 2.0).max(0.0),
            size * 1.25,
        );
        out.push(Cmd::PushClip(inner));
        out.push(Cmd::Text {
            rect: inner,
            text: option.clone(),
            size,
            weight: if selected == Some(index) {
                "bold"
            } else {
                "regular"
            }
            .into(),
            italic: false,
            color: v.color("color"),
            justify: Justify::Left,
            wrap: false,
            line_height: 1.25,
            font: "sans".into(),
            spacing: 0.0,
            outline: None,
            moving: MovingText::default(),
        });
        out.push(Cmd::PopClip);
    }
    if list.count > list.rows {
        let room = list.rows as f32 * list.row;
        let part = room / list.count as f32;
        let thickness = 4.0 * k;
        out.push(Cmd::Quad {
            rect: Rect::new(
                list.rect.right() - thickness - 2.0 * k,
                list.rect.y + list.edge + open.first as f32 * part,
                thickness,
                list.rows as f32 * part,
            ),
            radii: [thickness * 0.5; 4],
            fill: Fill::Solid(v.color("color").faded(0.35)),
            border: None,
            dash: 0.0,
        });
    }
    for _ in &turned {
        out.push(Cmd::PopRotation);
    }
}

fn paint_scrollbar(node: &ResolvedNode, alpha: f32, out: &mut Vec<Cmd>) {
    let Some(ScrollbarParts { thumb, .. }) = ScrollbarParts::of(node) else {
        return;
    };
    out.push(Cmd::Quad {
        rect: thumb,
        radii: [thumb.w.min(thumb.h) * 0.5; 4],
        fill: Fill::Solid(node.view().color("scrollbar_color").faded(alpha)),
        border: None,
        dash: 0.0,
    });
}

// ── Hit testing ────────────────────────────────────────────────────────────

/// The deepest node drawn under `p` (widget space) that `accept` allows.
///
/// Containers with nothing to see in them are transparent to clicks, so a
/// click in empty canvas finds nothing rather than the canvas itself.
pub fn hit_test<'a>(
    root: &'a ResolvedNode,
    p: Vec2,
    accept: &dyn Fn(&ResolvedNode) -> bool,
) -> Option<&'a ResolvedNode> {
    fn go<'a>(
        node: &'a ResolvedNode,
        p: Vec2,
        clip: Option<Rect>,
        accept: &dyn Fn(&ResolvedNode) -> bool,
    ) -> Option<&'a ResolvedNode> {
        if layout::is_collapsed(node)
            || !matches!(
                node.view().choice("visibility").as_str(),
                "visible" | "hit_test_invisible"
            )
        {
            return None;
        }
        // A rotated node is hit where it is drawn: the point is turned back.
        let p = controls::unrotated(node, p);
        let rect = screen_rect(node);
        let clip = if node.view().bool("clip") || node.kind == Kind::ScrollBox {
            Some(clip.map_or(Some(rect), |c| c.intersection(&rect))?)
        } else {
            clip
        };
        if let Some(c) = clip {
            if !c.contains(p) {
                return None;
            }
        }
        for child in draw_order(node).into_iter().rev() {
            if let Some(hit) = go(child, p, clip, accept) {
                return Some(hit);
            }
        }
        let passes_clicks = node.view().choice("visibility") == "hit_test_invisible";
        // A path is where its line is, not all of its box.
        let on = if node.kind == Kind::Path {
            on_path(node, p)
        } else {
            rect.contains(p) && is_solid(node)
        };
        if !passes_clicks && on && accept(node) {
            return Some(node);
        }
        None
    }
    go(root, p, None, accept)
}

/// Whether `p` is on the line of a path, or near enough to a thin one.
fn on_path(node: &ResolvedNode, p: Vec2) -> bool {
    let reach = (node.view().f32("stroke_width") * node.world.uniform() * 0.5).max(4.0);
    path::placed(node).flatten(0.25).distance(p) <= reach
}

/// Whether a node takes clicks on its own area (as opposed to only its children).
fn is_solid(node: &ResolvedNode) -> bool {
    match node.kind {
        Kind::Canvas
        | Kind::VerticalBox
        | Kind::HorizontalBox
        | Kind::Overlay
        | Kind::Grid
        | Kind::WrapBox
        | Kind::SizeBox
        | Kind::ScaleBox
        | Kind::NamedSlot => false,
        Kind::Border => {
            let v = node.view();
            v.color("background").a > 0.0
                || v.is_set("gradient_to")
                || (v.f32("border_width") > 0.0 && v.color("border_color").a > 0.0)
        }
        Kind::Instance => node
            .status
            .as_ref()
            .is_some_and(|s| *s != InstanceStatus::Ok),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{layout, FixedMetrics};
    use crate::model::validate::NoWidgets;
    use crate::model::WidgetAsset;
    use crate::resolve::resolve;
    use serde_json::json;

    fn laid(w: &WidgetAsset) -> ResolvedNode {
        let mut tree = resolve(w, &NoWidgets);
        layout(&mut tree, Vec2::new(800.0, 600.0), &FixedMetrics);
        tree
    }

    fn add(
        w: &mut WidgetAsset,
        parent: crate::model::NodeId,
        kind: Kind,
        name: &str,
        offsets: [f32; 4],
    ) -> crate::model::NodeId {
        let mut n = w.new_node(kind);
        n.name = name.into();
        let id = n.id;
        w.add(parent, None, n).unwrap();
        w.node_mut(id)
            .unwrap()
            .set_slot(crate::model::SlotKind::Canvas, "offsets", json!(offsets));
        id
    }

    #[test]
    fn text_borders_and_buttons_produce_the_expected_commands() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let b = add(&mut w, root, Kind::Border, "B", [10.0, 10.0, 200.0, 100.0]);
        w.node_mut(b)
            .unwrap()
            .set_prop("background", json!("#336699"));
        w.node_mut(b)
            .unwrap()
            .set_prop("corner_radius", json!([8.0, 8.0, 8.0, 8.0]));
        let t = add(&mut w, root, Kind::Text, "T", [20.0, 20.0, 100.0, 30.0]);
        w.node_mut(t).unwrap().set_prop("text", json!("Hi"));
        add(&mut w, root, Kind::Button, "Btn", [0.0, 200.0, 80.0, 30.0]);

        let cmds = build(&laid(&w), &DisplayOptions::default());
        assert!(
            matches!(&cmds[0], Cmd::Quad { rect, radii, fill: Fill::Solid(c), .. }
            if *rect == Rect::new(10.0, 10.0, 200.0, 100.0) && *radii == [8.0; 4] && c.to_hex() == "#336699")
        );
        assert!(cmds
            .iter()
            .any(|c| matches!(c, Cmd::Text { text, .. } if text == "Hi")));
        assert!(
            cmds.iter()
                .any(|c| matches!(c, Cmd::Quad { rect, .. } if rect.y == 200.0)),
            "the button draws a quad"
        );
    }

    #[test]
    fn invisible_and_transparent_things_draw_nothing() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let t = add(&mut w, root, Kind::Text, "T", [0.0, 0.0, 100.0, 30.0]);
        w.node_mut(t)
            .unwrap()
            .set_prop("visibility", json!("hidden"));
        let u = add(&mut w, root, Kind::Text, "U", [0.0, 40.0, 100.0, 30.0]);
        w.node_mut(u).unwrap().set_prop("opacity", json!(0.0));
        assert!(build(&laid(&w), &DisplayOptions::default()).is_empty());
    }

    #[test]
    fn opacity_multiplies_down_the_tree() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let b = add(&mut w, root, Kind::Border, "B", [0.0, 0.0, 100.0, 100.0]);
        w.node_mut(b).unwrap().set_prop("opacity", json!(0.5));
        w.node_mut(b)
            .unwrap()
            .set_prop("background", json!("#ffffff"));
        let cmds = build(&laid(&w), &DisplayOptions::default());
        assert!(
            matches!(&cmds[0], Cmd::Quad { fill: Fill::Solid(c), .. } if (c.a - 0.5).abs() < 1e-4)
        );
    }

    #[test]
    fn clipping_brackets_the_clipped_content() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let b = add(&mut w, root, Kind::Border, "B", [0.0, 0.0, 100.0, 100.0]);
        w.node_mut(b).unwrap().set_prop("clip", json!(true));
        w.node_mut(b)
            .unwrap()
            .set_prop("background", json!("#ffffff"));
        let cmds = build(&laid(&w), &DisplayOptions::default());
        assert!(matches!(cmds.first(), Some(Cmd::PushClip(_))));
        assert!(matches!(cmds.last(), Some(Cmd::PopClip)));
    }

    #[test]
    fn a_focused_button_draws_a_ring_in_any_enabled_look() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        add(&mut w, root, Kind::Button, "Btn", [0.0, 0.0, 80.0, 30.0]);
        let tree = laid(&w);
        let quads = |state, focused: bool| {
            let mut out = Vec::new();
            let options = DisplayOptions::default();
            let look = |_: &ResolvedNode| Some(state);
            build_into(
                &tree,
                &options,
                &look,
                &|n| focused && n.name == "Btn",
                &|_| None,
                None,
                &mut out,
            );
            out.iter().filter(|c| matches!(c, Cmd::Quad { .. })).count()
        };
        assert_eq!(quads(PreviewState::Normal, false), 1);
        assert_eq!(quads(PreviewState::Focused, false), 2);
        assert_eq!(quads(PreviewState::Pressed, true), 2);
        assert_eq!(quads(PreviewState::Disabled, true), 1);
    }

    #[test]
    fn button_states_pick_their_colour() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        add(&mut w, root, Kind::Button, "Btn", [0.0, 0.0, 80.0, 30.0]);
        let tree = laid(&w);
        let colour_in = |state| match &build(
            &tree,
            &DisplayOptions {
                state,
                ..Default::default()
            },
        )[0]
        {
            Cmd::Quad {
                fill: Fill::Solid(c),
                ..
            } => c.to_hex(),
            other => panic!("{other:?}"),
        };
        assert_eq!(colour_in(PreviewState::Normal), "#3a3f4b");
        assert_eq!(colour_in(PreviewState::Hovered), "#4a5060");
        assert_eq!(colour_in(PreviewState::Pressed), "#2c303a");
    }

    #[test]
    fn progress_and_slider_reflect_their_values() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let p = add(
            &mut w,
            root,
            Kind::ProgressBar,
            "P",
            [0.0, 0.0, 200.0, 12.0],
        );
        w.node_mut(p).unwrap().set_prop("percent", json!(0.25));
        let cmds = build(&laid(&w), &DisplayOptions::default());
        let widths: Vec<f32> = cmds
            .iter()
            .filter_map(|c| {
                if let Cmd::Quad { rect, .. } = c {
                    Some(rect.w)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(widths, vec![200.0, 50.0]);
    }

    #[test]
    fn a_ring_fits_its_box_and_shows_its_percent() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let r = add(
            &mut w,
            root,
            Kind::RingProgress,
            "R",
            [0.0, 0.0, 200.0, 100.0],
        );
        for (key, value) in [
            ("percent", json!(0.5)),
            ("segments", json!(4)),
            ("thickness", json!(10.0)),
        ] {
            w.node_mut(r).unwrap().set_prop(key, value);
        }
        let cmds = build(&laid(&w), &DisplayOptions::default());
        let filled: Vec<bool> = cmds
            .iter()
            .map(|c| match c {
                Cmd::Arc {
                    center,
                    radius,
                    thickness,
                    fill,
                    ..
                } => {
                    assert_eq!(
                        (*center, *radius, *thickness),
                        (Vec2::new(100.0, 50.0), 45.0, 10.0)
                    );
                    fill.is_some()
                }
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(filled, [true, true, false, false]);
    }

    #[test]
    fn images_fit_their_box_by_stretch_mode() {
        let rect = Rect::new(0.0, 0.0, 200.0, 100.0);
        let natural = Vec2::new(100.0, 100.0);
        assert_eq!(fit_image(rect, natural, "fill"), rect);
        assert_eq!(
            fit_image(rect, natural, "uniform"),
            Rect::new(50.0, 0.0, 100.0, 100.0)
        );
        assert_eq!(
            fit_image(rect, natural, "uniform_fill"),
            Rect::new(0.0, -50.0, 200.0, 200.0)
        );
        assert_eq!(
            fit_image(rect, natural, "none"),
            Rect::new(50.0, 0.0, 100.0, 100.0)
        );
    }

    #[test]
    fn missing_widgets_and_empty_slots_draw_placeholders_at_design_time_only() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let inst = w.new_instance(crate::model::WidgetId::new(), "Ghost");
        let id = inst.id;
        w.add(root, None, inst).unwrap();
        w.node_mut(id)
            .unwrap()
            .set_slot(crate::model::SlotKind::Canvas, "auto_size", json!(true));
        let tree = laid(&w);
        let with = build(&tree, &DisplayOptions::default());
        assert!(
            matches!(&with[0], Cmd::Placeholder { label, kind: PlaceholderKind::Problem, .. } if label.contains("Ghost"))
        );
        assert!(build(
            &tree,
            &DisplayOptions {
                placeholders: false,
                ..Default::default()
            }
        )
        .is_empty());
    }

    #[test]
    fn hit_testing_finds_the_topmost_visible_leaf_and_ignores_empty_containers() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let a = add(&mut w, root, Kind::Spacer, "A", [0.0, 0.0, 100.0, 100.0]);
        w.node_mut(a)
            .unwrap()
            .set_prop("size", json!([100.0, 100.0]));
        let b = add(&mut w, root, Kind::Spacer, "B", [50.0, 50.0, 100.0, 100.0]);
        let tree = laid(&w);
        let any = |_: &ResolvedNode| true;
        assert_eq!(
            hit_test(&tree, Vec2::new(60.0, 60.0), &any).map(|n| n.name.as_str()),
            Some("B"),
            "later siblings draw on top"
        );
        assert_eq!(
            hit_test(&tree, Vec2::new(10.0, 10.0), &any).map(|n| n.name.as_str()),
            Some("A")
        );
        assert!(
            hit_test(&tree, Vec2::new(500.0, 500.0), &any).is_none(),
            "empty canvas is not a hit"
        );
        // Locked or filtered nodes let the click through to what is under them.
        let not_b = |n: &ResolvedNode| n.owner != b;
        assert_eq!(
            hit_test(&tree, Vec2::new(60.0, 60.0), &not_b).map(|n| n.name.as_str()),
            Some("A")
        );
    }

    #[test]
    fn hit_testing_respects_clipping_and_render_transforms() {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let clip = add(&mut w, root, Kind::Border, "Clip", [0.0, 0.0, 100.0, 100.0]);
        w.node_mut(clip).unwrap().set_prop("clip", json!(true));
        let inner = w.new_node(Kind::Spacer);
        let inner_id = inner.id;
        w.add(clip, None, inner).unwrap();
        w.node_mut(inner_id)
            .unwrap()
            .set_prop("size", json!([300.0, 300.0]));
        w.node_mut(inner_id).unwrap().set_slot(
            crate::model::SlotKind::Single,
            "h_align",
            json!("left"),
        );
        w.node_mut(inner_id).unwrap().set_slot(
            crate::model::SlotKind::Single,
            "v_align",
            json!("top"),
        );
        let tree = laid(&w);
        let any = |_: &ResolvedNode| true;
        assert!(hit_test(&tree, Vec2::new(50.0, 50.0), &any).is_some());
        assert!(
            hit_test(&tree, Vec2::new(200.0, 200.0), &any).is_none(),
            "the part outside the clip can't be clicked"
        );

        // A moved widget is hit where it is drawn.
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let a = add(&mut w, root, Kind::Spacer, "A", [0.0, 0.0, 50.0, 50.0]);
        w.node_mut(a)
            .unwrap()
            .set_prop("translate", json!([300.0, 0.0]));
        let tree = laid(&w);
        assert!(hit_test(&tree, Vec2::new(25.0, 25.0), &any).is_none());
        assert!(hit_test(&tree, Vec2::new(325.0, 25.0), &any).is_some());
    }

    /// The quads `kind` draws, focused or not, and the clips it opens.
    fn drawn(kind: Kind, focused: bool, edit: Option<FieldEdit>) -> Vec<Cmd> {
        let mut w = WidgetAsset::new();
        let root = w.root.id;
        let id = add(&mut w, root, kind, "Control", [10.0, 10.0, 200.0, 40.0]);
        if kind == Kind::TextInput {
            w.node_mut(id).unwrap().set_prop("text", json!("Ada"));
        }
        let mut out = Vec::new();
        build_into(
            &laid(&w),
            &DisplayOptions::default(),
            &|_| None,
            &|n| focused && n.name == "Control",
            &|n| edit.clone().filter(|_| n.name == "Control"),
            None,
            &mut out,
        );
        out
    }

    #[test]
    fn a_focused_control_has_a_ring() {
        for kind in [Kind::Slider, Kind::CheckBox, Kind::TextInput] {
            let plain = drawn(kind, false, None);
            let focused = drawn(kind, true, None);
            assert_eq!(focused.len(), plain.len() + 1, "{kind:?}");
            assert!(
                focused
                    .iter()
                    .any(|c| matches!(c, Cmd::Quad { border: Some((2.0, color)), .. }
                    if *color == Color::from_hex("#7cc4ff").unwrap())),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn the_label_of_a_check_box_is_in_the_middle_of_it() {
        let out = drawn(Kind::CheckBox, false, None);
        let middles: Vec<f32> = out
            .iter()
            .filter_map(|c| match c {
                Cmd::Quad { rect, .. } | Cmd::Text { rect, .. } => Some(rect.center().y),
                _ => None,
            })
            .collect();
        assert_eq!(middles, [30.0, 30.0]);
    }

    #[test]
    fn a_field_being_typed_into_shows_its_caret_and_scrolls() {
        let edit = FieldEdit {
            scroll: Vec2::new(5.0, 0.0),
            selection: vec![Rect::new(0.0, 0.0, 8.0, 18.0)],
            caret: Some(Rect::new(8.0, 0.0, 1.5, 18.0)),
        };
        let out = drawn(Kind::TextInput, true, Some(edit));
        // The text starts at the padding (10, 7) in the box at (10, 10).
        let text = out.iter().find_map(|c| match c {
            Cmd::Text { rect, .. } => Some(rect.origin()),
            _ => None,
        });
        assert_eq!(text, Some(Vec2::new(15.0, 17.0)));
        assert!(out.iter().any(|c| matches!(c, Cmd::Quad { rect, .. }
            if *rect == Rect::new(23.0, 17.0, 1.5, 18.0))));
        assert!(out.contains(&Cmd::PopClip));
    }
}
