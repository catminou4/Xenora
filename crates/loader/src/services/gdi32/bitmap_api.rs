// SPDX-License-Identifier: GPL-3.0-or-later
//! Bitmap service boundary, using the public wingdi bitmap and raster-transfer contracts.
use super::bitmap::{Bitmap, DibInfo, MappedBits, Pixel};
use super::blit::{self, BlitMode, BlitRect};
use super::{GdiState, Kind, Op};
use crate::memory::GuestMemory;

fn int(value: u64) -> i32 {
    value as u32 as i32
}

fn color(value: u64) -> Pixel {
    [value as u8, (value >> 8) as u8, (value >> 16) as u8, 255]
}

fn rect(args: &[u64]) -> BlitRect {
    BlitRect {
        x: int(args[0]),
        y: int(args[1]),
        width: int(args[2]),
        height: int(args[3]),
    }
}

fn transform(g: &GdiState, dc: u64, r: BlitRect) -> Option<BlitRect> {
    let state = &g.dc(dc)?.state;
    let [x, y] = state.point([r.x, r.y])?;
    let [right, bottom] = state.point([r.x.checked_add(r.width)?, r.y.checked_add(r.height)?])?;
    Some(BlitRect {
        x,
        y,
        width: right.checked_sub(x)?,
        height: bottom.checked_sub(y)?,
    })
}

fn read_bytes(memory: &GuestMemory, address: u64, length: usize) -> Option<Vec<u8>> {
    if address == 0 || length > 64 * 1024 * 1024 {
        return None;
    }
    let mut bytes = vec![0; length];
    memory.read_bytes(address, &mut bytes).ok()?;
    Some(bytes)
}

fn row_stride(width: u32, bpp: u16, alignment: usize) -> Option<usize> {
    let bits = (width as usize).checked_mul(bpp as usize)?;
    Some(bits.div_ceil(alignment * 8) * alignment)
}

fn create_bitmap(g: &mut GdiState, memory: &GuestMemory, args: &[u64]) -> Option<u64> {
    let width = u32::try_from(int(args[0])).ok()?;
    let height = u32::try_from(int(args[1])).ok()?;
    if width == 0 || height == 0 {
        return g.insert(Kind::Bitmap(Bitmap::new(1, 1, 1)?), false);
    }
    if args[2] as u32 != 1 {
        return None;
    }
    let bpp = u16::try_from(args[3] as u32).ok()?;
    let bytes = if args[4] == 0 {
        None
    } else {
        let length = row_stride(width, bpp, 2)?.checked_mul(height as usize)?;
        Some(read_bytes(memory, args[4], length)?)
    };
    g.insert(
        Kind::Bitmap(Bitmap::from_ddb(width, height, bpp, bytes.as_deref())?),
        false,
    )
}

fn allocate_section(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    info: DibInfo,
    output: Option<u64>,
) -> Option<u64> {
    if info.compression == 1 || info.image_size > 64 * 1024 * 1024 {
        return None;
    }
    if let Some(output) = output {
        memory.check_write(output, 8).ok()?;
    }
    let address = g.allocate_bits(memory, info.image_size)?;
    let result = (|| {
        let mut bitmap = Bitmap::new(info.width, info.height, info.bpp)?;
        bitmap.pixels = info.decode(&vec![0; info.image_size])?.pixels;
        bitmap.mapped = Some(MappedBits { address, info });
        if let Some(output) = output {
            memory.write_u64(output, address).ok()?;
        }
        g.insert(Kind::Bitmap(bitmap), false)
    })();
    if result.is_none() {
        g.release_bits(memory, address);
        if let Some(output) = output {
            let _ = memory.write_u64(output, 0);
        }
    }
    result
}

fn create_compatible(g: &mut GdiState, memory: &mut GuestMemory, args: &[u64]) -> Option<u64> {
    let surface = g.snapshot(args[0], memory)?;
    let width = u32::try_from(int(args[1])).ok()?;
    let height = u32::try_from(int(args[2])).ok()?;
    if width == 0 || height == 0 {
        return g.insert(Kind::Bitmap(Bitmap::new(1, 1, 1)?), false);
    }
    if let Some(mapped) = surface.mapped {
        Bitmap::new(width, height, mapped.info.bpp)?;
        let mut info = mapped.info;
        info.width = width;
        info.height = height;
        info.stride = row_stride(width, info.bpp, 4)?;
        info.image_size = info.stride.checked_mul(height as usize)?;
        return allocate_section(g, memory, info, None);
    }
    g.insert(
        Kind::Bitmap(Bitmap::new(width, height, surface.bpp)?),
        false,
    )
}

