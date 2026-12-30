// What both UI passes share: the primitive's coverage and colour. Everything
// is analytic: rounded boxes by signed distance, soft shadows by integrating a
// Gaussian over the rounded box, glyphs from the atlas (a coverage raster or a
// multi-channel distance field), paths by the distance to their nearest piece, images from the scene's texture table.
// Output is premultiplied alpha.

struct UiGlobals {
    // Output size in pixels.
    output: vec2<f32>,
    // 1 when the target takes linear light: an sRGB format, or an HDR
    // display's float one.
    linear_output: u32,
    _pad: u32,
}

@group(0) @binding(0) var<uniform> globals: UiGlobals;
@group(0) @binding(1) var<storage, read> primitives: array<UiPrimitive>;
@group(0) @binding(2) var atlas: texture_2d<f32>;
@group(0) @binding(3) var atlas_sampler: sampler;

//!declare scene_texture_table(1, 0)
//!use texture_demand
//!use scene_texture_table
// The feedback pass's (`UiPass::feedback`; the shading program drops this,
// `helio_mats::without_texture_demand`): the mip each table slot is read at this
// frame (`texture_demand.wgsl`).
//!declare texture_demand(1, 0)

const KIND_BOX: u32 = 1u;
const KIND_SHADOW: u32 = 2u;
const KIND_IMAGE: u32 = 3u;
const KIND_GLYPH: u32 = 4u;
const KIND_FIELD_GLYPH: u32 = 5u;
const KIND_STROKE: u32 = 6u;
const KIND_ARC: u32 = 7u;
const KIND_PATH: u32 = 8u;
const KIND_POINTS: u32 = 9u;
const FLAG_LINEAR_GRADIENT: u32 = 256u;
const FLAG_RADIAL_GRADIENT: u32 = 512u;
const FLAG_MIDDLE_STOP: u32 = 1024u;
const FLAG_ROUND_CAPS: u32 = 2048u;
const FLAG_ALONG_GRADIENT: u32 = 4096u;
const NO_TEXTURE: u32 = 0xffffffffu;
// The distance field's spread in atlas texels (`widget_text::msdf`).
const FIELD_SPREAD: f32 = 4.0;
// How far, in atlas texels, a glyph's edge may lie from where its true distance
// puts it (`widget_text::msdf`).
const FIELD_CORNER: f32 = 0.35;

struct UiVarying {
    @builtin(position) position: vec4<f32>,
    // The point in the primitive's own units, before its transform.
    @location(0) local: vec2<f32>,
    // The point after the transform: what the clip is in.
    @location(1) laid: vec2<f32>,
    @location(2) @interpolate(flat) instance: u32,
}

fn quad_corner(vertex: u32) -> vec2<f32> {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    );
    return corners[vertex];
}

// Whether the row draws anything: padding and a path's points do not.
fn draws(p: UiPrimitive) -> bool {
    let kind = p.info.x & 255u;
    return kind != 0u && kind != KIND_POINTS;
}

// How far the quad reaches beyond the primitive's box.
fn quad_reach(p: UiPrimitive, pixel: f32) -> f32 {
    let kind = p.info.x & 255u;
    if kind == KIND_SHADOW {
        return p.border_softness.y * 1.5 + pixel;
    }
    if kind == KIND_STROKE {
        return p.border_softness.x + pixel;
    }
    // The cells of a path meet edge to edge.
    if kind == KIND_GLYPH || kind == KIND_PATH {
        return 0.0;
    }
    return pixel;
}

fn transformed(p: UiPrimitive, local: vec2<f32>) -> vec2<f32> {
    let m = mat2x2<f32>(p.transform.xy, p.transform.zw);
    return m * local + p.translation;
}

fn corner_radius(radii: vec4<f32>, from_centre: vec2<f32>) -> f32 {
    if from_centre.y < 0.0 {
        return select(radii.y, radii.x, from_centre.x < 0.0);
    }
    return select(radii.z, radii.w, from_centre.x < 0.0);
}

