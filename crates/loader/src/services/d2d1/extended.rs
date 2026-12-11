// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use crate::cpu::CpuState;
use xenora_render2d::{
    Bitmap,
    bool_geom::{self, CombineMode, Geometry, GeometryError},
    canvas::{BitmapFormat, CompositeMode, ExtendMode, Interpolation, Layer},
    raster::{self, FillRule},
    stroke::StrokeStyle,
};

fn f32_at(bytes: &[u8], at: usize) -> f64 {
    f32::from_le_bytes(bytes[at..at + 4].try_into().expect("fixed field")) as f64
}
fn point_at(bytes: &[u8], at: usize) -> Point {
    Point::new(f32_at(bytes, at), f32_at(bytes, at + 4))
}
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("fixed field"))
}
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("fixed field"))
}
fn point_arg(v: u64) -> Point {
    Point::new(
        f32::from_bits(v as u32) as f64,
        f32::from_bits((v >> 32) as u32) as f64,
    )
}
fn xmm(cpu: &CpuState, index: usize) -> f64 {
    f32::from_bits(cpu.xmm[index] as u32) as f64
}
fn finite(p: Point) -> bool {
    p.x.is_finite() && p.y.is_finite()
}
fn rule(mode: u32) -> FillRule {
    if mode == 1 {
        FillRule::Winding
    } else {
        FillRule::Alternate
    }
}
fn fail(e: GeometryError) -> u64 {
    match e {
        GeometryError::Invalid => E_INVALIDARG,
        GeometryError::Budget => E_OUTOFMEMORY,
    }
}

pub(super) fn sink_invalid(d: &mut D2D1, sink: u64) {
    let Some(ObjectKind::GeometrySink { path }) = d.live(sink).map(|o| &o.kind) else {
        return;
    };
    let path = *path;
    if let Some(ObjectKind::PathGeometry { invalid, .. }) = d.live_mut(path).map(|o| &mut o.kind) {
        *invalid = true;
    }
}

pub(super) fn append_curve(d: &mut D2D1, sink: u64, curve: impl FnOnce(Point) -> Vec<Point>) {
    let ok = with_sink_path(d, sink, |contours, closed, _| {
        if contours.len() != closed.len() + 1 {
            return false;
        }
        let total = contours.iter().map(Vec::len).sum::<usize>();
        let Some(last) = contours.last_mut() else {
            return false;
        };
        let Some(&start) = last.last() else {
            return false;
        };
        let pts = curve(start);
        if pts.is_empty()
            || pts.iter().any(|p| !finite(*p))
            || total + pts.len() > MAX_FIGURE_POINTS
        {
            return false;
        }
        last.extend(pts);
        true
    });
    if ok != Some(true) {
        sink_invalid(d, sink);
    }
}

pub(super) fn sink_add_quadratic(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let mut b = [0; 16];
    if m.read_bytes(a.rdx, &mut b).is_err() {
        sink_invalid(d, a.rcx);
        return 0;
    }
    append_curve(d, a.rcx, |p| {
        geom::flatten_quadratic(p, point_at(&b, 0), point_at(&b, 8))
    });
    0
}
pub(super) fn sink_add_arc(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let mut b = [0; 28];
    if m.read_bytes(a.rdx, &mut b).is_err() || u32_at(&b, 20) > 1 || u32_at(&b, 24) > 1 {
        sink_invalid(d, a.rcx);
        return 0;
    }
    append_curve(d, a.rcx, |p| {
        geom::flatten_arc(
            p,
            point_at(&b, 0),
            point_at(&b, 8),
            f32_at(&b, 16),
            u32_at(&b, 24) == 1,
            u32_at(&b, 20) == 1,
        )
    });
    0
}
fn sink_bulk(
    d: &mut D2D1,
    a: &Win64Args,
    m: &GuestMemory,
    size: usize,
    curve: impl Fn(Point, &[u8]) -> Vec<Point>,
) {
    let count = a.r8 as u32 as usize;
    if count > MAX_FIGURE_POINTS {
        sink_invalid(d, a.rcx);
        return;
    }
    let mut bytes = vec![0; count * size];
    if m.read_bytes(a.rdx, &mut bytes).is_err() {
        sink_invalid(d, a.rcx);
        return;
    }
    for b in bytes.chunks_exact(size) {
        append_curve(d, a.rcx, |p| curve(p, b));
    }
}
pub(super) fn sink_add_quadratics(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    sink_bulk(d, a, m, 16, |p, b| {
        geom::flatten_quadratic(p, point_at(b, 0), point_at(b, 8))
    });
    0
}
pub(super) fn sink_add_lines(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    sink_bulk(d, a, m, 8, |_, b| vec![point_at(b, 0)]);
    0
}
pub(super) fn sink_add_beziers(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    sink_bulk(d, a, m, 24, |p, b| {
        geom::flatten_cubic(p, point_at(b, 0), point_at(b, 8), point_at(b, 16))
    });
    0
}

