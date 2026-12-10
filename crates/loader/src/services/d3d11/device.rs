// SPDX-License-Identifier: GPL-3.0-or-later
use super::{E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, abi::Interface};
use crate::memory::GuestMemory;
use xenora_dxbc::{
    container::{Container, SignatureParameter},
    decode::{Shader, ShaderStage},
};

const MAX_BYTECODE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_INPUT_ELEMENTS: u32 = 16;
const MAX_VERTEX_STRIDE: u32 = 2048;

fn read_bytes(memory: &GuestMemory, address: u64, size: usize) -> Result<Vec<u8>, u64> {
    if address == 0 || address.checked_add(size as u64).is_none() {
        return Err(E_POINTER);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
    bytes.resize(size, 0);
    memory
        .read_bytes(address, &mut bytes)
        .map_err(|_| E_POINTER)?;
    Ok(bytes)
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("fixed-size descriptor"),
    )
}

fn float(bytes: &[u8], offset: usize) -> f32 {
    f32::from_bits(word(bytes, offset))
}

#[derive(Debug)]
pub(super) struct Creation {
    pub adapter: u64,
    pub feature_level: u32,
    pub flags: u32,
}

impl Creation {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn read(
        adapter: u64,
        driver_type: u32,
        software: u64,
        flags: u32,
        feature_levels: u64,
        level_count: u32,
        sdk_version: u32,
        memory: &GuestMemory,
    ) -> Result<Self, u64> {
        if sdk_version != 7
            || driver_type > 5
            || (adapter != 0 && driver_type != 0)
            || (adapter == 0 && driver_type == 0)
            || (driver_type == 4 && software == 0)
            || (driver_type != 4 && software != 0)
        {
            return Err(E_INVALIDARG);
        }
        if !matches!(driver_type, 0 | 1) || software != 0 {
            return Err(E_NOTIMPL);
        }
        if flags & !0x9ef != 0 {
            return Err(E_INVALIDARG);
        }
        if flags & !(0x1 | 0x8 | 0x20 | 0x80) != 0 {
            return Err(E_NOTIMPL);
        }
        let feature_level = if feature_levels == 0 {
            if level_count != 0 {
                return Err(E_INVALIDARG);
            }
            0xb000
        } else {
            if level_count == 0 || level_count > 16 {
                return Err(E_INVALIDARG);
            }
            let list = read_bytes(memory, feature_levels, level_count as usize * 4)?;
            let mut levels = list
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_le_bytes);
            if levels.clone().any(|level| {
                !matches!(
                    level,
                    0x9100
                        | 0x9200
                        | 0x9300
                        | 0xa000
                        | 0xa100
                        | 0xb000
                        | 0xb100
                        | 0xc000
                        | 0xc100
                        | 0xc200
                )
            }) {
                return Err(E_INVALIDARG);
            }
            // Only the synthetic 11.0 profile is exposed. The guest's list is
            // in preference order; unsupported levels may precede this one.
            levels.find(|&level| level == 0xb000).ok_or(E_NOTIMPL)?
        };
        Ok(Self {
            adapter,
            feature_level,
            flags,
        })
    }
}

#[derive(Debug)]
pub(super) struct ShaderObject {
    pub shader: Shader,
    pub signature: Vec<SignatureParameter>,
    pub outputs: Vec<SignatureParameter>,
}

