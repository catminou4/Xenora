// SPDX-License-Identifier: GPL-3.0-or-later
//! Linear 2D DDS top-level subresource, using Microsoft DDS_HEADER and
//! DDS_HEADER_DXT10 layouts and the existing Xenora BC block decoders.

use crate::{Error, Image, checked_rgba_len, unpremultiply, zeroed};

#[derive(Clone, Copy)]
enum Encoding {
    Rgba,
    Bgra,
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc4Signed,
    Bc5,
    Bc5Signed,
    Bc6,
    Bc6Signed,
    Bc7,
}

fn word(input: &[u8], offset: usize) -> Result<u32, Error> {
    let value = input.get(offset..offset + 4).ok_or(Error::Truncated)?;
    Ok(u32::from_le_bytes(value.try_into().unwrap()))
}

fn snorm(value: i8) -> u8 {
    ((i32::from(value).max(0) * 255 + 63) / 127) as u8
}

fn half(value: u16) -> u8 {
    // Linear half-float to UNORM8, saturating outside [0, 1].
    let exp = (value >> 10) & 31;
    let sign = value >> 15;
    let fraction = u64::from(value & 1023);
    if sign != 0 || (exp == 31 && fraction != 0) {
        return 0;
    }
    if exp >= 15 {
        return 255;
    }
    let (numerator, denominator) = if exp == 0 {
        (fraction, 1 << 24)
    } else {
        (1024 + fraction, 1 << (25 - exp))
    };
    ((numerator * 255 + denominator / 2) / denominator) as u8
}

fn block(encoding: Encoding, input: &[u8]) -> Result<[[u8; 4]; 16], Error> {
    use xenora_texture::*;
    Ok(match encoding {
        Encoding::Bc1 => decode_bc1(input.try_into().unwrap()),
        Encoding::Bc2 => decode_bc2(input.try_into().unwrap()),
        Encoding::Bc3 => decode_bc3(input.try_into().unwrap()),
        Encoding::Bc4 => decode_bc4_unorm(input.try_into().unwrap()).map(|r| [r, 0, 0, 255]),
        Encoding::Bc4Signed => {
            decode_bc4_snorm(input.try_into().unwrap()).map(|r| [snorm(r), 0, 0, 255])
        }
        Encoding::Bc5 => decode_bc5_unorm(input.try_into().unwrap()).map(|[r, g]| [r, g, 0, 255]),
        Encoding::Bc5Signed => {
            decode_bc5_snorm(input.try_into().unwrap()).map(|[r, g]| [snorm(r), snorm(g), 0, 255])
        }
        Encoding::Bc6 | Encoding::Bc6Signed => {
            let block = input.try_into().unwrap();
            let decoded = if matches!(encoding, Encoding::Bc6) {
                decode_bc6h_ufloat(block)
            } else {
                decode_bc6h_sfloat(block)
            }
            .map_err(|_| Error::Invalid("BC6H block"))?;
            decoded.map(|[r, g, b]| [half(r), half(g), half(b), 255])
        }
        Encoding::Bc7 => {
            let block = input.try_into().unwrap();
            if bc7_mode(&block).is_none() {
                return Err(Error::Invalid("BC7 mode"));
            }
            decode_bc7(block)
        }
        Encoding::Rgba | Encoding::Bgra => return Err(Error::Invalid("DDS block format")),
    })
}

impl Encoding {
    fn block_bytes(self) -> usize {
        match self {
            Self::Rgba | Self::Bgra => 0,
            Self::Bc1 | Self::Bc4 | Self::Bc4Signed => 8,
            _ => 16,
        }
    }
}

fn dxgi_format(format: u32) -> Result<Encoding, Error> {
    Ok(match format {
        28 | 29 => Encoding::Rgba,
        87 | 91 => Encoding::Bgra,
        71 | 72 => Encoding::Bc1,
        74 | 75 => Encoding::Bc2,
        77 | 78 => Encoding::Bc3,
        80 => Encoding::Bc4,
        81 => Encoding::Bc4Signed,
        83 => Encoding::Bc5,
        84 => Encoding::Bc5Signed,
        95 => Encoding::Bc6,
        96 => Encoding::Bc6Signed,
        98 | 99 => Encoding::Bc7,
        _ => return Err(Error::Unsupported("DDS DXGI format")),
    })
}

