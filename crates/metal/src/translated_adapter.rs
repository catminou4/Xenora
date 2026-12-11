// SPDX-License-Identifier: GPL-3.0-or-later

use super::render::{ExtendedTranslatedPass, NativeTexture, TranslatedNativeSurfaces};
use objc2_metal::{
    MTLBlitOption, MTLDevice, MTLOrigin, MTLPixelFormat, MTLRegion, MTLResource, MTLSize,
    MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use std::collections::BTreeMap;
use std::ptr::NonNull;
use xenora_ref::blend::{RefBlend, RefBlendFactor, RefBlendOperation};
use xenora_ref::depth::CompareFunction;
use xenora_ref::graphics::{
    RefAttachment, RefColorFormat, RefGraphicsSampler, RefGraphicsTexture,
    RefGraphicsTextureFormat, RefStencilFace, RefStencilOperation, RefTextureDimension,
    RefTranslatedDraw, RefTranslatedDrawOutput,
};
use xenora_ref::indexed::RefIndices;
use xenora_texture::{
    AddressMode, BcCopyAlignment, BcFormat, BcTextureDesc, BcTextureLayout, BorderColor,
    FilterMode, PackedBcUpload, SamplerDesc, decode_bc1,
};

use super::{
    BlendFactor, BlendOperation, BlendState, ColorWriteMask, DepthCompare, IndexBuffer, MetalError,
    NativeCompute, TranslatedColorAttachment, TranslatedConstantBuffer, TranslatedDepthAttachment,
    TranslatedIndexedPass, TranslatedIndexedScene, TranslatedLoad, TranslatedSampledTexture,
    TranslatedStencilAttachment, TranslatedStencilFace, TranslatedStencilOperation,
};
use crate::sampler::MetalSampler;
use crate::texture_detile::MetalBcTexture;
use crate::texture_pipeline::{MetalRgba8Texture, Rgba8MipLevel, Rgba8TextureDesc};

enum UploadedTexture {
    Native(NativeTexture),
    Rgba8(MetalRgba8Texture),
    Bc1(MetalBcTexture),
}

impl UploadedTexture {
    fn raw(&self) -> &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLTexture> {
        match self {
            Self::Native(texture) => texture,
            Self::Rgba8(texture) => texture.raw(),
            Self::Bc1(texture) => texture.raw(),
        }
    }
}

fn sampler_desc(raw: RefGraphicsSampler) -> Result<SamplerDesc, MetalError> {
    let invalid = || {
        MetalError::new(
            "translated sampler",
            "unsupported filter, address mode, border color or LOD",
        )
    };
    if raw.filter & !0x15 != 0 || !(-16.0..=15.99).contains(&raw.mip_lod_bias) {
        return Err(invalid());
    }
    let filter = |bit| {
        if raw.filter & bit == 0 {
            FilterMode::Nearest
        } else {
            FilterMode::Linear
        }
    };
    let address = |mode| match mode {
        1 => Ok(AddressMode::Wrap),
        2 => Ok(AddressMode::Mirror),
        3 => Ok(AddressMode::ClampToEdge),
        4 => Ok(AddressMode::ClampToBorder),
        5 => Ok(AddressMode::MirrorOnce),
        _ => Err(invalid()),
    };
    let border_color = match raw.border_color {
        [0.0, 0.0, 0.0, 0.0] => BorderColor::TransparentBlack,
        [0.0, 0.0, 0.0, 1.0] => BorderColor::OpaqueBlack,
        [1.0, 1.0, 1.0, 1.0] => BorderColor::OpaqueWhite,
        _ if raw.address_u != 4 && raw.address_v != 4 => BorderColor::TransparentBlack,
        _ => return Err(invalid()),
    };
    Ok(SamplerDesc {
        min_filter: filter(0x10),
        mag_filter: filter(0x4),
        mip_filter: filter(0x1),
        address_u: address(raw.address_u)?,
        address_v: address(raw.address_v)?,
        min_lod: raw.min_lod,
        max_lod: raw.max_lod,
        explicit_mip: None,
        border_color,
    })
}

fn invalid_texture() -> MetalError {
    MetalError::new(
        "translated sampled texture",
        "invalid mip chain length or dimensions",
    )
}

fn upload_rgba8(
    gpu: &NativeCompute,
    desc: Rgba8TextureDesc,
    mut bytes: &[u8],
) -> Result<UploadedTexture, MetalError> {
    let mut levels = Vec::new();
    for level in 0..desc.mips {
        let (width, height) = desc.mip_extent(level)?;
        let size = width * height * 4;
        let (level_bytes, rest) = bytes.split_at_checked(size).ok_or_else(invalid_texture)?;
        bytes = rest;
        levels.push(Rgba8MipLevel::new_packed(level, width, height, level_bytes));
    }
    if !bytes.is_empty() {
        return Err(invalid_texture());
    }
    Ok(UploadedTexture::Rgba8(MetalRgba8Texture::upload(
        gpu.device(),
        desc,
        &levels,
    )?))
}

/// Native BC1 interpolation may round the palette differently from the
/// canonical integer BC1 decoder. Only selectors that read exact channel
/// extremes or transparent black are admitted to the compressed path.
fn exact_bc1_block(block: [u8; 8], width: usize, height: usize) -> bool {
    let endpoints = [
        u16::from_le_bytes([block[0], block[1]]),
        u16::from_le_bytes([block[2], block[3]]),
    ];
    let exact_endpoint = |word| {
        [0xf800, 0x07e0, 0x001f].into_iter().all(|mask| {
            let channel = word & mask;
            channel == 0 || channel == mask
        })
    };
    (0..height).all(|y| {
        (0..width).all(|x| match (block[4 + y] >> (2 * x)) & 3 {
            selector @ 0..=1 => exact_endpoint(endpoints[usize::from(selector)]),
            3 => endpoints[0] <= endpoints[1],
            _ => false,
        })
    })
}

/// Return a canonical RGBA8 mip chain if any selected BC1 texel needs
/// deterministic palette expansion. Otherwise the original compressed chain
/// can be uploaded directly. Every logical mip extent is preserved.
fn canonical_bc1(desc: Rgba8TextureDesc, bytes: &[u8]) -> Result<Option<Vec<u8>>, MetalError> {
    let layout = BcTextureLayout::new(
        BcTextureDesc {
            width: desc.width,
            height: desc.height,
            mips: desc.mips,
            layers: 1,
            format: BcFormat::Bc1,
        },
        BcCopyAlignment::TIGHT,
    )
    .map_err(|_| invalid_texture())?;
    let upload = PackedBcUpload::new(&layout, bytes).map_err(|_| invalid_texture())?;
    let levels = (0..desc.mips)
        .map(|level| upload.subresource(0, level).map_err(|_| invalid_texture()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut exact = true;
    for level in &levels {
        for block_y in 0..level.height.div_ceil(4) {
            for block_x in 0..level.width.div_ceil(4) {
                let offset = block_y * level.row_pitch + block_x * 8;
                let block = level.bytes[offset..offset + 8].try_into().unwrap();
                let width = (level.width - block_x * 4).min(4);
                let height = (level.height - block_y * 4).min(4);
                exact &= exact_bc1_block(block, width, height);
            }
        }
    }
    if exact {
        return Ok(None);
    }

    let mut rgba = Vec::new();
    for level in levels {
        let start = rgba.len();
        rgba.resize(start + level.width * level.height * 4, 0);
        for block_y in 0..level.height.div_ceil(4) {
            for block_x in 0..level.width.div_ceil(4) {
                let offset = block_y * level.row_pitch + block_x * 8;
                let decoded = decode_bc1(level.bytes[offset..offset + 8].try_into().unwrap());
                let width = (level.width - block_x * 4).min(4);
                let height = (level.height - block_y * 4).min(4);
                for y in 0..height {
                    let destination = start + ((block_y * 4 + y) * level.width + block_x * 4) * 4;
                    rgba[destination..destination + width * 4]
                        .copy_from_slice(decoded[y * 4..y * 4 + width].as_flattened());
                }
            }
        }
    }
    Ok(Some(rgba))
}

fn upload_texture(
    gpu: &NativeCompute,
    view: &RefGraphicsTexture<'_>,
) -> Result<UploadedTexture, MetalError> {
    if !(1..=8).contains(&view.mips) || view.width > 1920 || view.height > 1920 {
        return Err(invalid_texture());
    }
    let desc = Rgba8TextureDesc::new(view.width, view.height, view.mips)?;
    match (view.dimension, view.format) {
        (RefTextureDimension::D2, RefGraphicsTextureFormat::Rgba8Unorm) => {
            upload_rgba8(gpu, desc, view.bytes)
        }
        (RefTextureDimension::D2, RefGraphicsTextureFormat::Bc1Unorm) => {
            if let Some(rgba) = canonical_bc1(desc, view.bytes)? {
                upload_rgba8(gpu, desc, &rgba)
            } else {
                Ok(UploadedTexture::Bc1(MetalBcTexture::upload_bc1(
                    gpu.device(),
                    view.width,
                    view.height,
                    view.mips,
                    view.bytes,
                )?))
            }
        }
        _ => upload_layered_texture(gpu, view, desc),
    }
}

fn upload_layered_texture(
    gpu: &NativeCompute,
    view: &RefGraphicsTexture<'_>,
    desc: Rgba8TextureDesc,
) -> Result<UploadedTexture, MetalError> {
    use RefGraphicsTextureFormat as F;
    let (kind, layers, array_length) = match view.dimension {
        RefTextureDimension::D2 => (MTLTextureType::Type2D, 1, 1),
        RefTextureDimension::Array { layers } if (1..=64).contains(&layers) => (
            MTLTextureType::Type2DArray,
            layers as usize,
            layers as usize,
        ),
        RefTextureDimension::Cube if view.width == view.height => (MTLTextureType::TypeCube, 6, 1),
        _ => return Err(invalid_texture()),
    };
    let format = match view.format {
        F::R32Float => MTLPixelFormat::R32Float,
        F::D32Float => MTLPixelFormat::Depth32Float,
        _ => MTLPixelFormat::RGBA8Unorm,
    };
    let block_bytes = match view.format {
        F::Bc1Unorm | F::Bc4Unorm => Some(8),
        F::Bc2Unorm | F::Bc3Unorm | F::Bc5Unorm | F::Bc7Unorm => Some(16),
        _ => None,
    };
    let mut bytes = view.bytes;
    let mut levels = Vec::new();
    // Validate the complete chain before Metal allocation. Canonical block decoding
    // also preserves partial edge blocks and the layer-major mip layout.
    for layer in 0..layers {
        for mip in 0..view.mips {
            let (width, height) = desc.mip_extent(mip)?;
            let size = block_bytes.map_or(width * height * 4, |block| {
                width.div_ceil(4) * height.div_ceil(4) * block
            });
            let (data, rest) = bytes.split_at_checked(size).ok_or_else(invalid_texture)?;
            bytes = rest;
            levels.push((layer, mip, width, height, data));
        }
    }
    let native_bytes = levels
        .iter()
        .map(|(_, _, width, height, _)| width * height * 4)
        .sum::<usize>();
    if !bytes.is_empty() || native_bytes > 64 * 1024 * 1024 {
        return Err(invalid_texture());
    }
    let descriptor = MTLTextureDescriptor::new();
    descriptor.setTextureType(kind);
    descriptor.setPixelFormat(format);
    // SAFETY: dimensions and mip counts are bounded and cube length counts cubes.
    unsafe {
        descriptor.setWidth(view.width);
        descriptor.setHeight(view.height);
        descriptor.setMipmapLevelCount(view.mips as usize);
        descriptor.setArrayLength(array_length);
    }
    descriptor.setStorageMode(if format == MTLPixelFormat::Depth32Float {
        MTLStorageMode::Private
    } else {
        MTLStorageMode::Shared
    });
    descriptor.setUsage(MTLTextureUsage::ShaderRead);
    let texture = gpu
        .device()
        .newTextureWithDescriptor(&descriptor)
        .ok_or_else(invalid_texture)?;
    for (layer, mip, width, height, data) in levels {
        let mut decoded = Vec::new();
        let data = if let Some(block_bytes) = block_bytes {
            decoded.resize(width * height * 4, 0);
            for by in 0..height.div_ceil(4) {
                for bx in 0..width.div_ceil(4) {
                    let offset = (by * width.div_ceil(4) + bx) * block_bytes;
                    let block = &data[offset..offset + block_bytes];
                    let rgba = match view.format {
                        F::Bc1Unorm => decode_bc1(block.try_into().unwrap()),
                        F::Bc2Unorm => xenora_texture::decode_bc2(block.try_into().unwrap()),
                        F::Bc3Unorm => xenora_texture::decode_bc3(block.try_into().unwrap()),
                        F::Bc4Unorm => xenora_texture::decode_bc4_unorm(block.try_into().unwrap())
                            .map(|r| [r, 0, 0, 255]),
                        F::Bc5Unorm => xenora_texture::decode_bc5_unorm(block.try_into().unwrap())
                            .map(|[r, g]| [r, g, 0, 255]),
                        F::Bc7Unorm => xenora_texture::decode_bc7(block.try_into().unwrap()),
                        _ => unreachable!(),
                    };
                    for y in 0..(height - by * 4).min(4) {
                        let count = (width - bx * 4).min(4);
                        let dst = ((by * 4 + y) * width + bx * 4) * 4;
                        decoded[dst..dst + count * 4]
                            .copy_from_slice(rgba[y * 4..y * 4 + count].as_flattened());
                    }
                }
            }
            decoded.as_slice()
        } else {
            data
        };
        if format == MTLPixelFormat::Depth32Float {
            if data
                .as_chunks::<4>()
                .0
                .iter()
                .any(|value| !(0.0..=1.0).contains(&f32::from_le_bytes(*value)))
            {
                return Err(invalid_texture());
            }
            gpu.transfer_translated_subresource(
                &texture,
                [width, height],
                4,
                MTLBlitOption::None,
                Some(data),
                [layer, mip as usize],
            )?;
        } else {
            // SAFETY: the level is tightly packed, and its slice and extent were checked above.
            unsafe {
                texture.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                    MTLRegion {
                        origin: MTLOrigin { x: 0, y: 0, z: 0 },
                        size: MTLSize {
                            width,
                            height,
                            depth: 1,
                        },
                    },
                    mip as usize,
                    layer,
                    NonNull::from(data).cast(),
                    width * 4,
                    width * height * 4,
                );
            }
        }
    }
    Ok(UploadedTexture::Native(texture))
}

/// Resource identities in binding order for one translated draw.
#[derive(Clone, Copy, Debug)]
pub struct TranslatedSurfaceBindings<'a> {
    pub colors: &'a [u64],
    pub depth: Option<u64>,
    pub fragment_textures: &'a [u64],
    pub vertex_textures: &'a [u64],
}

struct CachedSurface {
    texture: NativeTexture,
    bytes: Vec<u8>,
    format: RefGraphicsTextureFormat,
    extent: [usize; 2],
}

// SAFETY: Metal permits native resources to move between threads. The cache
// only reaches its surfaces through exclusive access during render, retains
// no in-flight commands, and never exposes the retained textures to callers.
unsafe impl Send for CachedSurface {}

/// Counts retained native texture bindings in completed translated draws.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TranslatedSurfaceCacheStats {
    pub sampled_reuses: u64,
    pub attachment_reuses: u64,
}

