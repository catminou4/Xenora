// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded CPU decoding into tightly packed, straight-alpha RGBA8.
//! Public format specifications define the encoded bytes. No host image APIs
//! or third-party Rust packages are needed.

#![forbid(unsafe_code)]

mod bmp;
mod dds;
mod gif;
mod jpeg;
mod png;
mod tiff;

use std::fmt;

pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_DIMENSION: u32 = 8192;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Invalid(&'static str),
    Unsupported(&'static str),
    Limit,
    Truncated,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) => write!(f, "invalid image: {reason}"),
            Self::Unsupported(reason) => write!(f, "unsupported image: {reason}"),
            Self::Limit => f.write_str("image exceeds resource limits"),
            Self::Truncated => f.write_str("truncated image"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Container {
    Png,
    Jpeg,
    Bmp,
    Dds,
    Gif,
    Tiff,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PixelFormat {
    Rgba32,
    Bgra32,
    Pbgra32,
    Bgr32,
    Rgb24,
    Bgr24,
    Gray8,
}

impl PixelFormat {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba32 | Self::Bgra32 | Self::Pbgra32 | Self::Bgr32 => 4,
            Self::Rgb24 | Self::Bgr24 => 3,
            Self::Gray8 => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScaleMode {
    Nearest,
    Linear,
    Cubic,
    Fant,
}

pub fn checked_rgba_len(width: u32, height: u32) -> Result<usize, Error> {
    if width == 0 || height == 0 {
        return Err(Error::Invalid("zero dimension"));
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(Error::Limit);
    }
    let len = width as usize * height as usize * 4;
    if len > MAX_IMAGE_BYTES {
        return Err(Error::Limit);
    }
    Ok(len)
}

pub(crate) fn zeroed(len: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| Error::Limit)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

pub fn decode(input: &[u8]) -> Result<(Container, Image), Error> {
    let (container, frames) = decode_frames(input)?;
    Ok((
        container,
        frames
            .into_iter()
            .next()
            .ok_or(Error::Invalid("empty frames"))?,
    ))
}

pub fn decode_frames(input: &[u8]) -> Result<(Container, Vec<Image>), Error> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(Error::Limit);
    }
    if input.starts_with(b"GIF87a") || input.starts_with(b"GIF89a") {
        return Ok((Container::Gif, gif::decode(input)?));
    }
    if input.starts_with(b"II\x2a\x00") || input.starts_with(b"MM\x00\x2a") {
        return Ok((Container::Tiff, tiff::decode(input)?));
    }
    let (container, image) = if input.starts_with(b"\x89PNG\r\n\x1a\n") {
        (Container::Png, png::decode(input)?)
    } else if input.starts_with(b"\xff\xd8") {
        (Container::Jpeg, jpeg::decode(input)?)
    } else if input.starts_with(b"BM")
        || input.get(..4).is_some_and(|size| {
            matches!(u32::from_le_bytes(size.try_into().unwrap()), 40 | 108 | 124)
        })
    {
        (Container::Bmp, bmp::decode(input)?)
    } else if input.starts_with(b"DDS ") {
        (Container::Dds, dds::decode(input)?)
    } else {
        return Err(Error::Invalid("unrecognized signature"));
    };
    image.validate()?;
    Ok((container, vec![image]))
}

/// Encode a validated image with default JPEG quality 90.
pub fn encode(container: Container, image: &Image) -> Result<Vec<u8>, Error> {
    encode_quality(container, image, 90)
}
pub fn encode_quality(container: Container, image: &Image, quality: u8) -> Result<Vec<u8>, Error> {
    image.validate()?;
    match container {
        Container::Gif => gif::encode(image),
        Container::Png => png::encode(image),
        Container::Bmp => bmp::encode(image, true, true),
        Container::Jpeg => jpeg::encode(image, quality, false),
        _ => Err(Error::Unsupported("image encoder")),
    }
}

/// Encode BMP as 32-bit BGRA with bitfield masks or padded 24-bit BGR.
pub fn encode_bmp(image: &Image, alpha: bool, top_down: bool) -> Result<Vec<u8>, Error> {
    image.validate()?;
    bmp::encode(image, alpha, top_down)
}

/// Encode baseline JPEG with optional 4:2:0 chroma subsampling.
pub fn encode_jpeg(image: &Image, quality: u8, subsample: bool) -> Result<Vec<u8>, Error> {
    image.validate()?;
    jpeg::encode(image, quality, subsample)
}

fn premultiply(channel: u8, alpha: u8) -> u8 {
    ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8
}

pub(crate) fn unpremultiply(channel: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        return 0;
    }
    ((u16::from(channel) * 255 + u16::from(alpha) / 2) / u16::from(alpha)).min(255) as u8
}

fn unpack(format: PixelFormat, pixel: &[u8]) -> [u8; 4] {
    match format {
        PixelFormat::Rgba32 => [pixel[0], pixel[1], pixel[2], pixel[3]],
        PixelFormat::Bgra32 => [pixel[2], pixel[1], pixel[0], pixel[3]],
        PixelFormat::Pbgra32 => [
            unpremultiply(pixel[2], pixel[3]),
            unpremultiply(pixel[1], pixel[3]),
            unpremultiply(pixel[0], pixel[3]),
            pixel[3],
        ],
        PixelFormat::Bgr32 | PixelFormat::Bgr24 => [pixel[2], pixel[1], pixel[0], 255],
        PixelFormat::Rgb24 => [pixel[0], pixel[1], pixel[2], 255],
        PixelFormat::Gray8 => [pixel[0], pixel[0], pixel[0], 255],
    }
}

fn pack(format: PixelFormat, pixel: [u8; 4], target: &mut [u8]) {
    let [r, g, b, a] = pixel;
    match format {
        PixelFormat::Rgba32 => target.copy_from_slice(&pixel),
        PixelFormat::Bgra32 => target.copy_from_slice(&[b, g, r, a]),
        PixelFormat::Pbgra32 => {
            target.copy_from_slice(&[premultiply(b, a), premultiply(g, a), premultiply(r, a), a])
        }
        PixelFormat::Bgr32 => target.copy_from_slice(&[b, g, r, 0]),
        PixelFormat::Rgb24 => target.copy_from_slice(&[r, g, b]),
        PixelFormat::Bgr24 => target.copy_from_slice(&[b, g, r]),
        PixelFormat::Gray8 => {
            target[0] =
                ((299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) + 500) / 1000) as u8;
        }
    }
}

