// SPDX-License-Identifier: GPL-3.0-or-later
//! Packed DIB scanlines, from the public BITMAPINFOHEADER and Bitmap Compression contracts.
use crate::memory::GuestMemory;

pub(super) type Pixel = [u8; 4];
const MAX_PIXELS: usize = 16 * 1024 * 1024;
const MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct DibInfo {
    pub width: u32,
    pub height: u32,
    pub bpp: u16,
    pub top_down: bool,
    pub stride: usize,
    pub compression: u32,
    pub image_size: usize,
    pub palette: Vec<Pixel>,
    pub masks: [u32; 3],
}

#[derive(Clone, Debug)]
pub(super) struct MappedBits {
    pub address: u64,
    pub info: DibInfo,
}

#[derive(Clone, Debug)]
pub(super) struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Pixel>,
    pub mapped: Option<MappedBits>,
    pub bpp: u16,
}

fn pixel_count(width: u32, height: u32) -> Option<usize> {
    let n = (width as usize).checked_mul(height as usize)?;
    (n > 0 && n <= MAX_PIXELS).then_some(n)
}

fn stride(width: u32, bpp: u16, alignment: usize) -> Option<usize> {
    let bits = (width as usize).checked_mul(bpp as usize)?;
    Some(bits.div_ceil(alignment * 8) * alignment)
}

fn masks_valid(masks: [u32; 3], bpp: u16) -> bool {
    let all = masks[0] | masks[1] | masks[2];
    (bpp == 32 || all < (1 << bpp))
        && masks[0] & masks[1] == 0
        && masks[0] & masks[2] == 0
        && masks[1] & masks[2] == 0
        && masks.into_iter().all(|mask| {
            if mask == 0 {
                return false;
            }
            let shifted = mask >> mask.trailing_zeros();
            shifted & shifted.wrapping_add(1) == 0
        })
}

fn channel(value: u32, mask: u32) -> u8 {
    let shift = mask.trailing_zeros();
    let max = (mask >> shift) as u64;
    let raw = ((value & mask) >> shift) as u64;
    ((raw * 255 + max / 2) / max) as u8
}

fn packed_channel(value: u8, mask: u32) -> u32 {
    let shift = mask.trailing_zeros();
    let max = (mask >> shift) as u64;
    (((value as u64 * max + 127) / 255) as u32) << shift
}

impl DibInfo {
    pub fn read(memory: &GuestMemory, address: u64, usage: u32) -> Option<Self> {
        if usage != 0 || address == 0 {
            return None;
        }
        let u32_at = |offset| memory.read_u32(address.checked_add(offset)?).ok();
        let u16_at = |offset| memory.read_u16(address.checked_add(offset)?).ok();
        let size = u32_at(0)?;
        if !matches!(size, 40 | 108 | 124) || u16_at(12)? != 1 {
            return None;
        }
        let width = u32_at(4)? as i32;
        let signed_height = u32_at(8)? as i32;
        let height = signed_height.checked_abs()? as u32;
        let width = u32::try_from(width).ok()?;
        pixel_count(width, height)?;
        let bpp = u16_at(14)?;
        let compression = u32_at(16)?;
        match (compression, bpp) {
            (0, 1 | 4 | 8 | 16 | 24 | 32) | (3, 16 | 32) => {}
            (1, 8) if signed_height > 0 => {}
            _ => return None,
        }
        let stride = stride(width, bpp, 4)?;
        let raw_size = stride.checked_mul(height as usize)?;
        let image_size = if compression == 1 {
            let length = u32_at(20)? as usize;
            if length == 0 {
                return None;
            }
            length
        } else {
            raw_size
        };
        if image_size > MAX_BYTES {
            return None;
        }
        let masks = if compression == 3 {
            let masks = [u32_at(40)?, u32_at(44)?, u32_at(48)?];
            if !masks_valid(masks, bpp) {
                return None;
            }
            masks
        } else if bpp == 16 {
            [0x7c00, 0x03e0, 0x001f]
        } else {
            [0xff0000, 0xff00, 0xff]
        };
        let mut palette = Vec::new();
        if bpp <= 8 {
            let used = u32_at(32)? as usize;
            let max = 1usize << bpp;
            let count = if used == 0 { max } else { used };
            if count > max {
                return None;
            }
            for index in 0..count {
                let entry = u32_at(size as u64 + index as u64 * 4)?.to_le_bytes();
                palette.push([entry[2], entry[1], entry[0], 255]);
            }
        }
        Some(Self {
            width,
            height,
            bpp,
            top_down: signed_height < 0,
            stride,
            compression,
            image_size,
            palette,
            masks,
        })
    }

