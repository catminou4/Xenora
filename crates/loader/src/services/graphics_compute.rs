// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest imports for the synthetic, fixed-layout compute descriptor ABI.

use super::*;
use crate::graphics::compute::{ComputeViewKind, MAX_COMPUTE_BUFFER_BYTES};

fn handle(raw: u64) -> GraphicsHandle {
    GraphicsHandle::from_u64(raw)
}

// Win64 only specifies the low 32 bits of an argument of type UINT.
fn u32_arg(value: u64) -> u32 {
    value as u32
}

fn check_out(memory: &GuestMemory, out: u64) -> Result<(), GraphicsError> {
    if out == 0 || !writable_out(memory, out) {
        return Err(GraphicsError::InvalidDescriptor);
    }
    Ok(())
}

/// Guest writes can fail after a range check if lazy backing cannot be
/// materialized. Release the unpublished object in that case.
pub(super) fn publish_handle(
    graphics: &mut GraphicsContext,
    memory: &mut GuestMemory,
    out: u64,
    handle: GraphicsHandle,
    destroy: impl FnOnce(&mut GraphicsContext, GraphicsHandle) -> Result<(), GraphicsError>,
) -> Result<(), GraphicsError> {
    if memory.write_u64(out, handle.to_u64()).is_err() {
        destroy(graphics, handle)?;
        return Err(GraphicsError::InvalidDescriptor);
    }
    Ok(())
}

pub(super) fn destroy_unpublished_list(
    graphics: &mut GraphicsContext,
    list: GraphicsHandle,
) -> Result<(), GraphicsError> {
    graphics.close_command_list(list)?;
    graphics.destroy_command_list(list)
}

fn read_desc(memory: &GuestMemory, address: u64) -> Result<[u8; 16], GraphicsError> {
    if address == 0 {
        return Err(GraphicsError::InvalidDescriptor);
    }
    let mut desc = [0; 16];
    memory
        .read_bytes(address, &mut desc)
        .map_err(|_| GraphicsError::InvalidDescriptor)?;
    Ok(desc)
}

fn read_input(memory: &GuestMemory, address: u64, length: usize) -> Result<Vec<u8>, GraphicsError> {
    if address == 0 {
        return Err(GraphicsError::InvalidDescriptor);
    }
    let mut bytes = vec![0; length];
    memory
        .read_bytes(address, &mut bytes)
        .map_err(|_| GraphicsError::InvalidDescriptor)?;
    Ok(bytes)
}

fn create_root(
    graphics: &mut GraphicsContext,
    memory: &mut GuestMemory,
    [device, out]: [u64; 2],
) -> Result<(), GraphicsError> {
    check_out(memory, out)?;
    let root = graphics.create_compute_root_signature(handle(device))?;
    publish_handle(
        graphics,
        memory,
        out,
        root,
        GraphicsContext::destroy_compute_root_signature,
    )
}

fn create_pipeline(
    graphics: &mut GraphicsContext,
    memory: &mut GuestMemory,
    [device, root, desc_ptr, out]: [u64; 4],
) -> Result<(), GraphicsError> {
    check_out(memory, out)?;
    let desc = read_desc(memory, desc_ptr)?;
    let address = u64::from_le_bytes(
        desc[..8]
            .try_into()
            .map_err(|_| GraphicsError::InvalidDescriptor)?,
    );
    let length = u32::from_le_bytes(
        desc[8..12]
            .try_into()
            .map_err(|_| GraphicsError::InvalidDescriptor)?,
    ) as usize;
    let width = u32::from_le_bytes(
        desc[12..16]
            .try_into()
            .map_err(|_| GraphicsError::InvalidDescriptor)?,
    );
    if !(4..=1024).contains(&length) || !length.is_multiple_of(4) {
        return Err(GraphicsError::InvalidDescriptor);
    }
    let code = read_input(memory, address, length)?;
    let pipeline =
        graphics.create_compute_pipeline_state(handle(device), handle(root), &code, width)?;
    publish_handle(
        graphics,
        memory,
        out,
        pipeline,
        GraphicsContext::destroy_compute_pipeline_state,
    )
}