// Signed distance to a box with a radius per corner (negative inside).
fn rounded_box(point: vec2<f32>, box_: vec4<f32>, radii: vec4<f32>) -> f32 {
    let half = box_.zw * 0.5;
    let q = point - box_.xy - half;
    let r = min(corner_radius(radii, q), min(half.x, half.y));
    let d = abs(q) - half + vec2<f32>(r);
    return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0) - r;
}

// Anti-aliased coverage of a distance, `width` being one pixel in its units.
fn coverage(distance: f32, width: f32) -> f32 {
    return clamp(0.5 - distance / max(width, 1e-5), 0.0, 1.0);
}

fn erf2(x: vec2<f32>) -> vec2<f32> {
    let s = sign(x);
    let a = abs(x);
    var r = 1.0 + (0.278393 + (0.230389 + 0.078108 * (a * a)) * a) * a;
    r = r * r;
    return s - s / (r * r);
}

// The blurred rounded box along one horizontal line (Evan Wallace's method).
fn shadow_line(x: f32, y: f32, sigma: f32, corner: f32, half: vec2<f32>) -> f32 {
    let delta = min(half.y - corner - abs(y), 0.0);
    let curved = half.x - corner + sqrt(max(0.0, corner * corner - delta * delta));
    let integral = 0.5 + 0.5 * erf2((x + vec2<f32>(-curved, curved)) * (sqrt(0.5) / sigma));
    return integral.y - integral.x;
}

fn shadow_coverage(point: vec2<f32>, box_: vec4<f32>, radii: vec4<f32>, sigma: f32) -> f32 {
    let half = box_.zw * 0.5;
    let q = point - box_.xy - half;
    let corner = min(corner_radius(radii, q), min(half.x, half.y));
    let low = q.y - half.y;
    let high = q.y + half.y;
    let start = clamp(-3.0 * sigma, low, high);
    let end = clamp(3.0 * sigma, low, high);
    let step_ = (end - start) / 4.0;
    var y = start + step_ * 0.5;
    var value = 0.0;
    for (var i = 0; i < 4; i += 1) {
        let g = exp(-(y * y) / (2.0 * sigma * sigma)) / (sqrt(6.283185307) * sigma);
        value += shadow_line(q.x, q.y - y, sigma, corner, half) * g * step_;
        y += step_;
    }
    return value;
}

// Distance to the band around an arc (negative inside): `from_centre` is the
// point, `arc` the arc's middle (radians clockwise from the top) and half its
// aperture; pi is the whole circle, which has no ends, and a negative one nothing.
fn arc_band(from_centre: vec2<f32>, radius: f32, thickness: f32, arc: vec2<f32>, round_caps: bool) -> f32 {
    if arc.y < 0.0 {
        return 1e7;
    }
    let far = length(from_centre);
    let band = abs(far - radius) - thickness * 0.5;
    if arc.y >= 3.14149 {
        return band;
    }
    // At the centre itself any angle will do; atan2(0, 0) is undefined.
    let q = select(from_centre, vec2<f32>(0.0, -1.0), far < 1e-5);
    let turned = atan2(q.x, -q.y) - arc.x;
    // Angle from the arc's middle, the short way round, past its end.
    let past = abs(turned - 6.283185307 * round(turned / 6.283185307)) - arc.y;
    if round_caps {
        if past <= 0.0 {
            return band;
        }
        // The nearer end's disc, seen from that end.
        return length(vec2<f32>(far * sin(past), far * cos(past) - radius)) - thickness * 0.5;
    }
    return max(band, far * sin(clamp(past, -1.570796, 1.570796)));
}

// A point of a path: its place, how far along the path it is, and 1 if a piece
// leads on from it plus 2 if the line ends there (`helio_ui_api::points_row`).
fn path_point(first_row: u32, index: u32) -> vec4<f32> {
    let row = first_row + (index >> 3u);
    switch index & 7u {
        case 0u: { return primitives[row].rect; }
        case 1u: { return primitives[row].radii; }
        case 2u: { return primitives[row].uv; }
        case 3u: { return primitives[row].clip; }
        case 4u: { return primitives[row].clip_radii; }
        case 5u: { return primitives[row].transform; }
        case 6u: { return vec4<f32>(primitives[row].translation, primitives[row].border_softness); }
        default: { return primitives[row].params; }
    }
}

