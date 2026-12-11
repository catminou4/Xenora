// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded single-sample output-merger and triangle-list reference.
//! Public Windows D3D11.3 functional specification, sections 3.2, 3.4, 7.18,
//! 15.4–15.6 and 17.9–17.11:
//! https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm

use crate::{
    color_format::ColorFormat,
    dimensional_texture::{DimensionalTexture, FormattedTexture},
};

use super::{
    DxbcError, Invocation, MAX_TOTAL_STEPS, SamplerBinding, Shader, ShaderStage, Shared, Texture,
    TextureBinding, TextureBindings, Word4, pixel_quad_requirements, run_pixel_quad,
    run_until_stop_bound, validate_graphics_bound, validate_graphics_buffer_extents,
    validate_graphics_uav_extents, validate_stage_texture_bindings,
};

const MAX_VERTICES: usize = 1023;
const MAX_DIMENSION: usize = 2048;
const SUBPIXEL: f64 = 256.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthFormat {
    D32Float,
    D24UnormS8,
}

/// A read-only D32Float texture for comparison sampling at mip zero.
#[derive(Clone, Copy, Debug)]
pub struct DepthSampleTexture<'a> {
    pub width: usize,
    pub height: usize,
    pub words: &'a [u32],
}

#[derive(Clone, Copy, Debug)]
pub struct DepthAttachment<'a> {
    pub format: DepthFormat,
    /// D32 float bits, or low 24 bits of depth and high 8 bits of stencil.
    pub words: &'a [u32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    Always,
}