    pub fn decode(&self, bytes: &[u8]) -> Option<Bitmap> {
        let mut bitmap = Bitmap::new(self.width, self.height, self.bpp)?;
        if self.compression == 1 {
            self.decode_rle8(bytes, &mut bitmap)?;
            return Some(bitmap);
        }
        let width = self.width as usize;
        let height = self.height as usize;
        for y in 0..height {
            let row_index = if self.top_down { y } else { height - 1 - y };
            let start = row_index.checked_mul(self.stride)?;
            let row = bytes.get(start..start.checked_add(self.stride)?)?;
            for x in 0..width {
                bitmap.pixels[y * width + x] = match self.bpp {
                    1 => *self
                        .palette
                        .get(((row[x / 8] >> (7 - x % 8)) & 1) as usize)?,
                    4 => *self
                        .palette
                        .get(((row[x / 2] >> (4 * (1 - x % 2))) & 15) as usize)?,
                    8 => *self.palette.get(row[x] as usize)?,
                    16 => {
                        let raw = u16::from_le_bytes(row[x * 2..x * 2 + 2].try_into().ok()?) as u32;
                        [
                            channel(raw, self.masks[0]),
                            channel(raw, self.masks[1]),
                            channel(raw, self.masks[2]),
                            255,
                        ]
                    }
                    24 => [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255],
                    32 if self.compression == 0 => {
                        [row[x * 4 + 2], row[x * 4 + 1], row[x * 4], row[x * 4 + 3]]
                    }
                    32 => {
                        let raw = u32::from_le_bytes(row[x * 4..x * 4 + 4].try_into().ok()?);
                        [
                            channel(raw, self.masks[0]),
                            channel(raw, self.masks[1]),
                            channel(raw, self.masks[2]),
                            255,
                        ]
                    }
                    _ => return None,
                };
            }
        }
        Some(bitmap)
    }

    fn decode_rle8(&self, bytes: &[u8], bitmap: &mut Bitmap) -> Option<()> {
        let width = self.width as usize;
        let height = self.height as usize;
        bitmap.pixels.fill(*self.palette.first()?);
        let mut input = bytes.get(..self.image_size)?;
        let (mut x, mut y) = (0usize, 0usize);
        loop {
            let count = *input.first()? as usize;
            let value = *input.get(1)? as usize;
            input = input.get(2..)?;
            if count > 0 {
                if y >= height || x.checked_add(count)? > width {
                    return None;
                }
                let pixel = *self.palette.get(value)?;
                bitmap.pixels[(height - 1 - y) * width + x..(height - 1 - y) * width + x + count]
                    .fill(pixel);
                x += count;
                continue;
            }
            match value {
                0 => {
                    if y >= height {
                        return None;
                    }
                    y += 1;
                    x = 0;
                }
                1 => return Some(()),
                2 => {
                    x = x.checked_add(*input.first()? as usize)?;
                    y = y.checked_add(*input.get(1)? as usize)?;
                    input = input.get(2..)?;
                    if x > width || y >= height {
                        return None;
                    }
                }
                n => {
                    if y >= height || x.checked_add(n)? > width {
                        return None;
                    }
                    let indices = input.get(..n)?;
                    for &index in indices {
                        bitmap.pixels[(height - 1 - y) * width + x] =
                            *self.palette.get(index as usize)?;
                        x += 1;
                    }
                    input = input.get(n + n % 2..)?;
                }
            }
        }
    }

