// SPDX-License-Identifier: GPL-3.0-or-later
// Original bounded resource profile based on the public Microsoft D3D11
// descriptor, usage, map and resource-copy contracts.
use super::{
    E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER,
    device::{typed_buffer_format, vertex_value},
};
use crate::memory::GuestMemory;
use std::collections::BTreeMap;
use xenora_dxbc::color_format::ColorFormat;

pub(super) const MAX_RESOURCE_BYTES: usize = 64 * 1024 * 1024;
pub(super) const BIND_VERTEX: u32 = 1;
pub(super) const BIND_INDEX: u32 = 2;
pub(super) const BIND_CONSTANT: u32 = 4;
pub(super) const BIND_SRV: u32 = 8;
pub(super) const BIND_RTV: u32 = 32;
pub(super) const BIND_DSV: u32 = 64;
pub(super) const BIND_UAV: u32 = 128;
const OUTPUT_BINDS: u32 = BIND_RTV | BIND_DSV | BIND_UAV;
const CPU_WRITE: u32 = 0x10000;
const CPU_READ: u32 = 0x20000;
const MISC_GENERATE_MIPS: u32 = 1;
const MISC_TEXTURE_CUBE: u32 = 4;
const MISC_STRUCTURED: u32 = 0x40;
const MISC_RAW: u32 = 0x20;
pub(super) const MISC_INDIRECT_ARGS: u32 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BufferDesc {
    pub byte_width: u32,
    pub usage: u32,
    pub bind_flags: u32,
    pub cpu_access_flags: u32,
    pub misc_flags: u32,
    pub structure_byte_stride: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Texture1dDesc {
    pub width: u32,
    pub mip_levels: u32,
    pub array_size: u32,
    pub format: u32,
    pub usage: u32,
    pub bind_flags: u32,
    pub cpu_access_flags: u32,
    pub misc_flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Texture3dDesc {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mip_levels: u32,
    pub format: u32,
    pub usage: u32,
    pub bind_flags: u32,
    pub cpu_access_flags: u32,
    pub misc_flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Texture2dDesc {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub array_size: u32,
    pub format: u32,
    pub sample_count: u32,
    pub sample_quality: u32,
    pub usage: u32,
    pub bind_flags: u32,
    pub cpu_access_flags: u32,
    pub misc_flags: u32,
}

fn read_words<const N: usize>(memory: &GuestMemory, address: u64) -> Result<[u32; N], u64> {
    if address == 0 {
        return Err(E_POINTER);
    }
    let mut words = [0; N];
    for (index, word) in words.iter_mut().enumerate() {
        let pointer = address.checked_add((index * 4) as u64).ok_or(E_POINTER)?;
        *word = memory.read_u32(pointer).map_err(|_| E_POINTER)?;
    }
    Ok(words)
}

fn write_words(memory: &mut GuestMemory, address: u64, words: &[u32]) -> Result<(), u64> {
    if address == 0 {
        return Err(E_POINTER);
    }
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    memory.write_bytes(address, &bytes).map_err(|_| E_POINTER)
}

impl BufferDesc {
    pub(super) fn read(memory: &GuestMemory, address: u64) -> Result<Self, u64> {
        let [
            byte_width,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags,
            structure_byte_stride,
        ] = read_words(memory, address)?;
        Ok(Self {
            byte_width,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags,
            structure_byte_stride,
        })
    }
}

fn mip_count(requested: u32, extent: u32) -> u32 {
    if requested == 0 && extent != 0 {
        extent.ilog2() + 1
    } else {
        requested
    }
}

impl Texture1dDesc {
    pub(super) fn read(memory: &GuestMemory, address: u64) -> Result<Self, u64> {
        let [
            width,
            mip_levels,
            array_size,
            format,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags,
        ] = read_words(memory, address)?;
        Ok(Self {
            width,
            mip_levels: mip_count(mip_levels, width),
            array_size,
            format,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags,
        })
    }
}

impl Texture3dDesc {
    pub(super) fn read(memory: &GuestMemory, address: u64) -> Result<Self, u64> {
        let [
            width,
            height,
            depth,
            mip_levels,
            format,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags,
        ] = read_words(memory, address)?;
        Ok(Self {
            width,
            height,
            depth,
            mip_levels: mip_count(mip_levels, width.max(height).max(depth)),
            format,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags,
        })
    }
}

impl Texture2dDesc {
    pub(super) fn read(memory: &GuestMemory, address: u64) -> Result<Self, u64> {
        let [
            width,
            height,
            mip_levels,
            array_size,
            format,
            sample_count,
            sample_quality,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags,
        ] = read_words(memory, address)?;
        Ok(Self {
            width,
            height,
            mip_levels: if mip_levels == 0 && width != 0 && height != 0 {
                width.max(height).ilog2() + 1
            } else {
                mip_levels
            },
            array_size,
            format,
            sample_count,
            sample_quality,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResourceDesc {
    Buffer(BufferDesc),
    Texture1d(Texture1dDesc),
    Texture2d(Texture2dDesc),
    Texture3d(Texture3dDesc),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SubresourceLayout {
    pub offset: usize,
    pub len: usize,
    pub row_pitch: usize,
    pub rows: usize,
    pub slice_pitch: usize,
    pub depth: u32,
    pub width: u32,
    pub height: u32,
    pub block_extent: usize,
    pub block_bytes: usize,
}

fn texture_block(format: u32) -> Result<(usize, usize), u64> {
    match format {
        10 => Ok((1, 8)), // R16G16B16A16_FLOAT
        26 | 28 | 39..=45 | 87 => Ok((1, 4)),
        61 => Ok((1, 1)), // R8_UNORM
        71 | 72 | 80 | 81 => Ok((4, 8)),
        74 | 75 | 77 | 78 | 83 | 84 | 95 | 96 | 98 | 99 => Ok((4, 16)),
        _ => Err(E_NOTIMPL),
    }
}

#[derive(Clone, Copy)]
struct TextureInfo {
    desc: Texture2dDesc,
    dimension: u32,
    depth: u32,
}

impl TextureInfo {
    fn mip_layout(self, mip: u32, offset: usize) -> Result<SubresourceLayout, u64> {
        let (block_extent, block_bytes) = texture_block(self.desc.format)?;
        let width = (self.desc.width >> mip).max(1);
        let height = (self.desc.height >> mip).max(1);
        let depth = (self.depth >> mip).max(1);
        let row_pitch = (width as usize)
            .div_ceil(block_extent)
            .checked_mul(block_bytes)
            .ok_or(E_OUTOFMEMORY)?;
        let rows = (height as usize).div_ceil(block_extent);
        let slice_pitch = row_pitch.checked_mul(rows).ok_or(E_OUTOFMEMORY)?;
        let len = slice_pitch
            .checked_mul(depth as usize)
            .ok_or(E_OUTOFMEMORY)?;
        Ok(SubresourceLayout {
            offset,
            len,
            row_pitch,
            rows,
            slice_pitch,
            depth,
            width,
            height,
            block_extent,
            block_bytes,
        })
    }

    fn slice_len(self) -> Result<usize, u64> {
        (0..self.desc.mip_levels).try_fold(0usize, |offset, mip| {
            offset
                .checked_add(self.mip_layout(mip, offset)?.len)
                .ok_or(E_OUTOFMEMORY)
        })
    }

    fn layout(self, index: u32) -> Result<SubresourceLayout, u64> {
        if index
            >= self
                .desc
                .mip_levels
                .checked_mul(self.desc.array_size)
                .ok_or(E_INVALIDARG)?
        {
            return Err(E_INVALIDARG);
        }
        let mip = index % self.desc.mip_levels;
        let mut offset = self
            .slice_len()?
            .checked_mul((index / self.desc.mip_levels) as usize)
            .ok_or(E_OUTOFMEMORY)?;
        for previous in 0..mip {
            offset = offset
                .checked_add(self.mip_layout(previous, offset)?.len)
                .ok_or(E_OUTOFMEMORY)?;
        }
        self.mip_layout(mip, offset)
    }
}

impl ResourceDesc {
    fn texture_info(self) -> Option<TextureInfo> {
        let (desc, dimension, depth) = match self {
            Self::Buffer(_) => return None,
            Self::Texture1d(d) => (
                Texture2dDesc {
                    width: d.width,
                    height: 1,
                    mip_levels: d.mip_levels,
                    array_size: d.array_size,
                    format: d.format,
                    sample_count: 1,
                    sample_quality: 0,
                    usage: d.usage,
                    bind_flags: d.bind_flags,
                    cpu_access_flags: d.cpu_access_flags,
                    misc_flags: d.misc_flags,
                },
                1,
                1,
            ),
            Self::Texture2d(d) => (d, 2, 1),
            Self::Texture3d(d) => (
                Texture2dDesc {
                    width: d.width,
                    height: d.height,
                    mip_levels: d.mip_levels,
                    array_size: 1,
                    format: d.format,
                    sample_count: 1,
                    sample_quality: 0,
                    usage: d.usage,
                    bind_flags: d.bind_flags,
                    cpu_access_flags: d.cpu_access_flags,
                    misc_flags: d.misc_flags,
                },
                3,
                d.depth,
            ),
        };
        Some(TextureInfo {
            desc,
            dimension,
            depth,
        })
    }

    pub(super) fn copy_compatible(self, other: Self) -> bool {
        match (self.texture_info(), other.texture_info()) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.dimension == b.dimension
                    && (a.desc.format == b.desc.format
                        || matches!(
                            (a.desc.format, b.desc.format),
                            (39..=43, 39..=43) | (44..=45, 44..=45)
                        ))
            }
            _ => false,
        }
    }

    pub(super) fn write(self, memory: &mut GuestMemory, address: u64) -> Result<(), u64> {
        match self {
            Self::Buffer(d) => write_words(
                memory,
                address,
                &[
                    d.byte_width,
                    d.usage,
                    d.bind_flags,
                    d.cpu_access_flags,
                    d.misc_flags,
                    d.structure_byte_stride,
                ],
            ),
            Self::Texture1d(d) => write_words(
                memory,
                address,
                &[
                    d.width,
                    d.mip_levels,
                    d.array_size,
                    d.format,
                    d.usage,
                    d.bind_flags,
                    d.cpu_access_flags,
                    d.misc_flags,
                ],
            ),
            Self::Texture3d(d) => write_words(
                memory,
                address,
                &[
                    d.width,
                    d.height,
                    d.depth,
                    d.mip_levels,
                    d.format,
                    d.usage,
                    d.bind_flags,
                    d.cpu_access_flags,
                    d.misc_flags,
                ],
            ),
            Self::Texture2d(d) => write_words(
                memory,
                address,
                &[
                    d.width,
                    d.height,
                    d.mip_levels,
                    d.array_size,
                    d.format,
                    d.sample_count,
                    d.sample_quality,
                    d.usage,
                    d.bind_flags,
                    d.cpu_access_flags,
                    d.misc_flags,
                ],
            ),
        }
    }

    pub(super) fn usage(self) -> u32 {
        match self {
            Self::Buffer(d) => d.usage,
            Self::Texture1d(d) => d.usage,
            Self::Texture2d(d) => d.usage,
            Self::Texture3d(d) => d.usage,
        }
    }

    pub(super) fn bind_flags(self) -> u32 {
        match self {
            Self::Buffer(d) => d.bind_flags,
            Self::Texture1d(d) => d.bind_flags,
            Self::Texture2d(d) => d.bind_flags,
            Self::Texture3d(d) => d.bind_flags,
        }
    }

    fn cpu_access_flags(self) -> u32 {
        match self {
            Self::Buffer(d) => d.cpu_access_flags,
            Self::Texture1d(d) => d.cpu_access_flags,
            Self::Texture2d(d) => d.cpu_access_flags,
            Self::Texture3d(d) => d.cpu_access_flags,
        }
    }

    fn subresource_count(self) -> u32 {
        match self {
            Self::Buffer(_) => 1,
            Self::Texture1d(desc) => desc.mip_levels * desc.array_size,
            Self::Texture2d(desc) => desc.mip_levels * desc.array_size,
            Self::Texture3d(desc) => desc.mip_levels,
        }
    }

    fn layout(self, index: u32) -> Result<SubresourceLayout, u64> {
        match self {
            Self::Buffer(desc) if index == 0 => Ok(SubresourceLayout {
                offset: 0,
                len: desc.byte_width as usize,
                row_pitch: desc.byte_width as usize,
                rows: 1,
                slice_pitch: desc.byte_width as usize,
                depth: 1,
                width: desc.byte_width,
                height: 1,
                block_extent: 1,
                block_bytes: 1,
            }),
            Self::Buffer(_) => Err(E_INVALIDARG),
            _ => self.texture_info().ok_or(E_INVALIDARG)?.layout(index),
        }
    }

    pub(super) fn byte_len(self) -> Result<usize, u64> {
        let usage = self.usage();
        let binds = self.bind_flags();
        let cpu = self.cpu_access_flags();
        if match usage {
            0 => cpu != 0,
            1 => cpu != 0 || binds & OUTPUT_BINDS != 0,
            2 => cpu != CPU_WRITE || binds & OUTPUT_BINDS != 0,
            3 => cpu == 0 || cpu & !(CPU_READ | CPU_WRITE) != 0 || binds != 0,
            _ => true,
        } {
            return Err(E_INVALIDARG);
        }
        let size = match self {
            Self::Buffer(d) => {
                if d.byte_width == 0 || binds & BIND_DSV != 0 {
                    return Err(E_INVALIDARG);
                }
                if binds
                    & !(BIND_VERTEX | BIND_INDEX | BIND_CONSTANT | BIND_SRV | BIND_RTV | BIND_UAV)
                    != 0
                {
                    return Err(E_NOTIMPL);
                }
                if binds & BIND_CONSTANT != 0
                    && (binds != BIND_CONSTANT
                        || !d.byte_width.is_multiple_of(16)
                        || d.byte_width > 65536)
                {
                    return Err(E_INVALIDARG);
                }
                if d.misc_flags & !(MISC_STRUCTURED | MISC_RAW | MISC_INDIRECT_ARGS) != 0 {
                    return Err(E_NOTIMPL);
                }
                if d.misc_flags & (MISC_STRUCTURED | MISC_RAW) == (MISC_STRUCTURED | MISC_RAW) {
                    return Err(E_INVALIDARG);
                }
                if d.misc_flags & MISC_RAW != 0 {
                    if cpu != 0
                        || d.structure_byte_stride != 0
                        || !d.byte_width.is_multiple_of(4)
                        || binds & BIND_CONSTANT != 0
                        || binds & (BIND_SRV | BIND_UAV) == 0
                    {
                        return Err(E_INVALIDARG);
                    }
                } else if d.misc_flags & MISC_STRUCTURED != 0 {
                    if cpu != 0
                        || d.structure_byte_stride == 0
                        || d.structure_byte_stride > 2048
                        || !d.structure_byte_stride.is_multiple_of(4)
                        || !d.byte_width.is_multiple_of(d.structure_byte_stride)
                        || binds & !(BIND_SRV | BIND_UAV) != 0
                    {
                        return Err(E_INVALIDARG);
                    }
                } else if d.structure_byte_stride != 0 {
                    return Err(E_INVALIDARG);
                }
                if d.misc_flags & MISC_INDIRECT_ARGS != 0
                    && (cpu != 0 || !d.byte_width.is_multiple_of(4) || binds & BIND_CONSTANT != 0)
                {
                    return Err(E_INVALIDARG);
                }
                d.byte_width as usize
            }
            _ => {
                let info = self.texture_info().ok_or(E_INVALIDARG)?;
                let d = info.desc;
                if d.width == 0
                    || d.height == 0
                    || info.depth == 0
                    || d.array_size == 0
                    || d.sample_count == 0
                {
                    return Err(E_INVALIDARG);
                }
                if d.width > 4096
                    || d.height > 4096
                    || info.depth > 2048
                    || (info.dimension == 3 && (d.width > 2048 || d.height > 2048))
                    || d.array_size > 2048
                    || d.sample_count != 1
                    || d.sample_quality != 0
                    || d.misc_flags & !(MISC_GENERATE_MIPS | MISC_TEXTURE_CUBE) != 0
                {
                    return Err(E_NOTIMPL);
                }
                if binds & !(BIND_SRV | BIND_RTV | BIND_DSV | BIND_UAV) != 0 {
                    return Err(E_NOTIMPL);
                }
                if d.mip_levels == 0
                    || d.mip_levels > d.width.max(d.height).max(info.depth).ilog2() + 1
                {
                    return Err(E_INVALIDARG);
                }
                let (block_extent, _) = texture_block(d.format)?;
                if block_extent == 4
                    && (info.dimension == 1
                        || binds & OUTPUT_BINDS != 0
                        || !d.width.is_multiple_of(4)
                        || !d.height.is_multiple_of(4))
                {
                    return Err(E_INVALIDARG);
                }
                if d.misc_flags & MISC_TEXTURE_CUBE != 0
                    && (info.dimension != 2
                        || d.width != d.height
                        || !d.array_size.is_multiple_of(6))
                {
                    return Err(E_INVALIDARG);
                }
                if d.misc_flags != 0 && cpu != 0 {
                    return Err(E_INVALIDARG);
                }
                if usage == 2 && (d.mip_levels != 1 || d.array_size != 1) {
                    return Err(E_NOTIMPL);
                }
                if d.misc_flags & MISC_GENERATE_MIPS != 0
                    && (info.dimension != 2
                        || usage != 0
                        || binds & (BIND_SRV | BIND_RTV) != BIND_SRV | BIND_RTV
                        || !matches!(d.format, 28 | 87 | 10 | 26 | 41 | 61))
                {
                    return Err(E_INVALIDARG);
                }
                if info.dimension == 3 && (binds & BIND_DSV != 0 || matches!(d.format, 40 | 45)) {
                    return Err(E_INVALIDARG);
                }
                if matches!(d.format, 40 | 45) {
                    if binds & !BIND_DSV != 0 || cpu != 0 {
                        return Err(E_INVALIDARG);
                    }
                } else if d.format == 39 {
                    // R32_TYPELESS can supply D32_FLOAT and R32_FLOAT views.
                    // Other reinterpretations are outside this profile.
                    if binds & !(BIND_DSV | BIND_SRV) != 0 || (binds & BIND_DSV != 0 && cpu != 0) {
                        return Err(E_INVALIDARG);
                    }
                } else if d.format == 44 {
                    // Packed R24G8_TYPELESS storage is admitted only for 2D
                    // depth/stencil views and read-only staging copies.
                    if info.dimension != 2
                        || d.misc_flags != 0
                        || !((usage == 0 && binds == BIND_DSV) || (usage == 3 && cpu == CPU_READ))
                    {
                        return Err(E_INVALIDARG);
                    }
                } else if binds & BIND_DSV != 0 {
                    return Err(E_INVALIDARG);
                }
                if d.format == 87 && binds & BIND_UAV != 0 {
                    return Err(E_NOTIMPL);
                }
                info.slice_len()?
                    .checked_mul(d.array_size as usize)
                    .ok_or(E_OUTOFMEMORY)?
            }
        };
        if size > MAX_RESOURCE_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        Ok(size)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MapState {
    pub context: u64,
    pub address: u64,
    pub map_type: u32,
}

/// Immutable host copy of a guest upload. Recording captures source bytes
/// immediately, while the destination interval is updated during replay.
#[derive(Clone)]
pub(super) struct Upload {
    pub data: std::sync::Arc<[u8]>,
    pub offset: usize,
    pub row_bytes: usize,
    pub row_pitch: usize,
    pub rows: usize,
    pub slice_pitch: usize,
}

impl Upload {
    pub(super) fn apply(&self, destination: &mut [u8]) -> Result<(), u64> {
        if self.data.is_empty() {
            return Ok(());
        }
        for (index, row) in self.data.chunks_exact(self.row_bytes).enumerate() {
            let row_offset = (index % self.rows)
                .checked_mul(self.row_pitch)
                .ok_or(E_INVALIDARG)?;
            let slice = (index / self.rows)
                .checked_mul(self.slice_pitch)
                .ok_or(E_INVALIDARG)?;
            let offset = self
                .offset
                .checked_add(row_offset)
                .and_then(|v| v.checked_add(slice))
                .ok_or(E_INVALIDARG)?;
            let end = offset.checked_add(self.row_bytes).ok_or(E_INVALIDARG)?;
            destination
                .get_mut(offset..end)
                .ok_or(E_INVALIDARG)?
                .copy_from_slice(row);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct Resource {
    pub desc: ResourceDesc,
    pub bytes: Vec<u8>,
    pub mapped: BTreeMap<u32, MapState>,
}

fn zeroed(size: usize) -> Result<Vec<u8>, u64> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
    bytes.resize(size, 0);
    Ok(bytes)
}

fn read_data(
    memory: &GuestMemory,
    address: u64,
    row_bytes: usize,
    rows: usize,
    source_pitch: u32,
    depth: u32,
    source_slice_pitch: u32,
) -> Result<Vec<u8>, u64> {
    if address == 0 {
        return Err(E_POINTER);
    }
    let pitch = if rows == 1 {
        row_bytes
    } else {
        source_pitch as usize
    };
    if pitch < row_bytes {
        return Err(E_INVALIDARG);
    }
    let required_slice = pitch
        .checked_mul(rows.saturating_sub(1))
        .and_then(|span| span.checked_add(row_bytes))
        .ok_or(E_INVALIDARG)?;
    if depth > 1 && (source_slice_pitch as usize) < required_slice {
        return Err(E_INVALIDARG);
    }
    let mut bytes = zeroed(
        row_bytes
            .checked_mul(rows)
            .and_then(|v| v.checked_mul(depth as usize))
            .ok_or(E_OUTOFMEMORY)?,
    )?;
    for (index, row) in bytes.chunks_exact_mut(row_bytes).enumerate() {
        let offset = ((index % rows) as u64)
            .checked_mul(pitch as u64)
            .and_then(|v| v.checked_add((index / rows) as u64 * u64::from(source_slice_pitch)))
            .ok_or(E_POINTER)?;
        let pointer = address.checked_add(offset).ok_or(E_POINTER)?;
        memory.read_bytes(pointer, row).map_err(|_| E_POINTER)?;
    }
    Ok(bytes)
}

fn decode_bc_rgba8(format: u32, block: &[u8]) -> Result<[[u8; 4]; 16], u64> {
    use xenora_texture::{
        bc7_mode, decode_bc1, decode_bc2, decode_bc3, decode_bc4_unorm, decode_bc5_unorm,
        decode_bc7,
    };
    Ok(match format {
        71 => decode_bc1(block.try_into().map_err(|_| E_INVALIDARG)?),
        74 => decode_bc2(block.try_into().map_err(|_| E_INVALIDARG)?),
        77 => decode_bc3(block.try_into().map_err(|_| E_INVALIDARG)?),
        80 => decode_bc4_unorm(block.try_into().map_err(|_| E_INVALIDARG)?).map(|r| [r, 0, 0, 255]),
        83 => decode_bc5_unorm(block.try_into().map_err(|_| E_INVALIDARG)?)
            .map(|[r, g]| [r, g, 0, 255]),
        98 => {
            let block: [u8; 16] = block.try_into().map_err(|_| E_INVALIDARG)?;
            if bc7_mode(&block).is_none() {
                return Err(E_INVALIDARG);
            }
            decode_bc7(block)
        }
        _ => return Err(E_NOTIMPL),
    })
}

fn decode_rgba8_level(
    format: u32,
    layout: SubresourceLayout,
    bytes: &[u8],
) -> Result<Vec<u8>, u64> {
    let bytes = bytes
        .get(layout.offset..layout.offset + layout.len)
        .ok_or(E_INVALIDARG)?;
    let (width, height, depth) = (
        layout.width as usize,
        layout.height as usize,
        layout.depth as usize,
    );
    Ok(match format {
        28 => bytes.to_vec(),
        87 => {
            let mut rgba = bytes.to_vec();
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            rgba
        }
        61 => bytes.iter().flat_map(|&r| [r, 0, 0, 255]).collect(),
        71 | 74 | 77 | 80 | 83 | 98 => {
            let mut rgba = zeroed(width * height * depth * 4)?;
            for z in 0..depth {
                for row in 0..layout.rows {
                    for col in 0..width.div_ceil(4) {
                        let offset = z * layout.slice_pitch
                            + row * layout.row_pitch
                            + col * layout.block_bytes;
                        let block = &bytes[offset..offset + layout.block_bytes];
                        let pixels = decode_bc_rgba8(format, block)?;
                        for (index, pixel) in pixels.iter().enumerate() {
                            let x = col * 4 + index % 4;
                            let y = row * 4 + index / 4;
                            if x < width && y < height {
                                let offset = ((z * height + y) * width + x) * 4;
                                rgba[offset..offset + 4].copy_from_slice(pixel);
                            }
                        }
                    }
                }
            }
            rgba
        }
        _ => return Err(E_NOTIMPL),
    })
}

// The sRGB variants use the same compressed bit layout as their UNORM
// counterpart. D3D11.3 sections 3.2.3.7 and 19.1.3.2 define the nonlinear
// RGB transfer before texture filtering, with alpha remaining linear.
fn srgb_block_base(format: u32) -> Option<u32> {
    match format {
        72 => Some(71),
        75 => Some(74),
        78 => Some(77),
        99 => Some(98),
        _ => None,
    }
}

fn srgb_to_linear(encoded: u8) -> f32 {
    let c = f64::from(encoded) / 255.0;
    if c <= 0.04045 {
        (c / 12.92) as f32
    } else {
        ((c + 0.055) / 1.055).powf(2.4) as f32
    }
}

fn decode_formatted_level(
    format: u32,
    codec: ColorFormat,
    layout: SubresourceLayout,
    bytes: &[u8],
) -> Result<Vec<u8>, u64> {
    use xenora_texture::{
        decode_bc4_snorm, decode_bc5_snorm, decode_bc6h_sfloat, decode_bc6h_ufloat,
    };
    let source = bytes
        .get(layout.offset..layout.offset + layout.len)
        .ok_or(E_INVALIDARG)?;
    if let Some(base_format) = srgb_block_base(format) {
        let rgba = decode_rgba8_level(base_format, layout, bytes)?;
        let size = codec.bytes_per_pixel();
        let mut packed = zeroed((rgba.len() / 4).checked_mul(size).ok_or(E_OUTOFMEMORY)?)?;
        for (pixel, output) in rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(packed.chunks_exact_mut(size))
        {
            let linear = [
                srgb_to_linear(pixel[0]),
                srgb_to_linear(pixel[1]),
                srgb_to_linear(pixel[2]),
                f32::from(pixel[3]) / 255.0,
            ];
            codec.encode(linear, output, 15).map_err(|_| E_INVALIDARG)?;
        }
        return Ok(packed);
    }
    if !matches!(format, 95 | 96 | 81 | 84) {
        let mut packed = Vec::new();
        packed
            .try_reserve_exact(source.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        packed.extend_from_slice(source);
        return Ok(packed);
    }
    let width = layout.width as usize;
    let height = layout.height as usize;
    let pixel_size = codec.bytes_per_pixel();
    let mut packed = zeroed(width * height * pixel_size)?;
    for row in 0..layout.rows {
        for col in 0..width.div_ceil(4) {
            let offset = row * layout.row_pitch + col * layout.block_bytes;
            let block = &source[offset..offset + layout.block_bytes];
            if matches!(format, 81 | 84) {
                let red_green = if format == 81 {
                    decode_bc4_snorm(block.try_into().map_err(|_| E_INVALIDARG)?).map(|r| [r, 0])
                } else {
                    decode_bc5_snorm(block.try_into().map_err(|_| E_INVALIDARG)?)
                };
                for (index, [red, green]) in red_green.into_iter().enumerate() {
                    let x = col * 4 + index % 4;
                    let y = row * 4 + index / 4;
                    if x < width && y < height {
                        let offset = (y * width + x) * pixel_size;
                        let normalized = [
                            f32::from(red.max(-127)) / 127.0,
                            f32::from(green.max(-127)) / 127.0,
                            0.0,
                            1.0,
                        ];
                        codec
                            .encode(normalized, &mut packed[offset..offset + pixel_size], 15)
                            .map_err(|_| E_INVALIDARG)?;
                    }
                }
            } else {
                let block: [u8; 16] = block.try_into().map_err(|_| E_INVALIDARG)?;
                let rgb = if format == 95 {
                    decode_bc6h_ufloat(block)
                } else {
                    decode_bc6h_sfloat(block)
                }
                .map_err(|_| E_INVALIDARG)?;
                for (index, [r, g, b]) in rgb.into_iter().enumerate() {
                    let x = col * 4 + index % 4;
                    let y = row * 4 + index / 4;
                    if x < width && y < height {
                        let offset = (y * width + x) * pixel_size;
                        for (field, bits) in packed[offset..offset + pixel_size]
                            .as_chunks_mut::<2>()
                            .0
                            .iter_mut()
                            .zip([r, g, b, 0x3c00])
                        {
                            *field = bits.to_le_bytes();
                        }
                    }
                }
            }
        }
    }
    Ok(packed)
}

impl Resource {
    pub(super) fn create(
        desc: ResourceDesc,
        initial_data_ptr: u64,
        memory: &GuestMemory,
    ) -> Result<Self, u64> {
        let size = desc.byte_len()?;
        if initial_data_ptr == 0 && desc.usage() == 1 {
            return Err(E_INVALIDARG);
        }
        let mut bytes = zeroed(size)?;
        if initial_data_ptr != 0 {
            // D3D11_SUBRESOURCE_DATA is 16 bytes in Win64. Array elements
            // are ordered mip-first, then array slice.
            for index in 0..desc.subresource_count() {
                let entry = initial_data_ptr
                    .checked_add(u64::from(index) * 16)
                    .ok_or(E_POINTER)?;
                let [low, high, pitch, depth_pitch] = read_words(memory, entry)?;
                let address = u64::from(low) | u64::from(high) << 32;
                let layout = desc.layout(index)?;
                if matches!(
                    desc,
                    ResourceDesc::Texture2d(_) | ResourceDesc::Texture3d(_)
                ) && (pitch as usize) < layout.row_pitch
                {
                    return Err(E_INVALIDARG);
                }
                let data = read_data(
                    memory,
                    address,
                    layout.row_pitch,
                    layout.rows,
                    pitch,
                    layout.depth,
                    depth_pitch,
                )?;
                bytes[layout.offset..layout.offset + layout.len].copy_from_slice(&data);
            }
        }
        Ok(Self {
            desc,
            bytes,
            mapped: BTreeMap::new(),
        })
    }

    pub(super) fn subresource(&self, index: u32) -> Result<SubresourceLayout, u64> {
        let layout = self.desc.layout(index)?;
        if layout.offset.checked_add(layout.len).ok_or(E_INVALIDARG)? > self.bytes.len() {
            return Err(E_INVALIDARG);
        }
        Ok(layout)
    }

    /// Enumerate only the backing ranges identified by a texture output
    /// view. 3D output views can restrict the volume's W slices.
    pub(super) fn output_layouts(&self, view: ViewDesc) -> Result<Vec<SubresourceLayout>, u64> {
        let info = self.desc.texture_info().ok_or(E_INVALIDARG)?;
        if view.num_elements != 1 || view.first_element >= info.desc.mip_levels {
            return Err(E_INVALIDARG);
        }
        if info.dimension == 3 {
            let mut layout = self.subresource(view.first_element)?;
            checked_range(view.first_slice, view.slice_count, layout.depth)?;
            layout.offset += view.first_slice as usize * layout.slice_pitch;
            layout.depth = view.slice_count;
            layout.len = layout.depth as usize * layout.slice_pitch;
            return Ok(vec![layout]);
        }
        checked_range(view.first_slice, view.slice_count, info.desc.array_size)?;
        (view.first_slice..view.first_slice + view.slice_count)
            .map(|slice| self.subresource(slice * info.desc.mip_levels + view.first_element))
            .collect()
    }

    /// Decode the selected shader-view mip into the admitted RGBA8 sampler
    /// profile. Resource storage remains byte-exact, including BC blocks.
    pub(super) fn sampled_rgba8(
        &self,
        bytes: &[u8],
        mip: u32,
    ) -> Result<(usize, usize, Vec<u8>), u64> {
        let ResourceDesc::Texture2d(desc) = self.desc else {
            return Err(E_INVALIDARG);
        };
        if desc.array_size != 1 {
            return Err(E_NOTIMPL);
        }
        let layout = self.subresource(mip)?;
        let rgba = decode_rgba8_level(desc.format, layout, bytes)?;
        Ok((layout.width as usize, layout.height as usize, rgba))
    }

    /// Convert the selected texture view into logical tightly packed RGBA8
    /// mip levels. The view's first mip and face/array slice become local
    /// mip/layer zero. One volume subresource contains all of its W slices.
    pub(super) fn sampled_dimensional(
        &self,
        bytes: &[u8],
        view: ViewDesc,
    ) -> Result<xenora_dxbc::dimensional_texture::DimensionalTexture, u64> {
        use xenora_dxbc::dimensional_texture::{
            DimensionalTexture, TextureDimension, TextureLevel,
        };
        let info = self.desc.texture_info().ok_or(E_INVALIDARG)?;
        let dimension = match (info.dimension, view.dimension) {
            (1, 2) => TextureDimension::One,
            (2, 4) => TextureDimension::Two,
            (2, 5) => TextureDimension::TwoArray,
            (2, 9) => TextureDimension::Cube,
            (3, 8) => TextureDimension::Three,
            _ => return Err(E_NOTIMPL),
        };
        let count = checked_range(view.first_element, view.num_elements, info.desc.mip_levels)?;
        if info.dimension == 3 {
            if view.first_slice != 0 || view.slice_count != 1 {
                return Err(E_INVALIDARG);
            }
        } else {
            checked_range(view.first_slice, view.slice_count, info.desc.array_size)?;
        }
        let mut levels = Vec::with_capacity(count as usize);
        let mut total = 0usize;
        for mip in view.first_element..view.first_element + count {
            let first = self.subresource(view.first_slice * info.desc.mip_levels + mip)?;
            let depth = if info.dimension == 3 {
                first.depth
            } else {
                view.slice_count
            };
            let width = first.width as usize;
            let height = first.height as usize;
            let size = width
                .checked_mul(height)
                .and_then(|v| v.checked_mul(depth as usize))
                .and_then(|v| v.checked_mul(4))
                .ok_or(E_OUTOFMEMORY)?;
            total = total
                .checked_add(size)
                .filter(|&v| v <= MAX_RESOURCE_BYTES)
                .ok_or(E_OUTOFMEMORY)?;
            let mut rgba8 = Vec::new();
            rgba8.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
            for slice in view.first_slice..view.first_slice + view.slice_count {
                let layout = self.subresource(slice * info.desc.mip_levels + mip)?;
                rgba8.extend_from_slice(&decode_rgba8_level(view.format, layout, bytes)?);
            }
            levels.push(TextureLevel {
                width,
                height,
                depth: depth as usize,
                rgba8,
            });
        }
        let texture = DimensionalTexture { dimension, levels };
        texture.validate().map_err(|_| E_INVALIDARG)?;
        Ok(texture)
    }

    /// Expand the selected typed Buffer SRV into four DWORDs per element.
    /// SM5 ld preserves float32 bits and supplies zero/one missing channels
    /// in the resource's numeric representation (D3D11.3 §22.4.6).
    pub(super) fn typed_buffer_words(
        &self,
        bytes: &[u8],
        view: ViewDesc,
        return_types: u32,
    ) -> Result<Vec<u32>, u64> {
        let ResourceDesc::Buffer(desc) = self.desc else {
            return Err(E_INVALIDARG);
        };
        let (width, expected_types) = typed_buffer_format(view.format).ok_or(E_NOTIMPL)?;
        // Normalized formats deliver float32 values. Accept a uniform FLOAT
        // declaration as well as the matching UNORM or SNORM declaration.
        if desc.misc_flags & MISC_STRUCTURED != 0
            || view.dimension != 1
            || view.flags != 0
            || view.num_elements == 0
            || (return_types != expected_types
                && !(return_types == 0x5555 && matches!(expected_types, 0x1111 | 0x2222)))
        {
            return Err(E_INVALIDARG);
        }
        let count = view.num_elements as usize;
        let output_words = count
            .checked_mul(4)
            .filter(|&n| n <= 65_536)
            .ok_or(E_INVALIDARG)?;
        let width = width as usize;
        let start = (view.first_element as usize)
            .checked_mul(width)
            .ok_or(E_INVALIDARG)?;
        let end = count
            .checked_mul(width)
            .and_then(|len| start.checked_add(len))
            .ok_or(E_INVALIDARG)?;
        if end > desc.byte_width as usize {
            return Err(E_INVALIDARG);
        }
        let selected = bytes.get(start..end).ok_or(E_INVALIDARG)?;
        let mut words = Vec::new();
        words
            .try_reserve_exact(output_words)
            .map_err(|_| E_OUTOFMEMORY)?;
        for element in selected.chunks_exact(width) {
            words.extend(vertex_value(element, view.format)?.map(f32::to_bits));
        }
        Ok(words)
    }

    /// Preserve the typed bytes and view-relative mip levels for ordinary
    /// scalar and HDR 2D shader resources.
    pub(super) fn sampled_formatted(
        &self,
        bytes: &[u8],
        view: ViewDesc,
    ) -> Result<xenora_dxbc::dimensional_texture::FormattedTexture, u64> {
        use xenora_dxbc::dimensional_texture::{FormattedTexture, FormattedTextureLevel};
        let ResourceDesc::Texture2d(desc) = self.desc else {
            return Err(E_NOTIMPL);
        };
        if desc.array_size != 1
            || view.dimension != 4
            || view.first_slice != 0
            || view.slice_count != 1
        {
            return Err(E_NOTIMPL);
        }
        let format = match view.format {
            10 | 95 | 96 => ColorFormat::Rgba16Float,
            26 => ColorFormat::R11G11B10Float,
            41 | 81 => ColorFormat::R32Float,
            72 | 75 | 78 | 84 | 99 => ColorFormat::Rgba32Float,
            61 => ColorFormat::R8Unorm,
            _ => return Err(E_NOTIMPL),
        };
        let count = checked_range(view.first_element, view.num_elements, desc.mip_levels)?;
        let mut levels = Vec::with_capacity(count as usize);
        let mut total = 0usize;
        for mip in view.first_element..view.first_element + count {
            let layout = self.subresource(mip)?;
            let size = (layout.width as usize)
                .checked_mul(layout.height as usize)
                .and_then(|size| size.checked_mul(format.bytes_per_pixel()))
                .ok_or(E_OUTOFMEMORY)?;
            total = total
                .checked_add(size)
                .filter(|&size| size <= MAX_RESOURCE_BYTES)
                .ok_or(E_OUTOFMEMORY)?;
            let packed = decode_formatted_level(view.format, format, layout, bytes)?;
            if packed.len() != size {
                return Err(E_INVALIDARG);
            }
            for pixel in packed.chunks_exact(format.bytes_per_pixel()) {
                format.decode(pixel).map_err(|_| E_INVALIDARG)?;
            }
            levels.push(FormattedTextureLevel {
                width: layout.width as usize,
                height: layout.height as usize,
                bytes: packed,
            });
        }
        let texture = FormattedTexture { format, levels };
        texture.validate().map_err(|_| E_INVALIDARG)?;
        Ok(texture)
    }

    /// Deterministic CPU box mip generation for a contiguous typed color
    /// range. The operation preserves levels outside the supplied SRV.
    pub(super) fn generate_mips(&mut self, view: ViewDesc) -> Result<(), u64> {
        let ResourceDesc::Texture2d(desc) = self.desc else {
            return Err(E_INVALIDARG);
        };
        if !self.mapped.is_empty()
            || desc.usage != 0
            || desc.misc_flags & MISC_TEXTURE_CUBE != 0
            || !matches!(view.dimension, 4 | 5)
            || desc.misc_flags & MISC_GENERATE_MIPS == 0
            || view.format != desc.format
        {
            return Err(E_INVALIDARG);
        }
        let slices = checked_range(view.first_slice, view.slice_count, desc.array_size)?;
        let first_slice = view.first_slice;
        let slice_end = first_slice + slices;
        let end = view
            .first_element
            .checked_add(view.num_elements)
            .ok_or(E_INVALIDARG)?;
        if view.num_elements == 0 || end > desc.mip_levels {
            return Err(E_INVALIDARG);
        }
        let format = match desc.format {
            28 | 87 => ColorFormat::Rgba8,
            10 => ColorFormat::Rgba16Float,
            26 => ColorFormat::R11G11B10Float,
            41 => ColorFormat::R32Float,
            61 => ColorFormat::R8Unorm,
            _ => return Err(E_INVALIDARG),
        };
        let pixel_size = format.bytes_per_pixel();
        if !matches!(format, ColorFormat::Rgba8 | ColorFormat::R8Unorm) {
            // Validate the entire source before touching any destination.
            // Later levels derive solely from these finite values.
            for slice in first_slice..slice_end {
                let src = self.subresource(slice * desc.mip_levels + view.first_element)?;
                for pixel in self.bytes[src.offset..src.offset + src.len].chunks_exact(pixel_size) {
                    format.decode(pixel).map_err(|_| E_INVALIDARG)?;
                }
            }
        }
        for slice in first_slice..slice_end {
            let first = slice * desc.mip_levels;
            for mip in view.first_element + 1..end {
                let src = self.subresource(first + mip - 1)?;
                let dst = self.subresource(first + mip)?;
                // Center-aligned box reduction. Include odd-extent edge texels
                // by partitioning source rows/columns proportionally.
                for y in 0..dst.height as usize {
                    let y0 = y * src.height as usize / dst.height as usize;
                    let y1 = (y + 1) * src.height as usize / dst.height as usize;
                    for x in 0..dst.width as usize {
                        let x0 = x * src.width as usize / dst.width as usize;
                        let x1 = (x + 1) * src.width as usize / dst.width as usize;
                        let count = ((x1 - x0) * (y1 - y0)) as u32;
                        let offset = dst.offset + y * dst.row_pitch + x * pixel_size;
                        if matches!(format, ColorFormat::Rgba8 | ColorFormat::R8Unorm) {
                            let mut channels = [0u32; 4];
                            for sy in y0..y1 {
                                for sx in x0..x1 {
                                    let source = src.offset + sy * src.row_pitch + sx * pixel_size;
                                    for (sum, value) in channels
                                        .iter_mut()
                                        .zip(&self.bytes[source..source + pixel_size])
                                    {
                                        *sum += u32::from(*value);
                                    }
                                }
                            }
                            for (value, sum) in self.bytes[offset..offset + pixel_size]
                                .iter_mut()
                                .zip(channels)
                            {
                                *value = ((sum + count / 2) / count) as u8;
                            }
                        } else {
                            let mut channels = [0.0f64; 4];
                            for sy in y0..y1 {
                                for sx in x0..x1 {
                                    let source = src.offset + sy * src.row_pitch + sx * pixel_size;
                                    let pixel = format
                                        .decode(&self.bytes[source..source + pixel_size])
                                        .map_err(|_| E_INVALIDARG)?;
                                    for (sum, value) in channels.iter_mut().zip(pixel) {
                                        *sum += f64::from(value);
                                    }
                                }
                            }
                            let averaged = channels.map(|sum| (sum / f64::from(count)) as f32);
                            format
                                .encode(averaged, &mut self.bytes[offset..offset + pixel_size], 15)
                                .map_err(|_| E_INVALIDARG)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn validate_map(
        &self,
        subresource: u32,
        map_type: u32,
        map_flags: u32,
    ) -> Result<(), u64> {
        self.subresource(subresource)?;
        if self.mapped.contains_key(&subresource) || map_flags & !0x100000 != 0 {
            return Err(E_INVALIDARG);
        }
        let cpu = self.desc.cpu_access_flags();
        let usage = self.desc.usage();
        let valid = match map_type {
            1 => cpu & CPU_READ != 0,
            2 => usage == 3 && cpu & CPU_WRITE != 0,
            3 => cpu == CPU_READ | CPU_WRITE,
            4 => usage == 2 && cpu == CPU_WRITE,
            5 => {
                usage == 2
                    && cpu == CPU_WRITE
                    && matches!(self.desc, ResourceDesc::Buffer(d) if d.bind_flags & (BIND_VERTEX | BIND_INDEX) != 0 && d.bind_flags & !(BIND_VERTEX | BIND_INDEX) == 0)
            }
            _ => false,
        };
        if !valid || (map_flags != 0 && matches!(map_type, 4 | 5)) {
            return Err(E_INVALIDARG);
        }
        Ok(())
    }

    pub(super) fn validate_copy(&self, source: &Self) -> Result<(), u64> {
        if std::ptr::eq(self, source)
            || !self.mapped.is_empty()
            || !source.mapped.is_empty()
            || self.desc.usage() == 1
        {
            return Err(E_INVALIDARG);
        }
        let same_shape = match (self.desc.texture_info(), source.desc.texture_info()) {
            (None, None) => self.bytes.len() == source.bytes.len(),
            (Some(a), Some(b)) => {
                self.desc.copy_compatible(source.desc)
                    && a.desc.width == b.desc.width
                    && a.desc.height == b.desc.height
                    && a.depth == b.depth
                    && a.desc.mip_levels == b.desc.mip_levels
                    && a.desc.array_size == b.desc.array_size
            }
            _ => false,
        };
        if !same_shape {
            return Err(E_INVALIDARG);
        }
        Ok(())
    }

    pub(super) fn prepare_update(
        &self,
        memory: &GuestMemory,
        subresource: u32,
        box_ptr: u64,
        data_ptr: u64,
        row_pitch: u32,
        depth_pitch: u32,
    ) -> Result<Upload, u64> {
        if !self.mapped.is_empty()
            || self.desc.usage() != 0
            || self.desc.bind_flags() & BIND_DSV != 0
        {
            return Err(E_INVALIDARG);
        }
        if box_ptr != 0 && self.desc.bind_flags() & BIND_CONSTANT != 0 {
            return Err(E_INVALIDARG);
        }
        let layout = self.subresource(subresource)?;
        let width = layout.width;
        let height = layout.height;
        let [left, top, front, right, bottom, back] = if box_ptr == 0 {
            [0, 0, 0, width, height, layout.depth]
        } else {
            read_words(memory, box_ptr)?
        };
        if left >= right || top >= bottom || front >= back {
            return Ok(Upload {
                data: Vec::new().into(),
                offset: 0,
                row_bytes: 0,
                row_pitch: 0,
                rows: 0,
                slice_pitch: 0,
            });
        }
        if right > width || bottom > height || back > layout.depth {
            return Err(E_INVALIDARG);
        }
        let block = layout.block_extent as u32;
        if !left.is_multiple_of(block)
            || !top.is_multiple_of(block)
            || (right != width && !right.is_multiple_of(block))
            || (bottom != height && !bottom.is_multiple_of(block))
        {
            return Err(E_INVALIDARG);
        }
        let row_bytes =
            ((right - left) as usize).div_ceil(layout.block_extent) * layout.block_bytes;
        let rows = ((bottom - top) as usize).div_ceil(layout.block_extent);
        if matches!(
            self.desc,
            ResourceDesc::Texture2d(_) | ResourceDesc::Texture3d(_)
        ) && row_pitch < row_bytes as u32
        {
            return Err(E_INVALIDARG);
        }
        let data = read_data(
            memory,
            data_ptr,
            row_bytes,
            rows,
            row_pitch,
            back - front,
            depth_pitch,
        )?;
        let offset = layout.offset
            + front as usize * layout.slice_pitch
            + top as usize / layout.block_extent * layout.row_pitch
            + left as usize / layout.block_extent * layout.block_bytes;
        Ok(Upload {
            data: data.into(),
            offset,
            row_bytes,
            row_pitch: layout.row_pitch,
            rows,
            slice_pitch: layout.slice_pitch,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ViewKind {
    Srv,
    Rtv,
    Dsv,
    Uav,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ViewDesc {
    pub format: u32,
    pub dimension: u32,
    pub first_element: u32,
    pub num_elements: u32,
    pub flags: u32,
    pub first_slice: u32,
    pub slice_count: u32,
}

fn checked_range(first: u32, count: u32, maximum: u32) -> Result<u32, u64> {
    let remaining = maximum.checked_sub(first).ok_or(E_INVALIDARG)?;
    let count = if count == u32::MAX { remaining } else { count };
    if count == 0 || count > remaining {
        return Err(E_INVALIDARG);
    }
    Ok(count)
}

impl ViewDesc {
    pub(super) fn read(
        resource: &Resource,
        kind: ViewKind,
        memory: &GuestMemory,
        address: u64,
    ) -> Result<Self, u64> {
        let bind = match kind {
            ViewKind::Srv => BIND_SRV,
            ViewKind::Rtv => BIND_RTV,
            ViewKind::Dsv => BIND_DSV,
            ViewKind::Uav => BIND_UAV,
        };
        if resource.desc.bind_flags() & bind == 0 {
            return Err(E_INVALIDARG);
        }
        match resource.desc {
            ResourceDesc::Buffer(d) => {
                if address == 0
                    && d.misc_flags & MISC_STRUCTURED != 0
                    && matches!(kind, ViewKind::Srv | ViewKind::Uav)
                {
                    return Ok(Self {
                        format: 0,
                        dimension: 1,
                        first_element: 0,
                        num_elements: d.byte_width / d.structure_byte_stride,
                        flags: 0,
                        first_slice: 0,
                        slice_count: 1,
                    });
                }
                if address == 0 || kind == ViewKind::Dsv {
                    return Err(E_INVALIDARG);
                }
                let [format, dimension, first_element, num_elements] = read_words(memory, address)?;
                let raw_srv = kind == ViewKind::Srv && dimension == 11;
                if dimension != 1 && !raw_srv {
                    return Err(E_NOTIMPL);
                }
                let flags = if kind == ViewKind::Uav || raw_srv {
                    memory
                        .read_u32(address.checked_add(16).ok_or(E_POINTER)?)
                        .map_err(|_| E_POINTER)?
                } else {
                    0
                };
                if !matches!(flags, 0 | 1 | 2 | 4)
                    || flags > 1 && (kind != ViewKind::Uav || d.misc_flags & MISC_STRUCTURED == 0)
                {
                    return Err(E_INVALIDARG);
                }
                let stride = if flags == 1 || raw_srv {
                    if format != 39 || flags != 1 || d.misc_flags & MISC_RAW == 0 {
                        return Err(E_INVALIDARG);
                    }
                    4
                } else if d.misc_flags & MISC_STRUCTURED != 0 {
                    if format != 0 || kind == ViewKind::Rtv {
                        return Err(E_INVALIDARG);
                    }
                    d.structure_byte_stride
                } else if kind == ViewKind::Srv {
                    typed_buffer_format(format).ok_or(E_NOTIMPL)?.0
                } else {
                    if !matches!(format, 28 | 41 | 42 | 43) {
                        return Err(E_NOTIMPL);
                    }
                    4
                };
                if num_elements == 0
                    || first_element
                        .checked_add(num_elements)
                        .ok_or(E_INVALIDARG)?
                        > d.byte_width / stride
                {
                    return Err(E_INVALIDARG);
                }
                Ok(Self {
                    format,
                    dimension,
                    first_element,
                    num_elements,
                    flags,
                    first_slice: 0,
                    slice_count: 1,
                })
            }
            _ => Self::read_texture(
                resource.desc.texture_info().ok_or(E_INVALIDARG)?,
                kind,
                memory,
                address,
            ),
        }
    }
    fn read_texture(
        info: TextureInfo,
        kind: ViewKind,
        memory: &GuestMemory,
        address: u64,
    ) -> Result<Self, u64> {
        let d = info.desc;
        let (single, array) = match (info.dimension, kind) {
            (1, ViewKind::Dsv) => (1, Some(2)),
            (2, ViewKind::Dsv) => (3, Some(4)),
            (1, _) => (2, Some(3)),
            (2, _) => (4, Some(5)),
            (3, ViewKind::Dsv) => return Err(E_INVALIDARG),
            (3, _) => (8, None),
            _ => return Err(E_INVALIDARG),
        };
        let cube =
            info.dimension == 2 && d.misc_flags & MISC_TEXTURE_CUBE != 0 && kind == ViewKind::Srv;
        let default_dimension = if cube {
            if d.array_size == 6 { 9 } else { 10 }
        } else if d.array_size > 1 {
            array.ok_or(E_INVALIDARG)?
        } else {
            single
        };
        let mut default = [0u32; 6];
        default[0] = d.format;
        default[1] = default_dimension;
        if kind == ViewKind::Srv {
            default[3] = d.mip_levels;
            default[5] = if cube { d.array_size / 6 } else { d.array_size };
        } else if kind == ViewKind::Dsv {
            default[5] = d.array_size;
        } else {
            default[4] = if info.dimension == 3 {
                info.depth
            } else {
                d.array_size
            };
        }
        let words = if address == 0 {
            if matches!(d.format, 39 | 44) {
                return Err(E_INVALIDARG);
            }
            default
        } else {
            let mut words = [0u32; 6];
            let prefix: [u32; 2] = read_words(memory, address)?;
            let dimension = prefix[1];
            let len = match kind {
                ViewKind::Srv if Some(dimension) == array || dimension == 10 => 6,
                ViewKind::Srv => 4,
                ViewKind::Dsv if Some(dimension) == array => 6,
                ViewKind::Dsv => 4,
                _ if Some(dimension) == array || dimension == 8 => 5,
                _ => 3,
            };
            for (index, word) in words.iter_mut().take(len).enumerate() {
                *word = memory
                    .read_u32(address.checked_add(index as u64 * 4).ok_or(E_POINTER)?)
                    .map_err(|_| E_POINTER)?;
            }
            words
        };
        let [format, dimension, a, b, c, f] = words;
        let compatible = if d.format == 39 {
            matches!((kind, format), (ViewKind::Dsv, 40) | (ViewKind::Srv, 41))
        } else if d.format == 44 {
            matches!((kind, format), (ViewKind::Dsv, 45))
        } else {
            format == d.format
        };
        if !compatible {
            return Err(E_INVALIDARG);
        }
        let (first_element, num_elements, first_slice, slice_count, flags) =
            if kind == ViewKind::Srv {
                let num_elements = checked_range(a, b, d.mip_levels)?;
                let (first_slice, slice_count) = if Some(dimension) == array {
                    (c, checked_range(c, f, d.array_size)?)
                } else if dimension == 9 && cube {
                    (0, 6)
                } else if dimension == 10 && cube {
                    let available = d.array_size.checked_sub(c).ok_or(E_INVALIDARG)? / 6;
                    (c, checked_range(0, f, available)? * 6)
                } else if dimension == single && d.array_size == 1 {
                    (0, 1)
                } else {
                    return Err(E_INVALIDARG);
                };
                (a, num_elements, first_slice, slice_count, 0)
            } else {
                let (mip, first, count, flags) = if kind == ViewKind::Dsv {
                    (b, c, f, a)
                } else {
                    (a, b, c, 0)
                };
                if mip >= d.mip_levels || flags != 0 {
                    return Err(E_INVALIDARG);
                }
                let (first_slice, slice_count) = if Some(dimension) == array {
                    (first, checked_range(first, count, d.array_size)?)
                } else if info.dimension == 3 && dimension == 8 {
                    (
                        first,
                        checked_range(first, count, (info.depth >> mip).max(1))?,
                    )
                } else if dimension == single && d.array_size == 1 {
                    (0, 1)
                } else {
                    return Err(E_INVALIDARG);
                };
                (mip, 1, first_slice, slice_count, flags)
            };
        Ok(Self {
            format,
            dimension,
            first_element,
            num_elements,
            flags,
            first_slice,
            slice_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPermissions;

    fn texture(width: u32, height: u32, mips: u32, slices: u32, format: u32) -> Texture2dDesc {
        Texture2dDesc {
            width,
            height,
            mip_levels: mips,
            array_size: slices,
            format,
            sample_count: 1,
            sample_quality: 0,
            usage: 0,
            bind_flags: BIND_SRV,
            cpu_access_flags: 0,
            misc_flags: 0,
        }
    }

    #[test]
    fn typed_buffer_views_use_format_stride_and_fill_missing_channels() {
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        // Nonzero view first element is relative to the typed element width.
        // FLOAT loads preserve denormal and NaN payload bits, while missing
        // integer channels have zero and integer one rather than float one.
        for (format, stride, return_types, data, expected) in [
            (
                16,
                8,
                0x5555,
                [0x00000001u32.to_le_bytes(), 0x7fc01234u32.to_le_bytes()].concat(),
                [1, 0x7fc01234, 0, 0x3f800000],
            ),
            (
                17,
                8,
                0x4444,
                [8u32.to_le_bytes(), u32::MAX.to_le_bytes()].concat(),
                [8, u32::MAX, 0, 1],
            ),
            (
                43,
                4,
                0x3333,
                (-7i32).to_le_bytes().to_vec(),
                [(-7i32) as u32, 0, 0, 1],
            ),
            (
                28,
                4,
                0x1111,
                vec![0, 255, 128, 64],
                [0, 0x3f800000, 0x3f008081, 0x3e808081],
            ),
            (
                31,
                4,
                0x2222,
                vec![0x80, 0x7f, 0, 0x81],
                [0xbf800000, 0x3f800000, 0, 0xbf800000],
            ),
            (
                32,
                4,
                0x3333,
                vec![0x80, 0x7f, 0xff, 1],
                [0xffffff80, 127, u32::MAX, 1],
            ),
        ] {
            let desc = ResourceDesc::Buffer(BufferDesc {
                byte_width: stride * 3,
                usage: 0,
                bind_flags: BIND_SRV,
                cpu_access_flags: 0,
                misc_flags: 0,
                structure_byte_stride: 0,
            });
            let mut resource = Resource::create(desc, 0, &memory).unwrap();
            resource.bytes[stride as usize..2 * stride as usize].copy_from_slice(&data);
            write_words(&mut memory, 0x1000, &[format, 1, 1, 1]).unwrap();
            let view = ViewDesc::read(&resource, ViewKind::Srv, &memory, 0x1000).unwrap();
            assert_eq!(
                resource
                    .typed_buffer_words(&resource.bytes, view, return_types)
                    .unwrap(),
                expected
            );
            if matches!(format, 28 | 31) {
                assert_eq!(
                    resource
                        .typed_buffer_words(&resource.bytes, view, 0x5555)
                        .unwrap(),
                    expected
                );
            }
            assert_eq!(
                resource.typed_buffer_words(&resource.bytes, view, 0x9999),
                Err(E_INVALIDARG)
            );
            write_words(&mut memory, 0x1000, &[format, 1, 2, 2]).unwrap();
            assert_eq!(
                ViewDesc::read(&resource, ViewKind::Srv, &memory, 0x1000),
                Err(E_INVALIDARG)
            );
        }
    }

    #[test]
    fn texture1d_array_has_exact_subresources_and_srv_range() {
        let desc = ResourceDesc::Texture1d(Texture1dDesc {
            width: 5,
            mip_levels: 3,
            array_size: 2,
            format: 61,
            usage: 0,
            bind_flags: BIND_SRV | BIND_RTV,
            cpu_access_flags: 0,
            misc_flags: 0,
        });
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let resource = Resource::create(desc, 0, &memory).unwrap();
        assert_eq!(resource.bytes.len(), 16); // 5 + 2 + 1 bytes per slice
        let layout = resource.subresource(4).unwrap();
        assert_eq!(
            (
                layout.offset,
                layout.len,
                layout.row_pitch,
                layout.slice_pitch
            ),
            (13, 2, 2, 2)
        );
        write_words(&mut memory, 0x1000, &[61, 3, 1, 2, 1, 1]).unwrap();
        let srv = ViewDesc::read(&resource, ViewKind::Srv, &memory, 0x1000).unwrap();
        assert_eq!(
            (
                srv.dimension,
                srv.first_element,
                srv.num_elements,
                srv.first_slice,
                srv.slice_count
            ),
            (3, 1, 2, 1, 1)
        );
        write_words(&mut memory, 0x1000, &[61, 3, 2, 0, 2]).unwrap();
        let rtv = ViewDesc::read(&resource, ViewKind::Rtv, &memory, 0x1000).unwrap();
        let ranges = resource.output_layouts(rtv).unwrap();
        assert_eq!((ranges[0].offset, ranges[1].offset), (7, 15));
        write_words(&mut memory, 0x1000, &[61, 3, 2, 1, 2]).unwrap();
        assert_eq!(
            ViewDesc::read(&resource, ViewKind::Rtv, &memory, 0x1000),
            Err(E_INVALIDARG)
        );
    }

    #[test]
    fn texture3d_padded_upload_and_box_update_preserve_other_slices() {
        let desc = ResourceDesc::Texture3d(Texture3dDesc {
            width: 3,
            height: 2,
            depth: 3,
            mip_levels: 2,
            format: 61,
            usage: 0,
            bind_flags: BIND_SRV | BIND_RTV,
            cpu_access_flags: 0,
            misc_flags: 0,
        });
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory.write_u64(0x1000, 0x1100).unwrap();
        memory.write_u32(0x1008, 5).unwrap();
        memory.write_u32(0x100c, 14).unwrap();
        memory.write_u64(0x1010, 0x1200).unwrap();
        memory.write_u32(0x1018, 2).unwrap();
        memory.write_u32(0x101c, 2).unwrap();
        for z in 0..3u8 {
            for y in 0..2u8 {
                let row = 0x1100 + u64::from(z) * 14 + u64::from(y) * 5;
                let value = 1 + z * 6 + y * 3;
                memory
                    .write_bytes(row, &[value, value + 1, value + 2])
                    .unwrap();
            }
        }
        memory.write_bytes(0x1200, &[99]).unwrap();
        let mut resource = Resource::create(desc, 0x1000, &memory).unwrap();
        desc.write(&mut memory, 0x1500).unwrap();
        assert_eq!(
            read_words::<9>(&memory, 0x1500).unwrap(),
            [3, 2, 3, 2, 61, 0, BIND_SRV | BIND_RTV, 0, 0]
        );
        assert_eq!(
            ResourceDesc::Texture3d(Texture3dDesc::read(&memory, 0x1500).unwrap()),
            desc
        );
        let expected: Vec<u8> = (1..=18).chain([99]).collect();
        assert_eq!(resource.bytes, expected);
        let layout = resource.subresource(0).unwrap();
        assert_eq!(
            (
                layout.depth,
                layout.row_pitch,
                layout.slice_pitch,
                layout.len
            ),
            (3, 3, 6, 18)
        );
        assert_eq!(resource.subresource(1).unwrap().offset, 18);
        memory.write_u32(0x100c, 7).unwrap(); // second row ends at byte 8
        assert_eq!(
            Resource::create(desc, 0x1000, &memory).unwrap_err(),
            E_INVALIDARG
        );
        let region = [1, 0, 1, 3, 2, 3];
        write_words(&mut memory, 0x1300, &region).unwrap();
        memory
            .write_bytes(0x1400, &[31, 32, 0, 33, 34, 0, 0, 0, 41, 42, 0, 43, 44])
            .unwrap();
        let upload = resource
            .prepare_update(&memory, 0, 0x1300, 0x1400, 3, 8)
            .unwrap();
        upload.apply(&mut resource.bytes).unwrap();
        assert_eq!(
            resource.bytes,
            [
                1, 2, 3, 4, 5, 6, 7, 31, 32, 10, 33, 34, 13, 41, 42, 16, 43, 44, 99
            ]
        );
        write_words(&mut memory, 0x1000, &[61, 8, 0, 1, 2]).unwrap();
        let rtv = ViewDesc::read(&resource, ViewKind::Rtv, &memory, 0x1000).unwrap();
        let layout = resource.output_layouts(rtv).unwrap()[0];
        assert_eq!((layout.offset, layout.depth, layout.len), (6, 2, 12));
        write_words(&mut memory, 0x1000, &[61, 8, 1, 1, 1]).unwrap();
        assert_eq!(
            ViewDesc::read(&resource, ViewKind::Rtv, &memory, 0x1000),
            Err(E_INVALIDARG)
        );
        let staging = Resource::create(
            ResourceDesc::Texture3d(Texture3dDesc {
                usage: 3,
                bind_flags: 0,
                cpu_access_flags: CPU_READ,
                ..match desc {
                    ResourceDesc::Texture3d(d) => d,
                    _ => unreachable!(),
                }
            }),
            0,
            &memory,
        )
        .unwrap();
        assert_eq!(staging.validate_copy(&resource), Ok(()));
        assert_eq!(staging.validate_map(1, 1, 0), Ok(()));
        assert_eq!(staging.validate_map(2, 1, 0), Err(E_INVALIDARG));
    }

    #[test]
    fn dimensional_array_view_rebases_mips_and_slices() {
        use xenora_dxbc::dimensional_texture::TextureDimension;
        let desc = ResourceDesc::Texture2d(texture(4, 4, 3, 3, 61));
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let mut resource = Resource::create(desc, 0, &memory).unwrap();
        for slice in 0..3 {
            for mip in 0..3 {
                let layout = resource.subresource(slice * 3 + mip).unwrap();
                resource.bytes[layout.offset..layout.offset + layout.len]
                    .fill((slice * 30 + mip) as u8);
            }
        }
        write_words(&mut memory, 0x1000, &[61, 5, 1, 2, 1, 2]).unwrap();
        let view = ViewDesc::read(&resource, ViewKind::Srv, &memory, 0x1000).unwrap();
        let decoded = resource.sampled_dimensional(&resource.bytes, view).unwrap();
        assert_eq!(decoded.dimension, TextureDimension::TwoArray);
        assert_eq!(
            (
                decoded.levels[0].width,
                decoded.levels[0].height,
                decoded.levels[0].depth
            ),
            (2, 2, 2)
        );
        assert_eq!(
            decoded.levels[0].rgba8,
            [[31, 0, 0, 255].repeat(4), [61, 0, 0, 255].repeat(4)].concat()
        );
        assert_eq!(decoded.levels[1].rgba8, [32, 0, 0, 255, 62, 0, 0, 255]);
    }

    #[test]
    fn cube_array_view_accepts_any_contiguous_face_group() {
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            misc_flags: MISC_TEXTURE_CUBE,
            ..texture(4, 4, 2, 12, 28)
        });
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let resource = Resource::create(desc, 0, &memory).unwrap();
        let default = ViewDesc::read(&resource, ViewKind::Srv, &memory, 0).unwrap();
        assert_eq!(
            (default.dimension, default.slice_count, default.num_elements),
            (10, 12, 2)
        );
        write_words(&mut memory, 0x1000, &[28, 10, 1, 1, 6, 1]).unwrap();
        let selected = ViewDesc::read(&resource, ViewKind::Srv, &memory, 0x1000).unwrap();
        assert_eq!((selected.first_slice, selected.slice_count), (6, 6));
        super::super::device_calls::write_view_desc(
            super::super::Interface::ShaderResourceView,
            selected,
            &mut memory,
            0x1100,
        )
        .unwrap();
        assert_eq!(
            read_words::<6>(&memory, 0x1100).unwrap(),
            [28, 10, 1, 1, 6, 1]
        );
        write_words(&mut memory, 0x1000, &[28, 10, 1, 1, 1, 1]).unwrap();
        let shifted = ViewDesc::read(&resource, ViewKind::Srv, &memory, 0x1000).unwrap();
        assert_eq!((shifted.first_slice, shifted.slice_count), (1, 6));
        write_words(&mut memory, 0x1000, &[28, 10, 1, 1, 7, 1]).unwrap();
        assert_eq!(
            ViewDesc::read(&resource, ViewKind::Srv, &memory, 0x1000),
            Err(E_INVALIDARG)
        );
    }

    #[test]
    fn bc_layout_uses_rounded_blocks_and_mip_first_array_order() {
        let desc = ResourceDesc::Texture2d(texture(12, 8, 3, 2, 71));
        assert_eq!(desc.byte_len(), Ok(144));
        let offsets = [0, 48, 64, 72, 120, 136];
        let lengths = [48, 16, 8, 48, 16, 8];
        let row_pitches = [24, 16, 8, 24, 16, 8];
        let rows = [2, 1, 1, 2, 1, 1];
        for i in 0..6 {
            let layout = desc.layout(i as u32).unwrap();
            assert_eq!(
                (layout.offset, layout.len, layout.row_pitch, layout.rows),
                (offsets[i], lengths[i], row_pitches[i], rows[i])
            );
        }
        assert_eq!(desc.layout(6), Err(E_INVALIDARG));
        assert_eq!(
            ResourceDesc::Texture2d(texture(3, 2, 2, 1, 10)).byte_len(),
            Ok(56)
        );
        assert_eq!(
            ResourceDesc::Texture2d(texture(12, 8, 5, 1, 71)).byte_len(),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            ResourceDesc::Texture2d(texture(5, 7, 1, 1, 71)).byte_len(),
            Err(E_INVALIDARG)
        );
    }

    #[test]
    fn immutable_bc_upload_reads_padded_rows_and_all_subresource_entries() {
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            usage: 1,
            ..texture(12, 8, 3, 2, 71)
        });
        for i in 0..6u32 {
            let data = 0x1100 + u64::from(i) * 0x80;
            let entry = 0x1000 + u64::from(i) * 16;
            memory.write_u64(entry, data).unwrap();
            memory.write_u32(entry + 8, 32).unwrap();
            memory.write_u32(entry + 12, 0).unwrap();
            memory.write_bytes(data, &[i as u8 + 1; 24]).unwrap();
            memory.write_bytes(data + 32, &[i as u8 + 11; 24]).unwrap();
        }
        let res = Resource::create(desc, 0x1000, &memory).unwrap();
        let expected = [
            [1u8; 24].as_slice(),
            &[11; 24],
            &[2; 16],
            &[3; 8],
            &[4; 24],
            &[14; 24],
            &[5; 16],
            &[6; 8],
        ]
        .concat();
        assert_eq!(res.bytes, expected);
        memory.write_u32(0x1000 + 8, 23).unwrap();
        assert_eq!(
            Resource::create(desc, 0x1000, &memory).unwrap_err(),
            E_INVALIDARG
        );
    }

    #[test]
    fn bc1_partial_edge_blocks_decode_to_logical_rgba8_extent() {
        let desc = ResourceDesc::Texture2d(texture(12, 12, 2, 1, 71));
        let mut res = Resource::create(desc, 0, &GuestMemory::new()).unwrap();
        // Solid RGB565 red, green, blue and white blocks; index zero.
        res.bytes[72..104].copy_from_slice(
            &[
                [0, 248, 0, 0, 0, 0, 0, 0],
                [224, 7, 0, 0, 0, 0, 0, 0],
                [31, 0, 0, 0, 0, 0, 0, 0],
                [255, 255, 0, 0, 0, 0, 0, 0],
            ]
            .concat(),
        );
        let (width, height, pixels) = res.sampled_rgba8(&res.bytes, 1).unwrap();
        assert_eq!((width, height, pixels.len()), (6, 6, 144));
        for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let expected = match (i % 6 < 4, i / 6 < 4) {
                (true, true) => [255, 0, 0, 255],
                (false, true) => [0, 255, 0, 255],
                (true, false) => [0, 0, 255, 255],
                (false, false) => [255, 255, 255, 255],
            };
            assert_eq!(*pixel, expected);
        }
    }

    #[test]
    fn typeless_depth_requires_explicit_compatible_views() {
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            bind_flags: BIND_DSV | BIND_SRV,
            ..texture(2, 2, 1, 1, 39)
        });
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let res = Resource::create(desc, 0, &memory).unwrap();
        assert_eq!(
            ViewDesc::read(&res, ViewKind::Srv, &memory, 0),
            Err(E_INVALIDARG)
        );
        write_words(&mut memory, 0x1000, &[40, 3, 0, 0]).unwrap();
        let dsv = ViewDesc::read(&res, ViewKind::Dsv, &memory, 0x1000).unwrap();
        assert_eq!(dsv.format, 40);
        write_words(&mut memory, 0x1000, &[41, 4, 0, 1]).unwrap();
        let srv = ViewDesc::read(&res, ViewKind::Srv, &memory, 0x1000).unwrap();
        assert_eq!(srv.format, 41);
        write_words(&mut memory, 0x1000, &[42, 4, 0, 1]).unwrap();
        assert_eq!(
            ViewDesc::read(&res, ViewKind::Srv, &memory, 0x1000),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            ResourceDesc::Texture2d(Texture2dDesc {
                bind_flags: BIND_DSV | BIND_SRV,
                ..texture(2, 2, 1, 1, 40)
            })
            .byte_len(),
            Err(E_INVALIDARG)
        );
    }

    #[test]
    fn packed_depth_stencil_typeless_copy_and_staging_map() {
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            bind_flags: BIND_DSV,
            ..texture(2, 2, 1, 1, 44)
        });
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let mut source = Resource::create(desc, 0, &memory).unwrap();
        assert_eq!(
            ViewDesc::read(&source, ViewKind::Dsv, &memory, 0),
            Err(E_INVALIDARG)
        );
        write_words(&mut memory, 0x1000, &[45, 3, 0, 0]).unwrap();
        assert_eq!(
            ViewDesc::read(&source, ViewKind::Dsv, &memory, 0x1000)
                .unwrap()
                .format,
            45
        );
        write_words(&mut memory, 0x1000, &[46, 4, 0, 1]).unwrap();
        assert_eq!(
            ViewDesc::read(&source, ViewKind::Srv, &memory, 0x1000),
            Err(E_INVALIDARG)
        );
        let staging_desc = ResourceDesc::Texture2d(Texture2dDesc {
            usage: 3,
            bind_flags: 0,
            cpu_access_flags: CPU_READ,
            ..texture(2, 2, 1, 1, 44)
        });
        let mut staging = Resource::create(staging_desc, 0, &memory).unwrap();
        let typed_desc = ResourceDesc::Texture2d(Texture2dDesc {
            bind_flags: BIND_DSV,
            ..texture(2, 2, 1, 1, 45)
        });
        let typed = Resource::create(typed_desc, 0, &memory).unwrap();
        assert!(staging.validate_copy(&typed).is_ok());
        assert!(source.validate_copy(&typed).is_ok());
        assert!(staging.validate_copy(&source).is_ok());
        assert!(staging.validate_map(0, 1, 0).is_ok());
        assert_eq!(staging.validate_map(0, 2, 0), Err(E_INVALIDARG));
        assert_eq!(source.validate_map(0, 1, 0), Err(E_INVALIDARG));
        let packed = [0x12_000001u32, 0xab_800000, 0xff_ffffff, 0x00_000000];
        for (word, slot) in packed.into_iter().zip(source.bytes.as_chunks_mut::<4>().0) {
            *slot = word.to_le_bytes();
        }
        staging.bytes.copy_from_slice(&source.bytes);
        assert_eq!(
            staging
                .bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_le_bytes(*word))
                .collect::<Vec<_>>(),
            packed
        );
        assert_eq!(
            ResourceDesc::Texture2d(Texture2dDesc {
                usage: 3,
                bind_flags: 0,
                cpu_access_flags: CPU_READ,
                ..texture(2, 2, 1, 1, 45)
            })
            .byte_len(),
            Err(E_INVALIDARG)
        );
    }

    #[test]
    fn mip_generation_averages_channels_without_touching_source_level() {
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            misc_flags: MISC_GENERATE_MIPS,
            bind_flags: BIND_SRV | BIND_RTV,
            ..texture(2, 2, 2, 1, 28)
        });
        let mut res = Resource::create(desc, 0, &GuestMemory::new()).unwrap();
        let top = [0, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255];
        res.bytes[..16].copy_from_slice(&top);
        let view = ViewDesc::read(&res, ViewKind::Srv, &GuestMemory::new(), 0).unwrap();
        res.generate_mips(view).unwrap();
        assert_eq!(res.bytes[..16], top);
        assert_eq!(res.bytes[16..], [64, 64, 64, 255]);
    }

    #[test]
    fn typed_mips_and_shader_views_preserve_hdr_range() {
        for (dxgi, format, values, expected) in [
            (10, ColorFormat::Rgba16Float, [2.0, 4.0, 6.0, 8.0], 5.0),
            (26, ColorFormat::R11G11B10Float, [2.0, 4.0, 6.0, 8.0], 5.0),
            (41, ColorFormat::R32Float, [-8.0, -4.0, -2.0, 2.0], -3.0),
            (
                61,
                ColorFormat::R8Unorm,
                [0.0, 0.0, 1.0, 1.0],
                128.0 / 255.0,
            ),
        ] {
            let desc = ResourceDesc::Texture2d(Texture2dDesc {
                misc_flags: MISC_GENERATE_MIPS,
                bind_flags: BIND_SRV | BIND_RTV,
                ..texture(2, 2, 2, 1, dxgi)
            });
            let mut res = Resource::create(desc, 0, &GuestMemory::new()).unwrap();
            let pixel_size = format.bytes_per_pixel();
            for (pixel, red) in res.bytes[..4 * pixel_size]
                .chunks_exact_mut(pixel_size)
                .zip(values)
            {
                format.encode([red, 0.0, 0.0, 1.0], pixel, 15).unwrap();
            }
            let source = res.bytes[..4 * pixel_size].to_vec();
            let view = ViewDesc::read(&res, ViewKind::Srv, &GuestMemory::new(), 0).unwrap();
            res.generate_mips(view).unwrap();
            assert_eq!(&res.bytes[..4 * pixel_size], source);
            assert_eq!(
                format.decode(&res.bytes[4 * pixel_size..]).unwrap()[0],
                expected
            );
            let sampled = res.sampled_formatted(&res.bytes, view).unwrap();
            assert_eq!(sampled.levels[0].bytes, source);
            assert_eq!(sampled.levels[1].bytes, res.bytes[4 * pixel_size..]);
        }
    }

    #[test]
    fn nonfinite_mip_source_does_not_modify_destination() {
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            misc_flags: MISC_GENERATE_MIPS,
            bind_flags: BIND_SRV | BIND_RTV,
            ..texture(2, 2, 2, 1, 41)
        });
        let mut res = Resource::create(desc, 0, &GuestMemory::new()).unwrap();
        res.bytes[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
        res.bytes[16..20].copy_from_slice(&3.0f32.to_le_bytes());
        let before = res.bytes.clone();
        let view = ViewDesc::read(&res, ViewKind::Srv, &GuestMemory::new(), 0).unwrap();
        assert_eq!(res.generate_mips(view), Err(E_INVALIDARG));
        assert_eq!(res.bytes, before);
        assert_eq!(res.sampled_formatted(&res.bytes, view), Err(E_INVALIDARG));
    }

    #[test]
    fn mip_generation_preserves_unselected_array_slices() {
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            misc_flags: MISC_GENERATE_MIPS,
            bind_flags: BIND_SRV | BIND_RTV,
            ..texture(2, 2, 2, 3, 61)
        });
        let mut res = Resource::create(desc, 0, &GuestMemory::new()).unwrap();
        res.bytes
            .copy_from_slice(&[0, 0, 0, 0, 99, 10, 20, 30, 40, 99, 100, 100, 100, 100, 99]);
        let mut view = ViewDesc::read(&res, ViewKind::Srv, &GuestMemory::new(), 0).unwrap();
        assert_eq!(view.dimension, 5);
        view.first_slice = 1;
        view.slice_count = 1;
        res.generate_mips(view).unwrap();
        assert_eq!(
            res.bytes,
            [0, 0, 0, 0, 99, 10, 20, 30, 40, 25, 100, 100, 100, 100, 99]
        );
    }

    #[test]
    fn bc6h_typed_view_mips_match_independent_half_bit_vectors() {
        // Existing independent reference answers in texture/tests/fixtures/bc6h_vectors.txt.
        for (dxgi, block, texels) in [
            (
                95,
                0x83ea63de09bae256474d77a3922fc7ecu128,
                [
                    [0x66c3, 0x26ab, 0x27f8],
                    [0x669f, 0x2b22, 0x2b59],
                    [0x6627, 0x39a5, 0x3651],
                    [0x6627, 0x39a5, 0x3651],
                ],
            ),
            (
                96,
                0xc395d46c7ced9691f0d4acc885a373f4u128,
                [
                    [0x2a43, 0x670d, 0xef0b],
                    [0x6881, 0x2c71, 0x4699],
                    [0x5bdc, 0x3858, 0x21b3],
                    [0x5414, 0x3fac, 0x0aff],
                ],
            ),
        ] {
            let desc = ResourceDesc::Texture2d(texture(4, 4, 2, 1, dxgi));
            let mut res = Resource::create(desc, 0, &GuestMemory::new()).unwrap();
            res.bytes[..16].copy_from_slice(&block.to_be_bytes());
            res.bytes[16..].copy_from_slice(&block.to_be_bytes());
            let view = ViewDesc::read(&res, ViewKind::Srv, &GuestMemory::new(), 0).unwrap();
            let sampled = res.sampled_formatted(&res.bytes, view).unwrap();
            assert_eq!(sampled.format, ColorFormat::Rgba16Float);
            assert_eq!(sampled.levels[1].width, 2);
            assert_eq!(sampled.levels[1].height, 2);
            let expected: Vec<_> = texels
                .into_iter()
                .flat_map(|[r, g, b]| [r, g, b, 0x3c00u16].into_iter().flat_map(u16::to_le_bytes))
                .collect();
            assert_eq!(sampled.levels[1].bytes, expected);
            assert_eq!(&sampled.levels[0].bytes[..8], &expected[..8]);
        }
    }

    #[test]
    fn srgb_block_views_linearize_rgb_but_not_alpha() {
        // Public D3D11.3 transfer function applied to RGB565 endpoint
        // (132, 130, 132); BC2/BC3 alpha uses linear UNORM.
        let color = [0x10, 0x84, 0, 0, 0, 0, 0, 0];
        let bc2 = [[0x88; 8], color].concat();
        let bc3 = [[128, 0, 0, 0, 0, 0, 0, 0], color].concat();
        // First texel of the independent mode-zero BC7 reference vector.
        let bc7 = 0x1d2b85c77a33222c266d903abce250f1u128.to_be_bytes();
        for (dxgi, block, expected) in [
            (
                72,
                color.as_slice(),
                [0x3e6c471f, 0x3e6495df, 0x3e6c471f, 0x3f800000],
            ),
            (75, &bc2, [0x3e6c471f, 0x3e6495df, 0x3e6c471f, 0x3f088889]),
            (78, &bc3, [0x3e6c471f, 0x3e6495df, 0x3e6c471f, 0x3f008081]),
            (99, &bc7, [0x3e55a4e7, 0x3e84308b, 0x3ce8ddba, 0x3f800000]),
        ] {
            let desc = ResourceDesc::Texture2d(texture(4, 4, 2, 1, dxgi));
            let mut res = Resource::create(desc, 0, &GuestMemory::new()).unwrap();
            res.bytes.copy_from_slice(&[block, block].concat());
            let view = ViewDesc::read(&res, ViewKind::Srv, &GuestMemory::new(), 0).unwrap();
            let sampled = res.sampled_formatted(&res.bytes, view).unwrap();
            assert_eq!(sampled.format, ColorFormat::Rgba32Float);
            for level in sampled.levels {
                assert_eq!(
                    ColorFormat::Rgba32Float
                        .decode(&level.bytes[..16])
                        .unwrap()
                        .map(f32::to_bits),
                    expected,
                );
            }
        }
    }

    #[test]
    fn signed_bc4_and_bc5_keep_negative_normalized_samples() {
        for (dxgi, codec, expected) in [
            (81, ColorFormat::R32Float, [-1.0, 0.0, 0.0, 1.0]),
            (
                84,
                ColorFormat::Rgba32Float,
                [-1.0, -100.0 / 127.0, 0.0, 1.0],
            ),
        ] {
            let desc = ResourceDesc::Texture2d(texture(4, 4, 1, 1, dxgi));
            let mut res = Resource::create(desc, 0, &GuestMemory::new()).unwrap();
            res.bytes[0] = 0x80;
            res.bytes[1] = 127;
            if dxgi == 84 {
                res.bytes[8] = 0x9c;
                res.bytes[9] = 100;
            }
            let view = ViewDesc::read(&res, ViewKind::Srv, &GuestMemory::new(), 0).unwrap();
            let sampled = res.sampled_formatted(&res.bytes, view).unwrap();
            assert_eq!(sampled.format, codec);
            for pixel in sampled.levels[0]
                .bytes
                .chunks_exact(codec.bytes_per_pixel())
            {
                assert_eq!(codec.decode(pixel).unwrap(), expected);
            }
        }
    }
}
