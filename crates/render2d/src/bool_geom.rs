// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded scanline decomposition of flattened polygon sets. Every vertex
//! and proper edge intersection contributes a sweep event. Between successive
//! events the ordering of nonhorizontal edges cannot change, so selected
//! filled intervals are represented by trapezoids.

use crate::{
    Point,
    raster::FillRule,
    stroke::{StrokeStyle, checked_stroke_polyline},
};

pub const MAX_EDGES: usize = 2048;
pub const MAX_OUTPUT: usize = 4096;
const EPS: f64 = 1e-9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryError {
    Invalid,
    Budget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CombineMode {
    Union,
    Intersect,
    Xor,
    Exclude,
}

#[derive(Clone, Copy)]
pub struct Geometry<'a> {
    pub contours: &'a [Vec<Point>],
    pub rule: FillRule,
}

#[derive(Clone, Copy)]
struct Edge {
    a: Point,
    b: Point,
    source: usize,
}

impl Edge {
    fn x(self, y: f64) -> f64 {
        self.a.x + (y - self.a.y) * (self.b.x - self.a.x) / (self.b.y - self.a.y)
    }
}

fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - a.y * b.x
}

fn validate(g: Geometry<'_>) -> Result<(), GeometryError> {
    let mut count = 0usize;
    for c in g.contours {
        count = count.checked_add(c.len()).ok_or(GeometryError::Budget)?;
        if count > MAX_EDGES {
            return Err(GeometryError::Budget);
        }
        if c.iter()
            .any(|p| !p.x.is_finite() || !p.y.is_finite() || p.x.abs() > 1e9 || p.y.abs() > 1e9)
        {
            return Err(GeometryError::Invalid);
        }
    }
    Ok(())
}

fn inside(winding: i32, rule: FillRule) -> bool {
    match rule {
        FillRule::Alternate => winding % 2 != 0,
        FillRule::Winding => winding != 0,
    }
}

