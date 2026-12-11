// SPDX-License-Identifier: GPL-3.0-or-later
//! Native, checked DXBC texture uploads and vertex layouts.

use std::ptr::NonNull;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLDevice,
    MTLOrigin, MTLRegion, MTLSize, MTLStorageMode, MTLTexture, MTLTextureDescriptor,
    MTLTextureType, MTLTextureUsage, MTLVertexDescriptor, MTLVertexFormat, MTLVertexStepFunction,
};

use super::ColorFormat;
use crate::{MetalError, NativeCompute};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureDimension {
    One,
    Two,
    TwoArray,
    Cube,
    Three,
}

/// One tightly packed RGBA8 subresource level. Depth is the number of layers,
/// cube faces or volume slices according to the texture dimension.
#[derive(Clone, Copy, Debug)]
pub struct TextureLevelInput<'a> {
    pub width: usize,
    pub height: usize,
    pub depth: usize,
    pub rgba8: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct DimensionalTextureInput<'a> {
    pub dimension: TextureDimension,
    pub levels: &'a [TextureLevelInput<'a>],
}

#[derive(Clone, Copy, Debug)]
pub struct FormattedTextureLevelInput<'a> {
    pub width: usize,
    pub height: usize,
    pub bytes: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct FormattedTextureInput<'a> {
    pub format: ColorFormat,
    pub levels: &'a [FormattedTextureLevelInput<'a>],
}

#[derive(Clone, Copy)]
struct PackedLevel<'a> {
    width: usize,
    height: usize,
    depth: usize,
    bytes: &'a [u8],
}

const MAX_TEXTURE_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn upload_dimensional_texture(
    gpu: &NativeCompute,
    input: DimensionalTextureInput<'_>,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MetalError> {
    let levels: Vec<_> = input
        .levels
        .iter()
        .map(|level| PackedLevel {
            width: level.width,
            height: level.height,
            depth: level.depth,
            bytes: level.rgba8,
        })
        .collect();
    upload_packed_texture(gpu, input.dimension, ColorFormat::Rgba8, &levels)
}

pub(super) fn upload_formatted_texture(
    gpu: &NativeCompute,
    input: FormattedTextureInput<'_>,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MetalError> {
    let levels: Vec<_> = input
        .levels
        .iter()
        .map(|level| PackedLevel {
            width: level.width,
            height: level.height,
            depth: 1,
            bytes: level.bytes,
        })
        .collect();
    upload_packed_texture(gpu, TextureDimension::Two, input.format, &levels)
}