pub(crate) fn decode(input: &[u8]) -> Result<Image, Error> {
    if input.len() < 128 {
        return Err(Error::Truncated);
    }
    if word(input, 4)? != 124 || word(input, 76)? != 32 {
        return Err(Error::Invalid("DDS header size"));
    }
    let flags = word(input, 8)?;
    let height = word(input, 12)?;
    let width = word(input, 16)?;
    let size = checked_rgba_len(width, height)?;
    let caps2 = word(input, 112)?;
    let depth = word(input, 24)?;
    if caps2 & (0x200 | 0x200000) != 0 || depth > 1 {
        return Err(Error::Unsupported("DDS cubemap or volume"));
    }
    let pixel_flags = word(input, 80)?;
    let (format, offset, premultiplied, alpha_opaque) = if pixel_flags & 4 != 0 {
        let fourcc = &input[84..88];
        match fourcc {
            b"DXT1" => (Encoding::Bc1, 128, false, false),
            b"DXT2" => (Encoding::Bc2, 128, true, false),
            b"DXT3" => (Encoding::Bc2, 128, false, false),
            b"DXT4" => (Encoding::Bc3, 128, true, false),
            b"DXT5" => (Encoding::Bc3, 128, false, false),
            b"ATI1" | b"BC4U" => (Encoding::Bc4, 128, false, false),
            b"BC4S" => (Encoding::Bc4Signed, 128, false, false),
            b"ATI2" | b"BC5U" => (Encoding::Bc5, 128, false, false),
            b"BC5S" => (Encoding::Bc5Signed, 128, false, false),
            b"DX10" => {
                let format = dxgi_format(word(input, 128)?)?;
                if word(input, 132)? != 3 || word(input, 136)? & 4 != 0 || word(input, 140)? != 1 {
                    return Err(Error::Unsupported("DDS DX10 non-2D or array"));
                }
                let alpha = word(input, 144)? & 7;
                if alpha > 4 {
                    return Err(Error::Invalid("DDS alpha mode"));
                }
                (format, 148, alpha == 2, alpha == 3)
            }
            _ => return Err(Error::Unsupported("DDS FourCC")),
        }
    } else {
        if pixel_flags & 0x40 == 0 || word(input, 88)? != 32 {
            return Err(Error::Unsupported("DDS RGB format"));
        }
        let masks = [word(input, 92)?, word(input, 96)?, word(input, 100)?];
        let format = match masks {
            [0xff, 0xff00, 0xff0000] => Encoding::Rgba,
            [0xff0000, 0xff00, 0xff] => Encoding::Bgra,
            _ => return Err(Error::Unsupported("DDS RGB masks")),
        };
        let alpha = word(input, 104)?;
        if !matches!(alpha, 0 | 0xff000000) {
            return Err(Error::Unsupported("DDS alpha mask"));
        }
        (format, 128, false, alpha == 0 || pixel_flags & 1 == 0)
    };
    let payload = input.get(offset..).ok_or(Error::Truncated)?;
    let mut rgba = zeroed(size)?;
    let block_bytes = format.block_bytes();
    let w = width as usize;
    let h = height as usize;
    if block_bytes == 0 {
        let row = w * 4;
        let pitch = if flags & 8 != 0 {
            word(input, 20)? as usize
        } else {
            row
        };
        if pitch < row {
            return Err(Error::Invalid("DDS pitch"));
        }
        let bytes = pitch.checked_mul(h).ok_or(Error::Limit)?;
        let data = payload.get(..bytes).ok_or(Error::Truncated)?;
        for (dst, src) in rgba.chunks_exact_mut(row).zip(data.chunks_exact(pitch)) {
            dst.copy_from_slice(&src[..row]);
            if matches!(format, Encoding::Bgra) {
                for pixel in dst.as_chunks_mut::<4>().0.iter_mut() {
                    pixel.swap(0, 2);
                }
            }
        }
    } else {
        let columns = w.div_ceil(4);
        let rows = h.div_ceil(4);
        let data = payload
            .get(..columns * rows * block_bytes)
            .ok_or(Error::Truncated)?;
        for (index, encoded) in data.chunks_exact(block_bytes).enumerate() {
            let (bx, by) = (index % columns * 4, index / columns * 4);
            for (i, pixel) in block(format, encoded)?.iter().enumerate() {
                let (x, y) = (bx + i % 4, by + i / 4);
                if x < w && y < h {
                    let dst = (y * w + x) * 4;
                    rgba[dst..dst + 4].copy_from_slice(pixel);
                }
            }
        }
    }
    if alpha_opaque || premultiplied {
        for pixel in rgba.as_chunks_mut::<4>().0.iter_mut() {
            if alpha_opaque {
                pixel[3] = 255;
            } else {
                let a = pixel[3];
                for channel in &mut pixel[..3] {
                    *channel = unpremultiply(*channel, a);
                }
            }
        }
    }
    Ok(Image {
        width,
        height,
        rgba,
    })
}