fn create_section(g: &mut GdiState, memory: &mut GuestMemory, args: &[u64]) -> Option<u64> {
    if args[3] == 0 {
        return None;
    }
    memory.write_u64(args[3], 0).ok()?;
    if args[0] != 0 {
        g.dc(args[0])?;
    }
    if args[4] != 0 {
        return None;
    }
    let info = DibInfo::read(memory, args[1], args[2] as u32)?;
    allocate_section(g, memory, info, Some(args[3]))
}

fn palette(bpp: u16) -> Vec<Pixel> {
    let rgb = |r, g, b| [r, g, b, 255];
    let vga = [
        rgb(0, 0, 0),
        rgb(128, 0, 0),
        rgb(0, 128, 0),
        rgb(128, 128, 0),
        rgb(0, 0, 128),
        rgb(128, 0, 128),
        rgb(0, 128, 128),
        rgb(192, 192, 192),
        rgb(128, 128, 128),
        rgb(255, 0, 0),
        rgb(0, 255, 0),
        rgb(255, 255, 0),
        rgb(0, 0, 255),
        rgb(255, 0, 255),
        rgb(0, 255, 255),
        rgb(255, 255, 255),
    ];
    match bpp {
        1 => vec![vga[0], vga[15]],
        4 => vga.to_vec(),
        8 => {
            // The reserved system colors at both ends, a bounded RGB cube, grayscale ramp.
            let mut p = vga[..8].to_vec();
            p.extend([rgb(192, 220, 192), rgb(166, 202, 240)]);
            for r in 0..6 {
                for g in 0..6 {
                    for b in 0..6 {
                        p.push(rgb(r * 51, g * 51, b * 51));
                    }
                }
            }
            for i in 0..20 {
                let c = (i * 255 / 19) as u8;
                p.push(rgb(c, c, c));
            }
            p.extend([rgb(255, 251, 240), rgb(160, 160, 164)]);
            p.extend(&vga[8..]);
            p
        }
        _ => vec![],
    }
}

fn output_info(
    memory: &GuestMemory,
    address: u64,
    bitmap: &Bitmap,
    query: bool,
) -> Option<DibInfo> {
    if memory.read_u32(address).ok()? != 40 {
        return None;
    }
    let field = |offset| memory.read_u32(address.checked_add(offset)?).ok();
    let requested = memory.read_u16(address.checked_add(14)?).ok()?;
    if query
        && requested == 0
        && let Some(mapped) = &bitmap.mapped
    {
        return Some(mapped.info.clone());
    }
    let bpp = if query && requested == 0 {
        bitmap.bpp
    } else {
        requested
    };
    if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    let compression = if requested == 0 && query {
        0
    } else {
        field(16)?
    };
    if compression != 0 && !(compression == 3 && matches!(bpp, 16 | 32)) {
        return None;
    }
    let top_down = (field(8)? as i32) < 0;
    if !query
        && (field(4)? != bitmap.width
            || (field(8)? as i32).checked_abs()? as u32 != bitmap.height
            || memory.read_u16(address.checked_add(12)?).ok()? != 1)
    {
        return None;
    }
    let stride = row_stride(bitmap.width, bpp, 4)?;
    let masks = if bpp == 16 {
        if compression == 3 {
            [0xf800, 0x07e0, 0x001f]
        } else {
            [0x7c00, 0x03e0, 0x001f]
        }
    } else {
        [0xff0000, 0xff00, 0xff]
    };
    let palette = if let Some(mapped) = &bitmap.mapped {
        if mapped.info.bpp == bpp && bpp <= 8 {
            mapped.info.palette.clone()
        } else {
            palette(bpp)
        }
    } else {
        palette(bpp)
    };
    Some(DibInfo {
        width: bitmap.width,
        height: bitmap.height,
        bpp,
        top_down,
        stride,
        compression,
        image_size: stride.checked_mul(bitmap.height as usize)?,
        palette,
        masks,
    })
}

