// SPDX-License-Identifier: GPL-3.0-or-later

//! Native Metal execution of validated D3D9 shader-model draw scenes.
//!
//! Input conversion (declarations, index expansion and block decompression)
//! occurs in xenora-d3d9. Shader evaluation and rasterization happen on Metal.

use crate::{MetalError, NativeCompute};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::sel;
use objc2_foundation::NSString;
use objc2_metal::*;
use std::ptr::{NonNull, copy_nonoverlapping};
use xenora_d3d9::{
    bytecode::{RegisterKind, Shader, Stage, Usage},
    interp::{Constants, Vec4},
    msl,
    raster::{
        Address, BlendFactor, BlendOp, ColorFormat, Compare, Cull, DepthFormat, Draw, Filter,
        Framebuffer, Mip, Sampler, Scene, StencilFace, StencilOp, Texture, Topology, VertexFormat,
        f32_to_half, half_to_f32,
    },
};

type NativeTexture = Retained<ProtocolObject<dyn MTLTexture>>;
type NativeBuffer = Retained<ProtocolObject<dyn MTLBuffer>>;

fn fail(detail: impl Into<String>) -> MetalError {
    MetalError::new("D3D9 Metal", detail)
}

fn compare(func: Compare) -> MTLCompareFunction {
    match func {
        Compare::Never => MTLCompareFunction::Never,
        Compare::Less => MTLCompareFunction::Less,
        Compare::Equal => MTLCompareFunction::Equal,
        Compare::LessEqual => MTLCompareFunction::LessEqual,
        Compare::Greater => MTLCompareFunction::Greater,
        Compare::NotEqual => MTLCompareFunction::NotEqual,
        Compare::GreaterEqual => MTLCompareFunction::GreaterEqual,
        Compare::Always => MTLCompareFunction::Always,
    }
}

fn stencil_op(op: StencilOp) -> MTLStencilOperation {
    match op {
        StencilOp::Keep => MTLStencilOperation::Keep,
        StencilOp::Zero => MTLStencilOperation::Zero,
        StencilOp::Replace => MTLStencilOperation::Replace,
        StencilOp::IncrementSaturate => MTLStencilOperation::IncrementClamp,
        StencilOp::DecrementSaturate => MTLStencilOperation::DecrementClamp,
        StencilOp::Invert => MTLStencilOperation::Invert,
        StencilOp::Increment => MTLStencilOperation::IncrementWrap,
        StencilOp::Decrement => MTLStencilOperation::DecrementWrap,
    }
}

fn stencil_face(
    face: StencilFace,
    read_mask: u8,
    write_mask: u8,
) -> Retained<MTLStencilDescriptor> {
    let descriptor = MTLStencilDescriptor::new();
    descriptor.setStencilCompareFunction(compare(face.func));
    descriptor.setStencilFailureOperation(stencil_op(face.fail));
    descriptor.setDepthFailureOperation(stencil_op(face.depth_fail));
    descriptor.setDepthStencilPassOperation(stencil_op(face.pass));
    descriptor.setReadMask(u32::from(read_mask));
    descriptor.setWriteMask(u32::from(write_mask));
    descriptor
}

fn factor(value: BlendFactor, alpha: bool) -> MTLBlendFactor {
    match value {
        BlendFactor::Zero => MTLBlendFactor::Zero,
        BlendFactor::One => MTLBlendFactor::One,
        BlendFactor::SrcColor => MTLBlendFactor::SourceColor,
        BlendFactor::InvSrcColor => MTLBlendFactor::OneMinusSourceColor,
        BlendFactor::SrcAlpha => MTLBlendFactor::SourceAlpha,
        BlendFactor::InvSrcAlpha => MTLBlendFactor::OneMinusSourceAlpha,
        BlendFactor::DstAlpha => MTLBlendFactor::DestinationAlpha,
        BlendFactor::InvDstAlpha => MTLBlendFactor::OneMinusDestinationAlpha,
        BlendFactor::DstColor => MTLBlendFactor::DestinationColor,
        BlendFactor::InvDstColor => MTLBlendFactor::OneMinusDestinationColor,
        BlendFactor::SrcAlphaSaturate => MTLBlendFactor::SourceAlphaSaturated,
        BlendFactor::Factor if alpha => MTLBlendFactor::BlendAlpha,
        BlendFactor::InvFactor if alpha => MTLBlendFactor::OneMinusBlendAlpha,
        BlendFactor::Factor => MTLBlendFactor::BlendColor,
        BlendFactor::InvFactor => MTLBlendFactor::OneMinusBlendColor,
    }
}

fn blend_op(op: BlendOp) -> MTLBlendOperation {
    match op {
        BlendOp::Add => MTLBlendOperation::Add,
        BlendOp::Subtract => MTLBlendOperation::Subtract,
        BlendOp::ReverseSubtract => MTLBlendOperation::ReverseSubtract,
        BlendOp::Min => MTLBlendOperation::Min,
        BlendOp::Max => MTLBlendOperation::Max,
    }
}

fn write_mask(mask: u8) -> MTLColorWriteMask {
    let mut out = MTLColorWriteMask::empty();
    for (bit, channel) in [
        (1, MTLColorWriteMask::Red),
        (2, MTLColorWriteMask::Green),
        (4, MTLColorWriteMask::Blue),
        (8, MTLColorWriteMask::Alpha),
    ] {
        if mask & bit != 0 {
            out |= channel;
        }
    }
    out
}