    pub fn encode(&self, bitmap: &Bitmap) -> Option<Vec<u8>> {
        if self.compression == 1 || bitmap.width != self.width || bitmap.height != self.height {
            return None;
        }
        let mut bytes = vec![0; self.image_size];
        let width = self.width as usize;
        let height = self.height as usize;
        for y in 0..height {
            let row_index = if self.top_down { y } else { height - 1 - y };
            let row = &mut bytes[row_index * self.stride..(row_index + 1) * self.stride];
            for x in 0..width {
                let pixel = bitmap.pixels[y * width + x];
                let [r, g, b, a] = pixel;
                match self.bpp {
                    1 | 4 | 8 => {
                        let index = self
                            .palette
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, color)| {
                                (0..3)
                                    .map(|c| (color[c] as i32 - pixel[c] as i32).pow(2))
                                    .sum::<i32>()
                            })?
                            .0 as u8;
                        match self.bpp {
                            1 => row[x / 8] |= index << (7 - x % 8),
                            4 => row[x / 2] |= index << (4 * (1 - x % 2)),
                            _ => row[x] = index,
                        }
                    }
                    16 | 32 if self.bpp == 16 || self.compression == 3 => {
                        let raw = packed_channel(r, self.masks[0])
                            | packed_channel(g, self.masks[1])
                            | packed_channel(b, self.masks[2]);
                        let n = self.bpp as usize / 8;
                        row[x * n..(x + 1) * n].copy_from_slice(&raw.to_le_bytes()[..n]);
                    }
                    24 => row[x * 3..x * 3 + 3].copy_from_slice(&[b, g, r]),
                    32 => row[x * 4..x * 4 + 4].copy_from_slice(&[b, g, r, a]),
                    _ => return None,
                }
            }
        }
        Some(bytes)
    }
}