impl ShaderObject {
    pub(super) fn read(
        bytecode: u64,
        length: u64,
        linkage: u64,
        stage: ShaderStage,
        memory: &GuestMemory,
    ) -> Result<Self, u64> {
        if linkage != 0 {
            return Err(E_NOTIMPL);
        }
        if length < 32 || length > MAX_BYTECODE_BYTES as u64 {
            return Err(E_INVALIDARG);
        }
        let bytes = read_bytes(memory, bytecode, length as usize)?;
        let container = Container::parse(&bytes).map_err(|_| E_INVALIDARG)?;
        let shader = container.shader().map_err(|_| E_INVALIDARG)?;
        if shader.stage != stage {
            return Err(E_INVALIDARG);
        }
        if (shader.major, shader.minor) != (5, 0) {
            return Err(E_NOTIMPL);
        }
        match stage {
            ShaderStage::Compute => {
                let group = shader.thread_group_size().ok_or(E_INVALIDARG)?;
                let group_size = group
                    .iter()
                    .try_fold(1usize, |size, &n| size.checked_mul(n as usize))
                    .ok_or(E_INVALIDARG)?;
                if super::execute::uses_compute_slots(&shader) {
                    let counter_mask = xenora_dxbc::interp::compute_counter_mask(&shader)
                        .map_err(|_| E_NOTIMPL)?;
                    let mut constants = [0usize; 8];
                    let mut structured = [0usize; 8];
                    let mut uavs = [0usize; 8];
                    for slot in 0..8 {
                        constants[slot] = super::execute::constant_words_for(&shader, slot)?;
                        if super::execute::typed_buffer_declaration(&shader, slot).is_some() {
                            structured[slot] = 4;
                        } else if super::execute::declares_slot(&shader, 162, slot)
                            || super::execute::declares_slot(&shader, 161, slot)
                        {
                            structured[slot] = (super::execute::declared_stride(&shader, 162, slot)
                                .unwrap_or(4)
                                / 4) as usize;
                        }
                        if super::execute::declares_slot(&shader, 157, slot)
                            || super::execute::declares_slot(&shader, 158, slot)
                        {
                            // Shader creation has no bound views. Reserve a
                            // full four-word raw store per lane, or the actual
                            // declared structured record width.
                            uavs[slot] = group_size
                                .checked_mul(
                                    (super::execute::declared_stride(&shader, 158, slot)
                                        .unwrap_or(16)
                                        / 4) as usize,
                                )
                                .ok_or(E_INVALIDARG)?;
                            if counter_mask & (1 << slot) != 0 {
                                uavs[slot] = uavs[slot].checked_add(1).ok_or(E_INVALIDARG)?;
                            }
                        }
                    }
                    if super::execute::uses_sampled_resources(&shader) {
                        if counter_mask != 0 {
                            return Err(E_NOTIMPL);
                        }
                        xenora_dxbc::msl::compute_msl_slots_sampled(
                            &shader,
                            constants,
                            structured,
                            uavs,
                            [1, 1, 1],
                            &[Default::default(); 8],
                        )
                        .map_err(|_| E_NOTIMPL)?;
                    } else {
                        let msl = if counter_mask == 0 {
                            xenora_dxbc::msl::compute_msl_slots
                        } else {
                            xenora_dxbc::msl::compute_msl_counter_slots
                        };
                        msl(&shader, constants, structured, uavs, [1, 1, 1])
                            .map_err(|_| E_NOTIMPL)?;
                    }
                } else {
                    xenora_dxbc::msl::compute_msl_bound(
                        &shader,
                        super::execute::constant_words(&shader)?,
                        (super::execute::declared_stride(&shader, 162, 0).unwrap_or(4) / 4)
                            as usize,
                        group_size
                            .checked_mul(
                                (super::execute::declared_stride(&shader, 158, 0).unwrap_or(16) / 4)
                                    as usize,
                            )
                            .ok_or(E_INVALIDARG)?,
                        [1, 1, 1],
                    )
                    .map_err(|_| E_NOTIMPL)?;
                }
            }
            ShaderStage::Vertex | ShaderStage::Pixel => {
                xenora_dxbc::interp::validate_graphics_stage(&shader).map_err(|_| E_NOTIMPL)?;
            }
            _ => return Err(E_NOTIMPL),
        }
        let signature = container.input_signature().map_err(|_| E_INVALIDARG)?;
        if stage == ShaderStage::Vertex {
            let declarations: Vec<_> = shader
                .instructions
                .iter()
                .filter(|instruction| matches!(instruction.opcode, 96 | 97))
                .collect();
            let system_inputs: Vec<_> = signature
                .iter()
                .filter(|parameter| matches!(parameter.system_value, 6 | 8))
                .collect();
            if declarations.len() != system_inputs.len()
                || declarations.iter().any(|instruction| {
                    let Some(operand) = instruction.operands.first() else {
                        return true;
                    };
                    let Some(index) = operand.indices.first().and_then(|index| index.immediate)
                    else {
                        return true;
                    };
                    let Some(semantic) = instruction.data.first() else {
                        return true;
                    };
                    let mask = match operand.components {
                        xenora_dxbc::decode::ComponentSelection::Mask(mask) => mask,
                        xenora_dxbc::decode::ComponentSelection::Scalar => 1,
                        _ => return true,
                    };
                    !system_inputs.iter().any(|parameter| {
                        parameter.system_value == *semantic
                            && u64::from(parameter.register) == index
                            && parameter.component_type == 1
                            && parameter.mask == mask
                    })
                })
            {
                return Err(E_INVALIDARG);
            }
        }
        // Parse other signature tables as well, when present; the shader
        // interpreter/compiler still owns admission of executable semantics.
        let outputs = container.output_signature().map_err(|_| E_INVALIDARG)?;
        container.patch_signature().map_err(|_| E_INVALIDARG)?;
        if container.chunk(*b"RDEF").is_some() {
            container.reflection().map_err(|_| E_INVALIDARG)?;
        }
        container.statistics().map_err(|_| E_INVALIDARG)?;
        Ok(Self {
            shader,
            signature,
            outputs,
        })
    }
}

