// SPDX-License-Identifier: GPL-3.0-or-later

//! Win64 exports for the synthetic translated graphics extension.

use super::*;
use crate::graphics::translated_mrt::{
    TranslatedColorBinding, TranslatedConstantBinding, TranslatedDepthBinding,
    TranslatedPipelineConfig, decode_stencil_reference,
};

pub(super) fn create_depth_stencil(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let device = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let width = args.get(1, memory).map_err(ExitReason::MemoryFault)? as u32;
    let height = args.get(2, memory).map_err(ExitReason::MemoryFault)? as u32;
    let out = args.get(3, memory).map_err(ExitReason::MemoryFault)?;
    if out == 0 || !writable_out(memory, out) {
        return Ok(invalid_arg());
    }
    let mut graphics = lock_graphics(state)?;
    let target = with_handle(
        device,
        memory,
        GraphicsError::InvalidDeviceHandle,
        |handle| graphics.create_translated_depth_stencil(handle, width, height),
    );
    match target {
        Ok(target) => {
            memory
                .write_u64(out, target.to_u64())
                .map_err(ExitReason::MemoryFault)?;
            Ok(ok())
        }
        Err(error) => Ok(binding_hresult(&error)),
    }
}

pub(super) fn create_pipeline(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    create_pipeline_impl(state, args, memory, false)
}

pub(super) fn create_pipeline_ex(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    create_pipeline_impl(state, args, memory, true)
}

fn create_pipeline_impl(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
    extended: bool,
) -> Result<u64, ExitReason> {
    let device = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let root = args.get(1, memory).map_err(ExitReason::MemoryFault)?;
    let vs = args.get(2, memory).map_err(ExitReason::MemoryFault)?;
    let vs_len = args.get(3, memory).map_err(ExitReason::MemoryFault)? as u32 as usize;
    let ps = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
    let ps_len = args.get(5, memory).map_err(ExitReason::MemoryFault)? as u32 as usize;
    let config = args.get(6, memory).map_err(ExitReason::MemoryFault)?;
    let out = args.get(7, memory).map_err(ExitReason::MemoryFault)?;
    let valid_code = |address: u64, len: usize| {
        address != 0 && (4..=1024).contains(&len) && len.is_multiple_of(4)
    };
    if out == 0
        || !writable_out(memory, out)
        || config == 0
        || !config.is_multiple_of(4)
        || !valid_code(vs, vs_len)
        || !valid_code(ps, ps_len)
    {
        return Ok(invalid_arg());
    }
    let length = if extended {
        TranslatedPipelineConfig::EXTENDED_BYTE_LENGTH
    } else {
        TranslatedPipelineConfig::BYTE_LENGTH
    };
    let mut config_bytes = vec![0; length];
    let mut vertex = vec![0; vs_len];
    let mut pixel = vec![0; ps_len];
    if memory.read_bytes(config, &mut config_bytes).is_err()
        || memory.read_bytes(vs, &mut vertex).is_err()
        || memory.read_bytes(ps, &mut pixel).is_err()
    {
        return Ok(invalid_arg());
    }
    let decoded = if extended {
        TranslatedPipelineConfig::decode_extended(&config_bytes)
    } else {
        TranslatedPipelineConfig::decode(&config_bytes)
    };
    let config = match decoded {
        Ok(config) => config,
        Err(error) => return Ok(binding_hresult(&error)),
    };
    let mut graphics = lock_graphics(state)?;
    let pipeline = with_handle(
        device,
        memory,
        GraphicsError::InvalidDeviceHandle,
        |device| {
            with_handle(root, memory, GraphicsError::InvalidDescriptor, |root| {
                graphics.create_translated_pipeline_state(
                    device,
                    root,
                    &vertex,
                    &pixel,
                    config.clone(),
                )
            })
        },
    );
    match pipeline {
        Ok(handle) => {
            memory
                .write_u64(out, handle.to_u64())
                .map_err(ExitReason::MemoryFault)?;
            Ok(ok())
        }
        Err(error) => Ok(binding_hresult(&error)),
    }
}

pub(super) fn set_render_targets(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let list = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let address = args.get(1, memory).map_err(ExitReason::MemoryFault)?;
    let count = args.get(2, memory).map_err(ExitReason::MemoryFault)? as u32 as usize;
    if count > 4 || (count == 0) != (address == 0) || !address.is_multiple_of(8) {
        return Ok(invalid_arg());
    }
    let mut bytes = vec![0; count * 16];
    if count != 0 && memory.read_bytes(address, &mut bytes).is_err() {
        return Ok(invalid_arg());
    }
    let mut bindings = Vec::with_capacity(count);
    for record in bytes.as_chunks::<16>().0 {
        let target = GraphicsHandle::from_u64(u64::from_le_bytes(record[..8].try_into().unwrap()));
        let clear = match u32::from_le_bytes(record[8..12].try_into().unwrap()) {
            0 if record[12..] == [0; 4] => None,
            1 => Some(record[12..].try_into().unwrap()),
            _ => return Ok(invalid_arg()),
        };
        bindings.push(TranslatedColorBinding { target, clear });
    }
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        list,
        memory,
        GraphicsError::InvalidCommandListHandle,
        |list| graphics.cmd_set_translated_render_targets(list, &bindings),
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}

