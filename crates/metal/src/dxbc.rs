// SPDX-License-Identifier: GPL-3.0-or-later

//! Native execution adapter for trusted, CPU-preflighted DXBC translations.
//! The descriptors here are independent of the DXBC decoder and interpreter.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLDevice, MTLGPUFamily, MTLPixelFormat, MTLTexture};

use crate::compute::DxbcStageBindings;
use crate::texture_pipeline::Rgba8TextureDesc;
use crate::{
    BlendState, ColorWriteMask, DepthCompare, DxbcCullMode, IndexBuffer, MetalError,
    MetalRgba8Texture, MetalSampler, NativeCompute, Rgba8MipLevel, TranslatedColorAttachment,
    TranslatedConstantBuffer, TranslatedDepthAttachment, TranslatedIndexedPass,
    TranslatedIndexedScene, TranslatedLoad, TranslatedSampledTexture, TranslatedStencilAttachment,
    TranslatedStencilFace, TranslatedStencilOperation,
};
use xenora_texture::{AddressMode, FilterMode, SamplerDesc};

#[path = "dxbc_game.rs"]
mod game;
pub(crate) use game::{DXBC_ATTRIBUTE_BUFFER_START, NativeVertexLayout};
pub use game::{
    DimensionalTextureInput, FormattedTextureInput, FormattedTextureLevelInput, TextureDimension,
    TextureLevelInput, generate_mip_chain,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthFormat {
    D32Float,
    D24UnormS8,
}

#[derive(Clone, Copy, Debug)]
pub struct DepthInput<'a> {
    pub format: DepthFormat,
    /// D32Float uses native float bits. D24UnormS8 uses 24 low depth bits
    /// and eight high stencil bits.
    pub words: &'a [u32],
}

#[derive(Clone, Copy, Debug)]
pub struct TextureInput<'a> {
    pub width: usize,
    pub height: usize,
    pub rgba8: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct RasterInputs<'a> {
    /// A triangle list, with one float4 position and auxiliary value per vertex.
    pub vertices: &'a [[f32; 4]],
    pub auxiliary: &'a [[f32; 4]],
    pub vertex_cbv: &'a [u32],
    pub extent: [usize; 2],
    /// Initial tightly packed logical RGBA8 attachment.
    pub color: &'a [u8],
    pub depth: Option<DepthInput<'a>>,
    pub texture: Option<TextureInput<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct RasterState {
    /// x, y, width, height, minimum depth, maximum depth.
    pub viewport: [f32; 6],
    /// Left, top, exclusive right, exclusive bottom in target coordinates.
    pub scissor: Option<[i32; 4]>,
    pub cull: DxbcCullMode,
    pub front_counter_clockwise: bool,
    pub depth_compare: Option<DepthCompare>,
    pub depth_write: bool,
    pub blend: Option<BlendState>,
    pub write_mask: ColorWriteMask,
    pub sampler: SamplerDesc,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RasterOutput {
    pub color: Vec<u8>,
    pub depth: Option<Vec<u32>>,
}

/// Initial contents and output-merger state of one RGBA8 attachment.
#[derive(Clone, Copy, Debug)]
pub struct ColorInput<'a> {
    pub rgba8: &'a [u8],
    pub blend: Option<BlendState>,
    pub write_mask: ColorWriteMask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorFormat {
    Rgba8,
    R8Unorm,
    R32Float,
    Rgba16Float,
    Rgba32Float,
    R11G11B10Float,
}

impl ColorFormat {
    pub(crate) fn metal(self) -> MTLPixelFormat {
        match self {
            Self::Rgba8 => MTLPixelFormat::RGBA8Unorm,
            Self::R8Unorm => MTLPixelFormat::R8Unorm,
            Self::R32Float => MTLPixelFormat::R32Float,
            Self::Rgba16Float => MTLPixelFormat::RGBA16Float,
            Self::Rgba32Float => MTLPixelFormat::RGBA32Float,
            Self::R11G11B10Float => MTLPixelFormat::RG11B10Float,
        }
    }

    pub fn texel_bytes(self) -> usize {
        match self {
            Self::R8Unorm => 1,
            Self::Rgba16Float => 8,
            Self::Rgba32Float => 16,
            Self::Rgba8 | Self::R32Float | Self::R11G11B10Float => 4,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FormattedColorInput<'a> {
    pub format: ColorFormat,
    pub bytes: &'a [u8],
    pub blend: Option<BlendState>,
    pub write_mask: ColorWriteMask,
}

/// Complete, tightly packed RGBA8 mip chain from level zero.
#[derive(Clone, Copy, Debug)]
pub struct TextureMipInput<'a> {
    pub width: usize,
    pub height: usize,
    pub levels: &'a [&'a [u8]],
}

/// Single level of a D32_FLOAT texture for comparison sampling.
#[derive(Clone, Copy, Debug)]
pub struct DepthSampleInput<'a> {
    pub width: usize,
    pub height: usize,
    pub words: &'a [u32],
}