fn create_buffer(
    graphics: &mut GraphicsContext,
    memory: &mut GuestMemory,
    [device, initial_ptr, length, state, out]: [u64; 5],
) -> Result<(), GraphicsError> {
    check_out(memory, out)?;
    let length = usize::try_from(length).map_err(|_| GraphicsError::InvalidDescriptor)?;
    if !(4..=MAX_COMPUTE_BUFFER_BYTES).contains(&length) || !length.is_multiple_of(4) {
        return Err(GraphicsError::InvalidDescriptor);
    }
    let bytes = if initial_ptr == 0 {
        None
    } else {
        Some(read_input(memory, initial_ptr, length)?)
    };
    let buffer = graphics.create_compute_buffer(
        handle(device),
        length,
        ResourceStates(u32_arg(state)),
        bytes.as_deref(),
    )?;
    publish_handle(
        graphics,
        memory,
        out,
        buffer,
        GraphicsContext::destroy_resource,
    )
}

fn create_view(
    graphics: &mut GraphicsContext,
    memory: &GuestMemory,
    [device, heap, slot, resource, desc_ptr]: [u64; 5],
    kind: ComputeViewKind,
) -> Result<(), GraphicsError> {
    let desc = read_desc(memory, desc_ptr)?;
    let offset = u64::from_le_bytes(
        desc[..8]
            .try_into()
            .map_err(|_| GraphicsError::InvalidDescriptor)?,
    );
    let length = u64::from_le_bytes(
        desc[8..]
            .try_into()
            .map_err(|_| GraphicsError::InvalidDescriptor)?,
    );
    graphics.create_compute_view(
        handle(device),
        handle(heap),
        u32_arg(slot),
        handle(resource),
        kind,
        offset,
        length,
    )
}

