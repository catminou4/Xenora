// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded CPU reference for single-sample Direct3D 9 triangles.
//! Public specification: https://learn.microsoft.com/en-us/windows/win32/direct3d9/rasterization-rules

use crate::bytecode::{RegisterKind, Shader, Stage as ShaderStage, Usage};
use crate::interp::{Constants, Inputs, Outputs, Sample, Vec4, run_quad};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RasterError(pub String);
impl fmt::Display for RasterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for RasterError {}
fn error(message: &str) -> RasterError {
    RasterError(message.to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorFormat {
    Rgba8Unorm,
    R32Float,
    Rgba16Float,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthFormat {
    D24S8,
    D32Float,
}
#[derive(Clone, Debug)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub colors: Vec<Vec<Vec4>>,
    pub color_formats: Vec<ColorFormat>,
    pub depth: Vec<f32>,
    pub stencil: Vec<u8>,
    pub depth_format: DepthFormat,
    pub samples_passed: u64,
}
impl Framebuffer {
    pub fn new(width: u32, height: u32, targets: usize) -> Result<Self, RasterError> {
        let pixels = pixel_count(width, height)?;
        if !(1..=4).contains(&targets) {
            return Err(error("invalid target count"));
        }
        Ok(Self {
            width,
            height,
            colors: vec![vec![[0.; 4]; pixels]; targets],
            color_formats: vec![ColorFormat::Rgba8Unorm; targets],
            depth: vec![1.; pixels],
            stencil: vec![0; pixels],
            depth_format: DepthFormat::D24S8,
            samples_passed: 0,
        })
    }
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
    pub fn passes<T: PartialOrd>(self, a: T, b: T) -> bool {
        match self {
            Self::Never => false,
            Self::Less => a < b,
            Self::Equal => a == b,
            Self::LessEqual => a <= b,
            Self::Greater => a > b,
            Self::NotEqual => a != b,
            Self::GreaterEqual => a >= b,
            Self::Always => true,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cull {
    None,
    Clockwise,
    CounterClockwise,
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
#[derive(Clone, Copy, Debug)]
pub struct StencilFace {
    pub func: Compare,
    pub fail: StencilOp,
    pub depth_fail: StencilOp,
    pub pass: StencilOp,
}
impl Default for StencilFace {
    fn default() -> Self {
        Self {
            func: Compare::Always,
            fail: StencilOp::Keep,
            depth_fail: StencilOp::Keep,
            pass: StencilOp::Keep,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Stencil {
    pub reference: u8,
    pub read_mask: u8,
    pub write_mask: u8,
    pub front: StencilFace,
    pub back: StencilFace,
}
impl Default for Stencil {
    fn default() -> Self {
        Self {
            reference: 0,
            read_mask: 255,
            write_mask: 255,
            front: StencilFace::default(),
            back: StencilFace::default(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendFactor {
    Zero,
    One,
    SrcColor,
    InvSrcColor,
    SrcAlpha,
    InvSrcAlpha,
    DstAlpha,
    InvDstAlpha,
    DstColor,
    InvDstColor,
    SrcAlphaSaturate,
    Factor,
    InvFactor,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendOp {
    Add,
    Subtract,
    ReverseSubtract,
    Min,
    Max,
}
#[derive(Clone, Copy, Debug)]
pub struct BlendChannel {
    pub src: BlendFactor,
    pub dst: BlendFactor,
    pub op: BlendOp,
}
#[derive(Clone, Copy, Debug)]
pub struct Blend {
    pub color: BlendChannel,
    pub alpha: Option<BlendChannel>,
    pub factor: Vec4,
}
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub min_depth: f32,
    pub max_depth: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct RasterState {
    pub viewport: Viewport,
    pub scissor: Option<Rect>,
    pub cull: Cull,
    pub depth_enable: bool,
    pub depth_write: bool,
    pub depth_func: Compare,
    pub depth_bias: f32,
    pub slope_scaled_depth_bias: f32,
    pub alpha_test: Option<(Compare, u8)>,
    pub stencil: Option<Stencil>,
    pub blend: Option<Blend>,
    pub color_write: [u8; 4],
}
impl RasterState {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            viewport: Viewport {
                x: 0,
                y: 0,
                width,
                height,
                min_depth: 0.,
                max_depth: 1.,
            },
            scissor: None,
            cull: Cull::CounterClockwise,
            depth_enable: true,
            depth_write: true,
            depth_func: Compare::LessEqual,
            depth_bias: 0.,
            slope_scaled_depth_bias: 0.,
            alpha_test: None,
            stencil: None,
            blend: None,
            color_write: [15; 4],
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Address {
    Wrap,
    Clamp,
    Mirror,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    None,
    Point,
    Linear,
}
#[derive(Clone, Copy, Debug)]
pub struct Sampler {
    pub address_u: Address,
    pub address_v: Address,
    pub min: Filter,
    pub mag: Filter,
    pub mip: Filter,
}
impl Default for Sampler {
    fn default() -> Self {
        Self {
            address_u: Address::Wrap,
            address_v: Address::Wrap,
            min: Filter::Point,
            mag: Filter::Point,
            mip: Filter::None,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Mip {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Vec4>,
}
#[derive(Clone, Debug)]
pub enum Texture {
    D2(Vec<Mip>),
    Cube([Vec<Mip>; 6]),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topology {
    TriangleList,
    TriangleStrip,
    TriangleFan,
}
/// Unmodified guest stream bytes and validated native vertex declaration.
/// CPU expansion of the same data is kept in Draw for independent comparison.
#[derive(Clone, Debug)]
pub struct OwnedVertexStream {
    pub bytes: Vec<u8>,
    pub offset: usize,
    pub stride: usize,
    pub instance_step: Option<usize>,
}
#[derive(Clone, Debug)]
pub struct Geometry {
    pub elements: Vec<VertexElement>,
    pub streams: Vec<OwnedVertexStream>,
    pub indices: Vec<u32>,
    pub instances: usize,
    pub index_width: u8,
}
#[derive(Clone, Debug)]
pub struct Draw {
    pub geometry: Option<Geometry>,
    pub vertices: Vec<Inputs>,
    pub indices: Vec<u32>,
    pub topology: Topology,
    pub vertex: Shader,
    pub pixel: Shader,
    pub vertex_constants: Constants,
    pub pixel_constants: Constants,
    pub textures: Vec<Option<Texture>>,
    pub samplers: Vec<Sampler>,
    pub vertex_textures: Vec<Option<Texture>>,
    pub vertex_samplers: Vec<Sampler>,
    pub state: RasterState,
}
#[derive(Clone, Debug)]
pub struct Scene {
    pub framebuffer: Framebuffer,
    pub draw: Draw,
}

const MAX_PIXELS: usize = 2048 * 2048;
const MAX_VERTICES: usize = 16384;
const MAX_INDICES: usize = 65536;
fn pixel_count(width: u32, height: u32) -> Result<usize, RasterError> {
    let count = u64::from(width) * u64::from(height);
    if count == 0 || count > MAX_PIXELS as u64 || width > 2048 || height > 2048 {
        return Err(error("invalid image extent"));
    }
    Ok(count as usize)
}
fn mip_chain_valid(levels: &[Mip]) -> bool {
    !levels.is_empty()
        && levels.len() <= 16
        && levels
            .iter()
            .all(|m| pixel_count(m.width, m.height) == Ok(m.pixels.len()))
        && levels.windows(2).all(|pair| {
            pair[1].width == (pair[0].width / 2).max(1)
                && pair[1].height == (pair[0].height / 2).max(1)
                && (pair[0].width > 1 || pair[0].height > 1)
        })
}
pub fn validate(scene: &Scene) -> Result<(), RasterError> {
    let f = &scene.framebuffer;
    let d = &scene.draw;
    let s = &d.state;
    let n = pixel_count(f.width, f.height)?;
    if !(1..=4).contains(&f.colors.len())
        || f.colors.len() != f.color_formats.len()
        || f.colors.iter().any(|x| x.len() != n)
        || f.depth.len() != n
        || f.stencil.len() != n
    {
        return Err(error("invalid framebuffer storage"));
    }
    if d.vertices.len() > MAX_VERTICES
        || d.indices.len() > MAX_INDICES
        || d.indices.iter().any(|&i| i as usize >= d.vertices.len())
    {
        return Err(error("draw indices outside bounded vertex storage"));
    }
    if let Some(geometry) = &d.geometry {
        if d.topology != Topology::TriangleList
            || !geometry.indices.len().is_multiple_of(3)
            || !matches!(geometry.index_width, 2 | 4)
            || geometry.index_width == 2
                && geometry
                    .indices
                    .iter()
                    .any(|&index| index > u32::from(u16::MAX))
            || geometry.streams.len() > 8
            || geometry
                .streams
                .iter()
                .try_fold(0usize, |total, stream| {
                    total.checked_add(stream.bytes.len())
                })
                .is_none_or(|n| n > 128 * 1024 * 1024)
        {
            return Err(error("invalid native vertex geometry"));
        }
        let streams: Vec<_> = geometry
            .streams
            .iter()
            .map(|stream| VertexStream {
                bytes: &stream.bytes,
                offset: stream.offset,
                stride: stream.stride,
                instance_step: stream.instance_step,
            })
            .collect();
        let (vertices, indices) = expand_inputs(
            &geometry.elements,
            &streams,
            &geometry.indices,
            geometry.instances,
        )?;
        if indices != d.indices
            || vertices.len() != d.vertices.len()
            || vertices.iter().zip(&d.vertices).any(|(a, b)| {
                a.inputs != b.inputs || a.texcoords != b.texcoords || a.misc != b.misc
            })
        {
            return Err(error("native geometry disagrees with CPU vertex expansion"));
        }
    }
    if d.vertex.stage != ShaderStage::Vertex || d.pixel.stage != ShaderStage::Pixel {
        return Err(error("shader stage mismatch"));
    }
    if d.topology == Topology::TriangleList && !d.indices.len().is_multiple_of(3) {
        return Err(error("incomplete triangle list"));
    }
    crate::bytecode::validate(&d.vertex).map_err(|err| RasterError(err.to_string()))?;
    crate::bytecode::validate(&d.pixel).map_err(|err| RasterError(err.to_string()))?;
    if d.vertex_constants.float.len() > 256 || d.pixel_constants.float.len() > 256 {
        return Err(error("shader constant limit"));
    }
    let v = s.viewport;
    if v.width == 0
        || v.height == 0
        || v.x.checked_add(v.width).is_none_or(|x| x > f.width)
        || v.y.checked_add(v.height).is_none_or(|y| y > f.height)
        || !(0.0..=1.0).contains(&v.min_depth)
        || !(v.min_depth..=1.).contains(&v.max_depth)
        || !s.depth_bias.is_finite()
        || !s.slope_scaled_depth_bias.is_finite()
    {
        return Err(error("invalid viewport or depth range"));
    }
    if s.scissor.is_some_and(|r| {
        r.left > r.right || r.top > r.bottom || r.right > f.width || r.bottom > f.height
    }) {
        return Err(error("invalid scissor"));
    }
    if s.stencil.is_some() && f.depth_format == DepthFormat::D32Float {
        return Err(error("stencil requires D24S8"));
    }
    for (shader, textures, samplers, limit) in [
        (&d.vertex, &d.vertex_textures, &d.vertex_samplers, 4usize),
        (&d.pixel, &d.textures, &d.samplers, 16usize),
    ] {
        if textures.len() > limit || samplers.len() > limit {
            return Err(error("too many textures or samplers"));
        }
        for declaration in &shader.declarations {
            let cube = match declaration.usage {
                Usage::Sampler2D => false,
                Usage::SamplerCube => true,
                Usage::SamplerVolume => return Err(error("volume texture unsupported")),
                _ => continue,
            };
            let slot = declaration.register.index as usize;
            if slot >= limit {
                return Err(error("sampler slot outside bound"));
            }
            if let Some(Some(texture)) = textures.get(slot)
                && matches!(texture, Texture::Cube(_)) != cube
            {
                return Err(error(
                    "bound texture dimension differs from shader declaration",
                ));
            }
        }
    }

    for t in d.textures.iter().chain(&d.vertex_textures).flatten() {
        let valid = match t {
            Texture::D2(m) => mip_chain_valid(m),
            Texture::Cube(faces) => {
                faces
                    .iter()
                    .all(|m| mip_chain_valid(m) && m[0].width == m[0].height)
                    && faces
                        .iter()
                        .all(|m| m.len() == faces[0].len() && m[0].width == faces[0][0].width)
            }
        };
        if !valid {
            return Err(error("invalid mip chain"));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexFormat {
    Float1,
    Float2,
    Float3,
    Float4,
    D3dColor,
    Ubyte4,
    Ubyte4N,
    Short2N,
    Short4N,
}
impl VertexFormat {
    pub fn size(self) -> usize {
        match self {
            Self::Float1 | Self::D3dColor | Self::Ubyte4 | Self::Ubyte4N | Self::Short2N => 4,
            Self::Float2 | Self::Short4N => 8,
            Self::Float3 => 12,
            Self::Float4 => 16,
        }
    }
    pub fn decode(self, bytes: &[u8]) -> Result<Vec4, RasterError> {
        let b = bytes
            .get(..self.size())
            .ok_or_else(|| error("truncated vertex element"))?;
        let mut value = [0., 0., 0., 1.];
        match self {
            Self::Float1 | Self::Float2 | Self::Float3 | Self::Float4 => {
                for (dst, word) in value.iter_mut().zip(b.as_chunks::<4>().0) {
                    *dst = f32::from_le_bytes(*word);
                }
            }
            Self::D3dColor => value = [b[2], b[1], b[0], b[3]].map(|x| x as f32 / 255.),
            Self::Ubyte4 => {
                value.copy_from_slice(&[b[0] as f32, b[1] as f32, b[2] as f32, b[3] as f32])
            }
            Self::Ubyte4N => value = [b[0], b[1], b[2], b[3]].map(|x| x as f32 / 255.),
            Self::Short2N | Self::Short4N => {
                for (dst, word) in value.iter_mut().zip(b.as_chunks::<2>().0) {
                    *dst = (i16::from_le_bytes(*word) as f32 / 32767.).max(-1.);
                }
            }
        }
        Ok(value)
    }
}
#[derive(Clone, Copy, Debug)]
pub struct VertexElement {
    pub stream: usize,
    pub offset: usize,
    pub format: VertexFormat,
    pub register: usize,
}
#[derive(Clone, Copy, Debug)]
pub struct VertexStream<'a> {
    pub bytes: &'a [u8],
    pub offset: usize,
    pub stride: usize,
    pub instance_step: Option<usize>,
}
pub fn expand_inputs(
    elements: &[VertexElement],
    streams: &[VertexStream<'_>],
    indices: &[u32],
    instances: usize,
) -> Result<(Vec<Inputs>, Vec<u32>), RasterError> {
    let count = indices
        .len()
        .checked_mul(instances)
        .filter(|&n| n <= MAX_VERTICES)
        .ok_or_else(|| error("too many expanded vertices"))?;
    if instances == 0 || instances > MAX_VERTICES || elements.len() > 16 || streams.len() > 8 {
        return Err(error("invalid input layout"));
    }
    let mut seen = [false; 16];
    for e in elements {
        let Some(stream) = streams.get(e.stream) else {
            return Err(error("invalid vertex stream"));
        };
        if e.register >= 16
            || seen[e.register]
            || stream.instance_step == Some(0)
            || e.offset
                .checked_add(e.format.size())
                .is_none_or(|n| n > stream.stride)
        {
            return Err(error("invalid vertex declaration"));
        }
        seen[e.register] = true;
    }
    let mut vertices = Vec::with_capacity(count);
    for instance in 0..instances {
        for &index in indices {
            let mut input = Inputs::default();
            for e in elements {
                let stream = streams[e.stream];
                let index = stream
                    .instance_step
                    .map_or(index as usize, |step| instance / step);
                let offset = index
                    .checked_mul(stream.stride)
                    .and_then(|x| x.checked_add(stream.offset))
                    .and_then(|x| x.checked_add(e.offset))
                    .ok_or_else(|| error("vertex address overflow"))?;
                input.inputs[e.register] = e.format.decode(
                    stream
                        .bytes
                        .get(offset..)
                        .ok_or_else(|| error("vertex address outside stream"))?,
                )?;
            }
            vertices.push(input);
        }
    }
    Ok((vertices, (0..count as u32).collect()))
}

/// IEEE 754 binary16 conversion with round-to-nearest, ties-to-even.
pub fn f32_to_half(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = (bits >> 23) & 255;
    let mant = bits & 0x7fffff;
    if exp == 255 {
        return sign | 0x7c00 | if mant == 0 { 0 } else { 0x0200 };
    }
    let e = exp as i32 - 127 + 15;
    if e >= 31 {
        return sign | 0x7c00;
    }
    if e < -10 {
        return sign;
    }
    let (base, shift) = if e <= 0 {
        (mant | 0x800000, 14 - e)
    } else {
        (mant | ((e as u32) << 23), 13)
    };
    let remainder = base & ((1 << shift) - 1);
    let midpoint = 1 << (shift - 1);
    let rounded = (base >> shift)
        + u32::from(remainder > midpoint || remainder == midpoint && (base >> shift) & 1 != 0);
    sign | rounded as u16
}
pub fn half_to_f32(value: u16) -> f32 {
    let sign = ((value & 0x8000) as u32) << 16;
    let e = (value >> 10) & 31;
    let m = (value & 1023) as u32;
    if e == 0 {
        let x = (m as f32) * 2f32.powi(-24);
        return if sign != 0 { -x } else { x };
    }
    let exp = if e == 31 { 255 } else { u32::from(e) + 112 };
    f32::from_bits(sign | (exp << 23) | (m << 13))
}
fn quantize_color(format: ColorFormat, value: Vec4) -> Vec4 {
    match format {
        ColorFormat::Rgba8Unorm => value.map(|v| (v.clamp(0., 1.) * 255.).round_ties_even() / 255.),
        ColorFormat::R32Float => [value[0], 0., 0., 1.],
        ColorFormat::Rgba16Float => value.map(|v| half_to_f32(f32_to_half(v))),
    }
}
fn quantize_depth(format: DepthFormat, value: f32) -> f32 {
    let value = value.clamp(0., 1.);
    match format {
        DepthFormat::D32Float => value,
        DepthFormat::D24S8 => (f64::from(value) * 16777215.).round_ties_even() as f32 / 16777215.,
    }
}
fn addressed(i: i64, n: u32, mode: Address) -> usize {
    let n = i64::from(n);
    (match mode {
        Address::Clamp => i.clamp(0, n - 1),
        Address::Wrap => i.rem_euclid(n),
        Address::Mirror => {
            let j = i.rem_euclid(2 * n);
            if j >= n { 2 * n - 1 - j } else { j }
        }
    }) as usize
}
fn mix(a: Vec4, b: Vec4, t: f32) -> Vec4 {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}
fn sample_level(m: &Mip, s: Sampler, uv: [f32; 2], filter: Filter) -> Vec4 {
    let coord = |u: f32, addr: Address| match addr {
        Address::Clamp => u.clamp(0., 1.),
        Address::Wrap => u.rem_euclid(1.),
        Address::Mirror => u.rem_euclid(2.),
    };
    let x = coord(uv[0], s.address_u) * m.width as f32;
    let y = coord(uv[1], s.address_v) * m.height as f32;
    let fetch = |x: i64, y: i64| {
        m.pixels[addressed(y, m.height, s.address_v) * m.width as usize
            + addressed(x, m.width, s.address_u)]
    };
    if filter != Filter::Linear {
        return fetch(x.floor() as i64, y.floor() as i64);
    }
    let x = x - 0.5;
    let y = y - 0.5;
    let i = x.floor();
    let j = y.floor();
    mix(
        mix(
            fetch(i as i64, j as i64),
            fetch(i as i64 + 1, j as i64),
            x - i,
        ),
        mix(
            fetch(i as i64, j as i64 + 1),
            fetch(i as i64 + 1, j as i64 + 1),
            x - i,
        ),
        y - j,
    )
}
// Face order: +X, -X, +Y, -Y, +Z, -Z. The third projected
// component is the signed dominant coordinate, which is positive on its face.
fn cube_components(face: usize, value: Vec4) -> [f64; 3] {
    let [x, y, z, _] = value.map(f64::from);
    match face {
        0 => [-z, -y, x],
        1 => [z, -y, -x],
        2 => [x, z, y],
        3 => [x, -z, -y],
        4 => [x, -y, z],
        _ => [-x, -y, -z],
    }
}
fn cube_face(v: Vec4) -> usize {
    let [x, y, z, _] = v;
    let [ax, ay, az] = [x.abs(), y.abs(), z.abs()];
    if ax >= ay && ax >= az {
        usize::from(x < 0.)
    } else if ay >= az {
        2 + usize::from(y < 0.)
    } else {
        4 + usize::from(z < 0.)
    }
}
fn cube_projection(request: Sample) -> (usize, [f32; 2], Option<[[f64; 2]; 2]>) {
    let face = cube_face(request.coords);
    let [a, b, m] = cube_components(face, request.coords);
    if m == 0. {
        return (face, [0.5, 0.5], None);
    }
    let uv = [((a / m + 1.) * 0.5) as f32, ((b / m + 1.) * 0.5) as f32];
    // Differentiate the ratios a/m and b/m on the dominant face.
    // Radial changes to an unnormalized direction do not change its lookup.
    // At face boundaries, the differential stays on the selected face.
    // Cross-face bilinear footprints and hardware seam LOD rules are unverified.
    let gradients = request.gradients.map(|g| {
        g.map(|d| {
            let [da, db, dm] = cube_components(face, d);
            [(da - a / m * dm) / (2. * m), (db - b / m * dm) / (2. * m)]
        })
    });
    (face, uv, gradients)
}
/// Samples a validated logical texture with explicit or differential level of detail.
pub fn sample_texture(texture: &Texture, mut state: Sampler, request: Sample) -> Vec4 {
    let (levels, uv, gradients) = match texture {
        Texture::D2(m) => (
            m,
            [request.coords[0], request.coords[1]],
            request
                .gradients
                .map(|g| g.map(|d| [f64::from(d[0]), f64::from(d[1])])),
        ),
        Texture::Cube(faces) => {
            let (face, uv, gradients) = cube_projection(request);
            state.address_u = Address::Clamp;
            state.address_v = Address::Clamp;
            (&faces[face], uv, gradients)
        }
    };
    if !mip_chain_valid(levels) || uv.iter().any(|x| !x.is_finite()) {
        return [0.; 4];
    }
    let lod = request.lod.unwrap_or_else(|| {
        gradients.map_or(0., |g| {
            let rho = g.map(|d| {
                (d[0] * f64::from(levels[0].width)).hypot(d[1] * f64::from(levels[0].height))
            });
            rho[0].max(rho[1]).log2() as f32
        }) + request.bias
    });
    let filter = if lod <= 0. { state.mag } else { state.min };
    let lod = if lod.is_nan() {
        0.
    } else {
        lod.clamp(0., (levels.len() - 1) as f32)
    };
    match state.mip {
        Filter::None => sample_level(&levels[0], state, uv, filter),
        Filter::Point => sample_level(&levels[lod.round() as usize], state, uv, filter),
        Filter::Linear => {
            let lower = lod.floor() as usize;
            let upper = (lower + 1).min(levels.len() - 1);
            mix(
                sample_level(&levels[lower], state, uv, filter),
                sample_level(&levels[upper], state, uv, filter),
                lod.fract(),
            )
        }
    }
}
fn sample_draw(draw: &Draw, req: Sample, vertex: bool) -> Vec4 {
    let (textures, samplers) = if vertex {
        (&draw.vertex_textures, &draw.vertex_samplers)
    } else {
        (&draw.textures, &draw.samplers)
    };
    textures
        .get(req.sampler)
        .and_then(Option::as_ref)
        .map_or([0., 0., 0., 1.], |texture| {
            sample_texture(
                texture,
                samplers.get(req.sampler).copied().unwrap_or_default(),
                req,
            )
        })
}
fn triangle_indices(d: &Draw) -> Vec<[u32; 3]> {
    match d.topology {
        Topology::TriangleList => d.indices.as_chunks::<3>().0.to_vec(),
        Topology::TriangleStrip => d
            .indices
            .windows(3)
            .enumerate()
            .map(|(i, c)| {
                if i % 2 == 0 {
                    [c[0], c[1], c[2]]
                } else {
                    [c[1], c[0], c[2]]
                }
            })
            .collect(),
        Topology::TriangleFan => d
            .indices
            .get(1..)
            .unwrap_or_default()
            .windows(2)
            .map(|c| [d.indices[0], c[0], c[1]])
            .collect(),
    }
}
#[derive(Clone, Copy)]
struct ClipVertex {
    position: Vec4,
    inputs: [Vec4; 16],
    texcoords: [Vec4; 8],
}
fn clip_triangle(triangle: [ClipVertex; 3]) -> Vec<ClipVertex> {
    let mut polygon = triangle.to_vec();
    for plane in 0..6 {
        let dist = |v: ClipVertex| {
            let [x, y, z, w] = v.position;
            [w + x, w - x, w + y, w - y, z, w - z][plane]
        };
        let Some(mut previous) = polygon.last().copied() else {
            break;
        };
        let mut result = Vec::with_capacity(polygon.len() + 1);
        for &current in &polygon {
            let a = dist(previous);
            let b = dist(current);
            if (a >= 0.) != (b >= 0.) {
                let t = a / (a - b);
                result.push(ClipVertex {
                    position: mix(previous.position, current.position, t),
                    inputs: std::array::from_fn(|i| mix(previous.inputs[i], current.inputs[i], t)),
                    texcoords: std::array::from_fn(|i| {
                        mix(previous.texcoords[i], current.texcoords[i], t)
                    }),
                });
            }
            if b >= 0. {
                result.push(current);
            }
            previous = current;
        }
        polygon = result;
    }
    polygon
}
fn varying(draw: &Draw, out: &Outputs, usage: Usage, index: u8) -> Vec4 {
    if draw.vertex.major >= 3 {
        return draw
            .vertex
            .declarations
            .iter()
            .find(|v| {
                v.register.kind == RegisterKind::Output && v.usage == usage && v.index == index
            })
            .and_then(|v| out.registers.get(v.register.index as usize))
            .copied()
            .unwrap_or([0.; 4]);
    }
    match usage {
        Usage::Color => out.colors.get(index as usize).copied().unwrap_or([0.; 4]),
        Usage::TexCoord => out
            .registers
            .get(index as usize)
            .copied()
            .unwrap_or([0.; 4]),
        Usage::Position => out.position,
        _ => [0.; 4],
    }
}
fn clip_vertex(draw: &Draw, out: &Outputs) -> ClipVertex {
    let mut vertex = ClipVertex {
        position: out.position,
        inputs: [[0.; 4]; 16],
        texcoords: [[0.; 4]; 8],
    };
    if draw.pixel.major >= 3 {
        for d in &draw.pixel.declarations {
            if d.register.kind == RegisterKind::Input
                && let Some(v) = vertex.inputs.get_mut(d.register.index as usize)
            {
                *v = varying(draw, out, d.usage, d.index);
            }
        }
    } else {
        for (i, v) in vertex.inputs[..2].iter_mut().enumerate() {
            *v = varying(draw, out, Usage::Color, i as u8);
        }
        for (i, v) in vertex.texcoords.iter_mut().enumerate() {
            *v = varying(draw, out, Usage::TexCoord, i as u8);
        }
    }
    vertex
}
fn stencil_update(current: u8, stencil: Stencil, op: StencilOp) -> u8 {
    let new = match op {
        StencilOp::Keep => current,
        StencilOp::Zero => 0,
        StencilOp::Replace => stencil.reference,
        StencilOp::IncrementSaturate => current.saturating_add(1),
        StencilOp::DecrementSaturate => current.saturating_sub(1),
        StencilOp::Invert => !current,
        StencilOp::Increment => current.wrapping_add(1),
        StencilOp::Decrement => current.wrapping_sub(1),
    };
    (current & !stencil.write_mask) | (new & stencil.write_mask)
}
fn blend_factor(f: BlendFactor, src: Vec4, dst: Vec4, constant: Vec4) -> Vec4 {
    match f {
        BlendFactor::Zero => [0.; 4],
        BlendFactor::One => [1.; 4],
        BlendFactor::SrcColor => src,
        BlendFactor::InvSrcColor => src.map(|x| 1. - x),
        BlendFactor::DstColor => dst,
        BlendFactor::InvDstColor => dst.map(|x| 1. - x),
        BlendFactor::SrcAlpha => [src[3]; 4],
        BlendFactor::InvSrcAlpha => [1. - src[3]; 4],
        BlendFactor::DstAlpha => [dst[3]; 4],
        BlendFactor::InvDstAlpha => [1. - dst[3]; 4],
        BlendFactor::SrcAlphaSaturate => [
            src[3].min(1. - dst[3]),
            src[3].min(1. - dst[3]),
            src[3].min(1. - dst[3]),
            1.,
        ],
        BlendFactor::Factor => constant,
        BlendFactor::InvFactor => constant.map(|x| 1. - x),
    }
}
fn blend(src: Vec4, dst: Vec4, state: Blend) -> Vec4 {
    std::array::from_fn(|i| {
        let channel = if i == 3 {
            state.alpha.unwrap_or(state.color)
        } else {
            state.color
        };
        let a = src[i] * blend_factor(channel.src, src, dst, state.factor)[i];
        let b = dst[i] * blend_factor(channel.dst, src, dst, state.factor)[i];
        match channel.op {
            BlendOp::Add => a + b,
            BlendOp::Subtract => a - b,
            BlendOp::ReverseSubtract => b - a,
            BlendOp::Min => src[i].min(dst[i]),
            BlendOp::Max => src[i].max(dst[i]),
        }
    })
}

#[derive(Clone, Copy)]
struct ScreenVertex {
    xy: [f64; 2],
    z: f64,
    inv_w: f64,
    clip: ClipVertex,
}
fn edge(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}
fn top_left(a: [f64; 2], b: [f64; 2]) -> bool {
    b[1] < a[1] || (b[1] == a[1] && b[0] > a[0])
}
fn raster_triangle(
    f: &mut Framebuffer,
    d: &Draw,
    triangle: [ClipVertex; 3],
    work: &mut usize,
) -> Result<(), RasterError> {
    if triangle.iter().any(|v| v.position[3] <= 0.) {
        return Ok(());
    }
    let vp = d.state.viewport;
    let mut written_targets = [false; 4];
    if d.pixel.major == 1 {
        written_targets[0] = true;
    } else {
        for instruction in &d.pixel.instructions {
            if let Some(dest) = instruction.dst
                && dest.register.kind == RegisterKind::ColorOut
                && let Some(written) = written_targets.get_mut(dest.register.index as usize)
            {
                *written = true;
            }
        }
    }
    let mut v = triangle.map(|clip| {
        let [x, y, z, w] = clip.position.map(f64::from);
        let screen_x = vp.x as f64 + (x / w + 1.) * vp.width as f64 * 0.5;
        let screen_y = vp.y as f64 + (1. - y / w) * vp.height as f64 * 0.5;
        ScreenVertex {
            xy: [screen_x, screen_y].map(|v| (v * 256.).round() / 256.),
            z: f64::from(vp.min_depth) + z / w * f64::from(vp.max_depth - vp.min_depth),
            inv_w: 1. / w,
            clip,
        }
    });
    let mut area = edge(v[0].xy, v[1].xy, v[2].xy);
    if area == 0. {
        return Ok(());
    }
    let clockwise = area > 0.;
    if (clockwise && d.state.cull == Cull::Clockwise)
        || (!clockwise && d.state.cull == Cull::CounterClockwise)
    {
        return Ok(());
    }
    if !clockwise {
        v.swap(1, 2);
        area = -area;
    }
    let tl = [
        top_left(v[1].xy, v[2].xy),
        top_left(v[2].xy, v[0].xy),
        top_left(v[0].xy, v[1].xy),
    ];
    let bounds = d.state.scissor.unwrap_or(Rect {
        left: 0,
        top: 0,
        right: f.width,
        bottom: f.height,
    });
    let lower = |axis: usize| {
        v.iter()
            .map(|v| v.xy[axis])
            .fold(f64::INFINITY, f64::min)
            .ceil() as u32
    };
    let upper = |axis: usize| {
        v.iter()
            .map(|v| v.xy[axis])
            .fold(f64::NEG_INFINITY, f64::max)
            .floor() as u32
    };
    let x0 = lower(0).max(bounds.left).max(vp.x);
    let y0 = lower(1).max(bounds.top).max(vp.y);
    let x1 = upper(0)
        .saturating_add(1)
        .min(bounds.right)
        .min(vp.x + vp.width);
    let y1 = upper(1)
        .saturating_add(1)
        .min(bounds.bottom)
        .min(vp.y + vp.height);
    if x0 >= x1 || y0 >= y1 {
        return Ok(());
    }
    let weights = |p: [f64; 2]| {
        [
            edge(v[1].xy, v[2].xy, p),
            edge(v[2].xy, v[0].xy, p),
            edge(v[0].xy, v[1].xy, p),
        ]
        .map(|x| x / area)
    };
    let z_at = |p| weights(p).iter().zip(v).map(|(b, v)| b * v.z).sum::<f64>();
    let dzdx = z_at([1., 0.]) - z_at([0., 0.]);
    let dzdy = z_at([0., 1.]) - z_at([0., 0.]);
    let bias = f64::from(d.state.depth_bias)
        + f64::from(d.state.slope_scaled_depth_bias) * dzdx.abs().max(dzdy.abs());
    let input_at = |p: [f64; 2]| {
        let b = weights(p);
        let w = std::array::from_fn::<_, 3, _>(|i| b[i] * v[i].inv_w);
        let sum = w.iter().sum::<f64>();
        let interpolate = |values: [Vec4; 3]| {
            std::array::from_fn(|i| {
                (w.iter()
                    .zip(values)
                    .map(|(w, x)| w * f64::from(x[i]))
                    .sum::<f64>()
                    / sum) as f32
            })
        };
        let mut input = Inputs::default();
        for i in 0..16 {
            input.inputs[i] = interpolate(v.map(|x| x.clip.inputs[i]));
        }
        for i in 0..8 {
            input.texcoords[i] = interpolate(v.map(|x| x.clip.texcoords[i]));
        }
        input.misc[0] = [p[0] as f32, p[1] as f32, z_at(p) as f32, sum as f32];
        input.misc[1] = [if clockwise { 1. } else { -1. }; 4];
        input
    };
    for y in (y0 & !1..y1).step_by(2) {
        for x in (x0 & !1..x1).step_by(2) {
            let positions =
                std::array::from_fn::<_, 4, _>(|i| [x + (i as u32 & 1), y + (i as u32 >> 1)]);
            let active = positions.map(|[px, py]| {
                if px < x0 || px >= x1 || py < y0 || py >= y1 {
                    return false;
                }
                let e = weights([px as f64, py as f64]);
                (0..3).all(|i| e[i] > 0. || e[i] == 0. && tl[i])
            });
            if !active.iter().any(|&a| a) {
                continue;
            }
            *work = work.saturating_add(4);
            if *work > 16 * 1024 * 1024 {
                return Err(error("raster invocation budget exceeded"));
            }
            let inputs = positions.map(|p| input_at(p.map(f64::from)));
            let outputs = run_quad(&d.pixel, &inputs, &d.pixel_constants, |req| {
                sample_draw(d, req, false)
            })
            .map_err(|err| RasterError(format!("pixel shader: {err:?}")))?;
            for i in 0..4 {
                if !active[i] || outputs[i].discarded {
                    continue;
                }
                let out = &outputs[i];
                if d.state.alpha_test.is_some_and(|(cmp, reference)| {
                    !cmp.passes(
                        (out.colors[0][3].clamp(0., 1.) * 255.).round() as u8,
                        reference,
                    )
                }) {
                    continue;
                }
                let [px, py] = positions[i];
                let idx = (py * f.width + px) as usize;
                let stencil = d
                    .state
                    .stencil
                    .map(|s| (s, if clockwise { s.front } else { s.back }));
                if let Some((s, face)) = stencil
                    && !face
                        .func
                        .passes(s.reference & s.read_mask, f.stencil[idx] & s.read_mask)
                {
                    f.stencil[idx] = stencil_update(f.stencil[idx], s, face.fail);
                    continue;
                }
                let depth = quantize_depth(
                    f.depth_format,
                    out.depth
                        .unwrap_or((z_at([px as f64, py as f64]) + bias) as f32),
                );
                if d.state.depth_enable && !d.state.depth_func.passes(depth, f.depth[idx]) {
                    if let Some((s, face)) = stencil {
                        f.stencil[idx] = stencil_update(f.stencil[idx], s, face.depth_fail);
                    }
                    continue;
                }
                if let Some((s, face)) = stencil {
                    f.stencil[idx] = stencil_update(f.stencil[idx], s, face.pass);
                }
                if d.state.depth_enable && d.state.depth_write {
                    f.depth[idx] = depth;
                }
                f.samples_passed += 1;
                for (target, buffer) in f.colors.iter_mut().enumerate() {
                    if !written_targets[target] {
                        continue;
                    }
                    let src = out.colors[target];
                    let dst = buffer[idx];
                    let color = quantize_color(
                        f.color_formats[target],
                        d.state.blend.map_or(src, |b| blend(src, dst, b)),
                    );
                    for (c, value) in buffer[idx].iter_mut().enumerate() {
                        if d.state.color_write[target] & (1 << c) != 0 {
                            *value = color[c];
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn render(scene: &Scene) -> Result<Framebuffer, RasterError> {
    validate(scene)?;
    let mut f = scene.framebuffer.clone();
    f.samples_passed = 0;
    let d = &scene.draw;
    let mut vertices = Vec::with_capacity(d.vertices.len());
    for input in &d.vertices {
        let inputs = [*input; 4];
        let out = run_quad(&d.vertex, &inputs, &d.vertex_constants, |req| {
            sample_draw(d, req, true)
        })
        .map_err(|err| RasterError(format!("vertex shader: {err:?}")))?;
        if out[0].position.iter().any(|x| !x.is_finite()) {
            return Err(error("nonfinite vertex position"));
        }
        vertices.push(clip_vertex(d, &out[0]));
    }
    let mut work = 0;
    for indices in triangle_indices(d) {
        let polygon = clip_triangle(indices.map(|i| vertices[i as usize]));
        for i in 2..polygon.len() {
            raster_triangle(
                &mut f,
                d,
                [polygon[0], polygon[i - 1], polygon[i]],
                &mut work,
            )?;
        }
    }
    Ok(f)
}
