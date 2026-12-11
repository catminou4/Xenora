// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded text rendering using original TrueType outlines and logical GDI coordinates.
use super::{
    GdiState, Op,
    bitmap::{Bitmap, Pixel},
    objects::FontObject,
    region::{Mode, Rect, Region},
};
use crate::memory::GuestMemory;
use xenora_render2d::{
    Font, Point,
    raster::{FillRule, MAX_FILL_EDGES, MAX_RASTER_DIMENSION, fill_coverage},
};

const MAX_TEXT: usize = 4096;
const MAX_GLYPH_AREA: usize = 4_000_000;
struct Text {
    chars: Vec<char>,
    lengths: Vec<usize>,
}
fn text(memory: &GuestMemory, ptr: u64, count: i32, wide: bool, nul_allowed: bool) -> Option<Text> {
    if count < -1 || (count == -1 && !nul_allowed) || count > MAX_TEXT as i32 {
        return None;
    }
    if count == 0 {
        return Some(Text {
            chars: Vec::new(),
            lengths: Vec::new(),
        });
    }
    if ptr == 0 {
        return None;
    }
    let n = if count == -1 {
        MAX_TEXT
    } else {
        count as usize
    };
    let mut bytes = Vec::with_capacity(n * (if wide { 2 } else { 1 }));
    let mut ended = count >= 0;
    for i in 0..n {
        if wide {
            let v = memory.read_u16(ptr.checked_add((i * 2) as u64)?).ok()?;
            if count == -1 && v == 0 {
                ended = true;
                break;
            }
            bytes.extend(v.to_le_bytes());
        } else {
            let v = memory.read_u8(ptr.checked_add(i as u64)?).ok()?;
            if count == -1 && v == 0 {
                ended = true;
                break;
            }
            bytes.push(v);
        }
    }
    if !ended {
        return None;
    }
    let value = if wide {
        String::from_utf16(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
        .ok()?
    } else {
        String::from_utf8(bytes).ok()?
    };
    let chars: Vec<_> = value.chars().collect();
    let lengths = chars
        .iter()
        .map(|c| if wide { c.len_utf16() } else { c.len_utf8() })
        .collect();
    Some(Text { chars, lengths })
}
fn read_dx(memory: &GuestMemory, ptr: u64, txt: &Text) -> Option<Vec<i32>> {
    let mut values = Vec::with_capacity(txt.chars.len());
    let mut index = 0usize;
    for &len in &txt.lengths {
        let mut value = 0i32;
        for _ in 0..len {
            value = value
                .checked_add(memory.read_u32(ptr.checked_add((index * 4) as u64)?).ok()? as i32)?;
            index += 1;
        }
        values.push(value);
    }
    Some(values)
}
fn write_i32(memory: &mut GuestMemory, ptr: u64, values: &[i32]) -> Option<()> {
    if ptr == 0 {
        return None;
    }
    memory
        .write_bytes(
            ptr,
            &values
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .ok()
}
fn read_rect(memory: &GuestMemory, ptr: u64) -> Option<Rect> {
    if ptr == 0 {
        return None;
    }
    let mut data = [0u8; 16];
    memory.read_bytes(ptr, &mut data).ok()?;
    Some(std::array::from_fn(|i| {
        i32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap())
    }))
}
fn scaled(value: f64) -> Option<i32> {
    (value.is_finite() && value >= f64::from(i32::MIN) && value <= f64::from(i32::MAX))
        .then(|| value.round() as i32)
}
struct Metrics {
    scale: f64,
    ascent: i32,
    descent: i32,
    leading: i32,
    height: i32,
}
fn metrics(font: &FontObject) -> Option<Metrics> {
    let m = font.face.metrics();
    let scale = font.size() / f64::from(m.units_per_em);
    if !scale.is_finite() || scale <= 0.0 || scale > 512.0 {
        return None;
    }
    let ascent = scaled(f64::from(m.ascent) * scale)?.max(0);
    let descent = scaled(-f64::from(m.descent) * scale)?.max(0);
    let leading = scaled(f64::from(m.line_gap) * scale)?.max(0);
    let height = ascent.checked_add(descent)?.max(1);
    Some(Metrics {
        scale,
        ascent,
        descent,
        leading,
        height,
    })
}
fn glyph_advance(font: &Font, m: &Metrics, c: char) -> Option<i32> {
    scaled(f64::from(font.glyph_metrics(font.glyph_index(c as u32)).advance_width) * m.scale)
}
fn advances(font: &Font, m: &Metrics, chars: &[char]) -> Option<Vec<i32>> {
    chars.iter().map(|&c| glyph_advance(font, m, c)).collect()
}
fn sum(values: &[i32]) -> Option<i32> {
    values.iter().try_fold(0i32, |s, &v| s.checked_add(v))
}
fn rect_device(g: &GdiState, dc: u64, [l, t, r, b]: Rect) -> Option<Region> {
    let state = &g.dc(dc)?.state;
    let a = state.point([l, t])?;
    let z = state.point([r, b])?;
    Region::rect([a[0], a[1], z[0], z[1]])
}
fn blend(dst: &mut Pixel, src: Pixel, coverage: u8) {
    let a = u32::from(coverage);
    for i in 0..3 {
        dst[i] = ((u32::from(src[i]) * a + u32::from(dst[i]) * (255 - a) + 127) / 255) as u8;
    }
    dst[3] = (a + (u32::from(dst[3]) * (255 - a) + 127) / 255) as u8;
}
fn solid(bitmap: &mut Bitmap, clip: &Region, region: &Region, color: Pixel) -> Option<()> {
    let r = region.combine(clip, Mode::And)?;
    for [l, t, right, b] in r.rectangles() {
        for y in t.max(0)..b.min(bitmap.height as i32) {
            for x in l.max(0)..right.min(bitmap.width as i32) {
                bitmap.pixels[y as usize * bitmap.width as usize + x as usize] = color;
            }
        }
    }
    Some(())
}
fn glyph_bounds(contours: &[Vec<Point>]) -> Option<Rect> {
    let mut l = f64::INFINITY;
    let mut t = f64::INFINITY;
    let mut r = f64::NEG_INFINITY;
    let mut b = f64::NEG_INFINITY;
    for p in contours.iter().flatten() {
        l = l.min(p.x);
        t = t.min(p.y);
        r = r.max(p.x);
        b = b.max(p.y);
    }
    if !l.is_finite() {
        return Some([0; 4]);
    }
    Some([
        scaled(l.floor())?,
        scaled(t.floor())?,
        scaled(r.ceil())?,
        scaled(b.ceil())?,
    ])
}
fn outline(font: &Font, glyph: u16, transform: impl Fn(Point) -> Point) -> Vec<Vec<Point>> {
    font.glyph_outline(glyph)
        .into_iter()
        .map(|c| c.into_iter().map(&transform).collect())
        .collect()
}
fn mask(contours: &[Vec<Point>], bounds: Rect) -> Option<xenora_render2d::raster::CoverageMask> {
    let [l, t, r, b] = bounds;
    let w = u32::try_from(r.checked_sub(l)?).ok()?;
    let h = u32::try_from(b.checked_sub(t)?).ok()?;
    if w > MAX_RASTER_DIMENSION
        || h > MAX_RASTER_DIMENSION
        || contours.iter().map(Vec::len).sum::<usize>() > MAX_FILL_EDGES
    {
        return None;
    }
    let shifted: Vec<Vec<Point>> = contours
        .iter()
        .map(|c| {
            c.iter()
                .map(|p| Point::new(p.x - f64::from(l), p.y - f64::from(t)))
                .collect()
        })
        .collect();
    Some(fill_coverage(&shifted, FillRule::Winding, w, h))
}
fn draw_glyph(
    bitmap: &mut Bitmap,
    clip: &Region,
    contours: &[Vec<Point>],
    color: Pixel,
    budget: &mut usize,
) -> Option<()> {
    let bounds = glyph_bounds(contours)?;
    let [l, t, r, b] = bounds;
    if l >= r || t >= b || !clip.intersects(bounds) {
        return Some(());
    }
    let area = (r.checked_sub(l)? as usize).checked_mul(b.checked_sub(t)? as usize)?;
    *budget = budget.checked_sub(area)?;
    let coverage = mask(contours, bounds)?;
    for y in t.max(0)..b.min(bitmap.height as i32) {
        for x in l.max(0)..r.min(bitmap.width as i32) {
            if clip.contains(x, y) {
                let a = coverage.at((x - l) as u32, (y - t) as u32);
                if a != 0 {
                    blend(
                        &mut bitmap.pixels[y as usize * bitmap.width as usize + x as usize],
                        color,
                        a,
                    );
                }
            }
        }
    }
    Some(())
}
#[allow(clippy::too_many_arguments)]
fn render_line(
    g: &GdiState,
    dc: u64,
    bitmap: &mut Bitmap,
    clip: &Region,
    font: &FontObject,
    m: &Metrics,
    chars: &[char],
    dx: &[i32],
    mnemonic: Option<&[bool]>,
    left: i32,
    baseline: i32,
    opaque: bool,
    budget: &mut usize,
) -> Option<()> {
    let state = &g.dc(dc)?.state;
    if opaque {
        let right = left.checked_add(sum(dx)?)?;
        let rect = rect_device(
            g,
            dc,
            [
                left,
                baseline.checked_sub(m.ascent)?,
                right,
                baseline.checked_add(m.descent)?,
            ],
        )?;
        solid(bitmap, clip, &rect, state.bk_color)?;
    }
    let origin = state.point([0, 0])?;
    let xunit = state.point([1024, 0])?;
    let yunit = state.point([0, 1024])?;
    let sx = (f64::from(xunit[0]) - f64::from(origin[0])) / 1024.0;
    let sy = (f64::from(yunit[1]) - f64::from(origin[1])) / 1024.0;
    if sx == 0.0 || sy == 0.0 {
        return None;
    }
    let mut x = left;
    for (index, (&c, &advance)) in chars.iter().zip(dx).enumerate() {
        let p = state.point([x, baseline])?;
        let glyph = font.face.glyph_index(c as u32);
        let contours = outline(&font.face, glyph, |v| {
            Point::new(
                f64::from(p[0]) + v.x * m.scale * sx,
                f64::from(p[1]) - v.y * m.scale * sy,
            )
        });
        draw_glyph(bitmap, clip, &contours, state.text_color, budget)?;
        let next = x.checked_add(advance)?;
        let thickness = (m.height / 16).max(1);
        if font.logfont[21] != 0 || mnemonic.is_some_and(|flags| flags[index]) {
            let top = baseline.checked_add(m.descent / 3)?;
            let region = rect_device(g, dc, [x, top, next, top.checked_add(thickness)?])?;
            solid(bitmap, clip, &region, state.text_color)?;
        }
        if font.logfont[22] != 0 {
            let top = baseline.checked_sub(m.ascent / 3)?;
            let region = rect_device(g, dc, [x, top, next, top.checked_add(thickness)?])?;
            solid(bitmap, clip, &region, state.text_color)?;
        }
        x = next;
    }
    Some(())
}
#[allow(clippy::too_many_arguments)]
fn text_out(
    g: &mut GdiState,
    memory: &mut GuestMemory,
    dc: u64,
    x: i32,
    y: i32,
    text: &Text,
    opts: u32,
    rect: Option<Rect>,
    dx: Option<Vec<i32>>,
) -> Option<u64> {
    if opts & !6 != 0 {
        return None;
    }
    let font = g.font(dc)?;
    let m = metrics(font)?;
    let dx = match dx {
        Some(values) => values,
        None => advances(&font.face, &m, &text.chars)?,
    };
    let width = sum(&dx)?;
    let state = &g.dc(dc)?.state;
    let align = state.text_align;
    if align & !31 != 0 {
        return None;
    }
    let [x, y] = if align & 1 != 0 {
        state.current
    } else {
        [x, y]
    };
    let left = match align & 6 {
        0 => x,
        2 => x.checked_sub(width)?,
        6 => x.checked_sub(width / 2)?,
        _ => return None,
    };
    let baseline = match align & 24 {
        0 => y.checked_add(m.ascent)?,
        8 => y.checked_sub(m.descent)?,
        24 => y,
        _ => return None,
    };
    let new_current = [x.checked_add(width)?, y];
    let mut bitmap = g.snapshot(dc, memory)?;
    let mut clip = g.clip(dc, &bitmap)?;
    if opts & 2 != 0 {
        solid(
            &mut bitmap,
            &clip,
            &rect_device(g, dc, rect?)?,
            state.bk_color,
        )?;
    }
    if opts & 4 != 0 {
        clip = clip.combine(&rect_device(g, dc, rect?)?, Mode::And)?;
    }
    let mut budget = MAX_GLYPH_AREA;
    render_line(
        g,
        dc,
        &mut bitmap,
        &clip,
        font,
        &m,
        &text.chars,
        &dx,
        None,
        left,
        baseline,
        state.bk_mode == 2 && opts & 2 == 0,
        &mut budget,
    )?;
    g.write_surface(dc, memory, bitmap)?;
    if align & 1 != 0 {
        g.dc_mut(dc)?.state.current = new_current;
    }
    Some(1)
}
fn text_metrics(font: &FontObject, wide: bool) -> Option<Vec<u8>> {
    let m = metrics(font)?;
    let metrics = font.face.metrics();
    let mut max = 0;
    let mut total = 0u64;
    for glyph in 0..font.face.glyph_count() {
        let width = font.face.glyph_metrics(glyph).advance_width;
        max = max.max(width);
        total += u64::from(width);
    }
    let average = scaled(total as f64 / f64::from(font.face.glyph_count().max(1)) * m.scale)?;
    let weight = i32::from_le_bytes(font.logfont[16..20].try_into().unwrap());
    let leading = (m.height - scaled(f64::from(metrics.units_per_em) * m.scale)?).max(0);
    let mut data = Vec::new();
    for n in [
        m.height,
        m.ascent,
        m.descent,
        leading,
        m.leading,
        average,
        scaled(f64::from(max) * m.scale)?,
        weight,
        0,
        96,
        96,
    ] {
        data.extend(n.to_le_bytes());
    }
    let range = (32u16..=126)
        .filter(|&v| font.face.glyph_index(u32::from(v)) != 0)
        .collect::<Vec<_>>();
    let characters = [
        range.first().copied().unwrap_or(0),
        range.last().copied().unwrap_or(0),
        b'?' as u16,
        b' ' as u16,
    ];
    for c in characters {
        if wide {
            data.extend(c.to_le_bytes());
        } else {
            data.push(c as u8);
        }
    }
    data.extend([
        font.logfont[20],
        font.logfont[21],
        font.logfont[22],
        0x07,
        font.logfont[23],
    ]);
    data.resize(if wide { 60 } else { 56 }, 0);
    Some(data)
}
fn fixed(memory: &GuestMemory, ptr: u64) -> Option<f64> {
    let fraction = memory.read_u16(ptr).ok()?;
    let integer = memory.read_u16(ptr.checked_add(2)?).ok()? as i16;
    Some(f64::from(integer) + f64::from(fraction) / 65536.0)
}
fn glyph_outline(g: &GdiState, memory: &mut GuestMemory, args: &[u64]) -> Option<u64> {
    let dc = args[0];
    let format = args[2] as u32;
    let kind = format & !0x80;
    if !matches!(kind, 0 | 1) || args[3] == 0 || args[6] == 0 {
        return None;
    }
    let font = g.font(dc)?;
    let m = metrics(font)?;
    let glyph = if format & 0x80 != 0 {
        u16::try_from(args[1]).ok()?
    } else {
        font.face.glyph_index(u32::try_from(args[1]).ok()?)
    };
    if glyph >= font.face.glyph_count() {
        return None;
    }
    let ptr = args[6];
    let a = fixed(memory, ptr)?;
    let b = fixed(memory, ptr.checked_add(4)?)?;
    let c = fixed(memory, ptr.checked_add(8)?)?;
    let d = fixed(memory, ptr.checked_add(12)?)?;
    let contours = outline(&font.face, glyph, |p| {
        Point::new(
            m.scale * (a * p.x + c * p.y),
            -m.scale * (b * p.x + d * p.y),
        )
    });
    let bounds = glyph_bounds(&contours)?;
    let [l, t, r, bottom] = bounds;
    let w = u32::try_from(r.checked_sub(l)?).ok()?;
    let h = u32::try_from(bottom.checked_sub(t)?).ok()?;
    let advance = f64::from(font.face.glyph_metrics(glyph).advance_width) * m.scale;
    let mut gm = Vec::new();
    gm.extend(w.to_le_bytes());
    gm.extend(h.to_le_bytes());
    gm.extend(l.to_le_bytes());
    gm.extend(t.checked_neg()?.to_le_bytes());
    gm.extend(i16::try_from(scaled(advance * a)?).ok()?.to_le_bytes());
    gm.extend(i16::try_from(scaled(advance * b)?).ok()?.to_le_bytes());
    let required = if kind == 1 {
        (w as usize)
            .div_ceil(32)
            .checked_mul(4)?
            .checked_mul(h as usize)?
    } else {
        0
    };
    if required > MAX_GLYPH_AREA
        || (kind == 1 && (w > MAX_RASTER_DIMENSION || h > MAX_RASTER_DIMENSION))
    {
        return None;
    }
    memory.check_write(args[3], gm.len()).ok()?;
    if kind == 1 && args[4] != 0 && args[5] != 0 {
        if args[4] < required as u64 {
            return None;
        }
        memory.check_write(args[5], required).ok()?;
        let coverage = mask(&contours, bounds)?;
        let stride = (w as usize).div_ceil(32) * 4;
        let mut packed = vec![0u8; required];
        for y in 0..h {
            for x in 0..w {
                if coverage.at(x, y) >= 128 {
                    packed[y as usize * stride + x as usize / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        memory.write_bytes(args[5], &packed).ok()?;
    }
    memory.write_bytes(args[3], &gm).ok()?;
    Some(required as u64)
}
fn draw_text(g: &mut GdiState, memory: &mut GuestMemory, args: &[u64], wide: bool) -> Option<u64> {
    let dc = args[0];
    let flags = args[4] as u32;
    // Left/center/right, top/vcenter/bottom, word break, single line, no clip,
    // external leading, calc rect, no/hide prefix. Other flags fail explicitly.
    if flags & !(3 | 4 | 8 | 16 | 32 | 256 | 512 | 1024 | 2048 | 0x100000) != 0
        || flags & 3 == 3
        || flags & 12 == 12
    {
        return None;
    }
    let input = text(memory, args[1], args[2] as i32, wide, true)?;
    let [l, t, r, b] = read_rect(memory, args[3])?;
    let limit = r.checked_sub(l)?;
    let font = g.font(dc)?;
    let m = metrics(font)?;
    let line_height = m
        .height
        .checked_add(if flags & 512 != 0 { m.leading } else { 0 })?;
    let mut lines: Vec<Vec<(char, bool)>> = vec![Vec::new()];
    let mut pending_prefix = false;
    for c in input.chars {
        if flags & 2048 == 0 && c == '&' && !pending_prefix {
            pending_prefix = true;
            continue;
        }
        let underline = pending_prefix && c != '&' && flags & 0x100000 == 0;
        pending_prefix = false;
        match c {
            '\r' => {}
            '\n' if flags & 32 == 0 => lines.push(Vec::new()),
            '\n' => lines.last_mut()?.push((' ', false)),
            _ => lines.last_mut()?.push((c, underline)),
        }
    }
    if flags & 16 != 0 && flags & 32 == 0 && limit > 0 {
        let mut wrapped = Vec::new();
        for line in lines {
            let mut current = Vec::new();
            let mut width = 0i32;
            for c in line {
                let advance = glyph_advance(&font.face, &m, c.0)?;
                if !current.is_empty() && width.checked_add(advance)? > limit {
                    if let Some(split) = current.iter().rposition(|&ch: &(char, bool)| ch.0 == ' ')
                    {
                        let mut tail = current.split_off(split + 1);
                        current.pop();
                        wrapped.push(current);
                        width = tail.iter().try_fold(0i32, |width, &(ch, _)| {
                            width.checked_add(glyph_advance(&font.face, &m, ch)?)
                        })?;
                        current = std::mem::take(&mut tail);
                    } else {
                        wrapped.push(std::mem::take(&mut current));
                        width = 0;
                    }
                }
                width = width.checked_add(advance)?;
                current.push(c);
            }
            wrapped.push(current);
        }
        lines = wrapped;
    }
    let widths: Vec<Vec<i32>> = lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|&(ch, _)| glyph_advance(&font.face, &m, ch))
                .collect()
        })
        .collect::<Option<_>>()?;
    let totals: Vec<i32> = widths.iter().map(|line| sum(line)).collect::<Option<_>>()?;
    let max = totals.iter().copied().max().unwrap_or(0);
    let height = line_height.checked_mul(i32::try_from(lines.len()).ok()?)?;
    if flags & 1024 != 0 {
        write_i32(
            memory,
            args[3],
            &[l, t, l.checked_add(max)?, t.checked_add(height)?],
        )?;
        return Some(height as u64);
    }
    let mut bitmap = g.snapshot(dc, memory)?;
    let mut clip = g.clip(dc, &bitmap)?;
    if flags & 256 == 0 {
        clip = clip.combine(&rect_device(g, dc, [l, t, r, b])?, Mode::And)?;
    }
    let top = if flags & 32 != 0 && flags & 4 != 0 {
        t.checked_add(b.checked_sub(t)?.checked_sub(height)? / 2)?
    } else if flags & 32 != 0 && flags & 8 != 0 {
        b.checked_sub(height)?
    } else {
        t
    };
    let mut budget = MAX_GLYPH_AREA;
    let state = &g.dc(dc)?.state;
    for (index, (line, dx)) in lines.iter().zip(&widths).enumerate() {
        let left = match flags & 3 {
            1 => l.checked_add((limit.checked_sub(totals[index])?) / 2)?,
            2 => r.checked_sub(totals[index])?,
            _ => l,
        };
        let baseline = top
            .checked_add(line_height.checked_mul(index as i32)?)?
            .checked_add(m.ascent)?;
        let (chars, mnemonics): (Vec<_>, Vec<_>) = line.iter().copied().unzip();
        render_line(
            g,
            dc,
            &mut bitmap,
            &clip,
            font,
            &m,
            &chars,
            dx,
            Some(&mnemonics),
            left,
            baseline,
            state.bk_mode == 2,
            &mut budget,
        )?;
    }
    g.write_surface(dc, memory, bitmap)?;
    Some(height as u64)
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
        TextOutW | TextOutA => {
            let txt = text(
                memory,
                args[3],
                args[4] as i32,
                matches!(op, TextOutW),
                false,
            )?;
            text_out(
                g,
                memory,
                dc,
                args[1] as i32,
                args[2] as i32,
                &txt,
                0,
                None,
                None,
            )
        }
        ExtTextOutW | ExtTextOutA => {
            let opts = args[3] as u32;
            let rect = if opts & 6 != 0 {
                Some(read_rect(memory, args[4])?)
            } else {
                None
            };
            let txt = text(
                memory,
                args[5],
                args[6] as i32,
                matches!(op, ExtTextOutW),
                false,
            )?;
            let dx = if args[7] != 0 {
                Some(read_dx(memory, args[7], &txt)?)
            } else {
                None
            };
            text_out(
                g,
                memory,
                dc,
                args[1] as i32,
                args[2] as i32,
                &txt,
                opts,
                rect,
                dx,
            )
        }
        GetTextMetricsW | GetTextMetricsA => {
            if args[1] == 0 {
                return None;
            }
            let data = text_metrics(g.font(dc)?, matches!(op, GetTextMetricsW))?;
            memory.write_bytes(args[1], &data).ok()?;
            Some(1)
        }
        GetTextExtentPoint32W | GetTextExtentPoint32A => {
            let txt = text(
                memory,
                args[1],
                args[2] as i32,
                matches!(op, GetTextExtentPoint32W),
                false,
            )?;
            let f = g.font(dc)?;
            let m = metrics(f)?;
            let w = sum(&advances(&f.face, &m, &txt.chars)?)?;
            write_i32(memory, args[3], &[w, m.height])?;
            Some(1)
        }
        GetGlyphOutlineW => glyph_outline(g, memory, args),
        DrawTextW | DrawTextA => draw_text(g, memory, args, matches!(op, DrawTextW)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn synthetic_design_metrics_and_abi() {
        let face = Arc::new(
            Font::parse(include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../fixtures/fonts/xenora-synth.ttf"
            )))
            .unwrap(),
        );
        let mut logfont = [0u8; 92];
        logfont[..4].copy_from_slice(&(-20i32).to_le_bytes());
        logfont[16..20].copy_from_slice(&400i32.to_le_bytes());
        let font = FontObject { logfont, face };
        let m = metrics(&font).unwrap();
        // Source fixture design: units/em 1000, ascent 800, descent -200, gap 200.
        assert_eq!((m.height, m.ascent, m.descent, m.leading), (20, 16, 4, 4));
        for (wide, size) in [(true, 60), (false, 56)] {
            let bytes = text_metrics(&font, wide).unwrap();
            assert_eq!(bytes.len(), size);
            assert_eq!(&bytes[..4], &20i32.to_le_bytes());
            assert_eq!(&bytes[28..32], &400i32.to_le_bytes());
        }
    }
}
