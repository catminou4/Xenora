// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded guest resource storage and checked Win64 mapping transfers.

use super::{D3DERR_INVALIDCALL, D3DERR_OUTOFVIDEOMEMORY, Hr, bytes, put};
use crate::memory::GuestMemory;
use std::sync::{Arc, Mutex};
use xenora_d3d9::interp::Vec4;
use xenora_d3d9::raster::{ColorFormat, DepthFormat, Mip, Rect, Texture};

pub(super) const MAX_DIM: u32 = 2048;
pub(super) const MAX_TOTAL_BYTES: usize = 128 * 1024 * 1024;
pub(super) const DEFAULT: u32 = 0;
pub(super) const MANAGED: u32 = 1;
pub(super) const SYSTEMMEM: u32 = 2;
pub(super) const SCRATCH: u32 = 3;
pub(super) const RENDERTARGET: u32 = 1;
pub(super) const DEPTHSTENCIL: u32 = 2;
pub(super) const WRITEONLY: u32 = 8;
pub(super) const DYNAMIC: u32 = 0x200;

pub(super) const A8R8G8B8: u32 = 21;
pub(super) const X8R8G8B8: u32 = 22;
pub(super) const D24S8: u32 = 75;
pub(super) const D32F: u32 = 82;
pub(super) const INDEX16: u32 = 101;
pub(super) const INDEX32: u32 = 102;
pub(super) const A16B16G16R16F: u32 = 113;
pub(super) const R32F: u32 = 114;
pub(super) const DXT1: u32 = u32::from_le_bytes(*b"DXT1");
pub(super) const DXT2: u32 = u32::from_le_bytes(*b"DXT2");
pub(super) const DXT3: u32 = u32::from_le_bytes(*b"DXT3");
pub(super) const DXT4: u32 = u32::from_le_bytes(*b"DXT4");
pub(super) const DXT5: u32 = u32::from_le_bytes(*b"DXT5");

const READONLY: u32 = 0x10;
const NOOVERWRITE: u32 = 0x1000;
const DISCARD: u32 = 0x2000;
const NOSYSLOCK: u32 = 0x800;
const DONOTWAIT: u32 = 0x4000;

pub(super) fn color_format(format: u32) -> Option<ColorFormat> {
    match format {
        A8R8G8B8 | X8R8G8B8 => Some(ColorFormat::Rgba8Unorm),
        R32F => Some(ColorFormat::R32Float),
        A16B16G16R16F => Some(ColorFormat::Rgba16Float),
        _ => None,
    }
}

pub(super) fn depth_format(format: u32) -> Option<DepthFormat> {
    match format {
        D24S8 => Some(DepthFormat::D24S8),
        D32F => Some(DepthFormat::D32Float),
        _ => None,
    }
}

pub(super) fn texture_format(format: u32) -> bool {
    color_format(format).is_some() || matches!(format, DXT1 | DXT2 | DXT3 | DXT4 | DXT5)
}

fn unit_bytes(format: u32) -> Option<(usize, usize)> {
    match format {
        A8R8G8B8 | X8R8G8B8 | R32F | D24S8 | D32F => Some((1, 4)),
        A16B16G16R16F => Some((1, 8)),
        DXT1 => Some((4, 8)),
        DXT2 | DXT3 | DXT4 | DXT5 => Some((4, 16)),
        _ => None,
    }
}

pub(super) fn argb(value: u32) -> Vec4 {
    let [b, g, r, a] = value.to_le_bytes();
    [r, g, b, a].map(|v| f32::from(v) / 255.0)
}