/// Texture and sampler slots are independent in DXBC.
#[derive(Clone, Copy, Debug)]
pub enum GraphicsTextureInput<'a> {
    Rgba8(TextureMipInput<'a>),
    Depth32(DepthSampleInput<'a>),
    Dimensional(DimensionalTextureInput<'a>),
    Formatted(FormattedTextureInput<'a>),
}

#[derive(Clone, Copy, Debug)]
pub struct GraphicsSamplerInput {
    pub desc: SamplerDesc,
    pub comparison: Option<DepthCompare>,
    pub address_w: AddressMode,
}

#[derive(Clone, Copy, Debug)]
pub struct GraphicsSamplingInput<'a> {
    pub extra_vertex_registers: &'a [[[f32; 4]; 6]],
    pub textures: [Option<GraphicsTextureInput<'a>>; 8],
    pub samplers: [Option<GraphicsSamplerInput>; 8],
    pub vertex_constants: [&'a [u32]; 8],
    pub pixel_constants: [&'a [u32]; 8],
}

/// Independent vertex-stage sampled resources.
#[derive(Clone, Copy, Debug, Default)]
pub struct GraphicsStageSamplingInput<'a> {
    pub textures: [Option<GraphicsTextureInput<'a>>; 8],
    pub samplers: [Option<GraphicsSamplerInput>; 8],
}

/// Read-only, stage-local buffer shader-resource views.
#[derive(Clone, Copy, Debug, Default)]
pub struct GraphicsBufferInput<'a> {
    pub vertex: [&'a [u32]; 8],
    pub pixel: [&'a [u32]; 8],
}

/// Initial pixel-shader read/write buffer view apertures.
#[derive(Clone, Copy, Debug, Default)]
pub struct GraphicsUavInput<'a> {
    pub pixel: [&'a [u32]; 8],
}

#[derive(Clone, Copy, Debug)]
pub struct StencilState {
    pub front: TranslatedStencilFace,
    pub back: TranslatedStencilFace,
    pub reference: u8,
    pub read_mask: u8,
    pub write_mask: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct RasterPassInputs<'a> {
    /// Expanded input stream, in instance-major triangle-list order.
    pub instance_count: usize,
    pub vertices: &'a [[f32; 4]],
    pub auxiliary: &'a [[f32; 4]],
    pub vertex_cbv: &'a [u32],
    pub extent: [usize; 2],
    pub colors: &'a [ColorInput<'a>],
    pub depth: Option<DepthInput<'a>>,
    pub texture: Option<TextureMipInput<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct RasterPassState {
    pub viewport: [f32; 6],
    pub scissor: Option<[i32; 4]>,
    pub cull: DxbcCullMode,
    pub front_counter_clockwise: bool,
    pub depth_compare: Option<DepthCompare>,
    pub depth_write: bool,
    pub stencil: Option<StencilState>,
    pub sampler: SamplerDesc,
    pub writes_depth: bool,
    pub count_visibility: bool,
    /// Preflighted native constant bias units, slope-scaled component and signed clamp.
    pub depth_bias: Option<(f32, f32, f32)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RasterPassOutput {
    pub colors: Vec<Vec<u8>>,
    pub depth: Option<Vec<u32>>,
    pub visible_fragments: Option<usize>,
}

/// Maximum dimension of a DXBC raster or sampled texture.
pub const MAX_DIMENSION: usize = 2048;

const D24_MASK: u32 = 0x00ff_ffff;

/// Render a preflighted DXBC triangle list and return exact Metal texture
/// readback. Depth24/stencil8 uses the native depth32/stencil8 attachment
/// with explicit normalization and packed readback conversion. The caller
/// must compare every resulting pixel and depth/stencil word to the CPU
/// execution before committing guest state.
pub fn render_bound(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterInputs<'_>,
    state: RasterState,
) -> Result<RasterOutput, MetalError> {
    let color = [ColorInput {
        rgba8: inputs.color,
        blend: state.blend,
        write_mask: state.write_mask,
    }];
    let levels = inputs.texture.map(|texture| [texture.rgba8]);
    let texture = inputs
        .texture
        .zip(levels.as_ref())
        .map(|(texture, levels)| TextureMipInput {
            width: texture.width,
            height: texture.height,
            levels,
        });
    let mut output = render_pass_bound(
        gpu,
        source,
        RasterPassInputs {
            instance_count: 1,
            vertices: inputs.vertices,
            auxiliary: inputs.auxiliary,
            vertex_cbv: inputs.vertex_cbv,
            extent: inputs.extent,
            colors: &color,
            depth: inputs.depth,
            texture,
        },
        RasterPassState {
            viewport: state.viewport,
            scissor: state.scissor,
            cull: state.cull,
            front_counter_clockwise: state.front_counter_clockwise,
            depth_compare: state.depth_compare,
            depth_write: state.depth_write,
            stencil: None,
            sampler: state.sampler,
            writes_depth: false,
            count_visibility: false,
            depth_bias: None,
        },
    )?;
    Ok(RasterOutput {
        color: output.colors.remove(0),
        depth: output.depth,
    })
}

/// Execute a preflighted DXBC triangle list with up to four independent color
/// attachments, an optional D24S8 stencil state and a complete RGBA8 mip
/// chain. A depth-only pass is admitted with a depth attachment. Readback
/// includes every color and packed depth/stencil word.
pub fn render_pass_bound(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
) -> Result<RasterPassOutput, MetalError> {
    render_pass(
        gpu,
        source,
        inputs,
        state,
        None,
        None,
        None,
        None,
        None,
        &GraphicsBufferInput::default(),
        false,
    )
}

/// Render with a preflighted D32_FLOAT comparison texture and sampler at
/// slot zero. Comparison takes the reference value as the left operand.
pub fn render_pass_bound_shadow(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    shadow: DepthSampleInput<'_>,
    compare: DepthCompare,
) -> Result<RasterPassOutput, MetalError> {
    render_pass(
        gpu,
        source,
        inputs,
        state,
        Some((shadow, compare)),
        None,
        None,
        None,
        None,
        &GraphicsBufferInput::default(),
        false,
    )
}

/// Render expanded vertices with their original guest vertex and instance IDs.
pub fn render_pass_bound_ids(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    ids: &[[u32; 2]],
) -> Result<RasterPassOutput, MetalError> {
    render_pass(
        gpu,
        source,
        inputs,
        state,
        None,
        Some(ids),
        None,
        None,
        None,
        &GraphicsBufferInput::default(),
        false,
    )
}

/// Render expanded vertices and a comparison-sampled depth texture.
pub fn render_pass_bound_shadow_ids(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    shadow: DepthSampleInput<'_>,
    compare: DepthCompare,
    ids: &[[u32; 2]],
) -> Result<RasterPassOutput, MetalError> {
    render_pass(
        gpu,
        source,
        inputs,
        state,
        Some((shadow, compare)),
        Some(ids),
        None,
        None,
        None,
        &GraphicsBufferInput::default(),
        false,
    )
}

/// Render with independently addressed sampled resources and samplers.
pub fn render_pass_bound_slots(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    sampling: &GraphicsSamplingInput<'_>,
    ids: Option<&[[u32; 2]]>,
) -> Result<RasterPassOutput, MetalError> {
    render_pass(
        gpu,
        source,
        inputs,
        state,
        None,
        ids,
        Some(sampling),
        None,
        None,
        &GraphicsBufferInput::default(),
        false,
    )
}

/// Render packed, typed color targets with independently addressed samples.
pub fn render_pass_bound_formatted(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    colors: &[FormattedColorInput<'_>],
    sampling: &GraphicsSamplingInput<'_>,
    ids: Option<&[[u32; 2]]>,
) -> Result<RasterPassOutput, MetalError> {
    render_pass(
        gpu,
        source,
        inputs,
        state,
        None,
        ids,
        Some(sampling),
        Some(colors),
        None,
        &GraphicsBufferInput::default(),
        false,
    )
}

/// Additional bindings for a preflighted DXBC draw. The existing raster
/// input/state contracts continue to select solid fill by default.
#[derive(Default)]
pub struct RasterPassOptions<'a> {
    pub shadow: Option<(DepthSampleInput<'a>, DepthCompare)>,
    pub system_ids: Option<&'a [[u32; 2]]>,
    pub graphics_sampling: Option<&'a GraphicsSamplingInput<'a>>,
    pub formatted_colors: Option<&'a [FormattedColorInput<'a>]>,
    pub wireframe: bool,
}

/// Submit a preflighted raster pass with explicit native triangle fill mode.
pub fn render_pass_bound_extended(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    options: RasterPassOptions<'_>,
) -> Result<RasterPassOutput, MetalError> {
    render_pass_bound_extended_stages(gpu, source, inputs, state, options, None)
}

/// Submit a pass with stage-local texture and sampler slots.
pub fn render_pass_bound_extended_stages(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    options: RasterPassOptions<'_>,
    vertex_sampling: Option<&GraphicsStageSamplingInput<'_>>,
) -> Result<RasterPassOutput, MetalError> {
    render_pass_bound_extended_resources(
        gpu,
        source,
        inputs,
        state,
        options,
        vertex_sampling,
        &GraphicsBufferInput::default(),
    )
}

/// Submit additional checked read-only stage buffer apertures.
pub fn render_pass_bound_extended_resources(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    options: RasterPassOptions<'_>,
    vertex_sampling: Option<&GraphicsStageSamplingInput<'_>>,
    buffers: &GraphicsBufferInput<'_>,
) -> Result<RasterPassOutput, MetalError> {
    render_pass(
        gpu,
        source,
        inputs,
        state,
        options.shadow,
        options.system_ids,
        options.graphics_sampling,
        options.formatted_colors,
        vertex_sampling,
        buffers,
        options.wireframe,
    )
}

/// Execute a CPU-preflighted draw and read back its independently bound pixel UAVs.
#[allow(clippy::too_many_arguments)]
pub fn render_pass_bound_extended_uavs(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    options: RasterPassOptions<'_>,
    vertex_sampling: Option<&GraphicsStageSamplingInput<'_>>,
    buffers: &GraphicsBufferInput<'_>,
    uavs: &GraphicsUavInput<'_>,
) -> Result<(RasterPassOutput, [Vec<u32>; 8]), MetalError> {
    render_pass_with_uavs(
        gpu,
        source,
        inputs,
        state,
        options.shadow,
        options.system_ids,
        options.graphics_sampling,
        options.formatted_colors,
        vertex_sampling,
        buffers,
        uavs,
        options.wireframe,
    )
}

pub(crate) type NativeGraphicsTexture = Retained<ProtocolObject<dyn MTLTexture>>;

fn upload_graphics_texture(
    gpu: &NativeCompute,
    input: GraphicsTextureInput<'_>,
) -> Result<NativeGraphicsTexture, MetalError> {
    match input {
        GraphicsTextureInput::Rgba8(input) => {
            if input.width == 0
                || input.height == 0
                || input.levels.is_empty()
                || input.levels.len() > usize::BITS as usize
            {
                return Err(MetalError::new("DXBC texture", "invalid mip count"));
            }
            let levels: Vec<_> = input
                .levels
                .iter()
                .enumerate()
                .map(|(mip, bytes)| TextureLevelInput {
                    width: (input.width >> mip).max(1),
                    height: (input.height >> mip).max(1),
                    depth: 1,
                    rgba8: bytes,
                })
                .collect();
            game::upload_dimensional_texture(
                gpu,
                DimensionalTextureInput {
                    dimension: TextureDimension::Two,
                    levels: &levels,
                },
            )
        }
        GraphicsTextureInput::Depth32(shadow) => {
            gpu.dxbc_depth_sample_texture([shadow.width, shadow.height], shadow.words)
        }
        GraphicsTextureInput::Dimensional(input) => game::upload_dimensional_texture(gpu, input),
        GraphicsTextureInput::Formatted(input) => game::upload_formatted_texture(gpu, input),
    }
}

fn sampled_texture_bytes<'a>(
    mut textures: impl Iterator<Item = &'a GraphicsTextureInput<'a>>,
) -> Option<usize> {
    textures
        .try_fold(0usize, |total, texture| {
            let bytes = match texture {
                GraphicsTextureInput::Rgba8(texture) => texture
                    .levels
                    .iter()
                    .try_fold(0usize, |size, bytes| size.checked_add(bytes.len())),
                GraphicsTextureInput::Depth32(texture) => texture.words.len().checked_mul(4),
                GraphicsTextureInput::Dimensional(texture) => texture
                    .levels
                    .iter()
                    .try_fold(0usize, |size, level| size.checked_add(level.rgba8.len())),
                GraphicsTextureInput::Formatted(texture) => texture
                    .levels
                    .iter()
                    .try_fold(0usize, |size, level| size.checked_add(level.bytes.len())),
            }?;
            total.checked_add(bytes)
        })
        .filter(|&total| total <= 128 * 1024 * 1024)
}

pub(crate) fn upload_stage_textures(
    gpu: &NativeCompute,
    sampling: &GraphicsStageSamplingInput<'_>,
) -> Result<Vec<Option<NativeGraphicsTexture>>, MetalError> {
    let invalid = |detail| MetalError::new("DXBC sampled resources", detail);
    if sampled_texture_bytes(sampling.textures.iter().flatten()).is_none() {
        return Err(invalid("sampled resource snapshot budget exceeds 128 MiB"));
    }
    if !gpu.device().supports32BitFloatFiltering()
                && sampling.textures.iter().flatten().any(|texture| {
                    matches!(texture, GraphicsTextureInput::Formatted(texture) if matches!(texture.format, ColorFormat::R32Float | ColorFormat::Rgba32Float))
                })
                && sampling.samplers.iter().flatten().any(|sampler| {
                    [sampler.desc.min_filter, sampler.desc.mag_filter, sampler.desc.mip_filter].contains(&FilterMode::Linear)
                })
            {
                return Err(invalid("device lacks linear 32-bit float filtering"));
            }
    sampling
        .textures
        .iter()
        .map(|texture| {
            texture
                .map(|texture| upload_graphics_texture(gpu, texture))
                .transpose()
        })
        .collect::<Result<Vec<_>, MetalError>>()
}

pub(crate) fn upload_stage_samplers(
    gpu: &NativeCompute,
    sampling: &GraphicsStageSamplingInput<'_>,
) -> Result<Vec<Option<MetalSampler>>, MetalError> {
    if !gpu.device().supportsFamily(MTLGPUFamily::Apple7)
        && sampling.samplers.iter().flatten().any(|sampler| {
            [
                sampler.desc.address_u,
                sampler.desc.address_v,
                sampler.address_w,
            ]
            .contains(&AddressMode::ClampToBorder)
        })
    {
        return Err(MetalError::new(
            "DXBC sampled resources",
            "clamp-to-border requires Apple GPU family 7",
        ));
    }
    sampling
        .samplers
        .iter()
        .map(|sampler| {
            sampler
                .map(|sampler| {
                    MetalSampler::new_with_address_w(
                        gpu.device(),
                        sampler.desc,
                        sampler.comparison,
                        sampler.address_w,
                    )
                })
                .transpose()
        })
        .collect::<Result<Vec<_>, _>>()
}

#[allow(clippy::too_many_arguments)]
fn render_pass(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    shadow: Option<(DepthSampleInput<'_>, DepthCompare)>,
    system_ids: Option<&[[u32; 2]]>,
    graphics_sampling: Option<&GraphicsSamplingInput<'_>>,
    formatted_colors: Option<&[FormattedColorInput<'_>]>,
    vertex_sampling: Option<&GraphicsStageSamplingInput<'_>>,
    buffers: &GraphicsBufferInput<'_>,
    wireframe: bool,
) -> Result<RasterPassOutput, MetalError> {
    render_pass_with_uavs(
        gpu,
        source,
        inputs,
        state,
        shadow,
        system_ids,
        graphics_sampling,
        formatted_colors,
        vertex_sampling,
        buffers,
        &GraphicsUavInput::default(),
        wireframe,
    )
    .map(|(render, _)| render)
}

#[allow(clippy::too_many_arguments)]
fn render_pass_with_uavs(
    gpu: &NativeCompute,
    source: &str,
    inputs: RasterPassInputs<'_>,
    state: RasterPassState,
    shadow: Option<(DepthSampleInput<'_>, DepthCompare)>,
    system_ids: Option<&[[u32; 2]]>,
    graphics_sampling: Option<&GraphicsSamplingInput<'_>>,
    formatted_colors: Option<&[FormattedColorInput<'_>]>,
    vertex_sampling: Option<&GraphicsStageSamplingInput<'_>>,
    buffers: &GraphicsBufferInput<'_>,
    uavs: &GraphicsUavInput<'_>,
    wireframe: bool,
) -> Result<(RasterPassOutput, [Vec<u32>; 8]), MetalError> {
    let invalid = |detail| MetalError::new("DXBC raster", detail);
    if buffers
        .vertex
        .iter()
        .chain(&buffers.pixel)
        .any(|words| words.len() > 65536)
    {
        return Err(invalid("invalid graphics buffer SRV aperture"));
    }
    let uses_uavs = uavs.pixel.iter().any(|words| !words.is_empty());
    if uavs.pixel.iter().any(|words| words.len() > 65536)
        || uses_uavs
            && (inputs.depth.is_some()
                || state.stencil.is_some()
                || state.writes_depth
                || state.depth_compare.is_some()
                || state.depth_write
                || state.depth_bias.is_some()
                || wireframe)
    {
        return Err(invalid("invalid graphics UAV aperture or raster state"));
    }
    let uses_stage_bindings = uses_uavs
        || graphics_sampling.is_some()
        || vertex_sampling.is_some()
        || buffers
            .vertex
            .iter()
            .chain(&buffers.pixel)
            .any(|words| !words.is_empty());
    if inputs.texture.is_some() && shadow.is_some()
        || graphics_sampling.is_some() && (inputs.texture.is_some() || shadow.is_some())
    {
        return Err(invalid(
            "conflicting legacy and multi-slot sampled resources",
        ));
    }
    if graphics_sampling.is_some_and(|resources| {
        (!resources.extra_vertex_registers.is_empty()
            && resources.extra_vertex_registers.len() != inputs.vertices.len())
            || (!inputs.vertex_cbv.is_empty() && !resources.vertex_constants[0].is_empty())
            || resources
                .vertex_constants
                .iter()
                .chain(&resources.pixel_constants)
                .any(|words| words.len() > 16384 || !words.len().is_multiple_of(4))
    }) {
        return Err(invalid("invalid graphics constant buffer aperture"));
    }
    let uses_border = |sampler: SamplerDesc, address_w: AddressMode| {
        [sampler.address_u, sampler.address_v, address_w].contains(&AddressMode::ClampToBorder)
    };
    if !gpu.device().supportsFamily(MTLGPUFamily::Apple7)
        && ((inputs.texture.is_some() || shadow.is_some())
            && uses_border(state.sampler, AddressMode::ClampToEdge)
            || graphics_sampling.is_some_and(|sampling| {
                sampling
                    .samplers
                    .iter()
                    .flatten()
                    .any(|sampler| uses_border(sampler.desc, sampler.address_w))
            })
            || vertex_sampling.is_some_and(|sampling| {
                sampling
                    .samplers
                    .iter()
                    .flatten()
                    .any(|sampler| uses_border(sampler.desc, sampler.address_w))
            }))
    {
        return Err(invalid("clamp-to-border requires Apple GPU family 7"));
    }
    let [width, height] = inputs.extent;
    if !(1..=MAX_DIMENSION).contains(&width) || !(1..=MAX_DIMENSION).contains(&height) {
        return Err(invalid("target extent outside profile"));
    }
    let pixels = width * height;
    let color_count = formatted_colors.map_or(inputs.colors.len(), <[_]>::len);
    if color_count > 4
        || (color_count == 0 && inputs.depth.is_none())
        || formatted_colors.is_some_and(|colors| {
            !inputs.colors.is_empty()
                || colors
                    .iter()
                    .any(|color| color.bytes.len() != pixels * color.format.texel_bytes())
        })
        || inputs
            .colors
            .iter()
            .any(|color| color.rgba8.len() != pixels * 4)
        || (state.stencil.is_some()
            && inputs
                .depth
                .is_none_or(|depth| depth.format != DepthFormat::D24UnormS8))
        || !(3..=1024).contains(&inputs.vertices.len())
        || inputs.instance_count == 0
        || !inputs.vertices.len().is_multiple_of(inputs.instance_count)
        || !(inputs.vertices.len() / inputs.instance_count).is_multiple_of(3)
        || inputs.auxiliary.len() != inputs.vertices.len()
        || inputs.vertex_cbv.len() > 16384
        || !inputs.vertex_cbv.len().is_multiple_of(4)
        || inputs
            .depth
            .is_some_and(|depth| depth.words.len() != pixels)
        || (inputs.depth.is_none() && state.depth_compare.is_some())
        || (state.depth_compare.is_none() && state.depth_write)
    {
        return Err(invalid("invalid attachment or binding extent"));
    }
    let depth_values = inputs.depth.map(|depth| {
        depth
            .words
            .iter()
            .map(|&word| match depth.format {
                DepthFormat::D32Float => f32::from_bits(word),
                DepthFormat::D24UnormS8 => {
                    (f64::from(word & D24_MASK) / f64::from(D24_MASK)) as f32
                }
            })
            .collect::<Vec<_>>()
    });
    let stencil_values = inputs
        .depth
        .filter(|depth| depth.format == DepthFormat::D24UnormS8)
        .map(|depth| {
            depth
                .words
                .iter()
                .map(|word| (word >> 24) as u8)
                .collect::<Vec<_>>()
        });
    let depth = depth_values
        .as_deref()
        .map(|values| TranslatedDepthAttachment {
            load: TranslatedLoad::Load(values),
            compare: state.depth_compare.unwrap_or(DepthCompare::Always),
            write: state.depth_write,
        });
    let keep = TranslatedStencilFace {
        compare: DepthCompare::Always,
        fail: TranslatedStencilOperation::Keep,
        depth_fail: TranslatedStencilOperation::Keep,
        pass: TranslatedStencilOperation::Keep,
    };
    let stencil_state = state.stencil.unwrap_or(StencilState {
        front: keep,
        back: keep,
        reference: 0,
        read_mask: u8::MAX,
        write_mask: 0,
    });
    let stencil = stencil_values
        .as_deref()
        .map(|values| TranslatedStencilAttachment {
            load: TranslatedLoad::Load(values),
            front: stencil_state.front,
            back: stencil_state.back,
            reference: stencil_state.reference,
            read_mask: stencil_state.read_mask,
            write_mask: stencil_state.write_mask,
        });
    let color_formats: Vec<_> = formatted_colors.map_or_else(Vec::new, |colors| {
        colors.iter().map(|color| color.format).collect()
    });
    let colors: Vec<_> = if let Some(colors) = formatted_colors {
        colors
            .iter()
            .map(|color| TranslatedColorAttachment {
                load: TranslatedLoad::Load(color.bytes),
                blend: color.blend,
                write_mask: color.write_mask,
            })
            .collect()
    } else {
        inputs
            .colors
            .iter()
            .map(|color| TranslatedColorAttachment {
                load: TranslatedLoad::Load(color.rgba8),
                blend: color.blend,
                write_mask: color.write_mask,
            })
            .collect()
    };
    let scissor = state.scissor.map(|[left, top, right, bottom]| {
        [
            left.clamp(0, width as i32) as usize,
            top.clamp(0, height as i32) as usize,
            right.clamp(0, width as i32) as usize,
            bottom.clamp(0, height as i32) as usize,
        ]
    });
    if state
        .scissor
        .is_some_and(|[left, top, right, bottom]| left > right || top > bottom)
    {
        return Err(invalid("reversed scissor coordinates"));
    }
    let sampled = inputs
        .texture
        .map(|texture| {
            if !(1..=MAX_DIMENSION).contains(&texture.width)
                || !(1..=MAX_DIMENSION).contains(&texture.height)
            {
                return Err(invalid("sampled texture extent outside profile"));
            }
            let level_count =
                u32::try_from(texture.levels.len()).map_err(|_| invalid("mip count overflow"))?;
            let desc = Rgba8TextureDesc::new(texture.width, texture.height, level_count)?;
            let levels = texture
                .levels
                .iter()
                .enumerate()
                .map(|(index, bytes)| {
                    let (width, height) = desc.mip_extent(index as u32)?;
                    if bytes.len() != width * height * 4 {
                        return Err(invalid("mip byte extent differs from texture layout"));
                    }
                    Ok(Rgba8MipLevel::new_packed(
                        index as u32,
                        width,
                        height,
                        bytes,
                    ))
                })
                .collect::<Result<Vec<_>, MetalError>>()?;
            let native = MetalRgba8Texture::upload(gpu.device(), desc, &levels)?;
            Ok((native, MetalSampler::new(gpu.device(), state.sampler)?))
        })
        .transpose()?;
    let shadow = shadow
        .map(|(shadow, compare)| {
            let texture =
                gpu.dxbc_depth_sample_texture([shadow.width, shadow.height], shadow.words)?;
            let sampler = MetalSampler::new_comparison(gpu.device(), state.sampler, Some(compare))?;
            Ok::<_, MetalError>((texture, sampler))
        })
        .transpose()?;
    let shadow_binding = shadow
        .as_ref()
        .map(|(texture, sampler)| TranslatedSampledTexture {
            slot: 0,
            texture,
            sampler,
            lod_bias: 0.0,
        });
    let empty_graphics = GraphicsSamplingInput {
        extra_vertex_registers: &[],
        textures: [None; 8],
        samplers: [None; 8],
        vertex_constants: [&[]; 8],
        pixel_constants: [&[]; 8],
    };
    let graphics_sampling = graphics_sampling.or(uses_stage_bindings.then_some(&empty_graphics));
    let pixel_sampling = graphics_sampling.map(|sampling| GraphicsStageSamplingInput {
        textures: sampling.textures,
        samplers: sampling.samplers,
    });
    let sampled_textures = pixel_sampling
        .iter()
        .flat_map(|sampling| sampling.textures.iter().flatten())
        .chain(
            vertex_sampling
                .into_iter()
                .flat_map(|sampling| sampling.textures.iter().flatten()),
        );
    if sampled_texture_bytes(sampled_textures).is_none() {
        return Err(invalid("sampled resource snapshot budget exceeds 128 MiB"));
    }
    let native_textures = pixel_sampling
        .as_ref()
        .map(|sampling| upload_stage_textures(gpu, sampling))
        .transpose()?;
    let native_samplers = pixel_sampling
        .as_ref()
        .map(|sampling| upload_stage_samplers(gpu, sampling))
        .transpose()?;
    let native_vertex_textures = vertex_sampling
        .map(|sampling| upload_stage_textures(gpu, sampling))
        .transpose()?;
    let native_vertex_samplers = vertex_sampling
        .map(|sampling| upload_stage_samplers(gpu, sampling))
        .transpose()?;
    let stage_bindings = native_textures
        .as_ref()
        .zip(native_samplers.as_ref())
        .zip(graphics_sampling)
        .map(|((textures, samplers), resources)| DxbcStageBindings {
            textures: std::array::from_fn(|slot| textures[slot].as_deref()),
            samplers: std::array::from_fn(|slot| samplers[slot].as_ref()),
            vertex_textures: std::array::from_fn(|slot| {
                native_vertex_textures
                    .as_ref()
                    .and_then(|textures| textures[slot].as_deref())
            }),
            vertex_samplers: std::array::from_fn(|slot| {
                native_vertex_samplers
                    .as_ref()
                    .and_then(|samplers| samplers[slot].as_ref())
            }),
            extra_vertex_registers: resources.extra_vertex_registers,
            vertex_constants: resources.vertex_constants,
            pixel_constants: resources.pixel_constants,
            vertex_buffers: buffers.vertex,
            pixel_buffers: buffers.pixel,
            pixel_uavs: uavs.pixel,
        });
    let vertex_slot_zero = graphics_sampling
        .map(|resources| resources.vertex_constants[0])
        .filter(|words| !words.is_empty())
        .unwrap_or(inputs.vertex_cbv);
    let constants: Vec<u8> = vertex_slot_zero
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let bindings = if constants.is_empty() {
        Vec::new()
    } else {
        vec![TranslatedConstantBuffer {
            slot: 0,
            bytes: &constants,
        }]
    };
    let vertices_per_instance = inputs.vertices.len() / inputs.instance_count;
    let indices: Vec<u32> = (0..vertices_per_instance as u32).collect();
    let scene = TranslatedIndexedScene {
        source,
        entries: ["dxbc_vertex", "dxbc_fragment"],
        extent: inputs.extent,
        clear_color: [0; 4],
        positions: inputs.vertices,
        attributes: inputs.auxiliary,
        indices: IndexBuffer::U32(&indices),
        start_index: 0,
        index_count: indices.len(),
        base_vertex: 0,
        instance_count: inputs.instance_count,
        start_instance_location: 0,
        instances: None,
        sampled_textures: shadow_binding.as_slice(),
        texture: sampled
            .as_ref()
            .map(|(texture, sampler)| (texture, sampler)),
        vertex_constants: &bindings,
        fragment_constants: &[],
        depth: None,
    };
    let (mut output, visible_fragments, pixel_uavs) = gpu.render_dxbc_pass_with_visibility(
        &TranslatedIndexedPass {
            scene: &scene,
            colors: &colors,
            depth,
            stencil,
            scissor,
            front_counter_clockwise: state.front_counter_clockwise,
            vertex_constant_buffer_bytes: [constants.len(), 0, 0, 0],
            fragment_constant_buffer_bytes: [0; 4],
            writes_depth: state.writes_depth,
        },
        state.viewport,
        state.cull,
        wireframe,
        state.count_visibility,
        state.depth_bias,
        system_ids,
        stage_bindings.as_ref(),
        &color_formats,
    )?;
    let depth = match inputs.depth {
        None => {
            if output.depth.is_some() || output.stencil.is_some() {
                return Err(invalid("unexpected depth or stencil readback"));
            }
            None
        }
        Some(input) => {
            let depth = output
                .depth
                .take()
                .ok_or_else(|| invalid("missing depth readback"))?;
            if depth.len() != pixels || depth.iter().any(|v| !(0.0..=1.0).contains(v)) {
                return Err(invalid("malformed depth readback"));
            }
            Some(match input.format {
                DepthFormat::D32Float => {
                    if output.stencil.is_some() {
                        return Err(invalid("unexpected stencil readback"));
                    }
                    depth.into_iter().map(f32::to_bits).collect()
                }
                DepthFormat::D24UnormS8 => {
                    let stencil = output
                        .stencil
                        .take()
                        .ok_or_else(|| invalid("missing stencil readback"))?;
                    if stencil.len() != pixels {
                        return Err(invalid("malformed stencil readback"));
                    }
                    depth
                        .into_iter()
                        .zip(stencil)
                        .map(|(depth, stencil)| {
                            let packed =
                                (f64::from(depth) * f64::from(D24_MASK)).round_ties_even() as u32;
                            packed | (u32::from(stencil) << 24)
                        })
                        .collect()
                }
            })
        }
    };
    if output.colors.len() != color_count
        || output.colors.iter().enumerate().any(|(slot, color)| {
            color.len()
                != pixels
                    * color_formats
                        .get(slot)
                        .map_or(4, |format| format.texel_bytes())
        })
    {
        return Err(invalid("malformed color readback"));
    }
    Ok((
        RasterPassOutput {
            colors: output.colors,
            depth,
            visible_fragments,
        },
        pixel_uavs,
    ))
}
