// SPDX-License-Identifier: GPL-3.0-or-later
//! Integer scanline regions. Pixel centres are sampled; spans are half-open.
use std::collections::BTreeMap;

pub type Rect = [i32; 4];
pub type Point = [i32; 2];
type Span = (i32, i32);
const MIN_COORD: i32 = -(1 << 26);
const MAX_COORD: i32 = (1 << 26) - 1;
const MAX_ROWS: usize = 32768;
const MAX_SPANS: usize = 262144;
const MAX_EDGE_WORK: usize = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    And,
    Or,
    Xor,
    Diff,
    Copy,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    Alternate,
    Winding,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Region {
    rows: BTreeMap<i32, Vec<Span>>,
}

fn valid(x: i32) -> bool {
    (MIN_COORD..=MAX_COORD).contains(&x)
}
fn normalize([l, t, r, b]: Rect) -> Rect {
    [l.min(r), t.min(b), l.max(r), t.max(b)]
}
fn merge_span(spans: &mut Vec<Span>, (a, b): Span) {
    if a >= b {
        return;
    }
    if let Some(last) = spans.last_mut()
        && a <= last.1
    {
        last.1 = last.1.max(b);
        return;
    }
    spans.push((a, b));
}

impl Region {
    pub(super) fn from_pixels(pixels: impl IntoIterator<Item = Point>) -> Option<Self> {
        let mut rows = BTreeMap::<i32, Vec<Span>>::new();
        for [x, y] in pixels {
            if !valid(x) || !valid(y) || !valid(x.checked_add(1)?) || !valid(y.checked_add(1)?) {
                return None;
            }
            rows.entry(y).or_default().push((x, x + 1));
        }
        if rows.len() > MAX_ROWS {
            return None;
        }
        let mut count = 0;
        for row in rows.values_mut() {
            row.sort_unstable();
            let mut merged = Vec::new();
            for span in row.drain(..) {
                merge_span(&mut merged, span);
            }
            count += merged.len();
            if count > MAX_SPANS {
                return None;
            }
            *row = merged;
        }
        Some(Self { rows })
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    fn shape(rect: Rect, mut span: impl FnMut(i32) -> Option<Span>) -> Option<Self> {
        let [l, t, r, b] = normalize(rect);
        if !rect.into_iter().all(valid) || (b - t) as usize > MAX_ROWS {
            return None;
        }
        let mut region = Self::default();
        if l < r {
            for y in t..b {
                if let Some((a, b)) = span(y)
                    && a < b
                {
                    region.rows.insert(y, vec![(a, b)]);
                }
            }
        }
        Some(region)
    }
    pub fn rect(rect: Rect) -> Option<Self> {
        let [l, _, r, _] = normalize(rect);
        Self::shape(rect, |_| Some((l, r)))
    }
    pub fn ellipse(rect: Rect) -> Option<Self> {
        let [l, t, r, b] = normalize(rect);
        Self::round_rect(rect, r.checked_sub(l)?, b.checked_sub(t)?)
    }
    pub fn round_rect(rect: Rect, width: i32, height: i32) -> Option<Self> {
        let [l, t, r, b] = normalize(rect);
        if !rect.into_iter().all(valid) {
            return None;
        }
        let w = i128::from(width.checked_abs()?.min(r - l));
        let h = i128::from(height.checked_abs()?.min(b - t));
        if w == 0 || h == 0 {
            return Self::rect(rect);
        }
        Self::shape(rect, |y| {
            let dy = (h - 2 * i128::from((y - t).min(b - 1 - y)) - 1).max(0);
            if dy == 0 {
                return Some((l, r));
            }
            let mut lo = l;
            let mut hi = l + (r - l + 1) / 2;
            while lo < hi {
                let x = lo + (hi - lo) / 2;
                let dx = (w - 2 * i128::from(x - l) - 1).max(0);
                if dx * dx * h * h + dy * dy * w * w <= w * w * h * h {
                    hi = x;
                } else {
                    lo = x + 1;
                }
            }
            Some((lo, r - (lo - l)))
        })
    }
    pub fn polygon(contours: &[Vec<Point>], fill: Fill) -> Option<Self> {
        let mut top = MAX_COORD;
        let mut bottom = MIN_COORD;
        let mut edges = Vec::new();
        for polygon in contours {
            for &p in polygon {
                if !p.into_iter().all(valid) {
                    return None;
                }
                top = top.min(p[1]);
                bottom = bottom.max(p[1]);
            }
            if polygon.len() < 3 {
                continue;
            }
            for (&a, &b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
                if a[1] != b[1] {
                    let (lo, hi, delta) = if a[1] < b[1] { (a, b, 1) } else { (b, a, -1) };
                    edges.push((lo, hi, delta));
                    if edges.len() > MAX_SPANS {
                        return None;
                    }
                }
            }
        }
        let mut result = Self::default();
        if top >= bottom {
            return Some(result);
        }
        let height = (bottom - top) as usize;
        if height > MAX_ROWS || height.checked_mul(edges.len())? > MAX_EDGE_WORK {
            return None;
        }
        let mut count = 0;
        for y in top..bottom {
            let mut crossings = Vec::new();
            for &(a, b, d) in &edges {
                if a[1] <= y && y < b[1] {
                    let den = 2 * i128::from(b[1] - a[1]);
                    let num = i128::from(a[0]) * den
                        + i128::from(2 * (y - a[1]) + 1) * i128::from(b[0] - a[0]);
                    // First pixel whose centre is at or right of this intersection.
                    let x = ((2 * num - den) + 2 * den - 1).div_euclid(2 * den);
                    crossings.push((i32::try_from(x).ok()?, d));
                }
            }
            crossings.sort_unstable();
            let mut spans = Vec::new();
            let mut winding: i32 = 0;
            let mut previous = 0;
            for (x, d) in crossings {
                if match fill {
                    Fill::Alternate => winding.rem_euclid(2) != 0,
                    Fill::Winding => winding != 0,
                } {
                    merge_span(&mut spans, (previous, x));
                }
                previous = x;
                winding += d;
            }
            count += spans.len();
            if count > MAX_SPANS {
                return None;
            }
            if !spans.is_empty() {
                result.rows.insert(y, spans);
            }
        }
        Some(result)
    }
    pub fn combine(&self, other: &Self, mode: Mode) -> Option<Self> {
        if mode == Mode::Copy {
            return Some(self.clone());
        }
        let mut result = Self::default();
        let mut ys: Vec<_> = self.rows.keys().chain(other.rows.keys()).copied().collect();
        ys.sort_unstable();
        ys.dedup();
        if ys.len() > MAX_ROWS {
            return None;
        }
        let mut count = 0;
        for y in ys {
            let mut events = Vec::new();
            for (rows, bit) in [(&self.rows, 1), (&other.rows, 2)] {
                if let Some(row) = rows.get(&y) {
                    for &(a, b) in row {
                        events.push((a, bit));
                        events.push((b, bit));
                    }
                }
            }
            events.sort_unstable();
            let mut mask = 0;
            let mut previous = 0;
            let mut spans = Vec::new();
            for (x, bit) in events {
                if match mode {
                    Mode::And => mask == 3,
                    Mode::Or => mask != 0,
                    Mode::Xor => mask == 1 || mask == 2,
                    Mode::Diff => mask == 1,
                    Mode::Copy => unreachable!(),
                } {
                    merge_span(&mut spans, (previous, x));
                }
                mask ^= bit;
                previous = x;
            }
            count += spans.len();
            if count > MAX_SPANS {
                return None;
            }
            if !spans.is_empty() {
                result.rows.insert(y, spans);
            }
        }
        Some(result)
    }
    pub fn offset(&self, dx: i32, dy: i32) -> Option<Self> {
        let shift = |x: i32, d: i32| x.checked_add(d).filter(|&v| valid(v));
        let mut result = Self::default();
        for (&y, row) in &self.rows {
            let new_y = shift(y, dy)?;
            shift(new_y, 1)?;
            let mut spans = Vec::with_capacity(row.len());
            for &(l, r) in row {
                spans.push((shift(l, dx)?, shift(r, dx)?));
            }
            result.rows.insert(new_y, spans);
        }
        Some(result)
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.rows
            .get(&y)
            .is_some_and(|row| row.iter().any(|&(a, b)| a <= x && x < b))
    }
    pub fn intersects(&self, rect: Rect) -> bool {
        let [l, t, r, b] = normalize(rect);
        l < r
            && t < b
            && self
                .rows
                .range(t..b)
                .any(|(_, row)| row.iter().any(|&(a, b)| a < r && l < b))
    }
    pub fn bounds(&self) -> Rect {
        if self.is_empty() {
            return [0; 4];
        }
        let l = self.rows.values().map(|row| row[0].0).min().unwrap();
        let r = self
            .rows
            .values()
            .map(|row| row.last().unwrap().1)
            .max()
            .unwrap();
        [
            l,
            *self.rows.first_key_value().unwrap().0,
            r,
            *self.rows.last_key_value().unwrap().0 + 1,
        ]
    }
    pub fn class(&self) -> i32 {
        if self.is_empty() {
            return 1;
        }
        let [l, t, r, b] = self.bounds();
        if self.rows.len() == (b - t) as usize
            && self.rows.values().all(|row| row.as_slice() == [(l, r)])
        {
            2
        } else {
            3
        }
    }
    pub fn rectangles(&self) -> Vec<Rect> {
        let mut result: Vec<Rect> = Vec::new();
        let mut previous: Option<(i32, &[Span])> = None;
        for (&y, row) in &self.rows {
            if previous.is_some_and(|(py, spans)| py + 1 == y && spans == row) {
                let start = result.len() - row.len();
                for rect in &mut result[start..] {
                    rect[3] = y + 1;
                }
            } else {
                result.extend(row.iter().map(|&(l, r)| [l, y, r, y + 1]));
            }
            previous = Some((y, row));
        }
        result
    }
    pub fn data(&self) -> Option<Vec<u8>> {
        let rects = self.rectangles();
        let n = u32::try_from(rects.len()).ok()?;
        let mut data = Vec::with_capacity(32 + 16 * rects.len());
        for value in [32, 1, n, n.checked_mul(16)?] {
            data.extend(value.to_le_bytes());
        }
        for value in self.bounds().into_iter().chain(rects.into_iter().flatten()) {
            data.extend(value.to_le_bytes());
        }
        Some(data)
    }
}

impl Region {
    /// Rasterise flattened geometry at pixel centres using 1/256-unit coordinates.
    /// Original integer polygons should use `polygon` to avoid quantisation.
    pub fn polygon_subpixel(contours: &[Vec<[f64; 2]>], fill: Fill) -> Option<Self> {
        let mut edges = Vec::new();
        let mut top = MAX_COORD;
        let mut bottom = MIN_COORD;
        let mut total_points = 0usize;
        for contour in contours {
            total_points = total_points.checked_add(contour.len())?;
            if total_points > MAX_SPANS {
                return None;
            }
            let mut points = Vec::with_capacity(contour.len());
            for &[x, y] in contour {
                if !x.is_finite()
                    || !y.is_finite()
                    || x < f64::from(MIN_COORD)
                    || y < f64::from(MIN_COORD)
                    || x > f64::from(MAX_COORD)
                    || y > f64::from(MAX_COORD)
                {
                    return None;
                }
                top = top.min(y.floor() as i32);
                bottom = bottom.max(y.ceil() as i32);
                points.push([(x * 256.0).round() as i64, (y * 256.0).round() as i64]);
            }
            if points.len() < 3 {
                continue;
            }
            for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)) {
                if a[1] != b[1] {
                    edges.push(if a[1] < b[1] { (a, b, 1) } else { (b, a, -1) });
                }
            }
        }
        let mut result = Self::default();
        if top >= bottom {
            return Some(result);
        }
        let height = (bottom - top) as usize;
        if height > MAX_ROWS || height.checked_mul(edges.len())? > MAX_EDGE_WORK {
            return None;
        }
        let mut count = 0;
        for y in top..bottom {
            let scan = i64::from(y) * 256 + 128;
            let mut events = Vec::new();
            for &(a, b, d) in &edges {
                if a[1] <= scan && scan < b[1] {
                    let den = i128::from(b[1] - a[1]);
                    let num =
                        i128::from(a[0]) * den + i128::from(scan - a[1]) * i128::from(b[0] - a[0]);
                    let x = (num - 128 * den + 256 * den - 1).div_euclid(256 * den);
                    events.push((i32::try_from(x).ok()?, d));
                }
            }
            events.sort_unstable();
            let mut spans = Vec::new();
            let mut winding: i32 = 0;
            let mut prev = 0;
            for (x, d) in events {
                if match fill {
                    Fill::Alternate => winding.rem_euclid(2) != 0,
                    Fill::Winding => winding != 0,
                } {
                    merge_span(&mut spans, (prev, x));
                }
                prev = x;
                winding += d;
            }
            count += spans.len();
            if count > MAX_SPANS {
                return None;
            }
            if !spans.is_empty() {
                result.rows.insert(y, spans);
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boolean_and_bands() {
        let a = Region::rect([0, 0, 4, 3]).unwrap();
        let b = Region::rect([2, 1, 6, 2]).unwrap();
        let u = a.combine(&b, Mode::Or).unwrap();
        assert_eq!(
            u.rectangles(),
            vec![[0, 0, 4, 1], [0, 1, 6, 2], [0, 2, 4, 3]]
        );
        assert_eq!(a.combine(&b, Mode::And).unwrap().bounds(), [2, 1, 4, 2]);
        assert!(!a.combine(&b, Mode::Xor).unwrap().contains(2, 1));
        assert!(a.combine(&b, Mode::Diff).unwrap().contains(1, 1));
        assert_eq!(u.data().unwrap().len(), 80);
    }
    #[test]
    fn nested_contours() {
        let contours = vec![
            vec![[0, 0], [8, 0], [8, 8], [0, 8]],
            vec![[2, 2], [6, 2], [6, 6], [2, 6]],
        ];
        assert!(
            !Region::polygon(&contours, Fill::Alternate)
                .unwrap()
                .contains(3, 3)
        );
        assert!(
            Region::polygon(&contours, Fill::Winding)
                .unwrap()
                .contains(3, 3)
        );
    }
}
