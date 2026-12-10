// SPDX-License-Identifier: GPL-3.0-or-later
//! Process-local desktop GDI resources and software device contexts.
//! Public ABI and resource semantics follow Microsoft Learn wingdi.h and
//! winuser.h. Canvas storage is logical, tightly packed RGBA8.

pub(crate) mod api;
mod bitmap;
mod bitmap_api;
mod blit;
mod dc;
mod geometry_api;
mod objects;
mod paths;
pub(crate) mod region;
mod text;

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
use bitmap::{Bitmap, Pixel};
use dc::{Dc, Target};
use objects::{Brush, FontObject, Pen, PenSpec};
use region::{Mode, Region};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use xenora_render2d::Font;

const MAX_OBJECTS: usize = 4096;
const MAX_PIXELS_TOTAL: usize = 32 * 1024 * 1024;
const MAX_MAPPED_BYTES: usize = 64 * 1024 * 1024;
const MAX_RETIRED_WINDOWS: usize = 16;
const FIRST_HANDLE: u64 = 0x4744_4900_0001_0000;
const STOCK_BASE: u64 = 0x4744_4900_0000_0000;

fn stock_handle(index: u32) -> u64 {
    STOCK_BASE + u64::from(index)
}
const DEFAULT_BITMAP: u64 = STOCK_BASE + 0x100;

fn pixel(color: u32) -> Pixel {
    [color as u8, (color >> 8) as u8, (color >> 16) as u8, 255]
}
fn colorref(color: Pixel) -> u32 {
    u32::from(color[0]) | (u32::from(color[1]) << 8) | (u32::from(color[2]) << 16)
}

enum Kind {
    Bitmap(Bitmap),
    Brush(Brush),
    Pen(Pen),
    Font(FontObject),
    Region(Region),
    Dc(Box<Dc>),
}

impl Kind {
    fn pixel_count(&self) -> usize {
        match self {
            Self::Bitmap(bitmap) => bitmap.pixels.len(),
            Self::Brush(Brush::Pattern { bitmap, .. }) => bitmap.pixels.len(),
            Self::Dc(dc) => dc.own_bitmap.pixels.len(),
            _ => 0,
        }
    }
}

struct Object {
    stock: bool,
    kind: Kind,
}

struct WindowSurface {
    bitmap: Bitmap,
    persistent_dc: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowFrame {
    pub width: u32,
    pub height: u32,
    /// Logical RGBA8 pixels in top-down row order.
    pub pixels: Vec<[u8; 4]>,
}

impl From<&Bitmap> for WindowFrame {
    fn from(bitmap: &Bitmap) -> Self {
        Self {
            width: bitmap.width,
            height: bitmap.height,
            pixels: bitmap.pixels.clone(),
        }
    }
}

pub(crate) struct GdiState {
    objects: BTreeMap<u64, Object>,
    next: u64,
    heap: Option<u64>,
    allocations: BTreeMap<u64, usize>,
    windows: BTreeMap<u64, WindowSurface>,
    retired: BTreeMap<u64, Bitmap>,
    fonts: BTreeMap<String, Arc<Font>>,
}

fn default_font() -> Arc<Font> {
    static FACE: OnceLock<Arc<Font>> = OnceLock::new();
    Arc::clone(FACE.get_or_init(|| {
        Arc::new(
            Font::parse(include_bytes!(
                "../../../../../fixtures/fonts/xenora-synth.ttf"
            ))
            .expect("checked-in original GDI font"),
        )
    }))
}

impl Default for GdiState {
    fn default() -> Self {
        let mut objects = BTreeMap::new();
        for (index, kind) in objects::stock_objects(default_font()) {
            objects.insert(stock_handle(index), Object { stock: true, kind });
        }
        objects.insert(
            DEFAULT_BITMAP,
            Object {
                stock: true,
                kind: Kind::Bitmap(Bitmap::new(1, 1, 1).expect("mono bitmap")),
            },
        );
        Self {
            objects,
            next: FIRST_HANDLE,
            heap: None,
            allocations: BTreeMap::new(),
            windows: BTreeMap::new(),
            retired: BTreeMap::new(),
            fonts: BTreeMap::new(),
        }
    }
}

impl GdiState {
    fn stored_pixels(&self) -> usize {
        self.objects
            .values()
            .map(|o| o.kind.pixel_count())
            .sum::<usize>()
            + self
                .windows
                .values()
                .map(|w| w.bitmap.pixels.len())
                .sum::<usize>()
            + self.retired.values().map(|w| w.pixels.len()).sum::<usize>()
    }