#[derive(Debug)]
pub(super) struct InputElement {
    pub semantic: String,
    pub semantic_index: u32,
    pub format: u32,
    pub input_slot: u32,
    pub aligned_byte_offset: u32,
    pub instance_step_rate: Option<u32>,
    pub register: u32,
    pub component_mask: u8,
}

#[derive(Debug)]
pub(super) struct InputLayout {
    pub elements: Vec<InputElement>,
    pub signature: Vec<SignatureParameter>,
}

// Type, component count, byte width and natural alignment for the
// supported DXGI vertex formats. Normalized formats deliver float values.
pub(super) fn vertex_format(format: u32) -> Option<(u32, u32, u32, u32)> {
    Some(match format {
        2 => (3, 4, 16, 4),
        3 => (1, 4, 16, 4),
        4 => (2, 4, 16, 4),
        6 => (3, 3, 12, 4),
        7 => (1, 3, 12, 4),
        8 => (2, 3, 12, 4),
        16 => (3, 2, 8, 4),
        17 => (1, 2, 8, 4),
        18 => (2, 2, 8, 4),
        28 | 31 => (3, 4, 4, 1),
        30 => (1, 4, 4, 1),
        32 => (2, 4, 4, 1),
        41 => (3, 1, 4, 4),
        42 => (1, 1, 4, 4),
        43 => (2, 1, 4, 4),
        _ => return None,
    })
}

/// Element width and uniform SM5 resource-return type for a typed buffer SRV.
/// The admitted formats share the vertex fetch conversion rules.
pub(super) fn typed_buffer_format(format: u32) -> Option<(u32, u32)> {
    let (component_type, _, width, _) = vertex_format(format)?;
    let return_type = match (format, component_type) {
        (28, _) => 1,
        (31, _) => 2,
        (_, 2) => 3,
        (_, 1) => 4,
        (_, 3) => 5,
        _ => return None,
    };
    Some((width, return_type * 0x1111))
}

pub(super) fn vertex_value(bytes: &[u8], format: u32) -> Result<[f32; 4], u64> {
    let (component_type, count, width, _) = vertex_format(format).ok_or(E_NOTIMPL)?;
    let bytes = bytes.get(..width as usize).ok_or(E_INVALIDARG)?;
    let mut out = [0., 0., 0., 1.];
    if component_type != 3 {
        out[3] = f32::from_bits(1);
    }
    let channels = &mut out[..count as usize];
    if width == count * 4 {
        for (value, chunk) in channels
            .iter_mut()
            .zip(bytes.as_chunks::<4>().0.iter().copied())
        {
            *value = f32::from_bits(u32::from_le_bytes(chunk));
        }
    } else {
        for (value, byte) in channels.iter_mut().zip(bytes.iter().copied()) {
            let signed = i8::from_ne_bytes([byte]);
            *value = match format {
                28 => f32::from(byte) / 255.,
                31 => (f32::from(signed) / 127.).max(-1.),
                30 => f32::from_bits(u32::from(byte)),
                32 => f32::from_bits(i32::from(signed) as u32),
                _ => return Err(E_NOTIMPL),
            };
        }
    }
    Ok(out)
}

fn read_semantic(memory: &GuestMemory, address: u64) -> Result<String, u64> {
    if address == 0 {
        return Err(E_POINTER);
    }
    let mut name = String::new();
    for offset in 0..128 {
        let byte = memory
            .read_u8(address.checked_add(offset).ok_or(E_POINTER)?)
            .map_err(|_| E_POINTER)?;
        if byte == 0 {
            return if name.is_empty() {
                Err(E_INVALIDARG)
            } else {
                Ok(name)
            };
        }
        if !byte.is_ascii_alphanumeric() && byte != b'_' {
            return Err(E_INVALIDARG);
        }
        name.push(char::from(byte));
    }
    Err(E_INVALIDARG)
}

