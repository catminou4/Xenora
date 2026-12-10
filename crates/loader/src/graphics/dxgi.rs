// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded swapchain resource ownership and explicit presentation.
//!
//! The synthetic render path stores logical RGBA8 pixels for both RGBA8 and
//! BGRA8 swapchain formats. Only the observable presentation backend converts
//! or uploads this canonical image; no guest receives a host pointer.

use super::{
    CommandListType, DXGI_FORMAT_R8G8B8A8_UNORM, GraphicsBackendId, GraphicsContext, GraphicsError,
    GraphicsHandle, MAX_TEXTURE_DIMENSION, ResourceDesc, ResourceDimension, ResourceStates,
    TextureFormat,
};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

pub const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
pub const MAX_DXGI_BACK_BUFFERS: usize = 96;
pub const MAX_DXGI_CAPTURED_FRAMES: usize = 16;
pub const MAX_D3D11_SWAPCHAIN_DIMENSION: u32 = 2048;
const MAX_DXGI_BACK_BUFFER_BYTES: usize = 96 * 1024 * 1024;
const MAX_DXGI_CAPTURE_BYTES: usize = 64 * 1024 * 1024;

/// One explicitly presented, tightly packed logical RGBA8 frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DxgiPresentedFrame {
    pub swapchain: u64,
    pub sequence: u64,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub pixels: Vec<u8>,
    pub backend: GraphicsBackendId,
}

/// Native presentation consumes and reads back an actual native texture.
/// Release drops a swapchain's presenter after its synchronous submissions.
pub enum DxgiPresentRequest<'a> {
    Present(&'a DxgiPresentedFrame),
    Release(u64),
}

/// Validated destination rectangles in logical RGBA8 pixel coordinates.
pub(crate) struct DxgiPartialPresent {
    pub dirty: Vec<[usize; 4]>,
    pub scroll: Option<([usize; 4], [usize; 2])>,
}

pub(crate) enum DxgiPresentUpdate<'a> {
    Full,
    Sequential {
        previous: &'a mut Option<Vec<u8>>,
        partial: Option<&'a DxgiPartialPresent>,
    },
}

fn compose_partial_present(
    width: usize,
    current: &[u8],
    previous: &[u8],
    partial: &DxgiPartialPresent,
) -> Vec<u8> {
    let mut pixels = previous.to_vec();
    let stride = width * 4;
    if let Some(([left, top, right, bottom], [source_x, source_y])) = partial.scroll {
        let count = (right - left) * 4;
        for y in top..bottom {
            let destination = y * stride + left * 4;
            let source = (source_y + y - top) * stride + source_x * 4;
            pixels[destination..destination + count]
                .copy_from_slice(&previous[source..source + count]);
        }
    }
    // Newly rendered dirty pixels take precedence over the scrolled area.
    for &[left, top, right, bottom] in &partial.dirty {
        for y in top..bottom {
            let range = y * stride + left * 4..y * stride + right * 4;
            pixels[range.clone()].copy_from_slice(&current[range]);
        }
    }
    pixels
}

type SharedDxgiPresenter = Arc<
    dyn for<'a> Fn(DxgiPresentRequest<'a>) -> Result<Option<Vec<u8>>, GraphicsError> + Send + Sync,
>;

#[derive(Default)]
pub(super) struct DxgiGraphicsState {
    owned: HashMap<GraphicsHandle, GraphicsHandle>,
    aliases: HashMap<u64, GraphicsHandle>,
    draw_counts: HashMap<GraphicsHandle, usize>,
    frames: VecDeque<DxgiPresentedFrame>,
    total: u64,
    backend: Option<SharedDxgiPresenter>,
    backend_error: Option<String>,
}

impl DxgiGraphicsState {
    pub(super) fn owns_resource(&self, resource: GraphicsHandle) -> bool {
        self.owned.contains_key(&resource)
    }

    pub(super) fn owns_queue(&self, queue: GraphicsHandle) -> bool {
        self.owned.values().any(|owner| *owner == queue)
    }

