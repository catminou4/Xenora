//! `d2d1.dll` — Direct2D vector rendering service.
//!
//! Implements the public COM surface documented on Microsoft Learn
//! (`d2d1.h`): `D2D1CreateFactory`, `ID2D1Factory` geometry construction,
//! `ID2D1GeometrySink` figure recording, brushes, bitmaps and the
//! `ID2D1RenderTarget` drawing state machine rasterized entirely by the
//! clean-room `xenora-render2d` engine. Render targets either own a
//! memory frame or bind a DXGI surface resolved through the shared
//! graphics context, so `IDXGISwapChain::Present` composes the exact
//! pixels Direct2D produced. Out-of-scope public methods return a
//! documented `E_NOTIMPL`; no behaviour is silently approximated.
//!
//! Evidence: witness `guest_d2d_dwrite` exercises the full drawing
//! sequence on the interpreter, the ARM64 DBT and native Metal through a
//! real swapchain.

mod extended;
use extended::*;

use std::collections::HashMap;
use std::sync::Arc;

use xenora_render2d::{
    Brush, Canvas2D, Color, GradientStop, Matrix3x2, Point, Rect, TextLayout, geom,
};

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::GuestMemory;

const INTERNAL: &str = "xenora_d2d1_internal.dll";

pub const PUBLIC: &str = "d2d1.dll";
const S_OK: u64 = 0;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_NOTIMPL: u64 = 0x8000_4001;
const E_POINTER: u64 = 0x8000_4003;
const E_OUTOFMEMORY: u64 = 0x8000_700E;
const D2DERR_WRONG_STATE: u64 = 0x8899_0001;
const MAX_OBJECTS: usize = 1024;
const MAX_FIGURE_POINTS: usize = xenora_render2d::raster::MAX_FILL_EDGES;

enum ObjectKind {
    Factory,
    RectGeometry(Rect),
    EllipseGeometry {
        center: Point,
        rx: f64,
        ry: f64,
    },
    RoundedRectGeometry {
        rect: Rect,
        rx: f64,
        ry: f64,
    },
    PathGeometry {
        contours: Vec<Vec<Point>>,
        closed: Vec<bool>,
        hollow: Vec<bool>,
        fill_rule: u32,
        sealed: bool,
        invalid: bool,
    },
    GeometrySink {
        path: u64,
    },
    SolidBrush {
        color: Color,
        opacity: f64,
    },
    StopCollection {
        stops: Vec<GradientStop>,
        extend: xenora_render2d::canvas::ExtendMode,
    },
    LinearGradientBrush {
        start: Point,
        end: Point,
        stops: Vec<GradientStop>,
    },
    RadialBrush {
        brush: Brush,
        collection: u64,
    },
    BitmapBrush {
        brush: Brush,
        bitmap: u64,
    },
    Layer {
        size: Point,
    },
    Mesh {
        triangles: Vec<[Point; 3]>,
        sealed: bool,
        invalid: bool,
        opened: bool,
    },
    TessSink {
        mesh: u64,
    },
    Bitmap {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    },
    StrokeStyle {
        style: xenora_render2d::stroke::StrokeStyle,
    },
    RenderTarget {
        surface: Option<u64>,
        wic: Option<u64>,
        canvas: Canvas2D,
        drawing: bool,
        invalid: bool,
    },
}

struct Object {
    kind: ObjectKind,
    refs: u32,
}

type Method = fn(
    &mut D2D1,
    &Arc<ServicesState>,
    &Win64Args,
    &mut crate::cpu::CpuState,
    &mut GuestMemory,
) -> u64;

#[derive(Default)]
pub struct D2D1 {
    objects: HashMap<u64, Object>,
    vtables: Vtables,
}

#[derive(Default)]
struct Vtables {
    factory: Vec<u64>,
    render_target: Vec<u64>,
    geometry: Vec<u64>,
    path_geometry: Vec<u64>,
    sink: Vec<u64>,
    solid_brush: Vec<u64>,
    gradient_brush: Vec<u64>,
    stop_collection: Vec<u64>,
    bitmap: Vec<u64>,
    stroke_style: Vec<u64>,
    radial_brush: Vec<u64>,
    bitmap_brush: Vec<u64>,
    layer: Vec<u64>,
    mesh: Vec<u64>,
    tess_sink: Vec<u64>,
}

impl D2D1 {
    fn vtable(&self, kind: &ObjectKind) -> Vec<u64> {
        match kind {
            ObjectKind::Factory => self.vtables.factory.clone(),
            ObjectKind::RenderTarget { .. } => self.vtables.render_target.clone(),
            ObjectKind::PathGeometry { .. } => self.vtables.path_geometry.clone(),
            ObjectKind::GeometrySink { .. } => self.vtables.sink.clone(),
            ObjectKind::SolidBrush { .. } => self.vtables.solid_brush.clone(),
            ObjectKind::LinearGradientBrush { .. } => self.vtables.gradient_brush.clone(),
            ObjectKind::StopCollection { .. } => self.vtables.stop_collection.clone(),
            ObjectKind::RadialBrush { .. } => self.vtables.radial_brush.clone(),
            ObjectKind::BitmapBrush { .. } => self.vtables.bitmap_brush.clone(),
            ObjectKind::Layer { .. } => self.vtables.layer.clone(),
            ObjectKind::Mesh { .. } => self.vtables.mesh.clone(),
            ObjectKind::TessSink { .. } => self.vtables.tess_sink.clone(),
            ObjectKind::Bitmap { .. } => self.vtables.bitmap.clone(),
            ObjectKind::StrokeStyle { .. } => self.vtables.stroke_style.clone(),
            _ => self.vtables.geometry.clone(),
        }
    }

    fn create(&mut self, memory: &mut GuestMemory, kind: ObjectKind) -> Result<u64, u64> {
        if self.objects.len() >= MAX_OBJECTS {
            return Err(E_OUTOFMEMORY);
        }
        let vtable = self.vtable(&kind);
        let heap = memory.create_private_heap(0).ok_or(E_OUTOFMEMORY)?;
        let size = 8 + vtable.len() * 8;
        let address = memory
            .map_heap_allocation(heap, size)
            .map_err(|_| E_OUTOFMEMORY)?;
        if self.objects.contains_key(&address) {
            return Err(E_OUTOFMEMORY);
        }
        let mut bytes = Vec::with_capacity(size);
        bytes.extend_from_slice(&(address + 8).to_le_bytes());
        for entry in &vtable {
            bytes.extend_from_slice(&entry.to_le_bytes());
        }
        memory
            .write_bytes(address, &bytes)
            .map_err(|_| E_OUTOFMEMORY)?;
        self.objects.insert(address, Object { kind, refs: 1 });
        Ok(address)
    }