struct GeometryData {
    contours: Vec<Vec<Point>>,
    closed: Vec<bool>,
    hollow: Vec<bool>,
    rule: FillRule,
}

fn geometry_all(d: &D2D1, address: u64, m: &GuestMemory, transform: u64) -> Option<GeometryData> {
    let kind = &d.live(address)?.kind;
    let (mut contours, closed, mode) = rt_geometry_contours(kind)?;
    let hollow = match kind {
        ObjectKind::PathGeometry { hollow, .. } => hollow.clone(),
        _ => vec![false; contours.len()],
    };
    if transform != 0 {
        let t = read_matrix(m, transform)?;
        for p in contours.iter_mut().flatten() {
            *p = t.transform_point(*p);
        }
    }
    Some(GeometryData {
        contours,
        closed,
        hollow,
        rule: rule(mode),
    })
}
fn geometry(
    d: &D2D1,
    address: u64,
    m: &GuestMemory,
    transform: u64,
) -> Option<(Vec<Vec<Point>>, Vec<bool>, FillRule)> {
    let GeometryData {
        contours,
        closed,
        hollow,
        rule,
    } = geometry_all(d, address, m, transform)?;
    let (contours, closed) = contours
        .into_iter()
        .zip(closed)
        .zip(hollow)
        .filter_map(|((contour, closed), hollow)| (!hollow).then_some((contour, closed)))
        .unzip();
    Some((contours, closed, rule))
}