fn upload_packed_texture(
    gpu: &NativeCompute,
    dimension: TextureDimension,
    format: ColorFormat,
    levels: &[PackedLevel<'_>],
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MetalError> {
    let invalid = || MetalError::new("DXBC sampled texture", "invalid or unsupported mip layout");
    let base = levels.first().ok_or_else(invalid)?;
    let texel_bytes = format.texel_bytes();
    use TextureDimension::*;
    let (kind, array_length, volume_depth, spatial_height) = match dimension {
        One if base.height == 1 && base.depth == 1 => (MTLTextureType::Type2D, 1, 1, 1),
        Two if base.depth == 1 => (MTLTextureType::Type2D, 1, 1, base.height),
        TwoArray if (1..=2048).contains(&base.depth) => {
            (MTLTextureType::Type2DArray, base.depth, 1, base.height)
        }
        Cube if base.depth == 6 && base.width == base.height => {
            (MTLTextureType::TypeCube, 1, 1, base.height)
        }
        Three => (MTLTextureType::Type3D, 1, base.depth, base.height),
        _ => return Err(invalid()),
    };
    let largest = base.width.max(spatial_height).max(volume_depth);
    let axis_limit = if dimension == Three { 2048 } else { 4096 };
    if largest == 0
        || largest > axis_limit
        || levels.len() > (usize::BITS - largest.leading_zeros()) as usize
    {
        return Err(invalid());
    }
    let mut total = 0usize;
    for (mip, level) in levels.iter().enumerate() {
        let expected = [
            (base.width >> mip).max(1),
            (base.height >> mip).max(1),
            if dimension == Three {
                (base.depth >> mip).max(1)
            } else {
                base.depth
            },
        ];
        let bytes = expected
            .into_iter()
            .try_fold(texel_bytes, usize::checked_mul)
            .ok_or_else(invalid)?;
        if [level.width, level.height, level.depth] != expected || level.bytes.len() != bytes {
            return Err(invalid());
        }
        total = total.checked_add(bytes).ok_or_else(invalid)?;
        if total > MAX_TEXTURE_BYTES {
            return Err(invalid());
        }
    }
    autoreleasepool(|_| {
        let descriptor = MTLTextureDescriptor::new();
        descriptor.setTextureType(kind);
        descriptor.setPixelFormat(format.metal());
        // SAFETY: All dimensions, layer counts and mip lengths were checked
        // against the native texture type and the bounded source layout.
        unsafe {
            descriptor.setWidth(base.width);
            descriptor.setHeight(spatial_height);
            descriptor.setDepth(volume_depth);
            descriptor.setArrayLength(array_length);
            descriptor.setMipmapLevelCount(levels.len());
        }
        descriptor.setStorageMode(MTLStorageMode::Shared);
        descriptor.setUsage(MTLTextureUsage::ShaderRead);
        let texture = gpu
            .device()
            .newTextureWithDescriptor(&descriptor)
            .ok_or_else(|| {
                MetalError::new("DXBC sampled texture", "device refused texture descriptor")
            })?;
        for (mip, level) in levels.iter().enumerate() {
            let row_pitch = level.width * texel_bytes;
            let image_pitch = row_pitch * level.height;
            let depth = if dimension == Three { level.depth } else { 1 };
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width: level.width,
                    height: level.height,
                    depth,
                },
            };
            // Metal 3D data has one slice and a volume region. A 2D array
            // or cube instead uploads one face/layer per slice.
            let slice_bytes = image_pitch * depth;
            for (slice, bytes) in level.bytes.chunks_exact(slice_bytes).enumerate() {
                // SAFETY: the prevalidated level layout covers exactly this
                // region; its slice index and the native descriptor agree.
                unsafe {
                    texture.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                        region,
                        mip,
                        slice,
                        NonNull::from(bytes).cast(),
                        row_pitch,
                        image_pitch,
                    );
                }
            }
        }
        Ok(texture)
    })
}

/// Generate and read back a complete bounded 2D mip chain on native Metal.
/// The loader compares this result with the independent CPU-generated chain
/// before publishing the resource.
pub fn generate_mip_chain(
    gpu: &NativeCompute,
    format: ColorFormat,
    width: usize,
    height: usize,
    base: &[u8],
    levels: usize,
) -> Result<Vec<Vec<u8>>, MetalError> {
    let invalid = || MetalError::new("DXBC GenerateMips", "invalid or unsupported mip chain");
    let largest = width.max(height);
    let bytes_per_texel = format.texel_bytes();
    if width == 0
        || height == 0
        || largest > 4096
        || levels == 0
        || levels > (usize::BITS - largest.leading_zeros()) as usize
        || base.len() != width * height * bytes_per_texel
        || matches!(format, ColorFormat::R32Float | ColorFormat::Rgba32Float)
            && !gpu.device().supports32BitFloatFiltering()
    {
        return Err(invalid());
    }
    let extent = |level: usize| [(width >> level).max(1), (height >> level).max(1)];
    let total: usize = (0..levels)
        .map(|level| {
            let [w, h] = extent(level);
            w * h * bytes_per_texel
        })
        .sum();
    if total > MAX_TEXTURE_BYTES {
        return Err(invalid());
    }
    autoreleasepool(|_| {
        let descriptor = MTLTextureDescriptor::new();
        descriptor.setTextureType(MTLTextureType::Type2D);
        descriptor.setPixelFormat(format.metal());
        // SAFETY: nonzero extents, full-chain count and texel bytes checked above.
        unsafe {
            descriptor.setWidth(width);
            descriptor.setHeight(height);
            descriptor.setMipmapLevelCount(levels);
        }
        descriptor.setStorageMode(MTLStorageMode::Shared);
        descriptor.setUsage(MTLTextureUsage::ShaderRead);
        let texture = gpu
            .device()
            .newTextureWithDescriptor(&descriptor)
            .ok_or_else(invalid)?;
        let region = |w, h| MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: w,
                height: h,
                depth: 1,
            },
        };
        // SAFETY: base contains exactly the uploaded rectangle.
        unsafe {
            texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(width, height),
                0,
                NonNull::from(base).cast(),
                width * bytes_per_texel,
            );
        }
        if levels > 1 {
            let command = gpu.queue().commandBuffer().ok_or_else(invalid)?;
            let encoder = command.blitCommandEncoder().ok_or_else(invalid)?;
            encoder.generateMipmapsForTexture(&texture);
            encoder.endEncoding();
            crate::compute::complete_command(&command)?;
        }
        Ok((0..levels)
            .map(|level| {
                let [w, h] = extent(level);
                let mut data = vec![0; w * h * bytes_per_texel];
                // SAFETY: command completed; data has exactly the level's bytes.
                unsafe {
                    texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                        NonNull::from(data.as_mut_slice()).cast(),
                        w * bytes_per_texel,
                        region(w, h),
                        level,
                    );
                }
                data
            })
            .collect())
    })
}

