//! A path's line as UI primitives.
//!
//! The line is cut by a grid of square cells. Each cell that the line touches is
//! one quad, whose shader takes the distance to the nearest of the pieces near
//! that cell. So a pixel is blended once however many pieces, joints or crossings
//! lie over it, which keeps a translucent line even, and the cost goes with the
//! area the line covers and not with its box or its number of points. The pieces
//! ride in the batch as rows of points before the cells that name them.
//!
//! How others do it: triangles for the stroke (Slate, UI Toolkit's painter) blend
//! twice where a translucent line overlaps itself or need a stencil, and show
//! facets when scaled; tiled renderers (Pathfinder, Vello) bin curves by tile in
//! compute. This is their tile, binned on the CPU for the few pieces a widget has,
//! in the one pipeline and draw the other primitives share.

use helio_ui_api as api;
use helio_ui_api::UiPrimitive;
use widget_asset::path::{Line, LinePoint};

/// The side of a cell, in layer units, for a line up to half as wide.
const CELL: f32 = 64.0;
/// The most cells a path's box is cut into; a larger one gets larger cells.
const MAX_CELLS: f32 = 4096.0;

/// Append the points of `line` and the cells that draw it `width` wide.
/// `like` has the colours, clip and transform of each.
pub(crate) fn push(line: &Line, width: f32, like: UiPrimitive, out: &mut Vec<UiPrimitive>) {
    let half = width * 0.5;
    // Room for the soft edge: a pixel on screen, and more where a layer unit
    // can be smaller than one.
    let reach = half + 1.0 + half * 0.25;
    let Some(bounds) = bounds(line, reach) else {
        return;
    };
    let first = out.len();
    for points in line.points.chunks(api::POINTS_PER_ROW) {
        out.push(api::points_row(
            points.iter().map(|p| row_of(p, line.length)),
        ));
    }

    let mut size = CELL.max((width * 2.0).log2().ceil().exp2());
    // Whole multiples of a power of two, so that cells share their edges exactly
    // and no pixel is in two or in none.
    let cell = |v: f32, size: f32| (v / size).floor();
    let across = |low: f32, high: f32, size: f32| cell(high, size) - cell(low, size) + 1.0;
    while across(bounds[0], bounds[2], size) * across(bounds[1], bounds[3], size) > MAX_CELLS {
        size *= 2.0;
    }
    let near = reach + size * std::f32::consts::FRAC_1_SQRT_2;
    let mut touched: Vec<([i32; 2], u32)> = Vec::new();
    for (index, pair) in line.points.windows(2).enumerate() {
        if !pair[0].joined {
            continue;
        }
        let ([ax, ay], [bx, by]) = (at(&pair[0]), at(&pair[1]));
        let (left, right) = (ax.min(bx) - reach, ax.max(bx) + reach);
        let (top, bottom) = (ay.min(by) - reach, ay.max(by) + reach);
        for y in cell(top, size) as i32..=cell(bottom, size) as i32 {
            for x in cell(left, size) as i32..=cell(right, size) as i32 {
                let centre = [(x as f32 + 0.5) * size, (y as f32 + 0.5) * size];
                if distance(centre, [ax, ay], [bx, by]) <= near {
                    touched.push(([y, x], index as u32));
                }
            }
        }
    }
    touched.sort_unstable();
    for pieces in touched.chunk_by(|a, b| a.0 == b.0) {
        let [y, x] = pieces[0].0;
        let edges = |i: i32, low: f32, high: f32| {
            let start = (i as f32 * size).max(low);
            [start, ((i + 1) as f32 * size).min(high) - start]
        };
        let [x, w] = edges(x, bounds[0], bounds[2]);
        let [y, h] = edges(y, bounds[1], bounds[3]);
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let [a, b] = ranges(pieces.iter().map(|p| p.1));
        let mut p = like;
        p.rect = [x, y, w, h];
        p.radii = [a.0 as f32, a.1 as f32, b.0 as f32, b.1 as f32];
        p.border_softness[0] = width;
        p.info[3] = (out.len() - first) as u32;
        out.push(p);
    }
}

fn at(p: &LinePoint) -> [f32; 2] {
    [p.at.x, p.at.y]
}

fn row_of(p: &LinePoint, length: f32) -> [f32; 4] {
    let flags = f32::from(u8::from(p.joined)) + 2.0 * f32::from(u8::from(p.end));
    [p.at.x, p.at.y, p.along / length.max(1.0e-6), flags]
}

/// `[left, top, right, bottom]` of all that is drawn, on whole units: its edges
/// are not on the line, so nothing shows where they are.
fn bounds(line: &Line, reach: f32) -> Option<[f32; 4]> {
    let mut found: Option<[f32; 4]> = None;
    for [x, y] in line.points.iter().map(at) {
        let b = found.get_or_insert([x, y, x, y]);
        *b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    let [left, top, right, bottom] = found?;
    let grown = [left - reach, top - reach, right + reach, bottom + reach];
    Some([
        grown[0].floor(),
        grown[1].floor(),
        grown[2].ceil(),
        grown[3].ceil(),
    ])
}

fn distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
    let long = ab[0] * ab[0] + ab[1] * ab[1];
    let t = ((ap[0] * ab[0] + ap[1] * ab[1]) / long.max(1.0e-12)).clamp(0.0, 1.0);
    (ap[0] - ab[0] * t).hypot(ap[1] - ab[1] * t)
}