    fn insert(&mut self, kind: Kind, stock: bool) -> Option<u64> {
        if self.objects.len() >= MAX_OBJECTS
            || self.stored_pixels().checked_add(kind.pixel_count())? > MAX_PIXELS_TOTAL
        {
            return None;
        }
        let handle = self.next;
        self.next = self.next.checked_add(1)?;
        self.objects.insert(handle, Object { stock, kind });
        Some(handle)
    }

    fn kind(&self, h: u64) -> Option<&Kind> {
        Some(&self.objects.get(&h)?.kind)
    }
    fn kind_mut(&mut self, h: u64) -> Option<&mut Kind> {
        Some(&mut self.objects.get_mut(&h)?.kind)
    }
    fn dc_any(&self, h: u64) -> Option<&Dc> {
        match self.kind(h)? {
            Kind::Dc(dc) => Some(dc),
            _ => None,
        }
    }
    fn dc(&self, h: u64) -> Option<&Dc> {
        let dc = self.dc_any(h)?;
        dc.live().then_some(dc)
    }
    fn dc_mut(&mut self, h: u64) -> Option<&mut Dc> {
        match self.kind_mut(h)? {
            Kind::Dc(dc) if dc.live() => Some(dc),
            _ => None,
        }
    }
    fn bitmap(&self, h: u64) -> Option<&Bitmap> {
        match self.kind(h)? {
            Kind::Bitmap(bitmap) => Some(bitmap),
            _ => None,
        }
    }
    fn bitmap_mut(&mut self, h: u64) -> Option<&mut Bitmap> {
        match self.kind_mut(h)? {
            Kind::Bitmap(bitmap) => Some(bitmap),
            _ => None,
        }
    }
    fn region(&self, h: u64) -> Option<&Region> {
        match self.kind(h)? {
            Kind::Region(region) => Some(region),
            _ => None,
        }
    }
    fn region_mut(&mut self, h: u64) -> Option<&mut Region> {
        match self.kind_mut(h)? {
            Kind::Region(region) => Some(region),
            _ => None,
        }
    }
    fn is_brush(&self, h: u64) -> bool {
        matches!(self.kind(h), Some(Kind::Brush(_)))
    }

    fn object_type(&self, h: u64) -> Option<u32> {
        Some(match self.kind(h)? {
            Kind::Pen(pen) => {
                if pen.extended {
                    11
                } else {
                    1
                }
            }
            Kind::Brush(_) => 2,
            Kind::Dc(dc) if dc.live() => {
                if matches!(dc.target, Target::Memory) {
                    10
                } else {
                    3
                }
            }
            Kind::Dc(_) => return None,
            Kind::Font(_) => 6,
            Kind::Bitmap(_) => 7,
            Kind::Region(_) => 8,
        })
    }

    fn selected(&self, h: u64) -> bool {
        self.objects
            .values()
            .any(|o| matches!(&o.kind,Kind::Dc(dc) if dc.references(h)))
    }
    fn selected_elsewhere(&self, h: u64, except: u64) -> bool {
        self.objects
            .iter()
            .any(|(&id, o)| id != except && matches!(&o.kind,Kind::Dc(dc) if dc.references(h)))
    }