pub fn contains(g: Geometry<'_>, p: Point) -> Result<bool, GeometryError> {
    validate(g)?;
    if !p.x.is_finite() || !p.y.is_finite() {
        return Err(GeometryError::Invalid);
    }
    let mut winding = 0;
    let mut boundary = false;
    for c in g.contours {
        for (&a, &b) in c.iter().zip(c.iter().cycle().skip(1)) {
            if a == b {
                continue;
            }
            let d = b - a;
            let r = p - a;
            if cross(d, r).abs() <= EPS * d.distance(Point::new(0., 0.))
                && p.x >= a.x.min(b.x) - EPS
                && p.x <= a.x.max(b.x) + EPS
                && p.y >= a.y.min(b.y) - EPS
                && p.y <= a.y.max(b.y) + EPS
            {
                boundary = true;
            }
            if p.y >= a.y.min(b.y) && p.y < a.y.max(b.y) && (Edge { a, b, source: 0 }).x(p.y) > p.x
            {
                winding += if b.y > a.y { 1 } else { -1 };
            }
        }
    }
    if inside(winding, g.rule) {
        return Ok(true);
    }
    if boundary {
        // A segment duplicated in opposite directions or a zero-area figure
        // is not a filled boundary. Check the reconstructed actual boundary.
        for c in outline(g)? {
            for (&a, &b) in c.iter().zip(c.iter().cycle().skip(1)) {
                if cross(b - a, p - a).abs() <= EPS * a.distance(b)
                    && p.x >= a.x.min(b.x) - EPS
                    && p.x <= a.x.max(b.x) + EPS
                    && p.y >= a.y.min(b.y) - EPS
                    && p.y <= a.y.max(b.y) + EPS
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn decompose(
    a: Geometry<'_>,
    b: Geometry<'_>,
    mode: CombineMode,
) -> Result<Vec<Vec<Point>>, GeometryError> {
    validate(a)?;
    validate(b)?;
    let mut edges = Vec::new();
    let mut heights = Vec::new();
    for (source, g) in [a, b].into_iter().enumerate() {
        for c in g.contours {
            for (&p, &q) in c.iter().zip(c.iter().cycle().skip(1)) {
                heights.push(p.y);
                if p.y != q.y {
                    edges.push(Edge { a: p, b: q, source });
                }
            }
        }
    }
    if heights.len() > MAX_EDGES {
        return Err(GeometryError::Budget);
    }
    for (i, e) in edges.iter().enumerate() {
        let d = e.b - e.a;
        for f in &edges[..i] {
            let v = f.b - f.a;
            let denom = cross(d, v);
            if denom == 0. {
                continue;
            }
            let t = cross(f.a - e.a, v) / denom;
            let u = cross(f.a - e.a, d) / denom;
            if t > 0. && t < 1. && u > 0. && u < 1. {
                heights.push(e.a.y + t * d.y);
                if heights.len() > MAX_OUTPUT {
                    return Err(GeometryError::Budget);
                }
            }
        }
    }
    heights.sort_by(f64::total_cmp);
    heights.dedup_by(|a, b| (*a - *b).abs() <= EPS);
    let mut result = Vec::new();
    let selected = |w: [i32; 2]| {
        let x = inside(w[0], a.rule);
        let y = inside(w[1], b.rule);
        match mode {
            CombineMode::Union => x || y,
            CombineMode::Intersect => x && y,
            CombineMode::Xor => x != y,
            CombineMode::Exclude => x && !y,
        }
    };
    for band in heights.windows(2) {
        let (lo, hi) = (band[0], band[1]);
        let mid = lo + (hi - lo) * 0.5;
        let mut active: Vec<_> = edges
            .iter()
            .copied()
            .filter(|e| mid > e.a.y.min(e.b.y) && mid < e.a.y.max(e.b.y))
            .collect();
        active.sort_by(|a, b| a.x(mid).total_cmp(&b.x(mid)));
        let mut winding = [0; 2];
        let mut left = None;
        let mut i = 0;
        while i < active.len() {
            let edge = active[i];
            let before = selected(winding);
            let x = edge.x(mid);
            while i < active.len() && (active[i].x(mid) - x).abs() <= EPS {
                let e = active[i];
                winding[e.source] += if e.b.y > e.a.y { 1 } else { -1 };
                i += 1;
            }
            let after = selected(winding);
            if !before && after {
                left = Some(edge);
            }
            if before
                && !after
                && let Some(l) = left.take()
            {
                if result.len() >= MAX_OUTPUT {
                    return Err(GeometryError::Budget);
                }
                if edge.x(mid) > l.x(mid) + EPS {
                    result.push(vec![
                        Point::new(l.x(lo), lo),
                        Point::new(edge.x(lo), lo),
                        Point::new(edge.x(hi), hi),
                        Point::new(l.x(hi), hi),
                    ]);
                }
            }
        }
    }
    Ok(result)
}

/// Reconstruct oriented boundaries by cancelling horizontal edges shared
/// by adjacent trapezoids. Split horizontal intervals at every endpoint so
/// a T junction cancels only its overlapping subinterval.
fn boundaries(bands: &[Vec<Point>]) -> Result<Vec<Vec<Point>>, GeometryError> {
    use std::collections::BTreeMap;
    let mut horizontal: Vec<(f64, f64, i32)> = Vec::new();
    let mut sides = Vec::new();
    for c in bands {
        for (&a, &b) in c.iter().zip(c.iter().cycle().skip(1)) {
            if a.distance(b) <= EPS {
                continue;
            }
            if a.y == b.y {
                let sign = if a.x < b.x { 1 } else { -1 };
                horizontal.push((a.y, a.x.min(b.x), sign));
                horizontal.push((a.y, a.x.max(b.x), -sign));
            } else {
                sides.push((a, b));
            }
        }
    }
    horizontal.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut i = 0;
    while i < horizontal.len() {
        let y = horizontal[i].0;
        let mut winding = 0;
        let mut previous = horizontal[i].1;
        while i < horizontal.len() && horizontal[i].0 == y {
            let x = horizontal[i].1;
            if x - previous > EPS && winding != 0 {
                let pair = (Point::new(previous, y), Point::new(x, y));
                sides.push(if winding > 0 { pair } else { (pair.1, pair.0) });
            }
            while i < horizontal.len() && horizontal[i].0 == y && (horizontal[i].1 - x).abs() <= EPS
            {
                winding += horizontal[i].2;
                i += 1;
            }
            previous = x;
        }
        if winding != 0 {
            return Err(GeometryError::Invalid);
        }
    }
    let mut endpoints: Vec<(Point, usize, bool)> = sides
        .iter()
        .enumerate()
        .flat_map(|(i, (a, b))| [(*a, i, false), (*b, i, true)])
        .collect();
    endpoints.sort_by(|a, b| a.0.y.total_cmp(&b.0.y).then(a.0.x.total_cmp(&b.0.x)));
    let mut vertices = Vec::new();
    let mut indices = vec![[0; 2]; sides.len()];
    for (p, i, end) in endpoints {
        if vertices
            .last()
            .is_none_or(|v: &Point| v.y != p.y || (v.x - p.x).abs() > EPS)
        {
            vertices.push(p);
        }
        indices[i][usize::from(end)] = vertices.len() - 1;
    }
    let mut outgoing: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, [a, b]) in indices.iter().copied().enumerate() {
        if a != b {
            outgoing.entry(a).or_default().push(i);
        }
    }
    let mut used = vec![false; sides.len()];
    let mut result = Vec::new();
    for i in 0..sides.len() {
        if used[i] || indices[i][0] == indices[i][1] {
            continue;
        }
        let start = indices[i][0];
        let mut edge = i;
        let mut ring = Vec::new();
        loop {
            if used[edge] {
                return Err(GeometryError::Invalid);
            }
            used[edge] = true;
            let [a, b] = indices[edge];
            ring.push(vertices[a]);
            if b == start {
                break;
            }
            let incoming = vertices[b] - vertices[a];
            let Some(next) = outgoing.get(&b).and_then(|list| {
                list.iter().copied().filter(|j| !used[*j]).min_by(|i, j| {
                    let angle = |k: usize| {
                        let d = vertices[indices[k][1]] - vertices[b];
                        cross(incoming, d)
                            .atan2(incoming.x * d.x + incoming.y * d.y)
                            .rem_euclid(std::f64::consts::TAU)
                    };
                    angle(*i).total_cmp(&angle(*j))
                })
            }) else {
                return Err(GeometryError::Invalid);
            };
            edge = next;
        }
        // Remove vertices on straight segments introduced by sweep events.
        let mut compact: Vec<Point> = Vec::new();
        for p in ring {
            while compact.len() > 1 {
                let a = compact[compact.len() - 2];
                let b = compact[compact.len() - 1];
                if cross(b - a, p - b).abs() > EPS
                    || (b - a).x * (p - b).x + (b - a).y * (p - b).y < 0.
                {
                    break;
                }
                compact.pop();
            }
            compact.push(p);
        }
        if compact.len() > 2 && signed_area(&compact).abs() > EPS {
            result.push(compact);
        }
    }
    if result.iter().map(Vec::len).sum::<usize>() > MAX_EDGES {
        return Err(GeometryError::Budget);
    }
    Ok(result)
}

pub fn combine(
    a: Geometry<'_>,
    b: Geometry<'_>,
    mode: CombineMode,
) -> Result<Vec<Vec<Point>>, GeometryError> {
    boundaries(&decompose(a, b, mode)?)
}

pub fn simplify(g: Geometry<'_>) -> Result<Vec<Vec<Point>>, GeometryError> {
    validate(g)?;
    Ok(g.contours.to_vec())
}

pub fn outline(g: Geometry<'_>) -> Result<Vec<Vec<Point>>, GeometryError> {
    combine(
        g,
        Geometry {
            contours: &[],
            rule: FillRule::Alternate,
        },
        CombineMode::Union,
    )
}

fn signed_area(c: &[Point]) -> f64 {
    let Some(&origin) = c.first() else {
        return 0.;
    };
    c.iter()
        .zip(c.iter().cycle().skip(1))
        .map(|(&a, &b)| cross(a - origin, b - origin))
        .sum::<f64>()
        * 0.5
}

pub fn area(g: Geometry<'_>) -> Result<f64, GeometryError> {
    Ok(decompose(
        g,
        Geometry {
            contours: &[],
            rule: FillRule::Alternate,
        },
        CombineMode::Union,
    )?
    .iter()
    .map(|c| signed_area(c).abs())
    .sum())
}

pub fn length(g: Geometry<'_>, closed: &[bool]) -> Result<f64, GeometryError> {
    validate(g)?;
    Ok(g.contours
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut length = c.windows(2).map(|p| p[0].distance(p[1])).sum::<f64>();
            if closed.get(i) == Some(&true)
                && let (Some(a), Some(b)) = (c.first(), c.last())
            {
                length += a.distance(*b);
            }
            length
        })
        .sum())
}

pub fn tessellate(g: Geometry<'_>) -> Result<Vec<[Point; 3]>, GeometryError> {
    Ok(decompose(
        g,
        Geometry {
            contours: &[],
            rule: FillRule::Alternate,
        },
        CombineMode::Union,
    )?
    .into_iter()
    .flat_map(|c| [[c[0], c[1], c[2]], [c[0], c[2], c[3]]])
    .filter(|t| signed_area(t).abs() > EPS)
    .collect())
}

pub fn widen(
    g: Geometry<'_>,
    closed: &[bool],
    width: f64,
    style: &StrokeStyle,
) -> Result<Vec<Vec<Point>>, GeometryError> {
    validate(g)?;
    if !width.is_finite()
        || width < 0.
        || !style.dash_offset.is_finite()
        || !style.miter_limit.is_finite()
        || style.dash.pattern().is_none()
    {
        return Err(GeometryError::Invalid);
    }
    let mut pieces = Vec::new();
    for (i, c) in g.contours.iter().enumerate() {
        pieces.extend(
            checked_stroke_polyline(c, width, closed.get(i) == Some(&true), style)
                .ok_or(GeometryError::Budget)?,
        );
        if pieces.iter().map(Vec::len).sum::<usize>() > MAX_EDGES {
            return Err(GeometryError::Budget);
        }
    }
    outline(Geometry {
        contours: &pieces,
        rule: FillRule::Winding,
    })
}

/// Expand in local space before applying a world transform. In particular,
/// a nonuniform transform scales the entire stroke cross-section.
pub fn widen_transformed(
    g: Geometry<'_>,
    closed: &[bool],
    width: f64,
    style: &StrokeStyle,
    transform: crate::Matrix3x2,
) -> Result<Vec<Vec<Point>>, GeometryError> {
    let mut contours = widen(g, closed, width, style)?;
    for point in contours.iter_mut().flatten() {
        *point = transform.transform_point(*point);
    }
    validate(Geometry {
        contours: &contours,
        rule: FillRule::Winding,
    })?;
    Ok(contours)
}
