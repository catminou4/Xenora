// SPDX-License-Identifier: GPL-3.0-or-later

//! Independent CPU execution of the bounded translated RDNA2 graphics subset.
//!
//! This module is intentionally not a complete GPU. It executes the verified
//! scalar/vector operations needed by Xenora's translated vertex/pixel ABI,
//! rasterizes indexed draws into persistent color, depth and stencil
//! attachments with top-left triangle coverage and deterministic line coverage.

use std::fmt;

use crate::blend::{RefBlend, blend_float_channel};
use crate::depth::CompareFunction;
pub use crate::indexed::RefPrimitiveTopology;
use crate::indexed::{RefIndices, fetch_primitives};
use crate::texture_sampling::GraphicsTexture;
pub use crate::texture_sampling::{
    RefGraphicsSampler, RefGraphicsTexture, RefGraphicsTextureFormat, RefTextureDimension,
};
use crate::{
    CompareSource, DecodedInstruction, GraphicsExportTarget, GraphicsInterpolationPhase, Op,
    Source, VectorUnary, decode,
};

/// Largest width of one reference translated target.
pub const MAX_TRANSLATED_WIDTH: usize = 1920;
/// Largest height of one reference translated target.
pub const MAX_TRANSLATED_HEIGHT: usize = 1080;
/// Largest bytes in one logical constant buffer.
pub const MAX_CONSTANT_BUFFER_BYTES: usize = 4096;
const MAX_VERTICES: usize = 1024;
const MAX_INDICES: usize = 4096;
const MAX_INSTANCES: usize = 1024;

/// One logical constant buffer binding.
#[derive(Clone, Copy, Debug)]
pub struct RefConstantBuffer<'a> {
    pub slot: u8,
    pub bytes: &'a [u8],
}

/// Depth state of the single indexed draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RefTranslatedDepth {
    pub clear: f32,
    pub compare: CompareFunction,
    pub write: bool,
}

/// A complete translated indexed scene in the synthetic graphics ABI.
#[derive(Clone, Copy, Debug)]
pub struct RefTranslatedScene<'a> {
    pub vertex_shader: &'a [u8],
    pub pixel_shader: &'a [u8],
    pub extent: [usize; 2],
    pub clear_color: [u8; 4],
    pub positions: &'a [[f32; 4]],
    pub attributes: &'a [[f32; 4]],
    pub indices: RefIndices<'a>,
    pub start_index: usize,
    pub index_count: usize,
    pub base_vertex: i32,
    pub texture: Option<(&'a [u8], usize, usize)>,
    pub constant_buffers: &'a [RefConstantBuffer<'a>],
    pub depth: Option<RefTranslatedDepth>,
}

/// Exact row-major color and stored depth output.
#[derive(Clone, Debug, PartialEq)]
pub struct RefTranslatedOutput {
    pub color: Vec<[u8; 4]>,
    pub depth: Option<Vec<f32>>,
}

/// Initial contents of an attachment. Load requires exactly one value per pixel.
#[derive(Clone, Copy, Debug)]
pub enum RefAttachment<'a, T> {
    Clear(T),
    Load(&'a [T]),
}

impl<T: Copy> RefAttachment<'_, T> {
    fn initialize(self, pixels: usize) -> Result<Vec<T>, GraphicsRefError> {
        match self {
            Self::Clear(value) => Ok(vec![value; pixels]),
            Self::Load(values) if values.len() == pixels => Ok(values.to_vec()),
            Self::Load(_) => Err(GraphicsRefError::Attachment),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefColorFormat {
    Rgba8Unorm,
    R32Float,
}

#[derive(Clone, Copy, Debug)]
pub struct RefColorTarget<'a> {
    pub format: RefColorFormat,
    pub initial: RefAttachment<'a, [u8; 4]>,
    pub blend: Option<RefBlend>,
    pub mask: [bool; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct RefDepthTarget<'a> {
    pub initial: RefAttachment<'a, f32>,
    pub compare: CompareFunction,
    pub write: bool,
}

/// Eight operations on an unsigned eight-bit stencil attachment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefStencilOperation {
    Keep,
    Zero,
    Replace,
    IncrementClamp,
    DecrementClamp,
    Invert,
    IncrementWrap,
    DecrementWrap,
}

impl RefStencilOperation {
    fn apply(self, stored: u8, reference: u8, mask: u8) -> u8 {
        let value = match self {
            Self::Keep => stored,
            Self::Zero => 0,
            Self::Replace => reference,
            Self::IncrementClamp => stored.saturating_add(1),
            Self::DecrementClamp => stored.saturating_sub(1),
            Self::Invert => !stored,
            Self::IncrementWrap => stored.wrapping_add(1),
            Self::DecrementWrap => stored.wrapping_sub(1),
        };
        (stored & !mask) | (value & mask)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RefStencilFace {
    pub compare: CompareFunction,
    pub fail: RefStencilOperation,
    pub depth_fail: RefStencilOperation,
    pub pass: RefStencilOperation,
}

#[derive(Clone, Copy, Debug)]
pub struct RefStencilTarget<'a> {
    pub initial: RefAttachment<'a, u8>,
    pub reference: u8,
    pub read_mask: u8,
    pub write_mask: u8,
    pub front: RefStencilFace,
    pub back: RefStencilFace,
}

/// Half-open framebuffer coordinates, bounded by the attachment extent.
#[derive(Clone, Copy, Debug)]
pub struct RefScissor {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RefCullMode {
    #[default]
    None,
    Front,
    Back,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RefFillMode {
    #[default]
    Solid,
    Wireframe,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RefRasterState {
    pub cull: RefCullMode,
    pub fill: RefFillMode,
    pub topology: RefPrimitiveTopology,
    pub primitive_restart: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct RefTranslatedDraw<'a> {
    pub vertex_shader: &'a [u8],
    pub pixel_shader: &'a [u8],
    pub extent: [usize; 2],
    pub positions: &'a [[f32; 4]],
    pub attributes: &'a [[f32; 4]],
    pub indices: RefIndices<'a>,
    pub start_index: usize,
    pub index_count: usize,
    pub base_vertex: i32,
    pub instance_count: usize,
    pub start_instance_location: usize,
    pub instances: Option<&'a [[f32; 4]]>,
    pub texture: Option<(&'a [u8], usize, usize)>,
    pub sampled_textures: &'a [RefGraphicsTexture<'a>],
    pub vertex_sampled_textures: &'a [RefGraphicsTexture<'a>],
    pub raster: RefRasterState,
    pub vertex_constant_buffers: &'a [RefConstantBuffer<'a>],
    pub pixel_constant_buffers: &'a [RefConstantBuffer<'a>],
    pub colors: &'a [RefColorTarget<'a>],
    pub depth: Option<RefDepthTarget<'a>>,
    pub stencil: Option<RefStencilTarget<'a>>,
    pub scissor: Option<RefScissor>,
    pub front_counter_clockwise: bool,
}

/// Row-major attachment outputs in binding order.
#[derive(Clone, Debug, PartialEq)]
pub struct RefTranslatedDrawOutput {
    pub colors: Vec<Vec<[u8; 4]>>,
    pub depth: Option<Vec<f32>>,
    pub stencil: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GraphicsRefError {
    Extent,
    Geometry,
    ConstantBuffer,
    Texture,
    Decode(String),
    Unsupported(&'static str),
    MissingExport(&'static str),
    EdgeTie(usize, usize),
    Depth,
    Attachment,
    Scissor,
}

impl fmt::Display for GraphicsRefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for GraphicsRefError {}

fn unsupported<T>(reason: &'static str) -> Result<T, GraphicsRefError> {
    Err(GraphicsRefError::Unsupported(reason))
}

fn decode_stage(
    code: &[u8],
    stage: &'static str,
) -> Result<Vec<DecodedInstruction>, GraphicsRefError> {
    let program = decode(code).map_err(|error| GraphicsRefError::Decode(error.to_string()))?;
    if !matches!(
        program.last().map(|instruction| instruction.op),
        Some(Op::End)
    ) || program[..program.len().saturating_sub(1)]
        .iter()
        .any(|instruction| instruction.op == Op::End)
    {
        return Err(GraphicsRefError::Decode(format!(
            "{stage} shader must end with exactly one s_endpgm"
        )));
    }
    Ok(program)
}

#[derive(Clone, Copy, Debug, Default)]
struct VertexOutput {
    position: [f32; 4],
    parameters: [[f32; 4]; 8],
    has_position: bool,
    parameters_mask: u16,
}

struct StageRegisters<'a> {
    vector: [Option<u32>; 256],
    scalar: [Option<u32>; 128],
    pending_scalar: Vec<(u8, u32)>,
    constants: &'a [RefConstantBuffer<'a>],
}

impl<'a> StageRegisters<'a> {
    fn new(constants: &'a [RefConstantBuffer<'a>]) -> Self {
        Self {
            vector: [None; 256],
            scalar: [None; 128],
            pending_scalar: Vec::new(),
            constants,
        }
    }

    fn vector(&self, register: u8) -> Result<u32, GraphicsRefError> {
        self.vector[usize::from(register)].ok_or(GraphicsRefError::Unsupported(
            "read of an uninitialized VGPR",
        ))
    }

    fn scalar(&self, register: u8) -> Result<u32, GraphicsRefError> {
        if self
            .pending_scalar
            .iter()
            .any(|(pending, _)| *pending == register)
        {
            return Err(GraphicsRefError::Unsupported(
                "SGPR read before scalar load wait",
            ));
        }
        self.scalar[usize::from(register)].ok_or(GraphicsRefError::Unsupported(
            "read of an uninitialized SGPR",
        ))
    }

    fn source(&self, source: CompareSource) -> Result<u32, GraphicsRefError> {
        match source {
            CompareSource::Vector(register) => self.vector(register),
            CompareSource::Scalar(register) => self.scalar(register),
            CompareSource::Immediate(bits) => Ok(bits),
        }
    }

    fn vector_source(&self, source: Source) -> Result<u32, GraphicsRefError> {
        match source {
            Source::Register(register) => self.vector(register),
            Source::Immediate(bits) => Ok(bits),
        }
    }

    fn constant_words(
        &self,
        resource: u8,
        byte_offset: u32,
        dwords: u8,
    ) -> Result<Vec<u32>, GraphicsRefError> {
        if !(28..=40).contains(&resource) || !resource.is_multiple_of(4) {
            return Err(GraphicsRefError::ConstantBuffer);
        }
        let slot = (resource - 28) / 4;
        let binding = self
            .constants
            .iter()
            .find(|binding| binding.slot == slot)
            .ok_or(GraphicsRefError::ConstantBuffer)?;
        let start = usize::try_from(byte_offset).map_err(|_| GraphicsRefError::ConstantBuffer)?;
        let byte_len = usize::from(dwords) * 4;
        let end = start
            .checked_add(byte_len)
            .ok_or(GraphicsRefError::ConstantBuffer)?;
        if start % 4 != 0 || end > binding.bytes.len() || end > MAX_CONSTANT_BUFFER_BYTES {
            return Err(GraphicsRefError::ConstantBuffer);
        }
        Ok(binding.bytes[start..end]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect())
    }
}

fn execute_vertex(
    program: &[DecodedInstruction],
    position: [f32; 4],
    attributes: [f32; 4],
    instance: Option<[f32; 4]>,
    instance_id: u32,
    constants: &[RefConstantBuffer<'_>],
    textures: &[Option<GraphicsTexture<'_>>; 4],
) -> Result<VertexOutput, GraphicsRefError> {
    let mut registers = StageRegisters::new(constants);
    for (index, value) in position.iter().chain(&attributes).enumerate() {
        registers.vector[index] = Some(value.to_bits());
    }
    if let Some(instance) = instance {
        for (index, value) in instance.into_iter().enumerate() {
            registers.vector[8 + index] = Some(value.to_bits());
        }
    }
    registers.vector[12] = Some(instance_id);
    let mut output = VertexOutput::default();
    for instruction in program {
        match instruction.op {
            Op::End => break,
            Op::ScalarLoad {
                data,
                resource,
                offset,
                register,
                dwords,
            } => {
                let dynamic = register
                    .map(|register| registers.scalar(register))
                    .transpose()?;
                let byte_offset = offset
                    .checked_add(dynamic.unwrap_or(0))
                    .ok_or(GraphicsRefError::ConstantBuffer)?;
                for (index, word) in registers
                    .constant_words(resource, byte_offset, dwords)?
                    .into_iter()
                    .enumerate()
                {
                    registers.pending_scalar.push((data + index as u8, word));
                }
            }
            Op::WaitScalar => {
                for (register, value) in registers.pending_scalar.drain(..) {
                    registers.scalar[usize::from(register)] = Some(value);
                }
            }
            Op::Move(dst, source) => {
                registers.vector[usize::from(dst)] = Some(registers.vector_source(source)?);
            }
            Op::MoveScalar(dst, source) => {
                registers.vector[usize::from(dst)] = Some(registers.scalar(source)?);
            }
            Op::VectorUnary(VectorUnary::ConvertU32ToF32, dst, src) => {
                registers.vector[usize::from(dst)] =
                    Some((registers.source(src)? as f32).to_bits());
            }
            Op::VectorFloat(kind, dst, src0, src1) => {
                let value = kind
                    .apply(registers.source(src0)?, registers.vector(src1)?)
                    .ok_or(GraphicsRefError::Unsupported(
                        "binary32 operand or result outside the reference domain",
                    ))?;
                registers.vector[usize::from(dst)] = Some(value);
            }
            Op::ImageSample {
                dst,
                coord,
                resource,
                sampler,
                dmask,
                explicit_lod,
                biased: false,
            } => {
                let texture = textures[resource_slot(resource, Some(sampler))?]
                    .as_ref()
                    .ok_or(GraphicsRefError::Texture)?;
                let lod = if explicit_lod {
                    read_float(&registers, coord + 2)?
                } else {
                    0.0
                };
                let texel = texture
                    .sample(
                        read_float(&registers, coord)?,
                        read_float(&registers, coord + 1)?,
                        lod,
                    )
                    .map_err(|_| GraphicsRefError::Texture)?;
                store_masked(&mut registers, dst, dmask, texel.map(f32::to_bits));
            }
            Op::ImageSampleGraphics {
                dst,
                coord,
                resource,
                sampler,
                dmask,
                dimension,
                opcode: opcode @ (36 | 39),
            } => {
                let texture = textures[resource_slot(resource, Some(sampler))?]
                    .as_ref()
                    .ok_or(GraphicsRefError::Texture)?;
                extended_sample(
                    &mut registers,
                    texture,
                    dst,
                    coord,
                    dmask,
                    dimension,
                    opcode,
                )?;
            }
            Op::WaitRead => {}
            Op::GraphicsExport { target, sources } => {
                let mut values = [0.0; 4];
                for (slot, source) in sources.iter().enumerate() {
                    values[slot] = f32::from_bits(registers.vector(*source)?);
                }
                match target {
                    GraphicsExportTarget::Position0 => {
                        output.position = values;
                        output.has_position = true;
                    }
                    GraphicsExportTarget::Parameter(index) if index < 8 => {
                        output.parameters[usize::from(index)] = values;
                        output.parameters_mask |= 1 << index;
                    }
                    _ => return unsupported("vertex export other than POS0 and PARAM0-7"),
                }
            }
            _ => {
                return unsupported(
                    "vertex shader operation outside the bounded reference graphics subset",
                );
            }
        }
    }
    if !output.has_position {
        return Err(GraphicsRefError::MissingExport("POS0"));
    }
    Ok(output)
}

struct PixelContext<'a> {
    attributes: &'a [[f32; 4]; 8],
    textures: &'a [Option<GraphicsTexture<'a>>; 4],
}

fn resource_slot(resource: u8, sampler: Option<u8>) -> Result<usize, GraphicsRefError> {
    if resource > 36
        || !resource.is_multiple_of(12)
        || sampler.is_some_and(|sampler| sampler != resource + 8)
    {
        return unsupported("image binding outside synthetic graphics ABI");
    }
    Ok(usize::from(resource / 12))
}

fn pixel_texture<'a>(
    context: &'a PixelContext<'a>,
    resource: u8,
    sampler: Option<u8>,
) -> Result<&'a GraphicsTexture<'a>, GraphicsRefError> {
    context.textures[resource_slot(resource, sampler)?]
        .as_ref()
        .ok_or(GraphicsRefError::Texture)
}