fn claim_input_mask(
    masks: &mut [u8; 8],
    parameter: &SignatureParameter,
    component_type: u32,
    components: u32,
) -> Result<(), u64> {
    let mask = masks
        .get_mut(parameter.register as usize)
        .ok_or(E_NOTIMPL)?;
    if parameter.component_type != component_type
        || parameter.mask.count_ones() != components
        || parameter.mask & *mask != 0
    {
        return Err(E_INVALIDARG);
    }
    *mask |= parameter.mask;
    Ok(())
}

impl InputLayout {
    pub(super) fn read(
        memory: &GuestMemory,
        elements: u64,
        count: u32,
        code: u64,
        length: u64,
    ) -> Result<Self, u64> {
        if count > MAX_INPUT_ELEMENTS {
            return Err(E_INVALIDARG);
        }
        let vertex = ShaderObject::read(code, length, 0, ShaderStage::Vertex, memory)?;
        let inputs: Vec<_> = vertex
            .signature
            .iter()
            .filter(|p| !matches!(p.system_value, 6 | 8))
            .collect();
        if count as usize != inputs.len() {
            return Err(E_INVALIDARG);
        }
        if count == 0 {
            return Ok(Self {
                elements: Vec::new(),
                signature: vertex.signature,
            });
        }
        let records = read_bytes(memory, elements, count as usize * 32)?;
        let mut result: Vec<InputElement> = Vec::with_capacity(count as usize);
        let mut slot_ends = [0u32; 32];
        let mut input_masks = [0u8; 8];
        for record in records.as_chunks::<32>().0 {
            let semantic = read_semantic(
                memory,
                u64::from_le_bytes(record[..8].try_into().expect("semantic pointer")),
            )?;
            let semantic_index = word(record, 8);
            let format = word(record, 12);
            let input_slot = word(record, 16);
            let offset = word(record, 20);
            if input_slot >= 32 {
                return Err(E_INVALIDARG);
            }
            let instance_step_rate = match (word(record, 24), word(record, 28)) {
                (0, 0) => None,
                (1, step) => Some(step),
                _ => return Err(E_INVALIDARG),
            };
            if result.iter().any(|prior| {
                prior.input_slot == input_slot && prior.instance_step_rate != instance_step_rate
            }) {
                return Err(E_INVALIDARG);
            }
            let (component_type, components, width, alignment) =
                vertex_format(format).ok_or(E_NOTIMPL)?;
            let mut matching = inputs.iter().filter(|p| {
                p.name.eq_ignore_ascii_case(&semantic) && p.semantic_index == semantic_index
            });
            let parameter = matching.next().ok_or(E_INVALIDARG)?;
            if matching.next().is_some()
                || result.iter().any(|e| {
                    e.semantic.eq_ignore_ascii_case(&semantic) && e.semantic_index == semantic_index
                })
            {
                return Err(E_INVALIDARG);
            }
            claim_input_mask(&mut input_masks, parameter, component_type, components)?;
            let previous = slot_ends[input_slot as usize];
            let aligned_byte_offset = if offset == u32::MAX {
                previous.next_multiple_of(alignment)
            } else {
                offset
            };
            let end = aligned_byte_offset.checked_add(width).ok_or(E_INVALIDARG)?;
            if !aligned_byte_offset.is_multiple_of(alignment) || end > MAX_VERTEX_STRIDE {
                return Err(E_INVALIDARG);
            }
            slot_ends[input_slot as usize] = end;
            result.push(InputElement {
                semantic,
                semantic_index,
                format,
                input_slot,
                aligned_byte_offset,
                instance_step_rate,
                register: parameter.register,
                component_mask: parameter.mask,
            });
        }
        Ok(Self {
            elements: result,
            signature: vertex.signature,
        })
    }
}

#[derive(Debug)]
pub(super) enum StateDesc {
    Sampler(Vec<u8>),
    Rasterizer(Vec<u8>),
    DepthStencil(Vec<u8>),
    Blend(Vec<u8>),
    Blend1 { base: Vec<u8>, extended: Vec<u8> },
}

fn bool_word(value: u32) -> bool {
    value <= 1
}

fn comparison(value: u32) -> bool {
    (1..=8).contains(&value)
}