fn write_info(
    memory: &mut GuestMemory,
    address: u64,
    info: &DibInfo,
    include_colors: bool,
) -> Option<()> {
    let mut header = Vec::with_capacity(40);
    let height = i32::try_from(info.height).ok()?;
    let height = if info.top_down { -height } else { height };
    header.extend(40u32.to_le_bytes());
    header.extend(info.width.to_le_bytes());
    header.extend(height.to_le_bytes());
    header.extend(1u16.to_le_bytes());
    header.extend(info.bpp.to_le_bytes());
    header.extend(info.compression.to_le_bytes());
    header.extend(u32::try_from(info.image_size).ok()?.to_le_bytes());
    header.extend([0; 8]);
    header.extend((info.palette.len() as u32).to_le_bytes());
    header.extend(0u32.to_le_bytes());
    if include_colors {
        if info.compression == 3 {
            for mask in info.masks {
                header.extend(mask.to_le_bytes());
            }
        }
        for &[r, g, b, _] in &info.palette {
            header.extend([b, g, r, 0]);
        }
    }
    memory.write_bytes(address, &header).ok()
}

fn get_dibits(g: &GdiState, memory: &mut GuestMemory, args: &[u64]) -> Option<u64> {
    g.dc(args[0])?;
    if g.selected(args[1]) || args[6] as u32 != 0 {
        return None;
    }
    let mut bitmap = g.bitmap(args[1])?.clone();
    bitmap.sync_from_guest(memory)?;
    let query = args[4] == 0;
    let attributes_only = query && memory.read_u16(args[5].checked_add(14)?).ok()? == 0;
    let info = output_info(memory, args[5], &bitmap, query)?;
    if query {
        write_info(memory, args[5], &info, !attributes_only)?;
        return Some(1);
    }
    let start = args[2] as u32;
    let count = (args[3] as u32).min(info.height.saturating_sub(start));
    if count == 0 {
        return Some(0);
    }
    let bytes = info.encode(&bitmap)?;
    let header_size = 40 + if info.compression == 3 { 12 } else { 0 } + info.palette.len() * 4;
    memory.check_write(args[5], header_size).ok()?;
    let from = info.stride.checked_mul(start as usize)?;
    let length = info.stride.checked_mul(count as usize)?;
    memory.check_write(args[4], length).ok()?;
    memory
        .write_bytes(args[4], bytes.get(from..from.checked_add(length)?)?)
        .ok()?;
    write_info(memory, args[5], &info, true)?;
    Some(count as u64)
}

// Input buffers for these two banded APIs begin at the requested scanline, not scanline zero.
fn read_band(
    memory: &GuestMemory,
    info: &DibInfo,
    start: u32,
    count: u32,
    address: u64,
) -> Option<(Bitmap, u32)> {
    let count = count.min(info.height.saturating_sub(start));
    if count == 0 {
        return None;
    }
    let top = if info.top_down {
        start
    } else {
        info.height.checked_sub(start.checked_add(count)?)?
    };
    if info.compression == 1 {
        let full = info.decode(&read_bytes(memory, address, info.image_size)?)?;
        let mut band = Bitmap::new(info.width, count, info.bpp)?;
        let index = top as usize * info.width as usize;
        let end = index + band.pixels.len();
        band.pixels.copy_from_slice(full.pixels.get(index..end)?);
        return Some((band, top));
    }
    let mut part = info.clone();
    part.height = count;
    part.image_size = part.stride.checked_mul(count as usize)?;
    Some((
        part.decode(&read_bytes(memory, address, part.image_size)?)?,
        top,
    ))
}

fn set_dibits(g: &mut GdiState, memory: &mut GuestMemory, args: &[u64]) -> Option<u64> {
    g.dc(args[0])?;
    if g.selected(args[1]) {
        return None;
    }
    let info = DibInfo::read(memory, args[5], args[6] as u32)?;
    let start = args[2] as u32;
    let count = args[3] as u32;
    if count == 0 || start >= info.height {
        return Some(0);
    }
    let (band, _) = read_band(memory, &info, start, count, args[4])?;
    let mut bitmap = g.bitmap(args[1])?.clone();
    bitmap.sync_from_guest(memory)?;
    let width = bitmap.width.min(band.width) as usize;
    let mut copied = 0;
    for line in 0..band.height {
        let scan = start.checked_add(line)?;
        if scan >= bitmap.height {
            break;
        }
        let by = if info.top_down {
            scan
        } else {
            bitmap.height - 1 - scan
        };
        let sy = if info.top_down {
            line
        } else {
            band.height - 1 - line
        };
        let bi = by as usize * bitmap.width as usize;
        let si = sy as usize * band.width as usize;
        bitmap.pixels[bi..bi + width].copy_from_slice(&band.pixels[si..si + width]);
        copied += 1;
    }
    bitmap.sync_to_guest(memory)?;
    *g.bitmap_mut(args[1])? = bitmap;
    Some(copied)
}

