// SPDX-License-Identifier: GPL-3.0-or-later

//! Geometry primitives: points, rectangles, affine 3x2 matrices and the
//! deterministic flattening of quadratic/cubic Bezier curves and elliptical
//! arcs into polylines.

/// Flatness tolerance in device units for recursive Bezier subdivision.
pub const FLATTEN_TOLERANCE: f64 = 0.25;
/// Maximum recursive subdivision depth; curves which still exceed the
/// tolerance at this depth fail the flattening budget.
pub const FLATTEN_MAX_DEPTH: u32 = 16;
/// Bound on the number of flattened points produced for a single curve or
/// arc, guarding against degenerate inputs.
pub const MAX_FLATTENED_POINTS: usize = 4096;

use std::ops::Sub;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn lerp(self, other: Self, t: f64) -> Self {
        Self {
            x: self.x + (other.x - self.x) * t,
            y: self.y + (other.y - self.y) * t,
        }
    }

    pub fn distance(self, other: Self) -> f64 {
        let dx = other.x - self.x;
        let dy = other.y - self.y;
        (dx * dx + dy * dy).sqrt()
    }

    pub fn scale(self, factor: f64) -> Self {
        Self::new(self.x * factor, self.y * factor)
    }
}

impl std::ops::Add<Point> for Point {
    type Output = Point;
    fn add(self, rhs: Point) -> Point {
        Point::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl std::ops::Sub<Point> for Point {
    type Output = Point;
    fn sub(self, rhs: Point) -> Point {
        Point::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl std::ops::Mul<f64> for Point {
    type Output = Point;
    fn mul(self, rhs: f64) -> Point {
        Point::new(self.x * rhs, self.y * rhs)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Rect {
    pub const fn new(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> f64 {
        self.right - self.left
    }

    pub fn height(self) -> f64 {
        self.bottom - self.top
    }

    pub fn contains(self, point: Point) -> bool {
        point.x >= self.left && point.x < self.right && point.y >= self.top && point.y < self.bottom
    }
}

/// Affine 2D transform matching the public D2D1_MATRIX_3X2_F layout:
/// `x' = x * m11 + y * m21 + dx`, `y' = x * m12 + y * m22 + dy`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix3x2 {
    pub m11: f64,
    pub m12: f64,
    pub m21: f64,
    pub m22: f64,
    pub dx: f64,
    pub dy: f64,
}

impl Matrix3x2 {
    pub const IDENTITY: Self = Self {
        m11: 1.0,
        m12: 0.0,
        m21: 0.0,
        m22: 1.0,
        dx: 0.0,
        dy: 0.0,
    };

    pub fn translation(x: f64, y: f64) -> Self {
        Self {
            dx: x,
            dy: y,
            ..Self::IDENTITY
        }
    }

    pub fn scale(x: f64, y: f64) -> Self {
        Self {
            m11: x,
            m22: y,
            ..Self::IDENTITY
        }
    }

    /// Rotation by `degrees` clockwise in a y-down coordinate system about
    /// the origin, matching the public D2D1 rotation matrix semantics.
    pub fn rotation(degrees: f64) -> Self {
        let radians = degrees.to_radians();
        let (sin, cos) = radians.sin_cos();
        Self {
            m11: cos,
            m12: sin,
            m21: -sin,
            m22: cos,
            dx: 0.0,
            dy: 0.0,
        }
    }

    /// `self` applied after `other` (`self * other` in row-vector order).
    pub fn multiply(self, other: Self) -> Self {
        Self {
            m11: other.m11 * self.m11 + other.m12 * self.m21,
            m12: other.m11 * self.m12 + other.m12 * self.m22,
            m21: other.m21 * self.m11 + other.m22 * self.m21,
            m22: other.m21 * self.m12 + other.m22 * self.m22,
            dx: other.dx * self.m11 + other.dy * self.m21 + self.dx,
            dy: other.dx * self.m12 + other.dy * self.m22 + self.dy,
        }
    }

    pub fn transform_point(self, point: Point) -> Point {
        Point {
            x: point.x * self.m11 + point.y * self.m21 + self.dx,
            y: point.x * self.m12 + point.y * self.m22 + self.dy,
        }
    }

    /// Inverse, or `None` when the linear part is singular.
    pub fn invert(self) -> Option<Self> {
        let det = self.m11 * self.m22 - self.m12 * self.m21;
        if !det.is_finite() || det.abs() < 1e-12 || !self.dx.is_finite() || !self.dy.is_finite() {
            return None;
        }
        let inv = 1.0 / det;
        let m11 = self.m22 * inv;
        let m12 = -self.m12 * inv;
        let m21 = -self.m21 * inv;
        let m22 = self.m11 * inv;
        Some(Self {
            m11,
            m12,
            m21,
            m22,
            dx: -(self.dx * m11 + self.dy * m21),
            dy: -(self.dx * m12 + self.dy * m22),
        })
    }
}

fn flat_enough_quad(p0: Point, c: Point, p1: Point, tolerance: f64) -> bool {
    // Distance of the control point from the chord.
    let chord = p1.sub(p0);
    let len2 = chord.x * chord.x + chord.y * chord.y;
    if len2 < 1e-12 {
        return c.distance(p0) <= tolerance;
    }
    let rel = c - p0;
    let t = ((rel.x * chord.x + rel.y * chord.y) / len2).clamp(0., 1.);
    c.distance(p0 + chord * t) <= tolerance
}

fn flatten_quad_into(out: &mut Vec<Point>, p0: Point, c: Point, p1: Point, depth: u32) -> bool {
    if out.len() >= MAX_FLATTENED_POINTS {
        return false;
    }
    if flat_enough_quad(p0, c, p1, FLATTEN_TOLERANCE) {
        out.push(p1);
        return true;
    }
    if depth >= FLATTEN_MAX_DEPTH {
        return false;
    }
    let m0 = p0.lerp(c, 0.5);
    let m1 = c.lerp(p1, 0.5);
    let mid = m0.lerp(m1, 0.5);
    flatten_quad_into(out, p0, m0, mid, depth + 1) && flatten_quad_into(out, mid, m1, p1, depth + 1)
}

/// Flatten a quadratic Bezier from `p0` through control `c` to `p1`. The
/// returned polyline excludes `p0` and ends at `p1`; empty when the point
/// budget is exhausted.
pub fn flatten_quadratic(p0: Point, c: Point, p1: Point) -> Vec<Point> {
    if [p0, c, p1]
        .iter()
        .any(|p| !p.x.is_finite() || !p.y.is_finite() || p.x.abs() > 1e12 || p.y.abs() > 1e12)
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    if !flatten_quad_into(&mut out, p0, c, p1, 0) {
        return Vec::new();
    }
    out
}

fn flat_enough_cubic(p0: Point, c0: Point, c1: Point, p1: Point, tolerance: f64) -> bool {
    flat_enough_quad(p0, c0, p1, tolerance) && flat_enough_quad(p0, c1, p1, tolerance)
}

fn flatten_cubic_into(
    out: &mut Vec<Point>,
    p0: Point,
    c0: Point,
    c1: Point,
    p1: Point,
    depth: u32,
) -> bool {
    if out.len() >= MAX_FLATTENED_POINTS {
        return false;
    }
    if flat_enough_cubic(p0, c0, c1, p1, FLATTEN_TOLERANCE) {
        out.push(p1);
        return true;
    }
    if depth >= FLATTEN_MAX_DEPTH {
        return false;
    }
    let q0 = p0.lerp(c0, 0.5);
    let q1 = c0.lerp(c1, 0.5);
    let q2 = c1.lerp(p1, 0.5);
    let r0 = q0.lerp(q1, 0.5);
    let r1 = q1.lerp(q2, 0.5);
    let mid = r0.lerp(r1, 0.5);
    flatten_cubic_into(out, p0, q0, r0, mid, depth + 1)
        && flatten_cubic_into(out, mid, r1, q2, p1, depth + 1)
}

/// Flatten a cubic Bezier. Same contract as [`flatten_quadratic`].
pub fn flatten_cubic(p0: Point, c0: Point, c1: Point, p1: Point) -> Vec<Point> {
    if [p0, c0, c1, p1]
        .iter()
        .any(|p| !p.x.is_finite() || !p.y.is_finite() || p.x.abs() > 1e12 || p.y.abs() > 1e12)
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    if !flatten_cubic_into(&mut out, p0, c0, c1, p1, 0) {
        return Vec::new();
    }
    out
}

/// Flatten an elliptical arc using the public SVG endpoint parameterization
/// (which the D2D arc segment shares): from `start` to `end` with radii
/// `radius`, rotation `x_axis_rotation` in degrees, large-arc and
/// clockwise-sweep flags. Returns the polyline excluding `start`.
pub fn flatten_arc(
    start: Point,
    end: Point,
    radius: Point,
    x_axis_rotation: f64,
    large_arc: bool,
    sweep_clockwise: bool,
) -> Vec<Point> {
    if [
        start.x,
        start.y,
        end.x,
        end.y,
        radius.x,
        radius.y,
        x_axis_rotation,
    ]
    .iter()
    .any(|v| !v.is_finite() || v.abs() > 1e12)
    {
        return Vec::new();
    }
    let mut rx = radius.x.abs();
    let mut ry = radius.y.abs();
    if rx < 1e-12 || ry < 1e-12 || start.distance(end) < 1e-12 {
        return vec![end];
    }
    let phi = x_axis_rotation.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();
    let dx = (start.x - end.x) / 2.0;
    let dy = (start.y - end.y) / 2.0;
    let x1p = cos_phi * dx + sin_phi * dy;
    let y1p = -sin_phi * dx + cos_phi * dy;
    // Radius correction per the endpoint parameterization.
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let factor = if den == 0.0 {
        0.0
    } else {
        (num.max(0.0) / den).sqrt()
            * if large_arc == sweep_clockwise {
                -1.0
            } else {
                1.0
            }
    };
    let cxp = factor * rx * y1p / ry;
    let cyp = factor * -ry * x1p / rx;
    let cx = cos_phi * cxp - sin_phi * cyp + (start.x + end.x) / 2.0;
    let cy = sin_phi * cxp + cos_phi * cyp + (start.y + end.y) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| -> f64 {
        let dot = ux * vx + uy * vy;
        let len = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
        let mut a = (dot / len.max(1e-12)).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            a = -a;
        }
        a
    };
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = uy.atan2(ux);
    let mut delta = angle(ux, uy, vx, vy);
    if sweep_clockwise && delta < 0.0 {
        delta += std::f64::consts::TAU;
    } else if !sweep_clockwise && delta > 0.0 {
        delta -= std::f64::consts::TAU;
    }
    // Approximate each arc section with its endpoint-tangent cubic.
    // Limit the angle further for large ellipses to bound cubic error.
    let max_radius = rx.max(ry);
    let step = (FLATTEN_TOLERANCE / max_radius).powf(1.0 / 6.0).min(1.0);
    let steps = (delta.abs() / step).ceil().max(1.0) as usize;
    if steps > MAX_FLATTENED_POINTS {
        return Vec::new();
    }
    let point = |t: f64| {
        Point::new(
            cx + cos_phi * rx * t.cos() - sin_phi * ry * t.sin(),
            cy + sin_phi * rx * t.cos() + cos_phi * ry * t.sin(),
        )
    };
    let tangent = |t: f64| {
        Point::new(
            -cos_phi * rx * t.sin() - sin_phi * ry * t.cos(),
            -sin_phi * rx * t.sin() + cos_phi * ry * t.cos(),
        )
    };
    let mut out = Vec::new();
    for i in 0..steps {
        let a = theta1 + delta * i as f64 / steps as f64;
        let b = theta1 + delta * (i + 1) as f64 / steps as f64;
        let k = 4.0 / 3.0 * ((b - a) / 4.0).tan();
        let p0 = if i == 0 { start } else { point(a) };
        let p1 = point(b);
        let points = flatten_cubic(p0, p0 + tangent(a) * k, p1 - tangent(b) * k, p1);
        if points.is_empty() || out.len() + points.len() > MAX_FLATTENED_POINTS {
            return Vec::new();
        }
        out.extend(points);
    }
    if let Some(last) = out.last_mut() {
        *last = end;
    }
    out
}

impl std::ops::Neg for Point {
    type Output = Point;
    fn neg(self) -> Point {
        Point::new(-self.x, -self.y)
    }
}
