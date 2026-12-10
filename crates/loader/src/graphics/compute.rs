// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded synthetic guest compute commands over host-owned storage.

use super::*;
use xenora_ref::guest_compute::{
    Dispatch, MAX_BUFFER_WORDS, MAX_GROUP_AXIS, MAX_GROUP_WIDTH, MAX_GROUPS, MAX_LOOP_ITERATIONS,
};

pub const MAX_COMPUTE_BUFFER_BYTES: usize = MAX_BUFFER_WORDS * 4;
const MAX_COMPUTE_COMMANDS: usize = 64;
const MAX_COMPUTE_OBJECTS: usize = 64;
const TABLE_WIDTH: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputeViewKind {
    Constant,
    ShaderResource,
    UnorderedAccess,
}

impl ComputeViewKind {
    fn state(self) -> ResourceStates {
        match self {
            Self::Constant => ResourceStates::VERTEX_AND_CONSTANT_BUFFER,
            Self::ShaderResource => ResourceStates::NON_PIXEL_SHADER_RESOURCE,
            Self::UnorderedAccess => ResourceStates::UNORDERED_ACCESS,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ComputeView {
    resource: GraphicsHandle,
    kind: ComputeViewKind,
    offset: usize,
    length: usize,
}

struct ComputePipeline {
    device: GraphicsHandle,
    root: GraphicsHandle,
    code: Vec<u8>,
    width: u32,
    shader: xenora_shader::GuestComputeShader,
}

type ComputeBackend =
    Arc<dyn Fn(&str, &Dispatch) -> Result<[Vec<u32>; 4], GraphicsError> + Send + Sync>;

#[derive(Default)]
pub(super) struct ComputeState {
    buffers: std::collections::HashSet<GraphicsHandle>,
    roots: HashMap<GraphicsHandle, GraphicsHandle>,
    pipelines: HashMap<GraphicsHandle, ComputePipeline>,
    backend: Option<ComputeBackend>,
}

impl ComputeState {
    pub(super) fn owns_objects_of(&self, device: GraphicsHandle) -> bool {
        self.roots.values().any(|owner| *owner == device)
            || self
                .pipelines
                .values()
                .any(|pipeline| pipeline.device == device)
    }

    pub(super) fn forget_buffer(&mut self, buffer: GraphicsHandle) {
        self.buffers.remove(&buffer);
    }

    pub(super) fn clear_backend(&mut self) {
        self.backend = None;
    }
}

#[derive(Clone, Debug)]
pub enum ComputeCommand {
    SetRoot(GraphicsHandle),
    SetPipeline(GraphicsHandle),
    SetTable { heap: GraphicsHandle, slot: u32 },
    Dispatch([u32; 3]),
}

impl GraphicsContext {
    pub fn set_metal_compute_backend<F>(&mut self, backend: F)
    where
        F: Fn(&str, &Dispatch) -> Result<[Vec<u32>; 4], GraphicsError> + Send + Sync + 'static,
    {
        self.compute.backend = Some(Arc::new(backend));
        self.backend_id = GraphicsBackendId::MetalNative;
    }

    pub fn create_compute_root_signature(
        &mut self,
        device: GraphicsHandle,
    ) -> Result<GraphicsHandle, GraphicsError> {
        if !self.devices.contains_key(&device) {
            return Err(GraphicsError::InvalidDeviceHandle);
        }
        if self.compute.roots.len() >= MAX_COMPUTE_OBJECTS {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let handle = self.allocate_handle();
        self.compute.roots.insert(handle, device);
        Ok(handle)
    }

    pub fn create_compute_pipeline_state(
        &mut self,
        device: GraphicsHandle,
        root: GraphicsHandle,
        code: &[u8],
        width: u32,
    ) -> Result<GraphicsHandle, GraphicsError> {
        if !self.devices.contains_key(&device) {
            return Err(GraphicsError::InvalidDeviceHandle);
        }
        if self.compute.roots.get(&root) != Some(&device)
            || !(1..=MAX_GROUP_WIDTH).contains(&width)
            || !width.is_multiple_of(32)
            || !(4..=1024).contains(&code.len())
            || !code.len().is_multiple_of(4)
            || self.compute.pipelines.len() >= MAX_COMPUTE_OBJECTS
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let shader =
            xenora_shader::compile_guest_compute(xenora_shader::Architecture::Gfx1030, code)
                .map_err(|error| GraphicsError::ShaderCompilation(error.to_string()))?;
        let handle = self.allocate_handle();
        self.compute.pipelines.insert(
            handle,
            ComputePipeline {
                device,
                root,
                code: code.to_vec(),
                width,
                shader,
            },
        );
        Ok(handle)
    }

    pub fn create_compute_buffer(
        &mut self,
        device: GraphicsHandle,
        length: usize,
        state: ResourceStates,
        initial: Option<&[u8]>,
    ) -> Result<GraphicsHandle, GraphicsError> {
        if !(4..=MAX_COMPUTE_BUFFER_BYTES).contains(&length)
            || !length.is_multiple_of(4)
            || !valid_buffer_state(state)
            || initial.is_some_and(|bytes| bytes.len() != length)
            || self.compute.buffers.len() >= MAX_COMPUTE_OBJECTS
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let handle = self.create_committed_resource(
            device,
            ResourceDesc {
                dimension: ResourceDimension::Buffer,
                width: length as u64,
                height: 1,
                depth_or_array_size: 1,
                mip_levels: 1,
                format_rgba8: false,
            },
            state,
            None,
        )?;
        if let Some(bytes) = initial {
            self.resources
                .get_mut(&handle)
                .ok_or(GraphicsError::InvalidResourceHandle)?
                .data
                .copy_from_slice(bytes);
        }
        self.compute.buffers.insert(handle);
        Ok(handle)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_compute_view(
        &mut self,
        device: GraphicsHandle,
        heap: GraphicsHandle,
        slot: u32,
        resource: GraphicsHandle,
        kind: ComputeViewKind,
        offset: u64,
        length: u64,
    ) -> Result<(), GraphicsError> {
        let view_heap = self.descriptor_heap(heap)?;
        let res = self.compute_resource(resource, device)?;
        if view_heap.device != device
            || !offset.is_multiple_of(4)
            || !length.is_multiple_of(4)
            || length == 0
            || offset
                .checked_add(length)
                .is_none_or(|end| end > res.data.len() as u64)
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let dest = self
            .cpu_descriptor_handle_for_heap_start(heap)?
            .offset(slot)
            .ok_or(GraphicsError::InvalidDescriptor)?;
        self.write_descriptor(
            dest,
            DescriptorHeapType::CbvSrvUav,
            Descriptor::Compute(ComputeView {
                resource,
                kind,
                offset: offset as usize,
                length: length as usize,
            }),
            Some(device),
        )
    }

    fn compute_resource(
        &self,
        handle: GraphicsHandle,
        device: GraphicsHandle,
    ) -> Result<&GraphicsResource, GraphicsError> {
        let res = self
            .resources
            .get(&handle)
            .ok_or(GraphicsError::InvalidResourceHandle)?;
        if !self.compute.buffers.contains(&handle)
            || res.device != device
            || res.desc.dimension != ResourceDimension::Buffer
            || res.guest_backing_addr.is_some()
            || !(4..=MAX_COMPUTE_BUFFER_BYTES).contains(&res.data.len())
            || !res.data.len().is_multiple_of(4)
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        Ok(res)
    }

    fn compute_list(&self, list: GraphicsHandle) -> Result<&GraphicsCommandList, GraphicsError> {
        let list = self
            .command_lists
            .get(&list)
            .ok_or(GraphicsError::InvalidCommandListHandle)?;
        let allocator = self
            .allocators
            .get(&list.allocator)
            .ok_or(GraphicsError::InvalidAllocatorHandle)?;
        if !matches!(
            list.list_type,
            CommandListType::Compute | CommandListType::Direct
        ) || allocator.device != list.device
            || allocator.list_type != list.list_type
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        Ok(list)
    }

    pub(super) fn compute_table_references(
        &self,
        command: &GraphicsCommand,
        resource: GraphicsHandle,
    ) -> bool {
        let GraphicsCommand::Compute(ComputeCommand::SetTable { heap, slot }) = command else {
            return false;
        };
        self.descriptor_heap(*heap)
            .ok()
            .and_then(|heap| heap.slots.get(*slot as usize..*slot as usize + TABLE_WIDTH))
            .is_some_and(|slots| {
                slots.iter().any(|descriptor|
                matches!(descriptor, Some(Descriptor::Compute(view)) if view.resource == resource))
            })
    }

    fn record_compute(
        &mut self,
        list: GraphicsHandle,
        command: ComputeCommand,
    ) -> Result<(), GraphicsError> {
        let current = self.compute_list(list)?;
        if current.commands.len() >= MAX_COMPUTE_COMMANDS
            || current.commands.iter().any(|cmd| !compute_compatible(cmd))
        {
            return Err(GraphicsError::Unsupported(
                "mixed or oversized compute command list",
            ));
        }
        self.recording_list(list)?
            .commands
            .push(GraphicsCommand::Compute(command));
        Ok(())
    }

    pub fn cmd_set_compute_root_signature(
        &mut self,
        list: GraphicsHandle,
        root: GraphicsHandle,
    ) -> Result<(), GraphicsError> {
        if self.compute.roots.get(&root) != Some(&self.compute_list(list)?.device) {
            return Err(GraphicsError::InvalidDescriptor);
        }
        self.record_compute(list, ComputeCommand::SetRoot(root))
    }

    pub fn cmd_set_compute_pipeline_state(
        &mut self,
        list: GraphicsHandle,
        pipeline: GraphicsHandle,
    ) -> Result<(), GraphicsError> {
        if self.compute.pipelines.get(&pipeline).map(|p| p.device)
            != Some(self.compute_list(list)?.device)
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        self.record_compute(list, ComputeCommand::SetPipeline(pipeline))
    }

    pub fn cmd_set_compute_root_descriptor_table(
        &mut self,
        list: GraphicsHandle,
        index: u32,
        heap: GraphicsHandle,
        slot: u32,
    ) -> Result<(), GraphicsError> {
        let view_heap = self.descriptor_heap(heap)?;
        if index != 0
            || view_heap.device != self.compute_list(list)?.device
            || view_heap.heap_type != DescriptorHeapType::CbvSrvUav
            || (slot as usize)
                .checked_add(TABLE_WIDTH)
                .is_none_or(|end| end > view_heap.slots.len())
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        self.record_compute(list, ComputeCommand::SetTable { heap, slot })
    }

    pub fn cmd_dispatch(
        &mut self,
        list: GraphicsHandle,
        groups: [u32; 3],
    ) -> Result<(), GraphicsError> {
        if groups
            .iter()
            .any(|axis| !(1..=MAX_GROUP_AXIS).contains(axis))
            || groups.iter().product::<u32>() > MAX_GROUPS
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        self.record_compute(list, ComputeCommand::Dispatch(groups))
    }

    pub fn destroy_compute_pipeline_state(
        &mut self,
        handle: GraphicsHandle,
    ) -> Result<(), GraphicsError> {
        if !self.compute.pipelines.contains_key(&handle) {
            return Err(GraphicsError::InvalidDescriptor);
        }
        if self.command_lists.values().any(|list| list.commands.iter().any(|command| matches!(command, GraphicsCommand::Compute(ComputeCommand::SetPipeline(pipeline)) if *pipeline == handle))) {
            return Err(GraphicsError::ResourceLifetimeViolation);
        }
        self.compute.pipelines.remove(&handle);
        Ok(())
    }

    pub fn destroy_compute_root_signature(
        &mut self,
        handle: GraphicsHandle,
    ) -> Result<(), GraphicsError> {
        if !self.compute.roots.contains_key(&handle) {
            return Err(GraphicsError::InvalidDescriptor);
        }
        if self.compute.pipelines.values().any(|p| p.root == handle) || self.command_lists.values().any(|list| list.commands.iter().any(|cmd| matches!(cmd, GraphicsCommand::Compute(ComputeCommand::SetRoot(root)) if *root == handle))) {
            return Err(GraphicsError::ResourceLifetimeViolation);
        }
        self.compute.roots.remove(&handle);
        Ok(())
    }

    pub fn destroy_descriptor_heap(&mut self, handle: GraphicsHandle) -> Result<(), GraphicsError> {
        self.descriptor_heap(handle)?;
        if self.command_lists.values().any(|list| list.commands.iter().any(|command| matches!(command, GraphicsCommand::SetDescriptorHeaps { heaps } if heaps.contains(&handle)) || matches!(command, GraphicsCommand::Compute(ComputeCommand::SetTable { heap, .. }) if *heap == handle))) {
            return Err(GraphicsError::ResourceLifetimeViolation);
        }
        self.descriptor_heaps.remove(&handle.id);
        Ok(())
    }

    pub(super) fn execute_compute_list(
        &mut self,
        queue: GraphicsHandle,
        list: GraphicsHandle,
        backend: GraphicsBackendId,
    ) -> Result<ExecutionOutcome, GraphicsError> {
        let command_list = self.compute_list(list)?;
        let queue_info = self
            .queues
            .get(&queue)
            .ok_or(GraphicsError::InvalidQueueHandle)?;
        let device = command_list.device;
        if queue_info.device != device
            || !matches!(
                queue_info.list_type,
                CommandListType::Compute | CommandListType::Direct
            )
            || (queue_info.list_type == CommandListType::Compute
                && command_list.list_type != CommandListType::Compute)
            || command_list.commands.len() > MAX_COMPUTE_COMMANDS
            || command_list
                .commands
                .iter()
                .any(|command| !compute_compatible(command))
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        if self.frame.pending_on(queue) {
            return Err(GraphicsError::ResourceLifetimeViolation);
        }
        if backend == GraphicsBackendId::MetalNative
            && self.compute.backend.is_none()
            && command_list
                .commands
                .iter()
                .any(|cmd| matches!(cmd, GraphicsCommand::Compute(ComputeCommand::Dispatch(_))))
        {
            return Err(GraphicsError::NativeMetalRequired);
        }
        self.apply_queue_waits(queue, backend)?;
        let command_list = self.compute_list(list)?;
        let mut staged: HashMap<GraphicsHandle, GraphicsResource> = HashMap::new();
        let mut root = None;
        let mut pipeline = None;
        let mut heap = None;
        let mut table = None;
        for command in &command_list.commands {
            match command {
                GraphicsCommand::SetDescriptorHeaps { heaps } => {
                    if heaps.len() > 1 {
                        return Err(GraphicsError::InvalidDescriptor);
                    }
                    let next = heaps.first().copied();
                    if let Some(handle) = next {
                        let info = self.descriptor_heap(handle)?;
                        if info.device != device || info.heap_type != DescriptorHeapType::CbvSrvUav
                        {
                            return Err(GraphicsError::InvalidDescriptor);
                        }
                    }
                    if heap != next {
                        table = None;
                    }
                    heap = next;
                }
                GraphicsCommand::Compute(ComputeCommand::SetRoot(handle)) => {
                    if self.compute.roots.get(handle) != Some(&device) {
                        return Err(GraphicsError::InvalidDescriptor);
                    }
                    if root != Some(*handle) {
                        table = None;
                    }
                    root = Some(*handle);
                }
                GraphicsCommand::Compute(ComputeCommand::SetPipeline(handle)) => {
                    let selected = self
                        .compute
                        .pipelines
                        .get(handle)
                        .ok_or(GraphicsError::InvalidDescriptor)?;
                    if selected.device != device {
                        return Err(GraphicsError::InvalidDescriptor);
                    }
                    pipeline = Some(selected);
                }
                GraphicsCommand::Compute(ComputeCommand::SetTable {
                    heap: table_heap,
                    slot,
                }) => {
                    if root.is_none() || heap != Some(*table_heap) {
                        return Err(GraphicsError::InvalidDescriptor);
                    }
                    table = Some((*table_heap, *slot));
                }
                GraphicsCommand::Compute(ComputeCommand::Dispatch(groups)) => {
                    let selected = pipeline.ok_or(GraphicsError::InvalidDescriptor)?;
                    if root != Some(selected.root) {
                        return Err(GraphicsError::InvalidDescriptor);
                    }
                    let (heap, slot) = table.ok_or(GraphicsError::InvalidDescriptor)?;
                    self.run_guest_dispatch(
                        device,
                        selected,
                        heap,
                        slot,
                        *groups,
                        backend,
                        &mut staged,
                    )?;
                }
                GraphicsCommand::ResourceBarrier {
                    resource,
                    before,
                    after,
                    ..
                } => {
                    let value = self.stage_compute_resource(&mut staged, *resource, device)?;
                    if value.state != *before || !valid_buffer_state(*after) {
                        return Err(GraphicsError::ResourceLifetimeViolation);
                    }
                    value.state = *after;
                }
                GraphicsCommand::CopyBufferRegion {
                    dst,
                    dst_offset,
                    src,
                    src_offset,
                    num_bytes,
                } => {
                    if dst == src {
                        return Err(GraphicsError::InvalidDescriptor);
                    }
                    let source = self.stage_compute_resource(&mut staged, *src, device)?;
                    if source.state != ResourceStates::COPY_SOURCE {
                        return Err(GraphicsError::ResourceLifetimeViolation);
                    }
                    let bytes = source
                        .data
                        .get(copy_range(*src_offset, *num_bytes)?)
                        .ok_or(GraphicsError::CopyOutOfRange)?
                        .to_vec();
                    let destination = self.stage_compute_resource(&mut staged, *dst, device)?;
                    if destination.state != ResourceStates::COPY_DEST {
                        return Err(GraphicsError::ResourceLifetimeViolation);
                    }
                    destination
                        .data
                        .get_mut(copy_range(*dst_offset, *num_bytes)?)
                        .ok_or(GraphicsError::CopyOutOfRange)?
                        .copy_from_slice(&bytes);
                }
                _ => {
                    return Err(GraphicsError::Unsupported(
                        "mixed compute and graphics commands",
                    ));
                }
            }
        }
        for (handle, resource) in staged {
            self.resources.insert(handle, resource);
        }
        self.queues
            .get_mut(&queue)
            .ok_or(GraphicsError::InvalidQueueHandle)?
            .submitted_lists
            .push(list);
        Ok(ExecutionOutcome {
            backend,
            pixels: Vec::new(),
            width: 0,
            height: 0,
            draw_count: 0,
        })
    }

    fn stage_compute_resource<'a>(
        &self,
        staged: &'a mut HashMap<GraphicsHandle, GraphicsResource>,
        handle: GraphicsHandle,
        device: GraphicsHandle,
    ) -> Result<&'a mut GraphicsResource, GraphicsError> {
        if !staged.contains_key(&handle) && staged.len() >= MAX_COMPUTE_OBJECTS {
            return Err(GraphicsError::InvalidDescriptor);
        }
        match staged.entry(handle) {
            std::collections::hash_map::Entry::Occupied(entry) => Ok(entry.into_mut()),
            std::collections::hash_map::Entry::Vacant(entry) => {
                Ok(entry.insert(self.compute_resource(handle, device)?.clone()))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_guest_dispatch(
        &self,
        device: GraphicsHandle,
        pipeline: &ComputePipeline,
        heap: GraphicsHandle,
        slot: u32,
        groups: [u32; 3],
        backend: GraphicsBackendId,
        staged: &mut HashMap<GraphicsHandle, GraphicsResource>,
    ) -> Result<(), GraphicsError> {
        let descriptors = self
            .descriptor_heap(heap)?
            .slots
            .get(slot as usize..slot as usize + TABLE_WIDTH)
            .ok_or(GraphicsError::InvalidDescriptor)?;
        let mut dispatch = Dispatch {
            thread_group_count: groups,
            group_width: pipeline.width,
            cbv: Vec::new(),
            srv: Default::default(),
            uav: Default::default(),
        };
        let mut views: Vec<ComputeView> = Vec::new();
        let mut output_views = [None; 4];
        for (index, descriptor) in descriptors.iter().enumerate() {
            let (required, kind) = match index {
                0 => (pipeline.shader.cbv_words != 0, ComputeViewKind::Constant),
                1..=4 => (
                    pipeline.shader.srv[index - 1],
                    ComputeViewKind::ShaderResource,
                ),
                _ => (
                    pipeline.shader.uav[index - 5],
                    ComputeViewKind::UnorderedAccess,
                ),
            };
            if !required {
                continue;
            }
            let Some(Descriptor::Compute(view)) = descriptor else {
                return Err(GraphicsError::InvalidDescriptor);
            };
            if view.kind != kind
                || views.iter().any(|prior| {
                    prior.resource == view.resource
                        && (kind == ComputeViewKind::UnorderedAccess
                            || prior.kind == ComputeViewKind::UnorderedAccess)
                })
            {
                return Err(GraphicsError::InvalidDescriptor);
            }
            views.push(*view);
            let resource = self.stage_compute_resource(staged, view.resource, device)?;
            if resource.state != kind.state() {
                return Err(GraphicsError::ResourceLifetimeViolation);
            }
            let words: Vec<u32> = resource
                .data
                .get(view.offset..view.offset + view.length)
                .ok_or(GraphicsError::InvalidDescriptor)?
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_le_bytes)
                .collect();
            match kind {
                ComputeViewKind::Constant => dispatch.cbv = words,
                ComputeViewKind::ShaderResource => dispatch.srv[index - 1] = words,
                ComputeViewKind::UnorderedAccess => {
                    dispatch.uav[index - 5] = words;
                    output_views[index - 5] = Some(*view);
                }
            }
        }
        if dispatch.cbv.len() < pipeline.shader.cbv_words
            || pipeline.shader.loop_count_words.iter().any(|index| {
                dispatch
                    .cbv
                    .get(*index)
                    .is_none_or(|count| !(1..=MAX_LOOP_ITERATIONS).contains(count))
            })
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        dispatch
            .validate()
            .map_err(|_| GraphicsError::InvalidDescriptor)?;
        let outputs = match backend {
            GraphicsBackendId::SoftwareReference => {
                xenora_ref::guest_compute::execute(&pipeline.code, &dispatch)
                    .map_err(|error| GraphicsError::BackendError(error.to_string()))?
            }
            GraphicsBackendId::MetalNative => self
                .compute
                .backend
                .as_ref()
                .ok_or(GraphicsError::NativeMetalRequired)?(
                &pipeline.shader.msl, &dispatch
            )?,
        };
        for (index, words) in outputs.iter().enumerate() {
            if words.len() != dispatch.uav[index].len() {
                return Err(GraphicsError::BackendError(
                    "wrong compute output length".into(),
                ));
            }
            if let Some(view) = output_views[index] {
                let resource = self.stage_compute_resource(staged, view.resource, device)?;
                let bytes = resource
                    .data
                    .get_mut(view.offset..view.offset + view.length)
                    .ok_or(GraphicsError::InvalidDescriptor)?;
                for (word, dest) in words.iter().zip(bytes.as_chunks_mut::<4>().0) {
                    *dest = word.to_le_bytes();
                }
            }
        }
        Ok(())
    }
}

fn valid_buffer_state(state: ResourceStates) -> bool {
    matches!(
        state,
        ResourceStates::COMMON
            | ResourceStates::VERTEX_AND_CONSTANT_BUFFER
            | ResourceStates::NON_PIXEL_SHADER_RESOURCE
            | ResourceStates::UNORDERED_ACCESS
            | ResourceStates::COPY_DEST
            | ResourceStates::COPY_SOURCE
    )
}

fn copy_range(offset: u64, length: u64) -> Result<std::ops::Range<usize>, GraphicsError> {
    let end = offset
        .checked_add(length)
        .ok_or(GraphicsError::CopyOutOfRange)?;
    Ok(
        usize::try_from(offset).map_err(|_| GraphicsError::CopyOutOfRange)?
            ..usize::try_from(end).map_err(|_| GraphicsError::CopyOutOfRange)?,
    )
}

fn compute_compatible(command: &GraphicsCommand) -> bool {
    matches!(
        command,
        GraphicsCommand::Compute(_)
            | GraphicsCommand::SetDescriptorHeaps { .. }
            | GraphicsCommand::ResourceBarrier { .. }
            | GraphicsCommand::CopyBufferRegion { .. }
    )
}

/// A compute-type list or a direct list that records a compute command uses
/// the same bounded command stream even for subsequent shared commands.
pub(super) fn is_compute_list(list: &GraphicsCommandList) -> bool {
    list.list_type == CommandListType::Compute
        || list
            .commands
            .iter()
            .any(|command| matches!(command, GraphicsCommand::Compute(_)))
}

pub(super) fn check_graphics_recording(list: &GraphicsCommandList) -> Result<(), GraphicsError> {
    if !list.is_recording {
        return Err(GraphicsError::CommandListNotRecording);
    }
    if is_compute_list(list) {
        return Err(GraphicsError::Unsupported(
            "graphics-only command on compute list",
        ));
    }
    Ok(())
}

pub(super) fn check_shared_record_capacity(
    list: &GraphicsCommandList,
) -> Result<(), GraphicsError> {
    if is_compute_list(list) && list.commands.len() >= MAX_COMPUTE_COMMANDS {
        return Err(GraphicsError::Unsupported("oversized compute command list"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_list(ctx: &mut GraphicsContext, device: GraphicsHandle) -> GraphicsHandle {
        let allocator = ctx
            .create_command_allocator(device, CommandListType::Compute)
            .unwrap();
        ctx.create_command_list(device, allocator, CommandListType::Compute)
            .unwrap()
    }

    fn bind_list(
        ctx: &mut GraphicsContext,
        list: GraphicsHandle,
        root: GraphicsHandle,
        pipeline: GraphicsHandle,
        heap: GraphicsHandle,
    ) {
        ctx.cmd_set_compute_root_signature(list, root).unwrap();
        ctx.cmd_set_compute_pipeline_state(list, pipeline).unwrap();
        ctx.cmd_set_descriptor_heaps(list, &[heap]).unwrap();
        ctx.cmd_set_compute_root_descriptor_table(list, 0, heap, 0)
            .unwrap();
    }

    #[test]
    fn dispatch_stages_outputs_and_states_until_entire_list_succeeds() {
        let mut ctx = GraphicsContext::new();
        let device = ctx.create_device().unwrap();
        let queue = ctx
            .create_command_queue(device, CommandListType::Compute)
            .unwrap();
        let root = ctx.create_compute_root_signature(device).unwrap();
        let code = include_bytes!("../../../../fixtures/rdna2/guest-compute-dispatch.bin");
        let pipeline = ctx
            .create_compute_pipeline_state(device, root, code, 32)
            .unwrap();
        let heap = ctx.create_descriptor_heap(device, 0, 9, true).unwrap();
        let cbv = ctx
            .create_compute_buffer(
                device,
                4,
                ResourceStates::VERTEX_AND_CONSTANT_BUFFER,
                Some(&2u32.to_le_bytes()),
            )
            .unwrap();
        ctx.create_compute_view(device, heap, 0, cbv, ComputeViewKind::Constant, 0, 4)
            .unwrap();
        for slot in 1..=4 {
            let input = 1u32.to_le_bytes().repeat(32);
            let resource = ctx
                .create_compute_buffer(
                    device,
                    input.len(),
                    ResourceStates::NON_PIXEL_SHADER_RESOURCE,
                    Some(&input),
                )
                .unwrap();
            ctx.create_compute_view(
                device,
                heap,
                slot,
                resource,
                ComputeViewKind::ShaderResource,
                0,
                input.len() as u64,
            )
            .unwrap();
        }
        let outputs: [GraphicsHandle; 4] = std::array::from_fn(|index| {
            let resource = ctx
                .create_compute_buffer(device, 128, ResourceStates::UNORDERED_ACCESS, None)
                .unwrap();
            ctx.create_compute_view(
                device,
                heap,
                index as u32 + 5,
                resource,
                ComputeViewKind::UnorderedAccess,
                0,
                128,
            )
            .unwrap();
            resource
        });
        let list = make_list(&mut ctx, device);
        bind_list(&mut ctx, list, root, pipeline, heap);
        ctx.cmd_dispatch(list, [1, 1, 1]).unwrap();
        ctx.cmd_resource_barrier(
            list,
            outputs[0],
            ResourceStates::UNORDERED_ACCESS,
            ResourceStates::COPY_SOURCE,
        )
        .unwrap();
        // The second dispatch must fail because its first UAV is in COPY_SOURCE.
        ctx.cmd_dispatch(list, [1, 1, 1]).unwrap();
        ctx.close_command_list(list).unwrap();
        assert!(
            ctx.execute_command_list(queue, list, &GuestMemory::new())
                .is_err()
        );
        for resource in outputs {
            assert_eq!(ctx.resource_bytes(resource).unwrap(), &[0; 128]);
            assert_eq!(
                ctx.resources[&resource].state,
                ResourceStates::UNORDERED_ACCESS
            );
        }
        assert!(ctx.queues[&queue].submitted_lists.is_empty());
        ctx.destroy_command_list(list).unwrap();
        let list = make_list(&mut ctx, device);
        bind_list(&mut ctx, list, root, pipeline, heap);
        ctx.cmd_dispatch(list, [1, 1, 1]).unwrap();
        ctx.close_command_list(list).unwrap();
        let result = ctx
            .execute_command_list(queue, list, &GuestMemory::new())
            .unwrap();
        assert_eq!(result.backend, GraphicsBackendId::SoftwareReference);
        assert_eq!(
            ctx.resource_bytes(outputs[0]).unwrap(),
            256u32.to_le_bytes().repeat(32)
        );
        assert_eq!(
            ctx.resource_bytes(outputs[2]).unwrap(),
            8u32.to_le_bytes().repeat(32)
        );
        for resource in [outputs[1], outputs[3]] {
            assert_eq!(
                &ctx.resource_bytes(resource).unwrap()[..4],
                &256u32.to_le_bytes()
            );
            assert_eq!(&ctx.resource_bytes(resource).unwrap()[4..], &[0; 124]);
        }
        // A descriptor may outlive its resource. A retry must fail before
        // publishing any output or queue record when that handle is stale.
        ctx.destroy_resource(outputs[0]).unwrap();
        assert_eq!(
            ctx.execute_command_list(queue, list, &GuestMemory::new()),
            Err(GraphicsError::InvalidResourceHandle)
        );
        assert_eq!(ctx.queues[&queue].submitted_lists, vec![list]);
        assert_eq!(
            ctx.resource_bytes(outputs[2]).unwrap(),
            8u32.to_le_bytes().repeat(32)
        );
        ctx.set_require_metal_without_backend();
        assert_eq!(
            ctx.execute_command_list(queue, list, &GuestMemory::new()),
            Err(GraphicsError::NativeMetalRequired)
        );
    }

    #[test]
    fn compute_views_reject_bad_range_device_and_destroyed_handles() {
        let mut ctx = GraphicsContext::new();
        let device = ctx.create_device().unwrap();
        let other = ctx.create_device().unwrap();
        let heap = ctx.create_descriptor_heap(device, 0, 9, true).unwrap();
        let resource = ctx
            .create_compute_buffer(device, 8, ResourceStates::UNORDERED_ACCESS, None)
            .unwrap();
        let kind = ComputeViewKind::UnorderedAccess;
        assert!(
            ctx.create_compute_view(device, heap, 5, resource, kind, 1, 4)
                .is_err()
        );
        assert!(
            ctx.create_compute_view(device, heap, 5, resource, kind, 4, 8)
                .is_err()
        );
        assert!(
            ctx.create_compute_view(other, heap, 5, resource, kind, 0, 4)
                .is_err()
        );
        assert!(
            ctx.create_compute_view(device, heap, 9, resource, kind, 0, 4)
                .is_err()
        );
        ctx.destroy_resource(resource).unwrap();
        assert_eq!(
            ctx.create_compute_view(device, heap, 5, resource, kind, 0, 4),
            Err(GraphicsError::InvalidResourceHandle)
        );
        ctx.destroy_descriptor_heap(heap).unwrap();
        let list = make_list(&mut ctx, device);
        assert!(
            ctx.cmd_set_compute_root_descriptor_table(list, 0, heap, 0)
                .is_err()
        );
        assert!(ctx.cmd_dispatch(list, [0, 1, 1]).is_err());
        assert!(ctx.cmd_dispatch(list, [64, 64, 1]).is_err());
    }

    #[test]
    fn copy_only_compute_list_and_reset_use_matching_allocator() {
        let mut ctx = GraphicsContext::new();
        let device = ctx.create_device().unwrap();
        let other = ctx.create_device().unwrap();
        let queue = ctx
            .create_command_queue(device, CommandListType::Compute)
            .unwrap();
        let list = make_list(&mut ctx, device);
        let old = ctx.command_lists[&list].allocator;
        let new = ctx
            .create_command_allocator(device, CommandListType::Compute)
            .unwrap();
        let wrong_device = ctx
            .create_command_allocator(other, CommandListType::Compute)
            .unwrap();
        let wrong_type = ctx
            .create_command_allocator(device, CommandListType::Direct)
            .unwrap();
        assert_eq!(
            ctx.reset_command_list(list, wrong_device),
            Err(GraphicsError::InvalidAllocatorHandle)
        );
        assert_eq!(
            ctx.reset_command_list(list, wrong_type),
            Err(GraphicsError::InvalidAllocatorHandle)
        );
        ctx.reset_command_list(list, new).unwrap();
        assert_eq!(ctx.command_lists[&list].allocator, new);
        ctx.destroy_command_allocator(old).unwrap();
        assert_eq!(
            ctx.destroy_command_allocator(new),
            Err(GraphicsError::ResourceLifetimeViolation)
        );
        let source = ctx
            .create_compute_buffer(
                device,
                4,
                ResourceStates::COMMON,
                Some(&42u32.to_le_bytes()),
            )
            .unwrap();
        let target = ctx
            .create_compute_buffer(device, 4, ResourceStates::COPY_DEST, None)
            .unwrap();
        ctx.cmd_resource_barrier(
            list,
            source,
            ResourceStates::COMMON,
            ResourceStates::COPY_SOURCE,
        )
        .unwrap();
        ctx.cmd_copy_buffer_region(list, target, 0, source, 0, 4)
            .unwrap();
        ctx.close_command_list(list).unwrap();
        ctx.execute_command_list(queue, list, &GuestMemory::new())
            .unwrap();
        assert_eq!(ctx.resource_bytes(target).unwrap(), &42u32.to_le_bytes());
        assert_eq!(ctx.resources[&source].state, ResourceStates::COPY_SOURCE);
    }

    #[test]
    fn shared_compute_commands_obey_record_limit_and_table_lifetime() {
        let mut ctx = GraphicsContext::new();
        let device = ctx.create_device().unwrap();
        let list = make_list(&mut ctx, device);
        let heap = ctx.create_descriptor_heap(device, 0, 9, true).unwrap();
        let source = ctx
            .create_compute_buffer(device, 4, ResourceStates::COPY_SOURCE, None)
            .unwrap();
        let target = ctx
            .create_compute_buffer(device, 4, ResourceStates::COPY_DEST, None)
            .unwrap();
        for _ in 0..MAX_COMPUTE_COMMANDS {
            ctx.cmd_copy_buffer_region(list, target, 0, source, 0, 4)
                .unwrap();
        }
        assert!(
            ctx.cmd_copy_buffer_region(list, target, 0, source, 0, 4)
                .is_err()
        );
        assert!(
            ctx.cmd_resource_barrier(
                list,
                source,
                ResourceStates::COPY_SOURCE,
                ResourceStates::COMMON
            )
            .is_err()
        );
        assert!(ctx.cmd_set_descriptor_heaps(list, &[heap]).is_err());
        let allocator = ctx.command_lists[&list].allocator;
        ctx.reset_command_list(list, allocator).unwrap();
        let resource = ctx
            .create_compute_buffer(device, 4, ResourceStates::UNORDERED_ACCESS, None)
            .unwrap();
        ctx.create_compute_view(
            device,
            heap,
            5,
            resource,
            ComputeViewKind::UnorderedAccess,
            0,
            4,
        )
        .unwrap();
        ctx.cmd_set_compute_root_descriptor_table(list, 0, heap, 0)
            .unwrap();
        assert_eq!(
            ctx.destroy_resource(resource),
            Err(GraphicsError::ResourceLifetimeViolation)
        );
        ctx.close_command_list(list).unwrap();
        ctx.destroy_resource(resource).unwrap();
        let allocator = ctx
            .create_command_allocator(device, CommandListType::Direct)
            .unwrap();
        let list = ctx
            .create_command_list(device, allocator, CommandListType::Direct)
            .unwrap();
        let root = ctx.create_compute_root_signature(device).unwrap();
        ctx.cmd_set_compute_root_signature(list, root).unwrap();
        for _ in 1..MAX_COMPUTE_COMMANDS {
            ctx.cmd_set_descriptor_heaps(list, &[heap]).unwrap();
        }
        assert!(ctx.cmd_set_descriptor_heaps(list, &[heap]).is_err());
    }

    #[test]
    fn pending_frame_blocks_compute_and_frame_requires_direct_queue() {
        let mut ctx = GraphicsContext::new();
        let mut memory = GuestMemory::new();
        let device = ctx.create_device().unwrap();
        let compute_queue = ctx
            .create_command_queue(device, CommandListType::Compute)
            .unwrap();
        let direct_queue = ctx
            .create_command_queue(device, CommandListType::Direct)
            .unwrap();
        let upload = ctx
            .frame_create_buffer(device, frame::HeapType::Upload, 4, &mut memory)
            .unwrap();
        let readback = ctx
            .frame_create_buffer(device, frame::HeapType::Readback, 4, &mut memory)
            .unwrap();
        let frame_list = ctx.frame_create_command_list(device).unwrap();
        ctx.frame_record(
            frame_list,
            frame::Command::CopyBufferRegion {
                dst: readback,
                dst_offset: 0,
                src: upload,
                src_offset: 0,
                len: 4,
            },
        )
        .unwrap();
        ctx.frame_close_command_list(frame_list).unwrap();
        assert!(matches!(
            ctx.frame_execute(compute_queue, frame_list, &mut memory),
            Err(frame::FrameError::Invalid(_))
        ));
        let fence = ctx.create_fence(device, 0).unwrap();
        ctx.frame_execute_async(direct_queue, frame_list, fence, 1, &mut memory)
            .unwrap();
        let list = make_list(&mut ctx, device);
        let resource = ctx
            .create_compute_buffer(device, 4, ResourceStates::COMMON, None)
            .unwrap();
        ctx.cmd_resource_barrier(
            list,
            resource,
            ResourceStates::COMMON,
            ResourceStates::COPY_SOURCE,
        )
        .unwrap();
        ctx.close_command_list(list).unwrap();
        assert_eq!(
            ctx.execute_command_list(direct_queue, list, &memory),
            Err(GraphicsError::ResourceLifetimeViolation)
        );
        assert_eq!(ctx.resources[&resource].state, ResourceStates::COMMON);
        assert!(ctx.queues[&direct_queue].submitted_lists.is_empty());
        ctx.frame_drain(&mut memory).unwrap();
        ctx.execute_command_list(direct_queue, list, &memory)
            .unwrap();
        assert_eq!(ctx.resources[&resource].state, ResourceStates::COPY_SOURCE);
    }

    #[test]
    fn graphics_only_commands_refused_on_compute_lists_and_direct_reset_checks_allocator() {
        let mut ctx = GraphicsContext::new();
        let device = ctx.create_device().unwrap();
        let other = ctx.create_device().unwrap();
        let compute_list = make_list(&mut ctx, device);
        assert!(ctx.cmd_draw_instanced(compute_list, 3, 1, 0, 0).is_err());
        assert!(ctx.cmd_set_viewport(compute_list, 64, 64).is_err());
        assert!(ctx.command_lists[&compute_list].commands.is_empty());
        let direct_allocator = ctx
            .create_command_allocator(device, CommandListType::Direct)
            .unwrap();
        let direct_list = ctx
            .create_command_list(device, direct_allocator, CommandListType::Direct)
            .unwrap();
        let wrong_type = ctx
            .create_command_allocator(device, CommandListType::Compute)
            .unwrap();
        let wrong_device = ctx
            .create_command_allocator(other, CommandListType::Direct)
            .unwrap();
        let new_allocator = ctx
            .create_command_allocator(device, CommandListType::Direct)
            .unwrap();
        assert_eq!(
            ctx.reset_command_list(direct_list, wrong_type),
            Err(GraphicsError::InvalidAllocatorHandle)
        );
        assert_eq!(
            ctx.reset_command_list(direct_list, wrong_device),
            Err(GraphicsError::InvalidAllocatorHandle)
        );
        ctx.reset_command_list(direct_list, new_allocator).unwrap();
        assert_eq!(ctx.command_lists[&direct_list].allocator, new_allocator);
        ctx.destroy_command_allocator(direct_allocator).unwrap();
        let root = ctx.create_compute_root_signature(device).unwrap();
        ctx.cmd_set_compute_root_signature(direct_list, root)
            .unwrap();
        assert!(ctx.cmd_draw_instanced(direct_list, 3, 1, 0, 0).is_err());
        assert!(
            ctx.cmd_set_graphics_root_descriptor_table(direct_list, 0, GpuDescriptorHandle(0))
                .is_err()
        );
        assert_eq!(ctx.command_lists[&direct_list].commands.len(), 1);
        ctx.reset_command_list(direct_list, new_allocator).unwrap();
        ctx.cmd_draw_instanced(direct_list, 3, 1, 0, 0).unwrap();
        assert!(
            ctx.cmd_set_compute_root_signature(direct_list, root)
                .is_err()
        );
        assert_eq!(ctx.command_lists[&direct_list].commands.len(), 1);
    }
}