fn register_compute<const N: usize>(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    name: &'static str,
    call: impl Fn(&mut GraphicsContext, &mut GuestMemory, [u64; N]) -> Result<(), GraphicsError>
    + Send
    + Sync
    + 'static,
) {
    let state = Arc::clone(state);
    registry.register(MODULE, name, move |args, _cpu, memory| {
        let mut values = [0; N];
        for (index, value) in values.iter_mut().enumerate() {
            let Ok(arg) = args.get(index, memory) else {
                return Ok(invalid_arg());
            };
            *value = arg;
        }
        let mut graphics = lock_graphics(&state)?;
        match call(&mut graphics, memory, values) {
            Ok(()) => Ok(ok()),
            Err(error) => Ok(binding_hresult(&error)),
        }
    });
    registry.set_status(MODULE, name, ServiceStatus::Implemented);
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    register_compute(
        registry,
        state,
        "XenoraCreateComputeRootSignature",
        create_root,
    );
    register_compute(
        registry,
        state,
        "XenoraCreateComputePipelineState",
        create_pipeline,
    );
    register_compute(registry, state, "XenoraCreateComputeBuffer", create_buffer);
    register_compute(
        registry,
        state,
        "XenoraCreateConstantBufferViewFromDesc",
        |graphics, memory, args| create_view(graphics, memory, args, ComputeViewKind::Constant),
    );
    register_compute(
        registry,
        state,
        "XenoraCreateBufferShaderResourceViewFromDesc",
        |graphics, memory, args| {
            create_view(graphics, memory, args, ComputeViewKind::ShaderResource)
        },
    );
    register_compute(
        registry,
        state,
        "XenoraCreateUnorderedAccessViewFromDesc",
        |graphics, memory, args| {
            create_view(graphics, memory, args, ComputeViewKind::UnorderedAccess)
        },
    );
    register_compute(
        registry,
        state,
        "XenoraSetComputeRootSignature",
        |graphics, _, [list, root]| {
            graphics.cmd_set_compute_root_signature(handle(list), handle(root))
        },
    );
    register_compute(
        registry,
        state,
        "XenoraSetComputePipelineState",
        |graphics, _, [list, pipeline]| {
            graphics.cmd_set_compute_pipeline_state(handle(list), handle(pipeline))
        },
    );
    register_compute(
        registry,
        state,
        "XenoraSetComputeRootDescriptorTable",
        |graphics, _, [list, index, heap, slot]| {
            graphics.cmd_set_compute_root_descriptor_table(
                handle(list),
                u32_arg(index),
                handle(heap),
                u32_arg(slot),
            )
        },
    );
    register_compute(
        registry,
        state,
        "XenoraDispatch",
        |graphics, _, [list, x, y, z]| {
            graphics.cmd_dispatch(handle(list), [u32_arg(x), u32_arg(y), u32_arg(z)])
        },
    );
    register_compute(
        registry,
        state,
        "XenoraDestroyComputePipelineState",
        |graphics, _, [pipeline]| graphics.destroy_compute_pipeline_state(handle(pipeline)),
    );
    register_compute(
        registry,
        state,
        "XenoraDestroyComputeRootSignature",
        |graphics, _, [root]| graphics.destroy_compute_root_signature(handle(root)),
    );
    // XenoraDestroyDescriptorHeap is intentionally not registered here: the
    // primary graphics registration owns it, validates the heap through
    // named_heap and forgets it through the shared registry.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_output_publication_releases_new_compute_handle() {
        let mut graphics = GraphicsContext::new();
        let device = graphics.create_device().unwrap();
        let root = graphics.create_compute_root_signature(device).unwrap();
        let mut memory = GuestMemory::new();
        // Deliberately fail the final write to exercise rollback independent of
        // the preflight (which normally catches an unmapped output earlier).
        assert!(
            publish_handle(
                &mut graphics,
                &mut memory,
                0x1000,
                root,
                GraphicsContext::destroy_compute_root_signature
            )
            .is_err()
        );
        assert!(graphics.destroy_compute_root_signature(root).is_err());
        let buffer = graphics
            .create_compute_buffer(device, 4, ResourceStates::UNORDERED_ACCESS, None)
            .unwrap();
        assert!(
            publish_handle(
                &mut graphics,
                &mut memory,
                0x1000,
                buffer,
                GraphicsContext::destroy_resource
            )
            .is_err()
        );
        assert!(graphics.resource_bytes(buffer).is_err());
        graphics.destroy_device(device).unwrap();
    }

    #[test]
    fn failed_output_publication_releases_shared_queue_allocator_and_list() {
        let mut graphics = GraphicsContext::new();
        let device = graphics.create_device().unwrap();
        let mut memory = GuestMemory::new();
        let queue = graphics
            .create_command_queue(device, CommandListType::Compute)
            .unwrap();
        assert!(
            publish_handle(
                &mut graphics,
                &mut memory,
                0x1000,
                queue,
                GraphicsContext::destroy_command_queue
            )
            .is_err()
        );
        assert_eq!(
            graphics.destroy_command_queue(queue),
            Err(GraphicsError::InvalidQueueHandle)
        );
        let allocator = graphics
            .create_command_allocator(device, CommandListType::Compute)
            .unwrap();
        let list = graphics
            .create_command_list(device, allocator, CommandListType::Compute)
            .unwrap();
        assert!(
            publish_handle(
                &mut graphics,
                &mut memory,
                0x1000,
                list,
                destroy_unpublished_list
            )
            .is_err()
        );
        assert_eq!(
            graphics.destroy_command_list(list),
            Err(GraphicsError::InvalidCommandListHandle)
        );
        assert!(
            publish_handle(
                &mut graphics,
                &mut memory,
                0x1000,
                allocator,
                GraphicsContext::destroy_command_allocator
            )
            .is_err()
        );
        assert_eq!(
            graphics.destroy_command_allocator(allocator),
            Err(GraphicsError::InvalidAllocatorHandle)
        );
        graphics.destroy_device(device).unwrap();
    }
}
