// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic antialiased polygon rasterization by ordered 4x4
//! supersampling, with the two public fill rules: `Alternate` (even-odd
//! parity) and `Winding` (non-zero winding number).
//!
//! Scanline crossings use the half-open `[y0, y1)` edge rule so a vertex
//! shared by two edges is counted exactly once; horizontal edges never
//! cross. Subsample positions are fixed at `(x + (i % 4 + 0.5) / 4,
//! y + (i / 4 + 0.5) / 4)` and the output alpha is `covered * 255 / 16`
//! truncated to an integer. A subsample exactly on a span boundary belongs
//! to the span on its right, making boundary ownership deterministic.

use crate::geom::Point;

/// Maximum canvas edge count accepted for a single rasterization, keeping
/// corrupt or hostile geometry bounded.
pub const MAX_FILL_EDGES: usize = 16384;
/// Maximum raster target dimension in either axis.
pub const MAX_RASTER_DIMENSION: u32 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillRule {
    /// Even-odd parity (D2D1_FILL_MODE_ALTERNATE).
    Alternate,
    /// Non-zero winding number (D2D1_FILL_MODE_WINDING).
    Winding,
}

/// 8-bit coverage mask, tightly packed in row-major order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverageMask {
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}

impl CoverageMask {
    pub fn empty(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            alpha: if width <= MAX_RASTER_DIMENSION && height <= MAX_RASTER_DIMENSION {
                vec![0; (width * height) as usize]
            } else {
                Vec::new()
            },
        }
    }

    pub fn at(&self, x: u32, y: u32) -> u8 {
        self.alpha[(y * self.width + x) as usize]
    }
}

struct Edge {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

/// Collect the non-horizontal closed-contour edges in device space.
fn collect_edges(contours: &[Vec<Point>]) -> Vec<Edge> {
    let mut edges = Vec::new();
    for contour in contours {
        if contour.len() < 2 {
            continue;
        }
        for index in 0..contour.len() {
            let a = contour[index];
            let b = contour[(index + 1) % contour.len()];
            if (a.y - b.y).abs() < 1e-12 {
                continue;
            }
            edges.push(Edge {
                x0: a.x,
                y0: a.y,
                x1: b.x,
                y1: b.y,
            });
        }
    }
    edges
}

/// Rasterize closed `contours` into a coverage mask of `width`x`height`
/// device pixels. Coordinates are device-space; the mask covers the pixel
/// rectangle [0, width) x [0, height).
pub fn fill_coverage(
    contours: &[Vec<Point>],
    rule: FillRule,
    width: u32,
    height: u32,
) -> CoverageMask {
    let mut mask = CoverageMask::empty(width, height);
    if width == 0 || height == 0 || width > MAX_RASTER_DIMENSION || height > MAX_RASTER_DIMENSION {
        return mask;
    }
    if contours
        .iter()
        .map(Vec::len)
        .try_fold(0usize, |sum, n| sum.checked_add(n))
        .is_none_or(|n| n > MAX_FILL_EDGES)
        || contours
            .iter()
            .flatten()
            .any(|p| !p.x.is_finite() || !p.y.is_finite())
    {
        return mask;
    }
    let edges = collect_edges(contours);
    if edges.is_empty() || edges.len() > MAX_FILL_EDGES {
        return mask;
    }
    // counts[x] accumulates covered subsamples for pixel column x of the
    // current pixel row; four subsample scanlines are folded into one row.
    let mut counts = vec![0u8; width as usize];
    let mut crossings: Vec<(f64, i32)> = Vec::with_capacity(64);
    for sub_y in 0..height * 4 {
        let pixel_row = sub_y / 4;
        let sy = (sub_y as f64 + 0.5) / 4.0;
        crossings.clear();
        for edge in &edges {
            let (lo, hi) = if edge.y0 < edge.y1 {
                (edge.y0, edge.y1)
            } else {
                (edge.y1, edge.y0)
            };
            if sy >= lo && sy < hi {
                let x = edge.x0 + (sy - edge.y0) * (edge.x1 - edge.x0) / (edge.y1 - edge.y0);
                // +1 when the edge descends (y increasing downward).
                let direction = if edge.y0 < edge.y1 { 1 } else { -1 };
                crossings.push((x, direction));
            }
        }
        // Walk the sorted crossings; the winding state is constant between
        // consecutive crossing x positions. Empty scanlines still fold the
        // row below, so this work is skipped but never the folding.
        if !crossings.is_empty() {
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding: i32 = 0;
            let mut parity: i32 = 0;
            let mut span_start = 0.0f64;
            let mut inside = false;
            let mut iter = crossings.iter().peekable();
            // State left of the first crossing is always outside.
            while let Some(&(x, direction)) = iter.next() {
                // Flush the span [span_start, x) with the previous state.
                if inside {
                    mark_span(&mut counts, span_start, x);
                }
                // Co-located crossings are applied together so that a
                // subsample cannot land inside a zero-width span.
                let mut delta = 0i32;
                let mut count = 0i32;
                delta += direction;
                count += 1;
                while let Some(&&(nx, nd)) = iter.peek() {
                    if (nx - x).abs() < 1e-12 {
                        delta += nd;
                        count += 1;
                        iter.next();
                    } else {
                        break;
                    }
                }
                winding += delta;
                parity += count;
                inside = match rule {
                    FillRule::Alternate => parity % 2 != 0,
                    FillRule::Winding => winding != 0,
                };
                span_start = x;
            }
        }
        // Fold subsample columns into pixel coverage counts.
        if sub_y % 4 == 3 {
            let row_base = (pixel_row * width) as usize;
            for (x, &count) in counts.iter().enumerate() {
                mask.alpha[row_base + x] = (u32::from(count) * 255 / 16) as u8;
            }
            counts.fill(0);
        }
    }
    mask
}

/// Mark every subsample column whose center x lies in `[x0, x1)` within the
/// current subsample scanline. `counts` holds 4 accumulated rows.
fn mark_span(counts: &mut [u8], x0: f64, x1: f64) {
    if x1 <= x0 {
        return;
    }
    let width = counts.len() as u32;
    // First subsample column whose center is >= x0.
    let first = ((x0 * 4.0) - 0.5).ceil().clamp(0., (width * 4) as f64) as i64;
    let last = ((x1 * 4.0) - 0.5).ceil().clamp(0., (width * 4) as f64) as i64 - 1;
    if last < first {
        return;
    }
    let first = first as u32;
    let last = (last as u32).min(width * 4 - 1);
    for sub_x in first..=last {
        let px = (sub_x / 4) as usize;
        if px < counts.len() {
            counts[px] = counts[px].saturating_add(1);
        }
    }
}