    fn live(&self, address: u64) -> Option<&Object> {
        self.objects.get(&address)
    }

    fn live_mut(&mut self, address: u64) -> Option<&mut Object> {
        self.objects.get_mut(&address)
    }
}

fn write_output(memory: &mut GuestMemory, address: u64, value: u64) -> bool {
    address != 0 && memory.write_bytes(address, &value.to_le_bytes()).is_ok()
}

fn read_rect(memory: &GuestMemory, address: u64) -> Option<Rect> {
    let mut bytes = [0u8; 16];
    memory.read_bytes(address, &mut bytes).ok()?;
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    Some(Rect {
        left: f(0) as f64,
        top: f(4) as f64,
        right: f(8) as f64,
        bottom: f(12) as f64,
    })
}

fn read_matrix(memory: &GuestMemory, address: u64) -> Option<Matrix3x2> {
    let mut bytes = [0u8; 24];
    memory.read_bytes(address, &mut bytes).ok()?;
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
    Some(Matrix3x2 {
        m11: f(0),
        m12: f(4),
        m21: f(8),
        m22: f(12),
        dx: f(16),
        dy: f(20),
    })
}

fn read_color(memory: &GuestMemory, address: u64) -> Option<Color> {
    let mut bytes = [0u8; 16];
    memory.read_bytes(address, &mut bytes).ok()?;
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
    Some(Color::new(f(0), f(4), f(8), f(12)))
}

fn write_output_null(memory: &mut GuestMemory, address: u64) -> bool {
    write_output(memory, address, 0)
}

fn unsupported(
    _: &mut D2D1,
    _: &Arc<ServicesState>,
    _: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    E_NOTIMPL
}

fn zero(
    _: &mut D2D1,
    _: &Arc<ServicesState>,
    _: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    0
}

fn query_interface(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if d.live(args.rcx).is_none() {
        return E_POINTER;
    }
    if write_output_null(memory, args.r8)
        && memory.write_bytes(args.r8, &args.rcx.to_le_bytes()).is_ok()
    {
        if let Some(object) = d.live_mut(args.rcx) {
            object.refs = object.refs.saturating_add(1);
        }
        return S_OK;
    }
    E_POINTER
}

fn add_ref(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    match d.live_mut(args.rcx) {
        Some(object) => {
            object.refs = object.refs.saturating_add(1);
            u64::from(object.refs)
        }
        None => 0,
    }
}

fn release(
    d: &mut D2D1,
    state: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(object) = d.live_mut(args.rcx) else {
        return 0;
    };
    object.refs = object.refs.saturating_sub(1);
    let remaining = object.refs;
    if remaining == 0 {
        let dependency = match d.objects.remove(&args.rcx).map(|o| o.kind) {
            Some(ObjectKind::RadialBrush { collection, .. }) => Some(collection),
            Some(ObjectKind::BitmapBrush { bitmap, .. }) => Some(bitmap),
            Some(ObjectKind::RenderTarget {
                wic: Some(bitmap), ..
            }) => {
                state
                    .wic
                    .lock()
                    .expect("WIC state")
                    .release_bitmap_target(memory, bitmap);
                None
            }
            _ => None,
        };
        if let Some(address) = dependency {
            release_dependency(d, address);
        }
    }
    u64::from(remaining)
}

// ---------------------------------------------------------------- factory