fn read_float(registers: &StageRegisters<'_>, register: u8) -> Result<f32, GraphicsRefError> {
    Ok(f32::from_bits(registers.vector(register)?))
}

fn store_masked(registers: &mut StageRegisters<'_>, dst: u8, dmask: u8, values: [u32; 4]) {
    for (slot, value) in values
        .into_iter()
        .enumerate()
        .filter_map(|(component, value)| (dmask & (1 << component) != 0).then_some(value))
        .enumerate()
    {
        registers.vector[usize::from(dst) + slot] = Some(value);
    }
}

fn validate_dimension(
    texture: &GraphicsTexture<'_>,
    dimension: u8,
) -> Result<RefTextureDimension, GraphicsRefError> {
    let view = texture.dimension();
    match (dimension, view) {
        (1, RefTextureDimension::D2)
        | (3, RefTextureDimension::Cube)
        | (5, RefTextureDimension::Array { .. }) => Ok(view),
        _ => Err(GraphicsRefError::Texture),
    }
}

#[allow(clippy::too_many_arguments)]
fn extended_sample(
    registers: &mut StageRegisters<'_>,
    texture: &GraphicsTexture<'_>,
    dst: u8,
    coord: u8,
    dmask: u8,
    dimension: u8,
    opcode: u8,
) -> Result<(), GraphicsRefError> {
    let view = validate_dimension(texture, dimension)?;
    let comparison = matches!(opcode, 40 | 44 | 47);
    let reference = if comparison {
        Some(read_float(registers, coord)?)
    } else {
        None
    };
    let coord = coord + u8::from(comparison);
    let third = if dimension != 1 {
        read_float(registers, coord + 2)?
    } else {
        0.0
    };
    let coordinates = [
        read_float(registers, coord)?,
        read_float(registers, coord + 1)?,
        third,
    ];
    let lod = if matches!(opcode, 36 | 44) {
        read_float(registers, coord + if dimension == 1 { 2 } else { 3 })?
    } else {
        0.0
    };
    let values = if opcode == 64 {
        texture.gather_coordinates(view, coordinates, dmask.trailing_zeros() as usize)
    } else {
        texture.sample_coordinates(view, coordinates, lod, reference)
    }
    .map_err(|_| GraphicsRefError::Texture)?;
    store_masked(
        registers,
        dst,
        if opcode == 64 { 15 } else { dmask },
        values.map(f32::to_bits),
    );
    Ok(())
}

struct PixelOutput {
    discarded: bool,
    colors: [Option<[f32; 4]>; 4],
    depth: Option<f32>,
}