    fn allocate_bits(&mut self, memory: &mut GuestMemory, bytes: usize) -> Option<u64> {
        if bytes == 0
            || self
                .allocations
                .values()
                .sum::<usize>()
                .checked_add(bytes)?
                > MAX_MAPPED_BYTES
        {
            return None;
        }
        let heap = match self.heap {
            Some(heap) if memory.has_heap(heap) => heap,
            Some(_) => return None,
            None => {
                let heap = memory.create_private_heap(0)?;
                self.heap = Some(heap);
                heap
            }
        };
        let address = memory.map_heap_allocation(heap, bytes).ok()?;
        self.allocations.insert(address, bytes);
        Some(address)
    }
    fn release_bits(&mut self, memory: &mut GuestMemory, address: u64) -> bool {
        if !self.allocations.contains_key(&address) {
            return false;
        }
        let Some(heap) = self.heap else {
            return false;
        };
        if !memory.release_heap_allocation(heap, address) {
            return false;
        }
        self.allocations.remove(&address);
        true
    }

    fn snapshot(&self, h: u64, memory: &GuestMemory) -> Option<Bitmap> {
        let dc = self.dc(h)?;
        match dc.target {
            Target::Memory => {
                let mut bitmap = if dc.state.bitmap == DEFAULT_BITMAP {
                    dc.own_bitmap.clone()
                } else {
                    self.bitmap(dc.state.bitmap)?.clone()
                };
                bitmap.sync_from_guest(memory)?;
                Some(bitmap)
            }
            Target::Display => Some(dc.own_bitmap.clone()),
            Target::Window {
                hwnd,
                view: [l, t, r, b],
            } => {
                let source = &self.windows.get(&hwnd)?.bitmap;
                let mut bitmap =
                    Bitmap::new(u32::try_from(r - l).ok()?, u32::try_from(b - t).ok()?, 32)?;
                for y in 0..bitmap.height as usize {
                    let start = (t as usize + y) * source.width as usize + l as usize;
                    let row = &source.pixels.get(start..start + bitmap.width as usize)?;
                    bitmap.pixels[y * bitmap.width as usize..(y + 1) * bitmap.width as usize]
                        .copy_from_slice(row);
                }
                Some(bitmap)
            }
        }
    }

    fn monochrome_surface(&self, h: u64) -> Option<bool> {
        let dc = self.dc(h)?;
        if dc.target != Target::Memory {
            return Some(false);
        }
        let bitmap = if dc.state.bitmap == DEFAULT_BITMAP {
            &dc.own_bitmap
        } else {
            self.bitmap(dc.state.bitmap)?
        };
        Some(bitmap.bpp == 1 && bitmap.mapped.is_none())
    }

    fn surface_identity(&self, h: u64) -> Option<u64> {
        let dc = self.dc(h)?;
        Some(match dc.target {
            Target::Memory if dc.state.bitmap != DEFAULT_BITMAP => dc.state.bitmap,
            Target::Window { hwnd, .. } => hwnd,
            _ => h,
        })
    }

    fn write_surface(
        &mut self,
        h: u64,
        memory: &mut GuestMemory,
        mut bitmap: Bitmap,
    ) -> Option<()> {
        let dc = self.dc(h)?;
        let target = dc.target;
        let selected = dc.state.bitmap;
        match target {
            Target::Memory if selected != DEFAULT_BITMAP => {
                let original = self.bitmap(selected)?;
                if original.width != bitmap.width || original.height != bitmap.height {
                    return None;
                }
                bitmap.sync_to_guest(memory)?;
                *self.bitmap_mut(selected)? = bitmap;
            }
            Target::Memory | Target::Display => {
                let dc = self.dc_mut(h)?;
                if dc.own_bitmap.width != bitmap.width || dc.own_bitmap.height != bitmap.height {
                    return None;
                }
                bitmap.sync_to_guest(memory)?;
                dc.own_bitmap = bitmap;
            }
            Target::Window {
                hwnd,
                view: [l, t, r, b],
            } => {
                if bitmap.width != u32::try_from(r - l).ok()?
                    || bitmap.height != u32::try_from(b - t).ok()?
                {
                    return None;
                }
                let destination = &mut self.windows.get_mut(&hwnd)?.bitmap;
                for y in 0..bitmap.height as usize {
                    let start = (t as usize + y) * destination.width as usize + l as usize;
                    let row =
                        &bitmap.pixels[y * bitmap.width as usize..(y + 1) * bitmap.width as usize];
                    destination
                        .pixels
                        .get_mut(start..start + bitmap.width as usize)?
                        .copy_from_slice(row);
                }
            }
        }
        Some(())
    }