    pub(super) fn record_draws(&mut self, resource: GraphicsHandle, draw_count: usize) {
        self.draw_counts.insert(resource, draw_count);
    }
}

impl GraphicsContext {
    pub fn set_dxgi_present_backend<F>(&mut self, backend: F)
    where
        F: for<'a> Fn(DxgiPresentRequest<'a>) -> Result<Option<Vec<u8>>, GraphicsError>
            + Send
            + Sync
            + 'static,
    {
        self.dxgi.backend = Some(Arc::new(backend));
        self.dxgi.backend_error = None;
        self.backend_id = GraphicsBackendId::MetalNative;
    }

    pub fn dxgi_presented_frames(&self) -> &VecDeque<DxgiPresentedFrame> {
        &self.dxgi.frames
    }

    pub fn dxgi_total_presented_frames(&self) -> u64 {
        self.dxgi.total
    }

    pub(super) fn clear_dxgi_present_backend(&mut self) {
        self.dxgi.backend = None;
        self.dxgi.backend_error = None;
    }

    pub(crate) fn dxgi_validate_queue(&self, queue: GraphicsHandle) -> Result<(), GraphicsError> {
        let queue = self
            .queues
            .get(&queue)
            .ok_or(GraphicsError::InvalidQueueHandle)?;
        if queue.list_type != CommandListType::Direct || !self.devices.contains_key(&queue.device) {
            return Err(GraphicsError::InvalidDescriptor);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn dxgi_allocate_back_buffers(
        &mut self,
        queue: GraphicsHandle,
        width: u32,
        height: u32,
        count: u32,
        format: u32,
        replaced: &[GraphicsHandle],
        d3d11: bool,
    ) -> Result<Vec<GraphicsHandle>, GraphicsError> {
        self.dxgi_validate_queue(queue)?;
        let maximum = if d3d11 {
            MAX_D3D11_SWAPCHAIN_DIMENSION
        } else {
            MAX_TEXTURE_DIMENSION
        };
        if !(1..=maximum).contains(&width)
            || !(1..=maximum).contains(&height)
            || !(2..=3).contains(&count)
            || !matches!(
                format,
                DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM
            )
            || self.dxgi.owned.len() - replaced.len() + count as usize > MAX_DXGI_BACK_BUFFERS
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let retained_bytes = self
            .dxgi
            .owned
            .keys()
            .filter(|buffer| !replaced.contains(buffer))
            .try_fold(0usize, |bytes, buffer| {
                bytes.checked_add(self.resources.get(buffer)?.data.len())
            })
            .ok_or(GraphicsError::InvalidDescriptor)?;
        let requested_bytes = width as usize * height as usize * 4 * count as usize;
        if retained_bytes
            .checked_add(requested_bytes)
            .is_none_or(|bytes| bytes > MAX_DXGI_BACK_BUFFER_BYTES)
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let device = self.queues[&queue].device;
        let mut buffers = Vec::with_capacity(count as usize);
        for _ in 0..count {
            // The existing reference and native translated render paths share
            // a canonical RGBA8 resource representation for logical colors.
            let desc = ResourceDesc {
                dimension: ResourceDimension::Texture2D,
                width: u64::from(width),
                height,
                depth_or_array_size: 1,
                mip_levels: 1,
                format_rgba8: true,
            };
            // The path above checks the exact RGBA8 backing size and device.
            // D3D11 owns its larger resource profile independently of the
            // translated guest graphics texture limit.
            match self.create_committed_resource(device, desc, ResourceStates::RENDER_TARGET, None)
            {
                Ok(buffer) => buffers.push(buffer),
                Err(error) => {
                    for buffer in buffers {
                        self.resources.remove(&buffer);
                    }
                    return Err(error);
                }
            }
        }
        for buffer in &buffers {
            self.dxgi.owned.insert(*buffer, queue);
        }
        Ok(buffers)
    }

    pub(crate) fn dxgi_create_back_buffers(
        &mut self,
        queue: GraphicsHandle,
        width: u32,
        height: u32,
        count: u32,
        format: u32,
        d3d11: bool,
    ) -> Result<Vec<GraphicsHandle>, GraphicsError> {
        self.dxgi_allocate_back_buffers(queue, width, height, count, format, &[], d3d11)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dxgi_resize_back_buffers(
        &mut self,
        queue: GraphicsHandle,
        old: &[GraphicsHandle],
        width: u32,
        height: u32,
        count: u32,
        format: u32,
        d3d11: bool,
    ) -> Result<Vec<GraphicsHandle>, GraphicsError> {
        // A recorded list retains an indirect reference until it is destroyed.
        // Direct COM view references are represented by the live alias table.
        if !(2..=3).contains(&old.len())
            || old.iter().enumerate().any(|(index, buffer)| {
                self.dxgi.owned.get(buffer) != Some(&queue)
                    || !self.resources.contains_key(buffer)
                    || old[..index].contains(buffer)
                    || self.dxgi.aliases.values().any(|alias| alias == buffer)
                    || self.command_lists.values().any(|list| {
                        list.commands
                            .iter()
                            .any(|command| Self::command_references_resource(command, *buffer))
                    })
            })
        {
            return Err(GraphicsError::ResourceLifetimeViolation);
        }
        // Validate and allocate the replacement first. A failed resize leaves
        // all old resources and their contents intact.
        let buffers =
            self.dxgi_allocate_back_buffers(queue, width, height, count, format, old, d3d11)?;
        self.dxgi_destroy_back_buffers(queue, old, None);
        Ok(buffers)
    }

    pub(crate) fn dxgi_destroy_back_buffers(
        &mut self,
        queue: GraphicsHandle,
        buffers: &[GraphicsHandle],
        swapchain: Option<u64>,
    ) {
        for buffer in buffers {
            if self.dxgi.owned.get(buffer) == Some(&queue) {
                self.dxgi.aliases.retain(|_, alias| alias != buffer);
                self.dxgi.owned.remove(buffer);
                self.dxgi.draw_counts.remove(buffer);
                self.resources.remove(buffer);
            }
        }
        if let Some(swapchain) = swapchain
            && let Some(backend) = &self.dxgi.backend
        {
            match backend(DxgiPresentRequest::Release(swapchain)) {
                Ok(None) => {}
                Ok(Some(_)) => {
                    self.dxgi.backend_error =
                        Some("native presentation release returned pixels".into())
                }
                Err(error) => self.dxgi.backend_error = Some(error.to_string()),
            }
        }
    }

    pub(crate) fn dxgi_bind_surface_alias(
        &mut self,
        address: u64,
        buffer: GraphicsHandle,
    ) -> Result<(), GraphicsError> {
        if address == 0
            || !self.dxgi.owns_resource(buffer)
            || self.dxgi.aliases.contains_key(&address)
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        self.dxgi.aliases.insert(address, buffer);
        Ok(())
    }

    /// Write the canonical logical-RGBA8 contents of one swapchain back
    /// buffer. The D3D12 presentation bridge uses this at `Present` time:
    /// the guest renders into its byte-backed desktop-slice resource, and the
    /// completed pixels are copied here — converting BGRA8 guest output into
    /// the canonical RGBA8 store — before the existing presentation path
    /// validates, accounts and forwards the frame. Sizes must match the
    /// buffer exactly; mismatches are explicit errors, never truncation.
    pub(crate) fn dxgi_write_back_buffer(
        &mut self,
        buffer: GraphicsHandle,
        guest_pixels: &[u8],
        format: u32,
    ) -> Result<(), GraphicsError> {
        if !self.dxgi.owns_resource(buffer) {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let resource = self
            .resources
            .get_mut(&buffer)
            .ok_or(GraphicsError::InvalidDescriptor)?;
        if resource.data.len() != guest_pixels.len() {
            return Err(GraphicsError::InvalidDescriptor);
        }
        if format == DXGI_FORMAT_B8G8R8A8_UNORM {
            for (dst, src) in resource
                .data
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(guest_pixels.as_chunks::<4>().0.iter())
            {
                *dst = [src[2], src[1], src[0], src[3]];
            }
        } else {
            resource.data.copy_from_slice(guest_pixels);
        }
        Ok(())
    }

    pub(crate) fn dxgi_unbind_surface_alias(&mut self, address: u64) {
        self.dxgi.aliases.remove(&address);
    }

    /// Preserve the old synthetic resource handle and admit only live DXGI
    /// surface identities obtained through GetBuffer.
    pub(super) fn resolve_dxgi_buffer_handle(&self, handle: GraphicsHandle) -> GraphicsHandle {
        self.dxgi
            .aliases
            .get(&handle.to_u64())
            .copied()
            .unwrap_or(handle)
    }

    /// Replace the canonical pixels of a swapchain back buffer resolved
    /// from a live DXGI surface guest address. This is the Direct2D
    /// interop path: a sibling service rasterizes into a staging image
    /// and flushes the exact frame here; `Present` then picks it up like
    /// any rendered content. The write is bounded to the exact frame
    /// extent and refuses anything but an owned back buffer in a
    /// presentable state.
    /// Read-only extent query for a live DXGI surface guest address,
    /// resolving swapchain back-buffer aliases. Returns `None` for foreign
    /// or released surfaces.
    pub fn dxgi_surface_extent(&self, surface_address: u64) -> Option<(u32, u32)> {
        let buffer = self.dxgi.aliases.get(&surface_address).copied()?;
        let resource = self.resources.get(&buffer)?;
        Some((resource.desc.width as u32, resource.desc.height))
    }

    /// Read canonical RGBA8 pixels for a live surface alias.
    pub fn dxgi_read_surface_frame(&self, surface_address: u64) -> Result<Vec<u8>, GraphicsError> {
        let buffer = self
            .dxgi
            .aliases
            .get(&surface_address)
            .ok_or(GraphicsError::InvalidResourceHandle)?;
        let resource = self
            .resources
            .get(buffer)
            .ok_or(GraphicsError::InvalidResourceHandle)?;
        if !self.dxgi.owned.contains_key(buffer)
            || resource.texture_format != Some(TextureFormat::Rgba8Unorm)
            || !matches!(
                resource.state,
                ResourceStates::COMMON | ResourceStates::RENDER_TARGET
            )
        {
            return Err(GraphicsError::ResourceLifetimeViolation);
        }
        Ok(resource.data.clone())
    }

    pub fn dxgi_write_surface_frame(
        &mut self,
        surface_address: u64,
        pixels: &[u8],
    ) -> Result<(u32, u32), GraphicsError> {
        let buffer = self
            .dxgi
            .aliases
            .get(&surface_address)
            .copied()
            .ok_or(GraphicsError::InvalidResourceHandle)?;
        if !self.dxgi.owned.contains_key(&buffer) {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let resource = self
            .resources
            .get_mut(&buffer)
            .ok_or(GraphicsError::InvalidResourceHandle)?;
        if !matches!(
            resource.state,
            ResourceStates::COMMON | ResourceStates::RENDER_TARGET
        ) || resource.texture_format != Some(TextureFormat::Rgba8Unorm)
        {
            return Err(GraphicsError::ResourceLifetimeViolation);
        }
        if resource.data.len() != pixels.len() {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let extent = (resource.desc.width as u32, resource.desc.height);
        resource.data.copy_from_slice(pixels);
        Ok(extent)
    }

    pub(crate) fn dxgi_validate_present(
        &self,
        queue: GraphicsHandle,
        buffer: GraphicsHandle,
        format: u32,
    ) -> Result<(), GraphicsError> {
        self.dxgi_validate_queue(queue)?;
        if self.dxgi.owned.get(&buffer) != Some(&queue)
            || !matches!(
                format,
                DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM
            )
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let resource = self
            .resources
            .get(&buffer)
            .ok_or(GraphicsError::InvalidResourceHandle)?;
        if !matches!(
            resource.state,
            ResourceStates::COMMON | ResourceStates::RENDER_TARGET
        ) || resource.texture_format != Some(TextureFormat::Rgba8Unorm)
        {
            return Err(GraphicsError::ResourceLifetimeViolation);
        }
        if resource.data.len() != resource.desc.width as usize * resource.desc.height as usize * 4 {
            return Err(GraphicsError::InvalidDescriptor);
        }
        Ok(())
    }

    /// D3D11 exposes logical back buffer zero across physical flips. Rotate
    /// its live alias only after a successful presentation; dormant aliases
    /// are acquired against the new physical buffer by GetBuffer.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dxgi_present_with_rotation(
        &mut self,
        queue: GraphicsHandle,
        buffer: GraphicsHandle,
        swapchain: u64,
        sequence: u64,
        format: u32,
        rotation: Option<(u64, GraphicsHandle)>,
        update: DxgiPresentUpdate<'_>,
    ) -> Result<(), GraphicsError> {
        let rotation = rotation.filter(|(address, _)| self.dxgi.aliases.contains_key(address));
        if let Some((address, next)) = rotation
            && (self.dxgi.aliases.get(&address) != Some(&buffer)
                || self.dxgi.owned.get(&next) != Some(&queue))
        {
            return Err(GraphicsError::ResourceLifetimeViolation);
        }
        self.dxgi_present(queue, buffer, swapchain, sequence, format, update)?;
        if let Some((address, next)) = rotation {
            *self
                .dxgi
                .aliases
                .get_mut(&address)
                .expect("validated surface alias") = next;
        }
        Ok(())
    }

    fn dxgi_present(
        &mut self,
        queue: GraphicsHandle,
        buffer: GraphicsHandle,
        swapchain: u64,
        sequence: u64,
        format: u32,
        update: DxgiPresentUpdate<'_>,
    ) -> Result<(), GraphicsError> {
        self.dxgi_validate_present(queue, buffer, format)?;
        if sequence == 0 {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let resource = &self.resources[&buffer];
        let width = resource.desc.width as u32;
        let height = resource.desc.height;
        let pixels = match &update {
            DxgiPresentUpdate::Sequential {
                previous,
                partial: Some(partial),
            } => {
                let previous = previous
                    .as_ref()
                    .filter(|pixels| pixels.len() == resource.data.len())
                    .ok_or(GraphicsError::InvalidDescriptor)?;
                compose_partial_present(width as usize, &resource.data, previous, partial)
            }
            _ => resource.data.clone(),
        };
        let mut frame = DxgiPresentedFrame {
            swapchain,
            sequence,
            width,
            height,
            format,
            pixels,
            backend: self.backend_id,
        };
        self.apply_queue_waits(queue, self.backend_id)?;
        if self.backend_id == GraphicsBackendId::MetalNative {
            if let Some(error) = &self.dxgi.backend_error {
                return Err(GraphicsError::BackendError(error.clone()));
            }
            let backend = self
                .dxgi
                .backend
                .as_ref()
                .ok_or(GraphicsError::NativeMetalRequired)?;
            let pixels = backend(DxgiPresentRequest::Present(&frame))?.ok_or_else(|| {
                GraphicsError::BackendError(
                    "native presentation supplied no texture readback".into(),
                )
            })?;
            if pixels != frame.pixels {
                return Err(GraphicsError::BackendError(
                    "native presentation texture readback differs from the rendered image".into(),
                ));
            }
            frame.pixels = pixels;
        }
        let total = self
            .dxgi
            .total
            .checked_add(1)
            .ok_or(GraphicsError::InvalidDescriptor)?;
        let mut presentation = self
            .last_presentation
            .lock()
            .map_err(|_| GraphicsError::BackendError("presentation state poisoned".into()))?;
        presentation.width = width as usize;
        presentation.height = height as usize;
        presentation.pixels = frame.pixels.clone();
        presentation.frame_index = presentation.frame_index.saturating_add(1);
        presentation.draw_count = self.dxgi.draw_counts.get(&buffer).copied().unwrap_or(0);
        presentation.backend = Some(frame.backend);
        let mut captured_bytes: usize = self
            .dxgi
            .frames
            .iter()
            .map(|saved| saved.pixels.len())
            .sum();
        while self.dxgi.frames.len() >= MAX_DXGI_CAPTURED_FRAMES
            || captured_bytes + frame.pixels.len() > MAX_DXGI_CAPTURE_BYTES
        {
            let Some(oldest) = self.dxgi.frames.pop_front() else {
                break;
            };
            captured_bytes -= oldest.pixels.len();
        }
        // The sequential model preserves the coherent image in the presented
        // physical buffer, including copied scroll and unchanged pixels.
        if let DxgiPresentUpdate::Sequential { previous, .. } = update {
            self.resources
                .get_mut(&buffer)
                .expect("validated presentation resource")
                .data
                .copy_from_slice(&frame.pixels);
            *previous = Some(frame.pixels.clone());
        }
        self.dxgi.frames.push_back(frame);
        self.dxgi.total = total;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify_partial_present(mut graphics: GraphicsContext, backend: GraphicsBackendId) {
        let device = graphics.create_device().unwrap();
        let queue = graphics
            .create_command_queue(device, CommandListType::Direct)
            .unwrap();
        let buffers = graphics
            .dxgi_create_back_buffers(queue, 4, 2, 2, 28, false)
            .unwrap();
        let rgba = |values: [u8; 8]| -> Vec<u8> {
            values
                .into_iter()
                .flat_map(|value| [value, 0, 0, 255])
                .collect()
        };
        graphics.resources.get_mut(&buffers[0]).unwrap().data = rgba([1, 2, 3, 4, 5, 6, 7, 8]);
        graphics.resources.get_mut(&buffers[1]).unwrap().data =
            rgba([90, 91, 92, 93, 94, 95, 96, 97]);
        let mut previous = None;
        graphics
            .dxgi_present_with_rotation(
                queue,
                buffers[0],
                1,
                1,
                28,
                None,
                DxgiPresentUpdate::Sequential {
                    previous: &mut previous,
                    partial: None,
                },
            )
            .unwrap();
        let partial = DxgiPartialPresent {
            dirty: vec![[1, 0, 2, 1], [3, 1, 4, 2]],
            scroll: Some(([0, 0, 3, 1], [1, 1])),
        };
        graphics
            .dxgi_present_with_rotation(
                queue,
                buffers[1],
                1,
                2,
                28,
                None,
                DxgiPresentUpdate::Sequential {
                    previous: &mut previous,
                    partial: Some(&partial),
                },
            )
            .unwrap();
        // Scroll copies 6,7,8 into the first row, dirty overrides 7 and the
        // last pixel of the second row, while the remaining pixels persist.
        let expected = rgba([6, 91, 8, 4, 5, 6, 7, 97]);
        assert_eq!(graphics.dxgi_total_presented_frames(), 2);
        let captured = graphics.dxgi_presented_frames().back().unwrap();
        assert_eq!(captured.backend, backend);
        assert_eq!(captured.pixels, expected);
        assert_eq!(graphics.resources[&buffers[1]].data, expected);
        assert_eq!(previous.as_deref(), Some(expected.as_slice()));
        graphics.dxgi_destroy_back_buffers(queue, &buffers, Some(1));
    }

    #[test]
    fn partial_present_scrolls_previous_image_and_overlays_dirty_pixels() {
        verify_partial_present(GraphicsContext::new(), GraphicsBackendId::SoftwareReference);
    }

    #[cfg(feature = "gpu-tests")]
    #[test]
    fn partial_present_native_metal_captures_the_composed_image() {
        use xenora_metal::{NativeCompute, presentation::MetalGuestPresenter};

        let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
        let presenter = MetalGuestPresenter::new(gpu).expect("native guest presenter");
        let mut graphics = GraphicsContext::new();
        graphics.set_dxgi_present_backend(move |request| {
            match request {
                DxgiPresentRequest::Present(frame) => presenter
                    .present(frame.swapchain, frame.width, frame.height, &frame.pixels)
                    .map(Some),
                DxgiPresentRequest::Release(chain) => presenter.release(chain).map(|()| None),
            }
            .map_err(|error| GraphicsError::BackendError(error.to_string()))
        });
        verify_partial_present(graphics, GraphicsBackendId::MetalNative);
    }
}