pub(super) fn rgba8(value: Vec4) -> [u8; 4] {
    value.map(|component| (component.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8)
}

use xenora_d3d9::raster::{f32_to_half as float_to_half, half_to_f32 as half_to_float};

#[derive(Clone, Copy)]
struct Mapping {
    address: u64,
    heap: u64,
    offset: usize,
    row_bytes: usize,
    pitch: usize,
    rows: usize,
    readonly: bool,
}

struct MapRegion {
    offset: usize,
    row_bytes: usize,
    pitch: usize,
    rows: usize,
}
impl Mapping {
    fn open(
        memory: &mut GuestMemory,
        heap: u64,
        storage: &[u8],
        region: MapRegion,
        flags: u32,
        usage: u32,
    ) -> Hr<Self> {
        let MapRegion {
            offset,
            row_bytes,
            pitch,
            rows,
        } = region;
        let dynamic = usage & DYNAMIC != 0;
        let writeonly = usage & WRITEONLY != 0;
        if flags & !(READONLY | NOOVERWRITE | DISCARD | NOSYSLOCK | DONOTWAIT) != 0
            || flags & READONLY != 0 && (writeonly || flags & (DISCARD | NOOVERWRITE) != 0)
            || flags & (DISCARD | NOOVERWRITE) != 0 && !dynamic
            || flags & (DISCARD | NOOVERWRITE) == DISCARD | NOOVERWRITE
            || row_bytes > pitch
            || rows == 0
            || offset
                .checked_add((rows - 1) * pitch + row_bytes)
                .is_none_or(|end| end > storage.len())
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let size = pitch.checked_mul(rows).ok_or(D3DERR_INVALIDCALL)?;
        let address = memory
            .map_heap_allocation(heap, size)
            .map_err(|_| D3DERR_OUTOFVIDEOMEMORY)?;
        let mut transfer = vec![0; size];
        if flags & DISCARD == 0 {
            for row in 0..rows {
                let source = offset + row * pitch;
                let dest = row * pitch;
                transfer[dest..dest + row_bytes]
                    .copy_from_slice(&storage[source..source + row_bytes]);
            }
        }
        if put(memory, address, &transfer).is_err() {
            memory.release_heap_allocation(heap, address);
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Self {
            address,
            heap,
            offset,
            row_bytes,
            pitch,
            rows,
            readonly: flags & READONLY != 0,
        })
    }

    fn close(self, memory: &mut GuestMemory, storage: &mut [u8]) -> Hr<()> {
        if !self.readonly {
            let transfer = bytes(memory, self.address, self.pitch * self.rows)?;
            for row in 0..self.rows {
                let dest = self.offset + row * self.pitch;
                let source = row * self.pitch;
                storage[dest..dest + self.row_bytes]
                    .copy_from_slice(&transfer[source..source + self.row_bytes]);
            }
        }
        memory.release_heap_allocation(self.heap, self.address);
        Ok(())
    }
}

pub(super) struct Buffer {
    pub bytes: Vec<u8>,
    pub usage: u32,
    pub fvf_or_format: u32,
    pub pool: u32,
    map: Option<Mapping>,
}

impl Buffer {
    pub(super) fn new(size: usize, usage: u32, fvf_or_format: u32, pool: u32) -> Hr<Self> {
        if size == 0
            || size > MAX_TOTAL_BYTES
            || pool > SCRATCH
            || usage & !(WRITEONLY | DYNAMIC) != 0
            || usage & DYNAMIC != 0 && matches!(pool, MANAGED | SCRATCH)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Self {
            bytes: vec![0; size],
            usage,
            fvf_or_format,
            pool,
            map: None,
        })
    }
    pub(super) fn locked(&self) -> bool {
        self.map.is_some()
    }

    pub(super) fn lock(
        &mut self,
        memory: &mut GuestMemory,
        heap: u64,
        offset: usize,
        size: usize,
        flags: u32,
        out: u64,
    ) -> Hr<()> {
        if self.map.is_some() || !memory.can_write(out, 8) || offset >= self.bytes.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        let size = if size == 0 {
            self.bytes.len() - offset
        } else {
            size
        };
        let mapping = Mapping::open(
            memory,
            heap,
            &self.bytes,
            MapRegion {
                offset,
                row_bytes: size,
                pitch: size,
                rows: 1,
            },
            flags,
            self.usage,
        )?;
        put(memory, out, &mapping.address.to_le_bytes())?;
        if flags & DISCARD != 0 {
            self.bytes.fill(0);
        }
        self.map = Some(mapping);
        Ok(())
    }
    pub(super) fn unlock(&mut self, memory: &mut GuestMemory) -> Hr<()> {
        let mapping = self.map.ok_or(D3DERR_INVALIDCALL)?;
        mapping.close(memory, &mut self.bytes)?;
        self.map = None;
        Ok(())
    }
    pub(super) fn release_map(&self, memory: &mut GuestMemory) {
        if let Some(map) = self.map {
            memory.release_heap_allocation(map.heap, map.address);
        }
    }
}