fn execute_pixel(
    program: &[DecodedInstruction],
    context: &PixelContext<'_>,
    constants: &[RefConstantBuffer<'_>],
) -> Result<PixelOutput, GraphicsRefError> {
    let mut registers = StageRegisters::new(constants);
    let mut colors = [None; 4];
    let mut depth = None::<f32>;
    let mut sampled = false;
    let mut exported = false;
    let mut pc = 0;
    while pc < program.len() {
        let instruction = program[pc];
        pc += 1;
        match instruction.op {
            Op::End => break,
            Op::GraphicsCompareExec(comparison, width, first, second) => {
                if !comparison.holds_at(
                    width,
                    u64::from(registers.source(first)?),
                    u64::from(registers.vector(second)?),
                ) {
                    return Ok(PixelOutput {
                        discarded: true,
                        colors: [None; 4],
                        depth: None,
                    });
                }
            }
            Op::ScalarLoad {
                data,
                resource,
                offset,
                register,
                dwords,
            } => {
                let dynamic = register
                    .map(|register| registers.scalar(register))
                    .transpose()?;
                let byte_offset = offset
                    .checked_add(dynamic.unwrap_or(0))
                    .ok_or(GraphicsRefError::ConstantBuffer)?;
                for (index, word) in registers
                    .constant_words(resource, byte_offset, dwords)?
                    .into_iter()
                    .enumerate()
                {
                    registers.pending_scalar.push((data + index as u8, word));
                }
            }
            Op::WaitScalar => {
                for (register, value) in registers.pending_scalar.drain(..) {
                    registers.scalar[usize::from(register)] = Some(value);
                }
            }
            Op::Move(dst, source) => {
                registers.vector[usize::from(dst)] = Some(registers.vector_source(source)?);
            }
            Op::MoveScalar(dst, source) => {
                registers.vector[usize::from(dst)] = Some(registers.scalar(source)?);
            }
            Op::VectorUnary(VectorUnary::ConvertU32ToF32, dst, src) => {
                registers.vector[usize::from(dst)] =
                    Some((registers.source(src)? as f32).to_bits());
            }
            Op::VectorFloat(kind, dst, src0, src1) => {
                if dst < 2 {
                    return unsupported("pixel VGPRs 0 and 1 are reserved for interpolation");
                }
                let value = kind
                    .apply(registers.source(src0)?, registers.vector(src1)?)
                    .ok_or(GraphicsRefError::Unsupported(
                        "binary32 operand or result outside the reference domain",
                    ))?;
                registers.vector[usize::from(dst)] = Some(value);
            }
            Op::GraphicsInterpolate {
                phase: GraphicsInterpolationPhase::First,
                dst,
                coordinate,
                attribute,
                component,
            } => {
                if coordinate != 0 || attribute > 7 {
                    return unsupported(
                        "interpolation coordinate or attribute outside the bounded ABI",
                    );
                }
                let Some(second) = program.get(pc).copied() else {
                    return Err(GraphicsRefError::MissingExport(
                        "paired interpolation phase",
                    ));
                };
                if second.op
                    != (Op::GraphicsInterpolate {
                        phase: GraphicsInterpolationPhase::Second,
                        dst,
                        coordinate: 1,
                        attribute,
                        component,
                    })
                {
                    return unsupported("unpaired or mismatched interpolation phases");
                }
                pc += 1;
                registers.vector[usize::from(dst)] = Some(
                    context.attributes[usize::from(attribute)][usize::from(component)].to_bits(),
                );
            }
            Op::GraphicsInterpolate {
                phase: GraphicsInterpolationPhase::Second,
                ..
            } => return unsupported("second interpolation phase without its first phase"),
            Op::ImageSample {
                dst,
                coord,
                resource,
                sampler,
                dmask,
                explicit_lod,
                biased,
            } => {
                if biased {
                    return unsupported("instruction bias outside translated graphics ABI");
                }
                let texture = pixel_texture(context, resource, Some(sampler))?;
                let lod = if explicit_lod {
                    read_float(&registers, coord + 2)?
                } else {
                    0.0
                };
                if !lod.is_finite() {
                    return Err(GraphicsRefError::Texture);
                }
                let texel = texture
                    .sample(
                        read_float(&registers, coord)?,
                        read_float(&registers, coord + 1)?,
                        lod,
                    )
                    .map_err(|_| GraphicsRefError::Texture)?;
                store_masked(&mut registers, dst, dmask, texel.map(f32::to_bits));
                sampled = true;
            }
            Op::ImageSampleGraphics {
                dst,
                coord,
                resource,
                sampler,
                dmask,
                dimension,
                opcode,
            } => {
                let texture = pixel_texture(context, resource, Some(sampler))?;
                extended_sample(
                    &mut registers,
                    texture,
                    dst,
                    coord,
                    dmask,
                    dimension,
                    opcode,
                )?;
                sampled = true;
            }
            Op::ImageGetResInfoGraphics {
                dst,
                coord,
                resource,
                dmask,
                dimension,
            } => {
                let texture = pixel_texture(context, resource, None)?;
                validate_dimension(texture, dimension)?;
                let values = texture.resinfo(registers.vector(coord)?);
                store_masked(&mut registers, dst, dmask, values);
                sampled = true;
            }
            Op::ImageSampleD {
                dst,
                coord,
                resource,
                sampler,
                dmask,
            } => {
                let texture = pixel_texture(context, resource, Some(sampler))?;
                let gradients = [
                    read_float(&registers, coord)?,
                    read_float(&registers, coord + 1)?,
                    read_float(&registers, coord + 2)?,
                    read_float(&registers, coord + 3)?,
                ];
                let lod = texture
                    .derivative_lod(gradients)
                    .map_err(|_| GraphicsRefError::Texture)?;
                let texel = texture
                    .sample(
                        read_float(&registers, coord + 4)?,
                        read_float(&registers, coord + 5)?,
                        lod,
                    )
                    .map_err(|_| GraphicsRefError::Texture)?;
                store_masked(&mut registers, dst, dmask, texel.map(f32::to_bits));
                sampled = true;
            }
            Op::ImageGather4 {
                dst,
                coord,
                resource,
                sampler,
                dmask,
            } => {
                let texture = pixel_texture(context, resource, Some(sampler))?;
                let gathered = texture
                    .gather(
                        read_float(&registers, coord)?,
                        read_float(&registers, coord + 1)?,
                        dmask.trailing_zeros() as usize,
                    )
                    .map_err(|_| GraphicsRefError::Texture)?;
                store_masked(&mut registers, dst, 15, gathered.map(f32::to_bits));
                sampled = true;
            }
            Op::ImageGetResInfo {
                dst,
                coord,
                resource,
                dmask,
            } => {
                let texture = pixel_texture(context, resource, None)?;
                let dimensions = texture.resinfo(registers.vector(coord)?);
                store_masked(&mut registers, dst, dmask, dimensions);
                sampled = true;
            }
            Op::WaitRead if sampled && !exported => {
                sampled = false;
            }
            Op::GraphicsExport { target, sources } => {
                exported = true;
                let read = || -> Result<[f32; 4], GraphicsRefError> {
                    let mut values = [0.0; 4];
                    for (slot, source) in sources.iter().enumerate() {
                        values[slot] = f32::from_bits(registers.vector(*source)?);
                    }
                    Ok(values)
                };
                match target {
                    GraphicsExportTarget::RenderTarget { index, .. } => {
                        colors[usize::from(index)] = Some(read()?)
                    }
                    GraphicsExportTarget::Depth { .. } => depth = Some(read()?[0]),
                    GraphicsExportTarget::Null => {}
                    _ => return unsupported("pixel export other than MRT0-3 and MRTZ depth"),
                }
            }
            _ => {
                return unsupported(
                    "pixel shader operation outside the bounded reference graphics subset",
                );
            }
        }
    }
    Ok(PixelOutput {
        discarded: false,
        colors,
        depth,
    })
}

fn edge(a: [f64; 3], b: [f64; 3], p: [f64; 3]) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

// For positive signed area in a framebuffer with increasing y downwards,
// coverage includes edges directed upwards or horizontal edges directed right.
fn top_left(a: [f64; 3], b: [f64; 3]) -> bool {
    b[1] < a[1] || (b[1] == a[1] && b[0] > a[0])
}

// Deterministic half-open diamond coverage for one-pixel-wide lines.
fn line_coverage(a: [f64; 3], b: [f64; 3], p: [f64; 3]) -> Option<f64> {
    let [dx, dy] = [b[0] - a[0], b[1] - a[1]];
    let [ox, oy] = [a[0] - p[0], a[1] - p[1]];
    let mut enter = 0.0_f64;
    let mut exit = 1.0_f64;
    let mut boundary = false;
    for (origin, delta) in [(ox + oy, dx + dy), (ox - oy, dx - dy)] {
        if delta == 0.0 {
            if origin.abs() > 0.5 {
                return None;
            }
            boundary |= origin.abs() == 0.5;
        } else {
            let t0 = (-0.5 - origin) / delta;
            let t1 = (0.5 - origin) / delta;
            enter = enter.max(t0.min(t1));
            exit = exit.min(t0.max(t1));
        }
    }
    if enter > exit || exit == 1.0 {
        return None;
    }
    if boundary || enter == exit {
        // A line tangent to two adjacent diamonds selects the upper one for
        // x-major lines and the left one for y-major lines. This deterministic
        // tie convention prevents dropping both adjacent rows or columns.
        let middle = (enter + exit) * 0.5;
        let selected = if dx.abs() >= dy.abs() {
            oy + middle * dy > 0.0
        } else {
            ox + middle * dx > 0.0
        };
        if !selected {
            return None;
        }
    }
    let length = dx * dx + dy * dy;
    Some((-(ox * dx + oy * dy) / length).clamp(0.0, 1.0))
}

fn primitives(
    scene: &RefTranslatedDraw<'_>,
    end: usize,
    vertex_count: usize,
) -> Result<Vec<[usize; 3]>, GraphicsRefError> {
    fetch_primitives(
        scene.indices,
        scene.start_index..end,
        scene.base_vertex,
        vertex_count,
        scene.raster.topology,
        scene.raster.primitive_restart,
    )
    .map_err(|_| GraphicsRefError::Geometry)
}

fn byte_color(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8
}

/// Execute one translated indexed scene on the deterministic CPU reference.
///
/// The reference requires clip-space `w == 1` and completely unclipped
/// triangles with top-left edge coverage.
pub fn render_translated(
    scene: &RefTranslatedScene<'_>,
) -> Result<RefTranslatedOutput, GraphicsRefError> {
    let output = render_draw(
        &RefTranslatedDraw {
            vertex_shader: scene.vertex_shader,
            pixel_shader: scene.pixel_shader,
            extent: scene.extent,
            positions: scene.positions,
            attributes: scene.attributes,
            indices: scene.indices,
            start_index: scene.start_index,
            index_count: scene.index_count,
            base_vertex: scene.base_vertex,
            instance_count: 1,
            start_instance_location: 0,
            instances: None,
            texture: scene.texture,
            sampled_textures: &[],
            vertex_sampled_textures: &[],
            raster: RefRasterState::default(),
            vertex_constant_buffers: scene.constant_buffers,
            pixel_constant_buffers: scene.constant_buffers,
            colors: &[RefColorTarget {
                format: RefColorFormat::Rgba8Unorm,
                initial: RefAttachment::Clear(scene.clear_color),
                blend: None,
                mask: [true; 4],
            }],
            depth: scene.depth.map(|depth| RefDepthTarget {
                initial: RefAttachment::Clear(depth.clear),
                compare: depth.compare,
                write: depth.write,
            }),
            stencil: None,
            scissor: None,
            front_counter_clockwise: false,
        },
        false,
    )?;
    Ok(RefTranslatedOutput {
        color: output.colors.into_iter().next().expect("one color target"),
        depth: output.depth,
    })
}

fn validate_constants(
    bindings: &[RefConstantBuffer<'_>],
    program: &[DecodedInstruction],
    exact_lengths: bool,
) -> Result<(), GraphicsRefError> {
    let mut seen = [false; 4];
    let mut actual = [0; 4];
    let mut required = [0; 4];
    for binding in bindings {
        if binding.slot > 3
            || seen[usize::from(binding.slot)]
            || binding.bytes.len() % 256 != 0
            || binding.bytes.is_empty()
            || binding.bytes.len() > MAX_CONSTANT_BUFFER_BYTES
        {
            return Err(GraphicsRefError::ConstantBuffer);
        }
        seen[usize::from(binding.slot)] = true;
        actual[usize::from(binding.slot)] = binding.bytes.len();
    }
    // Check even when a draw covers no pixels.
    let registers = StageRegisters::new(bindings);
    for instruction in program {
        if let Op::ScalarLoad {
            resource,
            offset,
            register,
            dwords,
            ..
        } = instruction.op
        {
            if !(28..=40).contains(&resource) || !resource.is_multiple_of(4) {
                return Err(GraphicsRefError::ConstantBuffer);
            }
            let slot = usize::from((resource - 28) / 4);
            if !seen[slot] {
                return Err(GraphicsRefError::ConstantBuffer);
            }
            if register.is_none() {
                registers.constant_words(resource, offset, dwords)?;
                required[slot] = required[slot].max(offset as usize + usize::from(dwords) * 4);
            } else if exact_lengths {
                // The extended reference ABI admits only statically bounded
                // load ranges; the legacy wrapper retains runtime SGPR offsets.
                return Err(GraphicsRefError::ConstantBuffer);
            }
        }
    }
    if exact_lengths && actual != required.map(|bytes| bytes.next_multiple_of(256)) {
        return Err(GraphicsRefError::ConstantBuffer);
    }
    Ok(())
}

fn validate_pixel_exports(
    program: &[DecodedInstruction],
    colors: usize,
    depth: bool,
) -> Result<(), GraphicsRefError> {
    let mut seen = [false; 4];
    let mut seen_depth = false;
    let mut done = false;
    for instruction in program {
        if let Op::GraphicsExport { target, .. } = instruction.op {
            if done {
                return unsupported("pixel export after DONE");
            }
            match target {
                GraphicsExportTarget::RenderTarget {
                    index,
                    done: final_export,
                } => {
                    let index = usize::from(index);
                    if index >= colors || seen[index] {
                        return Err(GraphicsRefError::Attachment);
                    }
                    seen[index] = true;
                    done = final_export;
                }
                GraphicsExportTarget::Depth { done: final_export } => {
                    if !depth || seen_depth {
                        return Err(GraphicsRefError::Depth);
                    }
                    seen_depth = true;
                    done = final_export;
                }
                GraphicsExportTarget::Null => done = true,
                _ => return unsupported("pixel export other than MRT0-3 and MRTZ depth"),
            }
        }
    }
    if !seen[..colors].iter().all(|&present| present) {
        return Err(GraphicsRefError::MissingExport("bound MRT"));
    }
    if !done {
        return Err(GraphicsRefError::MissingExport("final DONE pixel export"));
    }
    Ok(())
}

fn validate_texture_bindings(
    program: &[DecodedInstruction],
    textures: &[Option<GraphicsTexture<'_>>; 4],
) -> Result<(), GraphicsRefError> {
    for instruction in program {
        let (resource, sampler, dimension, comparison) = match instruction.op {
            Op::ImageSample {
                resource, sampler, ..
            }
            | Op::ImageSampleD {
                resource, sampler, ..
            }
            | Op::ImageGather4 {
                resource, sampler, ..
            } => (resource, Some(sampler), 1, Some(false)),
            Op::ImageSampleGraphics {
                resource,
                sampler,
                dimension,
                opcode,
                ..
            } => (
                resource,
                Some(sampler),
                dimension,
                Some(matches!(opcode, 40 | 44 | 47)),
            ),
            Op::ImageGetResInfo { resource, .. } => (resource, None, 1, None),
            Op::ImageGetResInfoGraphics {
                resource,
                dimension,
                ..
            } => (resource, None, dimension, None),
            _ => continue,
        };
        let texture = textures[resource_slot(resource, sampler)?]
            .as_ref()
            .ok_or(GraphicsRefError::Texture)?;
        validate_dimension(texture, dimension)?;
        if matches!(instruction.op, Op::ImageSampleGraphics { opcode: 40, .. })
            && !texture.supports_implicit_comparison()
        {
            return Err(GraphicsRefError::Texture);
        }
        if comparison.is_some_and(|expected| expected != texture.is_comparison()) {
            return Err(GraphicsRefError::Texture);
        }
    }
    Ok(())
}

/// Execute one translated indexed draw, initializing each attachment from a
/// clear value or previous output. Input slices are immutable, so an error
/// cannot partially update caller-owned attachment contents.
pub fn render_translated_draw(
    scene: &RefTranslatedDraw<'_>,
) -> Result<RefTranslatedDrawOutput, GraphicsRefError> {
    render_draw(scene, true)
}

fn render_draw(
    scene: &RefTranslatedDraw<'_>,
    exact_constant_lengths: bool,
) -> Result<RefTranslatedDrawOutput, GraphicsRefError> {
    let [width, height] = scene.extent;
    if width == 0 || height == 0 || width > MAX_TRANSLATED_WIDTH || height > MAX_TRANSLATED_HEIGHT {
        return Err(GraphicsRefError::Extent);
    }
    if scene.positions.len() != scene.attributes.len()
        || scene.positions.is_empty()
        || scene.positions.len() > MAX_VERTICES
        || scene.indices.len() > MAX_INDICES
        || scene.index_count == 0
    {
        return Err(GraphicsRefError::Geometry);
    }
    if scene.colors.len() > 4
        || (scene.colors.is_empty() && scene.depth.is_none() && scene.stencil.is_none())
        || scene
            .colors
            .iter()
            .any(|target| target.format == RefColorFormat::R32Float && target.blend.is_some())
    {
        return Err(GraphicsRefError::Attachment);
    }
    let mut textures: [Option<GraphicsTexture<'_>>; 4] = std::array::from_fn(|_| None);
    let legacy = if let Some((bytes, width, height)) = scene.texture {
        let required = width
            .checked_mul(height)
            .and_then(|size| size.checked_mul(4))
            .ok_or(GraphicsRefError::Texture)?;
        Some(RefGraphicsTexture {
            slot: 0,
            dimension: RefTextureDimension::D2,
            format: RefGraphicsTextureFormat::Rgba8Unorm,
            width,
            height,
            mips: 1,
            bytes: bytes.get(..required).ok_or(GraphicsRefError::Texture)?,
            sampler: RefGraphicsSampler::point_clamp(),
        })
    } else {
        None
    };
    for view in scene.sampled_textures.iter().copied().chain(legacy) {
        let slot = textures
            .get_mut(usize::from(view.slot))
            .ok_or(GraphicsRefError::Texture)?;
        if slot.is_some() {
            return Err(GraphicsRefError::Texture);
        }
        *slot = Some(GraphicsTexture::new(view).map_err(|_| GraphicsRefError::Texture)?);
    }
    let mut vertex_textures: [Option<GraphicsTexture<'_>>; 4] = std::array::from_fn(|_| None);
    for &view in scene.vertex_sampled_textures {
        let slot = vertex_textures
            .get_mut(view.slot as usize)
            .ok_or(GraphicsRefError::Texture)?;
        if slot.is_some() {
            return Err(GraphicsRefError::Texture);
        }
        *slot = Some(GraphicsTexture::new(view).map_err(|_| GraphicsRefError::Texture)?);
    }
    let instance_end = scene
        .start_instance_location
        .checked_add(scene.instance_count)
        .filter(|&end| u32::try_from(end).is_ok())
        .ok_or(GraphicsRefError::Geometry)?;
    if scene.instance_count > MAX_INSTANCES
        || scene
            .index_count
            .checked_mul(scene.instance_count)
            .is_none_or(|work| work > 65536)
        || scene.instances.is_some_and(|stream| {
            (scene.instance_count != 0 && instance_end > stream.len())
                || stream.iter().flatten().any(|value| !value.is_finite())
        })
    {
        return Err(GraphicsRefError::Geometry);
    }
    let scissor = scene.scissor.unwrap_or(RefScissor {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    });
    if scissor.left > scissor.right
        || scissor.top > scissor.bottom
        || scissor.right > width
        || scissor.bottom > height
    {
        return Err(GraphicsRefError::Scissor);
    }
    let vertex_program = decode_stage(scene.vertex_shader, "vertex")?;
    let pixel_program = decode_stage(scene.pixel_shader, "pixel")?;
    validate_constants(
        scene.vertex_constant_buffers,
        &vertex_program,
        exact_constant_lengths,
    )?;
    validate_constants(
        scene.pixel_constant_buffers,
        &pixel_program,
        exact_constant_lengths,
    )?;
    validate_pixel_exports(&pixel_program, scene.colors.len(), scene.depth.is_some())?;
    validate_texture_bindings(&pixel_program, &textures)?;
    validate_texture_bindings(&vertex_program, &vertex_textures)?;
    let vertex_count = scene.positions.len();
    let end = scene
        .start_index
        .checked_add(scene.index_count)
        .filter(|&end| end <= scene.indices.len())
        .ok_or(GraphicsRefError::Geometry)?;
    let pixels = width * height;
    let mut colors = scene
        .colors
        .iter()
        .map(|target| target.initial.initialize(pixels))
        .collect::<Result<Vec<_>, _>>()?;
    let mut stored_depth = scene
        .depth
        .map(|target| target.initial.initialize(pixels))
        .transpose()?;
    if stored_depth
        .as_ref()
        .is_some_and(|values| values.iter().any(|z| !(0.0..=1.0).contains(z)))
    {
        return Err(GraphicsRefError::Depth);
    }
    let mut stored_stencil = scene
        .stencil
        .map(|target| target.initial.initialize(pixels))
        .transpose()?;
    let interpolation_mask =
        pixel_program
            .iter()
            .fold(0_u16, |mask, instruction| match instruction.op {
                Op::GraphicsInterpolate { attribute, .. } if attribute < 8 => {
                    mask | (1 << attribute)
                }
                _ => mask,
            });
    let primitives = primitives(scene, end, vertex_count)?;
    for instance_id in scene.start_instance_location..instance_end {
        let mut vertices = Vec::with_capacity(vertex_count);
        for index in 0..vertex_count {
            let output = execute_vertex(
                &vertex_program,
                scene.positions[index],
                scene.attributes[index],
                scene.instances.map(|stream| stream[instance_id]),
                instance_id as u32,
                scene.vertex_constant_buffers,
                &vertex_textures,
            )?;
            if output.position[3] != 1.0
                || output.position.iter().any(|value| !value.is_finite())
                || !(0.0..=1.0).contains(&output.position[2])
            {
                return Err(GraphicsRefError::Geometry);
            }
            vertices.push(output);
        }

        if vertices
            .iter()
            .any(|vertex| vertex.parameters_mask & interpolation_mask != interpolation_mask)
        {
            return Err(GraphicsRefError::MissingExport(
                "interpolated vertex parameter",
            ));
        }
        for primitive in primitives.iter().copied() {
            let triangle = primitive.map(|vertex| vertices[vertex]);
            let screen = triangle.map(|vertex| {
                let [x, y, z, _] = vertex.position;
                [
                    (f64::from(x) + 1.0) * 0.5 * width as f64,
                    (1.0 - f64::from(y)) * 0.5 * height as f64,
                    f64::from(z),
                ]
            });
            let area = edge(screen[0], screen[1], screen[2]);
            let line = scene.raster.topology == RefPrimitiveTopology::LineList;
            if !line && area == 0.0 {
                continue;
            }
            let front = line || ((area > 0.0) != scene.front_counter_clockwise);
            if !line
                && matches!(
                    (scene.raster.cull, front),
                    (RefCullMode::Front, true) | (RefCullMode::Back, false)
                )
            {
                continue;
            }
            let stencil_face = scene
                .stencil
                .map(|stencil| if front { stencil.front } else { stencil.back });
            for y in scissor.top..scissor.bottom {
                for x in scissor.left..scissor.right {
                    let centre = [x as f64 + 0.5, y as f64 + 0.5, 0.0];
                    let barycentric = if line {
                        let Some(t) = line_coverage(screen[0], screen[1], centre) else {
                            continue;
                        };
                        [1.0 - t, t, 0.0]
                    } else if scene.raster.fill == RefFillMode::Wireframe {
                        if let Some(t) = line_coverage(screen[0], screen[1], centre) {
                            [1.0 - t, t, 0.0]
                        } else if let Some(t) = line_coverage(screen[1], screen[2], centre) {
                            [0.0, 1.0 - t, t]
                        } else if let Some(t) = line_coverage(screen[2], screen[0], centre) {
                            [t, 0.0, 1.0 - t]
                        } else {
                            continue;
                        }
                    } else {
                        let edges = [(1, 2), (2, 0), (0, 1)];
                        let weights = edges.map(|(a, b)| edge(screen[a], screen[b], centre));
                        if !weights.iter().zip(edges).all(|(&weight, (a, b))| {
                            let (a, b) = if area > 0.0 { (a, b) } else { (b, a) };
                            weight / area > 0.0 || (weight == 0.0 && top_left(screen[a], screen[b]))
                        }) {
                            continue;
                        }
                        weights.map(|weight| weight / area)
                    };
                    let depth_value = (barycentric[0] * screen[0][2]
                        + barycentric[1] * screen[1][2]
                        + barycentric[2] * screen[2][2])
                        as f32;
                    let mut attributes = [[0.0; 4]; 8];
                    for attribute in 0..8 {
                        for component in 0..4 {
                            attributes[attribute][component] = (barycentric[0]
                                * f64::from(triangle[0].parameters[attribute][component])
                                + barycentric[1]
                                    * f64::from(triangle[1].parameters[attribute][component])
                                + barycentric[2]
                                    * f64::from(triangle[2].parameters[attribute][component]))
                                as f32;
                        }
                    }
                    let slot = y * width + x;
                    let fragment = execute_pixel(
                        &pixel_program,
                        &PixelContext {
                            attributes: &attributes,
                            textures: &textures,
                        },
                        scene.pixel_constant_buffers,
                    )?;
                    if fragment.discarded {
                        continue;
                    }
                    let depth_value = fragment.depth.unwrap_or(depth_value);
                    if !(0.0..=1.0).contains(&depth_value) {
                        return Err(GraphicsRefError::Depth);
                    }
                    let depth_passes = match (scene.depth, stored_depth.as_ref()) {
                        (Some(depth), Some(values)) => {
                            depth.compare.passes(depth_value, values[slot])
                        }
                        _ => true,
                    };
                    if let (Some(stencil), Some(face), Some(values)) =
                        (scene.stencil, stencil_face, stored_stencil.as_mut())
                    {
                        let stencil_passes = face.compare.passes(
                            f32::from(stencil.reference & stencil.read_mask),
                            f32::from(values[slot] & stencil.read_mask),
                        );
                        let operation = if !stencil_passes {
                            face.fail
                        } else if !depth_passes {
                            face.depth_fail
                        } else {
                            face.pass
                        };
                        values[slot] =
                            operation.apply(values[slot], stencil.reference, stencil.write_mask);
                        if !stencil_passes {
                            continue;
                        }
                    }
                    if !depth_passes {
                        continue;
                    }
                    if let (Some(depth), Some(values)) = (scene.depth, stored_depth.as_mut())
                        && depth.write
                    {
                        values[slot] = depth_value;
                    }
                    for (index, (target, pixels)) in
                        scene.colors.iter().zip(&mut colors).enumerate()
                    {
                        let source = fragment.colors[index]
                            .ok_or(GraphicsRefError::MissingExport("bound MRT"))?;
                        if source.iter().any(|value| !value.is_finite()) {
                            return unsupported("non-finite fragment color");
                        }
                        if target.format == RefColorFormat::R32Float {
                            if target.mask[0] {
                                pixels[slot] = source[0].to_le_bytes();
                            }
                            continue;
                        }
                        let destination = pixels[slot];
                        for (channel, write) in target.mask.iter().enumerate() {
                            if *write {
                                pixels[slot][channel] = match target.blend {
                                    Some(blend) => {
                                        blend_float_channel(blend, source, destination, channel)
                                    }
                                    None => byte_color(source[channel]),
                                };
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(RefTranslatedDrawOutput {
        colors,
        depth: stored_depth,
        stencil: stored_stencil,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::blend::{RefBlendFactor, RefBlendOperation};

    fn constant_bytes(offset: usize, values: [f32; 4]) -> [u8; 256] {
        let mut bytes = [0; 256];
        for (word, value) in bytes[offset..offset + 16]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(values)
        {
            *word = value.to_le_bytes();
        }
        bytes
    }

    #[test]
    fn line_diamond_endpoints_and_boundary_ties() {
        let a = [0.25, 1.5, 0.0];
        let b = [6.75, 1.5, 0.0];
        for x in 0..8 {
            assert_eq!(
                line_coverage(a, b, [x as f64 + 0.5, 1.5, 0.0]).is_some(),
                x < 6
            );
        }
        // A horizontal line on a row boundary chooses the upper diamond.
        assert!(line_coverage([0.0, 1.0, 0.0], [4.0, 1.0, 0.0], [1.5, 0.5, 0.0]).is_some());
        assert!(line_coverage([0.0, 1.0, 0.0], [4.0, 1.0, 0.0], [1.5, 1.5, 0.0]).is_none());
    }

    #[test]
    fn depth_only_then_shadow_sample_and_vertex_heightmap() {
        // Fixture triangle covers all four target pixel centers.
        let positions = [
            [-2.0, 3.0, 0.625, 1.0],
            [-2.0, -3.0, 0.625, 1.0],
            [6.0, 3.0, 0.625, 1.0],
        ];
        let attributes = [[0.75, 0.5, 0.5, 1.0]; 3];
        let mut scene = RefTranslatedDraw {
            vertex_shader: include_bytes!("../../../fixtures/rdna2/x9-varying-vs.bin"),
            pixel_shader: include_bytes!("../../../fixtures/rdna2/x9-shadow-depth-ps.bin"),
            extent: [2, 2],
            positions: &positions,
            attributes: &attributes,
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
            raster: Default::default(),
            vertex_constant_buffers: &[],
            pixel_constant_buffers: &[],
            colors: &[],
            depth: Some(RefDepthTarget {
                initial: RefAttachment::Clear(1.0),
                compare: CompareFunction::Less,
                write: true,
            }),
            stencil: None,
            scissor: None,
            front_counter_clockwise: false,
        };
        let output = render_translated_draw(&scene).unwrap();
        assert!(output.colors.is_empty());
        let depth = output.depth.unwrap();
        assert_eq!(depth, [0.625; 4]);
        let depth_bytes = depth
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        let shadow = RefGraphicsTexture {
            slot: 0,
            dimension: RefTextureDimension::D2,
            format: RefGraphicsTextureFormat::D32Float,
            width: 2,
            height: 2,
            mips: 1,
            bytes: &depth_bytes,
            sampler: RefGraphicsSampler {
                comparison: Some(CompareFunction::Less),
                ..RefGraphicsSampler::point_clamp()
            },
        };
        let colors = [RefColorTarget {
            format: RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear([0; 4]),
            blend: None,
            mask: [true; 4],
        }];
        let height_bytes = 0.25_f32.to_le_bytes();
        let heightmap = RefGraphicsTexture {
            slot: 0,
            dimension: RefTextureDimension::D2,
            format: RefGraphicsTextureFormat::R32Float,
            width: 1,
            height: 1,
            mips: 1,
            bytes: &height_bytes,
            sampler: RefGraphicsSampler::point_clamp(),
        };
        let samples = [shadow];
        let heights = [heightmap];
        scene.vertex_shader = include_bytes!("../../../fixtures/rdna2/x9-shadow-sampled-vs.bin");
        scene.pixel_shader = include_bytes!("../../../fixtures/rdna2/x9-shadow-ps.bin");
        scene.vertex_sampled_textures = &heights;
        scene.sampled_textures = &samples;
        scene.colors = &colors;
        let passes = [[0.5, 0.5, 0.0, 1.0]; 3];
        scene.attributes = &passes;
        let output = render_translated_draw(&scene).unwrap();
        assert_eq!(output.colors[0], [[255; 4]; 4]);
        assert_eq!(output.depth.unwrap(), [0.25; 4]);
        scene.attributes = &attributes;
        assert_eq!(
            render_translated_draw(&scene).unwrap().colors[0],
            [[0, 0, 0, 255]; 4]
        );
    }

    #[test]
    fn shadow_main_uses_bc7_cube_array_and_float_attachment() {
        let positions = [
            [-2.0, 3.0, 0.25, 1.0],
            [-2.0, -3.0, 0.25, 1.0],
            [6.0, 3.0, 0.25, 1.0],
        ];
        let attributes = [[0.5, 0.5, 0.0, 1.0]; 3];
        let depth = 0.75_f32.to_le_bytes();
        // BC7 mode 6 endpoints both R=128,G=B=0,A=254, p-bits 0,
        // all selectors 0 (one subset). Packed from the public mode layout.
        let bc7 = [64, 32, 16, 0, 0, 0, 254, 127, 0, 0, 0, 0, 0, 0, 0, 0];
        // BC3 face +X solid RGB565 green, all alpha selectors zero.
        let green = [
            255, 255, 0, 0, 0, 0, 0, 0, 0xe0, 0x07, 0xe0, 0x07, 0, 0, 0, 0,
        ];
        let mut cube = [0; 96];
        cube[..16].copy_from_slice(&green);
        let array = [255, 0, 0, 255, 0, 0, 128, 255];
        let sampler = RefGraphicsSampler::point_clamp();
        let textures = [
            RefGraphicsTexture {
                slot: 0,
                dimension: RefTextureDimension::D2,
                format: RefGraphicsTextureFormat::D32Float,
                width: 1,
                height: 1,
                mips: 1,
                bytes: &depth,
                sampler: RefGraphicsSampler {
                    comparison: Some(CompareFunction::Less),
                    ..sampler
                },
            },
            RefGraphicsTexture {
                slot: 1,
                dimension: RefTextureDimension::D2,
                format: RefGraphicsTextureFormat::Bc7Unorm,
                width: 4,
                height: 4,
                mips: 1,
                bytes: &bc7,
                sampler,
            },
            RefGraphicsTexture {
                slot: 2,
                dimension: RefTextureDimension::Cube,
                format: RefGraphicsTextureFormat::Bc3Unorm,
                width: 4,
                height: 4,
                mips: 1,
                bytes: &cube,
                sampler,
            },
            RefGraphicsTexture {
                slot: 3,
                dimension: RefTextureDimension::Array { layers: 2 },
                format: RefGraphicsTextureFormat::Rgba8Unorm,
                width: 1,
                height: 1,
                mips: 1,
                bytes: &array,
                sampler,
            },
        ];
        let target = RefColorTarget {
            format: RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear([9; 4]),
            blend: None,
            mask: [true; 4],
        };
        let targets = [
            target,
            RefColorTarget {
                format: RefColorFormat::R32Float,
                initial: RefAttachment::Clear(0.0_f32.to_le_bytes()),
                ..target
            },
        ];
        let scene = RefTranslatedDraw {
            vertex_shader: include_bytes!("../../../fixtures/rdna2/x9-varying-vs.bin"),
            pixel_shader: include_bytes!("../../../fixtures/rdna2/x9-shadow-main-ps.bin"),
            extent: [2, 2],
            positions: &positions,
            attributes: &attributes,
            indices: RefIndices::U16(&[0, 1, 2]),
            start_index: 0,
            index_count: 3,
            base_vertex: 0,
            instance_count: 1,
            start_instance_location: 0,
            instances: None,
            texture: None,
            sampled_textures: &textures,
            vertex_sampled_textures: &[],
            raster: Default::default(),
            vertex_constant_buffers: &[],
            pixel_constant_buffers: &[],
            colors: &targets,
            depth: None,
            stencil: None,
            scissor: None,
            front_counter_clockwise: false,
        };
        let output = render_translated_draw(&scene).unwrap();
        assert_eq!(output.colors[0], [[255, 128, 255, 255]; 4]);
        assert_eq!(output.colors[1], [(128.0_f32 / 255.0).to_le_bytes(); 4]);
        let rejected = [[0.125, 0.5, 0.0, 1.0]; 3];
        let output = render_translated_draw(&RefTranslatedDraw {
            attributes: &rejected,
            ..scene
        })
        .unwrap();
        assert_eq!(output.colors[0], [[9; 4]; 4]);
        assert_eq!(output.colors[1], [[0; 4]; 4]);
    }

    #[test]
    fn strip_restart_winding_and_top_left_coverage() {
        let positions = [
            [-1.0, 1.0, 0.5, 1.0],
            [-1.0, -1.0, 0.5, 1.0],
            [1.0, 1.0, 0.5, 1.0],
            [1.0, -1.0, 0.5, 1.0],
        ];
        let attributes = [[1.0, 0.0, 0.0, 1.0]; 4];
        let target = RefColorTarget {
            format: RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear([0; 4]),
            blend: None,
            mask: [true; 4],
        };
        // Two triangles tile a square with a diagonal through pixel centers.
        // The second strip triangle reverses its first two indices.
        let indices = [0u16, 1, 2, 3, u16::MAX, 0, 1, 2, 3];
        let mut scene = RefTranslatedDraw {
            vertex_shader: include_bytes!("../../../fixtures/rdna2/x9-varying-vs.bin"),
            pixel_shader: include_bytes!("../../../fixtures/rdna2/x9-varying-ps.bin"),
            extent: [2, 2],
            positions: &positions,
            attributes: &attributes,
            indices: RefIndices::U16(&indices),
            start_index: 0,
            index_count: indices.len(),
            base_vertex: 0,
            instance_count: 1,
            start_instance_location: 0,
            instances: None,
            texture: None,
            sampled_textures: &[],
            vertex_sampled_textures: &[],
            raster: RefRasterState {
                topology: RefPrimitiveTopology::TriangleStrip,
                cull: RefCullMode::Back,
                primitive_restart: true,
                ..Default::default()
            },
            vertex_constant_buffers: &[],
            pixel_constant_buffers: &[],
            colors: &[target],
            depth: None,
            stencil: None,
            scissor: None,
            front_counter_clockwise: true,
        };
        assert_eq!(
            primitives(&scene, indices.len(), positions.len()).unwrap(),
            [[0, 1, 2], [2, 1, 3], [0, 1, 2], [2, 1, 3]]
        );
        assert_eq!(
            render_translated_draw(&scene).unwrap().colors[0],
            [[255, 0, 0, 255]; 4]
        );
        scene.front_counter_clockwise = false;
        assert_eq!(
            render_translated_draw(&scene).unwrap().colors[0],
            [[0; 4]; 4]
        );
        scene.raster.cull = RefCullMode::Front;
        assert_eq!(
            render_translated_draw(&scene).unwrap().colors[0],
            [[255, 0, 0, 255]; 4]
        );
        scene.raster.primitive_restart = false;
        assert!(render_translated_draw(&scene).is_err());
    }

    #[test]
    fn cmpx_discard_precedes_attachment_operations() {
        let positions = [
            [-1.0, 1.0, 0.5, 1.0],
            [-1.0, -1.0, 0.5, 1.0],
            [1.0, 1.0, 0.5, 1.0],
        ];
        let attributes = [[1.0, 0.0, 0.0, 1.0]; 3];
        let mut shader = include_bytes!("../../../fixtures/rdna2/x9-varying-ps.bin").to_vec();
        // Native LLVM assembler: v_cmpx_lt_f32_e32 v8, v9. Every
        // interpolated pair is (1,0) so all covered lanes leave EXEC.
        let export_offset = shader.len() - 12;
        shader.splice(export_offset..export_offset, [0x08, 0x13, 0x22, 0x7c]);
        let face = RefStencilFace {
            compare: CompareFunction::Never,
            fail: RefStencilOperation::Replace,
            depth_fail: RefStencilOperation::Replace,
            pass: RefStencilOperation::Replace,
        };
        let scene = RefTranslatedDraw {
            vertex_shader: include_bytes!("../../../fixtures/rdna2/x9-varying-vs.bin"),
            pixel_shader: &shader,
            extent: [2, 2],
            positions: &positions,
            attributes: &attributes,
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
            raster: Default::default(),
            vertex_constant_buffers: &[],
            pixel_constant_buffers: &[],
            colors: &[RefColorTarget {
                format: RefColorFormat::Rgba8Unorm,
                initial: RefAttachment::Clear([19; 4]),
                blend: None,
                mask: [true; 4],
            }],
            depth: Some(RefDepthTarget {
                initial: RefAttachment::Clear(1.0),
                compare: CompareFunction::Always,
                write: true,
            }),
            stencil: Some(RefStencilTarget {
                initial: RefAttachment::Clear(0),
                reference: 7,
                read_mask: 255,
                write_mask: 255,
                front: face,
                back: face,
            }),
            scissor: None,
            front_counter_clockwise: false,
        };
        let output = render_translated_draw(&scene).unwrap();
        assert_eq!(output.colors[0], [[19; 4]; 4]);
        assert_eq!(output.depth.unwrap(), [1.0; 4]);
        assert_eq!(output.stencil.unwrap(), [0; 4]);
        // With no CMPX, covered fragments trigger the configured stencil fail.
        let output = render_translated_draw(&RefTranslatedDraw {
            pixel_shader: include_bytes!("../../../fixtures/rdna2/x9-varying-ps.bin"),
            ..scene
        })
        .unwrap();
        assert!(output.stencil.unwrap().contains(&7));
    }

    #[test]
    fn stencil_operations_cover_wrapping_saturation_and_write_masks() {
        use RefStencilOperation::*;
        for (operation, stored, expected) in [
            (Keep, 37, 37),
            (Zero, 37, 0),
            (Replace, 37, 142),
            (IncrementClamp, 255, 255),
            (IncrementClamp, 37, 38),
            (DecrementClamp, 0, 0),
            (DecrementClamp, 37, 36),
            (Invert, 0x53, 0xac),
            (IncrementWrap, 255, 0),
            (DecrementWrap, 0, 255),
            (IncrementWrap, 37, 38),
            (DecrementWrap, 37, 36),
        ] {
            assert_eq!(operation.apply(stored, 142, 0xff), expected);
        }
        assert_eq!(Replace.apply(0xa2, 0x5c, 0x0f), 0xac);
        assert_eq!(Invert.apply(0xa2, 0, 0xf0), 0x52);
        assert_eq!(Zero.apply(0xa2, 0, 0), 0xa2);
    }

    #[test]
    fn four_attachments_stage_constants_late_depth_and_scissor_survive_load() {
        use RefBlendFactor::{One, SourceAlpha, Zero as BlendZero};
        use RefBlendOperation::*;
        use RefStencilOperation::*;
        let positions = [
            [-2.0, -2.0, 0.25, 1.0],
            [6.0, -2.0, 0.25, 1.0],
            [-2.0, 6.0, 0.25, 1.0],
        ];
        // Positive area is clockwise in framebuffer coordinates. Reverse
        // index order to make this a front-facing triangle with default winding.
        let indices = [0_u16, 2, 1];
        let attributes = [[0.0; 4]; 3];
        let vertex_bytes =
            [0x10, 0x20, 0x30, 0x40].map(|offset| constant_bytes(offset, [0.0, 0.0, 0.125, 0.0]));
        let pixel_bytes = [
            constant_bytes(0, [1.0 / 256.0, 0.5, 0.75, 0.5]),
            constant_bytes(0x10, [1.0, 0.0, 0.25, 1.0]),
            constant_bytes(0x20, [0.75, 0.5, 0.25, 0.0]),
            constant_bytes(0x30, [0.0, 0.25, 0.5, 0.75]),
        ];
        let vertex_constant_buffers: [_; 4] = std::array::from_fn(|slot| RefConstantBuffer {
            slot: slot as u8,
            bytes: &vertex_bytes[slot],
        });
        let pixel_constant_buffers: [_; 4] = std::array::from_fn(|slot| RefConstantBuffer {
            slot: slot as u8,
            bytes: &pixel_bytes[slot],
        });
        let colors = [
            RefColorTarget {
                format: RefColorFormat::Rgba8Unorm,
                initial: RefAttachment::Clear([17; 4]),
                blend: Some(RefBlend {
                    source_rgb: SourceAlpha,
                    destination_rgb: BlendZero,
                    rgb_operation: Add,
                    source_alpha: One,
                    destination_alpha: BlendZero,
                    alpha_operation: Add,
                }),
                mask: [true, true, false, true],
            },
            RefColorTarget {
                format: RefColorFormat::Rgba8Unorm,
                initial: RefAttachment::Clear([31; 4]),
                blend: None,
                mask: [true, false, true, false],
            },
            RefColorTarget {
                format: RefColorFormat::Rgba8Unorm,
                initial: RefAttachment::Clear([32; 4]),
                blend: Some(RefBlend {
                    source_rgb: One,
                    destination_rgb: One,
                    rgb_operation: Subtract,
                    source_alpha: BlendZero,
                    destination_alpha: BlendZero,
                    alpha_operation: Max,
                }),
                mask: [true; 4],
            },
            RefColorTarget {
                format: RefColorFormat::Rgba8Unorm,
                initial: RefAttachment::Clear([47; 4]),
                blend: None,
                mask: [true; 4],
            },
        ];
        let stencil = RefStencilTarget {
            initial: RefAttachment::Clear(0xa3),
            reference: 0x13,
            read_mask: 0x0f,
            write_mask: 0xf0,
            front: RefStencilFace {
                compare: CompareFunction::Equal,
                fail: Zero,
                depth_fail: Invert,
                pass: Replace,
            },
            back: RefStencilFace {
                compare: CompareFunction::Never,
                fail: IncrementClamp,
                depth_fail: Keep,
                pass: Keep,
            },
        };
        let depth = RefDepthTarget {
            initial: RefAttachment::Clear(0.625),
            compare: CompareFunction::Less,
            write: true,
        };
        let scene = RefTranslatedDraw {
            vertex_shader: include_bytes!("../../../fixtures/rdna2/x9-mrt-cbv-vs.bin"),
            pixel_shader: include_bytes!("../../../fixtures/rdna2/x9-mrt4-depth-ps.bin"),
            extent: [4, 2],
            positions: &positions,
            attributes: &attributes,
            indices: RefIndices::U16(&indices),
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
            vertex_constant_buffers: &vertex_constant_buffers,
            pixel_constant_buffers: &pixel_constant_buffers,
            colors: &colors,
            depth: Some(depth),
            stencil: Some(stencil),
            scissor: Some(RefScissor {
                left: 1,
                top: 0,
                right: 3,
                bottom: 2,
            }),
            front_counter_clockwise: false,
        };
        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                instance_count: 0,
                start_instance_location: 100,
                instances: Some(&[]),
                ..scene
            })
            .unwrap()
            .colors,
            vec![
                vec![[17; 4]; 8],
                vec![[31; 4]; 8],
                vec![[32; 4]; 8],
                vec![[47; 4]; 8]
            ],
        );
        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                instance_count: 2,
                start_instance_location: 1,
                instances: Some(&[[0.0; 4]; 2]),
                ..scene
            }),
            Err(GraphicsRefError::Geometry),
        );

        let output = render_translated_draw(&scene).expect("four independent MRTs");
        // Raster z=.75 would fail against .625, but MRTZ=.5 must pass.
        // MRT0 R=(1/256)*.5 * 255 = .498..., rounds to 0, whereas
        // premature source quantization would round it up. MRT2 subtracts
        // 32/255 from each float RGB; its alpha max ignores factors.
        let expected = [
            [0, 64, 17, 128],
            [255, 31, 64, 31],
            [159, 96, 32, 32],
            [0, 64, 128, 191],
        ];
        for pixel in 0..8 {
            let covered = matches!(pixel % 4, 1 | 2);
            for target in 0..4 {
                assert_eq!(
                    output.colors[target][pixel],
                    if covered {
                        expected[target]
                    } else {
                        [[17; 4], [31; 4], [32; 4], [47; 4]][target]
                    }
                );
            }
            assert_eq!(
                output.depth.as_ref().unwrap()[pixel],
                if covered { 0.5 } else { 0.625 }
            );
            assert_eq!(
                output.stencil.as_ref().unwrap()[pixel],
                if covered { 0x13 } else { 0xa3 }
            );
        }
        // Make every vertex CBV observable independently of MRTZ. With clip
        // x shifted by 19/64, the left edge is x=-45/64 and the
        // diagonal is x=19/64-y. Pixel centers at x=-3/4,-1/4,1/4,3/4
        // and y=1/2,-1/2 therefore cover exactly these four locations.
        // Omitting any slot leaves at most 15/64 shift, changing both rows.
        let shifted_positions = [
            [-1.0, -1.0, 0.25, 1.0],
            [1.0, -1.0, 0.25, 1.0],
            [-1.0, 1.0, 0.25, 1.0],
        ];
        let shifts = [0.0625, 0.0703125, 0.078125, 0.0859375];
        let offsets = [0x10, 0x20, 0x30, 0x40];
        let shifted_bytes: [_; 4] = std::array::from_fn(|slot| {
            constant_bytes(offsets[slot], [shifts[slot], 0.0, 0.0, 0.0])
        });
        let shifted_bindings: [_; 4] = std::array::from_fn(|slot| RefConstantBuffer {
            slot: slot as u8,
            bytes: &shifted_bytes[slot],
        });
        let shifted_scene = RefTranslatedDraw {
            positions: &shifted_positions,
            vertex_constant_buffers: &shifted_bindings,
            depth: Some(RefDepthTarget {
                compare: CompareFunction::Always,
                ..depth
            }),
            stencil: None,
            scissor: None,
            ..scene
        };
        let check_coverage = |output: RefTranslatedDrawOutput, covered: [bool; 8]| {
            for (pixel, covered) in covered.into_iter().enumerate() {
                for (target, source) in expected.into_iter().enumerate() {
                    assert_eq!(
                        output.colors[target][pixel],
                        if covered {
                            source
                        } else {
                            [[17; 4], [31; 4], [32; 4], [47; 4]][target]
                        }
                    );
                }
                assert_eq!(
                    output.depth.as_ref().unwrap()[pixel],
                    if covered { 0.5 } else { 0.625 }
                );
            }
        };
        check_coverage(
            render_translated_draw(&shifted_scene).unwrap(),
            [false, true, false, false, false, true, true, true],
        );
        let zero = [0; 256];
        for slot in 0..4 {
            let mut omitted = shifted_bindings;
            omitted[slot].bytes = &zero;
            check_coverage(
                render_translated_draw(&RefTranslatedDraw {
                    vertex_constant_buffers: &omitted,
                    ..shifted_scene
                })
                .unwrap(),
                [true, false, false, false, true, true, true, false],
            );
        }

        let loaded_colors = std::array::from_fn::<_, 4, _>(|index| RefColorTarget {
            format: RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Load(&output.colors[index]),
            ..colors[index]
        });
        let loaded_depth = RefDepthTarget {
            initial: RefAttachment::Load(output.depth.as_ref().unwrap()),
            ..depth
        };
        let loaded_stencil = RefStencilTarget {
            initial: RefAttachment::Load(output.stencil.as_ref().unwrap()),
            ..stencil
        };
        let second = render_translated_draw(&RefTranslatedDraw {
            colors: &loaded_colors,
            depth: Some(loaded_depth),
            stencil: Some(loaded_stencil),
            ..scene
        })
        .unwrap();
        // Same MRTZ now fails Less against .5. No color/depth change, only
        // inversion of the upper nibble on depth failure.
        assert_eq!(second.colors, output.colors);
        assert_eq!(second.depth, output.depth);
        assert_eq!(
            second.stencil,
            Some(vec![0xa3, 0xe3, 0xe3, 0xa3, 0xa3, 0xe3, 0xe3, 0xa3])
        );
        let back = render_translated_draw(&RefTranslatedDraw {
            colors: &loaded_colors,
            depth: Some(loaded_depth),
            stencil: Some(RefStencilTarget {
                write_mask: 0xff,
                ..loaded_stencil
            }),
            front_counter_clockwise: true,
            ..scene
        })
        .unwrap();
        assert_eq!(back.colors, output.colors);
        assert_eq!(back.depth, output.depth);
        assert_eq!(
            back.stencil,
            Some(vec![0xa3, 0x14, 0x14, 0xa3, 0xa3, 0x14, 0x14, 0xa3])
        );

        let empty = render_translated_draw(&RefTranslatedDraw {
            colors: &loaded_colors,
            depth: Some(loaded_depth),
            stencil: Some(loaded_stencil),
            scissor: Some(RefScissor {
                left: 2,
                top: 0,
                right: 2,
                bottom: 2,
            }),
            ..scene
        })
        .unwrap();
        assert_eq!(empty, output);
        let empty_clear = render_translated_draw(&RefTranslatedDraw {
            scissor: Some(RefScissor {
                left: 0,
                top: 2,
                right: 4,
                bottom: 2,
            }),
            ..scene
        })
        .unwrap();
        assert_eq!(
            empty_clear.colors,
            vec![
                vec![[17; 4]; 8],
                vec![[31; 4]; 8],
                vec![[32; 4]; 8],
                vec![[47; 4]; 8]
            ]
        );
        assert_eq!(empty_clear.depth, Some(vec![0.625; 8]));
        assert_eq!(empty_clear.stencil, Some(vec![0xa3; 8]));

        let oversized = [0; 512];
        let too_long = [
            RefConstantBuffer {
                slot: 0,
                bytes: &oversized,
            },
            vertex_constant_buffers[1],
            vertex_constant_buffers[2],
            vertex_constant_buffers[3],
        ];
        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                vertex_constant_buffers: &too_long,
                ..scene
            }),
            Err(GraphicsRefError::ConstantBuffer)
        );

        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                vertex_shader: include_bytes!("../../../fixtures/rdna2/x9-constant-vs.bin"),
                ..scene
            }),
            Err(GraphicsRefError::ConstantBuffer)
        );

        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                colors: &colors[..3],
                ..scene
            }),
            Err(GraphicsRefError::Attachment)
        );
        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                depth: None,
                ..scene
            }),
            Err(GraphicsRefError::Depth)
        );
        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                vertex_constant_buffers: &vertex_constant_buffers[..3],
                ..scene
            }),
            Err(GraphicsRefError::ConstantBuffer)
        );
        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                pixel_constant_buffers: &pixel_constant_buffers[..3],
                ..scene
            }),
            Err(GraphicsRefError::ConstantBuffer)
        );
        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                colors: &[
                    RefColorTarget {
                        format: RefColorFormat::Rgba8Unorm,
                        initial: RefAttachment::Load(&[]),
                        ..colors[0]
                    },
                    colors[1],
                    colors[2],
                    colors[3]
                ],
                ..scene
            }),
            Err(GraphicsRefError::Attachment)
        );
        assert_eq!(
            render_translated_draw(&RefTranslatedDraw {
                scissor: Some(RefScissor {
                    left: 0,
                    top: 0,
                    right: 5,
                    bottom: 2
                }),
                ..scene
            }),
            Err(GraphicsRefError::Scissor)
        );
    }

    #[test]
    fn instanced_translated_mips_use_absolute_stream_indices() {
        // Each triangle covers the center of one pixel, with its X position
        // changed by the per-instance stream. Start at stream element one to
        // distinguish absolute indexing from indexing within the draw.
        let positions = [
            [-1.0, 0.25, 0.25, 1.0],
            [-0.5, 0.25, 0.25, 1.0],
            [-0.75, 0.875, 0.25, 1.0],
        ];
        let attributes = [[0.25, 0.25, 0.0, 1.0]; 3];
        let instances = [[0.0; 4], [0.5, 0.0, 0.0, 0.0], [1.0, 0.0, 1.0, 0.0]];
        let bytes = [
            255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 255,
        ];
        let bc1 = [0x1f, 0, 0, 0, 0, 0, 0, 0];
        let textures = [
            RefGraphicsTexture {
                slot: 0,
                dimension: RefTextureDimension::D2,
                format: RefGraphicsTextureFormat::Rgba8Unorm,
                width: 2,
                height: 2,
                mips: 2,
                bytes: &bytes,
                sampler: RefGraphicsSampler::point_clamp(),
            },
            RefGraphicsTexture {
                slot: 1,
                dimension: RefTextureDimension::D2,
                format: RefGraphicsTextureFormat::Bc1Unorm,
                width: 4,
                height: 4,
                mips: 1,
                bytes: &bc1,
                sampler: RefGraphicsSampler::point_clamp(),
            },
        ];
        let colors = [RefColorTarget {
            format: RefColorFormat::Rgba8Unorm,
            initial: RefAttachment::Clear([19; 4]),
            blend: None,
            mask: [true; 4],
        }; 2];
        let matrix = constant_bytes(0, [1.0, 0.0, 0.0, 1.0]);
        let offset = constant_bytes(0, [0.0; 4]);
        let constants = [
            RefConstantBuffer {
                slot: 0,
                bytes: &matrix,
            },
            RefConstantBuffer {
                slot: 1,
                bytes: &offset,
            },
        ];
        let scene = RefTranslatedDraw {
            vertex_shader: include_bytes!("../../../fixtures/rdna2/x9-instanced-vs.bin"),
            pixel_shader: include_bytes!("../../../fixtures/rdna2/x9-multi-sample-ps.bin"),
            extent: [4, 2],
            positions: &positions,
            attributes: &attributes,
            indices: RefIndices::U16(&[0, 1, 2]),
            start_index: 0,
            index_count: 3,
            base_vertex: 0,
            instance_count: 2,
            start_instance_location: 1,
            instances: Some(&instances),
            texture: None,
            sampled_textures: &textures,
            vertex_sampled_textures: &[],
            raster: RefRasterState::default(),
            vertex_constant_buffers: &constants,
            pixel_constant_buffers: &[],
            colors: &colors,
            depth: Some(RefDepthTarget {
                initial: RefAttachment::Clear(1.0),
                compare: CompareFunction::Less,
                write: true,
            }),
            stencil: None,
            scissor: None,
            front_counter_clockwise: false,
        };
        let output = render_translated_draw(&scene).unwrap();
        let mut expected0 = vec![[19; 4]; 8];
        expected0[1] = [255, 0, 0, 255];
        expected0[2] = [0, 255, 0, 255];
        assert_eq!(output.colors[0], expected0);
        let mut expected1 = vec![[19; 4]; 8];
        expected1[1] = [0, 0, 255, 255];
        expected1[2] = [0, 0, 255, 255];
        assert_eq!(output.colors[1], expected1);
        assert_eq!(
            output.depth.unwrap(),
            [1.0, 0.5, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0]
        );
        let id_output = render_translated_draw(&RefTranslatedDraw {
            pixel_shader: include_bytes!("../../../fixtures/rdna2/x9-instance-id-ps.bin"),
            sampled_textures: &[],
            colors: &colors[..1],
            depth: None,
            ..scene
        })
        .unwrap();
        let mut expected_ids = vec![[19; 4]; 8];
        expected_ids[1] = [32, 0, 0, 255];
        expected_ids[2] = [64, 0, 0, 255];
        assert_eq!(id_output.colors[0], expected_ids);
        let derivative_texture = [[255, 0, 0, 255]; 64]
            .into_iter()
            .chain([[0, 255, 0, 255]; 16])
            .flatten()
            .collect::<Vec<_>>();
        let gather_texture = [32, 0, 0, 255, 64, 0, 0, 255, 128, 0, 0, 255, 255, 0, 0, 255];
        let query_texture = [0; 40];
        let sampled = [
            RefGraphicsTexture {
                width: 8,
                height: 8,
                mips: 2,
                bytes: &derivative_texture,
                ..textures[0]
            },
            RefGraphicsTexture {
                slot: 1,
                width: 2,
                height: 2,
                mips: 1,
                bytes: &gather_texture,
                ..textures[0]
            },
            RefGraphicsTexture {
                slot: 2,
                width: 4,
                height: 2,
                mips: 2,
                bytes: &query_texture,
                ..textures[0]
            },
        ];
        let output = render_translated_draw(&RefTranslatedDraw {
            pixel_shader: include_bytes!(
                "../../../fixtures/rdna2/x9-sample-d-gather-resinfo-ps.bin"
            ),
            attributes: &[[0.5, 0.5, 0.0, 1.0]; 3],
            sampled_textures: &sampled,
            colors: &[colors[0]; 3],
            depth: None,
            ..scene
        })
        .unwrap();
        for (slot, expected) in [[0, 255, 0, 255], [128, 255, 64, 32], [128, 64, 255, 64]]
            .into_iter()
            .enumerate()
        {
            let mut pixels = vec![[19; 4]; 8];
            pixels[1] = expected;
            pixels[2] = expected;
            assert_eq!(output.colors[slot], pixels);
        }

        assert!(
            render_translated_draw(&RefTranslatedDraw {
                instances: None,
                ..scene
            })
            .is_err()
        );
    }

    #[test]
    fn translated_mvp_texture_depth_scene_matches_analytic_pixels_at_512() {
        // One oversized background triangle plus two foreground triangles.
        // The foreground rectangle is 255 pixels wide and 256 pixels high, so
        // its diagonal never passes through a pixel centre in a 512x512 target.
        let positions = [
            [-2.0, -2.0, 0.5, 1.0],
            [6.0, -2.0, 0.5, 1.0],
            [-2.0, 6.0, 0.5, 1.0],
            [-1.0, -1.0, 0.25, 1.0],
            [0.9921875, -1.0, 0.25, 1.0],
            [-1.0, 1.0, 0.25, 1.0],
            [0.9921875, 1.0, 0.25, 1.0],
        ];
        let attributes = [
            [0.0, 1.0, 0.0, 1.0],
            [2.0, 1.0, 0.0, 1.0],
            [0.0, -1.0, 0.0, 1.0],
            [0.75, 0.75, 0.0, 1.0],
            [0.75, 0.75, 0.0, 1.0],
            [0.75, 0.75, 0.0, 1.0],
            [0.75, 0.75, 0.0, 1.0],
        ];
        let indices = [0_u16, 1, 2, 3, 4, 5, 5, 4, 6];
        let mut matrix = [0_u8; 256];
        for (index, value) in [
            0.5_f32, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]
        .iter()
        .enumerate()
        {
            matrix[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        let texels = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let output = render_translated(&RefTranslatedScene {
            vertex_shader: include_bytes!("../../../fixtures/rdna2/x9-mvp-vs.bin"),
            pixel_shader: include_bytes!("../../../fixtures/rdna2/x9-sample-ps.bin"),
            extent: [512, 512],
            clear_color: [19, 43, 93, 251],
            positions: &positions,
            attributes: &attributes,
            indices: RefIndices::U16(&indices),
            start_index: 0,
            index_count: indices.len(),
            base_vertex: 0,
            texture: Some((&texels, 2, 2)),
            constant_buffers: &[RefConstantBuffer {
                slot: 0,
                bytes: &matrix,
            }],
            depth: Some(RefTranslatedDepth {
                clear: 1.0,
                compare: CompareFunction::Less,
                write: true,
            }),
        })
        .expect("execute translated scene on the CPU reference");

        assert_eq!(output.color.len(), 512 * 512);
        let depth = output.depth.as_ref().expect("depth output");
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let blue = [0, 0, 255, 255];
        let white = [255, 255, 255, 255];
        for y in 0..512 {
            for x in 0..512 {
                let foreground = (128..383).contains(&x) && (128..384).contains(&y);
                let expected = if foreground {
                    white
                } else if y < 256 {
                    if x < 256 { red } else { green }
                } else if x < 256 {
                    blue
                } else {
                    white
                };
                let slot = y * 512 + x;
                assert_eq!(output.color[slot], expected, "color at ({x}, {y})");
                assert_eq!(
                    depth[slot],
                    if foreground { 0.25 } else { 0.5 },
                    "depth at ({x}, {y})"
                );
            }
        }
    }
}