#[allow(clippy::too_many_arguments)]
fn transfer(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    dc: u64,
    dst: BlitRect,
    src: Option<&Bitmap>,
    source: BlitRect,
    mode: BlitMode,
    stretch: bool,
) -> Option<()> {
    let box_filter =
        stretch && g.dc(dc)?.state.stretch_mode == 4 && matches!(mode, BlitMode::Rop(_));
    let mut dest = g.snapshot(dc, memory)?;
    let clip = g.clip(dc, &dest)?;
    blit::draw_pattern(
        &mut dest,
        src,
        dst,
        source,
        mode,
        |x, y| g.brush_pixel(dc, x, y),
        stretch,
        box_filter,
        |x, y| clip.contains(x, y),
    )?;
    g.write_surface(dc, memory, dest)
}

fn dib_source(info: &DibInfo, mut source: BlitRect) -> Option<BlitRect> {
    if !info.top_down {
        source.y = i32::try_from(info.height)
            .ok()?
            .checked_sub(source.y)?
            .checked_sub(source.height)?;
    }
    Some(source)
}

fn set_dibits_to_device(g: &mut GdiState, memory: &mut GuestMemory, args: &[u64]) -> Option<u64> {
    let info = DibInfo::read(memory, args[10], args[11] as u32)?;
    let start = args[7] as u32;
    let count = args[8] as u32;
    if count == 0 || start >= info.height {
        return Some(0);
    }
    let width = i32::try_from(args[3] as u32).ok()?;
    let height = i32::try_from(args[4] as u32).ok()?;
    if width == 0 || height == 0 {
        return Some(0);
    }
    let (band, top) = read_band(memory, &info, start, count, args[9])?;
    let mut src = dib_source(
        &info,
        BlitRect {
            x: int(args[5]),
            y: int(args[6]),
            width,
            height,
        },
    )?;
    let src_top = src.y.max(top as i32);
    let src_bottom = src.y.checked_add(height)?.min((top + band.height) as i32);
    if src_bottom <= src_top {
        return Some(0);
    }
    let dst = transform(
        g,
        args[0],
        BlitRect {
            x: int(args[1]),
            y: int(args[2]).checked_add(src_top.checked_sub(src.y)?)?,
            width,
            height: src_bottom - src_top,
        },
    )?;
    src.y = src_top.checked_sub(top as i32)?;
    src.height = src_bottom - src_top;
    transfer(
        g,
        memory,
        args[0],
        dst,
        Some(&band),
        src,
        BlitMode::Rop(0x00cc0020),
        true,
    )?;
    Some(src.height as u64)
}

fn stretch_dibits(g: &mut GdiState, memory: &mut GuestMemory, args: &[u64]) -> Option<u64> {
    let info = DibInfo::read(memory, args[10], args[11] as u32)?;
    let rop = args[12] as u32;
    if !blit::valid_rop(rop) {
        return None;
    }
    let src = if blit::needs_source(rop) {
        Some(Bitmap::from_dib(
            &info,
            &read_bytes(memory, args[9], info.image_size)?,
        )?)
    } else {
        None
    };
    let dst = transform(g, args[0], rect(&args[1..5]))?;
    let source = dib_source(&info, rect(&args[5..9]))?;
    transfer(
        g,
        memory,
        args[0],
        dst,
        src.as_ref(),
        source,
        BlitMode::Rop(rop),
        true,
    )?;
    // Win32 returns a signed count for mirrored output.
    Some(source.height as i64 as u64)
}

fn surface_rect(g: &GdiState, dc: u64, mut rect: BlitRect) -> Option<BlitRect> {
    if let super::dc::Target::Window { view, .. } = g.dc(dc)?.target {
        rect.x = rect.x.checked_add(view[0])?;
        rect.y = rect.y.checked_add(view[1])?;
    }
    Some(rect)
}