fn filter(value: u32) -> bool {
    let base = value & 0x7f;
    value <= 0x1d5 && (base & !0x15 == 0 || base == 0x55)
}

fn blend_factor(value: u32) -> bool {
    matches!(value, 1..=11 | 14..=19)
}

fn blend_op(value: u32) -> bool {
    (1..=5).contains(&value)
}

fn validate_blend(bytes: &[u8]) -> Result<(), u64> {
    if !bool_word(word(bytes, 0)) || !bool_word(word(bytes, 4)) {
        return Err(E_INVALIDARG);
    }
    let targets = if word(bytes, 4) != 0 { 8 } else { 1 };
    for target in bytes[8..].as_chunks::<32>().0.iter().take(targets) {
        if !bool_word(word(target, 0)) || target[28] & !0xf != 0 {
            return Err(E_INVALIDARG);
        }
        if word(target, 0) != 0
            && (![4, 8, 16, 20]
                .iter()
                .all(|&offset| blend_factor(word(target, offset)))
                || ![12, 24]
                    .iter()
                    .all(|&offset| blend_op(word(target, offset))))
        {
            return Err(E_INVALIDARG);
        }
    }
    Ok(())
}

impl StateDesc {
    pub(super) fn read(memory: &GuestMemory, interface: Interface, ptr: u64) -> Result<Self, u64> {
        match interface {
            Interface::Sampler => {
                let bytes = read_bytes(memory, ptr, 52)?;
                let mode = word(&bytes, 0);
                let anisotropy = word(&bytes, 20);
                if !filter(mode)
                    || !(4..=12)
                        .step_by(4)
                        .all(|offset| (1..=5).contains(&word(&bytes, offset)))
                    || !float(&bytes, 16).is_finite()
                    || !(-16.0..=15.99).contains(&float(&bytes, 16))
                    || ((mode & 0x40 != 0) && !(1..=16).contains(&anisotropy))
                    || anisotropy > 16
                    || !comparison(word(&bytes, 24))
                    || !(28..=40)
                        .step_by(4)
                        .all(|offset| (0.0..=1.0).contains(&float(&bytes, offset)))
                    || float(&bytes, 44).is_nan()
                    || float(&bytes, 48).is_nan()
                    || float(&bytes, 44) > float(&bytes, 48)
                {
                    return Err(E_INVALIDARG);
                }
                Ok(Self::Sampler(bytes))
            }
            Interface::Rasterizer => {
                let bytes = read_bytes(memory, ptr, 40)?;
                if !matches!(word(&bytes, 0), 2 | 3)
                    || !(1..=3).contains(&word(&bytes, 4))
                    || ![8, 24, 28, 32, 36]
                        .iter()
                        .all(|&offset| bool_word(word(&bytes, offset)))
                    || !float(&bytes, 16).is_finite()
                    || !float(&bytes, 20).is_finite()
                {
                    return Err(E_INVALIDARG);
                }
                Ok(Self::Rasterizer(bytes))
            }
            Interface::DepthStencil => {
                let bytes = read_bytes(memory, ptr, 52)?;
                if !bool_word(word(&bytes, 0))
                    || word(&bytes, 4) > 1
                    || !comparison(word(&bytes, 8))
                    || !bool_word(word(&bytes, 12))
                {
                    return Err(E_INVALIDARG);
                }
                if word(&bytes, 12) != 0
                    && !(20..=48)
                        .step_by(4)
                        .all(|offset| comparison(word(&bytes, offset)))
                {
                    return Err(E_INVALIDARG);
                }
                Ok(Self::DepthStencil(bytes))
            }
            Interface::Blend => {
                let bytes = read_bytes(memory, ptr, 264)?;
                validate_blend(&bytes)?;
                Ok(Self::Blend(bytes))
            }
            _ => Err(E_INVALIDARG),
        }
    }

    pub(super) fn read_blend1(memory: &GuestMemory, ptr: u64) -> Result<Self, u64> {
        let extended = read_bytes(memory, ptr, 328)?;
        let mut base = vec![0; 264];
        base[..8].copy_from_slice(&extended[..8]);
        let target_count = if word(&extended, 4) != 0 { 8 } else { 1 };
        for (slot, (source, dest)) in extended[8..]
            .as_chunks::<40>()
            .0
            .iter()
            .zip(base[8..].as_chunks_mut::<32>().0.iter_mut())
            .enumerate()
        {
            if slot < target_count {
                if !bool_word(word(source, 4)) || (word(source, 0) != 0 && word(source, 4) != 0) {
                    return Err(E_INVALIDARG);
                }
                if word(source, 4) != 0 {
                    if word(source, 32) > 15 {
                        return Err(E_INVALIDARG);
                    }
                    return Err(E_NOTIMPL);
                }
            }
            dest[..4].copy_from_slice(&source[..4]);
            dest[4..28].copy_from_slice(&source[8..32]);
            dest[28] = source[36];
        }
        validate_blend(&base)?;
        Ok(Self::Blend1 { base, extended })
    }

