// SPDX-License-Identifier: GPL-3.0-or-later
//! Device-context path bracket and flattened curve geometry.
use super::region::{Fill, Region};
use xenora_render2d::{
    Point,
    geom::flatten_cubic,
    stroke::{DashStyle, StrokeStyle, stroke_polyline},
};

const MAX_POINTS: usize = 65536;
const MAX_COORD: f64 = 67_108_863.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PathState {
    #[default]
    Absent,
    Open,
    Closed,
}
#[derive(Clone, Debug)]
pub struct Figure {
    pub points: Vec<Point>,
    pub closed: bool,
}
#[derive(Clone, Debug, Default)]
pub struct Path {
    pub state: PathState,
    pub figures: Vec<Figure>,
    active: Option<usize>,
}

fn point_valid(p: Point) -> bool {
    p.x.is_finite() && p.y.is_finite() && p.x.abs() <= MAX_COORD && p.y.abs() <= MAX_COORD
}
fn point_array(p: Point) -> [f64; 2] {
    [p.x, p.y]
}
fn to_contour(points: &[Point]) -> Vec<[f64; 2]> {
    points.iter().copied().map(point_array).collect()
}

impl Path {
    pub fn is_open(&self) -> bool {
        self.state == PathState::Open
    }
    pub fn is_closed(&self) -> bool {
        self.state == PathState::Closed
    }
    pub fn begin(&mut self) -> bool {
        if self.is_open() {
            return false;
        }
        self.figures.clear();
        self.active = None;
        self.state = PathState::Open;
        true
    }
    pub fn end(&mut self) -> bool {
        if !self.is_open() {
            return false;
        }
        self.active = None;
        self.state = PathState::Closed;
        true
    }
    pub fn abort(&mut self) -> bool {
        *self = Self::default();
        true
    }
    pub fn close_figure(&mut self) -> bool {
        if !self.is_open() {
            return false;
        }
        if let Some(i) = self.active.take() {
            self.figures[i].closed = true;
        }
        true
    }
    fn len(&self) -> usize {
        self.figures.iter().map(|f| f.points.len()).sum()
    }
    fn can_add(&self, points: &[Point]) -> bool {
        self.is_open()
            && points.len() <= MAX_POINTS.saturating_sub(self.len())
            && points.iter().copied().all(point_valid)
    }
    pub fn move_to(&mut self, p: Point) -> bool {
        if !self.can_add(&[p]) {
            return false;
        }
        // Successive moves without segments leave only the final empty figure.
        if let Some(i) = self.active
            && self.figures[i].points.len() == 1
        {
            self.figures[i].points[0] = p;
            return true;
        }
        self.figures.push(Figure {
            points: vec![p],
            closed: false,
        });
        self.active = Some(self.figures.len() - 1);
        true
    }
    pub fn line_to(&mut self, current: Point, end: Point) -> bool {
        self.polyline_to(current, &[end])
    }
    pub fn polyline_to(&mut self, current: Point, endpoints: &[Point]) -> bool {
        if endpoints.is_empty() || !point_valid(current) || !self.can_add(endpoints) {
            return false;
        }
        let start_new = self
            .active
            .is_none_or(|i| self.figures[i].points.last().copied() != Some(current));
        if start_new
            && (endpoints.len() >= MAX_POINTS.saturating_sub(self.len()) || !self.move_to(current))
        {
            return false;
        }
        let i = self.active.unwrap();
        self.figures[i].points.extend_from_slice(endpoints);
        true
    }
    pub fn polyline(&mut self, points: &[Point], closed: bool) -> bool {
        if points.len() < 2 || !self.can_add(points) {
            return false;
        }
        self.figures.push(Figure {
            points: points.to_vec(),
            closed,
        });
        self.active = None;
        true
    }
    fn flatten(start: Point, controls: &[Point], budget: usize) -> Option<Vec<Point>> {
        if controls.is_empty()
            || !controls.len().is_multiple_of(3)
            || !point_valid(start)
            || !controls.iter().copied().all(point_valid)
        {
            return None;
        }
        let mut result = Vec::new();
        let mut previous = start;
        for segment in controls.as_chunks::<3>().0 {
            let points = flatten_cubic(previous, segment[0], segment[1], segment[2]);
            if points.last().copied() != Some(segment[2])
                || points.len() > budget.saturating_sub(result.len())
            {
                return None;
            }
            result.extend(points);
            previous = segment[2];
        }
        Some(result)
    }
    pub fn polybezier(&mut self, points: &[Point]) -> bool {
        if !self.is_open() || points.len() < 4 || points.len() > MAX_POINTS {
            return false;
        }
        let Some(mut flattened) = Self::flatten(
            points[0],
            &points[1..],
            MAX_POINTS.saturating_sub(self.len() + 1),
        ) else {
            return false;
        };
        flattened.insert(0, points[0]);
        self.polyline(&flattened, false)
    }
    pub fn polybezier_to(&mut self, current: Point, controls: &[Point]) -> bool {
        if !self.is_open() || controls.len() > MAX_POINTS {
            return false;
        }
        let Some(flattened) =
            Self::flatten(current, controls, MAX_POINTS.saturating_sub(self.len()))
        else {
            return false;
        };
        self.polyline_to(current, &flattened)
    }
    pub fn fill_region(&self, fill: Fill) -> Option<Region> {
        if !self.is_closed() {
            return None;
        }
        let contours = self
            .figures
            .iter()
            .map(|f| to_contour(&f.points))
            .collect::<Vec<_>>();
        Region::polygon_subpixel(&contours, fill)
    }
    pub fn cosmetic_region(&self, style: u32) -> Option<Region> {
        if !self.is_closed() {
            return None;
        }
        let pattern: &[bool] = match style {
            0 => &[true],
            1 => &[true, true, true, false, false],
            2 => &[true, false],
            3 => &[true, true, true, false, true, false],
            4 => &[true, true, true, false, true, false, true, false],
            _ => return None,
        };
        let mut pixels = Vec::new();
        let mut steps = 0usize;
        for figure in &self.figures {
            let mut phase = 0usize;
            let count = figure.points.len();
            if count < 2 {
                continue;
            }
            let segments = if figure.closed { count } else { count - 1 };
            for i in 0..segments {
                let a = figure.points[i];
                let b = figure.points[(i + 1) % count];
                let (mut x, mut y) = (a.x.round() as i32, a.y.round() as i32);
                let (end_x, end_y) = (b.x.round() as i32, b.y.round() as i32);
                let dx = (end_x - x).abs();
                let dy = -(end_y - y).abs();
                steps = steps.checked_add(dx.max(-dy) as usize)?;
                if steps > 262144 {
                    return None;
                }
                let sx = (end_x - x).signum();
                let sy = (end_y - y).signum();
                let mut error = dx + dy;
                // Directed line: include the start pixel and exclude the endpoint.
                while (x, y) != (end_x, end_y) {
                    if pattern[phase % pattern.len()] {
                        pixels.push([x, y]);
                    }
                    phase += 1;
                    let doubled = error * 2;
                    if doubled >= dy {
                        error += dy;
                        x += sx;
                    }
                    if doubled <= dx {
                        error += dx;
                        y += sy;
                    }
                }
            }
        }
        Region::from_pixels(pixels)
    }
    pub fn stroke_region(&self, width: f64, style: &StrokeStyle) -> Option<Region> {
        if !self.is_closed() || !width.is_finite() || width <= 0.0 || width > 32768.0 {
            return None;
        }
        let mut contours = Vec::new();
        let mut point_count = 0usize;
        for f in &self.figures {
            if f.points.len() < 2 {
                continue;
            }
            let pieces = if f.closed && style.dash != DashStyle::Solid {
                let mut points = f.points.clone();
                points.push(points[0]);
                stroke_polyline(&points, width, false, style)
            } else {
                stroke_polyline(&f.points, width, f.closed, style)
            };
            for piece in pieces {
                point_count = point_count.checked_add(piece.len())?;
                if point_count > MAX_POINTS {
                    return None;
                }
                let mut contour = to_contour(&piece);
                let area: f64 = contour
                    .iter()
                    .zip(contour.iter().cycle().skip(1))
                    .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
                    .sum();
                // Make every stroke piece contribute the same winding sign, so overlap remains filled.
                if area < 0.0 {
                    contour.reverse();
                }
                contours.push(contour);
            }
        }
        Region::polygon_subpixel(&contours, Fill::Winding)
    }
}
