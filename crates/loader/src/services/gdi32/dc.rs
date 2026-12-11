// SPDX-License-Identifier: GPL-3.0-or-later
//! Device-context selection, saved-state and mapping contracts.
use super::{
    Bitmap, DEFAULT_BITMAP, GdiState, Kind, Op, Pixel, colorref, objects, paths::Path, pixel,
    region::Region, stock_handle,
};
use crate::memory::GuestMemory;

const MAX_SAVED_STATES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Memory,
    Display,
    Window { hwnd: u64, view: [i32; 4] },
}

#[derive(Clone)]
pub(super) struct DcState {
    pub brush: u64,
    pub pen: u64,
    pub font: u64,
    pub bitmap: u64,
    pub text_color: Pixel,
    pub bk_color: Pixel,
    pub dc_brush_color: Pixel,
    pub dc_pen_color: Pixel,
    pub bk_mode: i32,
    pub text_align: u32,
    pub map_mode: i32,
    pub viewport_org: [i32; 2],
    pub window_org: [i32; 2],
    pub viewport_ext: [i32; 2],
    pub window_ext: [i32; 2],
    pub current: [i32; 2],
    pub clip: Option<Region>,
    pub fill: super::region::Fill,
    pub stretch_mode: i32,
}

impl Default for DcState {
    fn default() -> Self {
        Self {
            brush: stock_handle(0),
            pen: stock_handle(7),
            font: stock_handle(13),
            bitmap: DEFAULT_BITMAP,
            text_color: pixel(0),
            bk_color: pixel(0xffffff),
            dc_brush_color: pixel(0xffffff),
            dc_pen_color: pixel(0),
            bk_mode: 2,
            text_align: 0,
            map_mode: 1,
            viewport_org: [0; 2],
            window_org: [0; 2],
            viewport_ext: [1; 2],
            window_ext: [1; 2],
            current: [0; 2],
            clip: None,
            fill: super::region::Fill::Alternate,
            stretch_mode: 3,
        }
    }
}

fn map_axis(value: i32, source: i32, dest: i32, src_extent: i32, dst_extent: i32) -> Option<i32> {
    if src_extent == 0 {
        return None;
    }
    let numerator = (i128::from(value) - i128::from(source)) * i128::from(dst_extent);
    let divisor = i128::from(src_extent);
    let abs = (numerator.abs() + divisor.abs() / 2) / divisor.abs();
    let scaled = if numerator.is_negative() != divisor.is_negative() {
        -abs
    } else {
        abs
    };
    i32::try_from(scaled + i128::from(dest)).ok()
}

impl DcState {
    pub fn point(&self, p: [i32; 2]) -> Option<[i32; 2]> {
        let mut out = [0; 2];
        for axis in 0..2 {
            out[axis] = map_axis(
                p[axis],
                self.window_org[axis],
                self.viewport_org[axis],
                self.window_ext[axis],
                self.viewport_ext[axis],
            )?;
        }
        Some(out)
    }

    pub fn inverse_point(&self, p: [i32; 2]) -> Option<[i32; 2]> {
        let mut out = [0; 2];
        for axis in 0..2 {
            out[axis] = map_axis(
                p[axis],
                self.viewport_org[axis],
                self.window_org[axis],
                self.viewport_ext[axis],
                self.window_ext[axis],
            )?;
        }
        Some(out)
    }

    pub fn width_in_device(&self, width: i32) -> Option<i32> {
        map_axis(width, 0, 0, self.window_ext[0], self.viewport_ext[0])?.checked_abs()
    }

    fn references(&self, handle: u64) -> bool {
        [self.brush, self.pen, self.font, self.bitmap].contains(&handle)
    }
    fn isotropic(&mut self) -> Option<()> {
        if self.map_mode != 7 {
            return Some(());
        }
        let [wx, wy] = self.window_ext.map(|v| i64::from(v).abs());
        let [vx, vy] = self.viewport_ext.map(|v| i64::from(v).abs());
        if wx == 0 || wy == 0 || vx == 0 || vy == 0 {
            return None;
        }
        if vx * wy > vy * wx {
            let value = (vy * wx + wy / 2) / wy;
            self.viewport_ext[0] =
                i32::try_from(value.max(1) * i64::from(self.viewport_ext[0].signum())).ok()?;
        } else if vy * wx > vx * wy {
            let value = (vx * wy + wx / 2) / wx;
            self.viewport_ext[1] =
                i32::try_from(value.max(1) * i64::from(self.viewport_ext[1].signum())).ok()?;
        }
        Some(())
    }
}