impl Compare {
    fn passes<T: PartialOrd>(self, incoming: T, stored: T) -> bool {
        match self {
            Self::Never => false,
            Self::Less => incoming < stored,
            Self::Equal => incoming == stored,
            Self::LessEqual => incoming <= stored,
            Self::Greater => incoming > stored,
            Self::NotEqual => incoming != stored,
            Self::GreaterEqual => incoming >= stored,
            Self::Always => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StencilOp {
    Keep,
    Zero,
    Replace,
    IncrementSaturate,
    DecrementSaturate,
    Invert,
    Increment,
    Decrement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StencilFace {
    pub compare: Compare,
    pub fail: StencilOp,
    pub depth_fail: StencilOp,
    pub pass: StencilOp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StencilState {
    pub reference: u8,
    pub read_mask: u8,
    pub write_mask: u8,
    pub front: StencilFace,
    pub back: StencilFace,
}

impl StencilOp {
    fn apply(self, stored: u8, reference: u8) -> u8 {
        match self {
            Self::Keep => stored,
            Self::Zero => 0,
            Self::Replace => reference,
            Self::IncrementSaturate => stored.saturating_add(1),
            Self::DecrementSaturate => stored.saturating_sub(1),
            Self::Invert => !stored,
            Self::Increment => stored.wrapping_add(1),
            Self::Decrement => stored.wrapping_sub(1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CullMode {
    None,
    Front,
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Point,
    Linear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressMode {
    Clamp,
    Wrap,
    Mirror,
    MirrorOnce,
    Border(BorderColor),
}

/// Border colors that have an exact native Metal representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderColor {
    TransparentBlack,
    OpaqueBlack,
    OpaqueWhite,
}

impl BorderColor {
    pub(super) fn components(self) -> [f64; 4] {
        match self {
            Self::TransparentBlack => [0.0; 4],
            Self::OpaqueBlack => [0.0, 0.0, 0.0, 1.0],
            Self::OpaqueWhite => [1.0; 4],
        }
    }
}

pub(crate) fn border_color(address: &[AddressMode]) -> [f64; 4] {
    address
        .iter()
        .find_map(|mode| match mode {
            AddressMode::Border(color) => Some(color.components()),
            _ => None,
        })
        .unwrap_or([0.0; 4])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SamplerState {
    pub filter: Filter,
    pub address_u: AddressMode,
    pub address_v: AddressMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlphaBlend {
    SrcAlphaInvSrcAlpha,
    OneZero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlendState {
    /// When enabled, blend RGB with source alpha and inverse source alpha.
    pub enabled: bool,
    pub write_mask: u8,
    pub alpha: AlphaBlend,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterBias {
    pub constant: i32,
    pub slope_scaled: f32,
    pub clamp: f32,
}

#[derive(Clone, Copy, Debug)]
pub enum RasterSampling<'a> {
    Legacy,
    Mips {
        levels: &'a [Texture],
        mip_filter: Filter,
    },
    Shadow {
        texture: DepthSampleTexture<'a>,
        compare: Compare,
    },
}

/// Independently bound sampled texture. Color mip levels exclude the base.
#[derive(Clone, Copy, Debug)]
pub enum GraphicsTexture<'a> {
    Rgba8 {
        base: &'a Texture,
        mip_levels: &'a [Texture],
    },
    Depth32(DepthSampleTexture<'a>),
    Dimensional(&'a DimensionalTexture),
    Formatted(&'a FormattedTexture),
}

/// Sampler LOD controls, applied before clamping to the available mip chain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SamplerLod {
    pub bias: f32,
    pub minimum: f32,
    pub maximum: f32,
}

impl Default for SamplerLod {
    fn default() -> Self {
        Self {
            bias: 0.0,
            minimum: 0.0,
            maximum: f32::MAX,
        }
    }
}

impl SamplerLod {
    pub(crate) fn validate(self) -> Result<(), DxbcError> {
        if !(-16.0..=15.99).contains(&self.bias)
            || !self.minimum.is_finite()
            || !self.maximum.is_finite()
            || self.minimum > self.maximum
        {
            return Err(DxbcError::new(0, "invalid sampler LOD controls"));
        }
        Ok(())
    }

    pub(crate) fn apply(self, level: f32) -> Result<f32, DxbcError> {
        self.validate()?;
        if !level.is_finite() {
            return Err(DxbcError::new(0, "nonfinite LOD"));
        }
        Ok((level + self.bias).clamp(self.minimum, self.maximum))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GraphicsSampler {
    pub state: SamplerState,
    pub mip_filter: Filter,
    pub compare: Option<Compare>,
    pub address_w: AddressMode,
    pub lod: SamplerLod,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GraphicsSampling<'a> {
    pub extra_vertex_registers: &'a [[[f32; 4]; 6]],
    pub textures: [Option<GraphicsTexture<'a>>; super::COMPUTE_SLOTS],
    pub samplers: [Option<GraphicsSampler>; super::COMPUTE_SLOTS],
    /// Declared stage-local constant-buffer apertures. Vertex slot zero
    /// may alternatively be supplied by RasterInputs.vertex_cbv.
    pub vertex_constants: [&'a [u32]; super::COMPUTE_SLOTS],
    pub pixel_constants: [&'a [u32]; super::COMPUTE_SLOTS],
}

/// Independently bound textures and samplers for the vertex shader.
#[derive(Clone, Copy, Debug, Default)]
pub struct GraphicsStageSampling<'a> {
    pub textures: [Option<GraphicsTexture<'a>>; super::COMPUTE_SLOTS],
    pub samplers: [Option<GraphicsSampler>; super::COMPUTE_SLOTS],
}

/// Stage-local read-only raw and structured buffer SRV apertures.
#[derive(Clone, Copy, Debug, Default)]
pub struct GraphicsBufferBindings<'a> {
    pub vertex: [&'a [u32]; super::COMPUTE_SLOTS],
    pub pixel: [&'a [u32]; super::COMPUTE_SLOTS],
}

/// Initial pixel-stage writable raw and structured UAV snapshots.
#[derive(Clone, Copy, Debug, Default)]
pub struct GraphicsUavBindings<'a> {
    pub pixel: [&'a [u32]; super::COMPUTE_SLOTS],
}

/// Initial packed bytes and independent blend/write state of one color target.
#[derive(Clone, Copy, Debug)]
pub struct FormattedColor<'a> {
    pub format: ColorFormat,
    pub bytes: &'a [u8],
    pub blend: BlendState,
}

#[derive(Clone, Copy, Debug)]
pub struct RasterState {
    /// Top-left x/y, width/height, min/max depth.
    pub viewport: [f32; 6],
    /// Left, top, right, bottom in target pixels. Right/bottom are exclusive.
    pub scissor: Option<[i32; 4]>,
    pub cull: CullMode,
    pub front_counter_clockwise: bool,
    pub depth_compare: Option<Compare>,
    pub depth_write: bool,
    pub blend: BlendState,
    pub sampler: SamplerState,
}

pub struct RasterInputs<'a> {
    /// Already gathered input-assembler float4 registers, triangle-list order.
    pub vertices: &'a [[f32; 4]],
    pub auxiliary: &'a [[f32; 4]],
    /// Separate immutable vertex constant buffer zero, in DWORDs.
    pub vertex_cbv: &'a [u32],
    pub extent: [usize; 2],
    /// Tightly packed logical RGBA8 UNORM.
    pub color: &'a [u8],
    pub depth: Option<DepthAttachment<'a>>,
    pub texture: Option<&'a Texture>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RasterResult {
    pub color: Vec<u8>,
    pub depth: Option<Vec<u32>>,
}

/// Logical work performed by the CPU reference pipeline. These are not native
/// hardware pipeline statistics (in particular, helper-lane interpolation
/// does not invoke the reference pixel shader).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RasterStatistics {
    pub vertex_invocations: u64,
    pub clipper_invocations: u64,
    pub clipper_primitives: u64,
    pub pixel_invocations: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MrtRasterResult {
    pub colors: Vec<Vec<u8>>,
    pub depth: Option<Vec<u32>>,
    /// Native Metal constant in floating-depth ULP units. For emulated
    /// D24 the translated constant must be uniform across all primitives.
    pub effective_depth_bias_bits: Option<u32>,
    pub reference_statistics: Option<RasterStatistics>,
    /// Number of covered fragments passing depth and shader discard.
    pub visible_fragments: usize,
}

pub(crate) fn coordinate(uv: f64, size: usize, mode: AddressMode) -> f64 {
    let normalized = match mode {
        AddressMode::Clamp => uv.clamp(0.0, 1.0),
        AddressMode::Wrap => uv.rem_euclid(1.0),
        AddressMode::Mirror => {
            let period = uv.rem_euclid(2.0);
            period.min(2.0 - period)
        }
        AddressMode::MirrorOnce => uv.abs().min(1.0),
        AddressMode::Border(_) => uv.clamp(-1.0, 2.0),
    };
    normalized * size as f64
}

pub(crate) fn texel(index: i64, size: usize, mode: AddressMode) -> Option<usize> {
    match mode {
        AddressMode::Clamp | AddressMode::Mirror | AddressMode::MirrorOnce => {
            Some(index.clamp(0, size as i64 - 1) as usize)
        }
        AddressMode::Wrap => Some(index.rem_euclid(size as i64) as usize),
        AddressMode::Border(_) => usize::try_from(index).ok().filter(|&index| index < size),
    }
}

pub(super) fn sample_bound(
    texture: &Texture,
    uv: Word4,
    state: SamplerState,
) -> Result<Word4, DxbcError> {
    let [u, v] = [
        f64::from(f32::from_bits(uv[0])),
        f64::from(f32::from_bits(uv[1])),
    ];
    if !u.is_finite() || !v.is_finite() {
        return Err(DxbcError::new(0, "nonfinite texture coordinate"));
    }
    let x = coordinate(u, texture.width, state.address_u);
    let y = coordinate(v, texture.height, state.address_v);
    let border = border_color(&[state.address_u, state.address_v]);
    let fetch = |x, y, c: usize| {
        let x = texel(x, texture.width, state.address_u);
        let y = texel(y, texture.height, state.address_v);
        match x.zip(y) {
            Some((x, y)) => f64::from(texture.rgba8[(y * texture.width + x) * 4 + c]) / 255.0,
            None => border[c],
        }
    };
    let sampled = match state.filter {
        Filter::Point => std::array::from_fn(|c| fetch(x.floor() as i64, y.floor() as i64, c)),
        Filter::Linear => {
            // D3D normalized coordinates designate texel edges. Linear
            // interpolation is centered on each neighboring texel center.
            let x = x - 0.5;
            let y = y - 0.5;
            let x0 = x.floor() as i64;
            let y0 = y.floor() as i64;
            let fx = x - x0 as f64;
            let fy = y - y0 as f64;
            std::array::from_fn(|c| {
                let top = fetch(x0, y0, c) * (1.0 - fx) + fetch(x0 + 1, y0, c) * fx;
                let bottom = fetch(x0, y0 + 1, c) * (1.0 - fx) + fetch(x0 + 1, y0 + 1, c) * fx;
                top * (1.0 - fy) + bottom * fy
            })
        }
    };
    Ok(sampled.map(|v| (v as f32).to_bits()))
}

/// Gather the four bilinear footprint taps at mip zero, independent of
/// sampler min/mag filtering. D3D SM5 order is lower-left, lower-right,
/// upper-right, upper-left.
pub(super) fn gather_color(
    width: usize,
    height: usize,
    bytes: &[u8],
    format: ColorFormat,
    uv: Word4,
    component: usize,
    state: SamplerState,
) -> Result<Word4, DxbcError> {
    let u = f64::from(f32::from_bits(uv[0]));
    let v = f64::from(f32::from_bits(uv[1]));
    if !u.is_finite() || !v.is_finite() {
        return Err(DxbcError::new(0, "nonfinite gather coordinate"));
    }
    let x = (coordinate(u, width, state.address_u) - 0.5).floor() as i64;
    let y = (coordinate(v, height, state.address_v) - 0.5).floor() as i64;
    let mut values = [0; 4];
    let bpp = format.bytes_per_pixel();
    for (value, (x, y)) in values
        .iter_mut()
        .zip([(x, y + 1), (x + 1, y + 1), (x + 1, y), (x, y)])
    {
        let x = texel(x, width, state.address_u);
        let y = texel(y, height, state.address_v);
        *value = match x.zip(y) {
            Some((x, y)) => {
                let offset = (y * width + x) * bpp;
                format.decode(&bytes[offset..offset + bpp])?[component]
            }
            None => border_color(&[state.address_u, state.address_v])[component] as f32,
        }
        .to_bits();
    }
    Ok(values)
}

pub(super) fn sample_depth_compare(
    texture: DepthSampleTexture<'_>,
    uv: Word4,
    reference: f32,
    state: SamplerState,
    compare: Compare,
) -> Result<f32, DxbcError> {
    let u = f64::from(f32::from_bits(uv[0]));
    let v = f64::from(f32::from_bits(uv[1]));
    if !u.is_finite() || !v.is_finite() || !reference.is_finite() {
        return Err(DxbcError::new(
            0,
            "nonfinite comparison texture coordinate or reference",
        ));
    }
    let x = coordinate(u, texture.width, state.address_u);
    let y = coordinate(v, texture.height, state.address_v);
    let fetch = |x, y| {
        let x = texel(x, texture.width, state.address_u);
        let y = texel(y, texture.height, state.address_v);
        let stored = match x.zip(y) {
            Some((x, y)) => f32::from_bits(texture.words[y * texture.width + x]),
            None => border_color(&[state.address_u, state.address_v])[0] as f32,
        };
        if compare.passes(reference, stored) {
            1.0
        } else {
            0.0
        }
    };
    let value = match state.filter {
        Filter::Point => fetch(x.floor() as i64, y.floor() as i64),
        Filter::Linear => {
            // PCF interpolates the comparison outcomes, rather than
            // comparing after interpolation of stored depth values.
            let x = x - 0.5;
            let y = y - 0.5;
            let x0 = x.floor() as i64;
            let y0 = y.floor() as i64;
            let fx = x - x0 as f64;
            let fy = y - y0 as f64;
            let top = fetch(x0, y0) * (1.0 - fx) + fetch(x0 + 1, y0) * fx;
            let bottom = fetch(x0, y0 + 1) * (1.0 - fx) + fetch(x0 + 1, y0 + 1) * fx;
            top * (1.0 - fy) + bottom * fy
        }
    };
    Ok(value as f32)
}

#[derive(Clone, Copy, Debug)]
struct Vertex {
    position: [f64; 4],
    varying: [[f64; 4]; 8],
}

// Clip to the D3D homogeneous volume for finite positive-w input vertices.
// This bounded profile explicitly rejects a nonpositive input w; there are no
// user clip distances, depth-clamp state, or generalized shader semantics.
fn clip_triangle(triangle: [Vertex; 3], interpolation: [u8; 8]) -> Vec<Vertex> {
    let mut polygon = triangle.to_vec();
    for plane in 0..6 {
        let distance = |v: Vertex| {
            let [x, y, z, w] = v.position;
            [w + x, w - x, w + y, w - y, z, w - z][plane]
        };
        let Some(mut previous) = polygon.last().copied() else {
            break;
        };
        let mut previous_distance = distance(previous);
        let mut output = Vec::new();
        for current in polygon {
            let current_distance = distance(current);
            if (previous_distance < 0.0) != (current_distance < 0.0) {
                let t = previous_distance / (previous_distance - current_distance);
                let interpolate = |a: f64, b: f64, t| a * (1.0 - t) + b * t;
                let position = std::array::from_fn(|i| {
                    interpolate(previous.position[i], current.position[i], t)
                });
                // The line parameter after perspective division is t * wb/w.
                let varying = std::array::from_fn(|register| {
                    let attribute_t = if interpolation[register] == 2 {
                        t
                    } else {
                        t * current.position[3] / position[3]
                    };
                    std::array::from_fn(|c| {
                        interpolate(
                            previous.varying[register][c],
                            current.varying[register][c],
                            attribute_t,
                        )
                    })
                });
                output.push(Vertex { position, varying });
            }
            if current_distance >= 0.0 {
                output.push(current);
            }
            previous = current;
            previous_distance = current_distance;
        }
        polygon = output;
    }
    polygon
}

#[derive(Clone, Copy)]
struct ScreenVertex {
    xy: [f64; 2],
    depth: f64,
    reciprocal_w: f64,
    varying: [[f64; 4]; 8],
}

impl ScreenVertex {
    fn new(v: Vertex, viewport: [f32; 6]) -> Self {
        let [vx, vy, vw, vh, min, max] = viewport.map(f64::from);
        let [x, y, z, w] = v.position;
        let xy = [vx + (x / w + 1.0) * vw * 0.5, vy + (1.0 - y / w) * vh * 0.5];
        // D3D11 requires eight fractional bits of subpixel precision. Compute
        // edge functions from these snapped positions and use them for varying setup.
        let xy = xy.map(|value| (value * SUBPIXEL).round_ties_even() / SUBPIXEL);
        Self {
            xy,
            depth: min + (z / w) * (max - min),
            reciprocal_w: 1.0 / w,
            varying: v.varying,
        }
    }
}

fn edge(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

fn inclusive(a: [f64; 2], b: [f64; 2]) -> bool {
    b[1] < a[1] || (b[1] == a[1] && b[0] > a[0])
}

// Aliased line coverage follows D3D11.3 §3.4.3 and the corresponding
// Microsoft Learn rasterization rules. In framebuffer coordinates the diamond
// includes its lower edges (and the right corner only for y-major lines).
// A directed segment covers a pixel when it leaves that diamond.
fn diamond_exit(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> bool {
    let [ox, oy] = [a[0] - p[0], a[1] - p[1]];
    let [dx, dy] = [b[0] - a[0], b[1] - a[1]];
    let y_major = dy.abs() > dx.abs();
    let [end_x, end_y] = [b[0] - p[0], b[1] - p[1]];
    let [end_u, end_v] = [end_x + end_y, end_x - end_y];
    let end_inside = (-0.5 < end_u && end_u <= 0.5 && (-0.5..0.5).contains(&end_v))
        || (y_major && end_x == 0.5 && end_y == 0.0);
    if end_inside {
        return false;
    }

    // The additional right corner for y-major lines is an isolated included
    // point. Products are exact for the snapped 8-bit fractional coordinates.
    if y_major && (0.5 - ox) * dy == -oy * dx && (0.0..1.0).contains(&(-oy / dy)) {
        return true;
    }

    let mut enter = (0.0, true);
    let mut exit = (1.0, true);
    for (origin, delta, low_closed, high_closed) in [
        (ox + oy, dx + dy, false, true),
        (ox - oy, dx - dy, true, false),
    ] {
        if delta == 0.0 {
            if origin < -0.5
                || origin > 0.5
                || (origin == -0.5 && !low_closed)
                || (origin == 0.5 && !high_closed)
            {
                return false;
            }
            continue;
        }
        let lower = ((-0.5 - origin) / delta, low_closed);
        let upper = ((0.5 - origin) / delta, high_closed);
        let (lower, upper) = if delta > 0.0 {
            (lower, upper)
        } else {
            (upper, lower)
        };
        if lower.0 > enter.0 {
            enter = lower;
        } else if lower.0 == enter.0 {
            enter.1 &= lower.1;
        }
        if upper.0 < exit.0 {
            exit = upper;
        } else if upper.0 == exit.0 {
            exit.1 &= upper.1;
        }
    }
    enter.0 < exit.0 || (enter.0 == exit.0 && enter.1 && exit.1)
}

fn quantize_depth(format: DepthFormat, depth: f64, previous: u32) -> u32 {
    match format {
        DepthFormat::D32Float => (depth as f32).to_bits(),
        DepthFormat::D24UnormS8 => {
            // The depth comparison uses the destination format's precision,
            // rounded to nearest (half up) before comparison (spec 17.11).
            (previous & 0xff00_0000) | (depth * f64::from(0x00ff_ffff) + 0.5).floor() as u32
        }
    }
}

fn depth_pass(compare: Compare, format: DepthFormat, next: u32, previous: u32) -> bool {
    match format {
        DepthFormat::D32Float => compare.passes(f32::from_bits(next), f32::from_bits(previous)),
        DepthFormat::D24UnormS8 => compare.passes(next & 0x00ff_ffff, previous & 0x00ff_ffff),
    }
}

fn color_write(src: [f32; 4], dst: &mut [u8], state: BlendState) {
    let src = src.map(|v| if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) });
    for (i, value) in dst.iter_mut().enumerate() {
        if state.write_mask & (1 << i) == 0 {
            continue;
        }
        let mixed = if state.enabled && (i != 3 || state.alpha == AlphaBlend::SrcAlphaInvSrcAlpha) {
            src[i] * src[3] + (f32::from(*value) / 255.0) * (1.0 - src[3])
        } else {
            src[i]
        };
        *value = (mixed.clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8;
    }
}

fn formatted_color_write(
    src: [f32; 4],
    dst: &mut [u8],
    attachment: FormattedColor<'_>,
) -> Result<(), DxbcError> {
    if attachment.format == ColorFormat::Rgba8 {
        color_write(src, dst, attachment.blend);
        return Ok(());
    }
    let state = attachment.blend;
    if src.iter().any(|value| !value.is_finite()) {
        return Err(DxbcError::new(0, "nonfinite formatted color unsupported"));
    }
    let src = if attachment.format == ColorFormat::R8Unorm {
        src.map(|v| v.clamp(0.0, 1.0))
    } else {
        src
    };
    if state.enabled && !(0.0..=1.0).contains(&src[3]) {
        return Err(DxbcError::new(0, "blend factor outside normalized range"));
    }
    let values = if state.enabled {
        let prior = attachment.format.decode(dst)?;
        std::array::from_fn(|channel| {
            if channel != 3 || state.alpha == AlphaBlend::SrcAlphaInvSrcAlpha {
                src[channel] * src[3] + prior[channel] * (1.0 - src[3])
            } else {
                src[channel]
            }
        })
    } else {
        src
    };
    attachment.format.encode(values, dst, state.write_mask)
}

fn validate_inputs(inputs: &RasterInputs<'_>, state: &RasterState) -> Result<(), DxbcError> {
    let [width, height] = inputs.extent;
    let [x, y, w, h, min, max] = state.viewport;
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || (!inputs.color.is_empty() && inputs.color.len() != width * height * 4)
        || inputs.vertices.len() != inputs.auxiliary.len()
        || !(3..=MAX_VERTICES).contains(&inputs.vertices.len())
        || !inputs.vertices.len().is_multiple_of(3)
        || inputs.vertex_cbv.len() > 4 * 4096
        || !inputs.vertex_cbv.len().is_multiple_of(4)
        || state.viewport.iter().any(|v| !v.is_finite())
        || x.abs() > 32767.0
        || y.abs() > 32767.0
        || !(0.0..=32767.0).contains(&w)
        || !(0.0..=32767.0).contains(&h)
        || w == 0.0
        || h == 0.0
        || x + w > 32767.0
        || y + h > 32767.0
        || min < 0.0
        || max > 1.0
        || min > max
        || (inputs.depth.is_none() && state.depth_compare.is_some())
        || (state.depth_compare.is_none() && state.depth_write)
        || state.blend.write_mask & !15 != 0
        || state.scissor.is_some_and(|[l, t, r, b]| r < l || b < t)
        || inputs.texture.is_some_and(|t| !t.validate())
    {
        return Err(DxbcError::new(0, "invalid raster input or state"));
    }
    if let Some(depth) = inputs.depth
        && (depth.words.len() != width * height
            || (depth.format == DepthFormat::D32Float
                && depth
                    .words
                    .iter()
                    .any(|v| !(0.0..=1.0).contains(&f32::from_bits(*v)))))
    {
        return Err(DxbcError::new(0, "invalid depth attachment"));
    }
    Ok(())
}

/// Reports whether the validated vertex shader reads vertex/instance IDs.
pub fn vertex_uses_system_ids(shader: &Shader) -> Result<bool, DxbcError> {
    if shader.stage != ShaderStage::Vertex {
        return Err(DxbcError::new(0, "expected vertex stage"));
    }
    Ok(validate_graphics_bound(shader)?.has_vertex_systems())
}

/// Reports whether the validated pixel shader declares the depth system output.
pub fn pixel_writes_depth(shader: &Shader) -> Result<bool, DxbcError> {
    if shader.stage != ShaderStage::Pixel {
        return Err(DxbcError::new(0, "expected pixel stage"));
    }
    Ok(validate_graphics_bound(shader)?.depth_output)
}

/// Validate a separately created graphics shader against the bound execution
/// profile; concrete bindings and runtime initialization are checked at draw.
pub fn validate_graphics_stage(shader: &Shader) -> Result<(), DxbcError> {
    if !matches!(shader.stage, ShaderStage::Vertex | ShaderStage::Pixel) {
        return Err(DxbcError::new(0, "expected graphics stage"));
    }
    validate_graphics_bound(shader).map(|_| ())
}

/// Execute a bounded single-sample triangle list over caller-owned attachment
/// snapshots. Returned attachments are independent and can be committed only
/// after all shader and raster operations succeed. No stencil test/update,
/// depth bias, multisampling, primitive restart, or depth-clamp mode is admitted.
pub fn render_bound(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
) -> Result<RasterResult, DxbcError> {
    if inputs.color.is_empty() {
        return Err(DxbcError::new(
            0,
            "legacy raster requires a color attachment",
        ));
    }
    let mut result = render_bound_mrt(vertex, pixel, inputs, state, &[], &[])?;
    Ok(RasterResult {
        color: result.colors.remove(0),
        depth: result.depth,
    })
}

/// Execute the same raster pipeline with one to four contiguous RGBA8 output
/// attachments. The first attachment and blend are provided in the legacy
/// inputs/state; subsequent attachments have their own blend state.
pub fn render_bound_mrt(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    additional_colors: &[&[u8]],
    additional_blends: &[BlendState],
) -> Result<MrtRasterResult, DxbcError> {
    render_bound_mrt_stencil(
        vertex,
        pixel,
        inputs,
        state,
        additional_colors,
        additional_blends,
        None,
    )
}

/// Execute the multi-target pass with optional per-face stencil comparison
/// and updates. Stencil is stored in the high byte of D24UnormS8 words.
pub fn render_bound_mrt_stencil(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    additional_colors: &[&[u8]],
    additional_blends: &[BlendState],
    stencil: Option<StencilState>,
) -> Result<MrtRasterResult, DxbcError> {
    render_bound_mrt_impl(
        vertex,
        pixel,
        inputs,
        state,
        additional_colors,
        additional_blends,
        stencil,
        &[],
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        false,
    )
}

/// Execute with an explicitly bound RGBA8 mip chain. The base level is
/// inputs.texture and subsequent levels are in descending resolution order.
/// Mip filtering is independent of the intra-level sampler. Implicit LOD
/// uses the admitted top-level Texture2D quad path.
#[allow(clippy::too_many_arguments)]
pub fn render_bound_mrt_sampled(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    additional_colors: &[&[u8]],
    additional_blends: &[BlendState],
    stencil: Option<StencilState>,
    mip_levels: &[Texture],
    mip_filter: Filter,
) -> Result<MrtRasterResult, DxbcError> {
    render_bound_mrt_impl(
        vertex,
        pixel,
        inputs,
        state,
        additional_colors,
        additional_blends,
        stencil,
        mip_levels,
        Some(mip_filter),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        false,
    )
}

/// Execute with one comparison-sampled D32Float depth texture at mip zero.
/// No color texture may be bound simultaneously in this profile.
#[allow(clippy::too_many_arguments)]
pub fn render_bound_mrt_shadow(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    additional_colors: &[&[u8]],
    additional_blends: &[BlendState],
    stencil: Option<StencilState>,
    shadow: DepthSampleTexture<'_>,
    compare: Compare,
) -> Result<MrtRasterResult, DxbcError> {
    render_bound_mrt_impl(
        vertex,
        pixel,
        inputs,
        state,
        additional_colors,
        additional_blends,
        stencil,
        &[],
        None,
        Some((shadow, compare)),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        false,
    )
}

/// Execute the combined raster state, including optional Direct3D depth
/// bias. D32 uses native floating-point units. D24 is stored natively as
/// floating depth, requiring one translated D24 constant across primitives.
#[allow(clippy::too_many_arguments)]
pub fn render_bound_mrt_full(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    additional_colors: &[&[u8]],
    additional_blends: &[BlendState],
    stencil: Option<StencilState>,
    sampling: RasterSampling<'_>,
    bias: Option<RasterBias>,
) -> Result<MrtRasterResult, DxbcError> {
    let (levels, filter, shadow) = match sampling {
        RasterSampling::Legacy => (&[][..], None, None),
        RasterSampling::Mips { levels, mip_filter } => (levels, Some(mip_filter), None),
        RasterSampling::Shadow { texture, compare } => (&[][..], None, Some((texture, compare))),
    };
    render_bound_mrt_impl(
        vertex,
        pixel,
        inputs,
        state,
        additional_colors,
        additional_blends,
        stencil,
        levels,
        filter,
        shadow,
        bias,
        None,
        None,
        None,
        None,
        None,
        None,
        false,
    )
}

/// Execute an expanded triangle list with guest vertex and instance IDs.
/// Each row contains [SV_VertexID, SV_InstanceID] for one gathered vertex.
#[allow(clippy::too_many_arguments)]
pub fn render_bound_mrt_full_ids(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    additional_colors: &[&[u8]],
    additional_blends: &[BlendState],
    stencil: Option<StencilState>,
    sampling: RasterSampling<'_>,
    bias: Option<RasterBias>,
    ids: &[[u32; 2]],
) -> Result<MrtRasterResult, DxbcError> {
    let (levels, filter, shadow) = match sampling {
        RasterSampling::Legacy => (&[][..], None, None),
        RasterSampling::Mips { levels, mip_filter } => (levels, Some(mip_filter), None),
        RasterSampling::Shadow { texture, compare } => (&[][..], None, Some((texture, compare))),
    };
    render_bound_mrt_impl(
        vertex,
        pixel,
        inputs,
        state,
        additional_colors,
        additional_blends,
        stencil,
        levels,
        filter,
        shadow,
        bias,
        Some(ids),
        None,
        None,
        None,
        None,
        None,
        false,
    )
}

/// Execute with independent t0..t7 textures and s0..s7 samplers.
#[allow(clippy::too_many_arguments)]
pub fn render_bound_mrt_slots(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    additional_colors: &[&[u8]],
    additional_blends: &[BlendState],
    stencil: Option<StencilState>,
    sampling: &GraphicsSampling<'_>,
    bias: Option<RasterBias>,
    ids: Option<&[[u32; 2]]>,
) -> Result<MrtRasterResult, DxbcError> {
    render_bound_mrt_impl(
        vertex,
        pixel,
        inputs,
        state,
        additional_colors,
        additional_blends,
        stencil,
        &[],
        None,
        None,
        bias,
        ids,
        Some(sampling),
        None,
        None,
        None,
        None,
        false,
    )
}

/// Execute up to four independently formatted color targets. Legacy
/// color/texture fields in inputs must be empty; attachments and sampled
/// resources are supplied explicitly by this entry point.
#[allow(clippy::too_many_arguments)]
pub fn render_bound_formatted(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    colors: &[FormattedColor<'_>],
    stencil: Option<StencilState>,
    sampling: &GraphicsSampling<'_>,
    bias: Option<RasterBias>,
    ids: Option<&[[u32; 2]]>,
) -> Result<MrtRasterResult, DxbcError> {
    render_bound_mrt_impl(
        vertex,
        pixel,
        inputs,
        state,
        &[],
        &[],
        stencil,
        &[],
        None,
        None,
        bias,
        ids,
        Some(sampling),
        Some(colors),
        None,
        None,
        None,
        false,
    )
}

/// Additional state for a bound DXBC draw, including an optional aliased
/// wireframe fill mode. The original raster entry points retain solid fill.
pub struct RasterPassOptions<'a> {
    pub additional_colors: &'a [&'a [u8]],
    pub additional_blends: &'a [BlendState],
    pub stencil: Option<StencilState>,
    pub sampling: RasterSampling<'a>,
    pub bias: Option<RasterBias>,
    pub ids: Option<&'a [[u32; 2]]>,
    pub slots: Option<&'a GraphicsSampling<'a>>,
    pub formatted: Option<&'a [FormattedColor<'a>]>,
    pub wireframe: bool,
}

impl Default for RasterPassOptions<'_> {
    fn default() -> Self {
        Self {
            additional_colors: &[],
            additional_blends: &[],
            stencil: None,
            sampling: RasterSampling::Legacy,
            bias: None,
            ids: None,
            slots: None,
            formatted: None,
            wireframe: false,
        }
    }
}

/// Execute the bound profile with independently supplied attachment, sampling
/// and fill options. Wireframe is limited to preflighted aliased triangles.
pub fn render_bound_extended(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    options: RasterPassOptions<'_>,
) -> Result<MrtRasterResult, DxbcError> {
    render_bound_extended_stages(vertex, pixel, inputs, state, options, None)
}

/// Execute with independent vertex and pixel sampling apertures.
pub fn render_bound_extended_stages(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    options: RasterPassOptions<'_>,
    vertex_sampling: Option<&GraphicsStageSampling<'_>>,
) -> Result<MrtRasterResult, DxbcError> {
    render_bound_extended_resources(
        vertex,
        pixel,
        inputs,
        state,
        options,
        vertex_sampling,
        &GraphicsBufferBindings::default(),
    )
}

/// Execute with independently bound stage-local texture and buffer SRVs.
pub fn render_bound_extended_resources(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    options: RasterPassOptions<'_>,
    vertex_sampling: Option<&GraphicsStageSampling<'_>>,
    buffers: &GraphicsBufferBindings<'_>,
) -> Result<MrtRasterResult, DxbcError> {
    let (result, _) = render_bound_extended_uavs(
        vertex,
        pixel,
        inputs,
        state,
        options,
        vertex_sampling,
        buffers,
        &GraphicsUavBindings::default(),
    )?;
    Ok(result)
}

/// Execute with independently staged pixel UAVs. Failed ownership checks or
/// any shader/raster error return no attachment or UAV snapshot.
#[allow(clippy::too_many_arguments)]
pub fn render_bound_extended_uavs(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    options: RasterPassOptions<'_>,
    vertex_sampling: Option<&GraphicsStageSampling<'_>>,
    buffers: &GraphicsBufferBindings<'_>,
    uavs: &GraphicsUavBindings<'_>,
) -> Result<(MrtRasterResult, [Vec<u32>; super::COMPUTE_SLOTS]), DxbcError> {
    let ps = validate_graphics_bound(pixel)?;
    validate_graphics_uav_extents(&ps, uavs.pixel.map(<[u32]>::len))?;
    let mut output = uavs.pixel.map(<[u32]>::to_vec);
    let (levels, filter, shadow) = match options.sampling {
        RasterSampling::Legacy => (&[][..], None, None),
        RasterSampling::Mips { levels, mip_filter } => (levels, Some(mip_filter), None),
        RasterSampling::Shadow { texture, compare } => (&[][..], None, Some((texture, compare))),
    };
    let result = render_bound_mrt_impl(
        vertex,
        pixel,
        inputs,
        state,
        options.additional_colors,
        options.additional_blends,
        options.stencil,
        levels,
        filter,
        shadow,
        options.bias,
        options.ids,
        options.slots,
        options.formatted,
        vertex_sampling,
        Some(buffers),
        Some(&mut output),
        options.wireframe,
    )?;
    Ok((result, output))
}

fn validate_color_mips(base: &Texture, mips: &[Texture]) -> Result<(), DxbcError> {
    if !base.validate() {
        return Err(DxbcError::new(0, "invalid base texture"));
    }
    let mut extent = [base.width, base.height];
    for mip in mips {
        if extent == [1, 1] {
            return Err(DxbcError::new(0, "mip chain exceeds dimensional limit"));
        }
        extent = extent.map(|dim| (dim / 2).max(1));
        if !mip.validate() || [mip.width, mip.height] != extent {
            return Err(DxbcError::new(0, "invalid mip extent"));
        }
    }
    Ok(())
}

fn validate_shadow(shadow: DepthSampleTexture<'_>) -> Result<(), DxbcError> {
    if !(1..=MAX_DIMENSION).contains(&shadow.width)
        || !(1..=MAX_DIMENSION).contains(&shadow.height)
        || shadow.words.len() != shadow.width * shadow.height
        || shadow
            .words
            .iter()
            .any(|&word| !(0.0..=1.0).contains(&f32::from_bits(word)))
    {
        return Err(DxbcError::new(0, "invalid comparison texture binding"));
    }
    Ok(())
}

pub(super) fn stage_texture_bindings<'a>(
    stage: &GraphicsStageSampling<'a>,
) -> Result<TextureBindings<'a>, DxbcError> {
    let mut textures = TextureBindings::default();
    for slot in 0..super::COMPUTE_SLOTS {
        if let Some(texture) = stage.textures[slot] {
            textures.textures[slot] = Some(match texture {
                GraphicsTexture::Rgba8 { base, mip_levels } => {
                    validate_color_mips(base, mip_levels)?;
                    TextureBinding::Rgba8 {
                        base,
                        mips: mip_levels,
                    }
                }
                GraphicsTexture::Depth32(depth) => {
                    validate_shadow(depth)?;
                    TextureBinding::Depth(depth)
                }
                GraphicsTexture::Dimensional(texture) => {
                    texture.validate()?;
                    TextureBinding::Dimensional(texture)
                }
                GraphicsTexture::Formatted(texture) => {
                    texture.validate()?;
                    TextureBinding::Formatted(texture)
                }
            });
        }
        if let Some(sampler) = stage.samplers[slot] {
            textures.samplers[slot] = Some(SamplerBinding {
                state: Some(sampler.state),
                mip_filter: Some(sampler.mip_filter),
                compare: sampler.compare,
                address_w: sampler.address_w,
                lod: sampler.lod,
            });
        }
    }
    Ok(textures)
}

#[allow(clippy::too_many_arguments)]
fn render_bound_mrt_impl(
    vertex: &Shader,
    pixel: &Shader,
    inputs: &RasterInputs<'_>,
    state: &RasterState,
    additional_colors: &[&[u8]],
    additional_blends: &[BlendState],
    stencil: Option<StencilState>,
    mip_levels: &[Texture],
    mip_filter: Option<Filter>,
    shadow: Option<(DepthSampleTexture<'_>, Compare)>,
    bias: Option<RasterBias>,
    ids: Option<&[[u32; 2]]>,
    slots: Option<&GraphicsSampling<'_>>,
    formatted: Option<&[FormattedColor<'_>]>,
    vertex_sampling: Option<&GraphicsStageSampling<'_>>,
    buffers: Option<&GraphicsBufferBindings<'_>>,
    uav_outputs: Option<&mut [Vec<u32>; super::COMPUTE_SLOTS]>,
    wireframe: bool,
) -> Result<MrtRasterResult, DxbcError> {
    if vertex.stage != ShaderStage::Vertex || pixel.stage != ShaderStage::Pixel {
        return Err(DxbcError::new(0, "expected vertex and pixel shader"));
    }
    validate_inputs(inputs, state)?;
    let mut textures = TextureBindings::default();
    if let Some(slots) = slots {
        if inputs.texture.is_some() || !mip_levels.is_empty() || shadow.is_some() {
            return Err(DxbcError::new(
                0,
                "conflicting legacy and graphics slot texture bindings",
            ));
        }
        textures = stage_texture_bindings(&GraphicsStageSampling {
            textures: slots.textures,
            samplers: slots.samplers,
        })?;
    } else {
        if !mip_levels.is_empty() && inputs.texture.is_none() {
            return Err(DxbcError::new(0, "mip chain requires base texture"));
        }
        if let Some(base) = inputs.texture {
            validate_color_mips(base, mip_levels)?;
            textures.textures[0] = Some(TextureBinding::Rgba8 {
                base,
                mips: mip_levels,
            });
        }
        if let Some((depth, _)) = shadow {
            if inputs.texture.is_some() {
                return Err(DxbcError::new(0, "conflicting comparison texture binding"));
            }
            validate_shadow(depth)?;
            textures.textures[0] = Some(TextureBinding::Depth(depth));
        }
        textures.samplers[0] = Some(SamplerBinding {
            state: Some(state.sampler),
            mip_filter,
            compare: shadow.map(|(_, compare)| compare),
            address_w: AddressMode::Clamp,
            lod: SamplerLod::default(),
        });
    }
    if stencil.is_some()
        && !inputs
            .depth
            .is_some_and(|d| d.format == DepthFormat::D24UnormS8)
    {
        return Err(DxbcError::new(
            0,
            "stencil requires a D24UnormS8 attachment",
        ));
    }
    let vs = validate_graphics_bound(vertex)?;
    let ps = validate_graphics_bound(pixel)?;
    let buffers = buffers.copied().unwrap_or_default();
    validate_graphics_buffer_extents(&vs, buffers.vertex.map(<[u32]>::len))?;
    validate_graphics_buffer_extents(&ps, buffers.pixel.map(<[u32]>::len))?;
    let mut empty_uavs = std::array::from_fn(|_| Vec::new());
    let uav_outputs = uav_outputs.unwrap_or(&mut empty_uavs);
    validate_graphics_uav_extents(&ps, uav_outputs.each_ref().map(Vec::len))?;
    let has_pixel_uavs = ps.uav_mask() != 0;
    if has_pixel_uavs
        && (inputs.depth.is_some() || stencil.is_some() || bias.is_some() || wireframe)
    {
        return Err(DxbcError::new(
            0,
            "pixel UAV draw requires solid raster without depth or stencil",
        ));
    }
    let mut uav_owners: [Vec<usize>; super::COMPUTE_SLOTS] = std::array::from_fn(|slot| {
        let words_per_record = (ps.structured_uav[slot] / 4).max(1);
        vec![usize::MAX; uav_outputs[slot].len() / words_per_record]
    });
    let (quad_inputs, replay_end) = pixel_quad_requirements(pixel, &ps, &textures);
    let needs_quad = replay_end.is_some() || quad_inputs.iter().any(|&needed| needed);
    if wireframe && (needs_quad || bias.is_some() || ps.front_face.is_some()) {
        return Err(DxbcError::new(
            0,
            "wireframe derivatives, depth bias or front-face input outside profile",
        ));
    }
    if (vs.has_vertex_systems() && ids.is_none())
        || ids.is_some_and(|ids| ids.len() != inputs.vertices.len())
    {
        return Err(DxbcError::new(
            0,
            "vertex system ID metadata extent must match input vertices",
        ));
    }
    if !vs.links_varyings(&ps) {
        return Err(DxbcError::new(
            0,
            "pixel varying is not produced by vertex shader",
        ));
    }
    let extra = slots
        .map(|sampling| sampling.extra_vertex_registers)
        .unwrap_or_default();
    if (vs.extended_vertex_inputs() || !extra.is_empty()) && extra.len() != inputs.vertices.len() {
        return Err(DxbcError::new(0, "extended vertex register count mismatch"));
    }
    if let Some(bias) = bias
        && (!bias.slope_scaled.is_finite()
            || !bias.clamp.is_finite()
            || inputs.depth.is_none()
            || ps.depth_output
            || state.viewport[4..] != [0.0, 1.0])
    {
        return Err(DxbcError::new(0, "unsupported depth-bias state"));
    }
    let attachments = if let Some(formatted) = formatted {
        if !inputs.color.is_empty()
            || !additional_colors.is_empty()
            || !additional_blends.is_empty()
        {
            return Err(DxbcError::new(
                0,
                "conflicting formatted and legacy color attachments",
            ));
        }
        formatted.to_vec()
    } else {
        if (inputs.color.is_empty() && !additional_colors.is_empty())
            || additional_colors.len() != additional_blends.len()
        {
            return Err(DxbcError::new(0, "inconsistent legacy color attachments"));
        }
        (!inputs.color.is_empty())
            .then_some(FormattedColor {
                format: ColorFormat::Rgba8,
                bytes: inputs.color,
                blend: state.blend,
            })
            .into_iter()
            .chain(
                additional_colors
                    .iter()
                    .zip(additional_blends)
                    .map(|(&bytes, &blend)| FormattedColor {
                        format: ColorFormat::Rgba8,
                        bytes,
                        blend,
                    }),
            )
            .collect()
    };
    let pixels = inputs.extent[0] * inputs.extent[1];
    if attachments.len() > 4
        || (attachments.is_empty() || ps.depth_output) && inputs.depth.is_none()
        || ps.pixel_target_count() != Some(attachments.len())
        || attachments.iter().any(|attachment| {
            attachment.bytes.len() != pixels * attachment.format.bytes_per_pixel()
                || attachment.blend.write_mask & !15 != 0
        })
    {
        return Err(DxbcError::new(
            0,
            "render target declarations or attachment states do not match",
        ));
    }
    let (mut vertex_constants, pixel_constants) = slots.map_or(
        (
            [&[][..]; super::COMPUTE_SLOTS],
            [&[][..]; super::COMPUTE_SLOTS],
        ),
        |slots| (slots.vertex_constants, slots.pixel_constants),
    );
    if !vertex_constants[0].is_empty() && !inputs.vertex_cbv.is_empty() {
        return Err(DxbcError::new(
            0,
            "conflicting explicit and legacy vertex constant buffer zero",
        ));
    }
    if vertex_constants[0].is_empty() {
        vertex_constants[0] = inputs.vertex_cbv;
    }
    for (layout, constants) in [(&vs, vertex_constants), (&ps, pixel_constants)] {
        for (&declared, words) in layout.cbv.iter().zip(constants) {
            if words.len() > 4096 * 4
                || !words.len().is_multiple_of(4)
                || words.len() < declared * 4
            {
                return Err(DxbcError::new(
                    0,
                    "invalid graphics constant buffer aperture",
                ));
            }
        }
    }
    validate_stage_texture_bindings(&ps, &textures)?;
    if slots.is_none() && shadow.is_some() && !ps.has_comparison_sampler() {
        return Err(DxbcError::new(
            0,
            "comparison texture requires comparison shader",
        ));
    }
    let vertex_textures = vertex_sampling
        .map(stage_texture_bindings)
        .transpose()?
        .unwrap_or_default();
    validate_stage_texture_bindings(&vs, &vertex_textures)?;
    let mut steps = 0;
    let mut transformed = Vec::with_capacity(inputs.vertices.len());
    for (i, (position, auxiliary)) in inputs.vertices.iter().zip(inputs.auxiliary).enumerate() {
        let mut lane = Invocation::new(
            &vs,
            i,
            [position.map(f32::to_bits), auxiliary.map(f32::to_bits)],
        );
        if let Some(extra_registers) = extra.get(i) {
            for (register, value) in extra_registers.iter().enumerate() {
                lane.input[register + 2] = value.map(f32::to_bits);
            }
        }
        if let Some(ids) = ids {
            for (register, system) in vs.vertex_systems.iter().enumerate() {
                if let Some(system) = system {
                    lane.input[register][vs.vertex_system_component(register)] =
                        ids[i][system.index()];
                }
            }
        }
        run_until_stop_bound(
            &mut lane,
            vertex,
            &vs,
            vertex_constants,
            buffers.vertex,
            &mut std::array::from_fn(|_| Vec::new()),
            &mut Shared::default(),
            &vertex_textures,
        )?;
        steps += lane.steps;
        if lane.initialized_output != vs.outputs {
            return Err(DxbcError::new(0, "vertex output not fully initialized"));
        }
        let vertex = Vertex {
            position: lane.output[0].map(|v| f64::from(f32::from_bits(v))),
            varying: std::array::from_fn(|register| {
                lane.output[register + 1].map(|v| f64::from(f32::from_bits(v)))
            }),
        };
        if vertex
            .position
            .iter()
            .chain(vertex.varying.iter().flatten())
            .any(|v| !v.is_finite())
            || vertex.position[3] <= 0.0
        {
            return Err(DxbcError::new(
                0,
                "raster vertices require finite positive w",
            ));
        }
        transformed.push(vertex);
    }
    let mut result = MrtRasterResult {
        colors: attachments
            .iter()
            .map(|attachment| attachment.bytes.to_vec())
            .collect(),
        depth: inputs.depth.map(|d| d.words.to_vec()),
        visible_fragments: 0,
        effective_depth_bias_bits: None,
        reference_statistics: None,
    };
    let mut statistics = RasterStatistics {
        vertex_invocations: transformed.len() as u64,
        ..RasterStatistics::default()
    };
    let [width, height] = inputs.extent;
    let rect = state.scissor.unwrap_or([0, 0, width as i32, height as i32]);
    for triangle in transformed.as_chunks::<3>().0 {
        statistics.clipper_invocations += 1;
        let mut triangle = *triangle;
        for register in 0..8 {
            if ps.interpolation[register] == 1 {
                let provoking = triangle[0].varying[register];
                for vertex in &mut triangle {
                    vertex.varying[register] = provoking;
                }
            }
        }
        if wireframe
            && triangle.iter().any(|vertex| {
                let [x, y, z, w] = vertex.position;
                x.abs() >= w || y.abs() >= w || z < 0.0 || z > w
            })
        {
            return Err(DxbcError::new(0, "wireframe clipping outside profile"));
        }
        let polygon = clip_triangle(triangle, ps.interpolation);
        if polygon.len() < 3 {
            continue;
        }
        statistics.clipper_primitives += (polygon.len() - 2) as u64;
        let screen: Vec<_> = polygon
            .into_iter()
            .map(|v| ScreenVertex::new(v, state.viewport))
            .collect();
        for i in 1..screen.len() - 1 {
            let triangle = [screen[0], screen[i], screen[i + 1]];
            let screen = triangle.map(|v| v.xy);
            let area = edge(screen[0], screen[1], screen[2]);
            if wireframe {
                if area == 0.0 {
                    return Err(DxbcError::new(
                        0,
                        "degenerate wireframe triangle outside profile",
                    ));
                }
                if triangle.iter().any(|vertex| {
                    vertex.xy[0] < 0.5
                        || vertex.xy[0] > width as f64 - 0.5
                        || vertex.xy[1] < 0.5
                        || vertex.xy[1] > height as f64 - 0.5
                }) {
                    return Err(DxbcError::new(
                        0,
                        "wireframe target clipping outside profile",
                    ));
                }
                if triangle[1..].iter().any(|vertex| {
                    (state.depth_compare.is_some() && vertex.depth != triangle[0].depth)
                        || (0..8).any(|register| {
                            ps.interpolation[register] != 0
                                && vertex.varying[register] != triangle[0].varying[register]
                        })
                }) {
                    return Err(DxbcError::new(
                        0,
                        "nonuniform wireframe interpolation outside profile",
                    ));
                }
            }
            if area == 0.0 {
                continue;
            }
            // Screen y increases downwards, so negative signed area means visual counterclockwise.
            let front = (area < 0.0) == state.front_counter_clockwise;
            if matches!(
                (state.cull, front),
                (CullMode::Front, true) | (CullMode::Back, false)
            ) {
                continue;
            }
            let bias_value = if let Some(bias) = bias {
                let format = inputs.depth.expect("bias requires depth attachment").format;
                let max_depth = triangle.iter().map(|v| v.depth).fold(0.0, f64::max);
                // D3D11 depth bias is normalized to UNORM precision or to
                // the maximum primitive depth's floating-point exponent.
                // https://learn.microsoft.com/windows/win32/direct3d11/d3d10-graphics-programming-guide-output-merger-stage-depth-bias
                let exponent = (((max_depth as f32).to_bits() >> 23) & 0xff).max(1) as i32 - 127;
                let float_precision = 2.0f64.powi(exponent - 23);
                let precision = match format {
                    DepthFormat::D24UnormS8 => 1.0 / 16_777_215.0,
                    DepthFormat::D32Float => float_precision,
                };
                let normalized = (precision * f64::from(bias.constant)) as f32;
                // The native D24 adapter actually uses D32FloatS8. Express
                // D3D's fixed D24 step in that primitive's float ULP units.
                // Native known-answer tests cover D32 exponents -2 and -1
                // and D24 emulated at exponent -2.
                let native_units = (precision / float_precision * f64::from(bias.constant)) as f32;
                if !native_units.is_finite()
                    || result
                        .effective_depth_bias_bits
                        .is_some_and(|previous| previous != native_units.to_bits())
                {
                    return Err(DxbcError::new(
                        0,
                        "depth bias requires uniform finite native units across primitives",
                    ));
                }
                result.effective_depth_bias_bits = Some(native_units.to_bits());
                let dz1 = triangle[1].depth - triangle[0].depth;
                let dz2 = triangle[2].depth - triangle[0].depth;
                let dx1 = screen[1][0] - screen[0][0];
                let dx2 = screen[2][0] - screen[0][0];
                let dy1 = screen[1][1] - screen[0][1];
                let dy2 = screen[2][1] - screen[0][1];
                let slope = ((dz1 * dy2 - dz2 * dy1) / area)
                    .abs()
                    .max(((dx1 * dz2 - dx2 * dz1) / area).abs());
                let value = f64::from(normalized) + slope * f64::from(bias.slope_scaled);
                if bias.clamp > 0.0 {
                    value.min(f64::from(bias.clamp))
                } else if bias.clamp < 0.0 {
                    value.max(f64::from(bias.clamp))
                } else {
                    value
                }
            } else {
                0.0
            };
            let sign = area.signum();
            let padding = if wireframe { 0.5 } else { 0.0 };
            let lower = |axis| {
                (screen.iter().map(|p| p[axis]).fold(f64::INFINITY, f64::min) - padding).floor()
                    as i32
            };
            let upper = |axis| {
                (screen
                    .iter()
                    .map(|p| p[axis])
                    .fold(f64::NEG_INFINITY, f64::max)
                    + padding)
                    .ceil() as i32
            };
            let x0 = lower(0).max(0).max(rect[0]).min(width as i32);
            let y0 = lower(1).max(0).max(rect[1]).min(height as i32);
            let x1 = upper(0).max(0).min(rect[2]).min(width as i32);
            let y1 = upper(1).max(0).min(rect[3]).min(height as i32);
            for y in y0..y1 {
                for x in x0..x1 {
                    steps += 1; // Count coverage work, including failed depth and edge tests.
                    if steps > MAX_TOTAL_STEPS {
                        return Err(DxbcError::new(0, "render instruction budget exhausted"));
                    }
                    let p = [f64::from(x) + 0.5, f64::from(y) + 0.5];
                    let mut weights = if wireframe {
                        let covered_edges = (0..3)
                            .filter(|&i| diamond_exit(screen[i], screen[(i + 1) % 3], p))
                            .count();
                        if covered_edges == 0 {
                            continue;
                        }
                        if covered_edges != 1 {
                            return Err(DxbcError::new(
                                0,
                                "overlapping wireframe edges outside profile",
                            ));
                        }
                        // Profile preflight requires every consumed varying
                        // and tested depth to be uniform over the triangle.
                        [1.0, 0.0, 0.0]
                    } else {
                        let edges: [f64; 3] = std::array::from_fn(|i| {
                            edge(screen[(i + 1) % 3], screen[(i + 2) % 3], p)
                        });
                        let inside = (0..3).all(|i| {
                            let a = screen[(i + 1) % 3];
                            let b = screen[(i + 2) % 3];
                            edges[i] * sign > 0.0
                                || (edges[i] == 0.0
                                    && if sign > 0.0 {
                                        inclusive(a, b)
                                    } else {
                                        inclusive(b, a)
                                    })
                        });
                        if !inside {
                            continue;
                        }
                        edges.map(|v| v / area)
                    };
                    let index = y as usize * width + x as usize;
                    let mut next_depth = None;
                    let mut depth_passed = true;
                    if !ps.depth_output
                        && let (Some(compare), Some(depth), Some(words)) =
                            (state.depth_compare, inputs.depth, result.depth.as_ref())
                    {
                        let incoming =
                            ((0..3).map(|i| weights[i] * triangle[i].depth).sum::<f64>()
                                + bias_value)
                                .clamp(f64::from(state.viewport[4]), f64::from(state.viewport[5]));
                        let previous = words[index];
                        let next = quantize_depth(depth.format, incoming, previous);
                        depth_passed = depth_pass(compare, depth.format, next, previous);
                        if !depth_passed && stencil.is_none() {
                            continue;
                        }
                        if depth_passed && state.depth_write {
                            next_depth = Some(next);
                        }
                    }
                    let affine_weights = weights;
                    for i in 0..3 {
                        weights[i] *= triangle[i].reciprocal_w;
                    }
                    let sum = weights.iter().sum::<f64>();
                    weights = weights.map(|v| v / sum);
                    let mut lane =
                        Invocation::new(&ps, statistics.pixel_invocations as usize, [[0; 4]; 2]);
                    for register in 0..8 {
                        let register_weights = if ps.interpolation[register] == 2 {
                            weights
                        } else {
                            affine_weights
                        };
                        lane.input[register] = std::array::from_fn(|c| {
                            ((0..3)
                                .map(|i| register_weights[i] * triangle[i].varying[register][c])
                                .sum::<f64>() as f32)
                                .to_bits()
                        });
                    }
                    if let Some(register) = ps.front_face {
                        lane.input[register] = [if front { u32::MAX } else { 0 }, 0, 0, 0];
                    }
                    let mut replay = None;
                    if needs_quad {
                        // Evaluate the same primitive's input planes at all
                        // four sample centers, even for uncovered helper lanes.
                        let x0 = x & !1;
                        let y0 = y & !1;
                        let at = |x: i32, y: i32, register: usize| -> Result<[f32; 4], DxbcError> {
                            if ps.interpolation[register] == 1 {
                                return Ok(triangle[0].varying[register].map(|value| value as f32));
                            }
                            let point = [f64::from(x) + 0.5, f64::from(y) + 0.5];
                            let mut weights: [f64; 3] = std::array::from_fn(|i| {
                                edge(screen[(i + 1) % 3], screen[(i + 2) % 3], point) / area
                            });
                            if ps.interpolation[register] == 2 {
                                for i in 0..3 {
                                    weights[i] *= triangle[i].reciprocal_w;
                                }
                                let sum = weights.iter().sum::<f64>();
                                if sum == 0.0 || !sum.is_finite() {
                                    return Err(DxbcError::new(
                                        0,
                                        "invalid helper-lane reciprocal w",
                                    ));
                                }
                                weights = weights.map(|weight| weight / sum);
                            }
                            let values = std::array::from_fn(|c| {
                                (0..3)
                                    .map(|i| weights[i] * triangle[i].varying[register][c])
                                    .sum::<f64>() as f32
                            });
                            if values.iter().any(|value| !value.is_finite()) {
                                return Err(DxbcError::new(0, "nonfinite helper-lane input"));
                            }
                            Ok(values)
                        };
                        if replay_end.is_some() {
                            let mut lanes =
                                std::array::from_fn(|_| Invocation::new(&ps, 0, [[0; 4]; 2]));
                            for (index, helper) in lanes.iter_mut().enumerate() {
                                let helper_x = x0 + (index & 1) as i32;
                                let helper_y = y0 + (index >> 1) as i32;
                                for register in 0..8 {
                                    if ps.interpolation[register] != 0 {
                                        helper.input[register] =
                                            at(helper_x, helper_y, register)?.map(f32::to_bits);
                                    }
                                }
                                if let Some(register) = ps.front_face {
                                    helper.input[register] =
                                        [if front { u32::MAX } else { 0 }, 0, 0, 0];
                                }
                            }
                            replay = Some(lanes);
                        } else {
                            let mut derivatives = [[[0; 4]; 4]; 8];
                            for (register, derivative) in derivatives.iter_mut().enumerate() {
                                if !quad_inputs[register] || ps.interpolation[register] == 1 {
                                    continue;
                                }
                                let quad = [
                                    at(x0, y0, register)?,
                                    at(x0 + 1, y0, register)?,
                                    at(x0, y0 + 1, register)?,
                                    at(x0 + 1, y0 + 1, register)?,
                                ];
                                let difference = |a: usize, b: usize| {
                                    std::array::from_fn(|c| (quad[b][c] - quad[a][c]).to_bits())
                                };
                                *derivative = [
                                    difference(0, 1),
                                    difference(0, 2),
                                    difference(2 * (y & 1) as usize, 2 * (y & 1) as usize + 1),
                                    difference((x & 1) as usize, (x & 1) as usize + 2),
                                ];
                            }
                            lane.derivatives = Some(derivatives);
                        }
                    }
                    statistics.pixel_invocations += 1;
                    if let Some((lanes, end)) = replay.zip(replay_end) {
                        let covered = ((x & 1) + 2 * (y & 1)) as usize;
                        let (result, quad_steps) = run_pixel_quad(
                            lanes,
                            covered,
                            end,
                            pixel,
                            &ps,
                            pixel_constants,
                            buffers.pixel,
                            &textures,
                        )?;
                        lane = result;
                        steps += quad_steps;
                    } else {
                        run_until_stop_bound(
                            &mut lane,
                            pixel,
                            &ps,
                            pixel_constants,
                            buffers.pixel,
                            uav_outputs,
                            &mut Shared::default(),
                            &textures,
                        )?;
                        steps += lane.steps;
                    }
                    for &(slot, record) in &lane.uav_accesses {
                        let owner = &mut uav_owners[slot][record];
                        if *owner != usize::MAX && *owner != lane.tid {
                            return Err(DxbcError::new(
                                0,
                                format!(
                                    "pixel UAV u{slot} record {record} access overlaps another fragment"
                                ),
                            ));
                        }
                        *owner = lane.tid;
                    }
                    if steps > MAX_TOTAL_STEPS {
                        return Err(DxbcError::new(0, "render instruction budget exhausted"));
                    }
                    if lane.discarded {
                        continue;
                    }
                    if ps.depth_output {
                        let incoming = lane
                            .depth_output
                            .map(f32::from_bits)
                            .filter(|v| v.is_finite())
                            .ok_or_else(|| {
                                DxbcError::new(
                                    0,
                                    "pixel depth output must be initialized and finite",
                                )
                            })?
                            .clamp(state.viewport[4], state.viewport[5]);
                        if let (Some(compare), Some(depth), Some(words)) =
                            (state.depth_compare, inputs.depth, result.depth.as_ref())
                        {
                            let previous = words[index];
                            let next = quantize_depth(depth.format, f64::from(incoming), previous);
                            depth_passed = depth_pass(compare, depth.format, next, previous);
                            if depth_passed && state.depth_write {
                                next_depth = Some(next);
                            }
                        }
                        if !depth_passed && stencil.is_none() {
                            continue;
                        }
                    }
                    if let Some(stencil) = stencil {
                        let words = result.depth.as_mut().expect("validated stencil attachment");
                        let stored = (words[index] >> 24) as u8;
                        let face = if front { stencil.front } else { stencil.back };
                        let passed = face.compare.passes(
                            stencil.reference & stencil.read_mask,
                            stored & stencil.read_mask,
                        );
                        let op = if !passed {
                            face.fail
                        } else if !depth_passed {
                            face.depth_fail
                        } else {
                            face.pass
                        };
                        let updated = (stored & !stencil.write_mask)
                            | (op.apply(stored, stencil.reference) & stencil.write_mask);
                        words[index] = (words[index] & 0x00ff_ffff) | (u32::from(updated) << 24);
                        if !passed || !depth_passed {
                            continue;
                        }
                        if let Some(next) = &mut next_depth {
                            *next = (*next & 0x00ff_ffff) | (u32::from(updated) << 24);
                        }
                    }
                    for (target, (pixels, attachment)) in
                        result.colors.iter_mut().zip(&attachments).enumerate()
                    {
                        if lane.initialized_output[target] != 15 {
                            return Err(DxbcError::new(0, "pixel output not fully initialized"));
                        }
                        let bpp = attachment.format.bytes_per_pixel();
                        formatted_color_write(
                            lane.output[target].map(f32::from_bits),
                            &mut pixels[index * bpp..(index + 1) * bpp],
                            *attachment,
                        )?;
                    }
                    result.visible_fragments += 1;
                    if let (Some(words), Some(next)) = (&mut result.depth, next_depth) {
                        words[index] = next;
                    }
                }
            }
        }
    }
    result.reference_statistics = Some(statistics);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{ComponentSelection, Instruction, Operand, OperandIndex, OperandModifier};

    fn register(kind: u8, indices: &[u64]) -> Operand {
        Operand {
            kind,
            components: ComponentSelection::Mask(15),
            modifier: OperandModifier::None,
            indices: indices
                .iter()
                .map(|&index| OperandIndex {
                    immediate: Some(index),
                    relative: None,
                })
                .collect(),
            immediate: vec![],
            extensions: vec![],
        }
    }

    fn instruction(
        opcode: u16,
        operands: Vec<Operand>,
        data: Vec<u32>,
        controls: u32,
    ) -> Instruction {
        Instruction {
            offset: 0,
            opcode,
            controls,
            operands,
            data,
            extensions: vec![],
        }
    }

    // Construct a pass-through graphics pair directly using the public SM5
    // register declarations and mov instruction. This deliberately separates
    // the vertex input aperture from the constant register referenced by o1.
    fn shaders(from_cbv: bool) -> (Shader, Shader) {
        let mut vs = vec![
            instruction(95, vec![register(1, &[0])], vec![], 0),
            instruction(95, vec![register(1, &[1])], vec![], 0),
            instruction(103, vec![register(2, &[0])], vec![1], 0),
            instruction(101, vec![register(2, &[1])], vec![], 0),
        ];
        if from_cbv {
            vs.push(instruction(89, vec![register(8, &[0, 4])], vec![], 0));
        }
        vs.extend([
            instruction(54, vec![register(2, &[0]), register(1, &[0])], vec![], 0),
            instruction(
                54,
                vec![
                    register(2, &[1]),
                    if from_cbv {
                        register(8, &[0, 3])
                    } else {
                        register(1, &[1])
                    },
                ],
                vec![],
                0,
            ),
            instruction(62, vec![], vec![], 0),
        ]);
        let ps = vec![
            instruction(98, vec![register(1, &[0])], vec![], 2 << 11),
            instruction(101, vec![register(2, &[0])], vec![], 0),
            instruction(54, vec![register(2, &[0]), register(1, &[0])], vec![], 0),
            instruction(62, vec![], vec![], 0),
        ];
        (
            Shader {
                stage: ShaderStage::Vertex,
                major: 5,
                minor: 0,
                instructions: vs,
            },
            Shader {
                stage: ShaderStage::Pixel,
                major: 5,
                minor: 0,
                instructions: ps,
            },
        )
    }

    fn raster_state() -> RasterState {
        RasterState {
            viewport: [0.0, 0.0, 4.0, 4.0, 0.0, 1.0],
            scissor: None,
            cull: CullMode::None,
            front_counter_clockwise: false,
            depth_compare: None,
            depth_write: false,
            blend: BlendState {
                enabled: false,
                write_mask: 15,
                alpha: AlphaBlend::OneZero,
            },
            sampler: SamplerState {
                filter: Filter::Point,
                address_u: AddressMode::Clamp,
                address_v: AddressMode::Clamp,
            },
        }
    }

    // A quad's diagonal passes through four sample centers. Independent
    // arithmetic: every sample inside the scissor should blend exactly once.
    const QUAD: [[f32; 4]; 6] = [
        [-1.0, 1.0, 0.25, 1.0],
        [1.0, 1.0, 0.25, 1.0],
        [-1.0, -1.0, 0.25, 1.0],
        [1.0, 1.0, 0.25, 1.0],
        [1.0, -1.0, 0.25, 1.0],
        [-1.0, -1.0, 0.25, 1.0],
    ];

    #[test]
    fn triangle_list_scissor_blend_and_cull() {
        let (vs, ps) = shaders(false);
        let color = [0, 64, 255, 255].repeat(16);
        let aux = [[1.0, 0.0, 0.0, 0.5]; 6];
        let mut state = raster_state();
        state.scissor = Some([1, 1, 3, 3]);
        state.blend = BlendState {
            enabled: true,
            write_mask: 0b1101,
            alpha: AlphaBlend::OneZero,
        };
        let inputs = RasterInputs {
            vertices: &QUAD,
            auxiliary: &aux,
            vertex_cbv: &[],
            extent: [4, 4],
            color: &color,
            depth: None,
            texture: None,
        };
        let result = render_bound(&vs, &ps, &inputs, &state).unwrap();
        for y in 0..4 {
            for x in 0..4 {
                let expected = if (1..3).contains(&x) && (1..3).contains(&y) {
                    [128, 64, 128, 128]
                } else {
                    [0, 64, 255, 255]
                };
                assert_eq!(
                    &result.color[(y * 4 + x) * 4..(y * 4 + x + 1) * 4],
                    &expected
                );
            }
        }
        state.cull = CullMode::Back;
        assert_eq!(
            render_bound(&vs, &ps, &inputs, &state).unwrap().color,
            result.color
        );
        state.front_counter_clockwise = true;
        assert_eq!(
            render_bound(&vs, &ps, &inputs, &state).unwrap().color,
            color
        );
    }

    #[test]
    fn multiple_render_targets_independent_blending_and_visibility() {
        let (vs, mut ps) = shaders(false);
        ps.instructions
            .insert(2, instruction(101, vec![register(2, &[1])], vec![], 0));
        let mut blue = register(4, &[]);
        blue.immediate = [0.0f32, 0.0, 1.0, 0.5].map(f32::to_bits).to_vec();
        ps.instructions
            .insert(4, instruction(54, vec![register(2, &[1]), blue], vec![], 0));
        let initial = [0, 64, 0, 255].repeat(16);
        let auxiliary = [[1.0, 0.0, 0.0, 1.0]; 6];
        let inputs = RasterInputs {
            vertices: &QUAD,
            auxiliary: &auxiliary,
            vertex_cbv: &[],
            extent: [4, 4],
            color: &initial,
            depth: None,
            texture: None,
        };
        let state = raster_state();
        let blend = BlendState {
            enabled: true,
            write_mask: 0b1101,
            alpha: AlphaBlend::OneZero,
        };
        let result = render_bound_mrt(&vs, &ps, &inputs, &state, &[&initial], &[blend]).unwrap();
        assert_eq!(
            result.colors,
            vec![[255, 0, 0, 255].repeat(16), [0, 64, 128, 128].repeat(16)]
        );
        assert_eq!(result.visible_fragments, 16);
        assert_eq!(
            result.reference_statistics,
            Some(RasterStatistics {
                vertex_invocations: 6,
                clipper_invocations: 2,
                clipper_primitives: 2,
                pixel_invocations: 16
            })
        );
        assert!(render_bound(&vs, &ps, &inputs, &state).is_err());
        assert!(
            crate::msl::graphics_msl_bound(&vs, &ps)
                .unwrap()
                .contains("[[color(1)]]")
        );
        assert!(crate::msl::graphics_msl(&vs, &ps).is_err());
    }

    #[test]
    fn stencil_masks_face_and_depth_operations() {
        let (vs, ps) = shaders(false);
        let initial = [0; 64];
        let auxiliary = [[1.0, 0.0, 0.0, 1.0]; 6];
        // Three outcomes across the first row: stencil fail, depth fail, pass.
        // Read only low stencil nibble; write only that nibble.
        let depth = [0xa280_0000, 0xb300_0000, 0xc380_0000, 0xd380_0000].repeat(4);
        let mut state = raster_state();
        state.depth_compare = Some(Compare::Less);
        state.depth_write = true;
        let stencil = StencilState {
            reference: 0x03,
            read_mask: 0x0f,
            write_mask: 0x0f,
            front: StencilFace {
                compare: Compare::Equal,
                fail: StencilOp::Replace,
                depth_fail: StencilOp::Increment,
                pass: StencilOp::Invert,
            },
            back: StencilFace {
                compare: Compare::Never,
                fail: StencilOp::Zero,
                depth_fail: StencilOp::Keep,
                pass: StencilOp::Keep,
            },
        };
        let inputs = RasterInputs {
            vertices: &QUAD,
            auxiliary: &auxiliary,
            vertex_cbv: &[],
            extent: [4, 4],
            color: &initial,
            depth: Some(DepthAttachment {
                format: DepthFormat::D24UnormS8,
                words: &depth,
            }),
            texture: None,
        };
        let result =
            render_bound_mrt_stencil(&vs, &ps, &inputs, &state, &[], &[], Some(stencil)).unwrap();
        assert_eq!(
            result.depth.unwrap(),
            [0xa380_0000, 0xb400_0000, 0xcc40_0000, 0xdc40_0000].repeat(4)
        );
        assert_eq!(result.visible_fragments, 8);
        assert_eq!(
            result.colors[0],
            [0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255].repeat(4)
        );

        state.front_counter_clockwise = true;
        let result =
            render_bound_mrt_stencil(&vs, &ps, &inputs, &state, &[], &[], Some(stencil)).unwrap();
        assert_eq!(
            result.depth.unwrap(),
            [0xa080_0000, 0xb000_0000, 0xc080_0000, 0xd080_0000].repeat(4)
        );
        assert_eq!(result.visible_fragments, 0);
        assert_eq!(result.colors[0], initial);
    }

    #[test]
    fn constant_interpolation_uses_first_vertex_for_each_triangle() {
        let (vs, mut ps) = shaders(false);
        ps.instructions[0].controls = 1 << 11;
        let initial = [0; 64];
        let auxiliary = [
            [1.0, 0.0, 0.0, 1.0],
            [0.0; 4],
            [0.0; 4],
            [0.0, 1.0, 0.0, 1.0],
            [0.0; 4],
            [0.0; 4],
        ];
        let inputs = RasterInputs {
            vertices: &QUAD,
            auxiliary: &auxiliary,
            vertex_cbv: &[],
            extent: [4, 4],
            color: &initial,
            depth: None,
            texture: None,
        };
        let actual = render_bound(&vs, &ps, &inputs, &raster_state())
            .unwrap()
            .color;
        assert!(
            actual
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [255, 0, 0, 255] || *p == [0, 255, 0, 255])
        );
        // The first triangle excludes its diagonal bottom-right edge:
        // sample centers satisfy x + y < 3, hence 3 + 2 + 1 = 6.
        assert_eq!(
            actual
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| **p == [255, 0, 0, 255])
                .count(),
            6
        );
        assert!(
            crate::msl::graphics_msl_bound(&vs, &ps)
                .unwrap()
                .contains("[[flat]]")
        );
    }

    #[test]
    fn shader_depth_clamps_to_viewport_before_comparison() {
        let (vs, mut ps) = shaders(false);
        let mut output = register(12, &[]);
        output.components = ComponentSelection::Scalar;
        let mut value = register(4, &[]);
        value.components = ComponentSelection::Scalar;
        value.immediate = vec![0.9f32.to_bits()];
        ps.instructions = vec![
            instruction(101, vec![output.clone()], vec![], 0),
            instruction(54, vec![output, value], vec![], 0),
            instruction(62, vec![], vec![], 0),
        ];
        let auxiliary = [[0.0; 4]; 6];
        let depth = [0.5f32.to_bits(); 16];
        let mut state = raster_state();
        state.viewport[4..].copy_from_slice(&[0.2, 0.6]);
        state.depth_write = true;
        let inputs = RasterInputs {
            vertices: &QUAD,
            auxiliary: &auxiliary,
            vertex_cbv: &[],
            extent: [4, 4],
            color: &[],
            depth: Some(DepthAttachment {
                format: DepthFormat::D32Float,
                words: &depth,
            }),
            texture: None,
        };
        for (shader_depth, compare, expected, visible) in [
            (0.9f32, Compare::Always, 0.6f32, 16),
            (-0.1, Compare::Less, 0.2, 16),
            (0.9, Compare::Less, 0.5, 0),
        ] {
            ps.instructions[1].operands[1].immediate[0] = shader_depth.to_bits();
            state.depth_compare = Some(compare);
            let result = render_bound_mrt(&vs, &ps, &inputs, &state, &[], &[]).unwrap();
            assert_eq!(result.depth, Some(vec![expected.to_bits(); 16]));
            assert_eq!(result.visible_fragments, visible);
        }
        ps.instructions[1].operands[1].immediate[0] = f32::NAN.to_bits();
        assert!(render_bound_mrt(&vs, &ps, &inputs, &state, &[], &[]).is_err());
    }

    #[test]
    fn depth_conversion_and_separate_vertex_cbv() {
        let (vs, ps) = shaders(true);
        let color = [0, 0, 0, 255].repeat(16);
        let aux = [[1.0, 0.0, 0.0, 1.0]; 6];
        // o1 reads vector three, not v1. The visible output is pure green.
        let cbv = [
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            1.0f32.to_bits(),
            0,
            1.0f32.to_bits(),
        ];
        let mut state = raster_state();
        state.depth_compare = Some(Compare::Less);
        state.depth_write = true;
        for (format, old_depth, new_depth) in [
            (DepthFormat::D32Float, 0.5f32.to_bits(), 0.25f32.to_bits()),
            (DepthFormat::D24UnormS8, 0xab80_0000, 0xab40_0000),
        ] {
            let depth = [old_depth; 16];
            let inputs = RasterInputs {
                vertices: &QUAD,
                auxiliary: &aux,
                vertex_cbv: &cbv,
                extent: [4, 4],
                color: &color,
                depth: Some(DepthAttachment {
                    format,
                    words: &depth,
                }),
                texture: None,
            };
            let actual = render_bound(&vs, &ps, &inputs, &state).unwrap();
            assert_eq!(actual.color, [0, 255, 0, 255].repeat(16));
            assert_eq!(actual.depth, Some(vec![new_depth; 16]));
            let depth = [new_depth; 16];
            let inputs = RasterInputs {
                depth: Some(DepthAttachment {
                    format,
                    words: &depth,
                }),
                ..inputs
            };
            let actual = render_bound(&vs, &ps, &inputs, &state).unwrap();
            assert_eq!(actual.color, color);
            assert_eq!(actual.depth, Some(depth.to_vec()));
        }
        assert!(validate_graphics_stage(&vs).is_ok());
        let msl = crate::msl::graphics_msl_bound(&vs, &ps).unwrap();
        assert!(msl.contains("cb [[buffer(2)]]"));
        assert!(crate::msl::graphics_msl(&vs, &ps).is_err());
    }

    #[test]
    fn linear_and_point_wrap_and_clamp() {
        let texture = Texture {
            width: 2,
            height: 2,
            rgba8: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        };
        let state = SamplerState {
            filter: Filter::Point,
            address_u: AddressMode::Wrap,
            address_v: AddressMode::Clamp,
        };
        let sample = |u: f32, v: f32, state| {
            sample_bound(&texture, [u.to_bits(), v.to_bits(), 0, 0], state)
                .unwrap()
                .map(f32::from_bits)
        };
        assert_eq!(sample(-0.25, 0.25, state), [0.0, 1.0, 0.0, 1.0]);
        let state = SamplerState {
            filter: Filter::Linear,
            ..state
        };
        assert_eq!(sample(0.0, 0.25, state), [0.5, 0.5, 0.0, 1.0]);
        assert_eq!(sample(0.5, 0.5, state), [0.5, 0.5, 0.5, 1.0]);
        let state = SamplerState {
            address_u: AddressMode::Clamp,
            ..state
        };
        assert_eq!(sample(-0.25, 0.25, state), [1.0, 0.0, 0.0, 1.0]);
    }
}
