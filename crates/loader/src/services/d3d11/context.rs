// SPDX-License-Identifier: GPL-3.0-or-later

//! Immediate-context state, resource transfers, and validation of guest data.

use super::{
    ColorFormat, D3d11, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, Interface, Kind,
    S_OK, ServicesState, arg, put64, resources::*,
};
use crate::{imports::Win64Args, memory::GuestMemory};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(super) struct StageBindings {
    pub(super) shader: u64,
    pub(super) constants: [u64; 14],
    pub(super) constant_ranges: [Option<(u32, u32)>; 14],
    pub(super) resources: [u64; 128],
    pub(super) samplers: [u64; 16],
}

impl Default for StageBindings {
    fn default() -> Self {
        Self {
            shader: 0,
            constants: [0; 14],
            constant_ranges: [None; 14],
            resources: [0; 128],
            samplers: [0; 16],
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct VertexBinding {
    pub(super) buffer: u64,
    pub(super) stride: u32,
    pub(super) offset: u32,
}

#[derive(Clone, Copy, Default)]
pub(super) struct IndexBinding {
    pub(super) buffer: u64,
    pub(super) format: u32,
    pub(super) offset: u32,
}

#[derive(Clone)]
pub(super) struct Bindings {
    pub(super) vs: StageBindings,
    pub(super) ps: StageBindings,
    pub(super) cs: StageBindings,
    pub(super) uavs: [u64; 8],
    pub(super) om_uavs: [u64; 8],
    pub(super) layout: u64,
    pub(super) vertex_buffers: [VertexBinding; 32],
    pub(super) index_buffer: IndexBinding,
    pub(super) topology: u32,
    pub(super) render_targets: [u64; 8],
    pub(super) depth_target: u64,
    pub(super) rasterizer: u64,
    pub(super) blend: u64,
    pub(super) blend_factor: [f32; 4],
    pub(super) sample_mask: u32,
    pub(super) depth_stencil: u64,
    pub(super) stencil_ref: u32,
    pub(super) predicate: u64,
    pub(super) predicate_value: bool,
    pub(super) viewports: Vec<[f32; 6]>,
    pub(super) scissors: Vec<[i32; 4]>,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            vs: StageBindings::default(),
            ps: StageBindings::default(),
            cs: StageBindings::default(),
            uavs: [0; 8],
            om_uavs: [0; 8],
            layout: 0,
            vertex_buffers: [VertexBinding::default(); 32],
            index_buffer: IndexBinding::default(),
            topology: 0,
            render_targets: [0; 8],
            depth_target: 0,
            rasterizer: 0,
            blend: 0,
            blend_factor: [1.; 4],
            sample_mask: u32::MAX,
            depth_stencil: 0,
            stencil_ref: 0,
            predicate: 0,
            predicate_value: false,
            viewports: Vec::new(),
            scissors: Vec::new(),
        }
    }
}

impl Bindings {
    pub(super) fn retained(&self) -> Vec<u64> {
        let mut addresses = Vec::new();
        for stage in [&self.vs, &self.ps, &self.cs] {
            addresses.push(stage.shader);
            addresses.extend(stage.constants);
            addresses.extend(stage.resources);
            addresses.extend(stage.samplers);
        }
        addresses.extend(self.uavs);
        addresses.extend(self.om_uavs);
        addresses.extend(self.render_targets);
        addresses.extend(self.vertex_buffers.iter().map(|binding| binding.buffer));
        addresses.extend([
            self.layout,
            self.index_buffer.buffer,
            self.depth_target,
            self.rasterizer,
            self.blend,
            self.depth_stencil,
            self.predicate,
        ]);
        addresses.retain(|&address| address != 0);
        addresses
    }

    fn stage(&self, method: &str) -> Result<&StageBindings, u64> {
        match method.get(..2) {
            Some("VS") => Ok(&self.vs),
            Some("PS") => Ok(&self.ps),
            Some("CS") => Ok(&self.cs),
            _ => Err(E_NOTIMPL),
        }
    }

