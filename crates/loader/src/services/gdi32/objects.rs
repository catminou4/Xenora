// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed GDI objects and their documented Win64 descriptor layouts.
use super::{Bitmap, GdiState, Kind, Op, Pixel, colorref, pixel, stock_handle};
use crate::memory::GuestMemory;
use std::sync::Arc;
use xenora_render2d::{
    Font,
    stroke::{DashStyle, LineCap, LineJoin, StrokeStyle},
};

#[derive(Clone)]
pub(super) enum Brush {
    Solid(Pixel),
    Null,
    Hatch {
        style: u32,
        color: Pixel,
    },
    Pattern {
        source: u64,
        bitmap: Bitmap,
        monochrome: bool,
    },
    Dc,
}

pub(super) struct Pen {
    pub style: u32,
    pub width: u32,
    pub color: Pixel,
    pub extended: bool,
    pub brush_style: u32,
    pub geometric: bool,
    pub null: bool,
    pub stroke: StrokeStyle,
}

#[derive(Clone, Copy)]
pub(super) struct PenSpec {
    pub color: Pixel,
    pub width: f64,
    pub style: StrokeStyle,
    pub cosmetic: Option<u32>,
}

impl Pen {
    fn new(style: u32, width: u32, color: Pixel, extended: bool) -> Option<Self> {
        let base = style & 0xf;
        let geometric = extended && style & 0x10000 != 0;
        let dash = match base {
            0 | 5 | 6 => DashStyle::Solid,
            1..=4 if !extended && width > 1 => DashStyle::Solid,
            1 => DashStyle::Dash,
            2 => DashStyle::Dot,
            3 | 4 if !geometric => DashStyle::Solid,
            _ => return None,
        };
        let cap = match style & 0xf00 {
            0 => {
                if extended {
                    LineCap::Round
                } else {
                    LineCap::Flat
                }
            }
            0x100 => LineCap::Square,
            0x200 => LineCap::Flat,
            _ => return None,
        };
        let join = match style & 0xf000 {
            0 => LineJoin::Round,
            0x1000 => LineJoin::Bevel,
            0x2000 => LineJoin::Miter,
            _ => return None,
        };
        if style & !(0xf | 0xf00 | 0xf000 | 0xf0000) != 0
            || style & 0xf0000 > 0x10000
            || (!extended && style != base)
            || width > 4096
            || (extended && !geometric && width != 1)
        {
            return None;
        }
        // INSIDEFRAME has different geometry from a centered stroke.
        if base == 6 {
            return None;
        }
        Some(Self {
            style: if !extended && width > 1 && matches!(base, 1..=4) {
                0
            } else {
                style
            },
            width,
            color,
            extended,
            brush_style: 0,
            geometric: geometric || !extended && width > 1,
            null: base == 5,
            stroke: StrokeStyle {
                cap,
                join,
                dash,
                ..StrokeStyle::default()
            },
        })
    }
}

pub(super) struct FontObject {
    pub logfont: [u8; 92],
    pub face: Arc<Font>,
}

impl FontObject {
    pub fn size(&self) -> f64 {
        let height = i32::from_le_bytes(self.logfont[..4].try_into().expect("LOGFONT height"));
        if height == 0 {
            return 16.;
        }
        if height < 0 {
            return f64::from(height.unsigned_abs());
        }
        let metrics = self.face.metrics();
        let cell = i32::from(metrics.ascent) - i32::from(metrics.descent);
        f64::from(height) * f64::from(metrics.units_per_em) / f64::from(cell.max(1))
    }
}

fn stock_font(face: Arc<Font>, height: i32) -> FontObject {
    let mut logfont = [0; 92];
    logfont[..4].copy_from_slice(&height.to_le_bytes());
    logfont[16..20].copy_from_slice(&400i32.to_le_bytes());
    logfont[23] = 1; // DEFAULT_CHARSET
    encode_face(&mut logfont, face.family_name());
    FontObject { logfont, face }
}