pub(super) type ImageRef = Arc<Mutex<Image>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ImageDesc {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub usage: u32,
    pub pool: u32,
    pub lockable: bool,
}
impl ImageDesc {
    pub(super) fn serialize(self) -> [u8; 32] {
        let fields = [
            self.format,
            1,
            self.usage,
            self.pool,
            0,
            0,
            self.width,
            self.height,
        ];
        let mut out = [0; 32];
        for (chunk, field) in out.as_chunks_mut::<4>().0.iter_mut().zip(fields) {
            chunk.copy_from_slice(&field.to_le_bytes());
        }
        out
    }
}

pub(super) struct Image {
    pub desc: ImageDesc,
    pub bytes: Vec<u8>,
    pitch: usize,
    map: Option<Mapping>,
}

impl Image {
    pub(super) fn new(desc: ImageDesc) -> Hr<ImageRef> {
        let (unit, size) = unit_bytes(desc.format).ok_or(D3DERR_INVALIDCALL)?;
        if desc.width == 0
            || desc.height == 0
            || desc.width > MAX_DIM
            || desc.height > MAX_DIM
            || u64::from(desc.width) * u64::from(desc.height) > 4_194_304
            || desc.pool > SCRATCH
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let pitch = (desc.width as usize).div_ceil(unit) * size;
        let rows = (desc.height as usize).div_ceil(unit);
        let length = pitch * rows;
        if length > MAX_TOTAL_BYTES {
            return Err(D3DERR_OUTOFVIDEOMEMORY);
        }
        let mut image = Self {
            desc,
            bytes: vec![0; length],
            pitch,
            map: None,
        };
        if depth_format(desc.format).is_some() {
            image.store_depth(&vec![1.0; image.pixels()], &vec![0; image.pixels()])?;
        }
        if desc.format == X8R8G8B8 {
            image
                .bytes
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .for_each(|p| p[3] = 255);
        }
        Ok(Arc::new(Mutex::new(image)))
    }