fn write_f32(m: &mut GuestMemory, out: u64, result: Result<f64, GeometryError>) -> u64 {
    match result {
        Ok(v) => {
            if out != 0 && m.write_bytes(out, &(v as f32).to_le_bytes()).is_ok() {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(e) => fail(e),
    }
}
fn write_bool(m: &mut GuestMemory, out: u64, result: Result<bool, GeometryError>) -> u64 {
    match result {
        Ok(v) => {
            if out != 0 && m.write_bytes(out, &u32::from(v).to_le_bytes()).is_ok() {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(e) => fail(e),
    }
}
fn tolerance_error(value: f64) -> Option<u64> {
    if !value.is_finite() || value <= 0. {
        Some(E_INVALIDARG)
    } else if value < geom::FLATTEN_TOLERANCE {
        Some(E_NOTIMPL)
    } else {
        None
    }
}
fn stack_float(a: &Win64Args, m: &GuestMemory, index: usize) -> f64 {
    f32::from_bits(stack_arg(a, m, index).unwrap_or(0) as u32) as f64
}
fn world_matrix(m: &GuestMemory, address: u64) -> Option<Matrix3x2> {
    if address == 0 {
        Some(Matrix3x2::IDENTITY)
    } else {
        read_matrix(m, address)
    }
}
fn geometry_area(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(error) = tolerance_error(xmm(cpu, 2)) {
        return error;
    }
    let Some((c, _, r)) = geometry(d, a.rcx, m, a.rdx) else {
        return E_INVALIDARG;
    };
    write_f32(
        m,
        a.r9,
        bool_geom::area(Geometry {
            contours: &c,
            rule: r,
        }),
    )
}
fn geometry_length(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(error) = tolerance_error(xmm(cpu, 2)) {
        return error;
    }
    let Some(GeometryData {
        contours: c,
        closed,
        rule: r,
        ..
    }) = geometry_all(d, a.rcx, m, a.rdx)
    else {
        return E_INVALIDARG;
    };
    write_f32(
        m,
        a.r9,
        bool_geom::length(
            Geometry {
                contours: &c,
                rule: r,
            },
            &closed,
        ),
    )
}
fn geometry_contains(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(error) = tolerance_error(xmm(cpu, 3)) {
        return error;
    }
    let Some((c, _, r)) = geometry(d, a.rcx, m, a.r8) else {
        return E_INVALIDARG;
    };
    let out = stack_arg(a, m, 4).unwrap_or(0);
    write_bool(
        m,
        out,
        bool_geom::contains(
            Geometry {
                contours: &c,
                rule: r,
            },
            point_arg(a.rdx),
        ),
    )
}
fn stroke_style(d: &D2D1, address: u64) -> Option<StrokeStyle> {
    if address == 0 {
        return Some(StrokeStyle::default());
    }
    match d.live(address).map(|o| &o.kind) {
        Some(ObjectKind::StrokeStyle { style }) => Some(*style),
        _ => None,
    }
}
fn geometry_stroke_contains(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(error) = tolerance_error(stack_float(a, m, 5)) {
        return error;
    }
    let Some(transform) = world_matrix(m, stack_arg(a, m, 4).unwrap_or(0)) else {
        return E_INVALIDARG;
    };
    let Some(GeometryData {
        contours: c,
        closed,
        rule: r,
        ..
    }) = geometry_all(d, a.rcx, m, 0)
    else {
        return E_INVALIDARG;
    };
    let Some(style) = stroke_style(d, a.r9) else {
        return E_INVALIDARG;
    };
    let out = stack_arg(a, m, 6).unwrap_or(0);
    let result = bool_geom::widen_transformed(
        Geometry {
            contours: &c,
            rule: r,
        },
        &closed,
        xmm(cpu, 2),
        &style,
        transform,
    )
    .and_then(|p| {
        bool_geom::contains(
            Geometry {
                contours: &p,
                rule: FillRule::Winding,
            },
            point_arg(a.rdx),
        )
    });
    write_bool(m, out, result)
}
fn emit_geometry(
    d: &mut D2D1,
    sink: u64,
    result: Result<Vec<Vec<Point>>, GeometryError>,
    fill: FillRule,
) -> u64 {
    emit_geometry_with_flags(d, sink, result, None, fill)
}
fn emit_geometry_with_flags(
    d: &mut D2D1,
    sink: u64,
    result: Result<Vec<Vec<Point>>, GeometryError>,
    flags: Option<(Vec<bool>, Vec<bool>)>,
    fill: FillRule,
) -> u64 {
    let contours = match result {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let ok = with_sink_path(d, sink, |dst, closed, hollow| {
        if dst.len() != closed.len()
            || dst.iter().map(Vec::len).sum::<usize>()
                + contours.iter().map(Vec::len).sum::<usize>()
                > MAX_FIGURE_POINTS
        {
            return false;
        }
        let (end, fill) =
            flags.unwrap_or_else(|| (vec![true; contours.len()], vec![false; contours.len()]));
        closed.extend(end);
        hollow.extend(fill);
        dst.extend(contours);
        true
    });
    if ok != Some(true) {
        return D2DERR_WRONG_STATE;
    }
    let Some(ObjectKind::GeometrySink { path }) = d.live(sink).map(|o| &o.kind) else {
        return E_INVALIDARG;
    };
    let path = *path;
    if let Some(ObjectKind::PathGeometry { fill_rule, .. }) = d.live_mut(path).map(|o| &mut o.kind)
    {
        *fill_rule = u32::from(fill == FillRule::Winding);
    }
    S_OK
}
fn geometry_combine(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(error) = tolerance_error(stack_float(a, m, 4)) {
        return error;
    }
    let mode = match a.r8 as u32 {
        0 => CombineMode::Union,
        1 => CombineMode::Intersect,
        2 => CombineMode::Xor,
        3 => CombineMode::Exclude,
        _ => return E_INVALIDARG,
    };
    let Some((p, _, r)) = geometry(d, a.rcx, m, 0) else {
        return E_INVALIDARG;
    };
    let Some((q, _, s)) = geometry(d, a.rdx, m, a.r9) else {
        return E_INVALIDARG;
    };
    emit_geometry(
        d,
        stack_arg(a, m, 5).unwrap_or(0),
        bool_geom::combine(
            Geometry {
                contours: &p,
                rule: r,
            },
            Geometry {
                contours: &q,
                rule: s,
            },
            mode,
        ),
        FillRule::Winding,
    )
}
fn geometry_outline(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(error) = tolerance_error(xmm(cpu, 2)) {
        return error;
    }
    let Some((p, _, r)) = geometry(d, a.rcx, m, a.rdx) else {
        return E_INVALIDARG;
    };
    emit_geometry(
        d,
        a.r9,
        bool_geom::outline(Geometry {
            contours: &p,
            rule: r,
        }),
        FillRule::Winding,
    )
}
fn geometry_simplify(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(error) = tolerance_error(xmm(cpu, 3)) {
        return error;
    }
    if a.rdx > 1 {
        return E_INVALIDARG;
    }
    let Some(GeometryData {
        contours: p,
        closed,
        hollow,
        rule: r,
    }) = geometry_all(d, a.rcx, m, a.r8)
    else {
        return E_INVALIDARG;
    };
    emit_geometry_with_flags(
        d,
        stack_arg(a, m, 4).unwrap_or(0),
        bool_geom::simplify(Geometry {
            contours: &p,
            rule: r,
        }),
        Some((closed, hollow)),
        r,
    )
}
fn geometry_widen(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(error) = tolerance_error(stack_float(a, m, 4)) {
        return error;
    }
    let Some(transform) = world_matrix(m, a.r9) else {
        return E_INVALIDARG;
    };
    let Some(GeometryData {
        contours: p,
        closed,
        rule: r,
        ..
    }) = geometry_all(d, a.rcx, m, 0)
    else {
        return E_INVALIDARG;
    };
    let Some(style) = stroke_style(d, a.r8) else {
        return E_INVALIDARG;
    };
    emit_geometry(
        d,
        stack_arg(a, m, 5).unwrap_or(0),
        bool_geom::widen_transformed(
            Geometry {
                contours: &p,
                rule: r,
            },
            &closed,
            xmm(cpu, 1),
            &style,
            transform,
        ),
        FillRule::Winding,
    )
}
fn geometry_tessellate(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(error) = tolerance_error(xmm(cpu, 2)) {
        return error;
    }
    let Some((p, _, r)) = geometry(d, a.rcx, m, a.rdx) else {
        return E_INVALIDARG;
    };
    let triangles = match bool_geom::tessellate(Geometry {
        contours: &p,
        rule: r,
    }) {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    if append_triangles(d, a.r9, triangles) {
        S_OK
    } else {
        D2DERR_WRONG_STATE
    }
}
pub(super) const GEOMETRY_METHODS: [Method; 13] = [
    unsupported,
    unsupported,
    geometry_stroke_contains,
    geometry_contains,
    unsupported,
    geometry_simplify,
    geometry_tessellate,
    geometry_combine,
    geometry_outline,
    geometry_area,
    geometry_length,
    unsupported,
    geometry_widen,
];

pub(super) fn extend_mode(mode: u32) -> Option<ExtendMode> {
    match mode {
        0 => Some(ExtendMode::Clamp),
        1 => Some(ExtendMode::Wrap),
        2 => Some(ExtendMode::Mirror),
        _ => None,
    }
}
fn interpolation(mode: u32) -> Option<Interpolation> {
    match mode {
        0 => Some(Interpolation::Nearest),
        1 => Some(Interpolation::Bilinear),
        _ => None,
    }
}
fn brush_properties(m: &GuestMemory, p: u64) -> Option<(f64, Matrix3x2)> {
    if p == 0 {
        return Some((1., Matrix3x2::IDENTITY));
    }
    let mut b = [0; 4];
    m.read_bytes(p, &mut b).ok()?;
    let opacity = f32_at(&b, 0);
    let mat = read_matrix(m, p.checked_add(4)?)?;
    if !opacity.is_finite() {
        return None;
    }
    Some((opacity.clamp(0., 1.), mat))
}
fn create_out(d: &mut D2D1, m: &mut GuestMemory, out: u64, kind: ObjectKind) -> u64 {
    if !write_output_null(m, out) {
        return E_POINTER;
    }
    let dependency = match &kind {
        ObjectKind::RadialBrush { collection, .. } => Some(*collection),
        ObjectKind::BitmapBrush { bitmap, .. } => Some(*bitmap),
        _ => None,
    };
    match d.create(m, kind) {
        Ok(address) => {
            if write_output(m, out, address) {
                if let Some(dependency) = dependency {
                    retain_dependency(d, dependency);
                }
                S_OK
            } else {
                d.objects.remove(&address);
                E_POINTER
            }
        }
        Err(e) => e,
    }
}
pub(super) fn rt_create_wic_bitmap(
    d: &mut D2D1,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let Some((width, height, pixels)) = s.wic.lock().expect("WIC state").bitmap_source(a.rdx)
    else {
        return E_INVALIDARG;
    };
    if width > 512 || height > 512 {
        return E_INVALIDARG;
    }
    create_out(
        d,
        m,
        a.r9,
        ObjectKind::Bitmap {
            width,
            height,
            pixels,
        },
    )
}
pub(super) fn rt_create_radial_brush(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let mut b = [0; 24];
    if m.read_bytes(a.rdx, &mut b).is_err() {
        return E_POINTER;
    }
    let center = point_at(&b, 0);
    let origin_offset = point_at(&b, 8);
    let radius = point_at(&b, 16);
    if !finite(center)
        || !finite(origin_offset)
        || !finite(radius)
        || radius.x <= 0.
        || radius.y <= 0.
    {
        return E_INVALIDARG;
    }
    let Some((opacity, transform)) = brush_properties(m, a.r8) else {
        return E_INVALIDARG;
    };
    let Some(ObjectKind::StopCollection { stops, extend }) = d.live(a.r9).map(|o| &o.kind) else {
        return E_INVALIDARG;
    };
    let brush = Brush::RadialGradient {
        center,
        origin_offset,
        radius,
        stops: stops.clone(),
        extend: *extend,
        transform,
        opacity,
    };
    create_out(
        d,
        m,
        stack_arg(a, m, 4).unwrap_or(0),
        ObjectKind::RadialBrush {
            brush,
            collection: a.r9,
        },
    )
}
fn bitmap(d: &D2D1, address: u64) -> Option<Bitmap> {
    let ObjectKind::Bitmap {
        width,
        height,
        pixels,
    } = &d.live(address)?.kind
    else {
        return None;
    };
    Bitmap::new(*width, *height, BitmapFormat::Rgba8, pixels.clone())
}
pub(super) fn rt_create_bitmap_brush(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let Some(bitmap) = bitmap(d, a.rdx) else {
        return E_INVALIDARG;
    };
    let mut b = [0; 12];
    if a.r8 == 0 {
        b[8] = 1;
    } else if m.read_bytes(a.r8, &mut b).is_err() {
        return E_POINTER;
    }
    let (Some(extend_x), Some(extend_y), Some(interpolation)) = (
        extend_mode(u32_at(&b, 0)),
        extend_mode(u32_at(&b, 4)),
        interpolation(u32_at(&b, 8)),
    ) else {
        return E_INVALIDARG;
    };
    let Some((opacity, transform)) = brush_properties(m, a.r9) else {
        return E_INVALIDARG;
    };
    let brush = Brush::Bitmap {
        bitmap,
        extend_x,
        extend_y,
        interpolation,
        transform,
        opacity,
    };
    create_out(
        d,
        m,
        stack_arg(a, m, 4).unwrap_or(0),
        ObjectKind::BitmapBrush {
            brush,
            bitmap: a.rdx,
        },
    )
}

pub(super) fn rt_create_layer(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let Some(ObjectKind::RenderTarget { canvas, .. }) = d.live(a.rcx).map(|o| &o.kind) else {
        return E_INVALIDARG;
    };
    let (width, height) = canvas.size();
    let size = if a.rdx == 0 {
        Point::new(width as f64, height as f64)
    } else {
        let mut raw = [0; 8];
        if m.read_bytes(a.rdx, &mut raw).is_err() {
            return E_POINTER;
        }
        point_at(&raw, 0)
    };
    if !finite(size) || size.x < 0. || size.y < 0. {
        return E_INVALIDARG;
    }
    create_out(d, m, a.r8, ObjectKind::Layer { size })
}
fn rt_invalid(d: &mut D2D1, rt: u64) {
    if let Some(ObjectKind::RenderTarget { invalid, .. }) = d.live_mut(rt).map(|o| &mut o.kind) {
        *invalid = true;
    }
}
fn make_layer(d: &D2D1, a: &Win64Args, m: &GuestMemory) -> Option<Layer> {
    if a.r8 != 0 && !matches!(d.live(a.r8)?.kind, ObjectKind::Layer { .. }) {
        return None;
    }
    let mut b = [0; 72];
    m.read_bytes(a.rdx, &mut b).ok()?;
    // D2D1_LAYER_PARAMETERS: RectF, aligned geometry pointer, AA enum,
    // matrix, opacity, aligned opacity brush pointer, options.
    let [left, top, right, bottom] = [0, 4, 8, 12].map(|at| f32_at(&b, at));
    let max = f32::MAX as f64;
    let unbounded = [left, top, right, bottom] == [-max, -max, max, max];
    if !unbounded
        && ([left, top, right, bottom]
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 1e12)
            || left > right
            || top > bottom)
    {
        return None;
    }
    // Only antialiased geometric masks are implemented.
    if u32_at(&b, 24) != 0 {
        return None;
    }
    let geometry_address = u64_at(&b, 16);
    let opacity = f32_at(&b, 52);
    let opacity_brush = u64_at(&b, 56);
    let options = u32_at(&b, 64);
    if options != 0 || !opacity.is_finite() {
        return None;
    }
    let ObjectKind::RenderTarget { canvas, .. } = &d.live(a.rcx)?.kind else {
        return None;
    };
    let (width, height) = canvas.size();
    let matrix = canvas.transform();
    let mut mask = if unbounded {
        raster::CoverageMask {
            width,
            height,
            alpha: vec![255; (width * height) as usize],
        }
    } else {
        let bounds = vec![
            vec![
                Point::new(left, top),
                Point::new(right, top),
                Point::new(right, bottom),
                Point::new(left, bottom),
            ]
            .into_iter()
            .map(|p| matrix.transform_point(p))
            .collect::<Vec<_>>(),
        ];
        if bounds
            .iter()
            .flatten()
            .any(|p| !finite(*p) || p.x.abs() > 1e12 || p.y.abs() > 1e12)
        {
            return None;
        }
        raster::fill_coverage(&bounds, FillRule::Alternate, width, height)
    };
    if geometry_address != 0 {
        let (mut c, _, r) = geometry(d, geometry_address, m, 0)?;
        let mask_transform = read_matrix(m, a.rdx.checked_add(28)?)?;
        let t = matrix.multiply(mask_transform);
        for p in c.iter_mut().flatten() {
            *p = t.transform_point(*p);
            if !finite(*p) || p.x.abs() > 1e12 || p.y.abs() > 1e12 {
                return None;
            }
        }
        let actual = raster::fill_coverage(&c, r, width, height);
        for (a, b) in mask.alpha.iter_mut().zip(actual.alpha) {
            *a = (u16::from(*a) * u16::from(b) / 255) as u8;
        }
    }
    let opacity_mask = if opacity_brush == 0 {
        None
    } else {
        Some(rt_brush(d, opacity_brush)?)
    };
    Some(Layer {
        mask: Some(mask),
        opacity_mask,
        opacity,
        composite: CompositeMode::SourceOver,
        blur_sigma: 0.,
    })
}
pub(super) fn rt_push_layer(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let Some(layer) = make_layer(d, a, m) else {
        rt_invalid(d, a.rcx);
        return 0;
    };
    let mut ok = false;
    with_rt(d, a.rcx, |canvas| ok = canvas.push_layer(layer).is_ok());
    if !ok {
        rt_invalid(d, a.rcx);
    }
    0
}
pub(super) fn rt_pop_layer(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let mut ok = false;
    with_rt(d, a.rcx, |canvas| ok = canvas.pop_layer().is_ok());
    if !ok {
        rt_invalid(d, a.rcx);
    }
    0
}

pub(super) fn rt_create_mesh(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    create_out(
        d,
        m,
        a.rdx,
        ObjectKind::Mesh {
            triangles: Vec::new(),
            sealed: false,
            invalid: false,
            opened: false,
        },
    )
}
pub(super) fn mesh_open(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if !matches!(
        d.live(a.rcx).map(|o| &o.kind),
        Some(ObjectKind::Mesh {
            opened: false,
            sealed: false,
            ..
        })
    ) {
        return D2DERR_WRONG_STATE;
    }
    let status = create_out(d, m, a.rdx, ObjectKind::TessSink { mesh: a.rcx });
    if status == S_OK
        && let Some(ObjectKind::Mesh { opened, .. }) = d.live_mut(a.rcx).map(|o| &mut o.kind)
    {
        *opened = true;
    }
    status
}
const MAX_TRIANGLES: usize = raster::MAX_FILL_EDGES / 3;

fn tess_invalid(d: &mut D2D1, sink: u64) {
    let Some(ObjectKind::TessSink { mesh }) = d.live(sink).map(|o| &o.kind) else {
        return;
    };
    let mesh = *mesh;
    if let Some(ObjectKind::Mesh { invalid, .. }) = d.live_mut(mesh).map(|o| &mut o.kind) {
        *invalid = true;
    }
}
fn append_triangles(d: &mut D2D1, sink: u64, mut t: Vec<[Point; 3]>) -> bool {
    let Some(ObjectKind::TessSink { mesh }) = d.live(sink).map(|o| &o.kind) else {
        return false;
    };
    let mesh = *mesh;
    let Some(ObjectKind::Mesh {
        triangles,
        sealed,
        invalid,
        ..
    }) = d.live_mut(mesh).map(|o| &mut o.kind)
    else {
        return false;
    };
    if *sealed
        || *invalid
        || triangles.len() + t.len() > MAX_TRIANGLES
        || t.iter()
            .flatten()
            .any(|p| !finite(*p) || p.x.abs() > 1e9 || p.y.abs() > 1e9)
    {
        *invalid = true;
        return false;
    }
    for [a, b, c] in &mut t {
        let v = *b - *a;
        let w = *c - *a;
        if v.x * w.y - v.y * w.x < 0. {
            std::mem::swap(b, c);
        }
    }
    triangles.extend(t);
    true
}
pub(super) fn tess_add_triangles(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    let count = a.r8 as u32 as usize;
    if count > MAX_TRIANGLES {
        tess_invalid(d, a.rcx);
        return 0;
    }
    let mut bytes = vec![0; count * 24];
    if m.read_bytes(a.rdx, &mut bytes).is_err() {
        tess_invalid(d, a.rcx);
        return 0;
    }
    append_triangles(
        d,
        a.rcx,
        bytes
            .as_chunks::<24>()
            .0
            .iter()
            .map(|b| [point_at(b, 0), point_at(b, 8), point_at(b, 16)])
            .collect(),
    );
    0
}
pub(super) fn tess_close(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let Some(ObjectKind::TessSink { mesh }) = d.live(a.rcx).map(|o| &o.kind) else {
        return E_INVALIDARG;
    };
    let mesh = *mesh;
    let Some(ObjectKind::Mesh {
        sealed, invalid, ..
    }) = d.live_mut(mesh).map(|o| &mut o.kind)
    else {
        return E_INVALIDARG;
    };
    if *sealed || *invalid {
        return D2DERR_WRONG_STATE;
    }
    *sealed = true;
    S_OK
}
pub(super) fn rt_fill_mesh(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let Some(ObjectKind::Mesh {
        triangles,
        sealed: true,
        invalid: false,
        ..
    }) = d.live(a.rdx).map(|o| &o.kind)
    else {
        return 0;
    };
    let contours: Vec<_> = triangles.iter().map(|t| t.to_vec()).collect();
    let Some(brush) = rt_brush(d, a.r8) else {
        return 0;
    };
    with_rt(d, a.rcx, |canvas| {
        canvas.fill_contours(&contours, FillRule::Winding, &brush)
    });
    0
}

fn brush_mut(d: &mut D2D1, address: u64) -> Option<&mut Brush> {
    match &mut d.live_mut(address)?.kind {
        ObjectKind::RadialBrush { brush: b, .. } | ObjectKind::BitmapBrush { brush: b, .. } => {
            Some(b)
        }
        _ => None,
    }
}
fn brush_opacity(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { opacity, .. } | Brush::Bitmap { opacity, .. }) =
        brush_mut(d, a.rcx)
    {
        *opacity = xmm(cpu, 1).clamp(0., 1.);
    }
    0
}
fn brush_transform(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(t) = read_matrix(m, a.rdx)
        && let Some(Brush::RadialGradient { transform, .. } | Brush::Bitmap { transform, .. }) =
            brush_mut(d, a.rcx)
    {
        *transform = t;
    }
    0
}
fn brush_get_opacity(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { opacity, .. } | Brush::Bitmap { opacity, .. }) =
        brush_mut(d, a.rcx)
    {
        cpu.xmm[0] = u128::from((*opacity as f32).to_bits());
    }
    0
}
fn brush_get_transform(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { transform: t, .. } | Brush::Bitmap { transform: t, .. }) =
        brush_mut(d, a.rcx)
    {
        let bytes: Vec<_> = [t.m11, t.m12, t.m21, t.m22, t.dx, t.dy]
            .into_iter()
            .flat_map(|f| (f as f32).to_le_bytes())
            .collect();
        let _ = m.write_bytes(a.rdx, &bytes);
    }
    0
}
pub(super) const EXTENDED_BRUSH_METHODS: [(&str, Method); 5] = [
    ("ExtendedBrush_GetFactory", unsupported),
    ("ExtendedBrush_SetOpacity", brush_opacity),
    ("ExtendedBrush_SetTransform", brush_transform),
    ("ExtendedBrush_GetOpacity", brush_get_opacity),
    ("ExtendedBrush_GetTransform", brush_get_transform),
];
fn radial_center(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { center, .. }) = brush_mut(d, a.rcx) {
        *center = point_arg(a.rdx);
    }
    0
}
fn radial_origin(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { origin_offset, .. }) = brush_mut(d, a.rcx) {
        *origin_offset = point_arg(a.rdx);
    }
    0
}
fn radial_x(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { radius, .. }) = brush_mut(d, a.rcx) {
        radius.x = xmm(cpu, 1);
    }
    0
}
fn radial_y(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { radius, .. }) = brush_mut(d, a.rcx) {
        radius.y = xmm(cpu, 1);
    }
    0
}
fn packed_point(p: Point) -> u64 {
    u64::from((p.x as f32).to_bits()) | (u64::from((p.y as f32).to_bits()) << 32)
}
fn radial_get_center(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { center, .. }) = brush_mut(d, a.rcx) {
        packed_point(*center)
    } else {
        0
    }
}
fn radial_get_origin(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { origin_offset, .. }) = brush_mut(d, a.rcx) {
        packed_point(*origin_offset)
    } else {
        0
    }
}
fn radial_get_x(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { radius, .. }) = brush_mut(d, a.rcx) {
        cpu.xmm[0] = u128::from((radius.x as f32).to_bits());
    }
    0
}
fn radial_get_y(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    cpu: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::RadialGradient { radius, .. }) = brush_mut(d, a.rcx) {
        cpu.xmm[0] = u128::from((radius.y as f32).to_bits());
    }
    0
}
fn retain_dependency(d: &mut D2D1, address: u64) {
    if let Some(object) = d.live_mut(address) {
        object.refs = object.refs.saturating_add(1);
    }
}
pub(super) fn release_dependency(d: &mut D2D1, address: u64) {
    if let Some(object) = d.live_mut(address) {
        object.refs = object.refs.saturating_sub(1);
        if object.refs == 0 {
            d.objects.remove(&address);
        }
    }
}
fn radial_get_collection(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(ObjectKind::RadialBrush { collection, .. }) = d.live(a.rcx).map(|o| &o.kind) {
        let address = *collection;
        if write_output(m, a.rdx, address) {
            retain_dependency(d, address);
        }
    }
    0
}
pub(super) fn layer_get_size(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(ObjectKind::Layer { size }) = d.live(a.rcx).map(|o| &o.kind) {
        packed_point(*size)
    } else {
        0
    }
}
pub(super) const RADIAL_METHODS: [(&str, Method); 9] = [
    ("Radial_SetCenter", radial_center),
    ("Radial_SetGradientOriginOffset", radial_origin),
    ("Radial_SetRadiusX", radial_x),
    ("Radial_SetRadiusY", radial_y),
    ("Radial_GetCenter", radial_get_center),
    ("Radial_GetGradientOriginOffset", radial_get_origin),
    ("Radial_GetRadiusX", radial_get_x),
    ("Radial_GetRadiusY", radial_get_y),
    ("Radial_GetGradientStopCollection", radial_get_collection),
];
fn bitmap_x(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(mode) = extend_mode(a.rdx as u32)
        && let Some(Brush::Bitmap { extend_x, .. }) = brush_mut(d, a.rcx)
    {
        *extend_x = mode;
    }
    0
}
fn bitmap_y(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(mode) = extend_mode(a.rdx as u32)
        && let Some(Brush::Bitmap { extend_y, .. }) = brush_mut(d, a.rcx)
    {
        *extend_y = mode;
    }
    0
}
fn bitmap_interp(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(mode) = interpolation(a.rdx as u32)
        && let Some(Brush::Bitmap { interpolation, .. }) = brush_mut(d, a.rcx)
    {
        *interpolation = mode;
    }
    0
}
fn bitmap_set(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(new_bitmap) = bitmap(d, a.rdx)
        && let Some(ObjectKind::BitmapBrush {
            brush: Brush::Bitmap { bitmap, .. },
            bitmap: address,
        }) = d.live_mut(a.rcx).map(|o| &mut o.kind)
    {
        *bitmap = new_bitmap;
        let old = std::mem::replace(address, a.rdx);
        retain_dependency(d, a.rdx);
        release_dependency(d, old);
    }
    0
}
fn extend_value(mode: ExtendMode) -> u64 {
    match mode {
        ExtendMode::Clamp => 0,
        ExtendMode::Wrap => 1,
        ExtendMode::Mirror => 2,
    }
}
fn bitmap_get_x(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::Bitmap { extend_x, .. }) = brush_mut(d, a.rcx) {
        extend_value(*extend_x)
    } else {
        0
    }
}
fn bitmap_get_y(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if let Some(Brush::Bitmap { extend_y, .. }) = brush_mut(d, a.rcx) {
        extend_value(*extend_y)
    } else {
        0
    }
}
fn bitmap_get_interp(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    u64::from(matches!(
        brush_mut(d, a.rcx),
        Some(Brush::Bitmap {
            interpolation: Interpolation::Bilinear,
            ..
        })
    ))
}
fn bitmap_get(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if let Some(ObjectKind::BitmapBrush { bitmap, .. }) = d.live(a.rcx).map(|o| &o.kind) {
        let address = *bitmap;
        if write_output(m, a.rdx, address) {
            retain_dependency(d, address);
        }
    }
    0
}
pub(super) const BITMAP_BRUSH_METHODS: [(&str, Method); 8] = [
    ("BitmapBrush_SetExtendModeX", bitmap_x),
    ("BitmapBrush_SetExtendModeY", bitmap_y),
    ("BitmapBrush_SetInterpolationMode", bitmap_interp),
    ("BitmapBrush_SetBitmap", bitmap_set),
    ("BitmapBrush_GetExtendModeX", bitmap_get_x),
    ("BitmapBrush_GetExtendModeY", bitmap_get_y),
    ("BitmapBrush_GetInterpolationMode", bitmap_get_interp),
    ("BitmapBrush_GetBitmap", bitmap_get),
];

pub(super) fn create_wic_rt(
    d: &mut D2D1,
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> u64 {
    if !write_output_null(m, a.r9) {
        return E_POINTER;
    }
    let mut wic = s.wic.lock().expect("WIC state");
    let Some((width, height, pixels)) = wic.retain_bitmap_target(a.rdx) else {
        return E_INVALIDARG;
    };
    let canvas = Canvas2D::new(width, height).and_then(|mut canvas| {
        canvas.replace_pixels(pixels)?;
        Ok(canvas)
    });
    let result = match canvas {
        Ok(canvas) => create_out(
            d,
            m,
            a.r9,
            ObjectKind::RenderTarget {
                surface: None,
                wic: Some(a.rdx),
                canvas,
                drawing: false,
                invalid: false,
            },
        ),
        _ => E_INVALIDARG,
    };
    if result != S_OK {
        wic.release_bitmap_target(m, a.rdx);
    }
    result
}