pub(super) fn set_depth_stencil(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let list = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let target = args.get(1, memory).map_err(ExitReason::MemoryFault)?;
    let flags = args.get(2, memory).map_err(ExitReason::MemoryFault)? as u32;
    let depth = args.get(3, memory).map_err(ExitReason::MemoryFault)? as u32;
    let stencil = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32;
    if flags > 3
        || (target == 0 && flags != 0)
        || (flags & 1 == 0 && depth != 0)
        || (flags & 2 == 0 && stencil != 0)
        || stencil > 255
    {
        return Ok(invalid_arg());
    }
    let depth = f32::from_bits(depth);
    if flags & 1 != 0 && !(0.0..=1.0).contains(&depth) {
        return Ok(invalid_arg());
    }
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        list,
        memory,
        GraphicsError::InvalidCommandListHandle,
        |list| {
            let binding = (target != 0).then_some(TranslatedDepthBinding {
                target: GraphicsHandle::from_u64(target),
                clear_depth: (flags & 1 != 0).then_some(depth),
                clear_stencil: (flags & 2 != 0).then_some(stencil as u8),
            });
            graphics.cmd_set_translated_depth_stencil(list, binding)
        },
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}

pub(super) fn set_stencil_reference(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let list = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let reference = args.get(1, memory).map_err(ExitReason::MemoryFault)? as u32;
    let Ok(reference) = decode_stencil_reference(u64::from(reference)) else {
        return Ok(invalid_arg());
    };
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        list,
        memory,
        GraphicsError::InvalidCommandListHandle,
        |list| graphics.cmd_set_translated_stencil_reference(list, reference),
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}

pub(super) fn set_constant_buffer(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let list = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let stage = args.get(1, memory).map_err(ExitReason::MemoryFault)? as u32 as usize;
    let slot = args.get(2, memory).map_err(ExitReason::MemoryFault)? as u32 as usize;
    let address = args.get(3, memory).map_err(ExitReason::MemoryFault)?;
    let byte_length = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32 as usize;
    if stage > 1 || slot > 3 {
        return Ok(invalid_arg());
    }
    let binding = match (TranslatedConstantBinding {
        address,
        byte_length,
    })
    .validate()
    {
        Ok(binding) => binding,
        Err(error) => return Ok(binding_hresult(&error)),
    };
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        list,
        memory,
        GraphicsError::InvalidCommandListHandle,
        |list| graphics.cmd_set_translated_constant_buffer(list, stage, slot, binding),
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}

pub(super) fn set_scissor_rect(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let list = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let left = args.get(1, memory).map_err(ExitReason::MemoryFault)? as i32;
    let top = args.get(2, memory).map_err(ExitReason::MemoryFault)? as i32;
    let right = args.get(3, memory).map_err(ExitReason::MemoryFault)? as i32;
    let bottom = args.get(4, memory).map_err(ExitReason::MemoryFault)? as i32;
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        list,
        memory,
        GraphicsError::InvalidCommandListHandle,
        |list| graphics.cmd_set_scissor_rect(list, left, top, right, bottom),
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}

/// `(list, positionOffset, attributeOffset, instanceAttributeOffset, stepRate)`.
pub(super) fn set_input_layout(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    use crate::graphics::translated_mrt::TranslatedInputLayout;
    let list = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let position_offset = args.get(1, memory).map_err(ExitReason::MemoryFault)? as u32 as usize;
    let attribute_offset = args.get(2, memory).map_err(ExitReason::MemoryFault)? as u32 as usize;
    let instance_attribute_offset =
        args.get(3, memory).map_err(ExitReason::MemoryFault)? as u32 as usize;
    let step = args.get(4, memory).map_err(ExitReason::MemoryFault)? as u32;
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        list,
        memory,
        GraphicsError::InvalidCommandListHandle,
        |list| {
            graphics.cmd_set_translated_input_layout(
                list,
                TranslatedInputLayout {
                    position_offset,
                    attribute_offset,
                    instance_attribute_offset,
                },
                step,
            )
        },
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}