fn color_format(format: ColorFormat) -> MTLPixelFormat {
    match format {
        ColorFormat::Rgba8Unorm => MTLPixelFormat::RGBA8Unorm,
        ColorFormat::R32Float => MTLPixelFormat::R32Float,
        ColorFormat::Rgba16Float => MTLPixelFormat::RGBA16Float,
    }
}

fn unorm(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8
}

fn color_bytes(format: ColorFormat, pixels: &[Vec4]) -> Vec<u8> {
    match format {
        ColorFormat::Rgba8Unorm => pixels.iter().flatten().map(|&v| unorm(v)).collect(),
        ColorFormat::R32Float => pixels.iter().flat_map(|v| v[0].to_le_bytes()).collect(),
        ColorFormat::Rgba16Float => pixels
            .iter()
            .flatten()
            .flat_map(|&v| f32_to_half(v).to_le_bytes())
            .collect(),
    }
}

fn bytes_per_pixel(format: ColorFormat) -> usize {
    match format {
        ColorFormat::Rgba8Unorm | ColorFormat::R32Float => 4,
        ColorFormat::Rgba16Float => 8,
    }
}

fn decode_colors(format: ColorFormat, data: &[u8]) -> Vec<Vec4> {
    match format {
        ColorFormat::Rgba8Unorm => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|v| v.map(|channel| f32::from(channel) / 255.0))
            .collect(),
        ColorFormat::R32Float => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| [f32::from_le_bytes(*chunk), 0.0, 0.0, 1.0])
            .collect(),
        ColorFormat::Rgba16Float => data
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| {
                std::array::from_fn(|i| half_to_f32(u16::from_le_bytes([c[2 * i], c[2 * i + 1]])))
            })
            .collect(),
    }
}

fn region(width: usize, height: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height,
            depth: 1,
        },
    }
}

fn buffer(gpu: &NativeCompute, bytes: &[u8]) -> Result<NativeBuffer, MetalError> {
    let pointer = NonNull::new(bytes.as_ptr().cast_mut()).ok_or_else(|| fail("empty buffer"))?;
    // SAFETY: Metal copies exactly bytes.len() bytes before the slice expires.
    unsafe {
        gpu.device().newBufferWithBytes_length_options(
            pointer.cast(),
            bytes.len(),
            MTLResourceOptions::StorageModeShared,
        )
    }
    .ok_or_else(|| fail("buffer allocation failed"))
}

fn constants(gpu: &NativeCompute, values: &Constants) -> Result<[NativeBuffer; 3], MetalError> {
    let mut float = Vec::with_capacity(256 * 16);
    for i in 0..256 {
        float.extend(
            values
                .float
                .get(i)
                .copied()
                .unwrap_or([0.0; 4])
                .into_iter()
                .flat_map(f32::to_le_bytes),
        );
    }
    let int: Vec<u8> = values
        .int
        .iter()
        .flatten()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let boolean: Vec<u8> = values
        .boolean
        .iter()
        .flat_map(|&v| u32::from(v).to_le_bytes())
        .collect();
    Ok([
        buffer(gpu, &float)?,
        buffer(gpu, &int)?,
        buffer(gpu, &boolean)?,
    ])
}

fn make_color(
    gpu: &NativeCompute,
    width: usize,
    height: usize,
    format: ColorFormat,
    pixels: &[Vec4],
) -> Result<NativeTexture, MetalError> {
    // SAFETY: Scene validation establishes nonempty bounded extent.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            color_format(format),
            width,
            height,
            false,
        )
    };
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(MTLTextureUsage::RenderTarget);
    let texture = gpu
        .device()
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| fail("color attachment allocation failed"))?;
    let bytes = color_bytes(format, pixels);
    // SAFETY: Bytes hold exactly one tightly packed validated color image.
    unsafe {
        texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region(width, height),
            0,
            NonNull::from(bytes.as_slice()).cast(),
            width * bytes_per_pixel(format),
        );
    }
    Ok(texture)
}

fn read_color(
    texture: &ProtocolObject<dyn MTLTexture>,
    format: ColorFormat,
    width: usize,
    height: usize,
) -> Vec<Vec4> {
    let row = width * bytes_per_pixel(format);
    let mut bytes = vec![0; row * height];
    // SAFETY: The render command is complete and the shared texture has
    // exactly the requested layout. Destination holds all requested rows.
    unsafe {
        texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::from(bytes.as_mut_slice()).cast(),
            row,
            region(width, height),
            0,
        );
    }
    decode_colors(format, &bytes)
}

