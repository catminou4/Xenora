// SPDX-License-Identifier: GPL-3.0-or-later
//! BMP/DIB parsing based on the public Microsoft BITMAPINFOHEADER,
//! BITMAPV4HEADER, BITMAPV5HEADER and bitmap compression contracts.

use crate::{Error, Image, checked_rgba_len, zeroed};

fn bytes<const N: usize>(input: &[u8], offset: usize) -> Result<[u8; N], Error> {
    input
        .get(offset..)
        .and_then(|tail| tail.get(..N))
        .ok_or(Error::Truncated)
        .map(|value| value.try_into().unwrap())
}

fn u16_at(input: &[u8], offset: usize) -> Result<u16, Error> {
    Ok(u16::from_le_bytes(bytes(input, offset)?))
}

fn u32_at(input: &[u8], offset: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(bytes(input, offset)?))
}

fn i32_at(input: &[u8], offset: usize) -> Result<i32, Error> {
    Ok(i32::from_le_bytes(bytes(input, offset)?))
}

#[derive(Clone, Copy)]
struct Channel {
    mask: u32,
    shift: u32,
    max: u32,
}

impl Channel {
    fn from_mask(mask: u32, depth: u16) -> Result<Self, Error> {
        if mask == 0 {
            return Ok(Self {
                mask: 0,
                shift: 0,
                max: 0,
            });
        }
        let shift = mask.trailing_zeros();
        let max = mask >> shift;
        if (depth < 32 && mask >> depth != 0) || max & max.wrapping_add(1) != 0 {
            return Err(Error::Invalid("noncontiguous or out-of-range BMP mask"));
        }
        Ok(Self { mask, shift, max })
    }

    fn extract(self, value: u32, absent: u8) -> u8 {
        if self.mask == 0 {
            return absent;
        }
        let sample = u64::from((value & self.mask) >> self.shift);
        ((sample * 255 + u64::from(self.max) / 2) / u64::from(self.max)) as u8
    }
}

fn masks(
    dib: &[u8],
    header: usize,
    depth: u16,
    compression: u32,
) -> Result<([Channel; 4], usize), Error> {
    let count = if header >= 108 || compression == 6 {
        4
    } else {
        3
    };
    let mut raw = [0; 4];
    for (i, mask) in raw.iter_mut().take(count).enumerate() {
        *mask = u32_at(dib, 40 + i * 4)?;
    }
    if raw[..3].contains(&0) || (compression == 6 && raw[3] == 0) {
        return Err(Error::Invalid("missing BMP mask"));
    }
    let mut covered = 0;
    let mut channels = [Channel {
        mask: 0,
        shift: 0,
        max: 0,
    }; 4];
    for (channel, mask) in channels.iter_mut().zip(raw) {
        if covered & mask != 0 {
            return Err(Error::Invalid("overlapping BMP masks"));
        }
        *channel = Channel::from_mask(mask, depth)?;
        covered |= mask;
    }
    Ok((
        channels,
        if header == 40 {
            header + count * 4
        } else {
            header
        },
    ))
}

fn color(palette: &[[u8; 4]], index: u8) -> Result<[u8; 4], Error> {
    palette
        .get(usize::from(index))
        .copied()
        .ok_or(Error::Invalid("BMP palette index"))
}