/// Dedicated slots avoid the legacy stream, shader constants and system-ID buffers.
pub(crate) const DXBC_ATTRIBUTE_BUFFER_START: usize = 19;

pub(crate) struct NativeVertexLayout {
    pub streams: Vec<Vec<u32>>,
    steps: Vec<MTLVertexStepFunction>,
}

impl NativeVertexLayout {
    /// Factor a validated instance-major register snapshot into per-vertex or
    /// per-instance records. Compare raw words, including signed zero and NaN
    /// bit patterns, because DXBC input registers can contain integer data.
    pub(crate) fn new(
        positions: &[[f32; 4]],
        attributes: &[[f32; 4]],
        extra: &[[[f32; 4]; 6]],
        instances: usize,
    ) -> Result<Self, MetalError> {
        let invalid = || {
            MetalError::new(
                "DXBC vertex layout",
                "invalid or mixed-rate register stream",
            )
        };
        if positions.is_empty()
            || instances == 0
            || !positions.len().is_multiple_of(instances)
            || positions.len() != attributes.len()
            || (!extra.is_empty() && extra.len() != positions.len())
        {
            return Err(invalid());
        }
        let count = positions.len() / instances;
        let record = |row: usize, register: usize| match register {
            0 => positions[row].map(f32::to_bits),
            1 => attributes[row].map(f32::to_bits),
            _ if extra.is_empty() => [0; 4],
            _ => extra[row][register - 2].map(f32::to_bits),
        };
        let mut streams = Vec::with_capacity(8);
        let mut steps = Vec::with_capacity(8);
        for register in 0..8 {
            if (0..positions.len())
                .all(|row| record(row, register) == record(row % count, register))
            {
                streams.push((0..count).flat_map(|row| record(row, register)).collect());
                steps.push(MTLVertexStepFunction::PerVertex);
            } else if (0..positions.len())
                .all(|row| record(row, register) == record(row / count * count, register))
            {
                streams.push(
                    (0..instances)
                        .flat_map(|instance| record(instance * count, register))
                        .collect(),
                );
                steps.push(MTLVertexStepFunction::PerInstance);
            } else {
                return Err(invalid());
            }
        }
        Ok(Self { streams, steps })
    }

    pub(crate) fn descriptor(&self) -> Retained<MTLVertexDescriptor> {
        let descriptor = MTLVertexDescriptor::vertexDescriptor();
        for (register, &step) in self.steps.iter().enumerate() {
            let slot = DXBC_ATTRIBUTE_BUFFER_START + register;
            // SAFETY: Eight attributes use slots 19 through 26, within the
            // Metal descriptor's 31 slots. Each input is one aligned uint4.
            unsafe {
                let attribute = descriptor.attributes().objectAtIndexedSubscript(register);
                attribute.setFormat(MTLVertexFormat::UInt4);
                attribute.setOffset(0);
                attribute.setBufferIndex(slot);
                let layout = descriptor.layouts().objectAtIndexedSubscript(slot);
                layout.setStride(16);
                layout.setStepFunction(step);
                layout.setStepRate(1);
            }
        }
        descriptor
    }
}