pub(super) struct Dc {
    pub target: Target,
    pub state: DcState,
    pub saved: Vec<DcState>,
    pub path: Path,
    pub own_bitmap: Bitmap,
    pub lease_clip: Option<Region>,
    pub leases: u32,
    pub persistent: bool,
}

impl Dc {
    pub fn new(target: Target, own_bitmap: Bitmap) -> Option<Self> {
        Some(Self {
            target,
            state: DcState::default(),
            saved: Vec::new(),
            path: Path::default(),
            own_bitmap,
            lease_clip: None,
            leases: 0,
            persistent: false,
        })
    }
    pub fn live(&self) -> bool {
        !matches!(self.target, Target::Window { .. }) || self.leases != 0
    }
    pub fn references(&self, handle: u64) -> bool {
        self.state.references(handle) || self.saved.iter().any(|state| state.references(handle))
    }
}

fn create_display_dc(
    g: &mut GdiState,
    memory: &GuestMemory,
    args: &[u64],
    wide: bool,
) -> Option<u64> {
    let driver = objects::read_string(memory, args[0], wide, 128)?;
    let device = objects::read_string(memory, args[1], wide, 128)?;
    let port = objects::read_string(memory, args[2], wide, 128)?;
    if !(driver.is_empty() || driver.eq_ignore_ascii_case("DISPLAY"))
        || !(device.is_empty()
            || device.eq_ignore_ascii_case("DISPLAY")
            || device.eq_ignore_ascii_case(r"\\.\DISPLAY1"))
        || !port.is_empty()
        || args[3] != 0
    {
        return None;
    }
    let dc = Dc::new(Target::Display, Bitmap::new(1920, 1080, 32)?)?;
    g.insert(Kind::Dc(Box::new(dc)), false)
}

fn write_point(memory: &mut GuestMemory, address: u64, point: [i32; 2]) -> Option<()> {
    if address == 0 {
        return Some(());
    }
    let mut raw = [0; 8];
    raw[..4].copy_from_slice(&point[0].to_le_bytes());
    raw[4..].copy_from_slice(&point[1].to_le_bytes());
    memory.write_bytes(address, &raw).ok()
}

fn set_mapping(
    dc: &mut Dc,
    memory: &mut GuestMemory,
    op: Op,
    x: i32,
    y: i32,
    old: u64,
) -> Option<u64> {
    let mut next = dc.state.clone();
    let previous = match op {
        Op::SetViewportOrgEx => {
            let old = next.viewport_org;
            next.viewport_org = [x, y];
            old
        }
        Op::SetWindowOrgEx => {
            let old = next.window_org;
            next.window_org = [x, y];
            old
        }
        Op::SetViewportExtEx | Op::SetWindowExtEx => {
            let previous = if op == Op::SetViewportExtEx {
                next.viewport_ext
            } else {
                next.window_ext
            };
            if next.map_mode != 1 {
                if x == 0 || y == 0 {
                    return None;
                }
                if op == Op::SetViewportExtEx {
                    next.viewport_ext = [x, y];
                } else {
                    next.window_ext = [x, y];
                }
                next.isotropic()?;
            }
            previous
        }
        _ => return None,
    };
    write_point(memory, old, previous)?;
    dc.state = next;
    Some(1)
}