    fn stage_mut(&mut self, method: &str) -> Result<&mut StageBindings, u64> {
        match method.get(..2) {
            Some("VS") => Ok(&mut self.vs),
            Some("PS") => Ok(&mut self.ps),
            Some("CS") => Ok(&mut self.cs),
            _ => Err(E_NOTIMPL),
        }
    }
}

fn device(d: &D3d11, context: u64) -> Result<u64, u64> {
    d.live(context)
        .and_then(|object| object.device)
        .ok_or(E_INVALIDARG)
}

fn validate(d: &D3d11, device: u64, address: u64, interface: Interface) -> Result<(), u64> {
    if address != 0
        && !d
            .live(address)
            .is_some_and(|object| object.device == Some(device) && object.interface == interface)
    {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

fn validate_resource(d: &D3d11, device: u64, address: u64) -> Result<(), u64> {
    let object = d.live(address).ok_or(E_INVALIDARG)?;
    if object.device != Some(device) {
        return Err(E_INVALIDARG);
    }
    d.resource(address)?;
    Ok(())
}

fn validate_buffer(d: &D3d11, device: u64, address: u64, bind: u32) -> Result<(), u64> {
    validate(d, device, address, Interface::Buffer)?;
    if address != 0 && d.resource(address)?.desc.bind_flags() & bind == 0 {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

fn commit(d: &mut D3d11, context: u64, next: Bindings) -> Result<(), u64> {
    let mut changes: BTreeMap<u64, i64> = BTreeMap::new();
    for address in next.retained() {
        *changes.entry(address).or_default() += 1;
    }
    for address in d.context(context)?.retained() {
        *changes.entry(address).or_default() -= 1;
    }
    for (&address, &delta) in &changes {
        let object = d.live(address).ok_or(E_INVALIDARG)?;
        if i64::from(object.refs) + delta > i64::from(u32::MAX) {
            return Err(E_OUTOFMEMORY);
        }
    }
    for (&address, &delta) in &changes {
        for _ in 0..delta {
            d.add_ref(address)?;
        }
    }
    *d.context_mut(context)? = next;
    for (&address, &delta) in &changes {
        for _ in 0..-delta {
            d.release(address)?;
        }
    }
    Ok(())
}

fn ptr(memory: &GuestMemory, base: u64, index: usize) -> Result<u64, u64> {
    if base == 0 {
        return Err(E_POINTER);
    }
    memory
        .read_u64(base.checked_add(index as u64 * 8).ok_or(E_POINTER)?)
        .map_err(|_| E_POINTER)
}

fn word(memory: &GuestMemory, base: u64, index: usize) -> Result<u32, u64> {
    if base == 0 {
        return Err(E_POINTER);
    }
    memory
        .read_u32(base.checked_add(index as u64 * 4).ok_or(E_POINTER)?)
        .map_err(|_| E_POINTER)
}

fn read_words<const N: usize>(memory: &GuestMemory, base: u64) -> Result<[u32; N], u64> {
    let mut values = [0; N];
    for (index, value) in values.iter_mut().enumerate() {
        *value = word(memory, base, index)?;
    }
    Ok(values)
}

fn store_words(memory: &mut GuestMemory, base: u64, values: &[u32]) -> Result<(), u64> {
    if base == 0 {
        return Err(E_POINTER);
    }
    let bytes: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    memory.write_bytes(base, &bytes).map_err(|_| E_POINTER)
}

fn range(start: u32, count: u32, max: usize) -> Result<std::ops::Range<usize>, u64> {
    let start = start as usize;
    let end = start
        .checked_add(count as usize)
        .filter(|&end| end <= max)
        .ok_or(E_INVALIDARG)?;
    Ok(start..end)
}

fn output_views(bindings: &Bindings) -> impl Iterator<Item = u64> + '_ {
    bindings
        .render_targets
        .iter()
        .chain(&bindings.uavs)
        .chain(&bindings.om_uavs)
        .copied()
        .chain([bindings.depth_target])
        .filter(|&view| view != 0)
}

fn is_output(d: &D3d11, b: &Bindings, resource: u64) -> bool {
    output_views(b).any(|view| d.view_resource(view) == Ok(resource))
}

fn overlaps(first: u32, count: u32, other: u32, other_count: u32) -> bool {
    u64::from(first) < u64::from(other) + u64::from(other_count)
        && u64::from(other) < u64::from(first) + u64::from(count)
}

/// D3D11 hazard tracking is by subresource. Buffers have one subresource;
/// each 3D mip is one subresource (W slices are portions of that mip).
/// 1D/2D textures have independent mip/array subresources.
fn views_overlap(d: &D3d11, a: u64, b: u64) -> Result<bool, u64> {
    if a == 0 || b == 0 {
        return Ok(false);
    }
    let Some(Kind::View(a)) = d.live(a).map(|object| &object.kind) else {
        return Err(E_INVALIDARG);
    };
    let Some(Kind::View(b)) = d.live(b).map(|object| &object.kind) else {
        return Err(E_INVALIDARG);
    };
    if a.resource != b.resource {
        return Ok(false);
    }
    let mips = overlaps(
        a.desc.first_element,
        a.desc.num_elements,
        b.desc.first_element,
        b.desc.num_elements,
    );
    Ok(match d.resource(a.resource)?.desc {
        ResourceDesc::Buffer(_) => true,
        ResourceDesc::Texture3d(_) => mips,
        ResourceDesc::Texture1d(_) | ResourceDesc::Texture2d(_) => {
            mips && overlaps(
                a.desc.first_slice,
                a.desc.slice_count,
                b.desc.first_slice,
                b.desc.slice_count,
            )
        }
    })
}

fn conflicts_with(d: &D3d11, view: u64, selected: &[u64]) -> Result<bool, u64> {
    for &other in selected {
        if views_overlap(d, view, other)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_unique_views(d: &D3d11, views: &[u64]) -> Result<(), u64> {
    for (index, &view) in views.iter().enumerate() {
        if conflicts_with(d, view, &views[..index])? {
            return Err(E_INVALIDARG);
        }
    }
    Ok(())
}

fn unbind_conflicts(d: &D3d11, slots: &mut [u64], selected: &[u64]) -> Result<u64, u64> {
    let mut conflicts = 0;
    for slot in slots {
        if *slot != 0 && conflicts_with(d, *slot, selected)? {
            *slot = 0;
            conflicts += 1;
        }
    }
    Ok(conflicts)
}

fn clear_slots(slots: &mut [u64]) -> u64 {
    let count = slots.iter().filter(|&&slot| slot != 0).count() as u64;
    slots.fill(0);
    count
}

fn unbind_inputs(d: &D3d11, b: &mut Bindings, output: u64) -> Result<u64, u64> {
    let resource = d.view_resource(output)?;
    let mut count = 0;
    for stage in [&mut b.vs, &mut b.ps, &mut b.cs] {
        count += unbind_conflicts(d, &mut stage.resources, &[output])?;
    }
    for slot in &mut b.vertex_buffers {
        if slot.buffer == resource {
            slot.buffer = 0;
            count += 1;
        }
    }
    if b.index_buffer.buffer == resource {
        b.index_buffer.buffer = 0;
        count += 1;
    }
    Ok(count)
}

fn set_stage_slots(
    d: &D3d11,
    b: &mut Bindings,
    dev: u64,
    method: &str,
    args: &Win64Args,
    memory: &GuestMemory,
) -> Result<u64, u64> {
    let mut conflicts = 0;
    let cb1 = method.ends_with("ConstantBuffers1");
    let (maximum, interface) = if method.ends_with("ConstantBuffers") || cb1 {
        (14, Interface::Buffer)
    } else if method.ends_with("ShaderResources") {
        (128, Interface::ShaderResourceView)
    } else {
        (16, Interface::Sampler)
    };
    let slots = range(args.rdx as u32, args.r8 as u32, maximum)?;
    let outputs = if interface == Interface::ShaderResourceView {
        output_views(b).collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut values = Vec::with_capacity(slots.len());
    for i in 0..slots.len() {
        let mut value = if args.r9 == 0 && interface == Interface::Buffer {
            0
        } else {
            ptr(memory, args.r9, i)?
        };
        if interface == Interface::Buffer {
            validate_buffer(d, dev, value, BIND_CONSTANT)?;
        } else {
            validate(d, dev, value, interface)?;
        }
        if interface == Interface::ShaderResourceView
            && value != 0
            && conflicts_with(d, value, &outputs)?
        {
            value = 0;
            conflicts += 1;
        }
        values.push(value);
    }
    let stage = b.stage_mut(method)?;
    match interface {
        Interface::Buffer => {
            let mut cb_ranges = vec![None; slots.len()];
            if cb1 {
                let first_constants = arg(args, memory, 4)?;
                let counts = arg(args, memory, 5)?;
                if (first_constants == 0) != (counts == 0) {
                    return Err(E_INVALIDARG);
                }
                if first_constants != 0 {
                    for (index, (&buffer, range)) in values.iter().zip(&mut cb_ranges).enumerate() {
                        let first = word(memory, first_constants, index)?;
                        let count = word(memory, counts, index)?;
                        if !first.is_multiple_of(16) || !count.is_multiple_of(16) || count > 4096 {
                            return Err(E_INVALIDARG);
                        }
                        if buffer != 0 {
                            *range = Some((first, count));
                        }
                    }
                }
            }
            stage.constant_ranges[slots.clone()].copy_from_slice(&cb_ranges);
            stage.constants[slots].copy_from_slice(&values);
        }
        Interface::ShaderResourceView => stage.resources[slots].copy_from_slice(&values),
        _ => stage.samplers[slots].copy_from_slice(&values),
    }
    Ok(conflicts)
}

fn unique_outputs(d: &D3d11, b: &Bindings) -> Result<Vec<u64>, u64> {
    let outputs = output_views(b).collect::<Vec<_>>();
    validate_unique_views(d, &outputs)?;
    Ok(outputs)
}

fn om_views(b: &Bindings) -> Vec<u64> {
    b.render_targets
        .iter()
        .chain(&b.om_uavs)
        .copied()
        .chain([b.depth_target])
        .filter(|&view| view != 0)
        .collect()
}

fn set_targets(
    d: &D3d11,
    b: &mut Bindings,
    dev: u64,
    args: &Win64Args,
    memory: &GuestMemory,
) -> Result<(), u64> {
    let slots = range(0, args.rdx as u32, b.render_targets.len())?;
    let mut values = [0; 8];
    for slot in slots {
        let view = ptr(memory, args.r8, slot)?;
        validate(d, dev, view, Interface::RenderTargetView)?;
        values[slot] = view;
    }
    validate(d, dev, args.r9, Interface::DepthStencilView)?;
    let mut extent = None;
    for view in values
        .iter()
        .copied()
        .chain([args.r9])
        .filter(|&view| view != 0)
    {
        let object = d.live(view).ok_or(E_INVALIDARG)?;
        let Kind::View(view) = &object.kind else {
            return Err(E_INVALIDARG);
        };
        let resource = d.resource(view.resource)?;
        let layouts = resource.output_layouts(view.desc)?;
        let layout = layouts.first().ok_or(E_INVALIDARG)?;
        let is_depth = object.interface == Interface::DepthStencilView;
        let (dimension, array_view, sample_count, sample_quality) = match resource.desc {
            ResourceDesc::Texture1d(_) => {
                (1, view.desc.dimension == if is_depth { 2 } else { 3 }, 1, 0)
            }
            ResourceDesc::Texture2d(desc) => (
                2,
                view.desc.dimension == if is_depth { 4 } else { 5 },
                desc.sample_count,
                desc.sample_quality,
            ),
            ResourceDesc::Texture3d(_) => (3, false, 1, 0),
            ResourceDesc::Buffer(_) => return Err(E_NOTIMPL),
        };
        let dimensions = (
            dimension,
            array_view,
            layout.width,
            layout.height,
            layout.depth,
            layouts.len(),
            sample_count,
            sample_quality,
        );
        if extent.is_some_and(|prior| prior != dimensions) {
            return Err(E_INVALIDARG);
        }
        extent = Some(dimensions);
    }
    b.render_targets = values;
    b.depth_target = args.r9;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn set_uavs(
    d: &D3d11,
    b: &mut Bindings,
    dev: u64,
    start: u32,
    count: u32,
    array: u64,
    _counts: u64,
    memory: &GuestMemory,
) -> Result<(), u64> {
    let slots = range(start, count, b.uavs.len())?;
    for (i, slot) in slots.enumerate() {
        let view = ptr(memory, array, i)?;
        validate(d, dev, view, Interface::UnorderedAccessView)?;
        // APPEND/COUNTER initializations are validated and committed with the binding.
        b.uavs[slot] = view;
    }
    Ok(())
}

fn counter_initialization(
    d: &D3d11,
    view: u64,
    counts: u64,
    index: usize,
    memory: &GuestMemory,
) -> Result<Option<(u64, u32)>, u64> {
    if view == 0 || counts == 0 {
        return Ok(None);
    }
    let Some(Kind::View(view_obj)) = d.live(view).map(|object| &object.kind) else {
        return Err(E_INVALIDARG);
    };
    if !matches!(view_obj.desc.flags, 2 | 4) {
        return Ok(None);
    }
    let value = word(memory, counts, index)?;
    Ok((value != u32::MAX).then_some((view, value)))
}

fn apply_counters(d: &mut D3d11, counters: &[(u64, u32)]) -> Result<(), u64> {
    for &(view, count) in counters {
        let Some(Kind::View(view_obj)) = d.live_mut(view).map(|object| &mut object.kind) else {
            return Err(E_INVALIDARG);
        };
        if !matches!(view_obj.desc.flags, 2 | 4) {
            return Err(E_INVALIDARG);
        }
        view_obj.counter = Some(count);
    }
    Ok(())
}

fn copy_structure_count(
    d: &mut D3d11,
    state: &ServicesState,
    dev: u64,
    dst: u64,
    offset: u32,
    source: u64,
) -> Result<u64, u64> {
    validate(d, dev, dst, Interface::Buffer)?;
    validate(d, dev, source, Interface::UnorderedAccessView)?;
    let Some(Kind::View(view)) = d.live(source).map(|object| &object.kind) else {
        return Err(E_INVALIDARG);
    };
    let value = view.counter.ok_or(E_INVALIDARG)?;
    if !offset.is_multiple_of(4) {
        return Err(E_INVALIDARG);
    }
    let mut bytes = read_resource_bytes(d, state, dst)?;
    bytes
        .get_mut(offset as usize..(offset as usize).checked_add(4).ok_or(E_INVALIDARG)?)
        .ok_or(E_INVALIDARG)?
        .copy_from_slice(&value.to_le_bytes());
    write_resource_bytes(d, state, dst, &bytes)?;
    Ok(S_OK)
}

#[derive(Clone, Copy)]
pub(super) struct RasterTarget {
    pub resource: u64,
    pub format: u32,
    pub layout: SubresourceLayout,
}

pub(super) fn raster_target(d: &D3d11, id: u64) -> Result<RasterTarget, u64> {
    let Some(Kind::View(view)) = d.live(id).map(|object| &object.kind) else {
        return Err(E_INVALIDARG);
    };
    let resource = d.resource(view.resource)?;
    if !matches!(resource.desc, ResourceDesc::Texture2d(_)) || view.desc.flags != 0 {
        return Err(E_NOTIMPL);
    }
    let layouts = resource.output_layouts(view.desc)?;
    let [layout] = layouts.as_slice() else {
        return Err(E_NOTIMPL);
    };
    Ok(RasterTarget {
        resource: view.resource,
        format: view.desc.format,
        layout: *layout,
    })
}

pub(super) fn read_target(
    d: &D3d11,
    state: &ServicesState,
    target: RasterTarget,
) -> Result<Vec<u8>, u64> {
    let bytes = read_resource_bytes(d, state, target.resource)?;
    Ok(bytes
        .get(target.layout.offset..target.layout.offset + target.layout.len)
        .ok_or(E_INVALIDARG)?
        .to_vec())
}

pub(super) fn write_target(
    d: &mut D3d11,
    state: &ServicesState,
    target: RasterTarget,
    bytes: &[u8],
) -> Result<(), u64> {
    if bytes.len() != target.layout.len {
        return Err(E_INVALIDARG);
    }
    let mut destination = read_resource_bytes(d, state, target.resource)?;
    destination
        .get_mut(target.layout.offset..target.layout.offset + target.layout.len)
        .ok_or(E_INVALIDARG)?
        .copy_from_slice(bytes);
    write_resource_bytes(d, state, target.resource, &destination)
}

pub(super) fn read_resource_bytes(
    d: &D3d11,
    state: &ServicesState,
    address: u64,
) -> Result<Vec<u8>, u64> {
    let object = d.live(address).ok_or(E_INVALIDARG)?;
    let resource = d.resource(address)?;
    if !resource.mapped.is_empty() {
        return Err(E_INVALIDARG);
    }
    if let Some(surface) = object.surface {
        let mut pixels = state
            .graphics
            .lock()
            .expect("graphics state")
            .dxgi_read_surface_frame(surface)
            .map_err(|_| E_FAIL)?;
        if matches!(resource.desc,ResourceDesc::Texture2d(desc) if desc.format==87) {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        return Ok(pixels);
    }
    Ok(resource.bytes.clone())
}

pub(super) fn write_resource_bytes(
    d: &mut D3d11,
    state: &ServicesState,
    address: u64,
    bytes: &[u8],
) -> Result<(), u64> {
    let surface = d.live(address).ok_or(E_INVALIDARG)?.surface;
    let resource = d.resource_mut(address)?;
    if !resource.mapped.is_empty()
        || resource.bytes.len() != bytes.len()
        || resource.desc.usage() == 1
    {
        return Err(E_INVALIDARG);
    }
    if let Some(surface) = surface {
        let mut bytes = bytes.to_vec();
        if matches!(resource.desc,ResourceDesc::Texture2d(desc) if desc.format==87) {
            for pixel in bytes.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        state
            .graphics
            .lock()
            .expect("graphics state")
            .dxgi_write_surface_frame(surface, &bytes)
            .map_err(|_| E_FAIL)?;
    } else {
        resource.bytes.copy_from_slice(bytes);
    }
    Ok(())
}

fn map(
    d: &mut D3d11,
    context: u64,
    dev: u64,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, u64> {
    validate_resource(d, dev, args.rdx)?;
    let flags = arg(args, memory, 4)? as u32;
    let out = arg(args, memory, 5)?;
    if out == 0 {
        return Err(E_POINTER);
    }
    memory.check_write(out, 16).map_err(|_| E_POINTER)?;
    memory.write_bytes(out, &[0; 16]).map_err(|_| E_POINTER)?;
    let resource = d.resource(args.rdx)?;
    let map_type = args.r9 as u32;
    let deferred = d.deferred.contains_key(&context);
    if deferred && !matches!(map_type, 4 | 5) {
        return Err(E_NOTIMPL);
    }
    resource.validate_map(args.r8 as u32, map_type, flags)?;
    let subresource = args.r8 as u32;
    let layout = resource.subresource(subresource)?;
    let row = layout.row_pitch as u32;
    let size = layout.len;
    let initial = if map_type == 4 {
        vec![0; size]
    } else if deferred {
        // A deferred NO_OVERWRITE must follow a recorded DISCARD for
        // this same subresource. Preserve that latest staged backing.
        d.deferred
            .get(&context)
            .and_then(|commands| {
                commands
                    .iter()
                    .rev()
                    .find_map(|command| match &command.action {
                        Action::Upload(id, upload, false)
                            if *id == args.rdx
                                && upload.offset == layout.offset
                                && upload.data.len() == layout.len =>
                        {
                            Some(upload.data.to_vec())
                        }
                        _ => None,
                    })
            })
            .ok_or(E_INVALIDARG)?
    } else {
        resource.bytes[layout.offset..layout.offset + size].to_vec()
    };
    let heap = d.heap.ok_or(E_OUTOFMEMORY)?;
    let mapped = memory
        .map_heap_allocation(heap, size)
        .map_err(|_| E_OUTOFMEMORY)?;
    let result = (|| {
        memory
            .write_bytes(mapped, &initial)
            .map_err(|_| E_POINTER)?;
        let mut data = [0; 16];
        data[..8].copy_from_slice(&mapped.to_le_bytes());
        data[8..12].copy_from_slice(&row.to_le_bytes());
        data[12..].copy_from_slice(&(layout.slice_pitch as u32).to_le_bytes());
        memory.write_bytes(out, &data).map_err(|_| E_POINTER)?;
        Ok::<(), u64>(())
    })();
    if let Err(error) = result {
        memory.release_heap_allocation(heap, mapped);
        return Err(error);
    }
    d.resource_mut(args.rdx)?.mapped.insert(
        subresource,
        MapState {
            address: mapped,
            context,
            map_type,
        },
    );
    Ok(S_OK)
}

fn unmap(
    d: &mut D3d11,
    dev: u64,
    context: u64,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, u64> {
    validate_resource(d, dev, args.rdx)?;
    let heap = d.heap.ok_or(E_FAIL)?;
    let resource = d.resource(args.rdx)?;
    let subresource = args.r8 as u32;
    let mapped = *resource.mapped.get(&subresource).ok_or(E_INVALIDARG)?;
    if mapped.context != context {
        return Err(E_INVALIDARG);
    }
    let layout = resource.subresource(subresource)?;
    if mapped.map_type != 1 {
        let mut bytes = vec![0; layout.len];
        memory
            .read_bytes(mapped.address, &mut bytes)
            .map_err(|_| E_POINTER)?;
        if d.deferred.contains_key(&context) {
            let upload = Upload {
                data: bytes.into(),
                offset: layout.offset,
                row_bytes: layout.len,
                row_pitch: layout.len,
                rows: 1,
                slice_pitch: layout.len,
            };
            record(d, context, dev, Action::Upload(args.rdx, upload, false))?;
        } else {
            d.resource_mut(args.rdx)?.bytes[layout.offset..layout.offset + layout.len]
                .copy_from_slice(&bytes);
        }
    }
    d.resource_mut(args.rdx)?.mapped.remove(&subresource);
    memory.release_heap_allocation(heap, mapped.address);
    Ok(S_OK)
}

fn copy_all(
    d: &mut D3d11,
    state: &ServicesState,
    dev: u64,
    dst: u64,
    src: u64,
) -> Result<u64, u64> {
    validate_resource(d, dev, dst)?;
    validate_resource(d, dev, src)?;
    d.resource(dst)?.validate_copy(d.resource(src)?)?;
    let bytes = read_resource_bytes(d, state, src)?;
    write_resource_bytes(d, state, dst, &bytes)?;
    Ok(S_OK)
}

#[derive(Clone, Copy)]
struct CopyRegion {
    dst: u64,
    dst_subresource: u32,
    x: u32,
    y: u32,
    z: u32,
    src: u64,
    src_subresource: u32,
    source_box: Option<[u32; 6]>,
}
impl CopyRegion {
    fn read(args: &Win64Args, memory: &GuestMemory) -> Result<Self, u64> {
        let box_ptr = arg(args, memory, 8)?;
        Ok(Self {
            dst: args.rdx,
            dst_subresource: args.r8 as u32,
            x: args.r9 as u32,
            y: arg(args, memory, 4)? as u32,
            z: arg(args, memory, 5)? as u32,
            src: arg(args, memory, 6)?,
            src_subresource: arg(args, memory, 7)? as u32,
            source_box: if box_ptr == 0 {
                None
            } else {
                Some(read_words(memory, box_ptr)?)
            },
        })
    }
}

fn copy_region(
    d: &mut D3d11,
    state: &ServicesState,
    dev: u64,
    copy: CopyRegion,
) -> Result<u64, u64> {
    let CopyRegion {
        dst,
        dst_subresource,
        x,
        y,
        z,
        src,
        src_subresource,
        source_box,
    } = copy;
    validate_resource(d, dev, dst)?;
    validate_resource(d, dev, src)?;
    let dst_resource = d.resource(dst)?;
    let src_resource = d.resource(src)?;
    if (dst == src && dst_subresource == src_subresource)
        || !dst_resource.mapped.is_empty()
        || !src_resource.mapped.is_empty()
        || dst_resource.desc.usage() == 1
    {
        return Err(E_INVALIDARG);
    }
    if !dst_resource.desc.copy_compatible(src_resource.desc) {
        return Err(E_INVALIDARG);
    }
    let dest = dst_resource.subresource(dst_subresource)?;
    let source = src_resource.subresource(src_subresource)?;
    let [left, top, front, right, bottom, back] =
        source_box.unwrap_or([0, 0, 0, source.width, source.height, source.depth]);
    if left >= right || top >= bottom || front >= back {
        return Ok(S_OK);
    }
    let end_x = x.checked_add(right - left).ok_or(E_INVALIDARG)?;
    let end_y = y.checked_add(bottom - top).ok_or(E_INVALIDARG)?;
    let end_z = z.checked_add(back - front).ok_or(E_INVALIDARG)?;
    if right > source.width
        || bottom > source.height
        || back > source.depth
        || end_x > dest.width
        || end_y > dest.height
        || end_z > dest.depth
    {
        return Err(E_INVALIDARG);
    }
    if (dst_resource.desc.bind_flags() | src_resource.desc.bind_flags()) & BIND_DSV != 0
        && (source_box.is_some()
            || x != 0
            || y != 0
            || z != 0
            || dest.width != source.width
            || dest.height != source.height
            || dest.depth != source.depth)
    {
        return Err(E_INVALIDARG);
    }
    if dst_resource.desc.bind_flags() & BIND_CONSTANT != 0
        && (source_box.is_some() || x != 0 || y != 0 || z != 0 || dest.width != source.width)
    {
        return Err(E_INVALIDARG);
    }

    let block = source.block_extent as u32;
    if (dest.block_extent, dest.block_bytes) != (source.block_extent, source.block_bytes)
        || [left, top, x, y].iter().any(|&n| !n.is_multiple_of(block))
        || (right != source.width && !right.is_multiple_of(block))
        || (bottom != source.height && !bottom.is_multiple_of(block))
        || (end_x != dest.width && !end_x.is_multiple_of(block))
        || (end_y != dest.height && !end_y.is_multiple_of(block))
    {
        return Err(E_INVALIDARG);
    }
    let source_bytes = read_resource_bytes(d, state, src)?;
    let mut destination = read_resource_bytes(d, state, dst)?;
    let row_len = ((right - left).div_ceil(block) as usize) * source.block_bytes;
    for slice in 0..(back - front) as usize {
        for row in 0..(bottom - top).div_ceil(block) as usize {
            let src_offset = source.offset
                + (front as usize + slice) * source.slice_pitch
                + (top as usize / source.block_extent + row) * source.row_pitch
                + (left as usize / source.block_extent) * source.block_bytes;
            let dst_offset = dest.offset
                + (z as usize + slice) * dest.slice_pitch
                + (y as usize / dest.block_extent + row) * dest.row_pitch
                + (x as usize / dest.block_extent) * dest.block_bytes;
            destination[dst_offset..dst_offset + row_len]
                .copy_from_slice(&source_bytes[src_offset..src_offset + row_len]);
        }
    }
    write_resource_bytes(d, state, dst, &destination)?;
    Ok(S_OK)
}

fn prepare_upload(
    d: &D3d11,
    dev: u64,
    args: &Win64Args,
    memory: &GuestMemory,
) -> Result<Upload, u64> {
    validate_resource(d, dev, args.rdx)?;
    let ptr = arg(args, memory, 4)?;
    let row = arg(args, memory, 5)? as u32;
    let depth = arg(args, memory, 6)? as u32;
    d.resource(args.rdx)?
        .prepare_update(memory, args.r8 as u32, args.r9, ptr, row, depth)
}

fn apply_upload(
    d: &mut D3d11,
    state: &ServicesState,
    dev: u64,
    dst: u64,
    upload: &Upload,
) -> Result<u64, u64> {
    validate_resource(d, dev, dst)?;
    let mut bytes = read_resource_bytes(d, state, dst)?;
    upload.apply(&mut bytes)?;
    write_resource_bytes(d, state, dst, &bytes)?;
    Ok(S_OK)
}

pub(super) fn color_format(format: u32) -> Result<ColorFormat, u64> {
    Ok(match format {
        28 | 87 => ColorFormat::Rgba8,
        61 => ColorFormat::R8Unorm,
        41 => ColorFormat::R32Float,
        10 => ColorFormat::Rgba16Float,
        26 => ColorFormat::R11G11B10Float,
        _ => return Err(E_NOTIMPL),
    })
}

fn packed_color(format: u32, values: [u32; 4]) -> Result<Vec<u8>, u64> {
    let format_codec = color_format(format)?;
    let mut values = values.map(f32::from_bits);
    if format == 87 {
        values.swap(0, 2);
    }
    // Preserve the original UNORM clear conversion independently of
    // output-merger rounding; float formats use their typed packer.
    if matches!(format, 28 | 87 | 61) {
        return values[..format_codec.bytes_per_pixel()]
            .iter()
            .map(|&value| {
                if !value.is_finite() {
                    return Err(E_INVALIDARG);
                }
                Ok((value.clamp(0., 1.) * 255.).round_ties_even() as u8)
            })
            .collect();
    }
    if format == 41 {
        values[1..].copy_from_slice(&[0., 0., 1.]);
    }
    if format == 26 {
        values[3] = 1.;
    }
    let mut bytes = vec![0; format_codec.bytes_per_pixel()];
    format_codec
        .encode(values, &mut bytes, 15)
        .map_err(|_| E_INVALIDARG)?;
    Ok(bytes)
}

fn clear_rtv(
    d: &mut D3d11,
    state: &ServicesState,
    dev: u64,
    view: u64,
    values: [u32; 4],
) -> Result<u64, u64> {
    validate(d, dev, view, Interface::RenderTargetView)?;
    let Some(Kind::View(view)) = d.live(view).map(|object| &object.kind) else {
        return Err(E_INVALIDARG);
    };
    let resource = view.resource;
    let color = packed_color(view.desc.format, values)?;
    let layouts = d.resource(resource)?.output_layouts(view.desc)?;
    let mut bytes = read_resource_bytes(d, state, resource)?;
    for layout in layouts {
        let data = bytes
            .get_mut(layout.offset..layout.offset + layout.len)
            .ok_or(E_INVALIDARG)?;
        for pixel in data.chunks_exact_mut(color.len()) {
            pixel.copy_from_slice(&color);
        }
    }
    write_resource_bytes(d, state, resource, &bytes)?;
    Ok(S_OK)
}

#[allow(clippy::too_many_arguments)]
fn clear_uav(
    d: &mut D3d11,
    state: &ServicesState,
    dev: u64,
    view: u64,
    values: [u32; 4],
    float: bool,
) -> Result<u64, u64> {
    validate(d, dev, view, Interface::UnorderedAccessView)?;
    let res = d.view_resource(view)?;
    let super::Kind::View(v) = &d.live(view).ok_or(E_INVALIDARG)?.kind else {
        return Err(E_INVALIDARG);
    };
    let resource = d.resource(res)?;
    let mut ranges = Vec::new();
    let value = match resource.desc {
        ResourceDesc::Buffer(b)
            if b.structure_byte_stride == 4
                || (b.structure_byte_stride == 0
                    && (matches!(v.desc.format, 41..=43)
                        || (v.desc.format == 39 && v.desc.flags == 1))) =>
        {
            if float != (v.desc.format == 41) {
                return Err(E_INVALIDARG);
            }
            let offset = v.desc.first_element as usize * 4;
            ranges.push(offset..offset + v.desc.num_elements as usize * 4);
            values[0].to_le_bytes().to_vec()
        }
        ResourceDesc::Texture1d(_) | ResourceDesc::Texture2d(_) | ResourceDesc::Texture3d(_) => {
            let value = if float {
                if matches!(v.desc.format, 42 | 43) {
                    return Err(E_INVALIDARG);
                }
                packed_color(v.desc.format, values)?
            } else if matches!(v.desc.format, 42 | 43) {
                values[0].to_le_bytes().to_vec()
            } else {
                return Err(if v.desc.format == 41 {
                    E_INVALIDARG
                } else {
                    E_NOTIMPL
                });
            };
            for layout in resource.output_layouts(v.desc)? {
                ranges.push(layout.offset..layout.offset + layout.len);
            }
            value
        }
        _ => return Err(E_NOTIMPL),
    };
    let mut bytes = read_resource_bytes(d, state, res)?;
    for range in ranges {
        let target = bytes.get_mut(range).ok_or(E_INVALIDARG)?;
        for pixel in target.chunks_exact_mut(value.len()) {
            pixel.copy_from_slice(&value);
        }
    }
    write_resource_bytes(d, state, res, &bytes)?;
    Ok(S_OK)
}

#[allow(clippy::too_many_arguments)]
fn clear_depth(
    d: &mut D3d11,
    state: &ServicesState,
    dev: u64,
    view: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
) -> Result<u64, u64> {
    validate(d, dev, view, Interface::DepthStencilView)?;
    let resource = d.view_resource(view)?;
    let Some(Kind::View(view)) = d.live(view).map(|object| &object.kind) else {
        return Err(E_INVALIDARG);
    };
    let format = view.desc.format;
    if flags == 0
        || flags & !3 != 0
        || flags & view.desc.flags != 0
        || (format == 40 && flags & 2 != 0)
        || (flags & 1 != 0 && !depth.is_finite())
    {
        return Err(E_INVALIDARG);
    }
    let layouts = d.resource(resource)?.output_layouts(view.desc)?;
    let mut bytes = read_resource_bytes(d, state, resource)?;
    for layout in layouts {
        let data = bytes
            .get_mut(layout.offset..layout.offset + layout.len)
            .ok_or(E_INVALIDARG)?;
        for pixel in data.as_chunks_mut::<4>().0 {
            match format {
                40 => pixel.copy_from_slice(&depth.clamp(0., 1.).to_le_bytes()),
                45 => {
                    if flags & 1 != 0 {
                        let depth =
                            (f64::from(depth.clamp(0., 1.)) * 16777215.).round_ties_even() as u32;
                        pixel[..3].copy_from_slice(&depth.to_le_bytes()[..3]);
                    }
                    if flags & 2 != 0 {
                        pixel[3] = stencil;
                    }
                }
                _ => return Err(E_NOTIMPL),
            }
        }
    }
    write_resource_bytes(d, state, resource, &bytes)?;
    Ok(S_OK)
}

fn get_objects(
    d: &mut D3d11,
    memory: &mut GuestMemory,
    base: u64,
    values: &[u64],
) -> Result<(), u64> {
    if values.is_empty() {
        return Ok(());
    }
    if base == 0 {
        return Err(E_POINTER);
    }
    memory
        .check_write(base, values.len() * 8)
        .map_err(|_| E_POINTER)?;
    let mut counts: BTreeMap<u64, u32> = BTreeMap::new();
    for &value in values.iter().filter(|&&value| value != 0) {
        *counts.entry(value).or_default() += 1;
    }
    for (&value, &count) in &counts {
        if d.live(value)
            .and_then(|obj| obj.refs.checked_add(count))
            .is_none()
        {
            return Err(E_OUTOFMEMORY);
        }
    }
    let bytes: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    memory.write_bytes(base, &bytes).map_err(|_| E_POINTER)?;
    for (&value, &count) in &counts {
        for _ in 0..count {
            d.add_ref(value)?;
        }
    }
    Ok(())
}

fn get_stage(
    d: &mut D3d11,
    b: &Bindings,
    method: &str,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, u64> {
    let s = b.stage(method)?;
    if method.ends_with("GetConstantBuffers1") {
        let slots = range(args.rdx as u32, args.r8 as u32, s.constants.len())?;
        let first = arg(args, memory, 4)?;
        let counts = arg(args, memory, 5)?;
        if first != 0 {
            store_words(
                memory,
                first,
                &s.constant_ranges[slots.clone()]
                    .iter()
                    .map(|range| range.map_or(0, |(first, _)| first))
                    .collect::<Vec<_>>(),
            )?;
        }
        if counts != 0 {
            store_words(
                memory,
                counts,
                &s.constant_ranges[slots.clone()]
                    .iter()
                    .map(|range| range.map_or(0, |(_, count)| count))
                    .collect::<Vec<_>>(),
            )?;
        }
        if args.r9 != 0 {
            get_objects(d, memory, args.r9, &s.constants[slots])?;
        }
    } else if method.ends_with("GetShader") {
        if args.r9 != 0 {
            memory.write_u32(args.r9, 0).map_err(|_| E_POINTER)?;
        }
        get_objects(d, memory, args.rdx, &[s.shader])?;
    } else {
        let array: &[u64] = if method.ends_with("ConstantBuffers") {
            &s.constants
        } else if method.ends_with("ShaderResources") {
            &s.resources
        } else {
            &s.samplers
        };
        let slots = range(args.rdx as u32, args.r8 as u32, array.len())?;
        get_objects(d, memory, args.r9, &array[slots])?;
    }
    Ok(S_OK)
}

#[derive(Clone, Copy)]
enum IndirectKind {
    Draw,
    DrawIndexed,
    Dispatch,
}

#[derive(Clone)]
enum Action {
    Draw {
        count: u32,
        start: u32,
        base_vertex: i32,
        indexed: bool,
        instances: u32,
        start_instance: u32,
    },
    Indirect {
        buffer: u64,
        offset: u32,
        kind: IndirectKind,
    },
    Dispatch([u32; 3]),
    ClearRtv(u64, [u32; 4]),
    ClearUav(u64, [u32; 4], bool),
    ClearDepth(u64, u32, f32, u8),
    Query(u64, bool),
    CopyResource(u64, u64),
    CopyRegion(CopyRegion),
    GenerateMips(u64),
    Upload(u64, Upload, bool),
    State(Vec<(u64, u32)>),
    CopyStructureCount {
        dst: u64,
        offset: u32,
        source: u64,
    },
}
impl Action {
    fn read(method: &str, args: &Win64Args, memory: &GuestMemory) -> Result<Option<Self>, u64> {
        Ok(Some(match method {
            "Draw" | "DrawIndexed" => Self::Draw {
                count: args.rdx as u32,
                start: args.r8 as u32,
                base_vertex: if method == "DrawIndexed" {
                    args.r9 as i32
                } else {
                    0
                },
                indexed: method == "DrawIndexed",
                instances: 1,
                start_instance: 0,
            },
            "DrawInstanced" | "DrawIndexedInstanced" => Self::Draw {
                count: args.rdx as u32,
                instances: args.r8 as u32,
                start: args.r9 as u32,
                indexed: method == "DrawIndexedInstanced",
                base_vertex: if method == "DrawIndexedInstanced" {
                    arg(args, memory, 4)? as i32
                } else {
                    0
                },
                start_instance: arg(
                    args,
                    memory,
                    if method == "DrawIndexedInstanced" {
                        5
                    } else {
                        4
                    },
                )? as u32,
            },
            "DrawInstancedIndirect" | "DrawIndexedInstancedIndirect" | "DispatchIndirect" => {
                Self::Indirect {
                    buffer: args.rdx,
                    offset: args.r8 as u32,
                    kind: match method {
                        "DrawInstancedIndirect" => IndirectKind::Draw,
                        "DrawIndexedInstancedIndirect" => IndirectKind::DrawIndexed,
                        _ => IndirectKind::Dispatch,
                    },
                }
            }
            "CopyStructureCount" => Self::CopyStructureCount {
                dst: args.rdx,
                offset: args.r8 as u32,
                source: args.r9,
            },
            "GenerateMips" => Self::GenerateMips(args.rdx),
            "CopyResource" => Self::CopyResource(args.rdx, args.r8),
            "CopySubresourceRegion" => Self::CopyRegion(CopyRegion::read(args, memory)?),
            "Begin" | "End" => Self::Query(args.rdx, method == "Begin"),
            "Dispatch" => Self::Dispatch([args.rdx as u32, args.r8 as u32, args.r9 as u32]),
            "ClearRenderTargetView" => Self::ClearRtv(args.rdx, read_words(memory, args.r8)?),
            "ClearUnorderedAccessViewUint" | "ClearUnorderedAccessViewFloat" => Self::ClearUav(
                args.rdx,
                read_words(memory, args.r8)?,
                method.ends_with("Float"),
            ),
            "ClearDepthStencilView" => Self::ClearDepth(
                args.rdx,
                args.r8 as u32,
                f32::from_bits(args.r9 as u32),
                arg(args, memory, 4)? as u8,
            ),
            _ => return Ok(None),
        }))
    }
    fn explicit_resource(&self) -> Option<(u64, Interface)> {
        match self {
            Self::Indirect { buffer, .. } => Some((*buffer, Interface::Buffer)),
            Self::GenerateMips(view) => Some((*view, Interface::ShaderResourceView)),
            Self::ClearRtv(view, _) => Some((*view, Interface::RenderTargetView)),
            Self::ClearUav(view, _, _) => Some((*view, Interface::UnorderedAccessView)),
            Self::ClearDepth(view, ..) => Some((*view, Interface::DepthStencilView)),
            _ => None,
        }
    }
    fn execute(
        &self,
        d: &mut D3d11,
        state: &ServicesState,
        address: u64,
        dev: u64,
    ) -> Result<u64, u64> {
        if let Self::State(counters) = self {
            apply_counters(d, counters)?;
            return Ok(S_OK);
        }
        if let Self::Query(id, begin) = *self {
            return if begin {
                super::queries::begin(d, address, dev, id)
            } else {
                super::queries::end(d, state, address, dev, id)
            };
        }
        if let Self::Upload(dst, ref upload, false) = *self {
            return apply_upload(d, state, dev, dst, upload);
        }
        if super::queries::should_skip(d, address, dev)? {
            return Ok(S_OK);
        }
        match *self {
            Self::Query(..) | Self::State(_) => unreachable!(),
            Self::CopyStructureCount {
                dst,
                offset,
                source,
            } => copy_structure_count(d, state, dev, dst, offset, source),
            Self::GenerateMips(id) => {
                validate(d, dev, id, Interface::ShaderResourceView)?;
                super::execute::generate_mips(d, state, id)
            }
            Self::Upload(dst, ref upload, _) => apply_upload(d, state, dev, dst, upload),
            Self::CopyResource(dst, src) => copy_all(d, state, dev, dst, src),
            Self::CopyRegion(copy) => copy_region(d, state, dev, copy),
            Self::Draw {
                count,
                start,
                base_vertex,
                indexed,
                instances,
                start_instance,
            } => {
                if count == 0 || instances == 0 {
                    return Ok(S_OK);
                }
                if count.checked_mul(instances).is_none_or(|n| n > 1023) {
                    return Err(E_NOTIMPL);
                }
                super::execute::draw(
                    d,
                    state,
                    address,
                    count,
                    start,
                    base_vertex,
                    indexed,
                    start_instance,
                    instances,
                )
            }
            Self::Indirect {
                buffer,
                offset,
                kind,
            } => {
                validate(d, dev, buffer, Interface::Buffer)?;
                let ResourceDesc::Buffer(desc) = d.resource(buffer)?.desc else {
                    return Err(E_INVALIDARG);
                };
                if desc.misc_flags & MISC_INDIRECT_ARGS == 0 || !offset.is_multiple_of(4) {
                    return Err(E_INVALIDARG);
                }
                let data = read_resource_bytes(d, state, buffer)?;
                let size = match kind {
                    IndirectKind::Draw => 4,
                    IndirectKind::DrawIndexed => 5,
                    IndirectKind::Dispatch => 3,
                };
                let start_offset = offset as usize;
                let record = data
                    .get(start_offset..start_offset.checked_add(size * 4).ok_or(E_INVALIDARG)?)
                    .ok_or(E_INVALIDARG)?;
                let values: Vec<u32> = record
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(u32::from_le_bytes)
                    .collect();
                let direct = match kind {
                    IndirectKind::Draw => Self::Draw {
                        count: values[0],
                        instances: values[1],
                        start: values[2],
                        start_instance: values[3],
                        base_vertex: 0,
                        indexed: false,
                    },
                    IndirectKind::DrawIndexed => Self::Draw {
                        count: values[0],
                        instances: values[1],
                        start: values[2],
                        base_vertex: values[3] as i32,
                        start_instance: values[4],
                        indexed: true,
                    },
                    IndirectKind::Dispatch => Self::Dispatch([values[0], values[1], values[2]]),
                };
                direct.execute(d, state, address, dev)
            }
            Self::Dispatch(groups) => super::execute::dispatch(d, state, address, groups),
            Self::ClearRtv(view, values) => clear_rtv(d, state, dev, view, values),
            Self::ClearUav(view, values, float) => clear_uav(d, state, dev, view, values, float),
            Self::ClearDepth(view, flags, depth, stencil) => {
                clear_depth(d, state, dev, view, flags, depth, stencil)
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct RecordedCommand {
    bindings: Bindings,
    action: Action,
}
impl RecordedCommand {
    pub(super) fn payload_bytes(&self) -> usize {
        match &self.action {
            Action::Upload(_, upload, _) => upload.data.len(),
            _ => 0,
        }
    }

    pub(super) fn retained(&self) -> Vec<u64> {
        let mut retained = self.bindings.retained();
        if let Action::CopyStructureCount { dst, source, .. } = self.action {
            retained.extend([dst, source]);
        }
        if let Action::Upload(dst, _, _) = self.action {
            retained.push(dst);
        }
        if let Action::CopyRegion(copy) = self.action {
            retained.extend([copy.dst, copy.src]);
        }
        if let Action::CopyResource(dst, src) = self.action {
            retained.extend([dst, src]);
        }
        if let Action::Query(id, _) = self.action {
            retained.push(id);
        }
        if let Some((address, _)) = self.action.explicit_resource() {
            retained.push(address);
        }
        retained
    }
}

fn retain_all(d: &mut D3d11, addresses: &[u64]) -> Result<(), u64> {
    for (i, &address) in addresses.iter().enumerate() {
        if let Err(error) = d.add_ref(address) {
            for &prior in &addresses[..i] {
                d.release(prior)?;
            }
            return Err(error);
        }
    }
    Ok(())
}

fn record(d: &mut D3d11, address: u64, dev: u64, action: Action) -> Result<u64, u64> {
    if d.recorded_count >= 4096 {
        return Err(E_OUTOFMEMORY);
    }
    if let Some((resource, interface)) = action.explicit_resource() {
        if resource == 0 {
            return Err(E_INVALIDARG);
        }
        validate(d, dev, resource, interface)?;
    }
    if let Action::CopyStructureCount { dst, source, .. } = action {
        validate(d, dev, dst, Interface::Buffer)?;
        validate(d, dev, source, Interface::UnorderedAccessView)?;
    }
    if let Action::Upload(dst, _, _) = action {
        validate_resource(d, dev, dst)?;
    }
    if let Action::CopyRegion(copy) = action {
        validate_resource(d, dev, copy.dst)?;
        validate_resource(d, dev, copy.src)?;
    }
    if let Action::CopyResource(dst, src) = action {
        validate_resource(d, dev, dst)?;
        validate_resource(d, dev, src)?;
    }
    if let Action::Query(id, begin) = action {
        let requires_begin = super::queries::requires_begin(d, dev, id)?;
        let latest = d
            .deferred
            .get(&address)
            .ok_or(E_INVALIDARG)?
            .iter()
            .rev()
            .find_map(|command| match command.action {
                Action::Query(query, begin) if query == id => Some(begin),
                _ => None,
            });
        if begin && !requires_begin || requires_begin && (latest == Some(true)) == begin {
            return Err(E_INVALIDARG);
        }
    }
    let command = RecordedCommand {
        bindings: d.context(address)?.clone(),
        action,
    };
    let payload_size = command.payload_bytes();
    if d.recorded_upload_bytes
        .checked_add(payload_size)
        .is_none_or(|size| size > MAX_RESOURCE_BYTES)
    {
        return Err(E_OUTOFMEMORY);
    }
    retain_all(d, &command.retained())?;
    d.recorded_upload_bytes += payload_size;
    d.deferred.get_mut(&address).ok_or(E_FAIL)?.push(command);
    d.recorded_count += 1;
    Ok(S_OK)
}

fn finish(
    d: &mut D3d11,
    address: u64,
    dev: u64,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, u64> {
    put64(memory, args.r8, 0)?;
    if !d.deferred.contains_key(&address) {
        return Err(super::DXGI_ERROR_INVALID_CALL);
    }
    if d.has_context_maps(address) {
        return Err(E_INVALIDARG);
    }
    let mut pending_queries = std::collections::BTreeSet::new();
    for command in &d.deferred[&address] {
        if let Action::Query(id, begin) = command.action
            && super::queries::requires_begin(d, dev, id)?
        {
            if begin {
                pending_queries.insert(id);
            } else {
                pending_queries.remove(&id);
            }
        }
    }
    if !pending_queries.is_empty() {
        return Err(E_INVALIDARG);
    }
    let list = d.create(
        memory,
        Interface::CommandList,
        Kind::CommandList(Vec::new()),
        Some(dev),
    )?;
    if args.rdx as u32 == 0
        && let Err(error) = commit(d, address, Bindings::default())
    {
        d.release(list)?;
        return Err(error);
    }
    let commands = std::mem::take(d.deferred.get_mut(&address).ok_or(E_FAIL)?);
    d.live_mut(list).ok_or(E_FAIL)?.kind = Kind::CommandList(commands);
    if let Err(error) = put64(memory, args.r8, list) {
        d.release(list)?;
        return Err(error);
    }
    Ok(S_OK)
}

fn replay(
    d: &mut D3d11,
    state: &ServicesState,
    address: u64,
    dev: u64,
    args: &Win64Args,
) -> Result<u64, u64> {
    if d.deferred.contains_key(&address) {
        return Err(E_INVALIDARG);
    }
    let object = d.live(args.rdx).ok_or(E_INVALIDARG)?;
    if object.device != Some(dev) {
        return Err(E_INVALIDARG);
    }
    let Kind::CommandList(commands) = &object.kind else {
        return Err(E_INVALIDARG);
    };
    let commands = commands.clone();
    if d.active_queries.get(&address).is_some_and(|active| {
        commands
            .iter()
            .any(|command| matches!(command.action, Action::Query(id, _) if active.contains(&id)))
    }) {
        if args.r8 as u32 == 0 {
            commit(d, address, Bindings::default())?;
        }
        return Err(E_INVALIDARG);
    }
    let saved = if args.r8 as u32 != 0 {
        d.context(address)?.clone()
    } else {
        Bindings::default()
    };
    let refs = saved.retained();
    retain_all(d, &refs)?;
    let prior_queries = d.active_queries.get(&address).cloned().unwrap_or_default();
    let result = (|| {
        for command in commands {
            commit(d, address, command.bindings)?;
            command.action.execute(d, state, address, dev)?;
        }
        Ok(S_OK)
    })();
    let retired = if result.is_err() {
        super::queries::retire_replay_queries(d, address, &prior_queries)
    } else {
        Ok(())
    };
    let restored = commit(d, address, saved);
    for child in refs {
        d.release(child)?;
    }
    retired?;
    restored?;
    result
}

pub(super) fn call(
    d: &mut D3d11,
    state: &ServicesState,
    method: &str,
    address: u64,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Result<u64, u64> {
    let dev = device(d, address)?;
    if d.deferred.contains_key(&address) && method == "Flush" {
        return Err(E_NOTIMPL);
    }

    match method {
        "GetData" => {
            if d.deferred.contains_key(&address) {
                return Err(E_INVALIDARG);
            }
            return super::queries::get_data(
                d,
                dev,
                args.rdx,
                args.r8,
                args.r9 as u32,
                arg(args, memory, 4)? as u32,
                memory,
            );
        }
        "Map" => return map(d, address, dev, args, memory),
        "Unmap" => return unmap(d, dev, address, args, memory),
        "UpdateSubresource" => {
            if !d.deferred.contains_key(&address) && super::queries::should_skip(d, address, dev)? {
                return Ok(S_OK);
            }
            let upload = prepare_upload(d, dev, args, memory)?;
            let action = Action::Upload(args.rdx, upload, true);
            if d.deferred.contains_key(&address) {
                return record(d, address, dev, action);
            }
            return action.execute(d, state, address, dev);
        }
        "ResolveSubresource" => {
            validate_resource(d, dev, args.rdx)?;
            validate_resource(d, dev, args.r9)?;
            // Resolve requires a multisampled source; single-sample
            // resources are never valid. Multisampling is not admitted.
            if let ResourceDesc::Texture2d(source) = d.resource(args.r9)?.desc
                && source.sample_count > 1
            {
                return Err(E_NOTIMPL);
            }
            return Err(E_INVALIDARG);
        }
        "FinishCommandList" => return finish(d, address, dev, args, memory),
        "ExecuteCommandList" => return replay(d, state, address, dev, args),
        "GetType" => return Ok(u64::from(d.deferred.contains_key(&address))),
        "GetContextFlags" => return Ok(0),
        "Flush" if !d.deferred.contains_key(&address) => return Ok(0),
        _ => {}
    }
    if let Some(action) = Action::read(method, args, memory)? {
        if d.deferred.contains_key(&address) {
            return record(d, address, dev, action);
        }
        return action.execute(d, state, address, dev);
    }
    let mut b = d.context(address)?.clone();
    if method.get(2..5) == Some("Get")
        && matches!(method.get(..2), Some("VS" | "PS" | "CS"))
        && method != "CSGetUnorderedAccessViews"
    {
        return get_stage(d, &b, method, args, memory);
    }
    let mut conflicts = 0;
    let mut counters = Vec::new();
    match method {
        "VSSetShader" | "PSSetShader" | "CSSetShader" => {
            if args.r8 != 0 || args.r9 as u32 != 0 {
                return Err(E_NOTIMPL);
            }
            let interface = match method {
                "VSSetShader" => Interface::VertexShader,
                "PSSetShader" => Interface::PixelShader,
                _ => Interface::ComputeShader,
            };
            validate(d, dev, args.rdx, interface)?;
            b.stage_mut(method)?.shader = args.rdx;
        }
        "VSSetConstantBuffers1"
        | "PSSetConstantBuffers1"
        | "CSSetConstantBuffers1"
        | "VSSetConstantBuffers"
        | "PSSetConstantBuffers"
        | "CSSetConstantBuffers"
        | "VSSetShaderResources"
        | "PSSetShaderResources"
        | "CSSetShaderResources"
        | "VSSetSamplers"
        | "PSSetSamplers"
        | "CSSetSamplers" => {
            conflicts += set_stage_slots(d, &mut b, dev, method, args, memory)?;
        }
        "CSSetUnorderedAccessViews" => {
            set_uavs(
                d,
                &mut b,
                dev,
                args.rdx as u32,
                args.r8 as u32,
                args.r9,
                arg(args, memory, 4)?,
                memory,
            )?;
            let slots = range(args.rdx as u32, args.r8 as u32, b.uavs.len())?;
            let selected = b.uavs[slots.clone()].to_vec();
            validate_unique_views(d, &selected)?;
            conflicts += unbind_conflicts(d, &mut b.uavs[..slots.start], &selected)?;
            conflicts += unbind_conflicts(d, &mut b.uavs[slots.end..], &selected)?;
            conflicts += unbind_conflicts(d, &mut b.render_targets, &selected)?;
            conflicts += unbind_conflicts(d, &mut b.om_uavs, &selected)?;
            conflicts += unbind_conflicts(d, std::slice::from_mut(&mut b.depth_target), &selected)?;
            for (index, slot) in slots.enumerate() {
                if let Some(init) =
                    counter_initialization(d, b.uavs[slot], arg(args, memory, 4)?, index, memory)?
                {
                    counters.push(init);
                }
            }
            for view in unique_outputs(d, &b)? {
                conflicts += unbind_inputs(d, &mut b, view)?;
            }
        }
        "IASetInputLayout" => {
            validate(d, dev, args.rdx, Interface::InputLayout)?;
            b.layout = args.rdx;
        }
        "IASetVertexBuffers" => {
            let slots = range(args.rdx as u32, args.r8 as u32, b.vertex_buffers.len())?;
            let strides = arg(args, memory, 4)?;
            let offsets = arg(args, memory, 5)?;
            for (i, slot) in slots.enumerate() {
                let mut buffer = ptr(memory, args.r9, i)?;
                validate_buffer(d, dev, buffer, BIND_VERTEX)?;
                if buffer != 0 && is_output(d, &b, buffer) {
                    buffer = 0;
                    conflicts += 1;
                }
                b.vertex_buffers[slot] = VertexBinding {
                    buffer,
                    stride: word(memory, strides, i)?,
                    offset: word(memory, offsets, i)?,
                };
            }
        }
        "IASetIndexBuffer" => {
            validate_buffer(d, dev, args.rdx, BIND_INDEX)?;
            let format = args.r8 as u32;
            let offset = args.r9 as u32;
            if args.rdx != 0
                && (!matches!(format, 42 | 57)
                    || !offset.is_multiple_of(if format == 42 { 4 } else { 2 }))
            {
                return Err(E_INVALIDARG);
            }
            let mut buffer = args.rdx;
            if buffer != 0 && is_output(d, &b, buffer) {
                buffer = 0;
                conflicts += 1;
            }
            b.index_buffer = IndexBinding {
                buffer,
                format,
                offset,
            };
        }
        "IASetPrimitiveTopology" => {
            if !matches!(
                args.rdx as u32,
                0 | 1 | 2 | 3 | 4 | 5 | 10 | 11 | 12 | 13 | 33..=64
            ) {
                return Err(E_INVALIDARG);
            }
            b.topology = args.rdx as u32;
        }
        "OMSetRenderTargets" | "OMSetRenderTargetsAndUnorderedAccessViews" => {
            // The three legal cases and slot-conflict rules are specified in:
            // https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-omsetrendertargetsandunorderedaccessviews
            let num_rtvs = args.rdx as u32;
            let combined = method == "OMSetRenderTargetsAndUnorderedAccessViews";
            let keep_rtvs = combined && num_rtvs == u32::MAX;
            let num_uavs = if combined {
                arg(args, memory, 5)? as u32
            } else {
                u32::MAX
            };
            let keep_uavs = num_uavs == u32::MAX;
            if keep_rtvs && keep_uavs {
                return Err(E_INVALIDARG);
            }
            if !keep_rtvs {
                set_targets(d, &mut b, dev, args, memory)?;
            }
            if keep_uavs {
                // The declared slot count includes null RTV entries.
                conflicts += clear_slots(&mut b.om_uavs[..num_rtvs as usize]);
                let targets = b
                    .render_targets
                    .iter()
                    .copied()
                    .chain([b.depth_target])
                    .filter(|&view| view != 0)
                    .collect::<Vec<_>>();
                conflicts += unbind_conflicts(d, &mut b.om_uavs, &targets)?;
            } else {
                let start = arg(args, memory, 4)? as u32;
                let slots = range(start, num_uavs, b.om_uavs.len())?;
                if !keep_rtvs && start < num_rtvs {
                    return Err(E_INVALIDARG);
                }
                let array = arg(args, memory, 6)?;
                let initial_counts = arg(args, memory, 7)?;
                b.om_uavs.fill(0);
                for (index, slot) in slots.clone().enumerate() {
                    let view = ptr(memory, array, index)?;
                    validate(d, dev, view, Interface::UnorderedAccessView)?;
                    b.om_uavs[slot] = view;
                    if let Some(init) =
                        counter_initialization(d, view, initial_counts, index, memory)?
                    {
                        counters.push(init);
                    }
                }
                let selected = b.om_uavs[slots].to_vec();
                validate_unique_views(d, &selected)?;
                if keep_rtvs {
                    conflicts += clear_slots(&mut b.render_targets[start as usize..]);
                    conflicts +=
                        unbind_conflicts(d, &mut b.render_targets[..start as usize], &selected)?;
                }
            }
            let selected = om_views(&b);
            validate_unique_views(d, &selected)?;
            conflicts += unbind_conflicts(d, &mut b.uavs, &selected)?;
            for view in unique_outputs(d, &b)? {
                conflicts += unbind_inputs(d, &mut b, view)?;
            }
        }
        "SetPredication" => {
            validate(d, dev, args.rdx, Interface::Predicate)?;
            if args.rdx != 0
                && !d.deferred.contains_key(&address)
                && !super::queries::is_ready(d, dev, args.rdx)?
            {
                return Err(E_INVALIDARG);
            }
            b.predicate = args.rdx;
            b.predicate_value = args.r8 as u32 != 0;
        }
        "GetPredication" => {
            if args.rdx != 0 {
                get_objects(d, memory, args.rdx, &[b.predicate])?;
            }
            if args.r8 != 0 {
                store_words(memory, args.r8, &[u32::from(b.predicate_value)])?;
            }
            return Ok(S_OK);
        }
        "OMSetBlendState" => {
            validate(d, dev, args.rdx, Interface::Blend)?;
            b.blend = args.rdx;
            b.blend_factor = if args.r8 == 0 {
                [1.; 4]
            } else {
                read_words::<4>(memory, args.r8)?.map(f32::from_bits)
            };
            if b.blend_factor.iter().any(|v| !v.is_finite()) {
                return Err(E_INVALIDARG);
            }
            b.sample_mask = args.r9 as u32;
        }
        "OMSetDepthStencilState" => {
            validate(d, dev, args.rdx, Interface::DepthStencil)?;
            b.depth_stencil = args.rdx;
            b.stencil_ref = args.r8 as u32;
        }
        "RSSetState" => {
            validate(d, dev, args.rdx, Interface::Rasterizer)?;
            b.rasterizer = args.rdx;
        }
        "RSSetViewports" => {
            let count = args.rdx as u32;
            if count > 16 {
                return Err(E_INVALIDARG);
            }
            let mut viewports = Vec::with_capacity(count as usize);
            for i in 0..count {
                let vp = read_words::<6>(
                    memory,
                    args.r8.checked_add(u64::from(i) * 24).ok_or(E_POINTER)?,
                )?
                .map(f32::from_bits);
                if vp.iter().any(|v| !v.is_finite())
                    || vp[2] < 0.
                    || vp[3] < 0.
                    || !(0. ..=1.).contains(&vp[4])
                    || !(vp[4]..=1.).contains(&vp[5])
                {
                    return Err(E_INVALIDARG);
                }
                viewports.push(vp);
            }
            b.viewports = viewports;
        }
        "RSSetScissorRects" => {
            let count = args.rdx as u32;
            if count > 16 {
                return Err(E_INVALIDARG);
            }
            let mut scissors = Vec::with_capacity(count as usize);
            for i in 0..count {
                let rect = read_words::<4>(
                    memory,
                    args.r8.checked_add(u64::from(i) * 16).ok_or(E_POINTER)?,
                )?
                .map(|value| value as i32);
                if rect[0] > rect[2] || rect[1] > rect[3] {
                    return Err(E_INVALIDARG);
                }
                scissors.push(rect);
            }
            b.scissors = scissors;
        }
        "ClearState" => b = Bindings::default(),
        "IAGetInputLayout" => {
            get_objects(d, memory, args.rdx, &[b.layout])?;
            return Ok(S_OK);
        }
        "IAGetIndexBuffer" => {
            if args.r8 != 0 {
                store_words(memory, args.r8, &[b.index_buffer.format])?;
            }
            if args.r9 != 0 {
                store_words(memory, args.r9, &[b.index_buffer.offset])?;
            }
            if args.rdx != 0 {
                get_objects(d, memory, args.rdx, &[b.index_buffer.buffer])?;
            }
            return Ok(S_OK);
        }
        "IAGetVertexBuffers" => {
            let slots = range(args.rdx as u32, args.r8 as u32, b.vertex_buffers.len())?;
            let slots = &b.vertex_buffers[slots];
            let strides = arg(args, memory, 4)?;
            let offsets = arg(args, memory, 5)?;
            if strides != 0 {
                store_words(
                    memory,
                    strides,
                    &slots.iter().map(|b| b.stride).collect::<Vec<_>>(),
                )?;
            }
            if offsets != 0 {
                store_words(
                    memory,
                    offsets,
                    &slots.iter().map(|b| b.offset).collect::<Vec<_>>(),
                )?;
            }
            if args.r9 != 0 {
                get_objects(
                    d,
                    memory,
                    args.r9,
                    &slots.iter().map(|b| b.buffer).collect::<Vec<_>>(),
                )?;
            }
            return Ok(S_OK);
        }
        "IAGetPrimitiveTopology" => {
            store_words(memory, args.rdx, &[b.topology])?;
            return Ok(S_OK);
        }
        "CSGetUnorderedAccessViews" => {
            let slots = range(args.rdx as u32, args.r8 as u32, b.uavs.len())?;
            get_objects(d, memory, args.r9, &b.uavs[slots])?;
            return Ok(S_OK);
        }
        "OMGetRenderTargets" | "OMGetRenderTargetsAndUnorderedAccessViews" => {
            let slots = range(0, args.rdx as u32, b.render_targets.len())?;
            if args.r8 != 0 {
                get_objects(d, memory, args.r8, &b.render_targets[slots])?;
            }
            if args.r9 != 0 {
                get_objects(d, memory, args.r9, &[b.depth_target])?;
            }
            if method == "OMGetRenderTargetsAndUnorderedAccessViews" {
                let slots = range(
                    arg(args, memory, 4)? as u32,
                    arg(args, memory, 5)? as u32,
                    b.om_uavs.len(),
                )?;
                let out = arg(args, memory, 6)?;
                if out != 0 {
                    get_objects(d, memory, out, &b.om_uavs[slots])?;
                }
            }
            return Ok(S_OK);
        }
        "OMGetBlendState" => {
            if args.r8 != 0 {
                store_words(memory, args.r8, &b.blend_factor.map(f32::to_bits))?;
            }
            if args.r9 != 0 {
                store_words(memory, args.r9, &[b.sample_mask])?;
            }
            if args.rdx != 0 {
                get_objects(d, memory, args.rdx, &[b.blend])?;
            }
            return Ok(S_OK);
        }
        "OMGetDepthStencilState" => {
            if args.r8 != 0 {
                store_words(memory, args.r8, &[b.stencil_ref])?;
            }
            if args.rdx != 0 {
                get_objects(d, memory, args.rdx, &[b.depth_stencil])?;
            }
            return Ok(S_OK);
        }
        "RSGetState" => {
            get_objects(d, memory, args.rdx, &[b.rasterizer])?;
            return Ok(S_OK);
        }
        "RSGetViewports" | "RSGetScissorRects" => {
            let rows: Vec<Vec<u32>> = if method == "RSGetViewports" {
                b.viewports
                    .iter()
                    .map(|v| v.map(f32::to_bits).to_vec())
                    .collect()
            } else {
                b.scissors
                    .iter()
                    .map(|r| r.map(|v| v as u32).to_vec())
                    .collect()
            };
            let capacity = word(memory, args.rdx, 0)? as usize;
            if capacity > 16 {
                return Err(E_INVALIDARG);
            }
            if args.r8 != 0 {
                let width = if method == "RSGetViewports" { 6 } else { 4 };
                let mut words = vec![0; capacity * width];
                for (dst, src) in words.chunks_exact_mut(width).zip(rows.iter()) {
                    dst.copy_from_slice(src);
                }
                store_words(memory, args.r8, &words)?;
            }
            store_words(memory, args.rdx, &[rows.len() as u32])?;
            return Ok(S_OK);
        }
        _ => return Err(E_NOTIMPL),
    }
    if d.deferred.contains_key(&address) {
        if d.recorded_count >= 4096 {
            return Err(E_OUTOFMEMORY);
        }
        let command = RecordedCommand {
            bindings: b.clone(),
            action: Action::State(counters),
        };
        let refs = command.retained();
        retain_all(d, &refs)?;
        if let Err(error) = commit(d, address, b) {
            for child in refs {
                d.release(child)?;
            }
            return Err(error);
        }
        d.deferred.get_mut(&address).ok_or(E_FAIL)?.push(command);
        d.recorded_count += 1;
    } else {
        commit(d, address, b)?;
        apply_counters(d, &counters)?;
    }
    d.binding_conflicts = d.binding_conflicts.saturating_add(conflicts);
    Ok(S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::GraphicsHandle;
    use crate::memory::MemoryPermissions;
    use crate::services::MockClock;
    use std::sync::Arc;

    fn setup() -> (D3d11, ServicesState, GuestMemory) {
        let mut runtime = D3d11::default();
        for &interface in Interface::ALL {
            runtime.vtables.insert(
                interface,
                vec![0; interface.methods().len() + interface.extension_methods().len()],
            );
        }
        let state = ServicesState::new(Arc::new(MockClock::new(0)));
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x4000, MemoryPermissions::READ_WRITE)
            .unwrap();
        (runtime, state, memory)
    }

    fn create_device(runtime: &mut D3d11, memory: &mut GuestMemory) -> u64 {
        runtime
            .create(
                memory,
                Interface::Device,
                Kind::Device(super::super::Device {
                    feature_level: 0xb000,
                    flags: 0,
                    external_refs: 1,
                    graphics_device: GraphicsHandle::NULL,
                    queue: GraphicsHandle::NULL,
                    adapter: 0,
                    immediate: None,
                    gpu_thread_priority: 0,
                }),
                None,
            )
            .unwrap()
    }

    fn args(rcx: u64, rdx: u64, r8: u64, r9: u64) -> Win64Args {
        Win64Args {
            rcx,
            rdx,
            r8,
            r9,
            rsp: 0x3000,
        }
    }

    fn texture(runtime: &mut D3d11, memory: &mut GuestMemory, device: u64) -> (u64, u64) {
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            width: 2,
            height: 2,
            mip_levels: 1,
            array_size: 1,
            format: 28,
            sample_count: 1,
            sample_quality: 0,
            usage: 0,
            bind_flags: BIND_RTV,
            cpu_access_flags: 0,
            misc_flags: 0,
        });
        let resource = Resource::create(desc, 0, memory).unwrap();
        let texture = runtime
            .create(
                memory,
                Interface::Texture2d,
                Kind::Resource(resource),
                Some(device),
            )
            .unwrap();
        let view =
            ViewDesc::read(runtime.resource(texture).unwrap(), ViewKind::Rtv, memory, 0).unwrap();
        let rtv = runtime
            .create(
                memory,
                Interface::RenderTargetView,
                Kind::View(super::super::View {
                    resource: texture,
                    desc: view,
                    counter: None,
                }),
                Some(device),
            )
            .unwrap();
        (texture, rtv)
    }

    #[test]
    fn command_list_captures_clear_data_and_owns_references_across_replays() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let context = d.immediate(&mut memory, device).unwrap();
        assert_eq!(
            call(
                &mut d,
                &state,
                "FinishCommandList",
                context,
                &args(context, 0, 0x1000, 0),
                &mut memory
            ),
            Err(super::super::DXGI_ERROR_INVALID_CALL)
        );
        super::super::device_calls::call(
            &mut d,
            &state,
            Interface::Device,
            "CreateDeferredContext",
            device,
            &args(device, 0, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let deferred = memory.read_u64(0x1000).unwrap();
        assert_eq!(
            call(
                &mut d,
                &state,
                "GetType",
                deferred,
                &args(deferred, 0, 0, 0),
                &mut memory
            ),
            Ok(1)
        );
        let (texture, view) = texture(&mut d, &mut memory, device);
        store_words(
            &mut memory,
            0x1100,
            &[1.0f32.to_bits(), 0, 0, 1.0f32.to_bits()],
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "ClearRenderTargetView",
            deferred,
            &args(deferred, view, 0x1100, 0),
            &mut memory,
        )
        .unwrap();
        store_words(
            &mut memory,
            0x1100,
            &[0, 1.0f32.to_bits(), 0, 1.0f32.to_bits()],
        )
        .unwrap();
        assert_eq!(d.resource(texture).unwrap().bytes, [0; 16]);
        call(
            &mut d,
            &state,
            "FinishCommandList",
            deferred,
            &args(deferred, 0, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let list = memory.read_u64(0x1000).unwrap();
        d.release(view).unwrap();
        assert!(d.live(view).is_some());
        d.release(deferred).unwrap();
        assert!(d.live(deferred).is_none());
        let other_device = create_device(&mut d, &mut memory);
        let other_context = d.immediate(&mut memory, other_device).unwrap();
        assert_eq!(
            call(
                &mut d,
                &state,
                "ExecuteCommandList",
                other_context,
                &args(other_context, list, 0, 0),
                &mut memory
            ),
            Err(E_INVALIDARG)
        );

        call(
            &mut d,
            &state,
            "IASetPrimitiveTopology",
            context,
            &args(context, 4, 0, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "ExecuteCommandList",
            context,
            &args(context, list, 1, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.context(context).unwrap().topology, 4);
        assert_eq!(
            d.resource(texture).unwrap().bytes,
            [255, 0, 0, 255].repeat(4)
        );
        d.resource_mut(texture).unwrap().bytes.fill(0);
        call(
            &mut d,
            &state,
            "ExecuteCommandList",
            context,
            &args(context, list, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.context(context).unwrap().topology, 0);
        assert_eq!(
            d.resource(texture).unwrap().bytes,
            [255, 0, 0, 255].repeat(4)
        );
        d.release(list).unwrap();
        assert!(d.live(view).is_none());
        assert_eq!(d.recorded_count, 0);
        assert_eq!(
            call(
                &mut d,
                &state,
                "ExecuteCommandList",
                context,
                &args(context, list, 0, 0),
                &mut memory
            ),
            Err(E_INVALIDARG)
        );
    }

    #[test]
    fn occlusion_predicate_completes_and_prevents_a_matching_clear() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let context = d.immediate(&mut memory, device).unwrap();
        store_words(&mut memory, 0x1100, &[5, 0]).unwrap();
        super::super::device_calls::call(
            &mut d,
            &state,
            Interface::Device,
            "CreatePredicate",
            device,
            &args(device, 0x1100, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let predicate = memory.read_u64(0x1000).unwrap();
        let get_data = |d: &D3d11, memory: &mut GuestMemory| {
            super::super::queries::get_data(d, device, predicate, 0x1100, 4, 1, memory)
        };
        assert_eq!(get_data(&d, &mut memory), Ok(1));
        call(
            &mut d,
            &state,
            "Begin",
            context,
            &args(context, predicate, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(get_data(&d, &mut memory), Ok(1));
        // Explicit visibility comes from actual raster results in execute.rs.
        // This unit test isolates accumulation and query state transitions.
        super::super::queries::add_visible(&mut d, context, 7).unwrap();
        call(
            &mut d,
            &state,
            "End",
            context,
            &args(context, predicate, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(get_data(&d, &mut memory), Ok(S_OK));
        assert_eq!(memory.read_u32(0x1100), Ok(1));
        let (texture, view) = texture(&mut d, &mut memory, device);
        store_words(
            &mut memory,
            0x1100,
            &[1.0f32.to_bits(), 0, 0, 1.0f32.to_bits()],
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "SetPredication",
            context,
            &args(context, predicate, 1, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "ClearRenderTargetView",
            context,
            &args(context, view, 0x1100, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.resource(texture).unwrap().bytes, [0; 16]);
        call(
            &mut d,
            &state,
            "SetPredication",
            context,
            &args(context, predicate, 0, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "ClearRenderTargetView",
            context,
            &args(context, view, 0x1100, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(
            d.resource(texture).unwrap().bytes,
            [255, 0, 0, 255].repeat(4)
        );
    }
    #[test]
    fn staging_maps_independent_subresources_without_waiting() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let context = d.immediate(&mut memory, device).unwrap();
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            width: 4,
            height: 4,
            mip_levels: 2,
            array_size: 1,
            format: 28,
            sample_count: 1,
            sample_quality: 0,
            usage: 3,
            bind_flags: 0,
            cpu_access_flags: 0x30000,
            misc_flags: 0,
        });
        let mut resource = Resource::create(desc, 0, &memory).unwrap();
        resource.bytes[..64].fill(0x11);
        resource.bytes[64..].fill(0x22);
        let texture = d
            .create(
                &mut memory,
                Interface::Texture2d,
                Kind::Resource(resource),
                Some(device),
            )
            .unwrap();
        memory.write_u64(0x3000 + 40, 0x100000).unwrap();
        memory.write_u64(0x3000 + 48, 0x1200).unwrap();
        let map_args = |subresource, kind| args(context, texture, subresource, kind);
        call(&mut d, &state, "Map", context, &map_args(0, 1), &mut memory).unwrap();
        let first = memory.read_u64(0x1200).unwrap();
        assert_eq!(memory.read_u32(0x1208).unwrap(), 16);
        assert_eq!(memory.read_u32(0x120c).unwrap(), 64);
        assert_eq!(memory.read_u32(first).unwrap(), 0x11111111);
        call(&mut d, &state, "Map", context, &map_args(1, 3), &mut memory).unwrap();
        let second = memory.read_u64(0x1200).unwrap();
        assert_ne!(first, second);
        assert_eq!(memory.read_u32(0x1208).unwrap(), 8);
        assert_eq!(memory.read_u32(0x120c).unwrap(), 16);
        assert_eq!(memory.read_u32(second).unwrap(), 0x22222222);
        assert_eq!(
            call(&mut d, &state, "Map", context, &map_args(1, 3), &mut memory),
            Err(E_INVALIDARG)
        );
        memory.write_u32(first, 0x33333333).unwrap();
        memory.write_u32(second, 0x44556677).unwrap();
        call(
            &mut d,
            &state,
            "Unmap",
            context,
            &map_args(1, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.resource(texture).unwrap().mapped.len(), 1);
        call(
            &mut d,
            &state,
            "Unmap",
            context,
            &map_args(0, 0),
            &mut memory,
        )
        .unwrap();
        let resource = d.resource(texture).unwrap();
        assert!(resource.mapped.is_empty());
        assert_eq!(&resource.bytes[..64], &[0x11; 64]);
        assert_eq!(&resource.bytes[64..68], &[0x77, 0x66, 0x55, 0x44]);
        assert_eq!(&resource.bytes[68..], &[0x22; 12]);
        call(&mut d, &state, "Map", context, &map_args(0, 1), &mut memory).unwrap();
        let first = memory.read_u64(0x1200).unwrap();
        call(&mut d, &state, "Map", context, &map_args(1, 1), &mut memory).unwrap();
        let second = memory.read_u64(0x1200).unwrap();
        d.release(texture).unwrap();
        let heap = d.heap.unwrap();
        assert!(d.cleanup.maps.contains(&(heap, first)));
        assert!(d.cleanup.maps.contains(&(heap, second)));
    }

    #[test]
    fn deferred_map_discard_and_no_overwrite_capture_distinct_backings() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let immediate = d.immediate(&mut memory, device).unwrap();
        super::super::device_calls::call(
            &mut d,
            &state,
            Interface::Device,
            "CreateDeferredContext",
            device,
            &args(device, 0, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let deferred = memory.read_u64(0x1000).unwrap();
        let desc = ResourceDesc::Buffer(BufferDesc {
            byte_width: 16,
            usage: 2,
            bind_flags: BIND_VERTEX,
            cpu_access_flags: 0x10000,
            misc_flags: 0,
            structure_byte_stride: 0,
        });
        let resource = Resource::create(desc, 0, &memory).unwrap();
        let buffer = d
            .create(
                &mut memory,
                Interface::Buffer,
                Kind::Resource(resource),
                Some(device),
            )
            .unwrap();
        memory.write_u64(0x3000 + 40, 0).unwrap();
        memory.write_u64(0x3000 + 48, 0x1200).unwrap();
        let map_args = |kind| args(deferred, buffer, 0, kind);
        assert_eq!(
            call(&mut d, &state, "Map", deferred, &map_args(5), &mut memory),
            Err(E_INVALIDARG)
        );
        call(&mut d, &state, "Map", deferred, &map_args(4), &mut memory).unwrap();
        let first = memory.read_u64(0x1200).unwrap();
        memory.write_u32(first, 0x11223344).unwrap();
        assert_eq!(
            call(
                &mut d,
                &state,
                "FinishCommandList",
                deferred,
                &args(deferred, 0, 0x1000, 0),
                &mut memory
            ),
            Err(E_INVALIDARG)
        );
        call(
            &mut d,
            &state,
            "Unmap",
            deferred,
            &args(deferred, buffer, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.resource(buffer).unwrap().bytes, [0; 16]);
        call(&mut d, &state, "Map", deferred, &map_args(5), &mut memory).unwrap();
        let second = memory.read_u64(0x1200).unwrap();
        assert_eq!(memory.read_u32(second).unwrap(), 0x11223344);
        memory.write_u32(second + 4, 0x55667788).unwrap();
        call(
            &mut d,
            &state,
            "Unmap",
            deferred,
            &args(deferred, buffer, 0, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "FinishCommandList",
            deferred,
            &args(deferred, 0, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let list = memory.read_u64(0x1000).unwrap();
        assert_eq!(d.resource(buffer).unwrap().bytes, [0; 16]);
        call(
            &mut d,
            &state,
            "ExecuteCommandList",
            immediate,
            &args(immediate, list, 0, 0),
            &mut memory,
        )
        .unwrap();
        let bytes = &d.resource(buffer).unwrap().bytes;
        assert_eq!(
            &bytes[..8],
            &[0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55]
        );
        d.release(list).unwrap();
        assert_eq!(d.recorded_upload_bytes, 0);
    }
    #[test]
    fn structured_counter_is_per_view_and_copy_preserves_other_words() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let context = d.immediate(&mut memory, device).unwrap();
        let desc = ResourceDesc::Buffer(BufferDesc {
            byte_width: 16,
            usage: 0,
            bind_flags: BIND_UAV,
            cpu_access_flags: 0,
            misc_flags: 0x40,
            structure_byte_stride: 4,
        });
        let resource = Resource::create(desc, 0, &memory).unwrap();
        let src = d
            .create(
                &mut memory,
                Interface::Buffer,
                Kind::Resource(resource),
                Some(device),
            )
            .unwrap();
        store_words(&mut memory, 0x1100, &[0, 1, 0, 4, 4]).unwrap();
        let create_view = |d: &mut D3d11, memory: &mut GuestMemory| {
            super::super::device_calls::call(
                d,
                &state,
                Interface::Device,
                "CreateUnorderedAccessView",
                device,
                &args(device, src, 0x1100, 0x1000),
                memory,
            )
            .unwrap();
            memory.read_u64(0x1000).unwrap()
        };
        let view = create_view(&mut d, &mut memory);
        let other = create_view(&mut d, &mut memory);
        let desc = ResourceDesc::Buffer(BufferDesc {
            byte_width: 12,
            usage: 0,
            bind_flags: 0,
            cpu_access_flags: 0,
            misc_flags: MISC_INDIRECT_ARGS,
            structure_byte_stride: 0,
        });
        let mut resource = Resource::create(desc, 0, &memory).unwrap();
        resource.bytes.fill(0x55);
        let dst = d
            .create(
                &mut memory,
                Interface::Buffer,
                Kind::Resource(resource),
                Some(device),
            )
            .unwrap();
        assert_eq!(
            call(
                &mut d,
                &state,
                "CopyStructureCount",
                context,
                &args(context, dst, 4, view),
                &mut memory
            ),
            Err(E_INVALIDARG)
        );
        memory.write_u64(0x1200, view).unwrap();
        memory.write_u32(0x1300, 7).unwrap();
        memory.write_u64(0x3000 + 40, 0x1300).unwrap();
        call(
            &mut d,
            &state,
            "CSSetUnorderedAccessViews",
            context,
            &args(context, 0, 1, 0x1200),
            &mut memory,
        )
        .unwrap();
        memory.write_u32(0x1300, u32::MAX).unwrap();
        call(
            &mut d,
            &state,
            "CSSetUnorderedAccessViews",
            context,
            &args(context, 0, 1, 0x1200),
            &mut memory,
        )
        .unwrap();
        assert_eq!(
            call(
                &mut d,
                &state,
                "CopyStructureCount",
                context,
                &args(context, dst, 4, other),
                &mut memory
            ),
            Err(E_INVALIDARG)
        );
        call(
            &mut d,
            &state,
            "CopyStructureCount",
            context,
            &args(context, dst, 4, view),
            &mut memory,
        )
        .unwrap();
        assert_eq!(
            d.resource(dst).unwrap().bytes,
            [0x55, 0x55, 0x55, 0x55, 7, 0, 0, 0, 0x55, 0x55, 0x55, 0x55]
        );
    }
    #[test]
    fn selected_array_mip_clear_and_volume_copy_preserve_unselected_bytes() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let context = d.immediate(&mut memory, device).unwrap();
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            width: 4,
            height: 4,
            mip_levels: 2,
            array_size: 2,
            format: 28,
            sample_count: 1,
            sample_quality: 0,
            usage: 0,
            bind_flags: BIND_RTV,
            cpu_access_flags: 0,
            misc_flags: 0,
        });
        let resource = Resource::create(desc, 0, &memory).unwrap();
        let image = d
            .create(
                &mut memory,
                Interface::Texture2d,
                Kind::Resource(resource),
                Some(device),
            )
            .unwrap();
        store_words(&mut memory, 0x1100, &[28, 5, 1, 1, 1]).unwrap();
        let desc =
            ViewDesc::read(d.resource(image).unwrap(), ViewKind::Rtv, &memory, 0x1100).unwrap();
        let target = d
            .create(
                &mut memory,
                Interface::RenderTargetView,
                Kind::View(super::super::View {
                    resource: image,
                    desc,
                    counter: None,
                }),
                Some(device),
            )
            .unwrap();
        store_words(&mut memory, 0x1100, &[0, 1f32.to_bits(), 0, 1f32.to_bits()]).unwrap();
        call(
            &mut d,
            &state,
            "ClearRenderTargetView",
            context,
            &args(context, target, 0x1100, 0),
            &mut memory,
        )
        .unwrap();
        let bytes = &d.resource(image).unwrap().bytes;
        assert_eq!(bytes.len(), 160);
        assert_eq!(&bytes[..144], &[0; 144]);
        assert_eq!(&bytes[144..], &[0, 255, 0, 255].repeat(4));

        let desc = ResourceDesc::Texture3d(Texture3dDesc {
            width: 4,
            height: 4,
            depth: 3,
            mip_levels: 1,
            format: 61,
            usage: 0,
            bind_flags: 0,
            cpu_access_flags: 0,
            misc_flags: 0,
        });
        let mut source = Resource::create(desc, 0, &memory).unwrap();
        source.bytes.copy_from_slice(&(1..=48).collect::<Vec<u8>>());
        let src = d
            .create(
                &mut memory,
                Interface::Texture3d,
                Kind::Resource(source),
                Some(device),
            )
            .unwrap();
        let destination = Resource::create(desc, 0, &memory).unwrap();
        let dst = d
            .create(
                &mut memory,
                Interface::Texture3d,
                Kind::Resource(destination),
                Some(device),
            )
            .unwrap();
        copy_region(
            &mut d,
            &state,
            device,
            CopyRegion {
                dst,
                dst_subresource: 0,
                x: 1,
                y: 1,
                z: 1,
                src,
                src_subresource: 0,
                source_box: Some([0, 0, 0, 2, 2, 2]),
            },
        )
        .unwrap();
        let mut expected = [0u8; 48];
        for z in 0..2 {
            for y in 0..2 {
                for x in 0..2 {
                    expected[(z + 1) * 16 + (y + 1) * 4 + x + 1] = (z * 16 + y * 4 + x + 1) as u8;
                }
            }
        }
        assert_eq!(d.resource(dst).unwrap().bytes, expected);
    }
    #[test]
    fn typed_clear_encodes_hdr_scalar_and_packed_formats() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let context = d.immediate(&mut memory, device).unwrap();
        let cases = [
            (
                10,
                [1.0f32, -2.0, 0.5, 4.0],
                vec![0x00, 0x3c, 0x00, 0xc0, 0x00, 0x38, 0x00, 0x44],
            ),
            (
                26,
                [1.0, 1.0, 1.0, 0.0],
                0x781e03c0u32.to_le_bytes().to_vec(),
            ),
            (61, [0.5, 0.0, 0.0, 1.0], vec![128]),
            (41, [-3.0, 0.0, 0.0, 1.0], (-3.0f32).to_le_bytes().to_vec()),
        ];
        for (format, color, expected) in cases {
            let desc = ResourceDesc::Texture2d(Texture2dDesc {
                width: 1,
                height: 1,
                mip_levels: 1,
                array_size: 1,
                format,
                sample_count: 1,
                sample_quality: 0,
                usage: 0,
                bind_flags: BIND_RTV,
                cpu_access_flags: 0,
                misc_flags: 0,
            });
            let resource = Resource::create(desc, 0, &memory).unwrap();
            let image = d
                .create(
                    &mut memory,
                    Interface::Texture2d,
                    Kind::Resource(resource),
                    Some(device),
                )
                .unwrap();
            let desc =
                ViewDesc::read(d.resource(image).unwrap(), ViewKind::Rtv, &memory, 0).unwrap();
            let target = d
                .create(
                    &mut memory,
                    Interface::RenderTargetView,
                    Kind::View(super::super::View {
                        resource: image,
                        desc,
                        counter: None,
                    }),
                    Some(device),
                )
                .unwrap();
            store_words(&mut memory, 0x1100, &color.map(f32::to_bits)).unwrap();
            call(
                &mut d,
                &state,
                "ClearRenderTargetView",
                context,
                &args(context, target, 0x1100, 0),
                &mut memory,
            )
            .unwrap();
            assert_eq!(
                d.resource(image).unwrap().bytes,
                expected,
                "DXGI format {format}"
            );
        }
    }
    #[test]
    fn failed_replay_retires_only_its_own_uncompleted_queries() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let immediate = d.immediate(&mut memory, device).unwrap();
        super::super::device_calls::call(
            &mut d,
            &state,
            Interface::Device,
            "CreateDeferredContext",
            device,
            &args(device, 0, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let deferred = memory.read_u64(0x1000).unwrap();
        store_words(&mut memory, 0x1100, &[1, 0]).unwrap();
        let create_query = |d: &mut D3d11, memory: &mut GuestMemory| {
            super::super::device_calls::call(
                d,
                &state,
                Interface::Device,
                "CreateQuery",
                device,
                &args(device, 0x1100, 0x1000, 0),
                memory,
            )
            .unwrap();
            memory.read_u64(0x1000).unwrap()
        };
        let prior = create_query(&mut d, &mut memory);
        let recorded = create_query(&mut d, &mut memory);
        call(
            &mut d,
            &state,
            "Begin",
            immediate,
            &args(immediate, prior, 0, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "Begin",
            deferred,
            &args(deferred, recorded, 0, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "Draw",
            deferred,
            &args(deferred, 1024, 0, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "End",
            deferred,
            &args(deferred, recorded, 0, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "FinishCommandList",
            deferred,
            &args(deferred, 0, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let list = memory.read_u64(0x1000).unwrap();
        d.release(recorded).unwrap();
        let recorded_refs = d.live(recorded).unwrap().refs;
        let prior_refs = d.live(prior).unwrap().refs;
        call(
            &mut d,
            &state,
            "IASetPrimitiveTopology",
            immediate,
            &args(immediate, 4, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(
            call(
                &mut d,
                &state,
                "ExecuteCommandList",
                immediate,
                &args(immediate, list, 1, 0),
                &mut memory
            ),
            Err(E_NOTIMPL)
        );
        assert_eq!(d.context(immediate).unwrap().topology, 4);
        assert_eq!(d.active_queries[&immediate], [prior]);
        assert_eq!(d.live(recorded).unwrap().refs, recorded_refs);
        assert_eq!(d.live(prior).unwrap().refs, prior_refs);
        assert!(!super::super::queries::is_ready(&d, device, recorded).unwrap());
        d.release(list).unwrap();
        assert!(d.live(recorded).is_none());
        call(
            &mut d,
            &state,
            "End",
            immediate,
            &args(immediate, prior, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert!(!d.active_queries.contains_key(&immediate));
        assert!(super::super::queries::is_ready(&d, device, prior).unwrap());
    }

    #[test]
    fn pipeline_query_accumulates_and_resets_eleven_logical_counters() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let context = d.immediate(&mut memory, device).unwrap();
        store_words(&mut memory, 0x1100, &[4, 0]).unwrap();
        super::super::device_calls::call(
            &mut d,
            &state,
            Interface::Device,
            "CreateQuery",
            device,
            &args(device, 0x1100, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let query = memory.read_u64(0x1000).unwrap();
        let get_data = |d: &D3d11, memory: &mut GuestMemory| {
            super::super::queries::get_data(d, device, query, 0x1200, 88, 0, memory)
        };
        assert_eq!(get_data(&d, &mut memory), Ok(1));
        call(
            &mut d,
            &state,
            "Begin",
            context,
            &args(context, query, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert!(super::super::queries::has_pipeline(&d, context));
        // Isolate the guest query layout and accumulation; actual counts
        // are supplied by successful reference draws and compute dispatches.
        super::super::queries::add_pipeline(&mut d, context, [6, 2, 6, 0, 0, 2, 2, 16, 0, 0, 0])
            .unwrap();
        super::super::queries::add_pipeline(&mut d, context, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32])
            .unwrap();
        call(
            &mut d,
            &state,
            "End",
            context,
            &args(context, query, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert!(!super::super::queries::has_pipeline(&d, context));
        assert_eq!(get_data(&d, &mut memory), Ok(S_OK));
        let counters = (0..11)
            .map(|index| memory.read_u64(0x1200 + 8 * index).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(counters, [6, 2, 6, 0, 0, 2, 2, 16, 0, 0, 32]);
        call(
            &mut d,
            &state,
            "Begin",
            context,
            &args(context, query, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(get_data(&d, &mut memory), Ok(1));
        call(
            &mut d,
            &state,
            "End",
            context,
            &args(context, query, 0, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(get_data(&d, &mut memory), Ok(S_OK));
        let counters = (0..11)
            .map(|index| memory.read_u64(0x1200 + 8 * index).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(counters, [0; 11]);
    }
    #[test]
    fn device1_blend_state_slot_and_low_dword_context_flags() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let iid = [
            0x29, 0xfb, 0x4b, 0xa0, 0xef, 0x08, 0xd6, 0x43, 0xa4, 0x9c, 0xa9, 0xbd, 0xbd, 0xcb,
            0xe6, 0x86,
        ];
        memory.write_bytes(0x1100, &iid).unwrap();
        d.invoke(
            &state,
            Interface::Device,
            "QueryInterface",
            &args(device, 0x1100, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let device1 = memory.read_u64(0x1000).unwrap();
        assert_eq!(device1, device);
        let create_blend =
            Interface::Device.extension_methods()[45 - Interface::Device.methods().len()];
        assert_eq!(create_blend, "CreateBlendState1");
        let mut desc = [0u8; 328];
        desc[4..8].copy_from_slice(&1u32.to_le_bytes());
        desc[44] = 15;
        desc[84] = 7;
        memory.write_bytes(0x1100, &desc).unwrap();
        d.invoke(
            &state,
            Interface::Device,
            create_blend,
            &args(device1, 0x1100, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let blend = memory.read_u64(0x1000).unwrap();
        let get_desc = Interface::Blend.extension_methods()[8 - Interface::Blend.methods().len()];
        assert_eq!(get_desc, "GetDesc1");
        d.invoke(
            &state,
            Interface::Blend,
            get_desc,
            &args(blend, 0x1400, 0, 0),
            &mut memory,
        )
        .unwrap();
        let mut round_trip = [0u8; 328];
        memory.read_bytes(0x1400, &mut round_trip).unwrap();
        assert_eq!(round_trip, desc);

        d.invoke(
            &state,
            Interface::Device,
            "CreateDeferredContext1",
            &args(device1, 1u64 << 32, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let deferred = memory.read_u64(0x1000).unwrap();
        call(
            &mut d,
            &state,
            "IASetPrimitiveTopology",
            deferred,
            &args(deferred, 4, 0, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "FinishCommandList",
            deferred,
            &args(deferred, 1u64 << 32, 0x1000, 0),
            &mut memory,
        )
        .unwrap();
        let list = memory.read_u64(0x1000).unwrap();
        assert_eq!(d.context(deferred).unwrap().topology, 0);
        let immediate = d.immediate(&mut memory, device).unwrap();
        call(
            &mut d,
            &state,
            "IASetPrimitiveTopology",
            immediate,
            &args(immediate, 3, 0, 0),
            &mut memory,
        )
        .unwrap();
        call(
            &mut d,
            &state,
            "ExecuteCommandList",
            immediate,
            &args(immediate, list, 1u64 << 32, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.context(immediate).unwrap().topology, 0);
    }

    #[test]
    fn output_merger_keep_sentinels_and_cross_stage_conflicts() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let context = d.immediate(&mut memory, device).unwrap();
        let create_views = |d: &mut D3d11, memory: &mut GuestMemory| {
            let desc = ResourceDesc::Texture2d(Texture2dDesc {
                width: 4,
                height: 4,
                mip_levels: 1,
                array_size: 1,
                format: 41,
                sample_count: 1,
                sample_quality: 0,
                usage: 0,
                bind_flags: BIND_RTV | BIND_UAV,
                cpu_access_flags: 0,
                misc_flags: 0,
            });
            let resource = Resource::create(desc, 0, memory).unwrap();
            let texture = d
                .create(
                    memory,
                    Interface::Texture2d,
                    Kind::Resource(resource),
                    Some(device),
                )
                .unwrap();
            let mut views = [0; 2];
            for (index, (interface, kind)) in [
                (Interface::RenderTargetView, ViewKind::Rtv),
                (Interface::UnorderedAccessView, ViewKind::Uav),
            ]
            .into_iter()
            .enumerate()
            {
                let desc = ViewDesc::read(d.resource(texture).unwrap(), kind, memory, 0).unwrap();
                views[index] = d
                    .create(
                        memory,
                        interface,
                        Kind::View(super::super::View {
                            resource: texture,
                            desc,
                            counter: None,
                        }),
                        Some(device),
                    )
                    .unwrap();
            }
            views
        };
        let [rtv_a, uav_a] = create_views(&mut d, &mut memory);
        let [rtv_b, _] = create_views(&mut d, &mut memory);
        memory.write_u64(0x1100, rtv_a).unwrap();
        memory.write_u64(0x1108, rtv_b).unwrap();
        call(
            &mut d,
            &state,
            "OMSetRenderTargets",
            context,
            &args(context, 2, 0x1100, 0),
            &mut memory,
        )
        .unwrap();
        memory.write_u64(0x1200, uav_a).unwrap();
        for (offset, value) in [(40, 1), (48, 1), (56, 0x1200), (64, 0)] {
            memory.write_u64(0x3000 + offset, value).unwrap();
        }
        call(
            &mut d,
            &state,
            "OMSetRenderTargetsAndUnorderedAccessViews",
            context,
            &args(context, u32::MAX.into(), 0, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.context(context).unwrap().render_targets, [0; 8]);
        assert_eq!(d.context(context).unwrap().om_uavs[1], uav_a);
        assert_eq!(d.binding_conflicts, 2); // slot collision rt1 + overlapping resource rt0
        memory.write_u64(0x1100, 0).unwrap();
        memory.write_u64(0x1108, 0).unwrap();
        memory.write_u64(0x3000 + 40, u64::MAX).unwrap(); // ignored KEEP_UAVS
        memory.write_u64(0x3000 + 48, u32::MAX.into()).unwrap();
        call(
            &mut d,
            &state,
            "OMSetRenderTargetsAndUnorderedAccessViews",
            context,
            &args(context, 2, 0x1100, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.context(context).unwrap().om_uavs, [0; 8]);
        assert_eq!(d.binding_conflicts, 3); // null RTV slots still count
        memory.write_u64(0x3000 + 40, 1).unwrap();
        memory.write_u64(0x3000 + 48, 1).unwrap();
        assert_eq!(
            call(
                &mut d,
                &state,
                "OMSetRenderTargetsAndUnorderedAccessViews",
                context,
                &args(context, 2, 0x1100, 0),
                &mut memory
            ),
            Err(E_INVALIDARG)
        );
        assert_eq!(d.context(context).unwrap().om_uavs, [0; 8]);
        assert_eq!(d.binding_conflicts, 3);

        memory.write_u64(0x1100, rtv_a).unwrap();
        call(
            &mut d,
            &state,
            "OMSetRenderTargets",
            context,
            &args(context, 1, 0x1100, 0),
            &mut memory,
        )
        .unwrap();
        memory.write_u64(0x3000 + 40, 0).unwrap(); // initial counts pointer
        call(
            &mut d,
            &state,
            "CSSetUnorderedAccessViews",
            context,
            &args(context, 0, 1, 0x1200),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.context(context).unwrap().render_targets, [0; 8]);
        assert_eq!(d.context(context).unwrap().uavs[0], uav_a);
        call(
            &mut d,
            &state,
            "OMSetRenderTargets",
            context,
            &args(context, 1, 0x1100, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.context(context).unwrap().uavs, [0; 8]);
        assert_eq!(d.context(context).unwrap().render_targets[0], rtv_a);
        assert_eq!(d.binding_conflicts, 5);
    }

    #[test]
    fn disjoint_mip_and_array_views_bind_without_false_conflicts() {
        let (mut d, state, mut memory) = setup();
        let device = create_device(&mut d, &mut memory);
        let context = d.immediate(&mut memory, device).unwrap();
        let desc = ResourceDesc::Texture2d(Texture2dDesc {
            width: 4,
            height: 4,
            mip_levels: 2,
            array_size: 2,
            format: 28,
            sample_count: 1,
            sample_quality: 0,
            usage: 0,
            bind_flags: BIND_RTV | BIND_SRV,
            cpu_access_flags: 0,
            misc_flags: 0,
        });
        let resource = Resource::create(desc, 0, &memory).unwrap();
        let image = d
            .create(
                &mut memory,
                Interface::Texture2d,
                Kind::Resource(resource),
                Some(device),
            )
            .unwrap();
        let make_view =
            |d: &mut D3d11, memory: &mut GuestMemory, interface, kind, words: &[u32]| {
                store_words(memory, 0x1100, words).unwrap();
                let desc =
                    ViewDesc::read(d.resource(image).unwrap(), kind, memory, 0x1100).unwrap();
                d.create(
                    memory,
                    interface,
                    Kind::View(super::super::View {
                        resource: image,
                        desc,
                        counter: None,
                    }),
                    Some(device),
                )
                .unwrap()
            };
        let rtv0 = make_view(
            &mut d,
            &mut memory,
            Interface::RenderTargetView,
            ViewKind::Rtv,
            &[28, 5, 0, 0, 1],
        );
        let rtv1 = make_view(
            &mut d,
            &mut memory,
            Interface::RenderTargetView,
            ViewKind::Rtv,
            &[28, 5, 0, 1, 1],
        );
        let rtv_mip = make_view(
            &mut d,
            &mut memory,
            Interface::RenderTargetView,
            ViewKind::Rtv,
            &[28, 5, 1, 0, 1],
        );
        let srv_mip = make_view(
            &mut d,
            &mut memory,
            Interface::ShaderResourceView,
            ViewKind::Srv,
            &[28, 5, 1, 1, 0, 1],
        );
        memory.write_u64(0x1200, rtv0).unwrap();
        memory.write_u64(0x1208, rtv1).unwrap();
        call(
            &mut d,
            &state,
            "OMSetRenderTargets",
            context,
            &args(context, 2, 0x1200, 0),
            &mut memory,
        )
        .unwrap();
        memory.write_u64(0x1300, srv_mip).unwrap();
        call(
            &mut d,
            &state,
            "PSSetShaderResources",
            context,
            &args(context, 0, 1, 0x1300),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.context(context).unwrap().ps.resources[0], srv_mip);
        assert_eq!(d.binding_conflicts, 0);
        memory.write_u64(0x1200, rtv_mip).unwrap();
        call(
            &mut d,
            &state,
            "OMSetRenderTargets",
            context,
            &args(context, 1, 0x1200, 0),
            &mut memory,
        )
        .unwrap();
        assert_eq!(d.context(context).unwrap().ps.resources[0], 0);
        assert_eq!(d.binding_conflicts, 1);
    }
}