fn overlap(a: BlitRect, b: BlitRect) -> bool {
    let intersects = |x: i32, w: i32, y: i32, h: i32| {
        let (x, w, y, h) = (i64::from(x), i64::from(w), i64::from(y), i64::from(h));
        x.min(x + w) < y.max(y + h) && y.min(y + h) < x.max(x + w)
    };
    intersects(a.x, a.width, b.x, b.width) && intersects(a.y, a.height, b.y, b.height)
}

fn dc_transfer(g: &mut GdiState, memory: &mut GuestMemory, op: Op, args: &[u64]) -> Option<u64> {
    let dc = args[0];
    let dst = transform(g, dc, rect(&args[1..5]))?;
    let (source_dc, source, mode, stretch) = match op {
        Op::PatBlt => {
            let rop = args[5] as u32;
            if !blit::valid_rop(rop) || blit::needs_source(rop) {
                return None;
            }
            (0, dst, BlitMode::Rop(rop), false)
        }
        Op::BitBlt => (
            args[5],
            BlitRect {
                x: int(args[6]),
                y: int(args[7]),
                width: int(args[3]),
                height: int(args[4]),
            },
            BlitMode::Rop(args[8] as u32),
            true,
        ),
        Op::StretchBlt | Op::TransparentBlt | Op::AlphaBlend => {
            let mode = match op {
                Op::StretchBlt => BlitMode::Rop(args[10] as u32),
                Op::TransparentBlt => BlitMode::Transparent(color(args[10])),
                Op::AlphaBlend => {
                    let [operation, flags, constant, alpha] = (args[10] as u32).to_le_bytes();
                    if operation != 0 || flags != 0 || alpha > 1 {
                        return None;
                    }
                    BlitMode::Alpha {
                        constant,
                        source_alpha: alpha == 1,
                    }
                }
                _ => return None,
            };
            (args[5], rect(&args[6..10]), mode, true)
        }
        _ => return None,
    };
    let needs_source = match mode {
        BlitMode::Rop(rop) => {
            if !blit::valid_rop(rop) {
                return None;
            }
            blit::needs_source(rop)
        }
        _ => true,
    };
    let (src, source) = if needs_source {
        let source = transform(g, source_dc, source)?;
        if matches!(mode, BlitMode::Alpha { .. })
            && g.surface_identity(dc)? == g.surface_identity(source_dc)?
            && overlap(
                surface_rect(g, dc, dst)?,
                surface_rect(g, source_dc, source)?,
            )
        {
            return None;
        }
        let mut bitmap = g.snapshot(source_dc, memory)?;
        if matches!(mode, BlitMode::Rop(_)) {
            let source_mono = g.monochrome_surface(source_dc)?;
            let dest_mono = g.monochrome_surface(dc)?;
            if source_mono && !dest_mono {
                let state = &g.dc(dc)?.state;
                for pixel in &mut bitmap.pixels {
                    *pixel = if pixel[0] == 0 {
                        state.text_color
                    } else {
                        state.bk_color
                    };
                }
            } else if dest_mono && !source_mono {
                let background = g.dc(source_dc)?.state.bk_color;
                for pixel in &mut bitmap.pixels {
                    let value = if pixel[..3] == background[..3] {
                        255
                    } else {
                        0
                    };
                    *pixel = [value, value, value, 255];
                }
            }
        }
        (Some(bitmap), source)
    } else {
        (None, source)
    };
    transfer(g, memory, dc, dst, src.as_ref(), source, mode, stretch)?;
    Some(1)
}

pub(super) fn call(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    op: Op,
    args: &[u64],
) -> Option<u64> {
    match op {
        Op::CreateBitmap => create_bitmap(g, memory, args),
        Op::CreateCompatibleBitmap => create_compatible(g, memory, args),
        Op::CreateDibSection => create_section(g, memory, args),
        Op::GetDibits => get_dibits(g, memory, args),
        Op::SetDibits => set_dibits(g, memory, args),
        Op::SetDibitsToDevice => set_dibits_to_device(g, memory, args),
        Op::StretchDibits => stretch_dibits(g, memory, args),
        Op::BitBlt | Op::PatBlt | Op::StretchBlt | Op::TransparentBlt | Op::AlphaBlend => {
            dc_transfer(g, memory, op, args)
        }
        Op::SetStretchBltMode => {
            let mode = int(args[1]);
            if !matches!(mode, 3 | 4) {
                return None;
            }
            let dc = g.dc_mut(args[0])?;
            let old = std::mem::replace(&mut dc.state.stretch_mode, mode);
            Some(old as u64)
        }
        _ => None,
    }
}