fn transfer_plane(
    gpu: &NativeCompute,
    texture: &ProtocolObject<dyn MTLTexture>,
    extent: [usize; 2],
    texel_bytes: usize,
    option: MTLBlitOption,
    upload: Option<&[u8]>,
) -> Result<Vec<u8>, MetalError> {
    let [width, height] = extent;
    let row = width * texel_bytes;
    let stride = row.next_multiple_of(256);
    let length = stride * height;
    let staging = gpu
        .device()
        .newBufferWithLength_options(length, MTLResourceOptions::StorageModeShared)
        .ok_or_else(|| fail("plane staging allocation failed"))?;
    if upload.is_some_and(|bytes| bytes.len() != row * height) {
        return Err(fail("invalid depth/stencil plane length"));
    }
    let command = gpu
        .queue()
        .commandBuffer()
        .ok_or_else(|| fail("plane command buffer unavailable"))?;
    let blit = command
        .blitCommandEncoder()
        .ok_or_else(|| fail("blit encoder unavailable"))?;
    let bounds = region(width, height);
    // SAFETY: Source and destination layouts are valid and staging holds
    // every padded row. All resources remain live until command completion.
    unsafe {
        if let Some(bytes) = upload {
            for (y, scanline) in bytes.chunks_exact(row).enumerate() {
                copy_nonoverlapping(
                    scanline.as_ptr(),
                    staging.contents().cast::<u8>().as_ptr().add(y * stride),
                    row,
                );
            }
            blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin_options(
                &staging, 0, stride, length, bounds.size, texture, 0, 0, bounds.origin, option,
            );
        } else {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage_options(
                texture, 0, 0, bounds.origin, bounds.size, &staging, 0, stride, length, option,
            );
        }
    }
    blit.endEncoding();
    crate::compute::complete_command(&command)?;
    if upload.is_some() {
        return Ok(Vec::new());
    }
    let mut out = vec![0; row * height];
    // SAFETY: GPU completed and all source rows are contained in staging.
    unsafe {
        for (y, line) in out.chunks_exact_mut(row).enumerate() {
            copy_nonoverlapping(
                staging.contents().cast::<u8>().as_ptr().add(y * stride),
                line.as_mut_ptr(),
                row,
            );
        }
    }
    Ok(out)
}

fn address(mode: Address) -> MTLSamplerAddressMode {
    match mode {
        Address::Wrap => MTLSamplerAddressMode::Repeat,
        Address::Clamp => MTLSamplerAddressMode::ClampToEdge,
        Address::Mirror => MTLSamplerAddressMode::MirrorRepeat,
    }
}

fn filter(mode: Filter) -> MTLSamplerMinMagFilter {
    match mode {
        Filter::None | Filter::Point => MTLSamplerMinMagFilter::Nearest,
        Filter::Linear => MTLSamplerMinMagFilter::Linear,
    }
}

fn make_sampler(
    gpu: &NativeCompute,
    sampler: Sampler,
) -> Result<Retained<ProtocolObject<dyn MTLSamplerState>>, MetalError> {
    let descriptor = MTLSamplerDescriptor::new();
    descriptor.setSAddressMode(address(sampler.address_u));
    descriptor.setTAddressMode(address(sampler.address_v));
    descriptor.setRAddressMode(address(sampler.address_v));
    descriptor.setMinFilter(filter(sampler.min));
    descriptor.setMagFilter(filter(sampler.mag));
    descriptor.setMipFilter(match sampler.mip {
        Filter::None => MTLSamplerMipFilter::NotMipmapped,
        Filter::Point => MTLSamplerMipFilter::Nearest,
        Filter::Linear => MTLSamplerMipFilter::Linear,
    });
    gpu.device()
        .newSamplerStateWithDescriptor(&descriptor)
        .ok_or_else(|| fail("sampler allocation failed"))
}

fn sampled_texture(
    gpu: &NativeCompute,
    texture: &Texture,
    sampler: Sampler,
) -> Result<NativeTexture, MetalError> {
    let (faces, cube): (Vec<&[Mip]>, bool) = match texture {
        Texture::D2(mips) => (vec![mips], false),
        Texture::Cube(faces) => (faces.iter().map(Vec::as_slice).collect(), true),
    };
    let base = &faces[0][0];
    if base.width > 4096 || base.height > 4096 {
        return Err(fail("sampled texture dimensions outside native profile"));
    }
    let all_unorm = faces
        .iter()
        .flat_map(|face| face.iter())
        .flat_map(|mip| mip.pixels.iter().flatten())
        .all(|&v| v == f32::from(unorm(v)) / 255.0);
    let format = if all_unorm {
        MTLPixelFormat::RGBA8Unorm
    } else {
        MTLPixelFormat::RGBA32Float
    };
    if !all_unorm
        && [sampler.min, sampler.mag, sampler.mip].contains(&Filter::Linear)
        && !gpu.device().supports32BitFloatFiltering()
    {
        return Err(fail("native device lacks 32-bit float texture filtering"));
    }
    // SAFETY: Raster validation verifies each dimension and mip shape,
    // including six complete square faces for a cubemap.
    let desc = unsafe {
        if cube {
            MTLTextureDescriptor::textureCubeDescriptorWithPixelFormat_size_mipmapped(
                format,
                base.width as usize,
                faces[0].len() > 1,
            )
        } else {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format,
                base.width as usize,
                base.height as usize,
                faces[0].len() > 1,
            )
        }
    };
    // SAFETY: Validated mip count does not exceed the full-chain limit.
    unsafe {
        desc.setMipmapLevelCount(faces[0].len());
    }
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(MTLTextureUsage::ShaderRead);
    let result = gpu
        .device()
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| fail("sampled texture allocation failed"))?;
    for (slice, levels) in faces.iter().enumerate() {
        for (level, mip) in levels.iter().enumerate() {
            let bytes: Vec<u8> = if all_unorm {
                mip.pixels.iter().flatten().map(|&v| unorm(v)).collect()
            } else {
                mip.pixels
                    .iter()
                    .flatten()
                    .flat_map(|v| v.to_le_bytes())
                    .collect()
            };
            let row = mip.width as usize * if all_unorm { 4 } else { 16 };
            // SAFETY: Every supplied subresource has exactly the validated
            // tightly packed image data required by this texture.
            unsafe {
                result.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                    region(mip.width as usize, mip.height as usize),
                    level,
                    slice,
                    NonNull::from(bytes.as_slice()).cast(),
                    row,
                    bytes.len(),
                );
            }
        }
    }
    Ok(result)
}