// The signed distance to a path's line and how far along it the nearest point is,
// among the pieces its cell names.
fn path_line(p: UiPrimitive, instance: u32, point: vec2<f32>) -> vec2<f32> {
    let first_row = instance - p.info.w;
    let half = p.border_softness.x * 0.5;
    let flat_ends = (p.info.x & FLAG_ROUND_CAPS) == 0u;
    var nearest = vec2<f32>(1e7, 0.0);
    for (var run = 0u; run < 2u; run += 1u) {
        let first = u32(select(p.radii.z, p.radii.x, run == 0u));
        let count = u32(select(p.radii.w, p.radii.y, run == 0u));
        if count == 0u {
            continue;
        }
        var a = path_point(first_row, first);
        for (var i = 1u; i <= count; i += 1u) {
            let b = path_point(first_row, first + i);
            let joined = (u32(a.w) & 1u) != 0u;
            let start = (u32(a.w) & 2u) != 0u;
            let end = (u32(b.w) & 2u) != 0u;
            if joined {
                let ab = b.xy - a.xy;
                let long = max(dot(ab, ab), 1e-12);
                let at = dot(point - a.xy, ab) / long;
                let t = clamp(at, 0.0, 1.0);
                var far = length(point - a.xy - ab * t) - half;
                // Past a flat end the line is cut straight.
                if flat_ends && ((at < 0.0 && start) || (at > 1.0 && end)) {
                    let past = max(-at, at - 1.0) * sqrt(long);
                    let beside = abs(ab.x * (point.y - a.y) - ab.y * (point.x - a.x)) / sqrt(long) - half;
                    far = max(past, beside);
                }
                if far < nearest.x {
                    nearest = vec2<f32>(far, mix(a.z, b.z, t));
                }
            }
            a = b;
        }
    }
    return nearest;
}

// Premultiplied, still in sRGB: gradients interpolate premultiplied.
fn premultiplied(packed: u32) -> vec4<f32> {
    let c = unpack4x8unorm(packed);
    return vec4<f32>(c.rgb * c.a, c.a);
}

// The fill at `local` of what spans `box_`; `along` is how far along a path it is.
fn fill_colour(p: UiPrimitive, box_: vec4<f32>, local: vec2<f32>, along: f32) -> vec4<f32> {
    let flags = p.info.x;
    let first = premultiplied(p.colors.x);
    if (flags & (FLAG_LINEAR_GRADIENT | FLAG_RADIAL_GRADIENT | FLAG_ALONG_GRADIENT)) == 0u {
        return first;
    }
    let half = max(box_.zw * 0.5, vec2<f32>(1e-4));
    let q = local - box_.xy - half;
    var t = along;
    if (flags & FLAG_ALONG_GRADIENT) != 0u {
        // `along` as it is.
    } else if (flags & FLAG_RADIAL_GRADIENT) != 0u {
        t = length(q / half);
    } else {
        // CSS angles: 0 points up, 90 right; the gradient spans the box.
        let direction = vec2<f32>(sin(p.params.x), -cos(p.params.x));
        let span = abs(direction.x) * box_.z + abs(direction.y) * box_.w;
        t = dot(q, direction) / max(span, 1e-4) + 0.5;
    }
    t = clamp(t, 0.0, 1.0);
    let last = premultiplied(p.colors.z);
    if (flags & FLAG_MIDDLE_STOP) != 0u {
        let at = clamp(p.params.y, 0.001, 0.999);
        let middle = premultiplied(p.colors.y);
        if t < at {
            return mix(first, middle, t / at);
        }
        return mix(middle, last, (t - at) / (1.0 - at));
    }
    return mix(first, last, t);
}

fn dash_on(p: UiPrimitive, local: vec2<f32>) -> f32 {
    let dash = p.params.z;
    if dash <= 0.0 {
        return 1.0;
    }
    let q = local - p.rect.xy;
    let to_horizontal = min(q.y, p.rect.w - q.y);
    let to_vertical = min(q.x, p.rect.z - q.x);
    let along = select(q.y, q.x, to_horizontal < to_vertical);
    return select(0.0, 1.0, fract(along / (dash * 2.0)) < 0.5);
}