    pub(super) fn blend_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Blend(bytes) | Self::Blend1 { base: bytes, .. } => Some(bytes),
            _ => None,
        }
    }

    pub(super) fn write_blend1(&self, memory: &mut GuestMemory, ptr: u64) -> Result<(), u64> {
        if ptr == 0 {
            return Err(E_POINTER);
        }
        if let Self::Blend1 { extended, .. } = self {
            return memory.write_bytes(ptr, extended).map_err(|_| E_POINTER);
        }
        let base = self.blend_bytes().ok_or(E_INVALIDARG)?;
        let mut extended = vec![0; 328];
        extended[..8].copy_from_slice(&base[..8]);
        for (source, dest) in base[8..]
            .as_chunks::<32>()
            .0
            .iter()
            .zip(extended[8..].as_chunks_mut::<40>().0.iter_mut())
        {
            dest[..4].copy_from_slice(&source[..4]);
            dest[8..32].copy_from_slice(&source[4..28]);
            dest[32..36].copy_from_slice(&4u32.to_le_bytes()); // D3D11_LOGIC_OP_NOOP
            dest[36] = source[28];
        }
        memory.write_bytes(ptr, &extended).map_err(|_| E_POINTER)
    }

    pub(super) fn bytes(&self) -> &[u8] {
        match self {
            Self::Sampler(bytes)
            | Self::Rasterizer(bytes)
            | Self::DepthStencil(bytes)
            | Self::Blend(bytes)
            | Self::Blend1 { base: bytes, .. } => bytes,
        }
    }

    pub(super) fn write(&self, memory: &mut GuestMemory, ptr: u64) -> Result<(), u64> {
        if ptr == 0 {
            return Err(E_POINTER);
        }
        memory.write_bytes(ptr, self.bytes()).map_err(|_| E_POINTER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPermissions;

    #[test]
    fn packed_input_semantics_claim_disjoint_signature_components() {
        let mut parameter = SignatureParameter {
            name: "TEXCOORD".into(),
            semantic_index: 0,
            system_value: 0,
            component_type: 3,
            register: 0,
            mask: 3,
            read_write_mask: 3,
            stream: 0,
            min_precision: 0,
        };
        let mut masks = [0; 8];
        for register in 0..8 {
            parameter.register = register;
            parameter.mask = 3;
            claim_input_mask(&mut masks, &parameter, 3, 2).unwrap();
            parameter.mask = 12;
            claim_input_mask(&mut masks, &parameter, 3, 2).unwrap();
        }
        assert_eq!(masks, [15; 8]);
        assert_eq!(
            claim_input_mask(&mut masks, &parameter, 3, 2),
            Err(E_INVALIDARG)
        );
        parameter.register = 8;
        assert_eq!(
            claim_input_mask(&mut masks, &parameter, 3, 2),
            Err(E_NOTIMPL)
        );
    }

    #[test]
    fn blend1_independent_masks_round_trip_and_logic_ops_refuse() {
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let mut bytes = [0u8; 328];
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        bytes[8 + 36] = 15;
        bytes[8 + 40 + 36] = 7;
        memory.write_bytes(0x1000, &bytes).unwrap();
        let state = StateDesc::read_blend1(&memory, 0x1000).unwrap();
        let base = state.blend_bytes().unwrap();
        assert_eq!(base[8 + 28], 15);
        assert_eq!(base[8 + 32 + 28], 7);
        state.write_blend1(&mut memory, 0x1400).unwrap();
        let mut round_trip = [0; 328];
        memory.read_bytes(0x1400, &mut round_trip).unwrap();
        assert_eq!(round_trip, bytes);
        memory.write_u32(0x1000 + 8 + 4, 1).unwrap();
        assert_eq!(
            StateDesc::read_blend1(&memory, 0x1000).unwrap_err(),
            E_NOTIMPL
        );
    }
}