/// `pieces` (rising) as two runs, each the first and how many. More runs than
/// that are joined over their smallest gaps: a piece too many costs a little and
/// changes nothing.
fn ranges(pieces: impl Iterator<Item = u32>) -> [(u32, u32); 2] {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for piece in pieces {
        match runs.last_mut() {
            Some((first, count)) if *first + *count == piece => *count += 1,
            _ => runs.push((piece, 1)),
        }
    }
    while runs.len() > 2 {
        let gap = |i: &usize| runs[i + 1].0 - (runs[*i].0 + runs[*i].1);
        let Some(at) = (0..runs.len() - 1).min_by_key(gap) else {
            break;
        };
        let next = runs.remove(at + 1);
        runs[at].1 = next.0 + next.1 - runs[at].0;
    }
    let run = |i: usize| runs.get(i).copied().unwrap_or((0, 0));
    [run(0), run(1)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use widget_asset::path::Path;

    fn drawn(text: &str, width: f32) -> Vec<UiPrimitive> {
        let like = UiPrimitive {
            info: [api::KIND_PATH, api::NO_TEXTURE, 0, 0],
            ..Default::default()
        };
        // Something else is in the batch before it.
        let mut out = vec![UiPrimitive::default()];
        let line = Path::parse(text).expect("path data").flatten(0.1);
        push(&line, width, like, &mut out);
        out
    }

    fn cells(rows: &[UiPrimitive]) -> impl Iterator<Item = (usize, &UiPrimitive)> {
        let rows = rows.iter().enumerate();
        rows.filter(|(_, p)| p.info[0] == api::KIND_PATH)
    }

    #[test]
    fn each_cell_names_the_pieces_near_it() {
        let rows = drawn("M 0 0 C 0 300 500 300 500 0 L 0 200", 10.0);
        let line = Path::parse("M 0 0 C 0 300 500 300 500 0 L 0 200").unwrap();
        let line = line.flatten(0.1);
        for (index, cell) in cells(&rows) {
            let first = index - cell.info[3] as usize;
            assert_eq!(first, 1, "the first row of points");
            let named = [0, 2].map(|i| {
                let start = cell.radii[i] as usize;
                start..start + cell.radii[i + 1] as usize
            });
            let centre = [
                cell.rect[0] + cell.rect[2] * 0.5,
                cell.rect[1] + cell.rect[3] * 0.5,
            ];
            // What is near enough to show in the cell is among them.
            let inside = 6.0 + cell.rect[2].min(cell.rect[3]) * 0.5;
            for (i, pair) in line.points.windows(2).enumerate() {
                if pair[0].joined && distance(centre, at(&pair[0]), at(&pair[1])) < inside {
                    assert!(named.iter().any(|r| r.contains(&i)), "piece {i}");
                }
            }
        }
    }

    #[test]
    fn the_cells_cover_the_line_and_never_each_other() {
        let rows = drawn("M 10 10 L 700 400 L 20 400 Z", 24.0);
        let all: Vec<_> = cells(&rows).map(|(_, p)| p.rect).collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                let apart = a[0] + a[2] <= b[0]
                    || b[0] + b[2] <= a[0]
                    || a[1] + a[3] <= b[1]
                    || b[1] + b[3] <= a[1];
                assert!(apart, "{a:?} {b:?}");
            }
        }
        // Points along the first side and off it by half the width.
        let (dx, dy) = (690.0f32, 390.0f32);
        let long = dx.hypot(dy);
        for step in 0..=200 {
            let t = step as f32 / 200.0;
            for side in [-12.5, 0.0, 12.5] {
                let x = 10.0 + dx * t - dy / long * side;
                let y = 10.0 + dy * t + dx / long * side;
                let within =
                    |r: &&[f32; 4]| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3];
                assert_eq!(all.iter().filter(within).count(), 1, "{x} {y}");
            }
        }
    }

    #[test]
    fn a_long_line_costs_the_cells_it_crosses_and_a_huge_one_a_bounded_number() {
        // A diagonal across a 4K screen, whose box has two thousand cells.
        let count = cells(&drawn("M 0 0 L 3840 2160", 4.0)).count();
        assert!(count < 220, "{count}");
        let count = cells(&drawn("M 0 0 L 900000 900000", 4.0)).count();
        assert!(count < 300, "{count}");
    }

    #[test]
    fn runs_are_joined_over_their_smallest_gaps() {
        assert_eq!(ranges([3, 4, 5].into_iter()), [(3, 3), (0, 0)]);
        assert_eq!(ranges([1, 2, 9].into_iter()), [(1, 2), (9, 1)]);
        assert_eq!(ranges([1, 5, 7, 20].into_iter()), [(1, 7), (20, 1)]);
    }
}
