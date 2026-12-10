// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded reference execution for the synthetic SM5 buffer and triangle contracts.

use crate::DxbcError;
use crate::decode::{
    ComponentSelection, Instruction, Operand, OperandModifier, Shader, ShaderStage,
};
use crate::dimensional_texture::{DimensionalTexture, FormattedTexture, TextureDimension};

const MAX_TEMPS: usize = 256;
const MAX_GROUP: usize = 256;
const MAX_TGSM_WORDS: usize = 8192;
const MAX_WORDS: usize = 65536;
pub const COMPUTE_SLOTS: usize = 8;
pub(crate) const MAX_STEPS: usize = 4096;
const MAX_INSTRUCTIONS: usize = 4096;
const MAX_TOTAL_STEPS: usize = 16 * 1024 * 1024;
pub(crate) const LOOP_LIMIT: usize = 256;
type Word4 = [u32; 4];

pub(crate) fn error(instruction: &Instruction, message: &str) -> DxbcError {
    DxbcError::new(instruction.offset, message)
}

pub(crate) fn literal_index(operand: &Operand, index: usize) -> Option<usize> {
    let index = operand.indices.get(index)?;
    if index.relative.is_some() {
        return None;
    }
    usize::try_from(index.immediate?).ok()
}

pub(crate) fn mask(operand: &Operand) -> u8 {
    match operand.components {
        ComponentSelection::Mask(mask) => mask,
        ComponentSelection::Select(component) => 1 << component,
        ComponentSelection::Scalar => 1,
        _ => 15,
    }
}

pub(crate) fn channels(operand: &Operand) -> [usize; 4] {
    match operand.components {
        ComponentSelection::Swizzle(components) => components.map(usize::from),
        ComponentSelection::Select(component) => [usize::from(component); 4],
        ComponentSelection::Scalar => [0; 4],
        _ => [0, 1, 2, 3],
    }
}

pub(crate) fn declaration(opcode: u16) -> bool {
    matches!(opcode, 88..=106 | 155..=162)
}

pub(crate) fn arity(opcode: u16) -> Option<usize> {
    Some(match opcode {
        2 | 7 | 18 | 21 | 22 | 48 | 58 | 62 | 190 => 0,
        3 | 8 | 13 | 31 => 1,
        11
        | 12
        | 26..=28
        | 40
        | 43
        | 54
        | 59
        | 64..=68
        | 75
        | 86
        | 121
        | 122..=125
        | 129..=131
        | 134..=136
        | 141
        | 178
        | 179 => 2,
        0
        | 1
        | 14..=17
        | 24
        | 29
        | 30
        | 32..=34
        | 36
        | 37
        | 39
        | 41
        | 42
        | 45
        | 49
        | 51
        | 52
        | 56
        | 57
        | 60
        | 61
        | 77
        | 79
        | 80
        | 83..=85
        | 87
        | 163..=166
        | 169..=171
        | 173..=177 => 3,
        35
        | 38
        | 50
        | 55
        | 69
        | 81
        | 82
        | 109
        | 138
        | 139
        | 167
        | 168
        | 172
        | 180..=184
        | 186..=189 => 4,
        70..=72 | 74 | 140 | 185 => 5,
        73 => 6,
        _ => return None,
    })
}

pub(crate) fn destinations(opcode: u16) -> usize {
    match opcode {
        38 | 77 | 81 => 2,
        2 | 3 | 7 | 8 | 13 | 18 | 21 | 22 | 31 | 48 | 58 | 62 | 164 | 166 | 168..=177 | 190 => 0,
        _ => 1,
    }
}