    pub(super) fn locked(&self) -> bool {
        self.map.is_some()
    }
    fn pixels(&self) -> usize {
        self.desc.width as usize * self.desc.height as usize
    }
    pub(super) fn release_map(&self, memory: &mut GuestMemory) {
        if let Some(map) = self.map {
            memory.release_heap_allocation(map.heap, map.address);
        }
    }
    fn extent(&self, rect: Option<Rect>) -> Hr<Rect> {
        let rect = rect.unwrap_or(Rect {
            left: 0,
            top: 0,
            right: self.desc.width,
            bottom: self.desc.height,
        });
        if rect.left >= rect.right
            || rect.top >= rect.bottom
            || rect.right > self.desc.width
            || rect.bottom > self.desc.height
        {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(rect)
    }

    pub(super) fn lock(
        &mut self,
        memory: &mut GuestMemory,
        heap: u64,
        out: u64,
        rect: Option<Rect>,
        flags: u32,
    ) -> Hr<()> {
        if self.map.is_some()
            || !self.desc.lockable
            || !memory.can_write(out, 16)
            || flags & NOOVERWRITE != 0
            || flags & DISCARD != 0 && rect.is_some()
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let rect = self.extent(rect)?;
        let (unit, size) = unit_bytes(self.desc.format).ok_or(D3DERR_INVALIDCALL)?;
        let unit = unit as u32;
        if !rect.left.is_multiple_of(unit)
            || !rect.top.is_multiple_of(unit)
            || !rect.right.is_multiple_of(unit) && rect.right != self.desc.width
            || !rect.bottom.is_multiple_of(unit) && rect.bottom != self.desc.height
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let offset = (rect.top / unit) as usize * self.pitch + (rect.left / unit) as usize * size;
        let row_bytes = (rect.right - rect.left).div_ceil(unit) as usize * size;
        let rows = (rect.bottom - rect.top).div_ceil(unit) as usize;
        let mapping = Mapping::open(
            memory,
            heap,
            &self.bytes,
            MapRegion {
                offset,
                row_bytes,
                pitch: self.pitch,
                rows,
            },
            flags,
            self.desc.usage,
        )?;
        let mut data = [0; 16];
        data[..4].copy_from_slice(&(mapping.pitch as u32).to_le_bytes());
        data[8..].copy_from_slice(&mapping.address.to_le_bytes());
        put(memory, out, &data)?;
        if flags & DISCARD != 0 {
            self.bytes.fill(0);
        }
        self.map = Some(mapping);
        Ok(())
    }
    pub(super) fn unlock(&mut self, memory: &mut GuestMemory) -> Hr<()> {
        let mapping = self.map.ok_or(D3DERR_INVALIDCALL)?;
        mapping.close(memory, &mut self.bytes)?;
        self.map = None;
        Ok(())
    }

    pub(super) fn colors(&self) -> Hr<Vec<Vec4>> {
        if self.locked() {
            return Err(D3DERR_INVALIDCALL);
        }
        let colors = match self.desc.format {
            A8R8G8B8 | X8R8G8B8 => self
                .bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| {
                    let alpha = if self.desc.format == X8R8G8B8 {
                        255
                    } else {
                        p[3]
                    };
                    [p[2], p[1], p[0], alpha].map(|v| f32::from(v) / 255.0)
                })
                .collect(),
            R32F => self
                .bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| [f32::from_le_bytes(*p), 0.0, 0.0, 1.0])
                .collect(),
            A16B16G16R16F => self
                .bytes
                .as_chunks::<8>()
                .0
                .iter()
                .map(|p| {
                    std::array::from_fn(|c| {
                        half_to_float(u16::from_le_bytes(p[c * 2..c * 2 + 2].try_into().unwrap()))
                    })
                })
                .collect(),
            DXT1 | DXT2 | DXT3 | DXT4 | DXT5 => {
                let (block_width, block_size) = unit_bytes(self.desc.format).unwrap();
                let w = self.desc.width as usize;
                let h = self.desc.height as usize;
                let mut result = vec![[0.0; 4]; self.pixels()];
                for (index, block) in self.bytes.chunks_exact(block_size).enumerate() {
                    let colors = match self.desc.format {
                        DXT1 => xenora_texture::decode_bc1(block.try_into().unwrap()),
                        DXT2 | DXT3 => xenora_texture::decode_bc2(block.try_into().unwrap()),
                        _ => xenora_texture::decode_bc3(block.try_into().unwrap()),
                    };
                    let blocks_per_row = w.div_ceil(block_width);
                    let bx = index % blocks_per_row * block_width;
                    let by = index / blocks_per_row * block_width;
                    for (i, color) in colors.into_iter().enumerate() {
                        let x = bx + i % 4;
                        let y = by + i / 4;
                        if x < w && y < h {
                            result[y * w + x] = color.map(|v| f32::from(v) / 255.0);
                        }
                    }
                }
                result
            }
            _ => return Err(D3DERR_INVALIDCALL),
        };
        if colors.iter().flatten().any(|v| !v.is_finite()) {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(colors)
    }

    pub(super) fn store_colors(&mut self, colors: &[Vec4]) -> Hr<()> {
        if colors.len() != self.pixels()
            || self.locked()
            || colors.iter().flatten().any(|v| !v.is_finite())
        {
            return Err(D3DERR_INVALIDCALL);
        }
        match self.desc.format {
            A8R8G8B8 | X8R8G8B8 => {
                for (chunk, value) in self.bytes.as_chunks_mut::<4>().0.iter_mut().zip(colors) {
                    let [r, g, b, a] = rgba8(*value);
                    chunk.copy_from_slice(&[
                        b,
                        g,
                        r,
                        if self.desc.format == X8R8G8B8 { 255 } else { a },
                    ]);
                }
            }
            R32F => {
                for (chunk, value) in self.bytes.as_chunks_mut::<4>().0.iter_mut().zip(colors) {
                    chunk.copy_from_slice(&value[0].to_le_bytes());
                }
            }
            A16B16G16R16F => {
                for (chunk, value) in self.bytes.as_chunks_mut::<8>().0.iter_mut().zip(colors) {
                    for (channel, component) in chunk.as_chunks_mut::<2>().0.iter_mut().zip(value) {
                        channel.copy_from_slice(&float_to_half(*component).to_le_bytes());
                    }
                }
            }
            _ => return Err(D3DERR_INVALIDCALL),
        }
        Ok(())
    }

