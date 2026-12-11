// SPDX-License-Identifier: GPL-3.0-or-later
//! Region, clipping, pixel and vector drawing operations.
use super::{
    GdiState, Kind, Op,
    bitmap::{Bitmap, Pixel},
    paths::Path,
    region::{Fill, Mode, Rect, Region},
};
use crate::memory::GuestMemory;
use xenora_render2d::Point;

const MAX_POINTS: usize = 65_536;
const CLR_INVALID: u64 = u32::MAX as u64;
fn i(arg: u64) -> i32 {
    arg as i32
}
fn rect(args: &[u64]) -> Rect {
    [i(args[0]), i(args[1]), i(args[2]), i(args[3])]
}
fn read_rect(memory: &GuestMemory, ptr: u64) -> Option<Rect> {
    if ptr == 0 {
        return None;
    }
    let mut bytes = [0u8; 16];
    memory.read_bytes(ptr, &mut bytes).ok()?;
    Some(std::array::from_fn(|j| {
        i32::from_le_bytes(bytes[j * 4..j * 4 + 4].try_into().unwrap())
    }))
}
fn write_ints(memory: &mut GuestMemory, ptr: u64, values: &[i32]) -> Option<()> {
    if ptr == 0 {
        return None;
    }
    let bytes: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    memory.write_bytes(ptr, &bytes).ok()
}
fn points(memory: &GuestMemory, ptr: u64, count: u64) -> Option<Vec<[i32; 2]>> {
    let count = usize::try_from(count).ok()?;
    if ptr == 0 || count > MAX_POINTS {
        return None;
    }
    let mut bytes = vec![0u8; count * 8];
    memory.read_bytes(ptr, &mut bytes).ok()?;
    Some(
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|p| {
                [
                    i32::from_le_bytes(p[0..4].try_into().unwrap()),
                    i32::from_le_bytes(p[4..8].try_into().unwrap()),
                ]
            })
            .collect(),
    )
}
fn mode(v: u64) -> Option<Mode> {
    Some(match v as u32 {
        1 => Mode::And,
        2 => Mode::Or,
        3 => Mode::Xor,
        4 => Mode::Diff,
        5 => Mode::Copy,
        _ => return None,
    })
}
fn fill(v: u64) -> Option<Fill> {
    Some(match v as u32 {
        1 => Fill::Alternate,
        2 => Fill::Winding,
        _ => return None,
    })
}
fn fill_number(v: Fill) -> u64 {
    match v {
        Fill::Alternate => 1,
        Fill::Winding => 2,
    }
}
fn color(v: u64) -> Pixel {
    [v as u8, (v >> 8) as u8, (v >> 16) as u8, 255]
}
fn colorref(p: Pixel) -> u64 {
    u64::from(p[0]) | (u64::from(p[1]) << 8) | (u64::from(p[2]) << 16)
}
fn point(p: [i32; 2]) -> Point {
    Point::new(f64::from(p[0]), f64::from(p[1]))
}
fn mapped(g: &GdiState, dc: u64, p: [i32; 2]) -> Option<Point> {
    Some(point(g.dc(dc)?.state.point(p)?))
}
fn map_rect(g: &GdiState, dc: u64, [l, t, r, b]: Rect) -> Option<Rect> {
    let state = &g.dc(dc)?.state;
    let a = state.point([l, t])?;
    let z = state.point([r, b])?;
    Some([
        a[0].min(z[0]),
        a[1].min(z[1]),
        a[0].max(z[0]),
        a[1].max(z[1]),
    ])
}
fn map_region(g: &GdiState, dc: u64, region: &Region) -> Option<Region> {
    let state = &g.dc(dc)?.state;
    if state.point([0, 0])? == [0, 0]
        && state.point([1, 1])? == [1, 1]
        && state.point([1024, 1024])? == [1024, 1024]
    {
        return Some(region.clone());
    }
    let mut contours = Vec::new();
    for rect in region.rectangles() {
        let [l, t, r, b] = map_rect(g, dc, rect)?;
        if l < r && t < b {
            contours.push(vec![[l, t], [r, t], [r, b], [l, b]]);
        }
    }
    Region::polygon(&contours, Fill::Winding)
}
fn map_points(g: &GdiState, dc: u64, pts: &[[i32; 2]]) -> Option<Vec<Point>> {
    pts.iter().map(|&p| mapped(g, dc, p)).collect()
}
fn rect_points([l, t, r, b]: Rect) -> Vec<Point> {
    [[l, t], [r, t], [r, b], [l, b]].map(point).to_vec()
}
fn ellipse_points([l, t, r, b]: Rect, corner: [i32; 2]) -> Vec<Point> {
    let w = f64::from(r) - f64::from(l);
    let h = f64::from(b) - f64::from(t);
    let rx = (f64::from(corner[0]).abs().min(w)) / 2.0;
    let ry = (f64::from(corner[1]).abs().min(h)) / 2.0;
    if rx == 0.0 || ry == 0.0 {
        return rect_points([l, t, r, b]);
    }
    let steps = ((rx.max(ry) * 2.0).sqrt().ceil() as usize).clamp(4, 256);
    let mut pts = Vec::with_capacity(4 * (steps + 1));
    for (cx, cy, start) in [
        (
            f64::from(r) - rx,
            f64::from(t) + ry,
            -std::f64::consts::FRAC_PI_2,
        ),
        (f64::from(r) - rx, f64::from(b) - ry, 0.0),
        (
            f64::from(l) + rx,
            f64::from(b) - ry,
            std::f64::consts::FRAC_PI_2,
        ),
        (f64::from(l) + rx, f64::from(t) + ry, std::f64::consts::PI),
    ] {
        for k in 0..=steps {
            let a = start + std::f64::consts::FRAC_PI_2 * k as f64 / steps as f64;
            pts.push(Point::new(cx + rx * a.cos(), cy + ry * a.sin()));
        }
    }
    pts
}
#[derive(Clone, Copy)]
enum Ink {
    SelectedBrush,
    Brush(u64),
    Solid(Pixel),
    Invert,
}
fn paint(
    g: &GdiState,
    dc: u64,
    bitmap: &mut Bitmap,
    clip: &Region,
    region: &Region,
    ink: Ink,
) -> Option<()> {
    let clipped = region.combine(clip, Mode::And)?;
    for [l, t, r, b] in clipped.rectangles() {
        for y in t.max(0)..b.min(bitmap.height as i32) {
            for x in l.max(0)..r.min(bitmap.width as i32) {
                let dst = &mut bitmap.pixels[y as usize * bitmap.width as usize + x as usize];
                match ink {
                    Ink::Invert => {
                        for value in &mut dst[..3] {
                            *value = !*value;
                        }
                    }
                    Ink::Solid(c) => *dst = c,
                    Ink::SelectedBrush => {
                        if let Some(c) = g.brush_pixel(dc, x, y) {
                            *dst = c;
                        }
                    }
                    Ink::Brush(handle) => {
                        if let Some(c) = g.brush_at(dc, handle, x, y) {
                            *dst = c;
                        }
                    }
                }
            }
        }
    }
    Some(())
}
fn paint_region(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    dc: u64,
    region: &Region,
    ink: Ink,
) -> Option<()> {
    let mut bitmap = g.snapshot(dc, memory)?;
    let clip = g.clip(dc, &bitmap)?;
    paint(g, dc, &mut bitmap, &clip, region, ink)?;
    g.write_surface(dc, memory, bitmap)
}
fn paint_path(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    dc: u64,
    path: &Path,
    do_fill: bool,
    do_stroke: bool,
    fill_override: Option<&Region>,
) -> Option<()> {
    let mut bitmap = g.snapshot(dc, memory)?;
    let clip = g.clip(dc, &bitmap)?;
    if do_fill {
        if let Some(region) = fill_override {
            paint(g, dc, &mut bitmap, &clip, region, Ink::SelectedBrush)?;
        } else {
            let region = path.fill_region(g.dc(dc)?.state.fill)?;
            paint(g, dc, &mut bitmap, &clip, &region, Ink::SelectedBrush)?;
        }
    }
    if do_stroke && let Some(pen) = g.pen(dc) {
        let region = if let Some(style) = pen.cosmetic {
            path.cosmetic_region(style)?
        } else {
            path.stroke_region(pen.width, &pen.style)?
        };
        paint(g, dc, &mut bitmap, &clip, &region, Ink::Solid(pen.color))?;
    }
    g.write_surface(dc, memory, bitmap)
}
fn figures(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    dc: u64,
    contours: &[Vec<Point>],
    closed: bool,
    do_fill: bool,
    fill_override: Option<&Region>,
) -> Option<()> {
    let mut path = g.dc(dc)?.path.clone();
    let recording = path.is_open();
    if !recording && !path.begin() {
        return None;
    }
    for contour in contours {
        if !path.polyline(contour, closed) {
            return None;
        }
    }
    if recording {
        g.dc_mut(dc)?.path = path;
        return Some(());
    }
    path.end();
    paint_path(g, memory, dc, &path, do_fill, true, fill_override)
}
fn rect_frame(rect: Rect, width: i32, height: i32) -> Option<Region> {
    let [l, t, r, b] = rect;
    if width <= 0 || height <= 0 {
        return None;
    }
    let outer = Region::rect(rect)?;
    let inner = [
        l.checked_add(width)?,
        t.checked_add(height)?,
        r.checked_sub(width)?,
        b.checked_sub(height)?,
    ];
    if inner[0] >= inner[2] || inner[1] >= inner[3] {
        return Some(outer);
    }
    outer.combine(&Region::rect(inner)?, Mode::Diff)
}
fn frame_region(region: &Region, width: i32, height: i32) -> Option<Region> {
    if !(1..=128).contains(&width) || !(1..=128).contains(&height) {
        return None;
    }
    if region.class() == 2 {
        return rect_frame(region.bounds(), width, height);
    }
    let [_, t, _, b] = region.bounds();
    let work = region
        .rectangles()
        .len()
        .max((b - t) as usize)
        .checked_mul((2 * (width + height)) as usize)?;
    if work > 4_000_000 {
        return None;
    }
    let mut interior = region.clone();
    // Erode one axis at a time. Work remains bounded by region and frame size limits.
    for dx in -width..=width {
        if dx != 0 {
            interior = interior.combine(&region.offset(dx, 0)?, Mode::And)?;
        }
    }
    let horizontal = interior.clone();
    for dy in -height..=height {
        if dy != 0 {
            interior = interior.combine(&horizontal.offset(0, dy)?, Mode::And)?;
        }
    }
    region.combine(&interior, Mode::Diff)
}
fn change_clip(
    g: &mut GdiState,
    memory: &GuestMemory,
    dc: u64,
    new: Option<Region>,
    mode: Mode,
) -> Option<u64> {
    if mode == Mode::Copy {
        let class = match &new {
            Some(r) => r.class(),
            None => 2,
        };
        g.dc_mut(dc)?.state.clip = new;
        return Some(class as u64);
    }
    let bitmap = g.snapshot(dc, memory)?;
    let current = g.clip(dc, &bitmap)?;
    let result = current.combine(&new?, mode)?;
    let class = result.class();
    g.dc_mut(dc)?.state.clip = Some(result);
    Some(class as u64)
}
fn bool_result(ok: bool) -> Option<u64> {
    Some(u64::from(ok))
}

