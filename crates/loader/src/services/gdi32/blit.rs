// SPDX-License-Identifier: GPL-3.0-or-later
//! Raster operations from the public BitBlt, StretchBlt and AlphaBlend contracts.
use super::bitmap::{Bitmap, Pixel};

#[derive(Clone, Copy, Debug)]
pub(super) struct BlitRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum BlitMode {
    Rop(u32),
    Transparent(Pixel),
    Alpha { constant: u8, source_alpha: bool },
}

pub(super) fn valid_rop(rop: u32) -> bool {
    matches!(
        rop,
        0x00000042
            | 0x00ff0062
            | 0x00cc0020
            | 0x00ee0086
            | 0x008800c6
            | 0x00660046
            | 0x00440328
            | 0x00330008
            | 0x001100a6
            | 0x00c000ca
            | 0x00bb0226
            | 0x00f00021
            | 0x005a0049
            | 0x00fb0a09
            | 0x00550009
    )
}

pub(super) fn needs_source(rop: u32) -> bool {
    !matches!(
        rop,
        0x00000042 | 0x00ff0062 | 0x00f00021 | 0x005a0049 | 0x00550009
    )
}

fn rop_channel(rop: u32, s: u8, d: u8, p: u8) -> u8 {
    match rop {
        0x00000042 => 0,
        0x00ff0062 => 255,
        0x00cc0020 => s,
        0x00ee0086 => s | d,
        0x008800c6 => s & d,
        0x00660046 => s ^ d,
        0x00440328 => s & !d,
        0x00330008 => !s,
        0x001100a6 => !(s | d),
        0x00c000ca => s & p,
        0x00bb0226 => !s | d,
        0x00f00021 => p,
        0x005a0049 => p ^ d,
        0x00fb0a09 => p | !s | d,
        0x00550009 => !d,
        _ => unreachable!("validated ROP"),
    }
}

fn mul(a: u8, b: u8) -> u8 {
    ((a as u32 * b as u32 + 127) / 255) as u8
}

fn blend(s: Pixel, d: Pixel, constant: u8, source_alpha: bool) -> Pixel {
    let a = if source_alpha {
        mul(s[3], constant)
    } else {
        constant
    };
    let mut out = [0; 4];
    for c in 0..3 {
        out[c] = mul(s[c], constant).saturating_add(mul(d[c], 255 - a));
    }
    out[3] = a.saturating_add(mul(d[3], 255 - a));
    out
}

fn axis_start(origin: i32, size: i32) -> i64 {
    i64::from(origin) + i64::from(size.min(0))
}

fn source_axis(relative: i64, d_extent: i64, s_extent: i64, flip: bool) -> i64 {
    let position = relative * s_extent / d_extent;
    if flip {
        s_extent - 1 - position
    } else {
        position
    }
}