    pub(super) fn depth(&self) -> Hr<(Vec<f32>, Vec<u8>)> {
        if self.locked() {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut depth = Vec::with_capacity(self.pixels());
        let mut stencil = Vec::with_capacity(self.pixels());
        for chunk in self.bytes.as_chunks::<4>().0.iter() {
            let word = u32::from_le_bytes(*chunk);
            match self.desc.format {
                D24S8 => {
                    depth.push((word & 0xffffff) as f32 / 0xffffff as f32);
                    stencil.push((word >> 24) as u8);
                }
                D32F => {
                    depth.push(f32::from_bits(word));
                    stencil.push(0);
                }
                _ => return Err(D3DERR_INVALIDCALL),
            }
        }
        Ok((depth, stencil))
    }
    pub(super) fn store_depth(&mut self, depth: &[f32], stencil: &[u8]) -> Hr<()> {
        if depth.len() != self.pixels()
            || stencil.len() != self.pixels()
            || self.locked()
            || depth.iter().any(|d| !d.is_finite())
        {
            return Err(D3DERR_INVALIDCALL);
        }
        for ((chunk, depth), stencil) in self
            .bytes
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(depth)
            .zip(stencil)
        {
            let word = match self.desc.format {
                D24S8 => {
                    (depth.clamp(0.0, 1.0) * 0xffffff as f32).round_ties_even() as u32
                        | (u32::from(*stencil) << 24)
                }
                D32F => depth.to_bits(),
                _ => return Err(D3DERR_INVALIDCALL),
            };
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        Ok(())
    }
    pub(super) fn mip(&self) -> Hr<Mip> {
        Ok(Mip {
            width: self.desc.width,
            height: self.desc.height,
            pixels: self.colors()?,
        })
    }
}

pub(super) struct TextureResource {
    pub faces: Vec<Vec<ImageRef>>,
    pub pool: u32,
    pub format: u32,
    pub lod: u32,
}
impl TextureResource {
    pub(super) fn new(
        width: u32,
        height: u32,
        levels: u32,
        format: u32,
        pool: u32,
        usage: u32,
        cube: bool,
    ) -> Hr<Self> {
        if width == 0
            || height == 0
            || width > MAX_DIM
            || height > MAX_DIM
            || !texture_format(format)
            || pool > SCRATCH
            || usage & !(DYNAMIC | RENDERTARGET | DEPTHSTENCIL) != 0
            || usage & (RENDERTARGET | DEPTHSTENCIL) != 0 && pool != DEFAULT
            || usage & DYNAMIC != 0 && matches!(pool, MANAGED | SCRATCH)
            || usage & DEPTHSTENCIL != 0
            || usage & RENDERTARGET != 0 && color_format(format).is_none()
            || cube && width != height
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let full = 32 - width.max(height).leading_zeros();
        let levels = if levels == 0 { full } else { levels };
        if levels > full {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut faces = Vec::new();
        for _ in 0..if cube { 6 } else { 1 } {
            let mut images = Vec::new();
            for level in 0..levels {
                images.push(Image::new(ImageDesc {
                    width: (width >> level).max(1),
                    height: (height >> level).max(1),
                    format,
                    pool,
                    usage,
                    lockable: pool != DEFAULT || usage & DYNAMIC != 0,
                })?);
            }
            faces.push(images);
        }
        Ok(Self {
            faces,
            pool,
            format,
            lod: 0,
        })
    }
    pub(super) fn bytes_len(&self) -> usize {
        self.faces
            .iter()
            .flatten()
            .map(|image| image.lock().expect("surface").bytes.len())
            .sum()
    }
    pub(super) fn image(&self, face: usize, level: usize) -> Hr<ImageRef> {
        self.faces
            .get(face)
            .and_then(|v| v.get(level))
            .cloned()
            .ok_or(D3DERR_INVALIDCALL)
    }
    pub(super) fn decoded(&self) -> Hr<Texture> {
        let mips: Vec<Vec<Mip>> = self
            .faces
            .iter()
            .map(|face| {
                face.iter()
                    .skip(self.lod as usize)
                    .map(|image| image.lock().expect("surface").mip())
                    .collect()
            })
            .collect::<Hr<_>>()?;
        if mips.len() == 1 {
            Ok(Texture::D2(mips.into_iter().next().unwrap()))
        } else {
            Ok(Texture::Cube(
                mips.try_into().map_err(|_| D3DERR_INVALIDCALL)?,
            ))
        }
    }
}