fn alpha_test(compare: Compare, reference: u8) -> String {
    let predicate = match compare {
        Compare::Never => "false",
        Compare::Always => "true",
        Compare::Less => "alpha < reference",
        Compare::Equal => "alpha == reference",
        Compare::LessEqual => "alpha <= reference",
        Compare::Greater => "alpha > reference",
        Compare::NotEqual => "alpha != reference",
        Compare::GreaterEqual => "alpha >= reference",
    };
    format!(
        "float alpha = floor(clamp(co[0].w, 0.0f, 1.0f) * 255.0f + 0.5f); float reference = {reference}.0f; if (!({predicate})) discard_fragment();"
    )
}

// Metal's native combined depth/stencil attachment stores binary32 depth.
// Quantize incoming depth before comparison to preserve the logical D24
// depth test across passes, including EQUAL. The product has at most 48
// significant bits, so integer arithmetic performs one exact round to
// nearest, ties to even using the incoming binary32 value.
const D24_DEPTH: &str = r#"
float d3d9_quantize_d24(float value) {
    // The caller's CPU preflight rejects invalid dynamic depth. These
    // comparisons also guard the bit arithmetic for nonfinite input.
    if (!(value > 0.0f)) return 0.0f;
    if (value >= 1.0f) return 1.0f;
    uint bits = as_type<uint>(value);
    uint exponent = (bits >> 23u) & 255u;
    if (exponent < 102u) return 0.0f;
    ulong significand = ulong((bits & 0x7fffffu) | 0x800000u);
    ulong product = significand * 16777215ul;
    uint shift = 150u - exponent;
    ulong integer = product >> shift;
    ulong remainder = product & ((1ul << shift) - 1ul);
    ulong halfway = 1ul << (shift - 1u);
    if (remainder > halfway || (remainder == halfway && (integer & 1ul) != 0ul)) {
        ++integer;
    }
    return float(integer) / 16777215.0f;
}
"#;

fn normalized_depth(source: String, scene: &Scene) -> Result<String, MetalError> {
    const FIELD: &str = "float depth [[depth(any)]];";
    const ASSIGNMENT: &str = "result.depth=depth[0].x;";
    let d24 = scene.framebuffer.depth_format == DepthFormat::D24S8;
    let state = &scene.draw.state;
    let authored = source.contains(FIELD);
    if !authored && !d24 && state.depth_bias == 0.0 && state.slope_scaled_depth_bias == 0.0 {
        return Ok(source);
    }
    let normalize = |value: &str| {
        if d24 {
            format!("d3d9_quantize_d24({value})")
        } else {
            format!("clamp({value}, 0.0f, 1.0f)")
        }
    };
    let mut source = if authored {
        if !source.contains(ASSIGNMENT) {
            return Err(fail(
                "generated shader lacks declared depth output assignment",
            ));
        }
        source.replace(
            ASSIGNMENT,
            &format!("result.depth={};", normalize("depth[0].x")),
        )
    } else {
        // D3D9 constant depth bias is in normalized depth units; Metal's
        // fixed-function offset conversion depends on the native depth
        // format. Evaluate the D3D9 expression in the actual fragment
        // shader using the rasterized depth and native derivatives instead.
        const STRUCT: &str = "struct FragmentOut {";
        const START: &str = "misc[1]=float4(front?1.0f:-1.0f);";
        const END: &str = "return result; }";
        if !source.contains(STRUCT) || !source.contains(START) {
            return Err(fail(
                "generated shader lacks fragment depth insertion points",
            ));
        }
        let depth_bias = format!("{:.9e}f", state.depth_bias);
        let slope_bias = format!("{:.9e}f", state.slope_scaled_depth_bias);
        let expression = if state.slope_scaled_depth_bias == 0.0 {
            format!("input.position.z + {depth_bias}")
        } else {
            format!(
                "input.position.z + {depth_bias} + {slope_bias} * max(abs(dfdx(input.position.z)), abs(dfdy(input.position.z)))"
            )
        };
        let source = source
            .replace(STRUCT, &format!("{STRUCT}\n{FIELD}"))
            .replace(
                START,
                &format!("{START}\nfloat d3d9_raster_depth = {expression};"),
            );
        let (before, after) = source
            .rsplit_once(END)
            .ok_or_else(|| fail("generated shader lacks fragment return"))?;
        format!(
            "{before}result.depth={};\n{END}{after}",
            normalize("d3d9_raster_depth")
        )
    };
    if d24 {
        const START: &str = "struct Varyings {";
        if !source.contains(START) {
            return Err(fail(
                "generated shader lacks global depth helper insertion point",
            ));
        }
        source = source.replacen(START, &format!("{D24_DEPTH}\n{START}"), 1);
    }
    Ok(source)
}