/// `(list, indexCount, instanceCount, startIndex, baseVertex, startInstance)`.
pub(super) fn draw_indexed_instanced(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let list = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let indices = args.get(1, memory).map_err(ExitReason::MemoryFault)? as u32;
    let instances = args.get(2, memory).map_err(ExitReason::MemoryFault)? as u32;
    let first = args.get(3, memory).map_err(ExitReason::MemoryFault)? as u32;
    let base = args.get(4, memory).map_err(ExitReason::MemoryFault)? as i32;
    let start = args.get(5, memory).map_err(ExitReason::MemoryFault)? as u32;
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        list,
        memory,
        GraphicsError::InvalidCommandListHandle,
        |list| graphics.cmd_draw_indexed_instanced(list, indices, instances, first, base, start),
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}

/// `(device, byteStride, argumentType, outSignature)`. One 20-byte indexed record.
pub(super) fn create_command_signature(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let device = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let stride = args.get(1, memory).map_err(ExitReason::MemoryFault)? as u32;
    let kind = args.get(2, memory).map_err(ExitReason::MemoryFault)? as u32;
    let out = args.get(3, memory).map_err(ExitReason::MemoryFault)?;
    if out == 0 || !writable_out(memory, out) {
        return Ok(invalid_arg());
    }
    let mut graphics = lock_graphics(state)?;
    match with_handle(
        device,
        memory,
        GraphicsError::InvalidDeviceHandle,
        |device| graphics.create_command_signature(device, stride, kind),
    ) {
        Ok(signature) => {
            if memory.write_u64(out, signature.to_u64()).is_err() {
                graphics
                    .destroy_command_signature(signature)
                    .expect("new signature has no references");
                return Ok(invalid_arg());
            }
            Ok(ok())
        }
        Err(error) => Ok(binding_hresult(&error)),
    }
}

/// `(list, signature, maxCount, argumentBuffer, argumentOffset, countBuffer, countOffset)`.
pub(super) fn execute_indirect(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let list = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let signature = args.get(1, memory).map_err(ExitReason::MemoryFault)?;
    let max_count = args.get(2, memory).map_err(ExitReason::MemoryFault)? as u32;
    let argument_buffer = args.get(3, memory).map_err(ExitReason::MemoryFault)?;
    let argument_offset = args.get(4, memory).map_err(ExitReason::MemoryFault)?;
    let count_buffer = args.get(5, memory).map_err(ExitReason::MemoryFault)?;
    let count_offset = args.get(6, memory).map_err(ExitReason::MemoryFault)?;
    if count_buffer == 0 && count_offset != 0 {
        return Ok(invalid_arg());
    }
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        list,
        memory,
        GraphicsError::InvalidCommandListHandle,
        |list| {
            with_handle(
                signature,
                memory,
                GraphicsError::InvalidCommandSignatureHandle,
                |signature| {
                    with_handle(
                        argument_buffer,
                        memory,
                        GraphicsError::InvalidResourceHandle,
                        |arguments| {
                            if count_buffer == 0 {
                                graphics.cmd_execute_indirect(
                                    list,
                                    signature,
                                    max_count,
                                    arguments,
                                    argument_offset,
                                    None,
                                )
                            } else {
                                with_handle(
                                    count_buffer,
                                    memory,
                                    GraphicsError::InvalidResourceHandle,
                                    |count| {
                                        graphics.cmd_execute_indirect(
                                            list,
                                            signature,
                                            max_count,
                                            arguments,
                                            argument_offset,
                                            Some((count, count_offset)),
                                        )
                                    },
                                )
                            }
                        },
                    )
                },
            )
        },
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}

pub(super) fn destroy_command_signature(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let raw = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        raw,
        memory,
        GraphicsError::InvalidCommandSignatureHandle,
        |signature| graphics.destroy_command_signature(signature),
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}

/// `(list, resource, before, after)` records an existing resource transition.
pub(super) fn resource_barrier(
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let list = args.get(0, memory).map_err(ExitReason::MemoryFault)?;
    let resource = args.get(1, memory).map_err(ExitReason::MemoryFault)?;
    let before = ResourceStates(args.get(2, memory).map_err(ExitReason::MemoryFault)? as u32);
    let after = ResourceStates(args.get(3, memory).map_err(ExitReason::MemoryFault)? as u32);
    let mut graphics = lock_graphics(state)?;
    let result = with_handle(
        list,
        memory,
        GraphicsError::InvalidCommandListHandle,
        |list| {
            with_handle(
                resource,
                memory,
                GraphicsError::InvalidResourceHandle,
                |resource| graphics.cmd_resource_barrier_strict(list, resource, before, after),
            )
        },
    );
    Ok(result.map_or_else(|error| binding_hresult(&error), |_| ok()))
}