pub(crate) fn integer_operands(opcode: u16) -> bool {
    matches!(opcode, 1 | 30 | 32..=43 | 59 | 60 | 61 | 79..=85 | 87 | 131 | 134..=141 | 169..=177 | 180..=189)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VertexSystem {
    VertexId,
    InstanceId,
}

impl VertexSystem {
    pub(crate) fn index(self) -> usize {
        match self {
            Self::VertexId => 0,
            Self::InstanceId => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SharedRegion {
    pub base: usize,
    pub words: usize,
    pub stride: usize,
}

#[derive(Debug)]
pub(crate) struct Layout {
    pub stage: ShaderStage,
    pub temps: usize,
    pub group: usize,
    pub group_shape: [u32; 3],
    pub tgsm: usize,
    pub tgsm_regions: [SharedRegion; COMPUTE_SLOTS],
    pub raw_srv: [bool; COMPUTE_SLOTS],
    /// Homogeneous D3D resource return type for canonical DWORD4 buffer SRVs.
    pub typed_srv: [u8; COMPUTE_SLOTS],
    pub cbv: [usize; COMPUTE_SLOTS],
    pub structured: [usize; COMPUTE_SLOTS],
    pub raw_uav: [bool; COMPUTE_SLOTS],
    pub raw_uav_words_per_lane: [usize; COMPUTE_SLOTS],
    pub structured_uav: [usize; COMPUTE_SLOTS],
    pub counter_mask: u8,
    pub bound_compute: bool,
    pub compute_slots: bool,
    /// Declared SM5 resource dimensions (zero means undeclared).
    pub textures: [u8; COMPUTE_SLOTS],
    /// A texture is depth-sampled if used by sample_c or sample_c_lz.
    pub depth_textures: [Option<bool>; COMPUTE_SLOTS],
    /// Declared sampler modes: None undeclared, false ordinary, true comparison.
    pub samplers: [Option<bool>; COMPUTE_SLOTS],
    pub perspective: bool,
    pub flat: bool,
    pub interpolation: [u8; 8],
    pub derivatives: bool,
    pub quad_replay: bool,
    pub affine_lod: Vec<bool>,
    pub depth_output: bool,
    pub front_face: Option<usize>,
    inputs: [u8; 9],
    pub vertex_systems: [Option<VertexSystem>; 8],
    outputs: [u8; 9],
    thread_inputs: u64,
    pub jump: Vec<usize>,
}

impl Layout {
    pub(crate) fn has_comparison_sampler(&self) -> bool {
        self.samplers.contains(&Some(true))
    }

    pub(crate) fn tgsm_region(&self, operand: &Operand) -> SharedRegion {
        self.tgsm_regions[literal_index(operand, 0).expect("validated TGSM slot")]
    }

    pub(crate) fn structured_stride(&self, operand: &Operand) -> usize {
        match operand.kind {
            31 => self.tgsm_region(operand).stride,
            30 => literal_index(operand, 0)
                .and_then(|slot| self.structured_uav.get(slot))
                .copied()
                .unwrap_or(0),
            7 => literal_index(operand, 0)
                .and_then(|slot| self.structured.get(slot))
                .copied()
                .unwrap_or(0),
            _ => 0,
        }
    }

    pub(crate) fn uav_data_words(&self, slot: usize, packed_words: usize) -> usize {
        packed_words - usize::from(self.counter_mask & (1 << slot) != 0)
    }

    pub(crate) fn uav_mask(&self) -> u8 {
        (0..COMPUTE_SLOTS).fold(0, |mask, slot| {
            mask | (u8::from(self.raw_uav[slot] || self.structured_uav[slot] != 0) << slot)
        })
    }

    pub(crate) fn has_vertex_systems(&self) -> bool {
        self.vertex_systems.iter().any(Option::is_some)
    }

    pub(crate) fn vertex_system_component(&self, register: usize) -> usize {
        self.inputs[register].trailing_zeros() as usize
    }

    pub(crate) fn vertex_has_varying(&self) -> bool {
        self.outputs[1] == 15
    }

    pub(crate) fn links_varyings(&self, pixel: &Self) -> bool {
        pixel
            .interpolation
            .iter()
            .enumerate()
            .all(|(index, &mode)| {
                mode == 0 || self.outputs[index + 1] & pixel.inputs[index] == pixel.inputs[index]
            })
    }

    pub(crate) fn extended_vertex_inputs(&self) -> bool {
        (2..8).any(|index| self.inputs[index] != 0 && self.vertex_systems[index].is_none())
    }

    pub(crate) fn pixel_target_count(&self) -> Option<usize> {
        let count = self.outputs.iter().take_while(|&&mask| mask == 15).count();
        self.outputs[count..]
            .iter()
            .all(|&mask| mask == 0)
            .then_some(count)
    }
}

#[derive(Clone, Copy)]
enum Block {
    If(usize),
    Else(usize),
    Loop(usize),
}

fn validate_operand(
    instruction: &Instruction,
    operand: &Operand,
    layout: &Layout,
    stage: ShaderStage,
    destination: bool,
) -> Result<(), DxbcError> {
    let bad = || error(instruction, "unsupported or undeclared operand");
    let register = literal_index(operand, 0);
    if channels(operand).iter().any(|&channel| channel >= 4) {
        return Err(bad());
    }
    if operand.extensions.iter().any(|value| value & 0x3c000 != 0) {
        return Err(error(
            instruction,
            "minimum-precision and non-uniform operands are unsupported",
        ));
    }
    if operand.kind == 36
        && !matches!(
            operand.components,
            ComponentSelection::Scalar | ComponentSelection::Select(0)
        )
    {
        return Err(bad());
    }
    if destination && !matches!(operand.kind, 0 | 2 | 12 | 13) {
        return Err(bad());
    }
    match operand.kind {
        0 if operand.indices.len() == 1 && register.is_some_and(|r| r < layout.temps) => {}
        1 if stage != ShaderStage::Compute
            && operand.indices.len() == 1
            && register.is_some_and(|r| r < if stage == ShaderStage::Vertex { 8 } else { 9 }) => {}
        2 if stage != ShaderStage::Compute
            && operand.indices.len() == 1
            && register.is_some_and(|r| r < if stage == ShaderStage::Vertex { 9 } else { 4 }) => {}
        4 if !destination
            && operand.indices.is_empty()
            && matches!(operand.immediate.len(), 1 | 4) => {}
        6 if operand.indices.len() == 1
            && register
                .is_some_and(|slot| layout.samplers.get(slot).is_some_and(Option::is_some)) => {}
        7 if operand.indices.len() == 1
            && register.is_some_and(|r| {
                layout.structured.get(r).copied().unwrap_or(0) != 0
                    || layout.raw_srv.get(r).copied().unwrap_or(false)
                    || layout.typed_srv.get(r).copied().unwrap_or(0) != 0
                    || layout
                        .textures
                        .get(r)
                        .is_some_and(|&dimension| dimension != 0)
            }) => {}
        8 if !destination
            && operand.indices.len() == 2
            && register.is_some_and(|r| layout.cbv.get(r).is_some_and(|&count| count > 0)) =>
        {
            let count = layout.cbv[register.expect("validated constant slot")];
            if let Some(index) = literal_index(operand, 1) {
                if index >= count {
                    return Err(bad());
                }
            } else if let Some(relative) = &operand.indices[1].relative {
                // Permit ordinary temp-register relative indexing, with checked addition.
                if relative.kind != 0
                    || relative.indices.len() != 1
                    || operand.indices[1]
                        .immediate
                        .is_some_and(|value| value > count as u64)
                {
                    return Err(bad());
                }
                validate_operand(instruction, relative, layout, stage, false)?;
            } else {
                return Err(bad());
            }
        }
        12 if destination
            && stage == ShaderStage::Pixel
            && layout.depth_output
            && operand.indices.is_empty()
            && matches!(
                operand.components,
                ComponentSelection::Scalar | ComponentSelection::Mask(1)
            ) => {}
        13 if destination && operand.indices.is_empty() => {}
        30 if operand.indices.len() == 1
            && register.is_some_and(|r| {
                layout.raw_uav.get(r).copied().unwrap_or(false)
                    || layout.structured_uav.get(r).copied().unwrap_or(0) != 0
            }) => {}
        31 if operand.indices.len() == 1
            && register.is_some_and(|r| {
                layout
                    .tgsm_regions
                    .get(r)
                    .is_some_and(|region| region.words != 0)
            }) => {}
        32..=34 | 36 if stage == ShaderStage::Compute && operand.indices.is_empty() => {}
        _ => return Err(bad()),
    }
    if operand.kind == 1 && layout.inputs[register.ok_or_else(bad)?] == 0
        || operand.kind == 2 && layout.outputs[register.ok_or_else(bad)?] == 0
        || matches!(operand.kind, 32..=34 | 36) && layout.thread_inputs & (1 << operand.kind) == 0
    {
        return Err(bad());
    }
    if destination
        && operand.kind == 2
        && mask(operand) & !layout.outputs[register.ok_or_else(bad)?] != 0
    {
        return Err(bad());
    }
    if destination && operand.modifier != OperandModifier::None {
        return Err(bad());
    }
    if destination
        && operand.kind != 13
        && !matches!(
            operand.components,
            ComponentSelection::Mask(1..=15) | ComponentSelection::Scalar
        )
    {
        return Err(bad());
    }
    Ok(())
}

fn declare_register(ins: &Instruction, registers: &mut [u8], kind: u8) -> Result<(), DxbcError> {
    let bad = || error(ins, "invalid or overlapping stage register declaration");
    let operand = ins
        .operands
        .first()
        .filter(|op| op.kind == kind && op.indices.len() == 1)
        .ok_or_else(bad)?;
    let index = literal_index(operand, 0).ok_or_else(bad)?;
    let target = registers.get_mut(index).ok_or_else(bad)?;
    if !matches!(operand.components, ComponentSelection::Mask(1..=15))
        || *target & mask(operand) != 0
    {
        return Err(bad());
    }
    *target |= mask(operand);
    Ok(())
}

pub(crate) fn validate(shader: &Shader) -> Result<Layout, DxbcError> {
    validate_with_profile(shader, false)
}

pub(crate) fn validate_with_profile(
    shader: &Shader,
    bound_compute: bool,
) -> Result<Layout, DxbcError> {
    validate_profile(shader, bound_compute, false, false)
}

pub(crate) fn validate_compute_slots(shader: &Shader) -> Result<Layout, DxbcError> {
    validate_profile(shader, true, true, false)
}

pub(crate) fn validate_graphics_bound(shader: &Shader) -> Result<Layout, DxbcError> {
    validate_profile(shader, false, false, true)
}

fn validate_profile(
    shader: &Shader,
    bound_compute: bool,
    compute_slots: bool,
    graphics_slots: bool,
) -> Result<Layout, DxbcError> {
    if shader.instructions.len() > MAX_INSTRUCTIONS {
        return Err(DxbcError::new(0, "shader exceeds instruction count limit"));
    }
    if shader.major != 5
        || shader.minor != 0
        || !matches!(
            shader.stage,
            ShaderStage::Compute | ShaderStage::Vertex | ShaderStage::Pixel
        )
    {
        return Err(DxbcError::new(
            0,
            "execution requires cs_5_0, vs_5_0 or ps_5_0",
        ));
    }
    let mut layout = Layout {
        stage: shader.stage,
        temps: 0,
        group: 0,
        group_shape: [1; 3],
        tgsm: 0,
        tgsm_regions: [SharedRegion::default(); COMPUTE_SLOTS],
        raw_srv: [false; COMPUTE_SLOTS],
        typed_srv: [0; COMPUTE_SLOTS],
        cbv: [0; COMPUTE_SLOTS],
        structured: [0; COMPUTE_SLOTS],
        raw_uav: [false; COMPUTE_SLOTS],
        raw_uav_words_per_lane: [1; COMPUTE_SLOTS],
        structured_uav: [0; COMPUTE_SLOTS],
        counter_mask: 0,
        bound_compute,
        compute_slots,
        textures: [0; COMPUTE_SLOTS],
        depth_textures: [None; COMPUTE_SLOTS],
        samplers: [None; COMPUTE_SLOTS],
        perspective: true,
        flat: false,
        interpolation: [0; 8],
        derivatives: false,
        quad_replay: false,
        affine_lod: vec![false; shader.instructions.len()],
        depth_output: false,
        front_face: None,
        inputs: [0; 9],
        vertex_systems: [None; 8],
        outputs: [0; 9],
        thread_inputs: 0,
        jump: vec![0; shader.instructions.len()],
    };
    let mut stack = Vec::new();
    let mut body = false;
    let mut seen_temps = false;
    let mut counter_ops = [0u16; COMPUTE_SLOTS];
    let mut returned = false;
    let mut seen_discard = false;
    let mut replay_prefix = true;
    for (pc, ins) in shader.instructions.iter().enumerate() {
        if declaration(ins.opcode) {
            if body {
                return Err(error(ins, "declaration after executable code"));
            }
            if !ins.extensions.is_empty() || ins.operands.iter().any(|op| !op.extensions.is_empty())
            {
                return Err(error(ins, "unsupported declaration extension"));
            }
            let operand = ins.operands.first();
            let shared_slot = operand
                .filter(|op| op.kind == 31 && op.indices.len() == 1)
                .and_then(|op| literal_index(op, 0))
                .filter(|&slot| slot < COMPUTE_SLOTS);
            let binding_slot = |kind| {
                operand
                    .filter(|op| op.kind == kind)
                    .and_then(|op| literal_index(op, 0))
                    .filter(|&slot| {
                        slot < if compute_slots && shader.stage == ShaderStage::Compute
                            || graphics_slots && shader.stage != ShaderStage::Compute
                        {
                            COMPUTE_SLOTS
                        } else {
                            1
                        }
                    })
            };
            match ins.opcode {
                104 if !seen_temps && ins.data.len() == 1 && ins.data[0] as usize <= MAX_TEMPS => {
                    layout.temps = ins.data[0] as usize;
                    seen_temps = true;
                }
                155 if shader.stage == ShaderStage::Compute
                    && layout.group == 0
                    && ins.data.len() == 3
                    && (bound_compute || ins.data[1..] == [1, 1])
                    && ins.data.iter().all(|&dim| dim > 0)
                    && ins
                        .data
                        .iter()
                        .try_fold(1u32, |a, b| a.checked_mul(*b))
                        .is_some_and(|count| count <= MAX_GROUP as u32) =>
                {
                    layout.group_shape = ins.data.as_slice().try_into().expect("three dimensions");
                    layout.group = ins.data.iter().product::<u32>() as usize
                }
                159 | 160 if shader.stage == ShaderStage::Compute => {
                    let slot = shared_slot
                        .filter(|&slot| layout.tgsm_regions[slot].words == 0)
                        .ok_or_else(|| error(ins, "invalid or duplicate TGSM slot"))?;
                    let (bytes, stride) = match (ins.opcode, ins.data.as_slice()) {
                        (159, [bytes]) => (*bytes, 0),
                        (160, [stride, count]) if stride.is_multiple_of(4) => (
                            stride
                                .checked_mul(*count)
                                .ok_or_else(|| error(ins, "TGSM allocation overflow"))?,
                            *stride,
                        ),
                        _ => return Err(error(ins, "invalid TGSM allocation")),
                    };
                    let words = bytes as usize / 4;
                    if bytes == 0
                        || !bytes.is_multiple_of(4)
                        || layout.tgsm + words > MAX_TGSM_WORDS
                    {
                        return Err(error(ins, "TGSM allocation exceeds shared memory budget"));
                    }
                    layout.tgsm_regions[slot] = SharedRegion {
                        base: layout.tgsm,
                        words,
                        stride: stride as usize,
                    };
                    layout.tgsm += words;
                }
                161 if (shader.stage == ShaderStage::Compute || graphics_slots)
                    && binding_slot(7).is_some_and(|slot| {
                        layout.structured[slot] == 0
                            && !layout.raw_srv[slot]
                            && layout.textures[slot] == 0
                            && layout.typed_srv[slot] == 0
                    })
                    && operand.is_some_and(|op| op.indices.len() == 1)
                    && ins.controls == 0 =>
                {
                    layout.raw_srv[binding_slot(7).expect("validated slot")] = true;
                }
                89 if (shader.stage != ShaderStage::Pixel || graphics_slots)
                    && binding_slot(8).is_some_and(|slot| layout.cbv[slot] == 0)
                    && operand.is_some_and(|op| op.indices.len() == 2) =>
                {
                    let slot = binding_slot(8).expect("validated slot");
                    layout.cbv[slot] = operand
                        .and_then(|op| literal_index(op, 1))
                        .filter(|&len| (1..=4096).contains(&len))
                        .ok_or_else(|| error(ins, "invalid constant buffer size"))?;
                }
                162 if (shader.stage == ShaderStage::Compute || graphics_slots)
                    && binding_slot(7).is_some_and(|slot| {
                        layout.structured[slot] == 0
                            && !layout.raw_srv[slot]
                            && layout.textures[slot] == 0
                            && layout.typed_srv[slot] == 0
                    })
                    && operand.is_some_and(|op| op.indices.len() == 1)
                    && valid_structure_stride(&ins.data)
                    && (layout.bound_compute || graphics_slots || ins.data[0] == 4) =>
                {
                    layout.structured[binding_slot(7).expect("validated slot")] =
                        ins.data[0] as usize
                }
                157 if (shader.stage == ShaderStage::Compute
                    || graphics_slots
                        && shader.stage == ShaderStage::Pixel
                        && ins.controls == 0)
                    && binding_slot(30).is_some_and(|slot| {
                        !layout.raw_uav[slot] && layout.structured_uav[slot] == 0
                    })
                    && operand.is_some_and(|op| op.indices.len() == 1) =>
                {
                    layout.raw_uav[binding_slot(30).expect("validated slot")] = true
                }
                158 if (shader.stage == ShaderStage::Compute && layout.bound_compute
                    || graphics_slots
                        && shader.stage == ShaderStage::Pixel
                        && ins.controls == 0)
                    && binding_slot(30).is_some_and(|slot| {
                        !layout.raw_uav[slot] && layout.structured_uav[slot] == 0
                    })
                    && operand.is_some_and(|op| op.indices.len() == 1)
                    && (ins.controls == 0 || (compute_slots && ins.controls == 0x0080_0000))
                    && valid_structure_stride(&ins.data) =>
                {
                    let slot = binding_slot(30).expect("validated slot");
                    layout.structured_uav[slot] = ins.data[0] as usize;
                    if ins.controls != 0 {
                        layout.counter_mask |= 1 << slot;
                    }
                }
                88 if (layout.bound_compute && shader.stage == ShaderStage::Compute
                    || graphics_slots)
                    && ins.controls == 1 << 11
                    && binding_slot(7).is_some_and(|slot| {
                        layout.textures[slot] == 0
                            && layout.structured[slot] == 0
                            && !layout.raw_srv[slot]
                            && layout.typed_srv[slot] == 0
                    })
                    && operand.is_some_and(|op| op.indices.len() == 1)
                    && matches!(
                        ins.data.as_slice(),
                        [0x1111 | 0x2222 | 0x3333 | 0x4444 | 0x5555]
                    ) =>
                {
                    let slot = binding_slot(7).expect("validated typed buffer slot");
                    layout.typed_srv[slot] = (ins.data[0] & 15) as u8;
                }
                88 if (shader.stage == ShaderStage::Pixel || graphics_slots || compute_slots)
                    && binding_slot(7).is_some_and(|slot| {
                        layout.textures[slot] == 0
                            && layout.structured[slot] == 0
                            && !layout.raw_srv[slot]
                            && layout.typed_srv[slot] == 0
                    })
                    && operand.is_some_and(|op| op.indices.len() == 1)
                    && (if graphics_slots || compute_slots {
                        matches!((ins.controls >> 11) & 31, 2 | 3 | 5 | 6 | 8)
                    } else {
                        (ins.controls >> 11) & 31 == 3
                    })
                    && ins.data.as_slice() == [0x5555] =>
                {
                    layout.textures[binding_slot(7).expect("validated texture slot")] =
                        ((ins.controls >> 11) & 31) as u8;
                }
                90 if (shader.stage == ShaderStage::Pixel || graphics_slots || compute_slots)
                    && binding_slot(6).is_some_and(|slot| layout.samplers[slot].is_none())
                    && operand.is_some_and(|op| op.indices.len() == 1)
                    && matches!(ins.controls, 0 | 0x800) =>
                {
                    layout.samplers[binding_slot(6).expect("validated sampler slot")] =
                        Some(ins.controls == 0x800);
                }
                98 if shader.stage == ShaderStage::Pixel => {
                    let (perspective, flat) = match (ins.controls >> 11) & 15 {
                        1 => (false, true),
                        2 => (true, false),
                        4 => (false, false),
                        _ => return Err(error(ins, "unsupported interpolation mode")),
                    };
                    let index = operand
                        .and_then(|op| literal_index(op, 0))
                        .filter(|&index| index < if graphics_slots { 8 } else { 1 })
                        .ok_or_else(|| error(ins, "invalid interpolation register"))?;
                    let mode = ((ins.controls >> 11) & 15) as u8;
                    if layout.interpolation[index] != 0 && layout.interpolation[index] != mode
                        || layout.front_face == Some(index)
                    {
                        return Err(error(
                            ins,
                            "mixed interpolation modes in one input register",
                        ));
                    }
                    declare_register(ins, &mut layout.inputs, 1)?;
                    layout.interpolation[index] = mode;
                    if index == 0 {
                        layout.perspective = perspective;
                        layout.flat = flat;
                    }
                }
                99 | 100 if shader.stage == ShaderStage::Pixel => {
                    let register = operand
                        .filter(|op| op.kind == 1 && mask(op) == 1)
                        .and_then(|op| literal_index(op, 0))
                        .filter(|&register| {
                            register < layout.inputs.len() && (graphics_slots || register == 1)
                        })
                        .ok_or_else(|| error(ins, "invalid front-face register"))?;
                    if layout.front_face.is_some()
                        || layout.inputs[register] != 0
                        || ins.data.as_slice() != [9]
                    {
                        return Err(error(
                            ins,
                            "front-face requires a dedicated scalar register",
                        ));
                    }
                    declare_register(ins, &mut layout.inputs, 1)?;
                    layout.front_face = Some(register);
                }
                95 if shader.stage == ShaderStage::Vertex => {
                    if operand
                        .and_then(|op| literal_index(op, 0))
                        .is_some_and(|slot| slot < 8 && layout.vertex_systems[slot].is_some())
                    {
                        return Err(error(
                            ins,
                            "vertex system values require a dedicated register",
                        ));
                    }
                    declare_register(
                        ins,
                        &mut layout.inputs[..if graphics_slots { 8 } else { 2 }],
                        1,
                    )?
                }
                96 | 97 if shader.stage == ShaderStage::Vertex => {
                    let system = match ins.data.as_slice() {
                        [6] => VertexSystem::VertexId,
                        [8] => VertexSystem::InstanceId,
                        _ => return Err(error(ins, "unsupported vertex system value")),
                    };
                    let slot = operand
                        .and_then(|op| literal_index(op, 0))
                        .filter(|&slot| slot < 8)
                        .ok_or_else(|| error(ins, "invalid vertex system register"))?;
                    if layout.inputs[slot] != 0
                        || layout.vertex_systems.contains(&Some(system))
                        || !operand.is_some_and(|op| mask(op).is_power_of_two())
                    {
                        return Err(error(
                            ins,
                            "vertex system values require unique scalar registers",
                        ));
                    }
                    declare_register(ins, &mut layout.inputs, 1)?;
                    layout.vertex_systems[slot] = Some(system);
                }
                95 if shader.stage == ShaderStage::Compute => {
                    let op = operand
                        .filter(|op| matches!(op.kind, 32..=34 | 36) && op.indices.is_empty())
                        .ok_or_else(|| error(ins, "invalid thread ID declaration"))?;
                    if layout.thread_inputs & (1 << op.kind) != 0 {
                        return Err(error(ins, "duplicate thread ID declaration"));
                    }
                    layout.thread_inputs |= 1 << op.kind;
                }
                101 if shader.stage == ShaderStage::Pixel => {
                    if operand.is_some_and(|op| {
                        op.kind == 12
                            && op.indices.is_empty()
                            && matches!(
                                op.components,
                                ComponentSelection::Scalar | ComponentSelection::Mask(1)
                            )
                    }) {
                        if layout.depth_output {
                            return Err(error(ins, "duplicate depth output declaration"));
                        }
                        layout.depth_output = true;
                    } else {
                        declare_register(ins, &mut layout.outputs[..4], 2)?
                    }
                }
                101 if shader.stage == ShaderStage::Vertex
                    && operand
                        .and_then(|op| literal_index(op, 0))
                        .is_some_and(|index| {
                            (1..if graphics_slots { 9 } else { 2 }).contains(&index)
                        }) =>
                {
                    declare_register(ins, &mut layout.outputs, 2)?
                }
                103 if shader.stage == ShaderStage::Vertex
                    && operand.and_then(|op| literal_index(op, 0)) == Some(0)
                    && ins.data.as_slice() == [1] =>
                {
                    declare_register(ins, &mut layout.outputs, 2)?
                }
                106 => {}
                _ => {
                    return Err(error(
                        ins,
                        "unsupported declaration in synthetic execution profile",
                    ));
                }
            }
            continue;
        }
        body = true;
        if returned {
            return Err(error(ins, "instructions after final ret"));
        }
        if !ins.extensions.is_empty() || !ins.data.is_empty() {
            return Err(error(
                ins,
                "unsupported instruction extension or trailing data",
            ));
        }
        if arity(ins.opcode) != Some(ins.operands.len()) {
            return Err(error(ins, "unsupported opcode or invalid operand count"));
        }
        let allowed_controls = match ins.opcode {
            3 | 8 | 13 | 31 => 1 << 18,
            190 => 0x7800,
            61 => 0x1800,
            0
            | 11
            | 12
            | 14..=17
            | 26
            | 50..=52
            | 54..=56
            | 64..=68
            | 69..=75
            | 109
            | 77
            | 122..=125
            | 129 => 1 << 13,
            _ => 0,
        };
        if ins.controls & !allowed_controls != 0 {
            return Err(error(ins, "unsupported instruction control bits"));
        }
        for (index, operand) in ins.operands.iter().enumerate() {
            validate_operand(
                ins,
                operand,
                &layout,
                shader.stage,
                index < destinations(ins.opcode),
            )?;
        }
        match ins.opcode {
            31 => stack.push(Block::If(pc)),
            18 => {
                let Some(Block::If(start)) = stack.pop() else {
                    return Err(error(ins, "else without matching if"));
                };
                layout.jump[start] = pc + 1;
                stack.push(Block::Else(pc));
            }
            21 => {
                let Some(Block::If(start) | Block::Else(start)) = stack.pop() else {
                    return Err(error(ins, "endif without matching if"));
                };
                layout.jump[start] = pc + 1;
            }
            48 => stack.push(Block::Loop(pc)),
            22 => {
                let Some(Block::Loop(start)) = stack.pop() else {
                    return Err(error(ins, "endloop without matching loop"));
                };
                layout.jump[pc] = start + 1;
                layout.jump[start] = pc + 1;
            }
            2 | 3 | 7 | 8 if !stack.iter().any(|block| matches!(block, Block::Loop(_))) => {
                return Err(error(ins, "loop transfer outside loop"));
            }
            62 if stack.is_empty() => returned = true,
            62 => return Err(error(ins, "ret inside structured block is unsupported")),
            13 if shader.stage != ShaderStage::Pixel => {
                return Err(error(ins, "discard outside pixel stage"));
            }
            13 => seen_discard = true,
            11 | 12 | 122..=125 => {
                let source = &ins.operands[1];
                let direct = direct_varying(source, &layout).is_some();
                if shader.stage != ShaderStage::Pixel
                    || !stack.is_empty()
                    || seen_discard
                    || !matches!(source.kind, 0 | 1 | 4 | 8)
                    || source.kind == 1
                        && literal_index(source, 0).is_none_or(|index| {
                            layout
                                .interpolation
                                .get(index)
                                .is_none_or(|&mode| mode == 0)
                        })
                    || !graphics_slots && !direct
                {
                    return Err(error(
                        ins,
                        "derivatives require a top-level numeric source before discard",
                    ));
                }
                layout.derivatives = true;
                layout.quad_replay |= !direct;
            }
            190 if shader.stage != ShaderStage::Compute
                || !stack.is_empty()
                || !matches!(ins.controls, 0x1800 | 0x3800 | 0x5800 | 0x7800) =>
            {
                return Err(error(
                    ins,
                    "barriers must be group-wide top-level thread synchronizations",
                ));
            }
            45 if ins.operands[2].kind != 7
                || literal_index(&ins.operands[2], 0)
                    .is_none_or(|slot| layout.typed_srv.get(slot).copied().unwrap_or(0) == 0) =>
            {
                return Err(error(ins, "ld requires a declared typed Buffer SRV"));
            }
            163..=164 => {
                return Err(error(
                    ins,
                    "typed resource access outside the execution profile",
                ));
            }
            165..=189
                if shader.stage != ShaderStage::Compute
                    && !(graphics_slots
                        && (matches!(ins.opcode, 165 | 167)
                            || shader.stage == ShaderStage::Pixel
                                && matches!(ins.opcode, 166 | 168..=177 | 180..=189))) =>
            {
                return Err(error(ins, "compute resource operation in graphics"));
            }
            61 | 69..=74 | 109
                if shader.stage != ShaderStage::Pixel
                    && !((graphics_slots || compute_slots)
                        && matches!(ins.opcode, 61 | 71..=73)) =>
            {
                return Err(error(ins, "sampling outside pixel stage"));
            }
            61 | 73 | 74 | 109 if !graphics_slots && !compute_slots => {
                return Err(error(
                    ins,
                    "advanced texture operations require bound resource slots",
                ));
            }
            121 if shader.stage != ShaderStage::Compute && !graphics_slots => {
                return Err(error(ins, "bufinfo requires compute buffer resources"));
            }
            _ => {}
        }
        if stack.len() > 32 {
            return Err(error(ins, "structured control flow depth exceeds 32"));
        }
        if matches!(ins.opcode, 178 | 179) {
            let resource = &ins.operands[1];
            let slot = literal_index(resource, 0)
                .filter(|&slot| slot < COMPUTE_SLOTS)
                .ok_or_else(|| error(ins, "invalid counter UAV slot"))?;
            if resource.kind != 30
                || layout.counter_mask & (1 << slot) == 0
                || !(ins.operands[0].kind == 13 || mask(&ins.operands[0]).is_power_of_two())
                || (counter_ops[slot] != 0 && counter_ops[slot] != ins.opcode)
            {
                return Err(error(
                    ins,
                    "counter operations require an order-preserving UAV and one operation kind",
                ));
            }
            counter_ops[slot] = ins.opcode;
        }
        if matches!(ins.opcode,165..=177|180..=189) {
            let component = |i: usize| &ins.operands[i];
            let raw = |op: &Operand| match op.kind {
                7 => literal_index(op, 0).is_some_and(|slot| layout.raw_srv[slot]),
                30 => literal_index(op, 0).is_some_and(|slot| layout.raw_uav[slot]),
                31 => layout.tgsm_region(op).stride == 0,
                _ => false,
            };
            let structured = |op: &Operand| layout.structured_stride(op) != 0;
            let atomic_resource =
                |op: &Operand| matches!(op.kind, 30 | 31) && (raw(op) || structured(op));
            let writable = |op: &Operand| {
                matches!(op.kind, 30 | 31)
                    && matches!(
                        op.components,
                        ComponentSelection::Mask(1 | 3 | 7 | 15) | ComponentSelection::Scalar
                    )
            };
            let valid = match ins.opcode {
                165 => raw(component(2)),
                166 => raw(component(0)) && writable(component(0)),
                167 => structured(component(3)),
                168 => structured(component(0)) && writable(component(0)),
                169..=177 => atomic_resource(component(0)),
                180..=189 => {
                    atomic_resource(component(1))
                        && (component(0).kind == 13 || mask(component(0)).is_power_of_two())
                }
                _ => false,
            };
            if !valid {
                return Err(error(
                    ins,
                    "resource access does not match the bounded binding layout",
                ));
            }
            if ins.opcode == 166 && component(0).kind == 30 && shader.stage == ShaderStage::Compute
            {
                let width = mask(component(0)).count_ones() as usize;
                if width > 1 && !layout.bound_compute {
                    return Err(error(ins, "multiword raw UAV stores require bound compute"));
                }
                let slot = literal_index(component(0), 0).expect("validated raw UAV");
                layout.raw_uav_words_per_lane[slot] =
                    layout.raw_uav_words_per_lane[slot].max(width);
            }
        }
        for (index, operand) in ins.operands.iter().enumerate() {
            let expected_resource = matches!(
                (ins.opcode, index),
                (45 | 165, 2)
                    | (166 | 168, 0)
                    | (167, 3)
                    | (169..=177, 0)
                    | (178..=189, 1)
                    | (69..=74 | 109, 2 | 3)
                    | (61, 2)
                    | (121, 1)
            );
            if expected_resource
                && matches!(operand.kind, 6 | 7 | 30 | 31)
                && operand.modifier != OperandModifier::None
            {
                return Err(error(ins, "resource operand modifier is unsupported"));
            }
            if !expected_resource && matches!(operand.kind, 6 | 7 | 30 | 31) {
                return Err(error(ins, "resource operand in a numeric position"));
            }
        }
        if matches!(ins.opcode, 69..=74 | 109) {
            if ins.operands[2].kind != 7 || ins.operands[3].kind != 6 {
                return Err(error(ins, "sample requires a declared texture and sampler"));
            }
            let texture = literal_index(&ins.operands[2], 0).expect("validated texture slot");
            if layout.textures[texture] == 0 {
                return Err(error(ins, "sampling requires a texture SRV"));
            }
            let sampler = literal_index(&ins.operands[3], 0).expect("validated sampler slot");
            let comparison = matches!(ins.opcode, 70 | 71);
            if layout.samplers[sampler] != Some(comparison) {
                return Err(error(ins, "sampling opcode and sampler mode disagree"));
            }
            if matches!(ins.opcode, 73 | 74 | 109) && layout.textures[texture] != 3 {
                return Err(error(
                    ins,
                    "gradient or gather sampling currently requires Texture2D",
                ));
            }
            if ins.opcode == 109
                && !matches!(
                    ins.operands[3].components,
                    ComponentSelection::Select(0..=3)
                )
            {
                return Err(error(
                    ins,
                    "gather4 requires a selected sampler color component",
                ));
            }
            if matches!(ins.opcode, 69 | 74) {
                let coord = &ins.operands[1];
                let varying = direct_varying(coord, &layout);
                let eligible = layout.textures[texture] == 3
                    && stack.is_empty()
                    && !seen_discard
                    && matches!(coord.kind, 0 | 1 | 4 | 8);
                let replay = !matches!(varying, Some(1 | 4));
                if ins.opcode == 74 && (!eligible || replay && !replay_prefix) {
                    return Err(error(
                        ins,
                        "sample_b requires a top-level Texture2D coordinate before discard",
                    ));
                }
                // Existing single-mip implicit samples need no gradients,
                // and remain valid after a prefix the quad path cannot replay.
                if graphics_slots && eligible && (!replay || replay_prefix) {
                    layout.affine_lod[pc] = true;
                    layout.quad_replay |= replay;
                }
            }
            if comparison && layout.textures[texture] != 3 {
                return Err(error(ins, "comparison sampling requires a Texture2D"));
            }
            if comparison && channels(&ins.operands[2]) != [0; 4] {
                return Err(error(
                    ins,
                    "comparison sampling requires the red resource swizzle",
                ));
            }
            if layout.depth_textures[texture].is_some_and(|previous| previous != comparison) {
                return Err(error(
                    ins,
                    "texture cannot be both comparison-sampled and color-sampled",
                ));
            }
            layout.depth_textures[texture] = Some(comparison);
        }
        if ins.opcode == 61
            && (ins.operands[2].kind != 7
                || ins.controls == 0x1800
                || literal_index(&ins.operands[2], 0)
                    .is_none_or(|slot| layout.textures.get(slot).copied().unwrap_or(0) == 0))
        {
            return Err(error(ins, "invalid resinfo texture or return type"));
        }
        if ins.opcode == 121
            && !literal_index(&ins.operands[1], 0).is_some_and(|slot| match ins.operands[1].kind {
                7 => {
                    layout.raw_srv.get(slot).copied().unwrap_or(false)
                        || layout.typed_srv.get(slot).copied().unwrap_or(0) != 0
                        || layout.structured_stride(&ins.operands[1]) != 0
                }
                30 => {
                    layout.raw_uav.get(slot).copied().unwrap_or(false)
                        || layout.structured_stride(&ins.operands[1]) != 0
                }
                _ => false,
            })
        {
            return Err(error(ins, "bufinfo requires an SRV or UAV buffer"));
        }
        replay_prefix &= quad_prefix_instruction(ins, layout.affine_lod[pc]);
    }
    if !stack.is_empty() || !returned || (shader.stage == ShaderStage::Compute && layout.group == 0)
    {
        return Err(DxbcError::new(
            0,
            "unbalanced or unterminated shader or missing group size",
        ));
    }
    if shader.stage == ShaderStage::Vertex
        && (layout.outputs[0] != 15
            || !graphics_slots && layout.outputs[1] != 0 && layout.outputs[1] != 15)
        || shader.stage == ShaderStage::Pixel && layout.pixel_target_count().is_none()
    {
        return Err(DxbcError::new(0, "incomplete graphics output declaration"));
    }
    if shader.stage == ShaderStage::Pixel && layout.uav_mask() != 0 {
        let targets = layout
            .pixel_target_count()
            .expect("validated color targets");
        if (0..targets).any(|slot| layout.uav_mask() & (1 << slot) != 0) {
            return Err(DxbcError::new(
                0,
                "pixel UAV slots must follow color targets",
            ));
        }
        if layout.depth_output
            || seen_discard
            || layout.derivatives
            || shader
                .instructions
                .iter()
                .any(|ins| matches!(ins.opcode, 69 | 70 | 74 | 109))
        {
            return Err(DxbcError::new(
                0,
                "pixel UAVs require a shader without discard, depth output or implicit derivatives",
            ));
        }
    }
    if layout.quad_replay {
        let end = shader
            .instructions
            .iter()
            .enumerate()
            .rposition(|(pc, ins)| {
                matches!(ins.opcode, 11 | 12 | 122..=125) || layout.affine_lod[pc]
            })
            .expect("quad replay has a derivative instruction");
        for (pc, ins) in shader.instructions[..=end].iter().enumerate() {
            if !quad_prefix_instruction(ins, layout.affine_lod[pc]) {
                return Err(error(
                    ins,
                    "quad replay requires a straight-line prefix with lane-local or quad Texture2D operations",
                ));
            }
        }
    }
    // Resolve lexical loop targets after every matching endloop is known.
    let mut loops = Vec::new();
    for (pc, ins) in shader.instructions.iter().enumerate() {
        match ins.opcode {
            48 => loops.push(pc),
            22 => {
                loops.pop();
            }
            2 | 3 | 7 | 8 => {
                let start = *loops.last().ok_or_else(|| error(ins, "missing loop"))?;
                layout.jump[pc] = if ins.opcode <= 3 {
                    layout.jump[start]
                } else {
                    layout.jump[start] - 1
                };
            }
            _ => {}
        }
    }
    Ok(layout)
}

fn quad_prefix_instruction(ins: &Instruction, implicit_lod: bool) -> bool {
    !matches!(
        ins.opcode,
        2 | 3 | 7 | 8 | 13 | 18 | 21 | 22 | 31 | 48 | 70 | 109
    ) && (!matches!(ins.opcode, 69 | 74) || implicit_lod)
}

pub(crate) fn direct_varying(operand: &Operand, layout: &Layout) -> Option<u8> {
    if operand.kind != 1 || operand.modifier != OperandModifier::None {
        return None;
    }
    layout
        .interpolation
        .get(literal_index(operand, 0)?)
        .copied()
        .filter(|&mode| mode != 0)
}

fn quad_operation_required(
    ins: &Instruction,
    pc: usize,
    layout: &Layout,
    textures: &TextureBindings<'_>,
) -> bool {
    match ins.opcode {
        11 | 12 | 122..=125 => true,
        74 => layout.affine_lod[pc],
        69 if layout.affine_lod[pc] => {
            let slot = literal_index(&ins.operands[2], 0).expect("validated texture slot");
            textures.textures[slot].is_some_and(|texture| texture.mip_count() > 1)
        }
        _ => false,
    }
}

/// Actual quad dependencies depend on the mip count in the bound view. The
/// single-level ordinary sample requires only the covered invocation.
fn pixel_quad_requirements(
    shader: &Shader,
    layout: &Layout,
    textures: &TextureBindings<'_>,
) -> ([bool; 8], Option<usize>) {
    let mut direct_inputs = [false; 8];
    let mut replay = false;
    let mut last_quad = None;
    for (pc, ins) in shader.instructions.iter().enumerate() {
        if !quad_operation_required(ins, pc, layout, textures) {
            continue;
        }
        last_quad = Some(pc);
        let source = &ins.operands[1];
        let varying = direct_varying(source, layout);
        let direct = if matches!(ins.opcode, 69 | 74) {
            matches!(varying, Some(1 | 4))
        } else {
            varying.is_some()
        };
        if direct {
            direct_inputs[literal_index(source, 0).expect("validated input")] = true;
        } else {
            replay = true;
        }
    }
    (direct_inputs, last_quad.filter(|_| replay))
}

fn source_mask(ins: &Instruction, index: usize, layout: &Layout) -> u8 {
    match ins.opcode {
        166 if index == 2 => mask(&ins.operands[0]),
        168 if index == 3 => mask(&ins.operands[0]),
        2 | 3 | 7 | 8 | 13 | 31 | 165..=177 | 180..=189 => 1,
        45 | 61 | 121 => 1,
        69..=74 | 109 => {
            if ins.opcode == 73 && matches!(index, 4 | 5) {
                return 3;
            }
            if index == 1 {
                let slot = literal_index(&ins.operands[2], 0).expect("validated texture slot");
                match layout.textures[slot] {
                    2 => 1,
                    3 => 3,
                    5 | 6 | 8 => 7,
                    _ => unreachable!(),
                }
            } else {
                1
            }
        }
        15..=17 => (1 << (ins.opcode - 13)) - 1,
        _ => ins
            .operands
            .iter()
            .take(destinations(ins.opcode))
            .fold(
                0,
                |used, op| {
                    if op.kind == 13 { used } else { used | mask(op) }
                },
            ),
    }
}

fn float(value: u32) -> f32 {
    f32::from_bits(value)
}
fn signed(value: u32) -> i32 {
    value as i32
}

fn modified(value: u32, modifier: OperandModifier, integer: bool) -> u32 {
    if integer {
        match modifier {
            OperandModifier::None => value,
            OperandModifier::Neg => value.wrapping_neg(),
            OperandModifier::Abs => signed(value).wrapping_abs() as u32,
            OperandModifier::AbsNeg => (signed(value).wrapping_abs() as u32).wrapping_neg(),
        }
    } else {
        match modifier {
            OperandModifier::None => value,
            OperandModifier::Neg => value ^ 0x8000_0000,
            OperandModifier::Abs => value & 0x7fff_ffff,
            OperandModifier::AbsNeg => value | 0x8000_0000,
        }
    }
}

#[derive(Debug)]
struct Invocation {
    temps: Vec<Word4>,
    input: [Word4; 9],
    output: [Word4; 9],
    initialized_temps: Vec<u8>,
    initialized_output: [u8; 9],
    depth_output: Option<u32>,
    tid: usize,
    thread_id: [u32; 3],
    group_id: [u32; 3],
    local_id: [u32; 3],
    local_index: u32,
    pc: usize,
    loops: Vec<usize>,
    steps: usize,
    discarded: bool,
    written: u8,
    uav_accesses: Vec<(usize, usize)>,
    derivatives: Option<[[Word4; 4]; 8]>,
    quad_end: Option<usize>,
    quad_values: Option<[Word4; 4]>,
}

impl Invocation {
    fn new(layout: &Layout, tid: usize, input: [Word4; 2]) -> Self {
        Self {
            temps: vec![[0; 4]; layout.temps],
            input: [
                input[0], input[1], [0; 4], [0; 4], [0; 4], [0; 4], [0; 4], [0; 4], [0; 4],
            ],
            output: [[0; 4]; 9],
            initialized_temps: vec![0; layout.temps],
            initialized_output: [0; 9],
            depth_output: None,
            tid,
            thread_id: [tid as u32, 0, 0],
            group_id: [0; 3],
            local_id: [0; 3],
            local_index: 0,
            pc: 0,
            loops: Vec::new(),
            steps: 0,
            discarded: false,
            written: 0,
            uav_accesses: Vec::new(),
            derivatives: None,
            quad_end: None,
            quad_values: None,
        }
    }

    fn check_uav_access(
        &mut self,
        instruction: &Instruction,
        layout: &Layout,
        slot: usize,
        record: usize,
    ) -> Result<(), DxbcError> {
        if layout.stage == ShaderStage::Pixel {
            self.uav_accesses.push((slot, record));
        } else if record / layout.raw_uav_words_per_lane[slot] != self.tid {
            return Err(error(instruction, "UAV accesses must be lane-local"));
        }
        Ok(())
    }

    fn read(
        &self,
        instruction: &Instruction,
        operand: &Operand,
        layout: &Layout,
        cbv: [&[u32]; COMPUTE_SLOTS],
        integer: bool,
        needed: u8,
    ) -> Result<Word4, DxbcError> {
        let bad = || {
            error(
                instruction,
                "operand or constant-buffer index out of bounds",
            )
        };
        let index = literal_index(operand, 0).unwrap_or(0);
        let initialized = match operand.kind {
            0 => *self.initialized_temps.get(index).ok_or_else(bad)?,
            1 => *layout.inputs.get(index).ok_or_else(bad)?,
            2 => *self.initialized_output.get(index).ok_or_else(bad)?,
            32..=34 => 7,
            36 => 1,
            _ => 15,
        };
        for (i, channel) in channels(operand).into_iter().enumerate() {
            if needed & (1 << i) != 0 && initialized & (1 << channel) == 0 {
                return Err(error(
                    instruction,
                    "register component read before initialization",
                ));
            }
        }
        let raw = match operand.kind {
            0 => *self.temps.get(index).ok_or_else(bad)?,
            1 => *self.input.get(index).ok_or_else(bad)?,
            2 => *self.output.get(index).ok_or_else(bad)?,
            4 if operand.immediate.len() == 1 => [operand.immediate[0]; 4],
            4 => operand.immediate.as_slice().try_into().map_err(|_| bad())?,
            8 => {
                let slot = index;
                let index = &operand.indices[1];
                let mut vector = index.immediate.unwrap_or(0);
                if let Some(relative) = &index.relative {
                    vector = vector
                        .checked_add(u64::from(
                            self.read(instruction, relative, layout, cbv, true, 1)?[0],
                        ))
                        .ok_or_else(bad)?;
                }
                let vector = usize::try_from(vector).map_err(|_| bad())?;
                if vector >= layout.cbv[slot] {
                    return Err(bad());
                }
                cbv[slot]
                    .get(vector * 4..vector * 4 + 4)
                    .ok_or_else(bad)?
                    .try_into()
                    .map_err(|_| bad())?
            }
            32 => [self.thread_id[0], self.thread_id[1], self.thread_id[2], 0],
            33 => [self.group_id[0], self.group_id[1], self.group_id[2], 0],
            34 => [self.local_id[0], self.local_id[1], self.local_id[2], 0],
            36 => [self.local_index, 0, 0, 0],
            _ => return Err(bad()),
        };
        Ok(channels(operand).map(|channel| modified(raw[channel], operand.modifier, integer)))
    }

    fn write(
        &mut self,
        instruction: &Instruction,
        operand: &Operand,
        mut value: Word4,
    ) -> Result<(), DxbcError> {
        if operand.kind == 13 {
            return Ok(());
        }
        if instruction.controls & (1 << 13) != 0 {
            value = value.map(|word| {
                let v = float(word);
                if v.is_nan() {
                    0
                } else {
                    v.clamp(0.0, 1.0).to_bits()
                }
            });
        }
        if operand.kind == 12 {
            self.depth_output = Some(value[0]);
            return Ok(());
        }
        let index = literal_index(operand, 0).unwrap_or(0);
        let target = match operand.kind {
            0 => {
                self.initialized_temps[index] |= mask(operand);
                self.temps.get_mut(index)
            }
            2 => {
                self.initialized_output[index] |= mask(operand);
                self.output.get_mut(index)
            }
            _ => None,
        }
        .ok_or_else(|| error(instruction, "invalid destination register"))?;
        for component in 0..4 {
            if mask(operand) & (1 << component) != 0 {
                target[component] = value[component];
            }
        }
        Ok(())
    }
}

fn comparison(value: bool) -> u32 {
    if value { u32::MAX } else { 0 }
}

// SM5 bitfield instructions interpret width and offset modulo 32. Width
// zero selects no bits; fields crossing the high end of the DWORD are clipped.
// https://learn.microsoft.com/windows/win32/direct3dhlsl/dx-graphics-hlsl-sm5-asm-instructions
fn field_width(width: u32, offset: u32) -> u32 {
    (width & 31).min(32 - (offset & 31))
}

fn extract_field(width: u32, offset: u32, value: u32, signed: bool) -> u32 {
    let width = field_width(width, offset);
    if width == 0 {
        return 0;
    }
    let bits = (value >> (offset & 31)) & ((1 << width) - 1);
    if signed {
        ((bits << (32 - width)) as i32 >> (32 - width)) as u32
    } else {
        bits
    }
}

// Convert binary32 to binary16 with round-to-nearest-even. This uses the
// encoded significand and exponent directly, preserving signed zero.
fn f32_to_f16(bits: u32) -> u32 {
    let sign = (bits >> 16) & 0x8000;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let fraction = bits & 0x7f_ffff;
    if exponent == 255 {
        return sign | if fraction == 0 { 0x7c00 } else { 0x7e00 };
    }
    let half_exp = exponent - 112;
    if half_exp >= 31 {
        return sign | 0x7c00;
    }
    if half_exp < -10 {
        return sign;
    }
    let (significand, shift, base) = if half_exp > 0 {
        (fraction, 13, (half_exp as u32) << 10)
    } else {
        (fraction | 0x80_0000, (14 - half_exp) as u32, 0)
    };
    let quotient = significand >> shift;
    let remainder = significand & ((1 << shift) - 1);
    let midpoint = 1 << (shift - 1);
    sign | (base
        + quotient
        + u32::from(remainder > midpoint || (remainder == midpoint && quotient & 1 != 0)))
}

fn f16_to_f32(bits: u32) -> u32 {
    let sign = (bits & 0x8000) << 16;
    let exponent = (bits >> 10) & 31;
    let fraction = bits & 1023;
    match (exponent, fraction) {
        (0, 0) => sign,
        (0, fraction) => ((fraction as f32) * 2.0f32.powi(-24)).to_bits() | sign,
        (31, 0) => sign | 0x7f80_0000,
        (31, _) => sign | 0x7fc0_0000,
        _ => sign | ((exponent + 112) << 23) | (fraction << 13),
    }
}

fn alu(op: u16, a: Word4, b: Word4, c: Word4, d: Word4) -> Word4 {
    let scalar = |i: usize| {
        let (x, y, z) = (a[i], b[i], c[i]);
        let (f, g, h) = (float(x), float(y), float(z));
        let (s, t) = (signed(x), signed(y));
        match op {
            0 => (f + g).to_bits(),
            1 => x & y,
            14 => (f / g).to_bits(),
            15..=17 => (0..usize::from(op - 13))
                .map(|j| float(a[j]) * float(b[j]))
                .sum::<f32>()
                .to_bits(),
            24 => comparison(f == g),
            26 => (f - f.floor()).to_bits(),
            27 => f as i32 as u32,
            28 => f as u32,
            29 => comparison(f >= g),
            30 => x.wrapping_add(y),
            32 => comparison(x == y),
            33 => comparison(s >= t),
            34 => comparison(s < t),
            35 | 82 => x.wrapping_mul(y).wrapping_add(z),
            36 => s.max(t) as u32,
            37 => s.min(t) as u32,
            39 => comparison(x != y),
            40 => x.wrapping_neg(),
            41 => x.wrapping_shl(y),
            42 => s.wrapping_shr(y) as u32,
            43 => (s as f32).to_bits(),
            49 => comparison(f < g),
            50 => f.mul_add(g, h).to_bits(),
            51 => f.min(g).to_bits(),
            52 => f.max(g).to_bits(),
            54 => x,
            55 => {
                if x != 0 {
                    y
                } else {
                    z
                }
            }
            56 => (f * g).to_bits(),
            57 => comparison(f != g),
            59 => !x,
            60 => x | y,
            64 => f.round_ties_even().to_bits(),
            65 => f.floor().to_bits(),
            66 => f.ceil().to_bits(),
            67 => f.trunc().to_bits(),
            68 => (1.0 / f.sqrt()).to_bits(),
            75 => f.sqrt().to_bits(),
            79 => comparison(x < y),
            80 => comparison(x >= y),
            83 => x.max(y),
            84 => x.min(y),
            85 => x.wrapping_shr(y),
            86 => (x as f32).to_bits(),
            87 => x ^ y,
            129 => (1.0 / f).to_bits(),
            130 => f32_to_f16(x),
            131 => f16_to_f32(x),
            134 => x.count_ones(),
            135 => {
                if x == 0 {
                    u32::MAX
                } else {
                    x.leading_zeros()
                }
            }
            136 => {
                if x == 0 {
                    u32::MAX
                } else {
                    x.trailing_zeros()
                }
            }
            138 | 139 => extract_field(x, y, z, op == 139),
            140 => {
                let width = field_width(x, y);
                let offset = y & 31;
                let mask = ((1u32 << width) - 1) << offset;
                ((z << offset) & mask) | (d[i] & !mask)
            }
            141 => x.reverse_bits(),
            _ => unreachable!("opcode checked before ALU execution"),
        }
    };
    std::array::from_fn(scalar)
}

/// An immutable normalized RGBA8 texture with point/clamp sampling.
#[derive(Clone, Debug)]
pub struct Texture {
    pub width: usize,
    pub height: usize,
    pub rgba8: Vec<u8>,
}

impl Texture {
    fn validate(&self) -> bool {
        self.width != 0
            && self.height != 0
            && self.width <= 2048
            && self.height <= 2048
            && self.width * self.height * 4 == self.rgba8.len()
    }

    fn sample(&self, uv: Word4) -> Word4 {
        let x = ((float(uv[0]) * self.width as f32).floor() as usize).min(self.width - 1);
        let y = ((float(uv[1]) * self.height as f32).floor() as usize).min(self.height - 1);
        std::array::from_fn(|component| {
            (f32::from(self.rgba8[(y * self.width + x) * 4 + component]) / 255.0).to_bits()
        })
    }
}

#[derive(PartialEq, Eq)]
enum Stop {
    Quad,
    QuadEnd,
    Barrier,
    Done,
}

fn word_address(instruction: &Instruction, value: u32, len: usize) -> Result<usize, DxbcError> {
    let word = value as usize / 4;
    if !value.is_multiple_of(4) || word >= len {
        return Err(error(instruction, "unaligned or out-of-range byte address"));
    }
    Ok(word)
}

fn valid_structure_stride(data: &[u32]) -> bool {
    matches!(data, [stride] if (4..=2048).contains(stride) && stride.is_multiple_of(4))
}

fn structured_word(
    ins: &Instruction,
    index: u32,
    offset: u32,
    stride: usize,
    len: usize,
) -> Result<usize, DxbcError> {
    if !offset.is_multiple_of(4) || offset as usize >= stride {
        return Err(error(ins, "structured access outside record"));
    }
    let word = (index as usize)
        .checked_mul(stride / 4)
        .and_then(|base| base.checked_add(offset as usize / 4))
        .filter(|&word| word < len)
        .ok_or_else(|| error(ins, "structured access outside resource"))?;
    Ok(word)
}

/// Map returning and non-returning atomics to one operation.
pub(crate) fn atomic_base_opcode(op: u16) -> u16 {
    match op {
        180 => 173,
        181 => 169,
        182 => 170,
        183 => 171,
        184 => 184,
        185 => 172,
        186..=189 => op - 12,
        _ => op,
    }
}

fn atomic_value(op: u16, old: u32, value: u32, replacement: u32) -> u32 {
    match atomic_base_opcode(op) {
        169 => old & value,
        170 => old | value,
        171 => old ^ value,
        172 => {
            if old == value {
                replacement
            } else {
                old
            }
        }
        173 => old.wrapping_add(value),
        174 => signed(old).max(signed(value)) as u32,
        175 => signed(old).min(signed(value)) as u32,
        176 => old.max(value),
        177 => old.min(value),
        184 => value,
        _ => unreachable!("validated atomic opcode"),
    }
}

#[derive(Clone, Copy)]
enum SharedAccess {
    Read,
    Write(usize),
    Atomic(u16),
    ExclusiveAtomic(usize),
}

#[derive(Default)]
struct Shared {
    words: Vec<u32>,
    access: Vec<Option<SharedAccess>>,
    initialized: Vec<bool>,
}

impl Shared {
    fn new(words: usize) -> Self {
        Self {
            words: vec![0; words],
            access: vec![None; words],
            initialized: vec![false; words],
        }
    }

    fn touch(
        &mut self,
        ins: &Instruction,
        word: usize,
        access: SharedAccess,
    ) -> Result<(), DxbcError> {
        let allowed = match (self.access[word], access) {
            (None, _) | (Some(SharedAccess::Read), SharedAccess::Read) => true,
            (Some(SharedAccess::Write(a)), SharedAccess::Write(b)) => a == b,
            (Some(SharedAccess::Atomic(a)), SharedAccess::Atomic(b)) => a == b,
            (Some(SharedAccess::ExclusiveAtomic(a)), SharedAccess::ExclusiveAtomic(b)) => a == b,
            _ => false,
        };
        if !allowed {
            return Err(error(
                ins,
                "TGSM access conflict without a threadgroup barrier",
            ));
        }
        if matches!(access, SharedAccess::Write(_)) {
            self.initialized[word] = true;
        } else if !self.initialized[word] {
            return Err(error(ins, "TGSM access before initialization"));
        }
        self.access[word] = Some(access);
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum TextureBinding<'a> {
    Rgba8 {
        base: &'a Texture,
        mips: &'a [Texture],
    },
    Depth(DepthSampleTexture<'a>),
    Dimensional(&'a DimensionalTexture),
    Formatted(&'a FormattedTexture),
}

#[derive(Clone, Copy)]
struct SamplerBinding {
    state: Option<SamplerState>,
    mip_filter: Option<Filter>,
    compare: Option<Compare>,
    address_w: AddressMode,
    lod: SamplerLod,
}

#[derive(Default)]
struct TextureBindings<'a> {
    textures: [Option<TextureBinding<'a>>; COMPUTE_SLOTS],
    samplers: [Option<SamplerBinding>; COMPUTE_SLOTS],
}

impl<'a> TextureBindings<'a> {
    fn get(
        &self,
        instruction: &Instruction,
    ) -> Result<(TextureBinding<'a>, SamplerBinding), DxbcError> {
        let texture = literal_index(&instruction.operands[2], 0).expect("validated texture slot");
        let sampler = literal_index(&instruction.operands[3], 0).expect("validated sampler slot");
        Ok((
            self.textures[texture].ok_or_else(|| error(instruction, "missing texture"))?,
            self.samplers[sampler].ok_or_else(|| error(instruction, "missing sampler"))?,
        ))
    }
}

impl<'a> TextureBinding<'a> {
    fn is_depth(self) -> bool {
        matches!(self, Self::Depth(_))
    }

    fn dimension(self) -> u8 {
        match self {
            Self::Dimensional(texture) => match texture.dimension {
                TextureDimension::One => 2,
                TextureDimension::Two => 3,
                TextureDimension::Three => 5,
                TextureDimension::Cube => 6,
                TextureDimension::TwoArray => 8,
            },
            _ => 3,
        }
    }

    fn mip_count(self) -> usize {
        match self {
            Self::Rgba8 { mips, .. } => 1 + mips.len(),
            Self::Depth(_) => 1,
            Self::Dimensional(texture) => texture.levels.len(),
            Self::Formatted(texture) => texture.levels.len(),
        }
    }

    fn dimensions(self, mip: usize) -> [u32; 4] {
        let count = self.mip_count() as u32;
        match self {
            Self::Dimensional(texture) => {
                texture.levels.get(mip).map_or([0, 0, 0, count], |level| {
                    let height = if texture.dimension == TextureDimension::One {
                        0
                    } else {
                        level.height as u32
                    };
                    let depth = if matches!(
                        texture.dimension,
                        TextureDimension::TwoArray | TextureDimension::Three
                    ) {
                        level.depth as u32
                    } else {
                        0
                    };
                    [level.width as u32, height, depth, count]
                })
            }
            Self::Formatted(texture) => texture.levels.get(mip).map_or([0, 0, 0, count], |level| {
                [level.width as u32, level.height as u32, 0, count]
            }),
            Self::Depth(depth) => {
                if mip == 0 {
                    [depth.width as u32, depth.height as u32, 0, 1]
                } else {
                    [0, 0, 0, 1]
                }
            }
            Self::Rgba8 { base, mips } => {
                let level = if mip == 0 {
                    Some(base)
                } else {
                    mips.get(mip - 1)
                };
                level.map_or([0, 0, 0, count], |level| {
                    [level.width as u32, level.height as u32, 0, count]
                })
            }
        }
    }

    fn lod_from_gradients(self, dx: Word4, dy: Word4) -> Result<f32, DxbcError> {
        let d = self.dimensions(0);
        let length = |gradient: Word4| {
            let x = f64::from(float(gradient[0])) * f64::from(d[0]);
            let y = f64::from(float(gradient[1])) * f64::from(d[1]);
            x.hypot(y)
        };
        let x = length(dx);
        let y = length(dy);
        if !x.is_finite() || !y.is_finite() {
            return Err(DxbcError::new(0, "nonfinite sample gradients"));
        }
        let rho = x.max(y);
        Ok(if rho == 0.0 {
            -f32::MAX
        } else {
            rho.log2() as f32
        })
    }

    fn gather(
        self,
        uv: Word4,
        component: usize,
        sampler: SamplerBinding,
    ) -> Result<Word4, DxbcError> {
        use crate::color_format::ColorFormat;
        let (width, height, bytes, format) = match self {
            Self::Rgba8 { base, .. } => (
                base.width,
                base.height,
                base.rgba8.as_slice(),
                ColorFormat::Rgba8,
            ),
            Self::Dimensional(texture) => {
                let base = &texture.levels[0];
                (
                    base.width,
                    base.height,
                    base.rgba8.as_slice(),
                    ColorFormat::Rgba8,
                )
            }
            Self::Formatted(texture) => {
                let base = &texture.levels[0];
                (
                    base.width,
                    base.height,
                    base.bytes.as_slice(),
                    texture.format,
                )
            }
            Self::Depth(_) => return Err(DxbcError::new(0, "gather4 requires color Texture2D")),
        };
        let state = sampler
            .state
            .ok_or_else(|| DxbcError::new(0, "missing gather sampler"))?;
        raster::gather_color(width, height, bytes, format, uv, component, state)
    }

    fn sample(
        self,
        uv: Word4,
        lod: Option<f32>,
        sampler: SamplerBinding,
    ) -> Result<Word4, DxbcError> {
        if matches!(self, Self::Dimensional(_) | Self::Formatted(_)) {
            if lod.is_none() && self.mip_count() > 1 {
                return Err(DxbcError::new(
                    0,
                    "implicit LOD for typed mip chains unsupported",
                ));
            }
            let state = sampler
                .state
                .ok_or_else(|| DxbcError::new(0, "missing typed sampler"))?;
            let mip_filter = sampler
                .mip_filter
                .ok_or_else(|| DxbcError::new(0, "missing typed mip filter"))?;
            let coordinate = [float(uv[0]), float(uv[1]), float(uv[2])];
            let address = [state.address_u, state.address_v, sampler.address_w];
            let lod = sampler.lod.apply(lod.unwrap_or(0.0))?;
            return Ok(match self {
                Self::Dimensional(texture) => {
                    texture.sample(coordinate, lod, state.filter, mip_filter, address)?
                }
                Self::Formatted(texture) => {
                    texture.sample(coordinate, lod, state.filter, mip_filter, address)?
                }
                _ => unreachable!(),
            }
            .map(f32::to_bits));
        }
        let Self::Rgba8 { base, mips } = self else {
            return Err(DxbcError::new(
                0,
                "ordinary sampling requires a color texture",
            ));
        };
        let Some(mip_filter) = sampler.mip_filter else {
            if lod.is_some_and(|level| level != 0.0) {
                return Err(DxbcError::new(0, "only mip zero is bound"));
            }
            return match sampler.state {
                Some(sampler) => raster::sample_bound(base, uv, sampler),
                None => Ok(base.sample(uv)),
            };
        };
        let lod_control = sampler.lod;
        let sampler = sampler
            .state
            .ok_or_else(|| DxbcError::new(0, "missing mip sampler"))?;
        if lod.is_none() && !mips.is_empty() {
            return Err(DxbcError::new(
                0,
                "implicit LOD is unsupported for mip chains",
            ));
        }
        let lod = lod_control
            .apply(lod.unwrap_or(0.0))?
            .clamp(0.0, mips.len() as f32);
        let level = |index: usize| {
            if index == 0 { base } else { &mips[index - 1] }
        };
        let at = |index| raster::sample_bound(level(index), uv, sampler);
        match mip_filter {
            Filter::Point => at((lod + 0.5).floor() as usize),
            Filter::Linear => {
                let low = lod.floor() as usize;
                let high = lod.ceil() as usize;
                let fraction = lod.fract();
                let a = at(low)?;
                let b = at(high)?;
                Ok(std::array::from_fn(|i| {
                    (float(a[i]) * (1.0 - fraction) + float(b[i]) * fraction).to_bits()
                }))
            }
        }
    }

    fn sample_compare(
        self,
        uv: Word4,
        reference: f32,
        sampler: SamplerBinding,
    ) -> Result<Word4, DxbcError> {
        let Self::Depth(texture) = self else {
            return Err(DxbcError::new(
                0,
                "comparison sampling requires a depth texture",
            ));
        };
        let compare = sampler
            .compare
            .ok_or_else(|| DxbcError::new(0, "missing comparison function"))?;
        let sampler = sampler
            .state
            .ok_or_else(|| DxbcError::new(0, "missing comparison sampler"))?;
        let sampled = raster::sample_depth_compare(texture, uv, reference, sampler, compare)?;
        Ok([sampled.to_bits(); 4])
    }
}

fn run_until_stop(
    lane: &mut Invocation,
    shader: &Shader,
    layout: &Layout,
    input: &[u32],
    tgsm: &mut Shared,
    texture: Option<&Texture>,
) -> Result<Stop, DxbcError> {
    let mut bindings = TextureBindings::default();
    if let Some(base) = texture {
        bindings.textures[0] = Some(TextureBinding::Rgba8 { base, mips: &[] });
        bindings.samplers[0] = Some(SamplerBinding {
            state: None,
            mip_filter: None,
            compare: None,
            address_w: AddressMode::Clamp,
            lod: SamplerLod::default(),
        });
    }
    run_until_stop_bound(
        lane,
        shader,
        layout,
        slot_zero_words(input),
        slot_zero_words(input),
        &mut std::array::from_fn(|_| Vec::new()),
        tgsm,
        &bindings,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_until_stop_bound(
    lane: &mut Invocation,
    shader: &Shader,
    layout: &Layout,
    input: [&[u32]; COMPUTE_SLOTS],
    structured: [&[u32]; COMPUTE_SLOTS],
    uavs: &mut [Vec<u32>; COMPUTE_SLOTS],
    tgsm: &mut Shared,
    textures: &TextureBindings<'_>,
) -> Result<Stop, DxbcError> {
    while let Some(ins) = shader.instructions.get(lane.pc) {
        let pc = lane.pc;
        if let Some(end) = lane.quad_end {
            if pc > end {
                return Ok(Stop::QuadEnd);
            }
            if lane.quad_values.is_none() && quad_operation_required(ins, pc, layout, textures) {
                return Ok(Stop::Quad);
            }
        }
        let quad_values = lane.quad_values.take();
        lane.pc += 1;
        lane.steps += 1;
        if lane.steps > MAX_STEPS {
            return Err(error(ins, "instruction budget exhausted"));
        }
        let op = ins.opcode;
        if declaration(op) {
            continue;
        }
        let src = |lane: &Invocation, index, integer| {
            lane.read(
                ins,
                &ins.operands[index],
                layout,
                input,
                integer,
                source_mask(ins, index, layout),
            )
        };
        let condition = |lane: &Invocation| {
            let v = src(lane, 0, true)?[0] != 0;
            Ok::<_, DxbcError>(v == (ins.controls & (1 << 18) != 0))
        };
        match op {
            2 | 3 => {
                if op == 2 || condition(lane)? {
                    lane.pc = layout.jump[pc];
                    lane.loops.pop();
                }
            }
            7 | 8 => {
                if op == 7 || condition(lane)? {
                    lane.pc = layout.jump[pc];
                }
            }
            13 => {
                if condition(lane)? {
                    lane.discarded = true;
                    return Ok(Stop::Done);
                }
            }
            18 => lane.pc = layout.jump[pc],
            21 | 58 => {}
            22 => {
                let count = lane
                    .loops
                    .last_mut()
                    .ok_or_else(|| error(ins, "missing loop state"))?;
                *count += 1;
                if *count >= LOOP_LIMIT {
                    return Err(error(ins, "loop budget exhausted"));
                }
                lane.pc = layout.jump[pc];
            }
            31 => {
                if !condition(lane)? {
                    lane.pc = layout.jump[pc];
                }
            }
            48 => lane.loops.push(0),
            62 => return Ok(Stop::Done),
            11 | 12 | 122..=125 => {
                src(lane, 1, false)?;
                let gradients = if let Some(quad_values) = quad_values {
                    quad_values
                } else {
                    let derivatives = lane
                        .derivatives
                        .ok_or_else(|| error(ins, "missing raster quad derivatives"))?;
                    let input =
                        literal_index(&ins.operands[1], 0).expect("validated derivative input");
                    derivatives[input]
                        .map(|gradient| channels(&ins.operands[1]).map(|i| gradient[i]))
                };
                let derivative = match op {
                    122 => gradients[0],
                    124 => gradients[1],
                    11 | 123 => gradients[2],
                    12 | 125 => gradients[3],
                    _ => unreachable!(),
                };
                lane.write(ins, &ins.operands[0], derivative)?;
            }
            70 | 71 => {
                let (texture, sampler) = textures.get(ins)?;
                let uv = src(lane, 1, false)?;
                let reference = float(src(lane, 4, false)?[0]);
                let sampled = texture.sample_compare(uv, reference, sampler)?;
                lane.write(
                    ins,
                    &ins.operands[0],
                    channels(&ins.operands[2]).map(|i| sampled[i]),
                )?;
            }
            45 => {
                let index = src(lane, 1, true)?[0] as usize;
                let resource = &ins.operands[2];
                let slot = literal_index(resource, 0).expect("validated typed buffer slot");
                let element = index
                    .checked_mul(4)
                    .and_then(|start| structured[slot].get(start..start + 4))
                    .ok_or_else(|| error(ins, "typed Buffer SRV element out of range"))?;
                lane.write(
                    ins,
                    &ins.operands[0],
                    channels(resource).map(|i| element[i]),
                )?;
            }
            61 => {
                let mip = src(lane, 1, true)?[0] as usize;
                let resource = &ins.operands[2];
                let slot = literal_index(resource, 0).expect("validated resinfo slot");
                let texture =
                    textures.textures[slot].ok_or_else(|| error(ins, "missing resinfo texture"))?;
                let dims = texture.dimensions(mip);
                let spatial = match layout.textures[slot] {
                    2 => 1,
                    3 | 6 | 8 => 2,
                    5 => 3,
                    _ => unreachable!(),
                };
                let values = match ins.controls {
                    0x1000 => dims,
                    0x800 => std::array::from_fn(|i| {
                        if i < spatial {
                            (1.0 / dims[i] as f32).to_bits()
                        } else {
                            (dims[i] as f32).to_bits()
                        }
                    }),
                    _ => dims.map(|n| (n as f32).to_bits()),
                };
                lane.write(ins, &ins.operands[0], channels(resource).map(|i| values[i]))?;
            }
            121 => {
                let resource = &ins.operands[1];
                let slot = literal_index(resource, 0).expect("validated bufinfo slot");
                let (len, raw) = if resource.kind == 7 {
                    (structured[slot].len(), layout.raw_srv[slot])
                } else {
                    (
                        layout.uav_data_words(slot, uavs[slot].len()),
                        layout.raw_uav[slot],
                    )
                };
                let count = if raw {
                    len * 4
                } else if resource.kind == 7 && layout.typed_srv[slot] != 0 {
                    len / 4
                } else {
                    len / (layout.structured_stride(resource) / 4)
                } as u32;
                lane.write(ins, &ins.operands[0], [count; 4])?;
            }
            109 => {
                let (texture, sampler) = textures.get(ins)?;
                let uv = src(lane, 1, false)?;
                let component = channels(&ins.operands[3])[0];
                let values = texture.gather(uv, component, sampler)?;
                lane.write(
                    ins,
                    &ins.operands[0],
                    channels(&ins.operands[2]).map(|i| values[i]),
                )?;
            }
            69 | 72..=74 => {
                let (texture, sampler) = textures.get(ins)?;
                let uv = src(lane, 1, false)?;
                let lod = match op {
                    72 => Some(float(src(lane, 4, false)?[0])),
                    73 => Some(
                        texture.lod_from_gradients(src(lane, 4, false)?, src(lane, 5, false)?)?,
                    ),
                    69 | 74 if layout.affine_lod[pc] && (texture.mip_count() > 1 || op == 74) => {
                        let [dx, dy, ..] = if let Some(quad_values) = quad_values {
                            quad_values
                        } else {
                            let derivatives = lane
                                .derivatives
                                .ok_or_else(|| error(ins, "missing implicit LOD quad"))?;
                            let input = literal_index(&ins.operands[1], 0)
                                .expect("validated implicit LOD input");
                            derivatives[input]
                                .map(|gradient| channels(&ins.operands[1]).map(|i| gradient[i]))
                        };
                        let bias = if op == 74 {
                            float(src(lane, 4, false)?[0])
                        } else {
                            0.0
                        };
                        if !bias.is_finite() {
                            return Err(error(ins, "nonfinite sample bias"));
                        }
                        let lod = texture.lod_from_gradients(dx, dy)?;
                        Some(
                            (f64::from(lod) + f64::from(bias))
                                .clamp(f64::from(-f32::MAX), f64::from(f32::MAX))
                                as f32,
                        )
                    }
                    _ => None,
                };
                let sampled = texture.sample(uv, lod, sampler)?;
                lane.write(
                    ins,
                    &ins.operands[0],
                    channels(&ins.operands[2]).map(|i| sampled[i]),
                )?;
            }
            165 => {
                let address = src(lane, 1, true)?[0];
                let resource = &ins.operands[2];
                let slot = literal_index(resource, 0).expect("validated raw resource");
                let mut value = [0; 4];
                for (i, item) in value.iter_mut().enumerate() {
                    if mask(&ins.operands[0]) & (1 << i) == 0 {
                        continue;
                    }
                    let offset = address
                        .checked_add(4 * channels(resource)[i] as u32)
                        .ok_or_else(|| error(ins, "address overflow"))?;
                    *item = match resource.kind {
                        31 => {
                            let region = layout.tgsm_region(resource);
                            let word = region.base + word_address(ins, offset, region.words)?;
                            tgsm.touch(ins, word, SharedAccess::Read)?;
                            tgsm.words[word]
                        }
                        7 => {
                            let word = word_address(ins, offset, structured[slot].len())?;
                            structured[slot][word]
                        }
                        30 => {
                            let word = word_address(ins, offset, uavs[slot].len())?;
                            lane.check_uav_access(ins, layout, slot, word)?;
                            uavs[slot][word]
                        }
                        _ => unreachable!(),
                    };
                }
                lane.write(ins, &ins.operands[0], value)?;
            }
            166 => {
                let address = src(lane, 1, true)?[0];
                let values = src(lane, 2, true)?;
                let resource = &ins.operands[0];
                let width = mask(resource).count_ones() as usize;
                for (i, &value) in values[..width].iter().enumerate() {
                    let offset = address
                        .checked_add(4 * i as u32)
                        .ok_or_else(|| error(ins, "raw store address overflow"))?;
                    if resource.kind == 31 {
                        let region = layout.tgsm_region(resource);
                        let word = region.base + word_address(ins, offset, region.words)?;
                        tgsm.touch(ins, word, SharedAccess::Write(lane.tid))?;
                        tgsm.words[word] = value;
                    } else {
                        let slot = literal_index(resource, 0).expect("validated UAV slot");
                        let uav = &mut uavs[slot];
                        let word = word_address(ins, offset, uav.len())?;
                        lane.check_uav_access(ins, layout, slot, word)?;
                        uav[word] = value;
                        lane.written |= 1 << slot;
                    }
                }
            }
            167 => {
                let index = src(lane, 1, true)?[0];
                let offset = src(lane, 2, true)?[0];
                let resource = &ins.operands[3];
                let slot = literal_index(resource, 0).expect("validated structured slot");
                let stride = layout.structured_stride(resource);
                let mut value = [0; 4];
                for (i, item) in value.iter_mut().enumerate() {
                    if mask(&ins.operands[0]) & (1 << i) == 0 {
                        continue;
                    }
                    let offset = offset
                        .checked_add(4 * channels(resource)[i] as u32)
                        .ok_or_else(|| error(ins, "structured address overflow"))?;
                    *item = match resource.kind {
                        31 => {
                            let region = layout.tgsm_region(resource);
                            let word = region.base
                                + structured_word(ins, index, offset, stride, region.words)?;
                            tgsm.touch(ins, word, SharedAccess::Read)?;
                            tgsm.words[word]
                        }
                        7 => {
                            let word = structured_word(
                                ins,
                                index,
                                offset,
                                stride,
                                structured[slot].len(),
                            )?;
                            structured[slot][word]
                        }
                        30 => {
                            let word = structured_word(
                                ins,
                                index,
                                offset,
                                stride,
                                layout.uav_data_words(slot, uavs[slot].len()),
                            )?;
                            lane.check_uav_access(ins, layout, slot, index as usize)?;
                            uavs[slot][word]
                        }
                        _ => unreachable!(),
                    };
                }
                lane.write(ins, &ins.operands[0], value)?;
            }
            168 => {
                let index = src(lane, 1, true)?[0];
                let base = src(lane, 2, true)?[0];
                let values = src(lane, 3, true)?;
                let resource = &ins.operands[0];
                let stride = layout.structured_stride(resource);
                let width = mask(resource).count_ones() as usize;
                for (i, &value) in values[..width].iter().enumerate() {
                    let offset = base
                        .checked_add(4 * i as u32)
                        .ok_or_else(|| error(ins, "structured store address overflow"))?;
                    if resource.kind == 31 {
                        let region = layout.tgsm_region(resource);
                        let word = region.base
                            + structured_word(ins, index, offset, stride, region.words)?;
                        tgsm.touch(ins, word, SharedAccess::Write(lane.tid))?;
                        tgsm.words[word] = value;
                    } else {
                        let slot = literal_index(resource, 0).expect("validated UAV slot");
                        let uav = &mut uavs[slot];
                        let word = structured_word(
                            ins,
                            index,
                            offset,
                            stride,
                            layout.uav_data_words(slot, uav.len()),
                        )?;
                        lane.check_uav_access(ins, layout, slot, index as usize)?;
                        uav[word] = value;
                        lane.written |= 1 << slot;
                    }
                }
            }
            178 | 179 => {
                let slot = literal_index(&ins.operands[1], 0).expect("validated counter UAV");
                let counter = uavs[slot].last_mut().expect("validated hidden counter");
                let result = if op == 178 {
                    let old = *counter;
                    *counter = old.wrapping_add(1);
                    old
                } else {
                    *counter = counter.wrapping_sub(1);
                    *counter
                };
                lane.written |= 1 << slot;
                lane.write(ins, &ins.operands[0], [result; 4])?;
            }
            169..=177 | 180..=189 => {
                let returning = op >= 180;
                let resource_index = usize::from(returning);
                let resource = &ins.operands[resource_index];
                let stride = layout.structured_stride(resource);
                let address = lane.read(
                    ins,
                    &ins.operands[resource_index + 1],
                    layout,
                    input,
                    true,
                    if stride == 0 { 1 } else { 3 },
                )?;
                let value = src(lane, resource_index + 2, true)?[0];
                let replacement = if atomic_base_opcode(op) == 172 {
                    src(lane, resource_index + 3, true)?[0]
                } else {
                    0
                };
                let word_at = |len| {
                    if stride == 0 {
                        word_address(ins, address[0], len)
                    } else {
                        structured_word(ins, address[0], address[1], stride, len)
                    }
                };
                let old = if resource.kind == 31 {
                    let region = layout.tgsm_region(resource);
                    let word = region.base + word_at(region.words)?;
                    let access = if returning || op == 172 {
                        SharedAccess::ExclusiveAtomic(lane.tid)
                    } else {
                        SharedAccess::Atomic(op)
                    };
                    tgsm.touch(ins, word, access)?;
                    let old = tgsm.words[word];
                    tgsm.words[word] = atomic_value(op, old, value, replacement);
                    old
                } else {
                    let slot = literal_index(resource, 0).expect("validated atomic UAV");
                    let uav = &mut uavs[slot];
                    let word = word_at(layout.uav_data_words(slot, uav.len()))?;
                    let record = if stride == 0 {
                        word
                    } else {
                        address[0] as usize
                    };
                    lane.check_uav_access(ins, layout, slot, record)?;
                    let old = uav[word];
                    uav[word] = atomic_value(op, old, value, replacement);
                    lane.written |= 1 << slot;
                    old
                };
                if returning {
                    lane.write(ins, &ins.operands[0], [old; 4])?;
                }
            }
            190 => return Ok(Stop::Barrier),
            38 | 77 | 81 => {
                let a = src(lane, 2, integer_operands(op))?;
                let b = if op == 77 {
                    [0; 4]
                } else {
                    src(lane, 3, true)?
                };
                let (high, low) = if op == 77 {
                    (
                        a.map(|v| float(v).sin().to_bits()),
                        a.map(|v| float(v).cos().to_bits()),
                    )
                } else {
                    let product = std::array::from_fn::<_, 4, _>(|i| {
                        if op == 38 {
                            (i64::from(signed(a[i])) * i64::from(signed(b[i]))) as u64
                        } else {
                            u64::from(a[i]) * u64::from(b[i])
                        }
                    });
                    (product.map(|v| (v >> 32) as u32), product.map(|v| v as u32))
                };
                lane.write(ins, &ins.operands[0], high)?;
                lane.write(ins, &ins.operands[1], low)?;
            }
            _ => {
                let mut values = [[0; 4]; 4];
                for (i, value) in values.iter_mut().enumerate().take(ins.operands.len() - 1) {
                    *value = src(lane, i + 1, integer_operands(op))?;
                }
                let value = alu(op, values[0], values[1], values[2], values[3]);
                lane.write(ins, &ins.operands[0], value)?;
            }
        }
    }
    Err(DxbcError::new(0, "execution fell off end of shader"))
}

/// Execute four invocations through each quad-dependent instruction, including
/// helper lanes. Once the final derivative has been supplied, only the covered
/// lane continues to output-merger processing.
#[allow(clippy::too_many_arguments)]
fn run_pixel_quad(
    mut lanes: [Invocation; 4],
    covered: usize,
    last_quad: usize,
    shader: &Shader,
    layout: &Layout,
    input: [&[u32]; COMPUTE_SLOTS],
    structured: [&[u32]; COMPUTE_SLOTS],
    textures: &TextureBindings<'_>,
) -> Result<(Invocation, usize), DxbcError> {
    let mut uavs = std::array::from_fn(|_| Vec::new());
    let mut shared = Shared::default();
    for lane in &mut lanes {
        lane.quad_end = Some(last_quad);
    }
    loop {
        for lane in &mut lanes {
            if run_until_stop_bound(
                lane,
                shader,
                layout,
                input,
                structured,
                &mut uavs,
                &mut shared,
                textures,
            )? != Stop::Quad
            {
                return Err(DxbcError::new(
                    0,
                    "quad instruction did not reach all helper lanes",
                ));
            }
        }
        let pc = lanes[0].pc;
        if lanes.iter().any(|lane| lane.pc != pc) {
            return Err(DxbcError::new(
                0,
                "quad instruction reached at different program counters",
            ));
        }
        let ins = &shader.instructions[pc];
        let mut values = [[0; 4]; 4];
        for (index, lane) in lanes.iter().enumerate() {
            values[index] = lane.read(
                ins,
                &ins.operands[1],
                layout,
                input,
                false,
                source_mask(ins, 1, layout),
            )?;
        }
        let difference = |a: usize, b: usize| -> Word4 {
            std::array::from_fn(|c| (float(values[b][c]) - float(values[a][c])).to_bits())
        };
        for (index, lane) in lanes.iter_mut().enumerate() {
            let row = index & 2;
            let column = index & 1;
            lane.quad_values = Some([
                difference(0, 1),
                difference(0, 2),
                difference(row, row + 1),
                difference(column, column + 2),
            ]);
        }
        if pc == last_quad {
            break;
        }
    }
    for lane in &mut lanes {
        if run_until_stop_bound(
            lane,
            shader,
            layout,
            input,
            structured,
            &mut uavs,
            &mut shared,
            textures,
        )? != Stop::QuadEnd
        {
            return Err(DxbcError::new(
                0,
                "quad replay did not finish at the final derivative instruction",
            ));
        }
    }
    let helper_steps = lanes
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != covered)
        .map(|(_, lane)| lane.steps)
        .sum::<usize>();
    let mut lane = lanes.into_iter().nth(covered).expect("covered quad lane");
    lane.quad_end = None;
    run_until_stop_bound(
        &mut lane,
        shader,
        layout,
        input,
        structured,
        &mut uavs,
        &mut shared,
        textures,
    )?;
    let steps = lane.steps + helper_steps;
    Ok((lane, steps))
}

/// Graphics SRV buffer extents must contain complete records and stay in
/// the same bounded aperture as compute SRVs.
fn validate_stage_texture_bindings(
    layout: &Layout,
    textures: &TextureBindings<'_>,
) -> Result<(), DxbcError> {
    for slot in 0..COMPUTE_SLOTS {
        if layout.textures[slot] != 0
            && textures.textures[slot].is_none_or(|texture| {
                texture.is_depth() != layout.depth_textures[slot].unwrap_or(false)
                    || texture.dimension() != layout.textures[slot]
            })
        {
            return Err(DxbcError::new(
                0,
                "missing or mismatched shader texture slot",
            ));
        }
        if let Some(comparison) = layout.samplers[slot]
            && textures.samplers[slot].is_none_or(|sampler| sampler.compare.is_some() != comparison)
        {
            return Err(DxbcError::new(
                0,
                "missing or mismatched shader sampler slot",
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_graphics_buffer_extents(
    layout: &Layout,
    words: [usize; COMPUTE_SLOTS],
) -> Result<(), DxbcError> {
    for (slot, extent) in words.into_iter().enumerate() {
        let stride = layout.structured[slot] / 4;
        if extent > MAX_WORDS
            || ((stride != 0 || layout.raw_srv[slot] || layout.typed_srv[slot] != 0) && extent == 0)
            || (stride != 0 && !extent.is_multiple_of(stride))
            || (layout.typed_srv[slot] != 0 && !extent.is_multiple_of(4))
        {
            return Err(DxbcError::new(0, "invalid graphics SRV buffer aperture"));
        }
    }
    Ok(())
}

pub(crate) fn validate_graphics_uav_extents(
    layout: &Layout,
    words: [usize; COMPUTE_SLOTS],
) -> Result<(), DxbcError> {
    let targets = layout.pixel_target_count().unwrap_or(0);
    for (slot, extent) in words.into_iter().enumerate() {
        let stride = layout.structured_uav[slot] / 4;
        if extent > MAX_WORDS
            || ((stride != 0 || layout.raw_uav[slot]) && extent == 0)
            || (stride != 0 && !extent.is_multiple_of(stride))
            || (slot < targets && extent != 0)
        {
            return Err(DxbcError::new(0, "invalid graphics UAV buffer aperture"));
        }
    }
    Ok(())
}

pub(crate) fn validate_dispatch(layout: &Layout, words: usize) -> Result<(), DxbcError> {
    if words == 0
        || words > MAX_WORDS
        || layout.group == 0
        || !words.is_multiple_of(layout.group)
        || layout.cbv[0] * 4 > words
    {
        return Err(DxbcError::new(
            0,
            "dispatch must contain complete 1D threadgroups and the declared CBV",
        ));
    }
    Ok(())
}

fn slot_zero_words(words: &[u32]) -> [&[u32]; COMPUTE_SLOTS] {
    std::array::from_fn(|slot| if slot == 0 { words } else { &[] })
}

pub(crate) fn slot_zero_extent(extent: usize) -> [usize; COMPUTE_SLOTS] {
    std::array::from_fn(|slot| if slot == 0 { extent } else { 0 })
}

fn slot_zero_output(mut output: Vec<u32>) -> [Vec<u32>; COMPUTE_SLOTS] {
    std::array::from_fn(|slot| {
        if slot == 0 {
            std::mem::take(&mut output)
        } else {
            Vec::new()
        }
    })
}

/// Execute complete one-dimensional groups. Input words are also the immutable
/// cb0 and t0 apertures; u0 is a separate one-word-per-lane output.
pub fn execute_compute(shader: &Shader, input: &[u32]) -> Result<Vec<u32>, DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = validate(shader)?;
    validate_dispatch(&layout, input.len())?;
    let mut output = execute_compute_dispatch(
        shader,
        &layout,
        slot_zero_words(input),
        slot_zero_words(input),
        slot_zero_output(vec![0; input.len()]),
        [(input.len() / layout.group) as u32, 1, 1],
        &TextureBindings::default(),
    )?;
    Ok(std::mem::take(&mut output[0]))
}

/// Validate bound compute dispatch and return its exact invocation count.
pub(crate) fn validate_bound_dispatch(
    layout: &Layout,
    constant_words: usize,
    structured_words: usize,
    uav_words: usize,
    groups: [u32; 3],
) -> Result<usize, DxbcError> {
    validate_slot_dispatch(
        layout,
        slot_zero_extent(constant_words),
        slot_zero_extent(structured_words),
        slot_zero_extent(uav_words),
        groups,
    )
}

pub(crate) fn validate_slot_dispatch(
    layout: &Layout,
    constant_words: [usize; COMPUTE_SLOTS],
    structured_words: [usize; COMPUTE_SLOTS],
    uav_words: [usize; COMPUTE_SLOTS],
    groups: [u32; 3],
) -> Result<usize, DxbcError> {
    if layout.counter_mask != 0 {
        return Err(DxbcError::new(
            0,
            "hidden counter dispatch requires the explicit counter aperture API",
        ));
    }
    validate_data_dispatch(layout, constant_words, structured_words, uav_words, groups)
}

fn validate_data_dispatch(
    layout: &Layout,
    constant_words: [usize; COMPUTE_SLOTS],
    structured_words: [usize; COMPUTE_SLOTS],
    uav_words: [usize; COMPUTE_SLOTS],
    groups: [u32; 3],
) -> Result<usize, DxbcError> {
    let lanes = groups
        .iter()
        .try_fold(layout.group, |product, &dim| {
            product.checked_mul(dim as usize)
        })
        .filter(|&lanes| (1..=MAX_WORDS).contains(&lanes))
        .ok_or_else(|| DxbcError::new(0, "bound dispatch exceeds lane limit or is empty"))?;
    if layout.uav_mask() == 0
        || (0..COMPUTE_SLOTS).any(|slot| {
            constant_words[slot] > MAX_WORDS
                || structured_words[slot] > MAX_WORDS
                || uav_words[slot] > MAX_WORDS
                || layout.cbv[slot] * 4 > constant_words[slot]
                || ((layout.structured[slot] != 0
                    || layout.raw_srv[slot]
                    || layout.typed_srv[slot] != 0)
                    && structured_words[slot] == 0)
                || (layout.typed_srv[slot] != 0 && !structured_words[slot].is_multiple_of(4))
                || (layout.structured[slot] != 0
                    && !structured_words[slot].is_multiple_of(layout.structured[slot] / 4))
                || (layout.structured_uav[slot] != 0
                    && (!uav_words[slot].is_multiple_of(layout.structured_uav[slot] / 4)
                        || lanes > uav_words[slot] / (layout.structured_uav[slot] / 4)))
                || ((layout.raw_uav[slot] || uav_words[slot] != 0)
                    && lanes > uav_words[slot] / layout.raw_uav_words_per_lane[slot])
        })
    {
        return Err(DxbcError::new(
            0,
            "invalid bound dispatch or aperture extent",
        ));
    }
    Ok(lanes)
}

/// Return the order-preserving counter UAV declaration mask in a validated shader.
pub fn compute_counter_mask(shader: &Shader) -> Result<u8, DxbcError> {
    Ok(validate_compute_slots(shader)?.counter_mask)
}

pub(crate) fn validate_counter_dispatch(
    layout: &Layout,
    constant_words: [usize; COMPUTE_SLOTS],
    structured_words: [usize; COMPUTE_SLOTS],
    packed_words: [usize; COMPUTE_SLOTS],
    groups: [u32; 3],
) -> Result<[usize; COMPUTE_SLOTS], DxbcError> {
    if layout.counter_mask == 0
        || layout.group != 1
        || groups != [1, 1, 1]
        || (0..COMPUTE_SLOTS).any(|slot| {
            packed_words[slot] > MAX_WORDS
                || (layout.counter_mask & (1 << slot) != 0 && packed_words[slot] == 0)
        })
    {
        return Err(DxbcError::new(
            0,
            "counter dispatch requires exactly one invocation and explicit hidden counter words",
        ));
    }
    let data_words = std::array::from_fn(|slot| layout.uav_data_words(slot, packed_words[slot]));
    validate_data_dispatch(layout, constant_words, structured_words, data_words, groups)?;
    Ok(data_words)
}

/// Execute a single-invocation compute program with order-preserving counters.
/// Each `_opc` UAV aperture ends in one hidden counter DWORD, separate from
/// its shader-addressable records. Return the same packed aperture shape.
pub fn execute_compute_counter_slots(
    shader: &Shader,
    constants: [&[u32]; COMPUTE_SLOTS],
    structured: [&[u32]; COMPUTE_SLOTS],
    initial_uavs: [&[u32]; COMPUTE_SLOTS],
    groups: [u32; 3],
) -> Result<[Vec<u32>; COMPUTE_SLOTS], DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = validate_compute_slots(shader)?;
    validate_counter_dispatch(
        &layout,
        constants.map(<[u32]>::len),
        structured.map(<[u32]>::len),
        initial_uavs.map(<[u32]>::len),
        groups,
    )?;
    execute_compute_dispatch(
        shader,
        &layout,
        constants,
        structured,
        initial_uavs.map(<[u32]>::to_vec),
        groups,
        &TextureBindings::default(),
    )
}

/// Execute a full three-dimensional dispatch with independent immutable b0/t0
/// and writable u0 snapshots. Each invocation owns one row-major grid DWORD or structured record.
pub fn execute_compute_bound(
    shader: &Shader,
    constants: &[u32],
    structured: &[u32],
    initial_uav: &[u32],
    groups: [u32; 3],
) -> Result<Vec<u32>, DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = validate_with_profile(shader, true)?;
    validate_bound_dispatch(
        &layout,
        constants.len(),
        structured.len(),
        initial_uav.len(),
        groups,
    )?;
    let mut output = execute_compute_dispatch(
        shader,
        &layout,
        slot_zero_words(constants),
        slot_zero_words(structured),
        slot_zero_output(initial_uav.to_vec()),
        groups,
        &TextureBindings::default(),
    )?;
    Ok(std::mem::take(&mut output[0]))
}

/// Execute up to eight independent immutable b#/t# and writable u#
/// apertures. Declared UAV slots require one write per invocation to its
/// row-major grid DWORD; other words and undeclared snapshots are preserved.
pub fn execute_compute_slots(
    shader: &Shader,
    constants: [&[u32]; COMPUTE_SLOTS],
    structured: [&[u32]; COMPUTE_SLOTS],
    initial_uavs: [&[u32]; COMPUTE_SLOTS],
    groups: [u32; 3],
) -> Result<[Vec<u32>; COMPUTE_SLOTS], DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = validate_compute_slots(shader)?;
    validate_slot_dispatch(
        &layout,
        constants.map(<[u32]>::len),
        structured.map(<[u32]>::len),
        initial_uavs.map(<[u32]>::len),
        groups,
    )?;
    execute_compute_dispatch(
        shader,
        &layout,
        constants,
        structured,
        initial_uavs.map(<[u32]>::to_vec),
        groups,
        &TextureBindings::default(),
    )
}

/// Execute the eight-slot compute profile with explicit sampled texture and
/// sampler bindings. Only lane-local LOD, gradients and comparisons are admitted.
pub fn execute_compute_slots_sampled(
    shader: &Shader,
    constants: [&[u32]; COMPUTE_SLOTS],
    structured: [&[u32]; COMPUTE_SLOTS],
    initial_uavs: [&[u32]; COMPUTE_SLOTS],
    groups: [u32; 3],
    sampling: &GraphicsStageSampling<'_>,
) -> Result<[Vec<u32>; COMPUTE_SLOTS], DxbcError> {
    if shader.stage != ShaderStage::Compute {
        return Err(DxbcError::new(0, "expected compute shader"));
    }
    let layout = validate_compute_slots(shader)?;
    validate_slot_dispatch(
        &layout,
        constants.map(<[u32]>::len),
        structured.map(<[u32]>::len),
        initial_uavs.map(<[u32]>::len),
        groups,
    )?;
    let textures = raster::stage_texture_bindings(sampling)?;
    execute_compute_dispatch(
        shader,
        &layout,
        constants,
        structured,
        initial_uavs.map(<[u32]>::to_vec),
        groups,
        &textures,
    )
}

fn unflatten(index: u32, extent: [u32; 3]) -> [u32; 3] {
    [
        index % extent[0],
        (index / extent[0]) % extent[1],
        index / extent[0] / extent[1],
    ]
}

fn execute_compute_dispatch(
    shader: &Shader,
    layout: &Layout,
    constants: [&[u32]; COMPUTE_SLOTS],
    structured: [&[u32]; COMPUTE_SLOTS],
    mut output: [Vec<u32>; COMPUTE_SLOTS],
    groups: [u32; 3],
    textures: &TextureBindings<'_>,
) -> Result<[Vec<u32>; COMPUTE_SLOTS], DxbcError> {
    validate_stage_texture_bindings(layout, textures)?;
    let mut steps = 0;
    let grid: [u32; 3] = std::array::from_fn(|i| groups[i] * layout.group_shape[i]);
    for group_index in 0..groups.iter().product::<u32>() {
        let mut tgsm = Shared::new(layout.tgsm);
        let group_id = unflatten(group_index, groups);
        let mut lanes: Vec<_> = (0..layout.group as u32)
            .map(|local_index| {
                let local_id = unflatten(local_index, layout.group_shape);
                let thread_id: [u32; 3] =
                    std::array::from_fn(|i| group_id[i] * layout.group_shape[i] + local_id[i]);
                let tid = thread_id[0] + grid[0] * (thread_id[1] + grid[1] * thread_id[2]);
                let mut lane = Invocation::new(layout, tid as usize, [[0; 4]; 2]);
                lane.thread_id = thread_id;
                lane.group_id = group_id;
                lane.local_id = local_id;
                lane.local_index = local_index;
                lane
            })
            .collect();
        loop {
            let mut stopped = None;
            for lane in &mut lanes {
                let previous = lane.steps;
                let stop = run_until_stop_bound(
                    lane,
                    shader,
                    layout,
                    constants,
                    structured,
                    &mut output,
                    &mut tgsm,
                    textures,
                )?;
                steps += lane.steps - previous;
                if steps > MAX_TOTAL_STEPS {
                    return Err(DxbcError::new(0, "dispatch instruction budget exhausted"));
                }
                if let Some(previous) = &stopped {
                    if *previous != stop {
                        return Err(DxbcError::new(0, "divergent barrier"));
                    }
                } else {
                    stopped = Some(stop);
                }
            }
            if stopped == Some(Stop::Done) {
                break;
            }
            tgsm.access.fill(None);
        }
        if lanes
            .iter()
            .any(|lane| lane.written == 0 || lane.written & layout.uav_mask() != layout.uav_mask())
        {
            return Err(DxbcError::new(
                0,
                "compute lane left its UAV word unwritten",
            ));
        }
    }
    Ok(output)
}

fn edge(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f32 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

fn inclusive(a: [f32; 2], b: [f32; 2]) -> bool {
    let dy = b[1] - a[1];
    dy < 0.0 || (dy == 0.0 && b[0] > a[0])
}

/// Draw one triangle into RGBA8Unorm. Vertex v0 reads the position aperture,
/// v1 reads the auxiliary float4 aperture, which also backs vertex cb0.
/// Vertex o0 is clip position, o1 is the varying feeding pixel v0.
pub fn render_triangle(
    vertex: &Shader,
    pixel: &Shader,
    vertices: &[[f32; 4]; 3],
    auxiliary: &[[f32; 4]; 3],
    [width, height]: [usize; 2],
    clear: [u8; 4],
    texture: Option<&Texture>,
) -> Result<Vec<u8>, DxbcError> {
    if vertex.stage != ShaderStage::Vertex
        || pixel.stage != ShaderStage::Pixel
        || width == 0
        || height == 0
        || width > 2048
        || height > 2048
        || vertices
            .iter()
            .chain(auxiliary)
            .flatten()
            .any(|value| !value.is_finite())
    {
        return Err(DxbcError::new(0, "invalid triangle input or stage"));
    }
    let vs = validate(vertex)?;
    let ps = validate(pixel)?;
    if vs.has_vertex_systems() {
        return Err(DxbcError::new(
            0,
            "legacy triangle requires no vertex system metadata",
        ));
    }
    if !vs.vertex_has_varying() {
        return Err(DxbcError::new(
            0,
            "legacy triangle requires vertex varying output",
        ));
    }
    if ps.depth_output || ps.front_face.is_some() {
        return Err(DxbcError::new(
            0,
            "legacy triangle does not bind depth or front-face system values",
        ));
    }
    if ps.has_comparison_sampler() {
        return Err(DxbcError::new(
            0,
            "legacy triangle does not bind comparison textures",
        ));
    }
    if ps.derivatives {
        return Err(DxbcError::new(
            0,
            "legacy triangle does not evaluate derivative quads",
        ));
    }
    if ps.pixel_target_count() != Some(1) {
        return Err(DxbcError::new(
            0,
            "legacy triangle requires a single render target",
        ));
    }
    if vs.cbv[0] > 3 {
        return Err(DxbcError::new(
            0,
            "legacy vertex constant aperture holds three vectors",
        ));
    }
    if texture.is_some_and(|value| !value.validate()) || (ps.textures[0] != 0 && texture.is_none())
    {
        return Err(DxbcError::new(
            0,
            "missing or malformed point RGBA8 texture",
        ));
    }
    let cbv: Vec<_> = auxiliary.iter().flatten().map(|v| v.to_bits()).collect();
    let mut clip = [[0.0; 4]; 3];
    let mut vary = [[0.0; 4]; 3];
    for i in 0..3 {
        let mut lane = Invocation::new(
            &vs,
            i,
            [
                vertices[i].map(f32::to_bits),
                auxiliary[i].map(f32::to_bits),
            ],
        );
        run_until_stop(&mut lane, vertex, &vs, &cbv, &mut Shared::default(), None)?;
        if lane.initialized_output != vs.outputs {
            return Err(DxbcError::new(0, "vertex output not fully initialized"));
        }
        clip[i] = lane.output[0].map(float);
        vary[i] = lane.output[1].map(float);
        if clip[i].iter().chain(&vary[i]).any(|v| !v.is_finite())
            || clip[i][3] <= 0.0
            || clip[i][2] < 0.0
            || clip[i][2] > clip[i][3]
        {
            return Err(DxbcError::new(
                0,
                "triangle requires finite positive-w vertices inside the depth interval",
            ));
        }
    }
    let screen = clip.map(|v| {
        [
            (v[0] / v[3] + 1.0) * width as f32 * 0.5,
            (1.0 - v[1] / v[3]) * height as f32 * 0.5,
        ]
    });
    let area = edge(screen[0], screen[1], screen[2]);
    let mut pixels = clear.repeat(width * height);
    if area == 0.0 {
        return Ok(pixels);
    }
    let sign = area.signum();
    let mut steps = 0;
    for y in 0..height {
        for x in 0..width {
            let point = [x as f32 + 0.5, y as f32 + 0.5];
            let edges = [
                edge(screen[1], screen[2], point),
                edge(screen[2], screen[0], point),
                edge(screen[0], screen[1], point),
            ];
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
            let mut weights = edges.map(|value| value / area);
            if ps.perspective {
                for i in 0..3 {
                    weights[i] /= clip[i][3];
                }
                let sum = weights.iter().sum::<f32>();
                weights = weights.map(|value| value / sum);
            }
            let values = std::array::from_fn(|component| {
                if ps.flat {
                    vary[0][component].to_bits()
                } else {
                    (0..3)
                        .map(|i| weights[i] * vary[i][component])
                        .sum::<f32>()
                        .to_bits()
                }
            });
            let mut lane = Invocation::new(&ps, 0, [values, [0; 4]]);
            run_until_stop(&mut lane, pixel, &ps, &[], &mut Shared::default(), texture)?;
            steps += lane.steps;
            if steps > MAX_TOTAL_STEPS {
                return Err(DxbcError::new(0, "render instruction budget exhausted"));
            }
            if !lane.discarded {
                if lane.initialized_output[0] != 15 {
                    return Err(DxbcError::new(0, "pixel output not fully initialized"));
                }
                let color = lane.output[0]
                    .map(|v| (float(v).clamp(0.0, 1.0) * 255.0).round_ties_even() as u8);
                let offset = (y * width + x) * 4;
                pixels[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }
    Ok(pixels)
}

#[path = "raster.rs"]
mod raster;
pub use raster::*;