fn rle8(
    input: &[u8],
    width: usize,
    height: usize,
    palette: &[[u8; 4]],
    rgba: &mut [u8],
) -> Result<(), Error> {
    let background = color(palette, 0)?;
    for pixel in rgba.as_chunks_mut::<4>().0.iter_mut() {
        pixel.copy_from_slice(&background);
    }
    let mut tail = input;
    let (mut x, mut y) = (0usize, 0usize);
    loop {
        let [count, value] = bytes(tail, 0)?;
        tail = &tail[2..];
        match (count, value) {
            (0, 0) => {
                if y >= height {
                    return Err(Error::Invalid("BMP RLE row"));
                }
                x = 0;
                y += 1;
            }
            (0, 1) => return Ok(()),
            (0, 2) => {
                let [dx, dy] = bytes(tail, 0)?;
                tail = &tail[2..];
                x += usize::from(dx);
                y += usize::from(dy);
                if x > width || y >= height {
                    return Err(Error::Invalid("BMP RLE delta"));
                }
            }
            (0, n) => {
                let count = usize::from(n);
                if y >= height || x + count > width {
                    return Err(Error::Invalid("BMP RLE absolute run"));
                }
                let (data, rest) = tail
                    .split_at_checked(count + count % 2)
                    .ok_or(Error::Truncated)?;
                tail = rest;
                let start = ((height - 1 - y) * width + x) * 4;
                for (pixel, index) in rgba[start..start + count * 4]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(data.iter().copied())
                {
                    pixel.copy_from_slice(&color(palette, index)?);
                }
                x += count;
            }
            (n, index) => {
                let count = usize::from(n);
                if y >= height || x + count > width {
                    return Err(Error::Invalid("BMP RLE run"));
                }
                let pixel = color(palette, index)?;
                let start = ((height - 1 - y) * width + x) * 4;
                for output in rgba[start..start + count * 4]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                {
                    output.copy_from_slice(&pixel);
                }
                x += count;
            }
        }
    }
}

pub(crate) fn decode(input: &[u8]) -> Result<Image, Error> {
    let (dib, file_offset) = if input.starts_with(b"BM") {
        let size = u32_at(input, 2)? as usize;
        let offset = u32_at(input, 10)? as usize;
        if size < 14 || offset < 14 || offset > size {
            return Err(Error::Invalid("BMP file header"));
        }
        let data = input.get(14..size).ok_or(Error::Truncated)?;
        (data, Some(offset - 14))
    } else {
        (input, None)
    };
    let header = u32_at(dib, 0)? as usize;
    if !matches!(header, 40 | 108 | 124) {
        return Err(Error::Unsupported("BMP DIB header"));
    }
    if dib.len() < header {
        return Err(Error::Truncated);
    }
    let w = i32_at(dib, 4)?;
    let h = i32_at(dib, 8)?;
    if w <= 0 || h == 0 || u16_at(dib, 12)? != 1 {
        return Err(Error::Invalid("BMP dimensions or planes"));
    }
    let width = w as u32;
    let height = h.unsigned_abs();
    let rgba_len = checked_rgba_len(width, height)?;
    let (w, rows) = (width as usize, height as usize);
    let depth = u16_at(dib, 14)?;
    let compression = u32_at(dib, 16)?;
    let image_size = u32_at(dib, 20)? as usize;
    let colors = u32_at(dib, 32)? as usize;
    if !matches!(
        (compression, depth),
        (0, 1 | 4 | 8 | 16 | 24 | 32) | (1, 8) | (3 | 6, 16 | 32)
    ) {
        return Err(Error::Unsupported("BMP compression/depth"));
    }
    if h < 0 && compression == 1 {
        return Err(Error::Invalid("top-down RLE BMP"));
    }
    let (channels, palette_start) = if matches!(compression, 3 | 6) {
        let (channels, offset) = masks(dib, header, depth, compression)?;
        (Some(channels), offset)
    } else if depth == 16 {
        let channels =
            [0x7c00, 0x03e0, 0x001f, 0].map(|mask| Channel::from_mask(mask, 16).unwrap());
        (Some(channels), header)
    } else {
        (None, header)
    };
    let max_palette = if depth <= 8 { 1usize << depth } else { 0 };
    let palette_count = if depth <= 8 && colors == 0 {
        max_palette
    } else {
        colors
    };
    if (depth <= 8 && palette_count > max_palette) || palette_count > 256 {
        return Err(Error::Invalid("BMP palette count"));
    }
    let palette_end = palette_start + palette_count * 4;
    let offset = file_offset.unwrap_or(palette_end);
    if offset < palette_end {
        return Err(Error::Invalid("BMP pixel offset"));
    }
    let palette = dib
        .get(palette_start..palette_end)
        .ok_or(Error::Truncated)?
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| [px[2], px[1], px[0], 255])
        .collect::<Vec<_>>();
    let pixels = dib.get(offset..).ok_or(Error::Truncated)?;
    let mut rgba = zeroed(rgba_len)?;
    if compression == 1 {
        let data = if image_size != 0 {
            pixels.get(..image_size).ok_or(Error::Truncated)?
        } else {
            pixels
        };
        rle8(data, w, rows, &palette, &mut rgba)?;
    } else {
        let row_stride = (w * usize::from(depth)).div_ceil(32) * 4;
        let required = row_stride * rows;
        if image_size != 0 && image_size < required {
            return Err(Error::Invalid("BMP image size"));
        }
        let data = pixels.get(..required).ok_or(Error::Truncated)?;
        for (source_y, row) in data.chunks_exact(row_stride).enumerate() {
            let y = if h < 0 { source_y } else { rows - 1 - source_y };
            let output = &mut rgba[y * w * 4..(y + 1) * w * 4];
            for (x, target) in output.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let pixel = if let Some(channels) = channels {
                    let value = if depth == 16 {
                        u32::from(u16_at(row, x * 2)?)
                    } else {
                        u32_at(row, x * 4)?
                    };
                    std::array::from_fn(|i| {
                        channels[i].extract(value, if i == 3 { 255 } else { 0 })
                    })
                } else {
                    match depth {
                        1 => color(&palette, (row[x / 8] >> (7 - x % 8)) & 1)?,
                        4 => color(&palette, (row[x / 2] >> (4 * (1 - x % 2))) & 15)?,
                        8 => color(&palette, row[x])?,
                        24 => [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255],
                        32 => [row[x * 4 + 2], row[x * 4 + 1], row[x * 4], 255],
                        _ => return Err(Error::Unsupported("BMP depth")),
                    }
                };
                target.copy_from_slice(&pixel);
            }
        }
    }
    Ok(Image {
        width,
        height,
        rgba,
    })
}