pub(super) fn call(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    op: Op,
    args: &[u64],
) -> Option<u64> {
    use Op::*;
    let dc = args[0];
    match op {
        CreateRectRgn => g.insert(Kind::Region(Region::rect(rect(args))?), false),
        CreateRectRgnIndirect => {
            g.insert(Kind::Region(Region::rect(read_rect(memory, dc)?)?), false)
        }
        CreateEllipticRgn => g.insert(Kind::Region(Region::ellipse(rect(args))?), false),
        CreateRoundRectRgn => g.insert(
            Kind::Region(Region::round_rect(rect(args), i(args[4]), i(args[5]))?),
            false,
        ),
        CreatePolygonRgn => g.insert(
            Kind::Region(Region::polygon(
                &[points(memory, dc, args[1])?],
                fill(args[2])?,
            )?),
            false,
        ),
        CombineRgn => {
            let m = mode(args[3])?;
            let a = g.region(args[1])?;
            let b = if m == Mode::Copy {
                a
            } else {
                g.region(args[2])?
            };
            let r = a.combine(b, m)?;
            let class = r.class();
            *g.region_mut(dc)? = r;
            Some(class as u64)
        }
        OffsetRgn => {
            let r = g.region(dc)?.offset(i(args[1]), i(args[2]))?;
            let class = r.class();
            *g.region_mut(dc)? = r;
            Some(class as u64)
        }
        EqualRgn => bool_result(g.region(dc)? == g.region(args[1])?),
        PtInRegion => bool_result(g.region(dc)?.contains(i(args[1]), i(args[2]))),
        RectInRegion => bool_result(g.region(dc)?.intersects(read_rect(memory, args[1])?)),
        GetRgnBox => {
            let r = g.region(dc)?;
            write_ints(memory, args[1], &r.bounds())?;
            Some(r.class() as u64)
        }
        GetRegionData => {
            let bytes = g.region(dc)?.data()?;
            if args[2] == 0 {
                return Some(bytes.len() as u64);
            }
            if args[1] < bytes.len() as u64 {
                return None;
            }
            memory.write_bytes(args[2], &bytes).ok()?;
            Some(bytes.len() as u64)
        }
        SelectClipRgn | ExtSelectClipRgn => {
            let m = if matches!(op, SelectClipRgn) {
                Mode::Copy
            } else {
                mode(args[2])?
            };
            let new = if args[1] == 0 {
                None
            } else {
                Some(g.region(args[1])?.clone())
            };
            change_clip(g, memory, dc, new, m)
        }
        IntersectClipRect | ExcludeClipRect => {
            let r = Region::rect(map_rect(g, dc, rect(&args[1..]))?)?;
            change_clip(
                g,
                memory,
                dc,
                Some(r),
                if matches!(op, IntersectClipRect) {
                    Mode::And
                } else {
                    Mode::Diff
                },
            )
        }
        GetClipBox => {
            let bitmap = g.snapshot(dc, memory)?;
            let r = g.clip(dc, &bitmap)?;
            let [l, t, right, b] = r.bounds();
            let s = &g.dc(dc)?.state;
            let a = s.inverse_point([l, t])?;
            let z = s.inverse_point([right, b])?;
            let bounds = [
                a[0].min(z[0]),
                a[1].min(z[1]),
                a[0].max(z[0]),
                a[1].max(z[1]),
            ];
            write_ints(memory, args[1], &bounds)?;
            Some(r.class() as u64)
        }
        BeginPath => bool_result(g.dc_mut(dc)?.path.begin()),
        EndPath => bool_result(g.dc_mut(dc)?.path.end()),
        AbortPath => bool_result(g.dc_mut(dc)?.path.abort()),
        CloseFigure => bool_result(g.dc_mut(dc)?.path.close_figure()),
        MoveToEx => {
            let next = [i(args[1]), i(args[2])];
            let old = g.dc(dc)?.state.current;
            let mut path = g.dc(dc)?.path.clone();
            if path.is_open() && !path.move_to(mapped(g, dc, next)?) {
                return None;
            }
            if args[3] != 0 {
                write_ints(memory, args[3], &old)?;
            }
            let d = g.dc_mut(dc)?;
            d.state.current = next;
            d.path = path;
            Some(1)
        }
        LineTo | PolylineTo | PolyBezierTo => {
            let next = if matches!(op, LineTo) {
                vec![[i(args[1]), i(args[2])]]
            } else {
                points(memory, args[1], args[2])?
            };
            let last = *next.last()?;
            let current = mapped(g, dc, g.dc(dc)?.state.current)?;
            let mapped = map_points(g, dc, &next)?;
            let mut path = g.dc(dc)?.path.clone();
            let recording = path.is_open();
            if !recording {
                path = Path::default();
                path.begin();
            }
            let ok = if matches!(op, PolyBezierTo) {
                path.polybezier_to(current, &mapped)
            } else if matches!(op, LineTo) {
                path.line_to(current, mapped[0])
            } else {
                path.polyline_to(current, &mapped)
            };
            if !ok {
                return None;
            }
            if recording {
                g.dc_mut(dc)?.path = path;
            } else {
                path.end();
                paint_path(g, memory, dc, &path, false, true, None)?;
            }
            g.dc_mut(dc)?.state.current = last;
            Some(1)
        }
        Polyline | PolyBezier | Polygon => {
            let p = map_points(g, dc, &points(memory, args[1], args[2])?)?;
            if matches!(op, PolyBezier) {
                let mut path = g.dc(dc)?.path.clone();
                let recording = path.is_open();
                if !recording {
                    path = Path::default();
                    path.begin();
                }
                if !path.polybezier(&p) {
                    return None;
                }
                if recording {
                    g.dc_mut(dc)?.path = path;
                } else {
                    path.end();
                    paint_path(g, memory, dc, &path, false, true, None)?;
                }
            } else {
                let polygon = matches!(op, Polygon);
                if polygon && p.len() < 3 {
                    return None;
                }
                figures(g, memory, dc, &[p], polygon, polygon, None)?;
            }
            Some(1)
        }
        PolyPolygon => {
            let count = usize::try_from(args[3]).ok()?;
            if count == 0 || count > MAX_POINTS {
                return None;
            }
            let mut counts = Vec::with_capacity(count);
            let mut total = 0usize;
            for j in 0..count {
                let n =
                    usize::try_from(memory.read_u32(args[2].checked_add((j * 4) as u64)?).ok()?)
                        .ok()?;
                if n < 3 {
                    return None;
                }
                total = total.checked_add(n)?;
                if total > MAX_POINTS {
                    return None;
                }
                counts.push(n);
            }
            let p = map_points(g, dc, &points(memory, args[1], total as u64)?)?;
            let mut offset = 0;
            let contours: Vec<_> = counts
                .into_iter()
                .map(|n| {
                    let c = p[offset..offset + n].to_vec();
                    offset += n;
                    c
                })
                .collect();
            figures(g, memory, dc, &contours, true, true, None)?;
            Some(1)
        }
        FillPath | StrokePath | StrokeAndFillPath => {
            let mut path = g.dc(dc)?.path.clone();
            if !path.is_closed() {
                return None;
            }
            if matches!(op, StrokeAndFillPath) {
                for figure in &mut path.figures {
                    figure.closed = true;
                }
            }
            paint_path(
                g,
                memory,
                dc,
                &path,
                !matches!(op, StrokePath),
                !matches!(op, FillPath),
                None,
            )?;
            g.dc_mut(dc)?.path.abort();
            Some(1)
        }
        PathToRegion => {
            let d = g.dc(dc)?;
            let region = d.path.fill_region(d.state.fill)?;
            let handle = g.insert(Kind::Region(region), false)?;
            g.dc_mut(dc)?.path.abort();
            Some(handle)
        }
        SetPixel | GetPixel => {
            let result = (|| {
                let [x, y] = g.dc(dc)?.state.point([i(args[1]), i(args[2])])?;
                let mut bitmap = g.snapshot(dc, memory)?;
                if x < 0
                    || y < 0
                    || x >= bitmap.width as i32
                    || y >= bitmap.height as i32
                    || !g.clip(dc, &bitmap)?.contains(x, y)
                {
                    return None;
                }
                let idx = y as usize * bitmap.width as usize + x as usize;
                if matches!(op, GetPixel) {
                    return Some(colorref(bitmap.pixels[idx]));
                }
                let p = color(args[3]);
                bitmap.pixels[idx] = p;
                g.write_surface(dc, memory, bitmap)?;
                Some(colorref(g.snapshot(dc, memory)?.pixels[idx]))
            })();
            Some(result.unwrap_or(CLR_INVALID))
        }
        Rectangle | RoundRect | Ellipse => {
            let r = map_rect(g, dc, rect(&args[1..]))?;
            let (contour, region) = if matches!(op, Rectangle) {
                let mut contour = r;
                if !g.dc(dc)?.path.is_open()
                    && g.pen(dc).is_some_and(|p| p.width == 1.0)
                    && r[0] < r[2]
                    && r[1] < r[3]
                {
                    contour[2] -= 1;
                    contour[3] -= 1;
                }
                (rect_points(contour), Region::rect(r)?)
            } else {
                let [l, t, right, b] = r;
                let dims = if matches!(op, Ellipse) {
                    [right.checked_sub(l)?, b.checked_sub(t)?]
                } else {
                    let state = &g.dc(dc)?.state;
                    let a = state.point([0, 0])?;
                    let z = state.point([i(args[5]), i(args[6])])?;
                    [z[0].checked_sub(a[0])?, z[1].checked_sub(a[1])?]
                };
                (
                    ellipse_points(r, dims),
                    Region::round_rect(r, dims[0], dims[1])?,
                )
            };
            figures(g, memory, dc, &[contour], true, true, Some(&region))?;
            Some(1)
        }
        FillRgn | FrameRgn | InvertRgn => {
            let mut region = g.region(args[1])?.clone();
            let ink = if matches!(op, InvertRgn) {
                Ink::Invert
            } else {
                if !g.is_brush(args[2]) {
                    return None;
                }
                Ink::Brush(args[2])
            };
            if matches!(op, FrameRgn) {
                region = frame_region(&region, i(args[3]), i(args[4]))?;
            }
            let region = map_region(g, dc, &region)?;
            paint_region(g, memory, dc, &region, ink)?;
            Some(1)
        }
        SetPolyFillMode => {
            let mode = fill(args[1])?;
            let state = &mut g.dc_mut(dc)?.state;
            let old = fill_number(state.fill);
            state.fill = mode;
            Some(old)
        }
        FillRect | FrameRect | InvertRect => {
            let r = map_rect(g, dc, read_rect(memory, args[1])?)?;
            let region = if matches!(op, FrameRect) {
                rect_frame(r, 1, 1)?
            } else {
                Region::rect(r)?
            };
            let ink = if matches!(op, InvertRect) {
                Ink::Invert
            } else {
                if !g.is_brush(args[2]) {
                    return None;
                }
                Ink::Brush(args[2])
            };
            paint_region(g, memory, dc, &region, ink)?;
            Some(1)
        }
        _ => None,
    }
}