    fn clip(&self, h: u64, bitmap: &Bitmap) -> Option<Region> {
        let dc = self.dc(h)?;
        let mut region = Region::rect([0, 0, bitmap.width as i32, bitmap.height as i32])?;
        for clip in [dc.state.clip.as_ref(), dc.lease_clip.as_ref()]
            .into_iter()
            .flatten()
        {
            region = region.combine(clip, Mode::And)?;
        }
        Some(region)
    }

    fn brush_pixel(&self, dc: u64, x: i32, y: i32) -> Option<Pixel> {
        self.brush_at(dc, self.dc(dc)?.state.brush, x, y)
    }
    fn brush_at(&self, dc: u64, brush: u64, x: i32, y: i32) -> Option<Pixel> {
        let dc = self.dc(dc)?;
        let Kind::Brush(kind) = self.kind(brush)? else {
            return None;
        };
        match kind {
            Brush::Solid(color) => Some(*color),
            Brush::Null => None,
            Brush::Dc => Some(dc.state.dc_brush_color),
            Brush::Hatch { style, color } => {
                let x = x.rem_euclid(8);
                let y = y.rem_euclid(8);
                let on = match style {
                    0 => y == 0,
                    1 => x == 0,
                    2 => (x + y) % 8 == 0,
                    3 => x == y,
                    4 => x == 0 || y == 0,
                    5 => x == y || (x + y) % 8 == 0,
                    _ => false,
                };
                if on {
                    Some(*color)
                } else if dc.state.bk_mode == 2 {
                    Some(dc.state.bk_color)
                } else {
                    None
                }
            }
            Brush::Pattern {
                bitmap, monochrome, ..
            } => {
                let x = x.rem_euclid(bitmap.width as i32) as usize;
                let y = y.rem_euclid(bitmap.height as i32) as usize;
                let pixel = *bitmap.pixels.get(y * bitmap.width as usize + x)?;
                Some(if *monochrome {
                    if pixel[0] == 0 {
                        dc.state.text_color
                    } else {
                        dc.state.bk_color
                    }
                } else {
                    pixel
                })
            }
        }
    }

    fn pen(&self, dc: u64) -> Option<PenSpec> {
        let dc = self.dc(dc)?;
        let Kind::Pen(pen) = self.kind(dc.state.pen)? else {
            return None;
        };
        if pen.null {
            return None;
        }
        let color = if dc.state.pen == stock_handle(19) {
            dc.state.dc_pen_color
        } else {
            pen.color
        };
        let width = if pen.geometric {
            f64::from(dc.state.width_in_device(pen.width.max(1) as i32)?).max(1.)
        } else {
            f64::from(pen.width.max(1))
        };
        Some(PenSpec {
            color,
            width,
            style: pen.stroke,
            cosmetic: (!pen.geometric).then_some(pen.style & 0xf),
        })
    }

    fn font(&self, dc: u64) -> Option<&FontObject> {
        let Kind::Font(font) = self.kind(self.dc(dc)?.state.font)? else {
            return None;
        };
        Some(font)
    }

    fn choose_font(&self, name: &str) -> Option<Arc<Font>> {
        if name.is_empty()
            || [
                "System",
                "Segoe UI",
                "MS Shell Dlg",
                "Xenora Synthetic Test",
            ]
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
        {
            return Some(default_font());
        }
        self.fonts.get(&name.to_ascii_lowercase()).cloned()
    }

    fn destroy_window(&mut self, hwnd: u64) {
        self.objects.retain(|_,object|!matches!(&object.kind,Kind::Dc(dc) if matches!(dc.target,Target::Window{hwnd:id,..} if id==hwnd)));
        if let Some(window) = self.windows.remove(&hwnd) {
            while self.retired.len() >= MAX_RETIRED_WINDOWS {
                let Some((&old, _)) = self.retired.first_key_value() else {
                    break;
                };
                self.retired.remove(&old);
            }
            self.retired.insert(hwnd, window.bitmap);
        }
    }