pub(crate) fn encode(image: &Image, alpha: bool, top_down: bool) -> Result<Vec<u8>, Error> {
    let header = if alpha { 108 } else { 40 };
    let bytes_per_pixel = if alpha { 4 } else { 3 };
    let offset = 14 + header;
    let stride = (image.width as usize * bytes_per_pixel).next_multiple_of(4);
    let image_size = stride * image.height as usize;
    let mut output = zeroed(offset + image_size)?;
    output[..2].copy_from_slice(b"BM");
    let length = output.len() as u32;
    let height = if top_down {
        -(image.height as i32)
    } else {
        image.height as i32
    };
    for (at, value) in [
        (2, length),
        (10, offset as u32),
        (14, header as u32),
        (18, image.width),
        (22, height as u32),
        (30, if alpha { 3 } else { 0 }),
        (34, image_size as u32),
    ] {
        output[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    if alpha {
        for (at, value) in [
            (54, 0x00ff0000u32),
            (58, 0x0000ff00),
            (62, 0x000000ff),
            (66, 0xff000000),
            (70, 0x73524742),
        ] {
            output[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    output[26..28].copy_from_slice(&1u16.to_le_bytes());
    output[28..30].copy_from_slice(&((bytes_per_pixel * 8) as u16).to_le_bytes());
    for (y, row) in image
        .rgba
        .chunks_exact(image.width as usize * 4)
        .enumerate()
    {
        let target_y = if top_down {
            y
        } else {
            image.height as usize - 1 - y
        };
        let target = &mut output[offset + target_y * stride..offset + (target_y + 1) * stride];
        for (p, q) in row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(target.chunks_exact_mut(bytes_per_pixel))
        {
            q.copy_from_slice(&[p[2], p[1], p[0], p[3]][..bytes_per_pixel]);
        }
    }
    Ok(output)
}