fn vertex_format(format: VertexFormat) -> (MTLVertexFormat, usize) {
    match format {
        VertexFormat::Float1 => (MTLVertexFormat::Float, 4),
        VertexFormat::Float2 => (MTLVertexFormat::Float2, 4),
        VertexFormat::Float3 => (MTLVertexFormat::Float3, 4),
        VertexFormat::Float4 => (MTLVertexFormat::Float4, 4),
        VertexFormat::D3dColor => (MTLVertexFormat::UChar4Normalized_BGRA, 4),
        VertexFormat::Ubyte4 => (MTLVertexFormat::UChar4, 1),
        VertexFormat::Ubyte4N => (MTLVertexFormat::UChar4Normalized, 1),
        VertexFormat::Short2N => (MTLVertexFormat::Short2Normalized, 2),
        VertexFormat::Short4N => (MTLVertexFormat::Short4Normalized, 2),
    }
}

struct NativeGeometry {
    descriptor: Option<Retained<MTLVertexDescriptor>>,
    streams: Vec<(usize, NativeBuffer)>,
    index_buffer: NativeBuffer,
    index_type: MTLIndexType,
    index_count: usize,
    instance_count: usize,
    primitive: MTLPrimitiveType,
}

const STREAM_BUFFER_BASE: usize = 8;

fn native_geometry(gpu: &NativeCompute, draw: &Draw) -> Result<NativeGeometry, MetalError> {
    if let Some(geometry) = &draw.geometry {
        let descriptor = MTLVertexDescriptor::new();
        let mut streams = Vec::new();
        let mut used = [false; 8];
        for element in &geometry.elements {
            let stream = geometry
                .streams
                .get(element.stream)
                .ok_or_else(|| fail("native vertex stream index out of range"))?;
            let (format, alignment) = vertex_format(element.format);
            if element.register >= 16
                || element.stream >= used.len()
                || !(1..=2048).contains(&stream.stride)
                || !stream.stride.is_multiple_of(4)
                || !element.offset.is_multiple_of(alignment)
                || element
                    .offset
                    .checked_add(element.format.size())
                    .is_none_or(|end| end > stream.stride)
            {
                return Err(fail(
                    "vertex attribute or stride outside native alignment limits",
                ));
            }
            let slot = STREAM_BUFFER_BASE + element.stream;
            if !used[element.stream] {
                // Preserve the guest stream's byte layout. Rebase the
                // requested subrange to Metal buffer offset zero.
                let bytes = stream
                    .bytes
                    .get(stream.offset..)
                    .filter(|bytes| !bytes.is_empty())
                    .ok_or_else(|| fail("native vertex stream has no storage"))?;
                let step = stream.instance_step.unwrap_or(1);
                if !(1..=u32::MAX as usize).contains(&step) {
                    return Err(fail("native vertex step rate outside profile"));
                }
                // SAFETY: Validated stream slots lie in 8..16; strides,
                // step rates and all raw index reads hold complete records.
                let layout = unsafe { descriptor.layouts().objectAtIndexedSubscript(slot) };
                unsafe {
                    layout.setStride(stream.stride);
                    layout.setStepRate(step);
                }
                layout.setStepFunction(if stream.instance_step.is_some() {
                    MTLVertexStepFunction::PerInstance
                } else {
                    MTLVertexStepFunction::PerVertex
                });
                streams.push((slot, buffer(gpu, bytes)?));
                used[element.stream] = true;
            }
            // SAFETY: Core scene validation bounds every register and stream,
            // prohibits duplicate attributes and checks each element access.
            let attribute = unsafe {
                descriptor
                    .attributes()
                    .objectAtIndexedSubscript(element.register)
            };
            attribute.setFormat(format);
            unsafe {
                attribute.setOffset(element.offset);
                attribute.setBufferIndex(slot);
            }
        }
        let (index_type, bytes) = if geometry.index_width == 2
            && geometry
                .indices
                .iter()
                .all(|&index| u16::try_from(index).is_ok())
        {
            (
                MTLIndexType::UInt16,
                geometry
                    .indices
                    .iter()
                    .flat_map(|&i| (i as u16).to_le_bytes())
                    .collect::<Vec<_>>(),
            )
        } else {
            (
                MTLIndexType::UInt32,
                geometry
                    .indices
                    .iter()
                    .flat_map(|i| i.to_le_bytes())
                    .collect(),
            )
        };
        Ok(NativeGeometry {
            descriptor: Some(descriptor),
            streams,
            index_buffer: buffer(gpu, &bytes)?,
            index_type,
            index_count: geometry.indices.len(),
            instance_count: geometry.instances,
            primitive: MTLPrimitiveType::Triangle,
        })
    } else {
        // Core callers may submit already decoded float4 input records.
        let vertex_bytes: Vec<u8> = draw
            .vertices
            .iter()
            .flat_map(|v| v.inputs.iter().flatten())
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let (indices, primitive) = match draw.topology {
            Topology::TriangleList => (draw.indices.clone(), MTLPrimitiveType::Triangle),
            Topology::TriangleStrip => (draw.indices.clone(), MTLPrimitiveType::TriangleStrip),
            Topology::TriangleFan => (
                draw.indices[1..]
                    .windows(2)
                    .flat_map(|edge| [draw.indices[0], edge[0], edge[1]])
                    .collect(),
                MTLPrimitiveType::Triangle,
            ),
        };
        let bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        Ok(NativeGeometry {
            descriptor: None,
            streams: vec![(0, buffer(gpu, &vertex_bytes)?)],
            index_buffer: buffer(gpu, &bytes)?,
            index_count: indices.len(),
            index_type: MTLIndexType::UInt32,
            instance_count: 1,
            primitive,
        })
    }
}