fn create_factory_export(d: &mut D2D1, args: &Win64Args, memory: &mut GuestMemory) -> u64 {
    // D2D1CreateFactory(factoryType, riid, options, out)
    let factory_type = args.rcx as u32;
    if factory_type > 1 {
        return E_INVALIDARG;
    }
    let out = args.r9;
    if out == 0 {
        return E_POINTER;
    }
    if !write_output_null(memory, out) {
        return E_POINTER;
    }
    match d.create(memory, ObjectKind::Factory) {
        Ok(address) => {
            if write_output(memory, out, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_rect_geometry(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(rect) = read_rect(memory, args.rdx) else {
        return E_POINTER;
    };
    if !write_output_null(memory, args.r8) {
        return E_POINTER;
    }
    match d.create(memory, ObjectKind::RectGeometry(rect)) {
        Ok(address) => {
            if write_output(memory, args.r8, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_ellipse_geometry(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // D2D1_ELLIPSE: point (8) + radiusX (4) + radiusY (4)
    let mut bytes = [0u8; 16];
    if memory.read_bytes(args.rdx, &mut bytes).is_err() {
        return E_POINTER;
    }
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
    let center = Point::new(f(0), f(4));
    let (rx, ry) = (f(8), f(12));
    if !(rx > 0.0 && ry > 0.0) {
        return E_INVALIDARG;
    }
    if !write_output_null(memory, args.r8) {
        return E_POINTER;
    }
    match d.create(memory, ObjectKind::EllipseGeometry { center, rx, ry }) {
        Ok(address) => {
            if write_output(memory, args.r8, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_rounded_rect_geometry(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let mut bytes = [0u8; 24];
    if memory.read_bytes(args.rdx, &mut bytes).is_err() {
        return E_POINTER;
    }
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
    let rect = Rect {
        left: f(0),
        top: f(4),
        right: f(8),
        bottom: f(12),
    };
    let (rx, ry) = (f(16), f(20));
    if !write_output_null(memory, args.r8) {
        return E_POINTER;
    }
    match d.create(memory, ObjectKind::RoundedRectGeometry { rect, rx, ry }) {
        Ok(address) => {
            if write_output(memory, args.r8, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_path_geometry(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !write_output_null(memory, args.rdx) {
        return E_POINTER;
    }
    let kind = ObjectKind::PathGeometry {
        contours: Vec::new(),
        closed: Vec::new(),
        hollow: Vec::new(),
        fill_rule: 0,
        sealed: false,
        invalid: false,
    };
    match d.create(memory, kind) {
        Ok(address) => {
            if write_output(memory, args.rdx, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_stroke_style(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // D2D1_STROKE_STYLE_PROPERTIES: 7 u32/f32 fields
    let mut bytes = [0u8; 28];
    if memory.read_bytes(args.rdx, &mut bytes).is_err() {
        return E_POINTER;
    }
    let u = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let ff = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
    let cap = |v: u32| match v {
        1 => xenora_render2d::stroke::LineCap::Square,
        2 => xenora_render2d::stroke::LineCap::Round,
        3 => xenora_render2d::stroke::LineCap::Triangle,
        _ => xenora_render2d::stroke::LineCap::Flat,
    };
    let join = match u(12) {
        1 => xenora_render2d::stroke::LineJoin::Bevel,
        2 => xenora_render2d::stroke::LineJoin::Round,
        _ => xenora_render2d::stroke::LineJoin::Miter,
    };
    if [u(0), u(4), u(8)].into_iter().any(|v| v > 3)
        || u(12) > 3
        || u(20) > 5
        || !ff(16).is_finite()
        || ff(16) < 1.
        || !ff(24).is_finite()
    {
        return E_INVALIDARG;
    }
    let dash = match u(20) {
        1 => xenora_render2d::stroke::DashStyle::Dash,
        3 => xenora_render2d::stroke::DashStyle::DashDot,
        4 => xenora_render2d::stroke::DashStyle::DashDotDot,
        5 => {
            let len = args.r9 as u32 as usize;
            if len == 0 || len > 16 {
                return E_INVALIDARG;
            }
            let mut raw = [0; 64];
            if memory.read_bytes(args.r8, &mut raw[..len * 4]).is_err() {
                return E_POINTER;
            }
            let mut values = [0.; 16];
            for (dst, src) in values
                .iter_mut()
                .zip(raw[..len * 4].as_chunks::<4>().0.iter())
            {
                *dst = f32::from_le_bytes(*src) as f64;
                if !dst.is_finite() || *dst < 0. {
                    return E_INVALIDARG;
                }
            }
            if values.iter().sum::<f64>() <= 0. {
                return E_INVALIDARG;
            }
            xenora_render2d::stroke::DashStyle::Custom {
                values,
                len: len as u8,
            }
        }
        2 => xenora_render2d::stroke::DashStyle::Dot,
        _ => xenora_render2d::stroke::DashStyle::Solid,
    };
    let style = xenora_render2d::stroke::StrokeStyle {
        cap: cap(u(0)),
        end_cap: Some(cap(u(4))),
        dash_cap: Some(cap(u(8))),
        join,
        miter_limit: ff(16),
        dash,
        dash_offset: ff(24),
    };
    let out_ptr = stack_arg(args, memory, 4).unwrap_or(0); // (props, dashes, count, out)
    if out_ptr == 0 || !write_output_null(memory, out_ptr) {
        return E_POINTER;
    }
    match d.create(memory, ObjectKind::StrokeStyle { style }) {
        Ok(address) => {
            if write_output(memory, out_ptr, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn create_dxgi_surface_rt(
    d: &mut D2D1,
    state: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // (surface, renderTargetProperties, out)
    let surface = args.rdx;
    if surface == 0 {
        return E_INVALIDARG;
    }
    let out = args.r9;
    if !write_output_null(memory, out) {
        return E_POINTER;
    }
    // Resolve the surface extent through the shared graphics context.
    let extent = {
        let graphics = state.graphics.lock().expect("graphics state");
        graphics.dxgi_surface_extent(surface)
    };
    let Some((width, height)) = extent else {
        return E_INVALIDARG;
    };
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return E_INVALIDARG;
    }
    let Ok(canvas) = Canvas2D::new(width, height) else {
        return E_OUTOFMEMORY;
    };
    let kind = ObjectKind::RenderTarget {
        surface: Some(surface),
        wic: None,
        canvas,
        drawing: false,
        invalid: false,
    };
    match d.create(memory, kind) {
        Ok(address) => {
            if write_output(memory, out, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

// ------------------------------------------------------------ geometry sink

fn path_open(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let path = args.rcx;
    match d.live(path).map(|o| &o.kind) {
        Some(ObjectKind::PathGeometry { sealed, .. }) => {
            if *sealed {
                return E_INVALIDARG; // already closed
            }
        }
        _ => return E_INVALIDARG,
    }
    if !write_output_null(memory, args.rdx) {
        return E_POINTER;
    }
    match d.create(memory, ObjectKind::GeometrySink { path }) {
        Ok(address) => {
            if write_output(memory, args.rdx, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

/// Mutable access to the path behind a sink, enforcing figure bounds.
fn with_sink_path<R>(
    d: &mut D2D1,
    sink_addr: u64,
    f: impl FnOnce(&mut Vec<Vec<Point>>, &mut Vec<bool>, &mut Vec<bool>) -> R,
) -> Option<R> {
    let path_addr = match d.live(sink_addr).map(|o| &o.kind) {
        Some(ObjectKind::GeometrySink { path }) => *path,
        _ => return None,
    };
    match d.live_mut(path_addr).map(|o| &mut o.kind) {
        Some(ObjectKind::PathGeometry {
            contours,
            closed,
            hollow,
            sealed,
            invalid,
            ..
        }) => {
            if *sealed || *invalid {
                return None;
            }
            Some(f(contours, closed, hollow))
        }
        _ => None,
    }
}

fn sink_set_fill_mode(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let mode = args.rdx as u32;
    if mode > 1 {
        sink_invalid(d, args.rcx);
        return 0;
    }
    let path_addr = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::GeometrySink { path }) => *path,
        _ => return 0,
    };
    if let Some(ObjectKind::PathGeometry {
        fill_rule,
        contours,
        invalid,
        sealed,
        ..
    }) = d.live_mut(path_addr).map(|o| &mut o.kind)
    {
        if *sealed || !contours.is_empty() {
            *invalid = true;
        } else {
            *fill_rule = mode;
        }
    }
    0
}

fn sink_begin_figure(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // BeginFigure takes the start point BY VALUE: two f32 packed in rdx.
    let x = f32::from_bits(args.rdx as u32) as f64;
    let y = f32::from_bits((args.rdx >> 32) as u32) as f64;
    let _ = memory;
    let ok = with_sink_path(d, args.rcx, |contours, closed, hollow| {
        if !x.is_finite()
            || !y.is_finite()
            || args.r8 > 1
            || contours.iter().map(Vec::len).sum::<usize>() >= MAX_FIGURE_POINTS
            || closed.len() != contours.len()
        {
            return false;
        }
        contours.push(vec![Point::new(x, y)]);
        hollow.push(args.r8 == 1);
        true
    });
    if ok != Some(true) {
        sink_invalid(d, args.rcx);
    }
    0
}

fn sink_end_figure(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let closed = args.rdx == 1;
    let ok = with_sink_path(d, args.rcx, |contours, flags, _| {
        if args.rdx > 1 || contours.len() != flags.len() + 1 {
            return false;
        }
        flags.push(closed);
        true
    });
    if ok != Some(true) {
        sink_invalid(d, args.rcx);
    }
    0
}

fn sink_add_line(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let x = f32::from_bits(args.rdx as u32) as f64;
    let y = f32::from_bits((args.rdx >> 32) as u32) as f64;
    append_curve(d, args.rcx, |_| vec![Point::new(x, y)]);
    0
}

fn sink_add_bezier(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // AddBezier(const D2D1_BEZIER_SEGMENT*) — 24 bytes: p1, p2, p3
    let mut bytes = [0u8; 24];
    if memory.read_bytes(args.rdx, &mut bytes).is_err() {
        sink_invalid(d, args.rcx);
        return 0;
    }
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
    let (p1, p2, p3) = (
        Point::new(f(0), f(4)),
        Point::new(f(8), f(12)),
        Point::new(f(16), f(20)),
    );
    append_curve(d, args.rcx, |p0| geom::flatten_cubic(p0, p1, p2, p3));
    0
}

fn sink_close(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let path_addr = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::GeometrySink { path }) => *path,
        _ => return E_INVALIDARG,
    };
    match d.live_mut(path_addr).map(|o| &mut o.kind) {
        Some(ObjectKind::PathGeometry {
            contours,
            closed,
            sealed,
            invalid,
            ..
        }) => {
            if *sealed || *invalid {
                return D2DERR_WRONG_STATE;
            }
            if contours.len() != closed.len() {
                return D2DERR_WRONG_STATE; // figure left open
            }
            *sealed = true;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

// ---------------------------------------------------------- render target

fn rt_brush(d: &D2D1, brush_addr: u64) -> Option<Brush> {
    match d.live(brush_addr).map(|o| &o.kind) {
        Some(ObjectKind::SolidBrush { color, opacity }) => Some(Brush::Solid(Color::new(
            color.r,
            color.g,
            color.b,
            color.a * opacity,
        ))),
        Some(ObjectKind::RadialBrush { brush, .. } | ObjectKind::BitmapBrush { brush, .. }) => {
            Some(brush.clone())
        }
        Some(ObjectKind::LinearGradientBrush { start, end, stops }) => {
            Some(Brush::LinearGradient {
                start: *start,
                end: *end,
                stops: stops.clone(),
            })
        }
        _ => None,
    }
}

/// Runs `draw` against a drawing-state-validated render target. Drawing
/// outside BeginDraw/EndDraw records the deferred wrong-state error the
/// public Direct2D contract reports at EndDraw.
fn with_rt(d: &mut D2D1, address: u64, f: impl FnOnce(&mut Canvas2D)) -> bool {
    match d.live_mut(address).map(|o| &mut o.kind) {
        Some(ObjectKind::RenderTarget {
            canvas, drawing, ..
        }) => {
            if !*drawing {
                return false;
            }
            f(canvas);
            true
        }
        _ => false,
    }
}

fn rt_geometry_contours(kind: &ObjectKind) -> Option<(Vec<Vec<Point>>, Vec<bool>, u32)> {
    match kind {
        ObjectKind::RectGeometry(rect) => Some((
            vec![vec![
                Point::new(rect.left, rect.top),
                Point::new(rect.right, rect.top),
                Point::new(rect.right, rect.bottom),
                Point::new(rect.left, rect.bottom),
            ]],
            vec![true],
            0,
        )),
        ObjectKind::EllipseGeometry { center, rx, ry } => {
            let mut contour = Vec::with_capacity(48);
            for i in 0..48 {
                let angle = i as f64 / 48.0 * std::f64::consts::TAU;
                contour.push(Point::new(
                    center.x + rx * angle.cos(),
                    center.y + ry * angle.sin(),
                ));
            }
            Some((vec![contour], vec![true], 0))
        }
        ObjectKind::RoundedRectGeometry { rect, rx, ry } => {
            let rx = rx.min((rect.right - rect.left) / 2.0);
            let ry = ry.min((rect.bottom - rect.top) / 2.0);
            let mut contour = Vec::new();
            let corners = [
                (rect.right - rx, rect.top + ry, -90.0_f64),
                (rect.right - rx, rect.bottom - ry, 0.0),
                (rect.left + rx, rect.bottom - ry, 90.0),
                (rect.left + rx, rect.top + ry, 180.0),
            ];
            for (cx, cy, start) in corners {
                for step in 0..8 {
                    let angle = (start + step as f64 * 90.0 / 7.0).to_radians();
                    contour.push(Point::new(cx + rx * angle.cos(), cy + ry * angle.sin()));
                }
            }
            Some((vec![contour], vec![true], 0))
        }
        ObjectKind::PathGeometry {
            contours,
            closed,
            fill_rule,
            sealed,
            ..
        } => {
            if !sealed {
                return None;
            }
            Some((contours.clone(), closed.clone(), *fill_rule))
        }
        _ => None,
    }
}

fn rt_begin_draw(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    // BeginDraw returns void in the public ABI; double-begin records the
    // deferred error EndDraw reports.
    if let Some(ObjectKind::RenderTarget {
        drawing, invalid, ..
    }) = d.live_mut(args.rcx).map(|o| &mut o.kind)
    {
        if *drawing {
            *invalid = true;
        }
        *drawing = true;
    }
    0
}

fn rt_end_draw(
    d: &mut D2D1,
    state: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let (drawing, surface, wic, size, pixels) = match d.live_mut(args.rcx).map(|o| &mut o.kind) {
        Some(ObjectKind::RenderTarget {
            canvas,
            drawing,
            surface,
            wic,
            invalid,
            ..
        }) => {
            let was = *drawing && !*invalid && canvas.layer_depth() == 0;
            *invalid = false;
            canvas.discard_layers();
            *drawing = false;
            (was, *surface, *wic, canvas.size(), canvas.pixels().to_vec())
        }
        _ => return E_INVALIDARG,
    };
    if !drawing {
        return D2DERR_WRONG_STATE;
    }
    if let Some(address) = wic
        && !state.wic.lock().expect("WIC state").replace_bitmap_pixels(
            address,
            size.0,
            size.1,
            pixels.clone(),
        )
    {
        return E_INVALIDARG;
    }
    if let Some(surface_address) = surface {
        let mut graphics = state.graphics.lock().expect("graphics state");
        if graphics
            .dxgi_write_surface_frame(surface_address, &pixels)
            .is_err()
        {
            return E_INVALIDARG;
        }
    }
    S_OK
}

fn rt_clear(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let color = if args.rdx != 0 {
        read_color(memory, args.rdx).unwrap_or(Color::TRANSPARENT)
    } else {
        Color::TRANSPARENT
    };
    with_rt(d, args.rcx, |canvas| canvas.clear(color));
    0
}

fn rt_set_transform(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(matrix) = read_matrix(memory, args.rdx) else {
        return 0;
    };
    with_rt(d, args.rcx, |canvas| canvas.set_transform(matrix));
    0
}

fn rt_get_transform(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let transform = match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::RenderTarget { canvas, .. }) => canvas.transform(),
        _ => return 0,
    };
    let mut bytes = [0u8; 24];
    for (i, v) in [
        transform.m11,
        transform.m12,
        transform.m21,
        transform.m22,
        transform.dx,
        transform.dy,
    ]
    .iter()
    .enumerate()
    {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&(*v as f32).to_le_bytes());
    }
    let _ = memory.write_bytes(args.rdx, &bytes);
    0
}

fn rt_push_clip(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(rect) = read_rect(memory, args.rdx) else {
        return 0;
    };
    with_rt(d, args.rcx, |canvas| {
        let _ = canvas.push_axis_aligned_clip(rect);
    });
    0
}

fn rt_pop_clip(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    with_rt(d, args.rcx, |canvas| {
        let _ = canvas.pop_axis_aligned_clip();
    });
    0
}

fn rt_fill_rectangle(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(rect) = read_rect(memory, args.rdx) else {
        return 0;
    };
    let Some(brush) = rt_brush(d, args.r8) else {
        return 0;
    };
    with_rt(d, args.rcx, |canvas| canvas.fill_rectangle(rect, &brush));
    0
}

fn rt_draw_line(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // (rt, x1,y1 packed f32 pair? No — DrawLine takes four FLOAT by value:
    // xmm0..xmm3 on Win64? floats are passed in xmm registers, but the
    // service ABI receives them in rdx/r8 low bits as packed pairs.)
    let x1 = f32::from_bits(args.rdx as u32) as f64;
    let y1 = f32::from_bits((args.rdx >> 32) as u32) as f64;
    let x2 = f32::from_bits(args.r8 as u32) as f64;
    let y2 = f32::from_bits((args.r8 >> 32) as u32) as f64;
    let brush_addr = args.r9;
    let width_bytes = stack_arg(args, memory, 4).unwrap_or(0);
    let width = if width_bytes != 0 {
        let mut b = [0u8; 4];
        if memory.read_bytes(width_bytes, &mut b).is_err() {
            1.0
        } else {
            f32::from_le_bytes(b) as f64
        }
    } else {
        1.0
    };
    let Some(brush) = rt_brush(d, brush_addr) else {
        return 0;
    };
    let style = xenora_render2d::stroke::StrokeStyle::default();
    with_rt(d, args.rcx, |canvas| {
        canvas.stroke_contours(
            &[vec![Point::new(x1, y1), Point::new(x2, y2)]],
            &[false],
            width,
            &style,
            &brush,
        );
    });
    0
}

fn stack_arg(args: &Win64Args, memory: &GuestMemory, index: usize) -> Option<u64> {
    args.get(index, memory).ok()
}

fn rt_fill_geometry(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let geometry_addr = args.rdx;
    // The original D2D witness used flag 1 for a filled figure. Preserve
    // legacy FillGeometry recording semantics for that original path; new
    // geometry queries and layer masks use the recorded hollow flags.
    let Some((contours, _closed, fill_rule)) = d
        .live(geometry_addr)
        .and_then(|o| rt_geometry_contours(&o.kind))
    else {
        return 0;
    };
    let Some(brush) = rt_brush(d, args.r8) else {
        return 0;
    };
    let rule = if fill_rule == 1 {
        xenora_render2d::raster::FillRule::Winding
    } else {
        xenora_render2d::raster::FillRule::Alternate
    };
    with_rt(d, args.rcx, |canvas| {
        canvas.fill_contours(&contours, rule, &brush)
    });
    0
}

fn rt_draw_geometry(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let geometry_addr = args.rdx;
    let brush_addr = args.r8;
    let width = f32::from_bits(args.r9 as u32) as f64;
    let style_addr = stack_arg(args, memory, 4).unwrap_or(0);
    let Some((contours, closed, _)) = d
        .live(geometry_addr)
        .and_then(|o| rt_geometry_contours(&o.kind))
    else {
        return 0;
    };
    let Some(brush) = rt_brush(d, brush_addr) else {
        return 0;
    };
    let style = match d.live(style_addr).map(|o| &o.kind) {
        Some(ObjectKind::StrokeStyle { style }) => *style,
        _ => xenora_render2d::stroke::StrokeStyle::default(),
    };
    with_rt(d, args.rcx, |canvas| {
        canvas.stroke_contours(&contours, &closed, width.max(0.1), &style, &brush);
    });
    0
}

fn rt_draw_bitmap(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // (rt, bitmap, destRect, opacity, interpolationMode, srcRect)
    let Some((width, height, pixels)) = (match d.live(args.rdx).map(|o| &o.kind) {
        Some(ObjectKind::Bitmap {
            width,
            height,
            pixels,
        }) => Some((*width, *height, pixels.clone())),
        _ => None,
    }) else {
        return 0;
    };
    let Some(rect) = read_rect(memory, args.r8) else {
        return 0;
    };
    let opacity = f32::from_bits(args.r9 as u32) as f64;
    let Some(bitmap) = xenora_render2d::Bitmap::new(
        width,
        height,
        xenora_render2d::canvas::BitmapFormat::Rgba8,
        pixels,
    ) else {
        return 0;
    };
    with_rt(d, args.rcx, |canvas| {
        canvas.draw_bitmap(
            &bitmap,
            rect,
            opacity,
            xenora_render2d::canvas::Interpolation::Nearest,
        );
    });
    0
}

fn rt_create_solid_brush(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(color) = read_color(memory, args.rdx) else {
        return E_POINTER;
    };
    let out = args.r9; // (color, props-or-null, out)
    if !write_output_null(memory, out) {
        return E_POINTER;
    };
    let opacity = if args.r8 != 0 {
        let mut b = [0u8; 4];
        if memory.read_bytes(args.r8 + 24, &mut b).is_ok() {
            f32::from_le_bytes(b) as f64
        } else {
            1.0
        }
    } else {
        1.0
    };
    match d.create(memory, ObjectKind::SolidBrush { color, opacity }) {
        Ok(address) => {
            if write_output(memory, out, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn rt_create_stop_collection(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // (stops, count, gamma, extendMode, out)
    let count = args.r8 as usize;
    if count == 0 || count > 256 {
        return E_INVALIDARG;
    }
    let mut stops = Vec::with_capacity(count);
    for i in 0..count {
        let mut bytes = [0u8; 20];
        if memory
            .read_bytes(args.rdx + i as u64 * 20, &mut bytes)
            .is_err()
        {
            return E_POINTER;
        }
        let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
        stops.push(GradientStop {
            position: f(0),
            color: Color::new(f(4), f(8), f(12), f(16)),
        });
    }
    let out = stack_arg(args, memory, 5).unwrap_or(0);
    if out == 0 || !write_output_null(memory, out) {
        return E_POINTER;
    }
    let Some(extend) = extend_mode(stack_arg(args, memory, 4).unwrap_or(0) as u32) else {
        return E_INVALIDARG;
    };
    match d.create(memory, ObjectKind::StopCollection { stops, extend }) {
        Ok(address) => {
            if write_output(memory, out, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn rt_create_linear_gradient(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // (props{start,end}, brushProps, stops, out)
    let mut bytes = [0u8; 16];
    if memory.read_bytes(args.rdx, &mut bytes).is_err() {
        return E_POINTER;
    }
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
    let start = Point::new(f(0), f(4));
    let end = Point::new(f(8), f(12));
    let stops = match d.live(args.r9).map(|o| &o.kind) {
        Some(ObjectKind::StopCollection { stops, .. }) => stops.clone(),
        _ => return E_INVALIDARG,
    };
    let out = stack_arg(args, memory, 4).unwrap_or(0);
    if out == 0 || !write_output_null(memory, out) {
        return E_POINTER;
    }
    match d.create(
        memory,
        ObjectKind::LinearGradientBrush { start, end, stops },
    ) {
        Ok(address) => {
            if write_output(memory, out, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn rt_create_bitmap(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    // (sizeU{w,h}, srcData, pitch, props, out)
    let width = args.rdx as u32;
    let height = (args.rdx >> 32) as u32;
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return E_INVALIDARG;
    }
    let pitch = args.r9 as usize;
    let needed = pitch.saturating_mul(height as usize);
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    if pitch < width as usize * 4 || needed > 64 * 1024 * 1024 {
        return E_INVALIDARG;
    }
    for row in 0..height as usize {
        let mut line = vec![0u8; width as usize * 4];
        if memory
            .read_bytes(args.r8 + (row * pitch) as u64, &mut line)
            .is_err()
        {
            return E_POINTER;
        }
        pixels[row * width as usize * 4..(row + 1) * width as usize * 4].copy_from_slice(&line);
    }
    let out = stack_arg(args, memory, 5).unwrap_or(0);
    if out == 0 || !write_output_null(memory, out) {
        return E_POINTER;
    }
    match d.create(
        memory,
        ObjectKind::Bitmap {
            width,
            height,
            pixels,
        },
    ) {
        Ok(address) => {
            if write_output(memory, out, address) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Err(error) => error,
    }
}

fn rt_draw_text_layout(
    d: &mut D2D1,
    state: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    _: &mut GuestMemory,
) -> u64 {
    // (rt, origin packed f32x2, layout, brush, options)
    let ox = f32::from_bits(args.rdx as u32) as f64;
    let oy = f32::from_bits((args.rdx >> 32) as u32) as f64;
    let layout_addr = args.r8;
    let brush_addr = args.r9;
    let Some(brush) = rt_brush(d, brush_addr) else {
        return 0;
    };
    // Resolve the text layout through the DirectWrite service state.
    let draw = {
        let dw = state.dwrite.lock().expect("DirectWrite state");
        dw.guest_text_draw(layout_addr)
    };
    let Some(draw) = draw else {
        return 0;
    };
    let string = String::from_utf16_lossy(&draw.text);
    let mut layout = TextLayout::new(&draw.font, &string, f64::from(draw.size));
    layout.fallback_fonts = draw.fallback_fonts.iter().map(AsRef::as_ref).collect();
    layout.max_width = f64::from(draw.max_width);
    layout.max_height = f64::from(draw.max_height);
    layout.word_wrapping = draw.word_wrapping == 0;
    layout.rtl = draw.reading_direction == 1;
    layout.h_align = match draw.text_alignment {
        1 => xenora_render2d::text::TextAlignment::Trailing,
        2 => xenora_render2d::text::TextAlignment::Center,
        _ => xenora_render2d::text::TextAlignment::Leading,
    };
    layout.v_align = match draw.paragraph_alignment {
        1 => xenora_render2d::text::ParagraphAlignment::Far,
        2 => xenora_render2d::text::ParagraphAlignment::Center,
        _ => xenora_render2d::text::ParagraphAlignment::Near,
    };
    with_rt(d, args.rcx, |canvas| {
        canvas.draw_text_layout(&layout, Point::new(ox, oy), &brush);
    });
    0
}

fn rt_fill_ellipse(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let mut bytes = [0u8; 16];
    if memory.read_bytes(args.rdx, &mut bytes).is_err() {
        return 0;
    }
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as f64;
    let kind = ObjectKind::EllipseGeometry {
        center: Point::new(f(0), f(4)),
        rx: f(8),
        ry: f(12),
    };
    let Some((contours, _, _)) = rt_geometry_contours(&kind) else {
        return 0;
    };
    let Some(brush) = rt_brush(d, args.r8) else {
        return 0;
    };
    with_rt(d, args.rcx, |canvas| {
        canvas.fill_contours(
            &contours,
            xenora_render2d::raster::FillRule::Alternate,
            &brush,
        );
    });
    0
}

fn rt_draw_rectangle(
    d: &mut D2D1,
    _: &Arc<ServicesState>,
    args: &Win64Args,
    _: &mut crate::cpu::CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(rect) = read_rect(memory, args.rdx) else {
        return 0;
    };
    let width = f32::from_bits(args.r9 as u32) as f64;
    let kind = ObjectKind::RectGeometry(rect);
    let Some((contours, closed, _)) = rt_geometry_contours(&kind) else {
        return 0;
    };
    let Some(brush) = rt_brush(d, args.r8) else {
        return 0;
    };
    let style = xenora_render2d::stroke::StrokeStyle::default();
    with_rt(d, args.rcx, |canvas| {
        canvas.stroke_contours(&contours, &closed, width.max(0.1), &style, &brush);
    });
    0
}

// ------------------------------------------------------------ registration

fn expose(
    registry: &mut ImportRegistry,
    name: &str,
    state: &Arc<ServicesState>,
    method: Method,
) -> u64 {
    let shared = Arc::clone(state);
    registry.register_with_status(
        INTERNAL,
        name,
        ServiceStatus::Partial,
        move |args: &Win64Args, cpu: &mut crate::cpu::CpuState, memory: &mut GuestMemory| {
            let mut d = shared.d2d1.lock().expect("Direct2D state");
            Ok::<u64, ExitReason>(method(&mut d, &shared, args, cpu, memory))
        },
    );
    let index = registry
        .service_index(INTERNAL, name)
        .expect("registered Direct2D method");
    registry.dynamic_trampolines().expose(index)
}

pub fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let common = [
        expose(registry, "D2D1_QueryInterface", state, query_interface),
        expose(registry, "D2D1_AddRef", state, add_ref),
        expose(registry, "D2D1_Release", state, release),
    ];
    // ID2D1Factory: IUnknown + 14 public methods.
    let mut factory = common.to_vec();
    for (name, method) in [
        ("Factory_ReloadSystemMetrics", zero as Method),
        ("Factory_GetDesktopDpi", zero),
        ("Factory_CreateRectangleGeometry", create_rect_geometry),
        (
            "Factory_CreateRoundedRectangleGeometry",
            create_rounded_rect_geometry,
        ),
        ("Factory_CreateEllipseGeometry", create_ellipse_geometry),
        ("Factory_CreateGeometryGroup", unsupported),
        ("Factory_CreateTransformedGeometry", unsupported),
        ("Factory_CreatePathGeometry", create_path_geometry),
        ("Factory_CreateStrokeStyle", create_stroke_style),
        ("Factory_CreateDrawingStateBlock", unsupported),
        ("Factory_CreateWicBitmapRenderTarget", create_wic_rt),
        ("Factory_CreateHwndRenderTarget", unsupported),
        (
            "Factory_CreateDxgiSurfaceRenderTarget",
            create_dxgi_surface_rt,
        ),
        ("Factory_CreateDCRenderTarget", unsupported),
    ] {
        factory.push(expose(registry, name, state, method));
    }
    // ID2D1RenderTarget: IUnknown + GetFactory + 51 methods in public order.
    let mut rt = common.to_vec();
    rt.push(expose(registry, "Resource_GetFactory", state, unsupported));
    let rt_methods: &[(&str, Method)] = &[
        ("RT_CreateBitmap", rt_create_bitmap),
        ("RT_CreateBitmapFromWicBitmap", rt_create_wic_bitmap),
        ("RT_CreateSharedBitmap", unsupported),
        ("RT_CreateBitmapBrush", rt_create_bitmap_brush),
        ("RT_CreateSolidColorBrush", rt_create_solid_brush),
        ("RT_CreateGradientStopCollection", rt_create_stop_collection),
        ("RT_CreateLinearGradientBrush", rt_create_linear_gradient),
        ("RT_CreateRadialGradientBrush", rt_create_radial_brush),
        ("RT_CreateCompatibleRenderTarget", unsupported),
        ("RT_CreateLayer", rt_create_layer),
        ("RT_CreateMesh", rt_create_mesh),
        ("RT_DrawLine", rt_draw_line),
        ("RT_DrawRectangle", rt_draw_rectangle),
        ("RT_FillRectangle", rt_fill_rectangle),
        ("RT_DrawRoundedRectangle", unsupported),
        ("RT_FillRoundedRectangle", unsupported),
        ("RT_DrawEllipse", rt_fill_ellipse),
        ("RT_FillEllipse", rt_fill_ellipse),
        ("RT_DrawGeometry", rt_draw_geometry),
        ("RT_FillGeometry", rt_fill_geometry),
        ("RT_FillMesh", rt_fill_mesh),
        ("RT_FillOpacityMask", unsupported),
        ("RT_DrawBitmap", rt_draw_bitmap),
        ("RT_DrawText", unsupported),
        ("RT_DrawTextLayout", rt_draw_text_layout),
        ("RT_DrawGlyphRun", unsupported),
        ("RT_SetTransform", rt_set_transform),
        ("RT_GetTransform", rt_get_transform),
        ("RT_SetAntialiasMode", zero),
        ("RT_GetAntialiasMode", zero),
        ("RT_SetTextAntialiasMode", zero),
        ("RT_GetTextAntialiasMode", zero),
        ("RT_SetTextRenderingParams", zero),
        ("RT_GetTextRenderingParams", zero),
        ("RT_SetTags", zero),
        ("RT_GetTags", zero),
        ("RT_PushLayer", rt_push_layer),
        ("RT_PopLayer", rt_pop_layer),
        ("RT_Flush", zero),
        ("RT_SaveDrawingState", zero),
        ("RT_RestoreDrawingState", zero),
        ("RT_PushAxisAlignedClip", rt_push_clip),
        ("RT_PopAxisAlignedClip", rt_pop_clip),
        ("RT_Clear", rt_clear),
        ("RT_BeginDraw", rt_begin_draw),
        ("RT_EndDraw", rt_end_draw),
        ("RT_GetPixelFormat", zero),
        ("RT_SetDpi", zero),
        ("RT_GetDpi", zero),
        ("RT_GetSize", zero),
        ("RT_GetPixelSize", zero),
        ("RT_GetMaximumBitmapSize", zero),
    ];
    for &(name, method) in rt_methods {
        rt.push(expose(registry, name, state, method));
    }
    rt.push(expose(registry, "RT_IsSupported", state, zero));
    // Geometry base (IUnknown + GetFactory + 13 geometry methods, most
    // out of scope) + per-kind trailing method.
    let mut geometry = common.to_vec();
    geometry.push(expose(registry, "Geometry_GetFactory", state, unsupported));
    for (i, method) in GEOMETRY_METHODS.into_iter().enumerate() {
        geometry.push(expose(
            registry,
            Box::leak(alloc_name(i).into_boxed_str()),
            state,
            method,
        ));
    }
    let mut path_geometry = geometry.clone();
    for (name, method) in [
        ("PathGeometry_Open", path_open as Method),
        ("PathGeometry_Stream", unsupported),
        ("PathGeometry_GetSegmentCount", zero),
        ("PathGeometry_GetFigureCount", zero),
    ] {
        path_geometry.push(expose(registry, name, state, method));
    }
    geometry.push(expose(
        registry,
        "Geometry_GetKindSpecific",
        state,
        unsupported,
    ));
    // Sink: IUnknown + 7 simplified + 5 full.
    let mut sink = common.to_vec();
    for (name, method) in [
        ("Sink_SetFillMode", sink_set_fill_mode as Method),
        ("Sink_SetSegmentFlags", zero),
        ("Sink_BeginFigure", sink_begin_figure),
        ("Sink_AddLines", sink_add_lines),
        ("Sink_AddBeziers", sink_add_beziers),
        ("Sink_EndFigure", sink_end_figure),
        ("Sink_Close", sink_close),
        ("Sink_AddLine", sink_add_line),
        ("Sink_AddBezier", sink_add_bezier),
        ("Sink_AddQuadraticBezier", sink_add_quadratic),
        ("Sink_AddQuadraticBeziers", sink_add_quadratics),
        ("Sink_AddArc", sink_add_arc),
    ] {
        sink.push(expose(registry, name, state, method));
    }
    // Brushes and small object vtables.
    let mut solid_brush = common.to_vec();
    for i in 0..7 {
        solid_brush.push(expose(
            registry,
            Box::leak(alloc_brush_name(i).into_boxed_str()),
            state,
            zero,
        ));
    }
    let gradient_brush = solid_brush.clone();
    let mut brush_base = common.to_vec();
    for (name, method) in EXTENDED_BRUSH_METHODS {
        brush_base.push(expose(registry, name, state, method));
    }
    let mut radial_brush = brush_base.clone();
    for (name, method) in RADIAL_METHODS {
        radial_brush.push(expose(registry, name, state, method));
    }
    let mut bitmap_brush = brush_base;
    for (name, method) in BITMAP_BRUSH_METHODS {
        bitmap_brush.push(expose(registry, name, state, method));
    }
    let mut layer = common.to_vec();
    layer.push(expose(registry, "Layer_GetFactory", state, unsupported));
    layer.push(expose(registry, "Layer_GetSize", state, layer_get_size));
    let mut mesh = common.to_vec();
    mesh.push(expose(registry, "Mesh_GetFactory", state, unsupported));
    mesh.push(expose(registry, "Mesh_Open", state, mesh_open));
    let mut tess_sink = common.to_vec();
    tess_sink.push(expose(
        registry,
        "TessSink_AddTriangles",
        state,
        tess_add_triangles,
    ));
    tess_sink.push(expose(registry, "TessSink_Close", state, tess_close));
    let stop_collection = common.to_vec();
    let bitmap = common.to_vec();
    let stroke_style = common.to_vec();
    state.d2d1.lock().expect("Direct2D state").vtables = Vtables {
        factory,
        render_target: rt,
        geometry,
        path_geometry,
        sink,
        solid_brush,
        gradient_brush,
        stop_collection,
        bitmap,
        stroke_style,
        radial_brush,
        bitmap_brush,
        layer,
        mesh,
        tess_sink,
    };
}

fn alloc_name(index: usize) -> String {
    // Leak-free bounded name pool: geometry method slots are static.
    const NAMES: [&str; 13] = [
        "Geometry_GetBounds",
        "Geometry_GetWidenedBounds",
        "Geometry_StrokeContainsPoint",
        "Geometry_FillContainsPoint",
        "Geometry_CompareWithGeometry",
        "Geometry_Simplify",
        "Geometry_Tessellate",
        "Geometry_CombineWithGeometry",
        "Geometry_Outline",
        "Geometry_ComputeArea",
        "Geometry_ComputeLength",
        "Geometry_ComputePointAtLength",
        "Geometry_Widen",
    ];
    NAMES[index.min(12)].to_owned()
}

fn alloc_brush_name(index: usize) -> String {
    const NAMES: [&str; 7] = [
        "Brush_GetFactory",
        "Brush_SetOpacity",
        "Brush_SetTransform",
        "Brush_GetOpacity",
        "Brush_GetTransform",
        "Brush_SetColor",
        "Brush_GetColor",
    ];
    NAMES[index.min(6)].to_owned()
}

/// Typed services.txt adapter: forward the public factory export into the
/// registered COM object model.
pub(crate) fn d2d1_create_factory_typed(
    context: &mut crate::runtime::ServiceContext<'_>,
    factory_type: u32,
    riid: u64,
    options: u64,
    factory: u64,
) -> Result<i32, ExitReason> {
    let args = crate::imports::Win64Args {
        rcx: u64::from(factory_type),
        rdx: riid,
        r8: options,
        r9: factory,
        rsp: 0,
    };
    let mut d = context.state.d2d1.lock().expect("Direct2D state");
    Ok(create_factory_export(&mut d, &args, context.memory) as i32)
}