pub(super) fn call(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    op: Op,
    args: &[u64],
) -> Option<u64> {
    let a = *args.first()?;
    match op {
        Op::CreateCompatibleDc => {
            if a != 0 {
                g.dc(a)?;
            }
            let dc = Dc::new(Target::Memory, Bitmap::new(1, 1, 1)?)?;
            g.insert(Kind::Dc(Box::new(dc)), false)
        }
        Op::CreateDcW | Op::CreateDcA => create_display_dc(g, memory, args, op == Op::CreateDcW),
        Op::DeleteDc => {
            let dc = g.dc(a)?;
            if matches!(dc.target, Target::Window { .. }) {
                return None;
            }
            g.objects.remove(&a)?;
            Some(1)
        }
        Op::SelectObject => {
            let handle = args[1];
            let kind = g.object_type(handle)?;
            if kind == 8 && g.dc(a).is_none() {
                return Some(u64::MAX);
            }
            g.dc(a)?;
            match kind {
                8 => {
                    let region = g.region(handle)?.clone();
                    let dc = g.dc_mut(a)?;
                    let class = region.class();
                    dc.state.clip = Some(region);
                    Some(class as u64)
                }
                1 | 11 | 2 | 6 | 7 => {
                    if kind == 7
                        && (!matches!(g.dc(a)?.target, Target::Memory)
                            || (handle != DEFAULT_BITMAP && g.selected_elsewhere(handle, a)))
                    {
                        return None;
                    }
                    let dc = g.dc_mut(a)?;
                    let slot = match kind {
                        1 | 11 => &mut dc.state.pen,
                        2 => &mut dc.state.brush,
                        6 => &mut dc.state.font,
                        7 => &mut dc.state.bitmap,
                        _ => return None,
                    };
                    Some(std::mem::replace(slot, handle))
                }
                _ => None,
            }
        }
        Op::GetCurrentObject => {
            let dc = g.dc(a)?;
            match args[1] as u32 {
                1 => Some(dc.state.pen),
                11 => g
                    .object_type(dc.state.pen)
                    .filter(|&ty| ty == 11)
                    .map(|_| dc.state.pen),
                2 => Some(dc.state.brush),
                6 => Some(dc.state.font),
                7 if matches!(dc.target, Target::Memory) => Some(dc.state.bitmap),
                _ => None,
            }
        }
        Op::SaveDc => {
            let dc = g.dc_mut(a)?;
            if dc.saved.len() >= MAX_SAVED_STATES {
                return None;
            }
            dc.saved.push(dc.state.clone());
            Some(dc.saved.len() as u64)
        }
        Op::RestoreDc => {
            let dc = g.dc_mut(a)?;
            let saved = args[1] as i32;
            let len = dc.saved.len() as i64;
            let index = if saved < 0 {
                len + i64::from(saved)
            } else {
                i64::from(saved) - 1
            };
            let index = usize::try_from(index).ok()?;
            dc.state = dc.saved.get(index)?.clone();
            dc.saved.truncate(index);
            Some(1)
        }
        Op::GetDeviceCaps => {
            g.dc(a)?;
            Some(match args[1] as u32 {
                8 => 1920,
                10 => 1080,
                12 => 32,
                14 => 1,
                88 | 90 => 96,
                38 => 0x0001 | 0x0080 | 0x0200 | 0x0800 | 0x2000,
                _ => return None,
            })
        }
        Op::SetBkMode => {
            let mode = args[1] as i32;
            if !matches!(mode, 1 | 2) {
                return None;
            }
            Some(std::mem::replace(&mut g.dc_mut(a)?.state.bk_mode, mode) as u64)
        }
        Op::SetBkColor | Op::SetTextColor | Op::SetDcBrushColor | Op::SetDcPenColor => {
            let value = args[1] as u32;
            if value & 0xff000000 != 0 {
                return None;
            }
            let state = &mut g.dc_mut(a)?.state;
            let field = match op {
                Op::SetBkColor => &mut state.bk_color,
                Op::SetTextColor => &mut state.text_color,
                Op::SetDcBrushColor => &mut state.dc_brush_color,
                _ => &mut state.dc_pen_color,
            };
            Some(u64::from(colorref(std::mem::replace(field, pixel(value)))))
        }
        Op::SetTextAlign => {
            let value = args[1] as u32;
            if value & !31 != 0
                || !matches!(value & 6, 0 | 2 | 6)
                || !matches!(value & 24, 0 | 8 | 24)
            {
                return None;
            }
            Some(u64::from(std::mem::replace(
                &mut g.dc_mut(a)?.state.text_align,
                value,
            )))
        }
        Op::SetMapMode => {
            let mode = args[1] as i32;
            if !matches!(mode, 1 | 7 | 8) {
                return None;
            }
            let state = &mut g.dc_mut(a)?.state;
            let previous = state.map_mode;
            state.map_mode = mode;
            if mode == 1 {
                state.window_ext = [1; 2];
                state.viewport_ext = [1; 2];
            }
            state.isotropic()?;
            Some(previous as u64)
        }
        Op::SetViewportOrgEx | Op::SetWindowOrgEx | Op::SetViewportExtEx | Op::SetWindowExtEx => {
            set_mapping(
                g.dc_mut(a)?,
                memory,
                op,
                args[1] as i32,
                args[2] as i32,
                args[3],
            )
        }
        _ => None,
    }
}