impl Image {
    pub fn validate(&self) -> Result<(), Error> {
        if self.rgba.len() != checked_rgba_len(self.width, self.height)? {
            return Err(Error::Invalid("RGBA length"));
        }
        Ok(())
    }

    pub fn from_pixels(
        width: u32,
        height: u32,
        format: PixelFormat,
        stride: usize,
        bytes: &[u8],
    ) -> Result<Self, Error> {
        let len = checked_rgba_len(width, height)?;
        let bpp = format.bytes_per_pixel();
        let row = width as usize * bpp;
        if stride < row {
            return Err(Error::Invalid("stride"));
        }
        let required = stride
            .checked_mul(height as usize - 1)
            .and_then(|n| n.checked_add(row))
            .ok_or(Error::Limit)?;
        if required > MAX_INPUT_BYTES {
            return Err(Error::Limit);
        }
        if bytes.len() < required {
            return Err(Error::Truncated);
        }
        let mut rgba = zeroed(len)?;
        for y in 0..height as usize {
            let source = &bytes[y * stride..y * stride + row];
            let output = &mut rgba[y * width as usize * 4..(y + 1) * width as usize * 4];
            for (pixel, target) in source
                .chunks_exact(bpp)
                .zip(output.as_chunks_mut::<4>().0.iter_mut())
            {
                target.copy_from_slice(&unpack(format, pixel));
            }
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn pixels(&self, format: PixelFormat) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let bpp = format.bytes_per_pixel();
        let mut bytes = zeroed(self.rgba.len() / 4 * bpp)?;
        for (pixel, target) in self
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(bytes.chunks_exact_mut(bpp))
        {
            pack(format, *pixel, target);
        }
        Ok(bytes)
    }

    /// Pixel-center resampling with clamped edges and integer rounding.
    pub fn scale(&self, width: u32, height: u32, mode: ScaleMode) -> Result<Self, Error> {
        self.validate()?;
        let mut rgba = zeroed(checked_rgba_len(width, height)?)?;
        for y in 0..height {
            for x in 0..width {
                let color = match mode {
                    ScaleMode::Nearest => {
                        let sx = ((2 * x + 1) * self.width / (2 * width)).min(self.width - 1);
                        let sy = ((2 * y + 1) * self.height / (2 * height)).min(self.height - 1);
                        self.pixel(sx, sy)
                    }
                    ScaleMode::Cubic => self.cubic(x, y, width, height),
                    ScaleMode::Fant => self.fant(x, y, width, height),
                    ScaleMode::Linear => {
                        let (x0, x1, wx, dx) = axis(x, self.width, width);
                        let (y0, y1, wy, dy) = axis(y, self.height, height);
                        let a = self.pixel(x0, y0);
                        let b = self.pixel(x1, y0);
                        let c = self.pixel(x0, y1);
                        let d = self.pixel(x1, y1);
                        let weights = [
                            (dx - wx) * (dy - wy),
                            wx * (dy - wy),
                            (dx - wx) * wy,
                            wx * wy,
                        ];
                        let denominator = dx * dy;
                        std::array::from_fn(|i| {
                            let sum = u64::from(a[i]) * weights[0]
                                + u64::from(b[i]) * weights[1]
                                + u64::from(c[i]) * weights[2]
                                + u64::from(d[i]) * weights[3];
                            ((sum + denominator / 2) / denominator) as u8
                        })
                    }
                };
                let offset = (y as usize * width as usize + x as usize) * 4;
                rgba[offset..offset + 4].copy_from_slice(&color);
            }
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn clip(&self, x: u32, y: u32, width: u32, height: u32) -> Result<Self, Error> {
        self.validate()?;
        let mut rgba = zeroed(checked_rgba_len(width, height)?)?;
        if x.checked_add(width).is_none_or(|end| end > self.width)
            || y.checked_add(height).is_none_or(|end| end > self.height)
        {
            return Err(Error::Invalid("clip rectangle"));
        }
        for row in 0..height as usize {
            let start = ((y as usize + row) * self.width as usize + x as usize) * 4;
            let out = row * width as usize * 4;
            rgba[out..out + width as usize * 4]
                .copy_from_slice(&self.rgba[start..start + width as usize * 4]);
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }
    /// WIC rotation values 0..=3 and horizontal/vertical flip bits 8 and 16.
    /// Flips are applied after clockwise rotation.
    pub fn flip_rotate(&self, transform: u32) -> Result<Self, Error> {
        self.validate()?;
        if transform & !0x1b != 0 {
            return Err(Error::Invalid("flip rotation"));
        }
        let rotation = transform & 3;
        let (width, height) = if rotation & 1 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        let mut rgba = zeroed(self.rgba.len())?;
        for y in 0..height {
            for x in 0..width {
                let a = if transform & 8 != 0 { width - 1 - x } else { x };
                let b = if transform & 16 != 0 {
                    height - 1 - y
                } else {
                    y
                };
                let (sx, sy) = match rotation {
                    0 => (a, b),
                    1 => (b, self.height - 1 - a),
                    2 => (self.width - 1 - a, self.height - 1 - b),
                    _ => (self.width - 1 - b, a),
                };
                let offset = (y as usize * width as usize + x as usize) * 4;
                rgba[offset..offset + 4].copy_from_slice(&self.pixel(sx, sy));
            }
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }
    fn cubic(&self, x: u32, y: u32, width: u32, height: u32) -> [u8; 4] {
        fn weights(t: f64) -> [f64; 4] {
            let (t2, t3) = (t * t, t * t * t);
            [
                -0.5 * t + t2 - 0.5 * t3,
                1.0 - 2.5 * t2 + 1.5 * t3,
                0.5 * t + 2.0 * t2 - 1.5 * t3,
                -0.5 * t2 + 0.5 * t3,
            ]
        }
        let sx = (f64::from(x) + 0.5) * f64::from(self.width) / f64::from(width) - 0.5;
        let sy = (f64::from(y) + 0.5) * f64::from(self.height) / f64::from(height) - 0.5;
        let (wx, wy) = (weights(sx - sx.floor()), weights(sy - sy.floor()));
        let mut sums = [0.0; 4];
        for (dy, &v) in wy.iter().enumerate() {
            for (dx, &u) in wx.iter().enumerate() {
                let px =
                    (sx.floor() as i64 + dx as i64 - 1).clamp(0, i64::from(self.width - 1)) as u32;
                let py =
                    (sy.floor() as i64 + dy as i64 - 1).clamp(0, i64::from(self.height - 1)) as u32;
                for (sum, channel) in sums.iter_mut().zip(self.pixel(px, py)) {
                    *sum += f64::from(channel) * u * v;
                }
            }
        }
        sums.map(|v| v.round().clamp(0.0, 255.0) as u8)
    }
    fn fant(&self, x: u32, y: u32, width: u32, height: u32) -> [u8; 4] {
        let (x0, x1) = (
            u64::from(x) * u64::from(self.width),
            u64::from(x + 1) * u64::from(self.width),
        );
        let (y0, y1) = (
            u64::from(y) * u64::from(self.height),
            u64::from(y + 1) * u64::from(self.height),
        );
        let (w, h) = (u64::from(width), u64::from(height));
        let mut sums = [0; 4];
        for sy in y0 / h..y1.div_ceil(h) {
            for sx in x0 / w..x1.div_ceil(w) {
                let weight = (x1.min((sx + 1) * w) - x0.max(sx * w))
                    * (y1.min((sy + 1) * h) - y0.max(sy * h));
                for (sum, channel) in sums.iter_mut().zip(self.pixel(sx as u32, sy as u32)) {
                    *sum += u64::from(channel) * weight;
                }
            }
        }
        let denom = (x1 - x0) * (y1 - y0);
        sums.map(|v| ((v + denom / 2) / denom) as u8)
    }
    fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let offset = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba[offset..offset + 4].try_into().unwrap()
    }
}

fn axis(position: u32, source: u32, target: u32) -> (u32, u32, u64, u64) {
    let denominator = 2 * u64::from(target);
    let numerator = (2 * i64::from(position) + 1) * i64::from(source) - i64::from(target);
    let numerator = numerator.clamp(0, i64::from(source - 1) * denominator as i64) as u64;
    let first = (numerator / denominator) as u32;
    (
        first,
        (first + 1).min(source - 1),
        numerator % denominator,
        denominator,
    )
}