pub(super) fn stock_objects(face: Arc<Font>) -> Vec<(u32, Kind)> {
    let mut result = Vec::new();
    for (id, value) in [(0, 255), (1, 192), (2, 128), (3, 64), (4, 0)] {
        result.push((id, Kind::Brush(Brush::Solid([value, value, value, 255]))));
    }
    result.push((5, Kind::Brush(Brush::Null)));
    for (id, style, color) in [
        (6, 0, [255; 4]),
        (7, 0, [0, 0, 0, 255]),
        (8, 5, [0, 0, 0, 255]),
        (19, 0, [0, 0, 0, 255]),
    ] {
        result.push((
            id,
            Kind::Pen(Pen::new(style, 1, color, false).expect("stock pen")),
        ));
    }
    result.push((13, Kind::Font(stock_font(Arc::clone(&face), -16))));
    result.push((17, Kind::Font(stock_font(face, -14))));
    result.push((18, Kind::Brush(Brush::Dc)));
    result
}

pub(super) fn read_string(
    memory: &GuestMemory,
    address: u64,
    wide: bool,
    max: usize,
) -> Option<String> {
    if address == 0 {
        return Some(String::new());
    }
    if wide {
        let mut units = Vec::new();
        for i in 0..=max {
            let unit = memory.read_u16(address.checked_add((i * 2) as u64)?).ok()?;
            if unit == 0 {
                return String::from_utf16(&units).ok();
            }
            if i == max {
                return None;
            }
            units.push(unit);
        }
    } else {
        let mut bytes = Vec::new();
        for i in 0..=max {
            let byte = memory.read_u8(address.checked_add(i as u64)?).ok()?;
            if byte == 0 {
                return String::from_utf8(bytes).ok();
            }
            if i == max {
                return None;
            }
            bytes.push(byte);
        }
    }
    None
}