type SampleBinding = (
    usize,
    NativeTexture,
    Retained<ProtocolObject<dyn MTLSamplerState>>,
);

fn sampled_bindings(
    gpu: &NativeCompute,
    shader: &Shader,
    textures: &[Option<Texture>],
    samplers: &[Sampler],
) -> Result<Vec<SampleBinding>, MetalError> {
    let limit = if shader.stage == Stage::Vertex { 4 } else { 16 };
    let mut result = Vec::new();
    for declaration in &shader.declarations {
        if declaration.register.kind != RegisterKind::Sampler {
            continue;
        }
        let slot = usize::from(declaration.register.index);
        if slot >= limit {
            return Err(fail("shader-stage sampler slot outside profile"));
        }
        let sampler = samplers.get(slot).copied().unwrap_or_default();
        let null_mip = || Mip {
            width: 1,
            height: 1,
            pixels: vec![[0., 0., 0., 1.]],
        };
        let placeholder;
        let texture = match (
            declaration.usage,
            textures.get(slot).and_then(Option::as_ref),
        ) {
            (Usage::Sampler2D, Some(texture @ Texture::D2(_)))
            | (Usage::SamplerCube, Some(texture @ Texture::Cube(_))) => texture,
            (Usage::Sampler2D, None) => {
                placeholder = Texture::D2(vec![null_mip()]);
                &placeholder
            }
            (Usage::SamplerCube, None) => {
                placeholder = Texture::Cube(std::array::from_fn(|_| vec![null_mip()]));
                &placeholder
            }
            _ => {
                return Err(fail(format!(
                    "incompatible or unsupported texture dimension at sampler {slot}"
                )));
            }
        };
        // D3D9 null sampling returns black with alpha one. A real native
        // immutable 1x1 texture supplies that result in the GPU sampler.
        result.push((
            slot,
            sampled_texture(gpu, texture, sampler)?,
            make_sampler(gpu, sampler)?,
        ));
    }
    Ok(result)
}

fn pipeline_source(scene: &Scene) -> Result<String, MetalError> {
    let mut source = match &scene.draw.geometry {
        Some(geometry) => {
            msl::emit_layout(&scene.draw.vertex, &scene.draw.pixel, &geometry.elements)
        }
        None => msl::emit(&scene.draw.vertex, &scene.draw.pixel),
    }
    .map_err(|error| fail(format!("{error:?}")))?;
    if let Some((func, reference)) = scene.draw.state.alpha_test {
        const MARKER: &str = "// d3d9_alpha_test";
        if !source.contains(MARKER) {
            return Err(fail(
                "generated fragment shader lacks alpha-test insertion point",
            ));
        }
        source = source.replace(MARKER, &alpha_test(func, reference));
    }
    normalized_depth(source, scene)
}

/// Render on a native Apple GPU and return actual attachment contents.
/// No software result is substituted if a Metal feature is unavailable.
pub fn render(gpu: &NativeCompute, scene: &Scene) -> Result<Framebuffer, MetalError> {
    // Validate dynamic shader addresses, loop bounds and concrete samples even
    // when a caller uses this native entry point outside the guest loader.
    drop(xenora_d3d9::raster::render(scene).map_err(|error| fail(format!("{error:?}")))?);
    autoreleasepool(|_| render_validated(gpu, scene))
}