impl Bitmap {
    pub fn new(width: u32, height: u32, bpp: u16) -> Option<Self> {
        if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
            return None;
        }
        Some(Self {
            width,
            height,
            pixels: vec![[0, 0, 0, 255]; pixel_count(width, height)?],
            mapped: None,
            bpp,
        })
    }

    pub fn from_dib(info: &DibInfo, bytes: &[u8]) -> Option<Self> {
        info.decode(bytes)
    }

    pub fn from_ddb(width: u32, height: u32, bpp: u16, bytes: Option<&[u8]>) -> Option<Self> {
        let bitmap = Self::new(width, height, bpp)?;
        let Some(bytes) = bytes else {
            return Some(bitmap);
        };
        let stride = stride(width, bpp, 2)?;
        let palette = if bpp <= 8 {
            let max = (1usize << bpp) - 1;
            (0..=max)
                .map(|i| {
                    let v = (i * 255 / max) as u8;
                    [v, v, v, 255]
                })
                .collect()
        } else {
            Vec::new()
        };
        DibInfo {
            width,
            height,
            bpp,
            top_down: true,
            stride,
            compression: 0,
            image_size: stride.checked_mul(height as usize)?,
            palette,
            masks: if bpp == 16 {
                [0x7c00, 0x03e0, 0x001f]
            } else {
                [0xff0000, 0xff00, 0xff]
            },
        }
        .decode(bytes)
    }

    pub fn sync_from_guest(&mut self, memory: &GuestMemory) -> Option<()> {
        if let Some(mapped) = &self.mapped {
            let mut bytes = vec![0; mapped.info.image_size];
            memory.read_bytes(mapped.address, &mut bytes).ok()?;
            self.pixels = mapped.info.decode(&bytes)?.pixels;
        }
        Some(())
    }

    pub fn sync_to_guest(&mut self, memory: &mut GuestMemory) -> Option<()> {
        if let Some(mapped) = &self.mapped {
            let info = &mapped.info;
            let mut old = vec![0; info.image_size];
            memory.read_bytes(mapped.address, &mut old).ok()?;
            let previous = info.decode(&old)?;
            let encoded = info.encode(self)?;
            // Keep padding, unused bits and unchanged palette indices intact.
            let width = self.width as usize;
            for (index, (&before, &after)) in previous.pixels.iter().zip(&self.pixels).enumerate() {
                if before == after {
                    continue;
                }
                let (x, y) = (index % width, index / width);
                let row = if info.top_down {
                    y
                } else {
                    self.height as usize - 1 - y
                };
                let bit = x * usize::from(info.bpp);
                let offset = row * info.stride + bit / 8;
                if info.bpp < 8 {
                    let mask = ((1u8 << info.bpp) - 1) << (8 - info.bpp as usize - bit % 8);
                    old[offset] = old[offset] & !mask | encoded[offset] & mask;
                } else {
                    let end = offset + usize::from(info.bpp) / 8;
                    old[offset..end].copy_from_slice(&encoded[offset..end]);
                }
            }
            let actual = info.decode(&old)?;
            memory.write_bytes(mapped.address, &old).ok()?;
            self.pixels = actual.pixels;
        } else {
            for pixel in &mut self.pixels {
                match self.bpp {
                    1 | 4 | 8 => {
                        let max = (1u32 << self.bpp) - 1;
                        let sum = u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2]);
                        let index = (sum * max + 382) / 765;
                        let gray = (index * 255 / max) as u8;
                        *pixel = [gray, gray, gray, 255];
                    }
                    16 => {
                        for rgb in &mut pixel[..3] {
                            *rgb = channel(packed_channel(*rgb, 31), 31);
                        }
                        pixel[3] = 255;
                    }
                    24 => pixel[3] = 255,
                    _ => {}
                }
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bottom_up_rgb24_with_padding() {
        let info = DibInfo {
            width: 1,
            height: 2,
            bpp: 24,
            top_down: false,
            stride: 4,
            compression: 0,
            image_size: 8,
            palette: vec![],
            masks: [0xff0000, 0xff00, 0xff],
        };
        let bitmap = info.decode(&[3, 2, 1, 0, 30, 20, 10, 99]).unwrap();
        assert_eq!(bitmap.pixels, [[10, 20, 30, 255], [1, 2, 3, 255]]);
        assert_eq!(info.encode(&bitmap).unwrap(), [3, 2, 1, 0, 30, 20, 10, 0]);
    }

    #[test]
    fn rgb565_bitfields() {
        let info = DibInfo {
            width: 2,
            height: 1,
            bpp: 16,
            top_down: true,
            stride: 4,
            compression: 3,
            image_size: 4,
            palette: vec![],
            masks: [0xf800, 0x07e0, 0x001f],
        };
        let bitmap = info.decode(&[0x00, 0xf8, 0xe0, 0x07]).unwrap();
        assert_eq!(bitmap.pixels, [[255, 0, 0, 255], [0, 255, 0, 255]]);
        assert_eq!(info.encode(&bitmap).unwrap(), [0x00, 0xf8, 0xe0, 0x07]);
    }

    #[test]
    fn rle8_absolute_encoded_and_escape() {
        let data = [4, 1, 0, 0, 0, 3, 2, 1, 2, 0, 1, 1, 0, 1];
        let info = DibInfo {
            width: 4,
            height: 2,
            bpp: 8,
            top_down: false,
            stride: 4,
            compression: 1,
            image_size: data.len(),
            palette: vec![[0, 0, 0, 255], [255, 0, 0, 255], [0, 255, 0, 255]],
            masks: [0xff0000, 0xff00, 0xff],
        };
        let r = [255, 0, 0, 255];
        let g = [0, 255, 0, 255];
        assert_eq!(info.decode(&data).unwrap().pixels, [g, r, g, r, r, r, r, r]);
        assert!(info.decode(&data[..data.len() - 1]).is_none());
        let mut corrupt = data;
        corrupt[0] = 5;
        assert!(info.decode(&corrupt).is_none());
    }

    #[test]
    fn ddb_monochrome_word_pitch() {
        let bitmap = Bitmap::from_ddb(3, 2, 1, Some(&[0xa0, 0xff, 0x40, 0xff])).unwrap();
        let black = [0, 0, 0, 255];
        let white = [255, 255, 255, 255];
        assert_eq!(bitmap.pixels, [white, black, white, black, white, black]);
    }
}