/// Bounded retained native attachments for sequential translated draws. Cached
/// GPU resources are reused only when the caller's current bytes match the
/// successful readback from the last draw. Failed writes invalidate those entries.
#[derive(Default)]
pub struct TranslatedSurfaceCache {
    surfaces: BTreeMap<u64, CachedSurface>,
    stats: TranslatedSurfaceCacheStats,
}

impl TranslatedSurfaceCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> TranslatedSurfaceCacheStats {
        self.stats
    }

    fn find(
        &self,
        id: u64,
        format: RefGraphicsTextureFormat,
        extent: [usize; 2],
        bytes: &[u8],
    ) -> Option<NativeTexture> {
        self.surfaces
            .get(&id)
            .filter(|surface| {
                surface.format == format && surface.extent == extent && surface.bytes == bytes
            })
            .map(|surface| surface.texture.clone())
    }

    fn insert(&mut self, id: u64, surface: CachedSurface) {
        // A small bounded cache, independent of externally assigned handle values.
        while self.surfaces.len() >= 16
            || self.surfaces.values().map(|s| s.bytes.len()).sum::<usize>() + surface.bytes.len()
                > 64 * 1024 * 1024
        {
            if self.surfaces.pop_first().is_none() {
                return;
            }
        }
        self.surfaces.insert(id, surface);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        gpu: &NativeCompute,
        source: &str,
        entries: [&str; 2],
        draw: &RefTranslatedDraw<'_>,
        vertex_bytes: [usize; 4],
        fragment_bytes: [usize; 4],
        writes_depth: bool,
        bindings: TranslatedSurfaceBindings<'_>,
    ) -> Result<RefTranslatedDrawOutput, MetalError> {
        if bindings.colors.len() != draw.colors.len()
            || bindings.depth.is_some() != draw.depth.is_some()
            || bindings.fragment_textures.len() != draw.sampled_textures.len()
            || bindings.vertex_textures.len() != draw.vertex_sampled_textures.len()
        {
            return Err(MetalError::new(
                "translated surface bindings",
                "resource count mismatch",
            ));
        }
        let mut writes = bindings.colors.to_vec();
        writes.extend(bindings.depth);
        writes.sort_unstable();
        if writes.windows(2).any(|pair| pair[0] == pair[1])
            || bindings
                .fragment_textures
                .iter()
                .chain(bindings.vertex_textures)
                .any(|id| writes.contains(id))
        {
            return Err(MetalError::new(
                "translated surface bindings",
                "simultaneous attachment and sampled resource or duplicate attachment",
            ));
        }
        self.surfaces.retain(|_, surface| {
            std::ptr::eq(
                objc2::rc::Retained::as_ptr(&surface.texture.device()),
                gpu.device(),
            )
        });
        let get_sampled = |views: &[RefGraphicsTexture<'_>], ids: &[u64]| {
            views
                .iter()
                .zip(ids)
                .map(|(view, id)| {
                    if view.dimension != RefTextureDimension::D2 || view.mips != 1 {
                        None
                    } else {
                        self.find(*id, view.format, [view.width, view.height], view.bytes)
                    }
                })
                .collect::<Vec<_>>()
        };
        let fragments = get_sampled(draw.sampled_textures, bindings.fragment_textures);
        let vertices = get_sampled(draw.vertex_sampled_textures, bindings.vertex_textures);
        let colors = draw
            .colors
            .iter()
            .zip(bindings.colors)
            .map(|(target, id)| match target.initial {
                RefAttachment::Load(bytes) => self.find(
                    *id,
                    color_format(target.format),
                    draw.extent,
                    bytes.as_flattened(),
                ),
                RefAttachment::Clear(_) => None,
            })
            .collect::<Vec<_>>();
        let depth = bindings
            .depth
            .zip(draw.depth)
            .and_then(|(id, target)| match target.initial {
                RefAttachment::Load(values) if draw.stencil.is_none() => self.find(
                    id,
                    RefGraphicsTextureFormat::D32Float,
                    draw.extent,
                    &depth_bytes(values),
                ),
                _ => None,
            });
        for id in writes {
            self.surfaces.remove(&id);
        }
        let (output, surfaces) = gpu.render_translated_draw_inner(
            source,
            entries,
            draw,
            vertex_bytes,
            fragment_bytes,
            writes_depth,
            &fragments,
            &vertices,
            &colors,
            depth.as_ref(),
        )?;
        self.stats.sampled_reuses = self
            .stats
            .sampled_reuses
            .saturating_add(fragments.iter().chain(&vertices).flatten().count() as u64);
        self.stats.attachment_reuses = self.stats.attachment_reuses.saturating_add(
            (colors.iter().flatten().count() + usize::from(depth.is_some())) as u64,
        );
        for (((id, target), bytes), texture) in bindings
            .colors
            .iter()
            .zip(draw.colors)
            .zip(&output.colors)
            .zip(surfaces.colors)
        {
            self.insert(
                *id,
                CachedSurface {
                    texture,
                    bytes: bytes.as_flattened().to_vec(),
                    format: color_format(target.format),
                    extent: draw.extent,
                },
            );
        }
        if draw.stencil.is_none()
            && let Some(((id, values), texture)) = bindings
                .depth
                .zip(output.depth.as_ref())
                .zip(surfaces.depth)
        {
            self.insert(
                id,
                CachedSurface {
                    texture,
                    bytes: depth_bytes(values),
                    format: RefGraphicsTextureFormat::D32Float,
                    extent: draw.extent,
                },
            );
        }
        Ok(output)
    }
}