fn render_validated(gpu: &NativeCompute, scene: &Scene) -> Result<Framebuffer, MetalError> {
    let fb = &scene.framebuffer;
    let draw = &scene.draw;
    let state = &draw.state;
    let extent = [fb.width as usize, fb.height as usize];
    let [width, height] = extent;
    if width > 4096 || height > 4096 || fb.depth.iter().any(|v| !(0.0..=1.0).contains(v)) {
        return Err(fail(
            "attachment dimensions or depth values outside native profile",
        ));
    }
    if draw.indices.len() < 3 {
        let mut unchanged = fb.clone();
        unchanged.samples_passed = 0;
        return Ok(unchanged);
    }
    let geometry = native_geometry(gpu, draw)?;
    let vertex_sampled = sampled_bindings(
        gpu,
        &draw.vertex,
        &draw.vertex_textures,
        &draw.vertex_samplers,
    )?;
    let pixel_sampled = sampled_bindings(gpu, &draw.pixel, &draw.textures, &draw.samplers)?;
    let source = pipeline_source(scene)?;
    crate::validate_msl_source(&source, &["d3d9_vertex", "d3d9_fragment"])?;
    let options = crate::compute::compile_options()?;
    let library = gpu
        .device()
        .newLibraryWithSource_options_error(&NSString::from_str(&source), Some(&options))
        .map_err(|error| fail(error.localizedDescription().to_string()))?;
    let vertex = library
        .newFunctionWithName(&NSString::from_str("d3d9_vertex"))
        .ok_or_else(|| fail("missing vertex entry"))?;
    let fragment = library
        .newFunctionWithName(&NSString::from_str("d3d9_fragment"))
        .ok_or_else(|| fail("missing fragment entry"))?;
    let combined = fb.depth_format == DepthFormat::D24S8;
    if combined && !gpu.device().supportsFamily(MTLGPUFamily::Apple7) {
        return Err(fail(
            "combined native depth/stencil requires Apple GPU family 7",
        ));
    }
    let depth_format = if combined {
        MTLPixelFormat::Depth32Float_Stencil8
    } else {
        MTLPixelFormat::Depth32Float
    };
    let pipeline_desc = MTLRenderPipelineDescriptor::new();
    pipeline_desc.setVertexFunction(Some(&vertex));
    pipeline_desc.setFragmentFunction(Some(&fragment));
    if let Some(descriptor) = &geometry.descriptor {
        pipeline_desc.setVertexDescriptor(Some(descriptor));
    }
    pipeline_desc.setDepthAttachmentPixelFormat(depth_format);
    if combined {
        pipeline_desc.setStencilAttachmentPixelFormat(depth_format);
    }
    let pass = MTLRenderPassDescriptor::new();
    let mut colors = Vec::new();
    for (slot, (&format, pixels)) in fb.color_formats.iter().zip(&fb.colors).enumerate() {
        let color = make_color(gpu, width, height, format, pixels)?;
        // SAFETY: The validated framebuffer has at most four attachments.
        let attachment = unsafe {
            pipeline_desc
                .colorAttachments()
                .objectAtIndexedSubscript(slot)
        };
        attachment.setPixelFormat(color_format(format));
        attachment.setWriteMask(write_mask(state.color_write[slot]));
        if let Some(blend) = state.blend {
            attachment.setBlendingEnabled(true);
            let alpha = blend.alpha.unwrap_or(blend.color);
            attachment.setSourceRGBBlendFactor(factor(blend.color.src, false));
            attachment.setDestinationRGBBlendFactor(factor(blend.color.dst, false));
            attachment.setRgbBlendOperation(blend_op(blend.color.op));
            attachment.setSourceAlphaBlendFactor(factor(alpha.src, true));
            attachment.setDestinationAlphaBlendFactor(factor(alpha.dst, true));
            attachment.setAlphaBlendOperation(blend_op(alpha.op));
        }
        // SAFETY: Same validated attachment index as the pipeline descriptor.
        let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(slot) };
        attachment.setTexture(Some(&color));
        attachment.setLoadAction(MTLLoadAction::Load);
        attachment.setStoreAction(MTLStoreAction::Store);
        colors.push(color);
    }
    let pipeline = gpu
        .device()
        .newRenderPipelineStateWithDescriptor_error(&pipeline_desc)
        .map_err(|error| fail(error.localizedDescription().to_string()))?;
    if std::env::var("MTL_SHADER_VALIDATION").as_deref() == Ok("1") {
        if !pipeline.respondsToSelector(sel!(shaderValidation)) {
            return Err(fail("Metal cannot query render shader validation"));
        }
        // SAFETY: Availability was checked and the pipeline remains local.
        if unsafe { pipeline.shaderValidation() } != MTLShaderValidation::Enabled {
            return Err(fail("requested shader validation is inactive"));
        }
    }
    // SAFETY: Dimensions and depth attachment format are validated.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            depth_format,
            width,
            height,
            false,
        )
    };
    desc.setStorageMode(MTLStorageMode::Private);
    desc.setUsage(MTLTextureUsage::RenderTarget);
    let depth_texture = gpu
        .device()
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| fail("depth/stencil allocation failed"))?;
    let depth_option = if combined {
        MTLBlitOption::DepthFromDepthStencil
    } else {
        MTLBlitOption::None
    };
    let depth_upload: Vec<u8> = fb.depth.iter().flat_map(|v| v.to_le_bytes()).collect();
    transfer_plane(
        gpu,
        &depth_texture,
        extent,
        4,
        depth_option,
        Some(&depth_upload),
    )?;
    pass.depthAttachment().setTexture(Some(&depth_texture));
    pass.depthAttachment().setLoadAction(MTLLoadAction::Load);
    pass.depthAttachment().setStoreAction(MTLStoreAction::Store);
    if combined {
        transfer_plane(
            gpu,
            &depth_texture,
            extent,
            1,
            MTLBlitOption::StencilFromDepthStencil,
            Some(&fb.stencil),
        )?;
        pass.stencilAttachment().setTexture(Some(&depth_texture));
        pass.stencilAttachment().setLoadAction(MTLLoadAction::Load);
        pass.stencilAttachment()
            .setStoreAction(MTLStoreAction::Store);
    }
    let depth_desc = MTLDepthStencilDescriptor::new();
    depth_desc.setDepthCompareFunction(if state.depth_enable {
        compare(state.depth_func)
    } else {
        MTLCompareFunction::Always
    });
    depth_desc.setDepthWriteEnabled(state.depth_enable && state.depth_write);
    if let Some(stencil) = state.stencil {
        depth_desc.setFrontFaceStencil(Some(&stencil_face(
            stencil.front,
            stencil.read_mask,
            stencil.write_mask,
        )));
        depth_desc.setBackFaceStencil(Some(&stencil_face(
            stencil.back,
            stencil.read_mask,
            stencil.write_mask,
        )));
    }
    let depth_state = gpu
        .device()
        .newDepthStencilStateWithDescriptor(&depth_desc)
        .ok_or_else(|| fail("depth/stencil state creation failed"))?;
    let vertex_constants = constants(gpu, &draw.vertex_constants)?;
    let fragment_constants = constants(gpu, &draw.pixel_constants)?;
    let visibility = buffer(gpu, &[0; 8])?;
    pass.setVisibilityResultBuffer(Some(&visibility));
    let command = gpu
        .queue()
        .commandBuffer()
        .ok_or_else(|| fail("draw command buffer unavailable"))?;
    let encoder = command
        .renderCommandEncoderWithDescriptor(&pass)
        .ok_or_else(|| fail("render encoder unavailable"))?;
    encoder.setRenderPipelineState(&pipeline);
    encoder.setDepthStencilState(Some(&depth_state));
    encoder.setFrontFacingWinding(MTLWinding::Clockwise);
    encoder.setCullMode(match state.cull {
        Cull::None => MTLCullMode::None,
        Cull::Clockwise => MTLCullMode::Front,
        Cull::CounterClockwise => MTLCullMode::Back,
    });
    if let Some(stencil) = state.stencil {
        encoder.setStencilReferenceValue(u32::from(stencil.reference));
    }
    if let Some(blend) = state.blend {
        let [r, g, b, a] = blend.factor;
        encoder.setBlendColorRed_green_blue_alpha(r, g, b, a);
    }
    encoder.setViewport(MTLViewport {
        originX: f64::from(state.viewport.x) + 0.5,
        originY: f64::from(state.viewport.y) + 0.5,
        width: f64::from(state.viewport.width),
        height: f64::from(state.viewport.height),
        znear: f64::from(state.viewport.min_depth),
        zfar: f64::from(state.viewport.max_depth),
    });
    let viewport = state.viewport;
    let mut rect = [
        viewport.x,
        viewport.y,
        viewport.x + viewport.width,
        viewport.y + viewport.height,
    ];
    if let Some(scissor) = state.scissor {
        rect[0] = rect[0].max(scissor.left);
        rect[1] = rect[1].max(scissor.top);
        rect[2] = rect[2].min(scissor.right);
        rect[3] = rect[3].min(scissor.bottom);
    }
    let visible = rect[0] < rect[2] && rect[1] < rect[3] && geometry.index_count != 0;
    if visible {
        encoder.setScissorRect(MTLScissorRect {
            x: rect[0] as usize,
            y: rect[1] as usize,
            width: (rect[2] - rect[0]) as usize,
            height: (rect[3] - rect[1]) as usize,
        });
        // SAFETY: Scene validation bounds every index and sampler slot.
        // Buffers hold the ABI's required complete records and are retained
        // locally until completion. All textures come from this device.
        unsafe {
            for (slot, vertices) in &geometry.streams {
                encoder.setVertexBuffer_offset_atIndex(Some(vertices), 0, *slot);
            }
            for (i, buf) in vertex_constants.iter().enumerate() {
                encoder.setVertexBuffer_offset_atIndex(Some(buf), 0, i + 2);
            }
            for (i, buf) in fragment_constants.iter().enumerate() {
                encoder.setFragmentBuffer_offset_atIndex(Some(buf), 0, i + 2);
            }
            for (slot, tex, samp) in &vertex_sampled {
                encoder.setVertexTexture_atIndex(Some(tex), *slot);
                encoder.setVertexSamplerState_atIndex(Some(samp), *slot);
            }
            for (slot, tex, samp) in &pixel_sampled {
                encoder.setFragmentTexture_atIndex(Some(tex), *slot);
                encoder.setFragmentSamplerState_atIndex(Some(samp), *slot);
            }
            encoder.setVisibilityResultMode_offset(MTLVisibilityResultMode::Counting, 0);
            encoder.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount(
                geometry.primitive,
                geometry.index_count,
                geometry.index_type,
                &geometry.index_buffer,
                0,
                geometry.instance_count,
            );
        }
    }
    encoder.endEncoding();
    crate::compute::complete_command(&command)?;
    let mut out = fb.clone();
    // SAFETY: GPU command completed and visibility owns a shared eight-byte buffer.
    let mut count = [0; 8];
    unsafe {
        copy_nonoverlapping(
            visibility.contents().cast::<u8>().as_ptr(),
            count.as_mut_ptr(),
            count.len(),
        );
    }
    out.samples_passed = u64::from_le_bytes(count);
    for (slot, texture) in colors.iter().enumerate() {
        out.colors[slot] = read_color(texture, fb.color_formats[slot], width, height);
    }
    let depth_readback = transfer_plane(gpu, &depth_texture, extent, 4, depth_option, None)?;
    out.depth = depth_readback
        .as_chunks::<4>()
        .0
        .iter()
        .map(|v| {
            let value = f32::from_le_bytes(*v);
            if combined {
                ((f64::from(value) * 16_777_215.0).round_ties_even() / 16_777_215.0) as f32
            } else {
                value
            }
        })
        .collect();
    if combined {
        out.stencil = transfer_plane(
            gpu,
            &depth_texture,
            extent,
            1,
            MTLBlitOption::StencilFromDepthStencil,
            None,
        )?;
    }
    Ok(out)
}