fn median3(v: vec3<f32>) -> f32 {
    return max(min(v.x, v.y), min(max(v.x, v.y), v.z));
}

// How far inside the glyph a field sample is, in the channels' units, zero on the
// edge. The three colour channels keep corners sharp, but blended between two
// texels they can put an edge where the outline has none: a speck. The true
// distance in the fourth says about where the edge is, and they place it there.
fn field_inside(field: vec4<f32>) -> f32 {
    let corner = FIELD_CORNER / (2.0 * FIELD_SPREAD);
    return clamp(median3(field.rgb), field.a - corner, field.a + corner) - 0.5;
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

fn to_srgb(c: vec3<f32>) -> vec3<f32> {
    let low = c * 12.92;
    let high = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(high, low, c <= vec3<f32>(0.0031308));
}

// How much of the fragment the primitive's clip, with its own rounded corners,
// leaves. Takes derivatives: uniform control flow.
fn clip_coverage(p: UiPrimitive, laid: vec2<f32>) -> f32 {
    let clip_box = vec4<f32>(p.clip.xy, p.clip.zw - p.clip.xy);
    let clip_footprint = fwidth(laid);
    return coverage(rounded_box(laid, clip_box, p.clip_radii), max(clip_footprint.x, clip_footprint.y));
}

// What the feedback pass's fragments note (`UiPass::feedback`): the table slot
// an image primitive reads, at the footprint `shade` samples it at, where the
// image shows: `visible` is the layer's own test (a screen widget is visible
// wherever it draws; a world widget where the scene does not hide it), then
// the primitive's box and clip must cover the fragment, and its tint be
// visible. Takes derivatives before it branches: uniform control flow.
fn note_image(in: UiVarying, visible: bool) {
    let p = primitives[in.instance];
    let footprint = fwidth(in.local);
    let pixel = max(max(footprint.x, footprint.y), 1e-5);
    let along = (in.local - p.rect.xy) / max(p.rect.zw, vec2<f32>(1e-4));
    let image_uv = mix(p.uv.xy, p.uv.zw, clamp(along, vec2<f32>(0.0), vec2<f32>(1.0)));
    let image_dx = dpdx(mix(p.uv.xy, p.uv.zw, along));
    let image_dy = dpdy(mix(p.uv.xy, p.uv.zw, along));
    let clipped = clip_coverage(p, in.laid);
    if !visible || (p.info.x & 255u) != KIND_IMAGE || p.info.y == NO_TEXTURE {
        return;
    }
    let shown = coverage(rounded_box(in.local, p.rect, p.radii), pixel)
        * clipped
        * unpack4x8unorm(p.colors.x).a;
    if shown > 0.0 {
        _ = scene_texture_sample_grad(p.info.y, image_uv, image_dx, image_dy);
    }
}

// The primitive's colour at this fragment, premultiplied, encoded for the
// target. Derivatives are taken here, before any branch on them, so the
// function must run in uniform control flow.
fn shade(in: UiVarying) -> vec4<f32> {
    let p = primitives[in.instance];
    let kind = p.info.x & 255u;
    let footprint = fwidth(in.local);
    let pixel = max(max(footprint.x, footprint.y), 1e-5);
    let size = vec2<f32>(textureDimensions(atlas));
    let along = (in.local - p.rect.xy) / max(p.rect.zw, vec2<f32>(1e-4));

    // The atlas samples and the image sample, taken for every fragment so
    // their derivatives are defined.
    let texel = mix(p.uv.xy, p.uv.zw, clamp(along, vec2<f32>(0.0), vec2<f32>(1.0)));
    let glyph = textureSampleLevel(atlas, atlas_sampler, texel / size, 0.0);
    let texels_per_pixel = fwidth(mix(p.uv.xy, p.uv.zw, along));
    var image = vec4<f32>(1.0);
    var image_uv = mix(p.uv.xy, p.uv.zw, clamp(along, vec2<f32>(0.0), vec2<f32>(1.0)));
    let image_dx = dpdx(mix(p.uv.xy, p.uv.zw, along));
    let image_dy = dpdy(mix(p.uv.xy, p.uv.zw, along));
    if kind == KIND_IMAGE && p.info.y != NO_TEXTURE {
        image = scene_texture_sample_grad(p.info.y, image_uv, image_dx, image_dy);
        // The table's colour textures sample as linear light.
        image = vec4<f32>(to_srgb(image.rgb), image.a);
    }

    var colour = vec4<f32>(0.0);
    let box_distance = rounded_box(in.local, p.rect, p.radii);
    if kind == KIND_BOX {
        let outer = coverage(box_distance, pixel);
        let border = p.border_softness.x;
        let fill = fill_colour(p, p.rect, in.local, 0.0);
        if border > 0.0 {
            let inner = coverage(box_distance + border, pixel);
            // Between dashes the fill shows to the edge.
            let edge = mix(fill, premultiplied(p.colors.w), dash_on(p, in.local));
            colour = fill * inner + edge * max(outer - inner, 0.0);
        } else {
            colour = fill * outer;
        }
    } else if kind == KIND_SHADOW {
        let sigma = p.border_softness.y * 0.5;
        var amount = coverage(box_distance, pixel);
        if sigma > pixel * 0.35 {
            amount = shadow_coverage(in.local, p.rect, p.radii, sigma);
        }
        colour = premultiplied(p.colors.x) * amount;
    } else if kind == KIND_IMAGE {
        let tint = unpack4x8unorm(p.colors.x);
        let alpha = image.a * tint.a * coverage(box_distance, pixel);
        colour = vec4<f32>(image.rgb * tint.rgb * alpha, alpha);
    } else if kind == KIND_GLYPH {
        colour = premultiplied(p.colors.x) * glyph.a;
    } else if kind == KIND_FIELD_GLYPH {
        // The field's range in screen pixels.
        let range = max(2.0 * FIELD_SPREAD / max(max(texels_per_pixel.x, texels_per_pixel.y), 1e-5), 1.0);
        let inside = clamp(field_inside(glyph) * range + 0.5, 0.0, 1.0);
        colour = premultiplied(p.colors.x) * inside;
        if p.border_softness.x > 0.0 {
            let width = min(p.border_softness.x / max(p.params.w, 1e-5), FIELD_SPREAD - 0.5);
            let grown = clamp((glyph.a - 0.5 + width / (2.0 * FIELD_SPREAD)) * range + 0.5, 0.0, 1.0);
            colour += premultiplied(p.colors.w) * max(grown - inside, 0.0);
        }
    } else if kind == KIND_STROKE {
        let a = p.uv.xy;
        let ab = p.uv.zw - a;
        let t = clamp(dot(in.local - a, ab) / max(dot(ab, ab), 1e-5), 0.0, 1.0);
        let d = length(in.local - a - ab * t) - p.border_softness.x * 0.5;
        colour = premultiplied(p.colors.x) * coverage(d, pixel);
    } else if kind == KIND_ARC {
        let q = in.local - p.uv.xy;
        let round_caps = (p.info.x & FLAG_ROUND_CAPS) != 0u;
        let track = coverage(arc_band(q, p.uv.z, p.border_softness.x, p.params.xy, round_caps), pixel);
        let filled = coverage(arc_band(q, p.uv.z, p.border_softness.x, p.params.zw, round_caps), pixel);
        let fill = premultiplied(p.colors.x);
        // The track shows beside the fill and through it, never as a fringe
        // around the edge the two share.
        let behind = max(track - filled, 0.0) + min(track, filled) * (1.0 - fill.a);
        colour = fill * filled + premultiplied(p.colors.w) * behind;
    } else if kind == KIND_PATH {
        let line = path_line(p, in.instance, in.local);
        colour = fill_colour(p, p.uv, in.local, line.y) * coverage(line.x, pixel);
    }

    // The clip, with its own rounded corners.
    colour = colour * clip_coverage(p, in.laid);

    if globals.linear_output != 0u && colour.a > 0.0 {
        colour = vec4<f32>(to_linear(colour.rgb / colour.a) * colour.a, colour.a);
    }
    return colour;
}