fn color_format(format: RefColorFormat) -> RefGraphicsTextureFormat {
    match format {
        RefColorFormat::Rgba8Unorm => RefGraphicsTextureFormat::Rgba8Unorm,
        RefColorFormat::R32Float => RefGraphicsTextureFormat::R32Float,
    }
}

fn depth_bytes(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn validate_sampled_stage(
    source: &str,
    entry: &str,
    views: &[RefGraphicsTexture<'_>],
    legacy_texture: bool,
) -> Result<(), MetalError> {
    let invalid = || {
        MetalError::new(
            "translated sampled stage",
            "texture dimension or comparison sampler differs from the shader binding contract",
        )
    };
    let missing = || {
        MetalError::new(
            "translated binding contract",
            "missing declared sampled resource or instance stream",
        )
    };
    let Some((_, stage)) = source.split_once(&format!("{entry}(")) else {
        return Ok(());
    };
    let (parameters, body) = stage.split_once('{').ok_or_else(invalid)?;
    // The compiler emits the vertex entry immediately before the fragment entry.
    // A following stage must not affect validation of this stage's sampler calls.
    let body = body.split("\nfragment ").next().unwrap_or(body);
    for slot in 0..4 {
        let view = views.iter().find(|view| usize::from(view.slot) == slot);
        let suffix = format!(" tex{slot} [[texture({slot})]]");
        if parameters.contains(&suffix) {
            if view.is_none() && !(legacy_texture && slot == 0) {
                return Err(missing());
            }
            let expected = match view.map(|view| {
                (
                    view.dimension,
                    view.format == RefGraphicsTextureFormat::D32Float,
                )
            }) {
                Some((RefTextureDimension::D2, false)) | None
                    if view.is_some() || legacy_texture && slot == 0 =>
                {
                    "texture2d<float, access::sample>"
                }
                Some((RefTextureDimension::Array { .. }, false)) => {
                    "texture2d_array<float, access::sample>"
                }
                Some((RefTextureDimension::Cube, false)) => "texturecube<float, access::sample>",
                Some((RefTextureDimension::D2, true)) => "depth2d<float>",
                Some((RefTextureDimension::Array { .. }, true)) => "depth2d_array<float>",
                Some((RefTextureDimension::Cube, true)) => "depthcube<float>",
                _ => return Err(invalid()),
            };
            if !parameters.contains(&format!("{expected}{suffix}")) {
                return Err(invalid());
            }
        }
        if parameters.contains(&format!("sampler samp{slot} [[sampler({slot})]]")) {
            if view.is_none() && !(legacy_texture && slot == 0) {
                return Err(missing());
            }
            let comparison = body.contains(&format!(".sample_compare(samp{slot},"));
            if comparison != view.is_some_and(|view| view.sampler.comparison.is_some()) {
                return Err(invalid());
            }
            if let Some(view) = view
                && comparison
                && body.lines().any(|line| {
                    line.contains(&format!(".sample_compare(samp{slot},"))
                        && !line.contains("level(")
                })
                && (view.mips != 1
                    || (view.sampler.filter & 4 != 0) != (view.sampler.filter & 16 != 0))
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

impl NativeCompute {
    /// Adapt a shared translated-draw input to the native Metal backend. The
    /// supplied MSL and compiler metadata must describe its RDNA2 shader pair;
    /// the draw's original shader bytes are for the CPU reference backend.
    /// All returned attachment values come from native GPU readback.
    ///
    /// # Errors
    /// Invalid draw state or bindings, shader compilation, texture upload, or
    /// native Metal execution and readback failure.
    pub fn render_translated_draw(
        &self,
        source: &str,
        entries: [&str; 2],
        draw: &RefTranslatedDraw<'_>,
        vertex_constant_buffer_bytes: [usize; 4],
        fragment_constant_buffer_bytes: [usize; 4],
        writes_depth: bool,
    ) -> Result<RefTranslatedDrawOutput, MetalError> {
        Ok(self
            .render_translated_draw_inner(
                source,
                entries,
                draw,
                vertex_constant_buffer_bytes,
                fragment_constant_buffer_bytes,
                writes_depth,
                &[],
                &[],
                &[],
                None,
            )?
            .0)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_translated_draw_inner(
        &self,
        source: &str,
        entries: [&str; 2],
        draw: &RefTranslatedDraw<'_>,
        vertex_constant_buffer_bytes: [usize; 4],
        fragment_constant_buffer_bytes: [usize; 4],
        writes_depth: bool,
        fragment_surfaces: &[Option<NativeTexture>],
        vertex_surfaces: &[Option<NativeTexture>],
        color_surfaces: &[Option<NativeTexture>],
        depth_surface: Option<&NativeTexture>,
    ) -> Result<(RefTranslatedDrawOutput, TranslatedNativeSurfaces), MetalError> {
        if draw.colors.len() > 4
            || draw
                .colors
                .iter()
                .any(|color| color.format == RefColorFormat::R32Float && color.blend.is_some())
            || draw.vertex_constant_buffers.len() > 4
            || draw.pixel_constant_buffers.len() > 4
            || draw.sampled_textures.len() > 4
            || draw.vertex_sampled_textures.len() > 4
        {
            return Err(MetalError::new(
                "translated draw",
                "attachment or constant buffer count out of bounds",
            ));
        }
        validate_sampled_stage(source, entries[0], draw.vertex_sampled_textures, false)?;
        validate_sampled_stage(
            source,
            entries[1],
            draw.sampled_textures,
            draw.texture.is_some(),
        )?;
        let mut slots = [false; 4];
        slots[0] = draw.texture.is_some();
        for view in draw.sampled_textures {
            let slot = usize::from(view.slot);
            if slot >= slots.len() || slots[slot] {
                return Err(MetalError::new(
                    "translated draw",
                    "invalid or duplicate sampled texture slot",
                ));
            }
            slots[slot] = true;
        }
        let texture = draw
            .texture
            .map(|(bytes, width, height)| {
                let desc = Rgba8TextureDesc::new(width, height, 1)?;
                let texture = MetalRgba8Texture::upload(
                    self.device(),
                    desc,
                    &[Rgba8MipLevel::new_packed(0, width, height, bytes)],
                )?;
                let sampler = MetalSampler::new(self.device(), SamplerDesc::nearest_clamp())?;
                Ok::<_, MetalError>((texture, sampler))
            })
            .transpose()?;
        let upload = |views: &[RefGraphicsTexture<'_>], surfaces: &[Option<NativeTexture>]| {
            views
                .iter()
                .enumerate()
                .map(|(index, view)| {
                    if (view.format == RefGraphicsTextureFormat::D32Float)
                        != view.sampler.comparison.is_some()
                    {
                        return Err(MetalError::new(
                            "translated sampler",
                            "depth format and comparison sampler must agree",
                        ));
                    }
                    let texture = match surfaces.get(index).and_then(Option::as_ref) {
                        Some(surface) => UploadedTexture::Native(surface.clone()),
                        None => upload_texture(self, view)?,
                    };
                    let sampler = MetalSampler::new_comparison(
                        self.device(),
                        sampler_desc(view.sampler)?,
                        view.sampler.comparison.map(compare),
                    )?;
                    Ok((texture, sampler))
                })
                .collect::<Result<Vec<_>, MetalError>>()
        };
        let sampled = upload(draw.sampled_textures, fragment_surfaces)?;
        let vertex_sampled = upload(draw.vertex_sampled_textures, vertex_surfaces)?;
        let sampled_textures: Vec<_> = draw
            .sampled_textures
            .iter()
            .zip(&sampled)
            .map(|(view, (texture, sampler))| TranslatedSampledTexture {
                slot: view.slot,
                texture: texture.raw(),
                sampler,
                lod_bias: view.sampler.mip_lod_bias,
            })
            .collect();
        let vertex_textures: Vec<_> = draw
            .vertex_sampled_textures
            .iter()
            .zip(&vertex_sampled)
            .map(|(view, (texture, sampler))| TranslatedSampledTexture {
                slot: view.slot,
                texture: texture.raw(),
                sampler,
                lod_bias: view.sampler.mip_lod_bias,
            })
            .collect();
        let vertex_constants: Vec<_> = draw
            .vertex_constant_buffers
            .iter()
            .map(|binding| TranslatedConstantBuffer {
                slot: binding.slot,
                bytes: binding.bytes,
            })
            .collect();
        let fragment_constants: Vec<_> = draw
            .pixel_constant_buffers
            .iter()
            .map(|binding| TranslatedConstantBuffer {
                slot: binding.slot,
                bytes: binding.bytes,
            })
            .collect();
        let scene = TranslatedIndexedScene {
            source,
            entries,
            extent: draw.extent,
            clear_color: [0; 4],
            positions: draw.positions,
            attributes: draw.attributes,
            indices: match draw.indices {
                RefIndices::U16(indices) => IndexBuffer::U16(indices),
                RefIndices::U32(indices) => IndexBuffer::U32(indices),
            },
            start_index: draw.start_index,
            index_count: draw.index_count,
            base_vertex: draw.base_vertex,
            instance_count: draw.instance_count,
            start_instance_location: draw.start_instance_location,
            instances: draw.instances,
            sampled_textures: &sampled_textures,
            texture: texture
                .as_ref()
                .map(|(texture, sampler)| (texture, sampler)),
            vertex_constants: &vertex_constants,
            fragment_constants: &fragment_constants,
            depth: None,
        };
        let colors: Vec<_> = draw
            .colors
            .iter()
            .map(|color| {
                let [red, green, blue, alpha] = color.mask;
                TranslatedColorAttachment {
                    load: match color.initial {
                        RefAttachment::Clear(value) => TranslatedLoad::Clear(value),
                        RefAttachment::Load(values) => TranslatedLoad::Load(values.as_flattened()),
                    },
                    blend: color.blend.map(blend),
                    write_mask: ColorWriteMask {
                        red,
                        green,
                        blue,
                        alpha,
                    },
                }
            })
            .collect();
        let formats = draw
            .colors
            .iter()
            .map(|target| target.format)
            .collect::<Vec<_>>();
        let (output, surfaces) = self.render_translated_pass_inner(
            &TranslatedIndexedPass {
                scene: &scene,
                colors: &colors,
                depth: draw.depth.map(|depth| TranslatedDepthAttachment {
                    load: load(depth.initial),
                    compare: compare(depth.compare),
                    write: depth.write,
                }),
                stencil: draw.stencil.map(|stencil| TranslatedStencilAttachment {
                    load: load(stencil.initial),
                    front: stencil_face(stencil.front),
                    back: stencil_face(stencil.back),
                    reference: stencil.reference,
                    read_mask: stencil.read_mask,
                    write_mask: stencil.write_mask,
                }),
                scissor: draw
                    .scissor
                    .map(|scissor| [scissor.left, scissor.top, scissor.right, scissor.bottom]),
                front_counter_clockwise: draw.front_counter_clockwise,
                vertex_constant_buffer_bytes,
                fragment_constant_buffer_bytes,
                writes_depth,
            },
            false,
            &ExtendedTranslatedPass {
                vertex_textures: &vertex_textures,
                raster: draw.raster,
                color_formats: &formats,
                color_surfaces,
                depth_surface,
                strict_texture_types: true,
                dxbc_viewport: None,
                dxbc_count_visibility: false,
                dxbc_depth_bias: None,
                dxbc_vertex_ids: None,
                dxbc_stage_bindings: None,
                dxbc_color_formats: &[],
            },
        )?;
        let colors = output
            .colors
            .into_iter()
            .map(|bytes| {
                let (pixels, remainder) = bytes.as_chunks::<4>();
                if !remainder.is_empty() {
                    return Err(MetalError::new(
                        "translated draw",
                        "unaligned 32-bit color readback",
                    ));
                }
                Ok(pixels.to_vec())
            })
            .collect::<Result<_, MetalError>>()?;
        Ok((
            RefTranslatedDrawOutput {
                colors,
                depth: output.depth,
                stencil: output.stencil,
            },
            surfaces,
        ))
    }
}

fn load<T: Copy>(initial: RefAttachment<'_, T>) -> TranslatedLoad<'_, T, T> {
    match initial {
        RefAttachment::Clear(value) => TranslatedLoad::Clear(value),
        RefAttachment::Load(values) => TranslatedLoad::Load(values),
    }
}

fn compare(value: CompareFunction) -> DepthCompare {
    match value {
        CompareFunction::Never => DepthCompare::Never,
        CompareFunction::Less => DepthCompare::Less,
        CompareFunction::Equal => DepthCompare::Equal,
        CompareFunction::LessEqual => DepthCompare::LessEqual,
        CompareFunction::Greater => DepthCompare::Greater,
        CompareFunction::NotEqual => DepthCompare::NotEqual,
        CompareFunction::GreaterEqual => DepthCompare::GreaterEqual,
        CompareFunction::Always => DepthCompare::Always,
    }
}

fn blend(value: RefBlend) -> BlendState {
    BlendState {
        source_rgb: blend_factor(value.source_rgb),
        destination_rgb: blend_factor(value.destination_rgb),
        rgb_operation: blend_operation(value.rgb_operation),
        source_alpha: blend_factor(value.source_alpha),
        destination_alpha: blend_factor(value.destination_alpha),
        alpha_operation: blend_operation(value.alpha_operation),
    }
}

fn blend_factor(value: RefBlendFactor) -> BlendFactor {
    match value {
        RefBlendFactor::Zero => BlendFactor::Zero,
        RefBlendFactor::One => BlendFactor::One,
        RefBlendFactor::SourceColor => BlendFactor::SourceColor,
        RefBlendFactor::OneMinusSourceColor => BlendFactor::OneMinusSourceColor,
        RefBlendFactor::SourceAlpha => BlendFactor::SourceAlpha,
        RefBlendFactor::OneMinusSourceAlpha => BlendFactor::OneMinusSourceAlpha,
        RefBlendFactor::DestinationColor => BlendFactor::DestinationColor,
        RefBlendFactor::OneMinusDestinationColor => BlendFactor::OneMinusDestinationColor,
        RefBlendFactor::DestinationAlpha => BlendFactor::DestinationAlpha,
        RefBlendFactor::OneMinusDestinationAlpha => BlendFactor::OneMinusDestinationAlpha,
    }
}

fn blend_operation(value: RefBlendOperation) -> BlendOperation {
    match value {
        RefBlendOperation::Add => BlendOperation::Add,
        RefBlendOperation::Subtract => BlendOperation::Subtract,
        RefBlendOperation::ReverseSubtract => BlendOperation::ReverseSubtract,
        RefBlendOperation::Min => BlendOperation::Min,
        RefBlendOperation::Max => BlendOperation::Max,
    }
}

fn stencil_face(face: RefStencilFace) -> TranslatedStencilFace {
    TranslatedStencilFace {
        compare: compare(face.compare),
        fail: stencil_operation(face.fail),
        depth_fail: stencil_operation(face.depth_fail),
        pass: stencil_operation(face.pass),
    }
}

fn stencil_operation(value: RefStencilOperation) -> TranslatedStencilOperation {
    match value {
        RefStencilOperation::Keep => TranslatedStencilOperation::Keep,
        RefStencilOperation::Zero => TranslatedStencilOperation::Zero,
        RefStencilOperation::Replace => TranslatedStencilOperation::Replace,
        RefStencilOperation::IncrementClamp => TranslatedStencilOperation::IncrementClamp,
        RefStencilOperation::DecrementClamp => TranslatedStencilOperation::DecrementClamp,
        RefStencilOperation::Invert => TranslatedStencilOperation::Invert,
        RefStencilOperation::IncrementWrap => TranslatedStencilOperation::IncrementWrap,
        RefStencilOperation::DecrementWrap => TranslatedStencilOperation::DecrementWrap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "gpu-tests")]
    #[test]
    fn native_wireframe_matches_reference_for_one_triangle() {
        use xenora_ref::graphics::{
            RefColorTarget, RefFillMode, RefRasterState, render_translated_draw,
        };
        use xenora_shader::{
            Architecture, PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT, compile_graphics,
        };
        let vs = include_bytes!("../../../fixtures/rdna2/x9-constant-vs.bin");
        let ps = include_bytes!("../../../fixtures/rdna2/x9-constant-ps.bin");
        let shader = compile_graphics(Architecture::Gfx1030, vs, ps)
            .expect("compile constant graphics pair");
        let gpu = NativeCompute::new().expect("native Metal device");
        // A non-axis-aligned edge and distinct horizontal/vertical edges,
        // all inside the viewport and away from pixel-centre ties.
        let positions = [
            [-0.7, 0.675, 0.5, 1.0],
            [0.55, 0.675, 0.5, 1.0],
            [-0.7, -0.5, 0.5, 1.0],
        ];
        let colors = [RefColorTarget {
            format: RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear([0; 4]),
            blend: None,
            mask: [true; 4],
        }];
        let draw = RefTranslatedDraw {
            vertex_shader: vs,
            pixel_shader: ps,
            extent: [8, 8],
            positions: &positions,
            attributes: &[[0.; 4]; 3],
            indices: RefIndices::U16(&[0, 1, 2]),
            start_index: 0,
            index_count: 3,
            base_vertex: 0,
            instance_count: 1,
            start_instance_location: 0,
            instances: None,
            texture: None,
            sampled_textures: &[],
            vertex_sampled_textures: &[],
            raster: RefRasterState {
                fill: RefFillMode::Wireframe,
                ..RefRasterState::default()
            },
            vertex_constant_buffers: &[],
            pixel_constant_buffers: &[],
            colors: &colors,
            depth: None,
            stencil: None,
            scissor: None,
            front_counter_clockwise: false,
        };
        let expected = render_translated_draw(&draw).expect("independent wireframe reference");
        let actual = gpu
            .render_translated_draw(
                &shader.msl,
                [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT],
                &draw,
                [0; 4],
                [0; 4],
                false,
            )
            .expect("native wireframe");
        assert_eq!(actual, expected);
        assert!(actual.colors[0].contains(&[255, 0, 0, 255]));
        assert!(actual.colors[0].contains(&[0; 4]));
    }

    #[cfg(feature = "gpu-tests")]
    #[test]
    fn native_layered_sampling_vertex_sampling_and_strip_restart() {
        use xenora_ref::graphics::{
            RefColorTarget, RefCullMode, RefPrimitiveTopology, RefRasterState,
        };
        let gpu = NativeCompute::new().expect("native Metal device");
        let source = r#"#include <metal_stdlib>
using namespace metal;
struct Stage { float4 position [[position]]; float4 color; };
vertex Stage vs(device const float4* positions [[buffer(0)]], uint i [[vertex_id]], texture2d<float, access::sample> tex0 [[texture(0)]], sampler samp0 [[sampler(0)]], constant float* xenora_lod_bias [[buffer(7)]], device atomic_uint* xenora_sampling_fault [[buffer(8)]]) {
   float v = tex0.sample(samp0, float2(0.5f), level(xenora_lod_bias[0])).r;
   if (!isfinite(v)) atomic_store_explicit(xenora_sampling_fault, 1u, memory_order_relaxed);
   return Stage{positions[i],float4(v)};
}
fragment float4 ps(Stage in [[stage_in]], texturecube<float, access::sample> tex0 [[texture(0)]], sampler samp0 [[sampler(0)]], texture2d_array<float, access::sample> tex1 [[texture(1)]], sampler samp1 [[sampler(1)]], texture2d<float, access::sample> tex2 [[texture(2)]], sampler samp2 [[sampler(2)]]) {
    float cube = tex0.sample(samp0, float3(1,0,0),level(0)).r;
    float arr = tex1.sample(samp1, float2(0.5f),1,level(0)).g;
    float bc = tex2.sample(samp2,float2(0.5f),level(0)).r;
    return float4(in.color.r,cube,arr,bc);
}
"#;
        let vertices = [
            [-1., -1., 0.5, 1.],
            [0., -1., 0.5, 1.],
            [-1., 1., 0.5, 1.],
            [0., 1., 0.5, 1.],
            [0., -1., 0.5, 1.],
            [1., -1., 0.5, 1.],
            [0., 1., 0.5, 1.],
            [1., 1., 0.5, 1.],
        ];
        let vertex = [RefGraphicsTexture {
            slot: 0,
            dimension: RefTextureDimension::D2,
            format: RefGraphicsTextureFormat::R32Float,
            width: 1,
            height: 1,
            mips: 1,
            bytes: &0.25_f32.to_le_bytes(),
            sampler: RefGraphicsSampler::point_clamp(),
        }];
        // Canonical BC3 cube with opaque solid red +X face, other faces blue.
        let mut cube = [0_u8; 96];
        for (face, block) in cube.as_chunks_mut::<16>().0.iter_mut().enumerate() {
            block[0] = 255;
            block[8..10]
                .copy_from_slice(&if face == 0 { 0xf800_u16 } else { 0x001f_u16 }.to_le_bytes());
        }
        let array = [255, 0, 0, 255, 0, 255, 0, 255];
        let block = [255, 0, 0, 0, 0, 0, 0, 0];
        let fragment = [
            RefGraphicsTexture {
                slot: 0,
                dimension: RefTextureDimension::Cube,
                format: RefGraphicsTextureFormat::Bc3Unorm,
                width: 4,
                height: 4,
                mips: 1,
                bytes: &cube,
                sampler: RefGraphicsSampler::point_clamp(),
            },
            RefGraphicsTexture {
                slot: 1,
                dimension: RefTextureDimension::Array { layers: 2 },
                format: RefGraphicsTextureFormat::Rgba8Unorm,
                width: 1,
                height: 1,
                mips: 1,
                bytes: &array,
                sampler: RefGraphicsSampler::point_clamp(),
            },
            RefGraphicsTexture {
                slot: 2,
                format: RefGraphicsTextureFormat::Bc4Unorm,
                width: 4,
                height: 4,
                bytes: &block,
                ..vertex[0]
            },
        ];
        let colors = [RefColorTarget {
            format: RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear([0; 4]),
            blend: None,
            mask: [true; 4],
        }];
        let draw = RefTranslatedDraw {
            vertex_shader: &[],
            pixel_shader: &[],
            extent: [4, 4],
            positions: &vertices,
            attributes: &[[0.; 4]; 8],
            indices: RefIndices::U16(&[0, 1, 2, 3, 0xffff, 4, 5, 6, 7]),
            start_index: 0,
            index_count: 9,
            base_vertex: 0,
            instance_count: 1,
            start_instance_location: 0,
            instances: None,
            texture: None,
            sampled_textures: &fragment,
            vertex_sampled_textures: &vertex,
            raster: RefRasterState {
                topology: RefPrimitiveTopology::TriangleStrip,
                primitive_restart: true,
                ..RefRasterState::default()
            },
            vertex_constant_buffers: &[],
            pixel_constant_buffers: &[],
            colors: &colors,
            depth: None,
            stencil: None,
            scissor: None,
            front_counter_clockwise: false,
        };
        let render = |draw: &RefTranslatedDraw<'_>| {
            gpu.render_translated_draw(source, ["vs", "ps"], draw, [0; 4], [0; 4], false)
        };
        assert_eq!(
            render(&draw).expect("vertex and layered sampling").colors[0],
            vec![[64, 255, 255, 255]; 16]
        );
        let front = render(&RefTranslatedDraw {
            raster: RefRasterState {
                cull: RefCullMode::Front,
                ..draw.raster
            },
            ..draw
        })
        .unwrap();
        let back = render(&RefTranslatedDraw {
            raster: RefRasterState {
                cull: RefCullMode::Back,
                ..draw.raster
            },
            ..draw
        })
        .unwrap();
        assert!(
            front.colors[0] == vec![[64, 255, 255, 255]; 16] && back.colors[0] == vec![[0; 4]; 16]
                || front.colors[0] == vec![[0; 4]; 16]
                    && back.colors[0] == vec![[64, 255, 255, 255]; 16]
        );
        assert!(
            render(&RefTranslatedDraw {
                raster: RefRasterState {
                    primitive_restart: false,
                    ..draw.raster
                },
                ..draw
            })
            .is_err()
        );
        assert!(
            render(&RefTranslatedDraw {
                vertex_sampled_textures: &[],
                ..draw
            })
            .is_err()
        );
    }

    #[cfg(feature = "gpu-tests")]
    #[test]
    fn retained_depth_color_and_comparison_sampling() {
        use xenora_ref::graphics::{RefColorTarget, RefDepthTarget, RefRasterState};
        let gpu = NativeCompute::new().expect("native Metal device");
        let mut cache = TranslatedSurfaceCache::new();
        let positions = [
            [-1., -1., 0.25, 1.],
            [3., -1., 0.25, 1.],
            [-1., 3., 0.25, 1.],
        ];
        let vertex = "#include <metal_stdlib>\nusing namespace metal;\nvertex float4 vs(device const float4* positions [[buffer(0)]], uint i [[vertex_id]]) { return positions[i]; }\n";
        let depth_source = format!("{vertex}fragment void ps() {{}}\n");
        let draw = RefTranslatedDraw {
            vertex_shader: &[],
            pixel_shader: &[],
            extent: [4, 4],
            positions: &positions,
            attributes: &[[0.; 4]; 3],
            indices: RefIndices::U16(&[0, 1, 2]),
            start_index: 0,
            index_count: 3,
            base_vertex: 0,
            instance_count: 1,
            start_instance_location: 0,
            instances: None,
            texture: None,
            sampled_textures: &[],
            vertex_sampled_textures: &[],
            raster: RefRasterState::default(),
            vertex_constant_buffers: &[],
            pixel_constant_buffers: &[],
            colors: &[],
            depth: Some(RefDepthTarget {
                initial: RefAttachment::Clear(1.),
                compare: CompareFunction::Always,
                write: true,
            }),
            stencil: None,
            scissor: None,
            front_counter_clockwise: false,
        };
        let depth = cache
            .render(
                &gpu,
                &depth_source,
                ["vs", "ps"],
                &draw,
                [0; 4],
                [0; 4],
                false,
                TranslatedSurfaceBindings {
                    colors: &[],
                    depth: Some(1),
                    fragment_textures: &[],
                    vertex_textures: &[],
                },
            )
            .expect("depth only pass");
        assert_eq!(depth.depth.as_deref(), Some([0.25; 16].as_slice()));
        let depth_values = depth_bytes(depth.depth.as_ref().unwrap());
        let views = [RefGraphicsTexture {
            slot: 0,
            dimension: RefTextureDimension::D2,
            format: RefGraphicsTextureFormat::D32Float,
            width: 4,
            height: 4,
            mips: 1,
            bytes: &depth_values,
            sampler: RefGraphicsSampler {
                comparison: Some(CompareFunction::Less),
                ..RefGraphicsSampler::point_clamp()
            },
        }];
        let source = format!(
            "{vertex}fragment float4 ps(depth2d<float> tex0 [[texture(0)]], sampler samp0 [[sampler(0)]]) {{return float4(tex0.sample_compare(samp0, float2(0.5f), 0.125f));}}\n"
        );
        let colors = [RefColorTarget {
            format: RefColorFormat::R32Float,
            initial: RefAttachment::Clear(0.0_f32.to_le_bytes()),
            blend: None,
            mask: [true; 4],
        }];
        let sample_draw = RefTranslatedDraw {
            sampled_textures: &views,
            colors: &colors,
            depth: None,
            ..draw
        };
        let native_depth = cache
            .find(1, RefGraphicsTextureFormat::D32Float, [4, 4], &depth_values)
            .unwrap();
        assert!(std::ptr::eq(
            objc2::rc::Retained::as_ptr(&native_depth),
            objc2::rc::Retained::as_ptr(&cache.surfaces[&1].texture)
        ));
        let second = cache
            .render(
                &gpu,
                &source,
                ["vs", "ps"],
                &sample_draw,
                [0; 4],
                [0; 4],
                false,
                TranslatedSurfaceBindings {
                    colors: &[2],
                    depth: None,
                    fragment_textures: &[1],
                    vertex_textures: &[],
                },
            )
            .expect("comparison pass");
        assert_eq!(second.colors[0], vec![1.0_f32.to_le_bytes(); 16]);
        assert_eq!(cache.stats().sampled_reuses, 1);
        assert_eq!(cache.stats().attachment_reuses, 0);
        let retain_color = cache.surfaces[&2].texture.clone();
        let colors = [RefColorTarget {
            initial: RefAttachment::Load(&second.colors[0]),
            ..colors[0]
        }];
        let overlay = RefTranslatedDraw {
            colors: &colors,
            sampled_textures: &[],
            scissor: Some(xenora_ref::graphics::RefScissor {
                left: 0,
                top: 0,
                right: 2,
                bottom: 4,
            }),
            ..sample_draw
        };
        let source = format!("{vertex}fragment float4 ps() {{return float4(0.5f);}}\n");
        let final_draw = cache
            .render(
                &gpu,
                &source,
                ["vs", "ps"],
                &overlay,
                [0; 4],
                [0; 4],
                false,
                TranslatedSurfaceBindings {
                    colors: &[2],
                    depth: None,
                    fragment_textures: &[],
                    vertex_textures: &[],
                },
            )
            .expect("loaded R32 overlay");
        assert_eq!(cache.stats().sampled_reuses, 1);
        assert_eq!(cache.stats().attachment_reuses, 1);
        assert!(std::ptr::eq(
            objc2::rc::Retained::as_ptr(&retain_color),
            objc2::rc::Retained::as_ptr(&cache.surfaces[&2].texture)
        ));
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(
                    f32::from_le_bytes(final_draw.colors[0][y * 4 + x]),
                    if x < 2 { 0.5 } else { 1.0 }
                );
            }
        }
    }

    #[test]
    fn d3d_filter_bits_map_to_independent_native_filters() {
        for (bit, filters) in [
            (
                0x10,
                [FilterMode::Linear, FilterMode::Nearest, FilterMode::Nearest],
            ),
            (
                0x4,
                [FilterMode::Nearest, FilterMode::Linear, FilterMode::Nearest],
            ),
            (
                0x1,
                [FilterMode::Nearest, FilterMode::Nearest, FilterMode::Linear],
            ),
        ] {
            let desc = sampler_desc(RefGraphicsSampler {
                filter: bit,
                ..RefGraphicsSampler::point_clamp()
            })
            .unwrap();
            assert_eq!([desc.min_filter, desc.mag_filter, desc.mip_filter], filters);
        }
    }

    #[test]
    fn compressed_bc1_is_used_only_for_exact_visible_selectors() {
        let desc = Rgba8TextureDesc::new(1, 1, 1).unwrap();
        // The only visible texel selects red. All unused storage selectors
        // read an inexact interpolated entry, which cannot affect this view.
        let mut block = [0x00, 0xf8, 0x1f, 0x00, 0xfc, 0xff, 0xff, 0xff];
        assert!(canonical_bc1(desc, &block).unwrap().is_none());
        block[4] = 0xfe;
        assert_eq!(
            canonical_bc1(desc, &block).unwrap().unwrap(),
            [170, 0, 85, 255]
        );

        // Non-extreme RGB565 components are expanded canonically even when
        // their selectors read endpoint zero directly.
        let block = [0x00, 0x08, 0x00, 0x00, 0, 0, 0, 0];
        assert_eq!(
            canonical_bc1(desc, &block).unwrap().unwrap(),
            [8, 0, 0, 255]
        );

        // Transparent black in the three-color palette is exact even with
        // a non-extreme endpoint, provided no visible texel reads it.
        let block = [0x00, 0x00, 0x00, 0x08, 0xff, 0xff, 0xff, 0xff];
        assert!(canonical_bc1(desc, &block).unwrap().is_none());
    }

    #[test]
    fn canonical_bc1_expands_each_logical_mip_without_edge_padding() {
        let desc = Rgba8TextureDesc::new(5, 3, 3).unwrap();
        let bytes = [
            0x00, 0xf8, 0, 0, 0, 0, 0, 0, 0x1f, 0, 0, 0, 0, 0, 0, 0, 0x00, 0xf8, 0x1f, 0, 0xee,
            0xee, 0xee, 0xee, 0x00, 0x00, 0x00, 0x08, 0xff, 0xff, 0xff, 0xff,
        ];
        let mut row = [255, 0, 0, 255].repeat(4);
        row.extend([0, 0, 255, 255]);
        let mut expected = row.repeat(3);
        expected.extend([170, 0, 85, 255, 85, 0, 170, 255]);
        expected.extend([0; 4]);
        assert_eq!(canonical_bc1(desc, &bytes).unwrap().unwrap(), expected);
        assert!(canonical_bc1(desc, &bytes[..31]).is_err());
    }

    #[test]
    fn unsupported_native_sampler_parameters_fail() {
        for raw in [
            RefGraphicsSampler {
                filter: 0x55,
                ..RefGraphicsSampler::point_clamp()
            },
            RefGraphicsSampler {
                address_u: 4,
                border_color: [0.25; 4],
                ..RefGraphicsSampler::point_clamp()
            },
            RefGraphicsSampler {
                mip_lod_bias: 16.0,
                ..RefGraphicsSampler::point_clamp()
            },
        ] {
            assert!(sampler_desc(raw).is_err());
        }
    }
}