fn sample(bitmap: &Bitmap, x: i64, y: i64) -> Option<Pixel> {
    if x < 0 || y < 0 || x >= i64::from(bitmap.width) || y >= i64::from(bitmap.height) {
        return None;
    }
    bitmap
        .pixels
        .get(y as usize * bitmap.width as usize + x as usize)
        .copied()
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    dest: &mut Bitmap,
    src: Option<&Bitmap>,
    dst: BlitRect,
    source: BlitRect,
    mode: BlitMode,
    pattern: Pixel,
    stretch: bool,
    clip: impl Fn(i32, i32) -> bool,
) -> Option<()> {
    draw_with_filter(dest, src, dst, source, mode, pattern, stretch, false, clip)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_with_filter(
    dest: &mut Bitmap,
    src: Option<&Bitmap>,
    dst: BlitRect,
    source: BlitRect,
    mode: BlitMode,
    pattern: Pixel,
    stretch: bool,
    box_filter: bool,
    clip: impl Fn(i32, i32) -> bool,
) -> Option<()> {
    draw_pattern(
        dest,
        src,
        dst,
        source,
        mode,
        |_, _| Some(pattern),
        stretch,
        box_filter,
        clip,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_pattern(
    dest: &mut Bitmap,
    src: Option<&Bitmap>,
    dst: BlitRect,
    source: BlitRect,
    mode: BlitMode,
    pattern: impl Fn(i32, i32) -> Option<Pixel>,
    stretch: bool,
    box_filter: bool,
    clip: impl Fn(i32, i32) -> bool,
) -> Option<()> {
    let uses_source = match mode {
        BlitMode::Rop(rop) if valid_rop(rop) => needs_source(rop),
        BlitMode::Rop(_) => return None,
        _ => true,
    };
    if uses_source && src.is_none() {
        return None;
    }
    if matches!(mode, BlitMode::Alpha { .. } | BlitMode::Transparent(_))
        && (dst.width < 0 || dst.height < 0 || source.width < 0 || source.height < 0)
    {
        return None;
    }
    let dw = i64::from(dst.width).abs();
    let dh = i64::from(dst.height).abs();
    let sw = i64::from(source.width).abs();
    let sh = i64::from(source.height).abs();
    if dw == 0 || dh == 0 || uses_source && (sw == 0 || sh == 0) {
        return Some(());
    }
    if uses_source && !stretch && (dw != sw || dh != sh) {
        return None;
    }
    let dx = axis_start(dst.x, dst.width);
    let dy = axis_start(dst.y, dst.height);
    let sx = axis_start(source.x, source.width);
    let sy = axis_start(source.y, source.height);
    let flip_x = dst.width.signum() != source.width.signum();
    let flip_y = dst.height.signum() != source.height.signum();
    if matches!(mode, BlitMode::Alpha { .. }) {
        let src = src?;
        if matches!(
            mode,
            BlitMode::Alpha {
                source_alpha: true,
                ..
            }
        ) && src.bpp != 32
        {
            return None;
        }
        if sx < 0 || sy < 0 || sx + sw > i64::from(src.width) || sy + sh > i64::from(src.height) {
            return None;
        }
    }
    let x_start = dx.max(0);
    let y_start = dy.max(0);
    let x_end = (dx + dw).min(i64::from(dest.width));
    let y_end = (dy + dh).min(i64::from(dest.height));
    for y in y_start..y_end {
        for x in x_start..x_end {
            if !clip(x as i32, y as i32) {
                continue;
            }
            let s = if uses_source {
                let src = src?;
                let xx = source_axis(x - dx, dw, sw, flip_x);
                let yy = source_axis(y - dy, dh, sh, flip_y);
                let sampled = if box_filter && (sw > dw || sh > dh) {
                    box_sample(src, sx, sy, sw, sh, dw, dh, x - dx, y - dy, flip_x, flip_y)
                } else {
                    sample(src, sx + xx, sy + yy)
                };
                let Some(s) = sampled else {
                    continue;
                };
                s
            } else {
                [0; 4]
            };
            let index = y as usize * dest.width as usize + x as usize;
            let d = dest.pixels[index];
            dest.pixels[index] = match mode {
                BlitMode::Rop(rop) => {
                    let pattern =
                        if matches!(rop, 0x00c000ca | 0x00f00021 | 0x005a0049 | 0x00fb0a09) {
                            let Some(pixel) = pattern(x as i32, y as i32) else {
                                continue;
                            };
                            pixel
                        } else {
                            [0; 4]
                        };
                    let mut out = [0; 4];
                    for c in 0..4 {
                        out[c] = rop_channel(rop, s[c], d[c], pattern[c]);
                    }
                    if dest.bpp != 32 {
                        out[3] = 255;
                    }
                    out
                }
                BlitMode::Transparent(key) => {
                    if s[..3] == key[..3] {
                        continue;
                    }
                    s
                }
                BlitMode::Alpha {
                    constant,
                    source_alpha,
                } => blend(s, d, constant, source_alpha),
            };
        }
    }
    Some(())
}

#[allow(clippy::too_many_arguments)]
fn box_sample(
    src: &Bitmap,
    sx: i64,
    sy: i64,
    sw: i64,
    sh: i64,
    dw: i64,
    dh: i64,
    x: i64,
    y: i64,
    flip_x: bool,
    flip_y: bool,
) -> Option<Pixel> {
    let range = |position: i64, d: i64, s: i64, flip: bool| {
        let position = if flip { d - 1 - position } else { position };
        (position * s / d, ((position + 1) * s + d - 1) / d)
    };
    let (x0, x1) = range(x, dw, sw, flip_x);
    let (y0, y1) = range(y, dh, sh, flip_y);
    // Clip to the source surface before traversing the footprint.
    let mut sum = [0u64; 4];
    let mut count = 0u64;
    for yy in (sy + y0).max(0)..(sy + y1).min(i64::from(src.height)) {
        for xx in (sx + x0).max(0)..(sx + x1).min(i64::from(src.width)) {
            let p = sample(src, xx, yy)?;
            for c in 0..4 {
                sum[c] += u64::from(p[c]);
            }
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    Some(sum.map(|value| ((value + count / 2) / count) as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_raster_operations() {
        let s = 0x3c;
        let d = 0x55;
        let p = 0xaa;
        for (rop, expected) in [
            (0x00000042, 0x00),
            (0x00ff0062, 0xff),
            (0x00cc0020, 0x3c),
            (0x00ee0086, 0x7d),
            (0x008800c6, 0x14),
            (0x00660046, 0x69),
            (0x00440328, 0x28),
            (0x00330008, 0xc3),
            (0x001100a6, 0x82),
            (0x00c000ca, 0x28),
            (0x00bb0226, 0xd7),
            (0x00f00021, 0xaa),
            (0x005a0049, 0xff),
            (0x00fb0a09, 0xff),
            (0x00550009, 0xaa),
        ] {
            assert!(valid_rop(rop));
            assert_eq!(rop_channel(rop, s, d, p), expected, "ROP {rop:X}");
        }
        assert!(!valid_rop(0x00cc0000));
    }

    #[test]
    fn negative_source_width_mirrors() {
        let mut source = Bitmap::new(2, 1, 32).unwrap();
        source.pixels = vec![[255, 0, 0, 255], [0, 255, 0, 255]];
        let mut dest = Bitmap::new(2, 1, 32).unwrap();
        draw(
            &mut dest,
            Some(&source),
            BlitRect {
                x: 0,
                y: 0,
                width: 2,
                height: 1,
            },
            BlitRect {
                x: 2,
                y: 0,
                width: -2,
                height: 1,
            },
            BlitMode::Rop(0x00cc0020),
            [0; 4],
            true,
            |_, _| true,
        )
        .unwrap();
        assert_eq!(dest.pixels, [[0, 255, 0, 255], [255, 0, 0, 255]]);
    }

    #[test]
    fn alpha_is_premultiplied_source_over() {
        assert_eq!(
            blend([128, 0, 0, 128], [0, 0, 255, 255], 255, true),
            [128, 0, 127, 255]
        );
        assert_eq!(
            blend([255, 0, 0, 255], [0, 0, 255, 255], 128, false),
            [128, 0, 127, 255]
        );
        assert_eq!(
            blend([128, 0, 0, 128], [0, 0, 255, 255], 0, true),
            [0, 0, 255, 255]
        );
    }
}