    fn resize_window(&mut self, hwnd: u64, width: u32, height: u32) -> Option<()> {
        let Some(window) = self.windows.get(&hwnd) else {
            return Some(());
        };
        if window.bitmap.width == width && window.bitmap.height == height {
            return Some(());
        }
        let mut bitmap = Bitmap::new(width, height, 32)?;
        if self
            .stored_pixels()
            .checked_sub(window.bitmap.pixels.len())?
            .checked_add(bitmap.pixels.len())?
            > MAX_PIXELS_TOTAL
        {
            return None;
        }
        let rows = height.min(window.bitmap.height) as usize;
        let columns = width.min(window.bitmap.width) as usize;
        for y in 0..rows {
            let source = y * window.bitmap.width as usize;
            let destination = y * width as usize;
            bitmap.pixels[destination..destination + columns]
                .copy_from_slice(&window.bitmap.pixels[source..source + columns]);
        }
        self.windows.get_mut(&hwnd)?.bitmap = bitmap;
        // View rectangles may have changed; retire old leases. A new GetDC
        // reacquires a valid view of the same retained framebuffer.
        self.objects.retain(|_,object|!matches!(&object.kind,Kind::Dc(dc) if matches!(dc.target,Target::Window{hwnd:id,..} if id==hwnd)));
        self.windows.get_mut(&hwnd)?.persistent_dc = 0;
        Some(())
    }
}

/// Register a validated original session font for GDI font selection.
pub fn register_session_font(state: &ServicesState, bytes: &[u8]) -> Result<(), String> {
    let font = Font::parse(bytes).map_err(|error| format!("GDI font rejected: {error}"))?;
    let mut g = state.gdi32.lock().expect("GDI state");
    if g.fonts.len() >= 64 {
        return Err("GDI session font bound reached".into());
    }
    g.fonts
        .insert(font.family_name().to_ascii_lowercase(), Arc::new(font));
    Ok(())
}

/// Snapshot a live or recently destroyed window's logical framebuffer.
pub fn window_frame(state: &ServicesState, hwnd: u64) -> Option<WindowFrame> {
    let g = state.gdi32.lock().expect("GDI state");
    g.windows
        .get(&hwnd)
        .map(|w| WindowFrame::from(&w.bitmap))
        .or_else(|| g.retired.get(&hwnd).map(WindowFrame::from))
}

/// All window framebuffers retained by this bounded process-local surface.
pub fn window_frames(state: &ServicesState) -> BTreeMap<u64, WindowFrame> {
    let g = state.gdi32.lock().expect("GDI state");
    g.windows
        .iter()
        .map(|(&hwnd, w)| (hwnd, WindowFrame::from(&w.bitmap)))
        .chain(
            g.retired
                .iter()
                .map(|(&hwnd, b)| (hwnd, WindowFrame::from(b))),
        )
        .collect()
}

pub(super) fn acquire_window_dc(
    state: &ServicesState,
    hwnd: u64,
    width: u32,
    height: u32,
    view: [i32; 4],
    clip: Option<Region>,
) -> Option<u64> {
    let [l, t, r, b] = view;
    if l < 0 || t < 0 || r <= l || b <= t || r as u32 > width || b as u32 > height {
        return None;
    }
    let mut g = state.gdi32.lock().expect("GDI state");
    if g.windows.contains_key(&hwnd) {
        g.resize_window(hwnd, width, height)?;
    } else {
        let bitmap = Bitmap::new(width, height, 32)?;
        while g.stored_pixels().checked_add(bitmap.pixels.len())? > MAX_PIXELS_TOTAL {
            let old = *g.retired.first_key_value()?.0;
            g.retired.remove(&old);
        }
        g.windows.insert(
            hwnd,
            WindowSurface {
                bitmap,
                persistent_dc: 0,
            },
        );
    }
    let target = Target::Window { hwnd, view };
    let existing = g.windows.get(&hwnd)?.persistent_dc;
    if existing != 0 {
        let prior = g.dc_any(existing)?;
        if prior.leases == 0 {
            let Kind::Dc(dc) = g.kind_mut(existing)? else {
                return None;
            };
            dc.target = target;
            dc.lease_clip = clip;
            dc.leases = dc.leases.checked_add(1)?;
            return Some(existing);
        }
    }
    let persistent = existing == 0;
    let mut dc = Dc::new(target, Bitmap::new(1, 1, 1)?)?;
    dc.leases = 1;
    dc.persistent = persistent;
    dc.lease_clip = clip;
    let handle = g.insert(Kind::Dc(Box::new(dc)), false)?;
    if persistent {
        g.windows.get_mut(&hwnd)?.persistent_dc = handle;
    }
    Some(handle)
}

pub(super) fn release_window_dc(state: &ServicesState, hwnd: u64, handle: u64) -> bool {
    let mut g = state.gdi32.lock().expect("GDI state");
    let Some(dc) = g.dc_mut(handle) else {
        return false;
    };
    if !matches!(dc.target,Target::Window{hwnd:id,..} if id==hwnd) || dc.leases == 0 {
        return false;
    }
    dc.leases -= 1;
    if dc.leases == 0 {
        let persistent = dc.persistent;
        dc.lease_clip = None;
        if !persistent {
            g.objects.remove(&handle);
        }
    }
    true
}

pub(super) fn destroy_window(state: &ServicesState, hwnd: u64) {
    state.gdi32.lock().expect("GDI state").destroy_window(hwnd);
}

pub(super) fn resize_window(state: &ServicesState, hwnd: u64, width: u32, height: u32) -> bool {
    let mut g = state.gdi32.lock().expect("GDI state");
    if g.windows
        .get(&hwnd)
        .is_none_or(|window| window.bitmap.width == width && window.bitmap.height == height)
    {
        return true;
    }
    if g.resize_window(hwnd, width, height).is_none() {
        g.objects.retain(|_,object| !matches!(&object.kind, Kind::Dc(dc) if matches!(dc.target,Target::Window{hwnd:id,..} if id==hwnd)));
        g.windows.remove(&hwnd);
    }
    false
}

pub(super) fn consume_region(state: &ServicesState, handle: u64) -> bool {
    let mut g = state.gdi32.lock().expect("GDI state");
    if !matches!(g.kind(handle), Some(Kind::Region(_))) {
        return false;
    }
    g.objects.remove(&handle).is_some()
}

pub(super) fn region_snapshot(state: &ServicesState, handle: u64) -> Option<Region> {
    state
        .gdi32
        .lock()
        .expect("GDI state")
        .region(handle)
        .cloned()
}
pub(super) fn replace_region(state: &ServicesState, handle: u64, region: Region) -> bool {
    let mut g = state.gdi32.lock().expect("GDI state");
    let Some(out) = g.region_mut(handle) else {
        return false;
    };
    *out = region;
    true
}

fn invoke(context: &mut ServiceContext<'_>, op: Op, args: &[u64]) -> Result<u64, ExitReason> {
    let mut g = context.state.gdi32.lock().expect("GDI state");
    let result = match op {
        Op::GetStockObject
        | Op::DeleteObject
        | Op::GetObjectType
        | Op::GetObjectW
        | Op::GetObjectA
        | Op::CreateSolidBrush
        | Op::CreateHatchBrush
        | Op::CreatePatternBrush
        | Op::CreatePen
        | Op::ExtCreatePen
        | Op::CreateFontW
        | Op::CreateFontA
        | Op::CreateFontIndirectW
        | Op::CreateFontIndirectA => objects::call(&mut g, context.memory, op, args),

        Op::CreateCompatibleDc
        | Op::CreateDcW
        | Op::CreateDcA
        | Op::DeleteDc
        | Op::SelectObject
        | Op::GetCurrentObject
        | Op::SaveDc
        | Op::RestoreDc
        | Op::GetDeviceCaps
        | Op::SetBkMode
        | Op::SetBkColor
        | Op::SetTextColor
        | Op::SetDcBrushColor
        | Op::SetDcPenColor
        | Op::SetTextAlign
        | Op::SetMapMode
        | Op::SetViewportOrgEx
        | Op::SetWindowOrgEx
        | Op::SetViewportExtEx
        | Op::SetWindowExtEx => dc::call(&mut g, context.memory, op, args),

        Op::CreateBitmap
        | Op::CreateCompatibleBitmap
        | Op::CreateDibSection
        | Op::GetDibits
        | Op::SetDibits
        | Op::SetDibitsToDevice
        | Op::StretchDibits
        | Op::BitBlt
        | Op::PatBlt
        | Op::StretchBlt
        | Op::TransparentBlt
        | Op::AlphaBlend
        | Op::SetStretchBltMode => bitmap_api::call(&mut g, context.memory, op, args),

        Op::TextOutW
        | Op::TextOutA
        | Op::ExtTextOutW
        | Op::ExtTextOutA
        | Op::GetTextMetricsW
        | Op::GetTextMetricsA
        | Op::GetTextExtentPoint32W
        | Op::GetTextExtentPoint32A
        | Op::GetGlyphOutlineW
        | Op::DrawTextW
        | Op::DrawTextA => text::call(&mut g, context.memory, op, args),
        _ => geometry_api::call(&mut g, context.memory, op, args),
    };
    Ok(result.unwrap_or_else(|| op.failure()))
}

// Exact public Win64 entry points use generated typed service adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    GetStockObject,
    SelectObject,
    DeleteObject,
    GetObjectType,
    GetCurrentObject,
    GetObjectW,
    GetObjectA,
    CreateCompatibleDc,
    CreateDcW,
    CreateDcA,
    DeleteDc,
    SaveDc,
    RestoreDc,
    GetDeviceCaps,
    SetBkMode,
    SetBkColor,
    SetTextColor,
    SetDcBrushColor,
    SetDcPenColor,
    SetTextAlign,
    SetMapMode,
    SetViewportOrgEx,
    SetWindowOrgEx,
    SetViewportExtEx,
    SetWindowExtEx,
    CreateRectRgn,
    CreateRectRgnIndirect,
    CreateEllipticRgn,
    CreateRoundRectRgn,
    CreatePolygonRgn,
    CombineRgn,
    OffsetRgn,
    EqualRgn,
    PtInRegion,
    RectInRegion,
    GetRgnBox,
    GetRegionData,
    SelectClipRgn,
    ExtSelectClipRgn,
    IntersectClipRect,
    ExcludeClipRect,
    GetClipBox,
    SetPolyFillMode,
    BeginPath,
    EndPath,
    AbortPath,
    CloseFigure,
    MoveToEx,
    LineTo,
    Polyline,
    PolylineTo,
    PolyBezier,
    PolyBezierTo,
    FillPath,
    StrokePath,
    StrokeAndFillPath,
    PathToRegion,
    CreateBitmap,
    CreateCompatibleBitmap,
    CreateDibSection,
    GetDibits,
    SetDibits,
    SetDibitsToDevice,
    StretchDibits,
    BitBlt,
    PatBlt,
    StretchBlt,
    TransparentBlt,
    AlphaBlend,
    SetStretchBltMode,
    SetPixel,
    GetPixel,
    Rectangle,
    RoundRect,
    Ellipse,
    Polygon,
    PolyPolygon,
    FillRgn,
    FrameRgn,
    InvertRgn,
    CreateSolidBrush,
    CreateHatchBrush,
    CreatePatternBrush,
    CreatePen,
    ExtCreatePen,
    CreateFontW,
    CreateFontA,
    CreateFontIndirectW,
    CreateFontIndirectA,
    TextOutW,
    TextOutA,
    ExtTextOutW,
    ExtTextOutA,
    GetTextMetricsW,
    GetTextMetricsA,
    GetTextExtentPoint32W,
    GetTextExtentPoint32A,
    GetGlyphOutlineW,
    FillRect,
    FrameRect,
    InvertRect,
    DrawTextW,
    DrawTextA,
}

impl Op {
    fn failure(self) -> u64 {
        match self {
            Self::SetPixel
            | Self::GetPixel
            | Self::SetBkColor
            | Self::SetTextColor
            | Self::SetDcBrushColor
            | Self::SetDcPenColor
            | Self::SetTextAlign
            | Self::GetGlyphOutlineW => u64::from(u32::MAX),
            _ => 0,
        }
    }
}