fn encode_face(logfont: &mut [u8; 92], name: &str) {
    logfont[28..].fill(0);
    let mut offset = 28;
    for ch in name.chars() {
        let mut units = [0u16; 2];
        let units = ch.encode_utf16(&mut units);
        if offset + 2 * units.len() > 90 {
            break;
        }
        for &mut unit in units {
            logfont[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
            offset += 2;
        }
    }
}

fn decode_face(logfont: &[u8; 92]) -> Option<String> {
    let units: Vec<_> = logfont[28..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|word| u16::from_le_bytes(*word))
        .take_while(|x| *x != 0)
        .collect();
    String::from_utf16(&units).ok()
}

fn font_from_log(g: &GdiState, logfont: [u8; 92]) -> Option<FontObject> {
    let word = |offset: usize| {
        i32::from_le_bytes(
            logfont[offset..offset + 4]
                .try_into()
                .expect("LOGFONT LONG"),
        )
    };
    if word(0).checked_abs()? > 4096
        || word(4) != 0
        || logfont[20] != 0
        || word(8) != 0
        || word(12) != 0
        || !(0..=1000).contains(&word(16))
        || logfont[20..23].iter().any(|&v| v > 1)
    {
        return None;
    }
    let name = decode_face(&logfont)?;
    let face = g.choose_font(&name)?;
    Some(FontObject { logfont, face })
}

fn read_logfont(memory: &GuestMemory, address: u64, wide: bool) -> Option<[u8; 92]> {
    let mut logfont = [0; 92];
    if wide {
        memory.read_bytes(address, &mut logfont).ok()?;
    } else {
        let mut bytes = [0; 60];
        memory.read_bytes(address, &mut bytes).ok()?;
        logfont[..28].copy_from_slice(&bytes[..28]);
        let end = bytes[28..].iter().position(|&x| x == 0).unwrap_or(32);
        let name = std::str::from_utf8(&bytes[28..28 + end]).ok()?;
        encode_face(&mut logfont, name);
    }
    Some(logfont)
}

fn create_font_args(
    g: &GdiState,
    memory: &GuestMemory,
    args: &[u64],
    wide: bool,
) -> Option<FontObject> {
    let mut logfont = [0; 92];
    for (word, arg) in logfont[..20]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(&args[..5])
    {
        *word = (*arg as u32).to_le_bytes();
    }
    for (byte, arg) in logfont[20..28].iter_mut().zip(&args[5..13]) {
        *byte = u8::try_from(*arg as u32).ok()?;
    }
    let name = read_string(memory, args[13], wide, 31)?;
    encode_face(&mut logfont, &name);
    font_from_log(g, logfont)
}

fn bitmap_bytes(bitmap: &Bitmap, full: bool) -> Vec<u8> {
    let mut out = vec![
        0u8;
        if full && bitmap.mapped.is_some() {
            104
        } else {
            32
        }
    ];
    let stride = bitmap.mapped.as_ref().map_or(
        (bitmap.width as usize * usize::from(bitmap.bpp)).div_ceil(16) * 2,
        |m| m.info.stride,
    );
    out[4..8].copy_from_slice(&bitmap.width.to_le_bytes());
    out[8..12].copy_from_slice(&bitmap.height.to_le_bytes());
    out[12..16].copy_from_slice(&(stride as u32).to_le_bytes());
    out[16..18].copy_from_slice(&1u16.to_le_bytes());
    out[18..20].copy_from_slice(&bitmap.bpp.to_le_bytes());
    if let Some(mapped) = &bitmap.mapped {
        out[24..32].copy_from_slice(&mapped.address.to_le_bytes());
        if out.len() == 104 {
            let info = &mapped.info;
            out[32..36].copy_from_slice(&40u32.to_le_bytes());
            out[36..40].copy_from_slice(&info.width.to_le_bytes());
            let height = if info.top_down {
                -(info.height as i32)
            } else {
                info.height as i32
            };
            out[40..44].copy_from_slice(&height.to_le_bytes());
            out[44..46].copy_from_slice(&1u16.to_le_bytes());
            out[46..48].copy_from_slice(&info.bpp.to_le_bytes());
            out[48..52].copy_from_slice(&info.compression.to_le_bytes());
            out[52..56].copy_from_slice(&(info.image_size as u32).to_le_bytes());
            out[64..68].copy_from_slice(&(info.palette.len() as u32).to_le_bytes());
            for (i, mask) in info.masks.iter().enumerate() {
                out[72 + i * 4..76 + i * 4].copy_from_slice(&mask.to_le_bytes());
            }
        }
    }
    out
}

fn object_bytes(kind: &Kind, wide: bool, capacity: usize, query: bool) -> Option<Vec<u8>> {
    Some(match kind {
        Kind::Bitmap(bitmap) => bitmap_bytes(bitmap, query || capacity >= 104),
        Kind::Brush(brush) => {
            let (style, color, hatch) = match brush {
                Brush::Solid(color) => (0, colorref(*color), 0),
                Brush::Null => (1, 0, 0),
                Brush::Hatch { style, color } => (2, colorref(*color), u64::from(*style)),
                Brush::Pattern { source, .. } => (3, 0, *source),
                Brush::Dc => (0, 0xffffff, 0),
            };
            let mut bytes = Vec::with_capacity(16);
            bytes.extend_from_slice(&(style as u32).to_le_bytes());
            bytes.extend_from_slice(&color.to_le_bytes());
            bytes.extend_from_slice(&hatch.to_le_bytes());
            bytes
        }
        Kind::Pen(pen) => {
            if pen.extended {
                let mut bytes = vec![0; 32];
                bytes[0..4].copy_from_slice(&pen.style.to_le_bytes());
                bytes[4..8].copy_from_slice(&pen.width.to_le_bytes());
                bytes[8..12].copy_from_slice(&pen.brush_style.to_le_bytes());
                bytes[12..16].copy_from_slice(&colorref(pen.color).to_le_bytes());
                bytes
            } else {
                let mut bytes = Vec::with_capacity(16);
                for value in [pen.style, pen.width, 0, colorref(pen.color)] {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                bytes
            }
        }
        Kind::Font(font) => {
            if wide {
                font.logfont.to_vec()
            } else {
                let mut bytes = vec![0; 60];
                bytes[..28].copy_from_slice(&font.logfont[..28]);
                let name = decode_face(&font.logfont)?;
                let mut cursor = 28;
                for ch in name.chars() {
                    let mut buf = [0; 4];
                    let s = ch.encode_utf8(&mut buf);
                    if cursor + s.len() > 59 {
                        break;
                    }
                    bytes[cursor..cursor + s.len()].copy_from_slice(s.as_bytes());
                    cursor += s.len();
                }
                bytes
            }
        }
        _ => return None,
    })
}

pub(super) fn call(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    op: Op,
    args: &[u64],
) -> Option<u64> {
    let arg = |index: usize| args.get(index).copied();
    let a = arg(0)?;
    match op {
        Op::GetStockObject => {
            let h = stock_handle(a as u32);
            g.objects
                .get(&h)
                .filter(|o| o.stock && h != super::DEFAULT_BITMAP)?;
            Some(h)
        }
        Op::DeleteObject => {
            let obj = g.objects.get(&a)?;
            if obj.stock {
                return Some(1);
            }
            if matches!(obj.kind, Kind::Dc(_)) || g.selected(a) {
                return None;
            }
            if let Kind::Bitmap(bitmap) = &obj.kind
                && let Some(mapped) = &bitmap.mapped
            {
                let address = mapped.address;
                if !g.release_bits(memory, address) {
                    return None;
                }
            }
            g.objects.remove(&a)?;
            Some(1)
        }
        Op::GetObjectType => g.object_type(a).map(u64::from),
        Op::GetObjectW | Op::GetObjectA => {
            let count = usize::try_from(arg(1)? as i32).ok()?;
            let out = arg(2)?;
            let bytes = object_bytes(g.kind(a)?, op == Op::GetObjectW, count, out == 0)?;
            if out != 0 {
                if count < bytes.len() {
                    return None;
                }
                memory.write_bytes(out, &bytes).ok()?;
            }
            Some(bytes.len() as u64)
        }
        Op::CreateSolidBrush => {
            if a as u32 & 0xff000000 != 0 {
                return None;
            }
            g.insert(Kind::Brush(Brush::Solid(pixel(a as u32))), false)
        }
        Op::CreateHatchBrush => {
            if a as u32 > 5 || arg(1)? as u32 & 0xff000000 != 0 {
                return None;
            }
            g.insert(
                Kind::Brush(Brush::Hatch {
                    style: a as u32,
                    color: pixel(arg(1)? as u32),
                }),
                false,
            )
        }
        Op::CreatePatternBrush => {
            let mut bitmap = g.bitmap(a)?.clone();
            bitmap.sync_from_guest(memory)?;
            let monochrome = bitmap.bpp == 1 && bitmap.mapped.is_none();
            bitmap.mapped = None;
            g.insert(
                Kind::Brush(Brush::Pattern {
                    source: a,
                    bitmap,
                    monochrome,
                }),
                false,
            )
        }
        Op::CreatePen => {
            let color = arg(2)? as u32;
            if color & 0xff000000 != 0 {
                return None;
            }
            let pen = Pen::new(
                a as u32,
                (arg(1)? as i32).checked_abs()? as u32,
                pixel(color),
                false,
            )?;
            g.insert(Kind::Pen(pen), false)
        }
        Op::ExtCreatePen => {
            let ptr = arg(2)?;
            let mut desc = [0; 16];
            memory.read_bytes(ptr, &mut desc).ok()?;
            let style = u32::from_le_bytes(desc[..4].try_into().ok()?);
            let color = u32::from_le_bytes(desc[4..8].try_into().ok()?);
            // Bounded solid geometric/cosmetic pens. APPEND custom styles,
            // hatch and bitmap pen brushes have distinct rendering semantics.
            if !matches!(style, 0 | 1)
                || color & 0xff000000 != 0
                || arg(3)? as u32 != 0
                || arg(4)? != 0
            {
                return None;
            }
            let mut pen = Pen::new(a as u32, arg(1)? as u32, pixel(color), true)?;
            pen.brush_style = style;
            if style == 1 {
                pen.null = true;
            }
            g.insert(Kind::Pen(pen), false)
        }
        Op::CreateFontW | Op::CreateFontA => {
            let font = create_font_args(g, memory, args, op == Op::CreateFontW)?;
            g.insert(Kind::Font(font), false)
        }
        Op::CreateFontIndirectW | Op::CreateFontIndirectA => {
            let logfont = read_logfont(memory, a, op == Op::CreateFontIndirectW)?;
            let font = font_from_log(g, logfont)?;
            g.insert(Kind::Font(font), false)
        }
        _ => None,
    }
}
