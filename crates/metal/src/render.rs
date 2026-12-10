// SPDX-License-Identifier: GPL-3.0-or-later

use std::ptr::{NonNull, copy_nonoverlapping};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{ProtocolType, sel};
use objc2_metal::{
    MTLAutoreleasedRenderPipelineReflection, MTLBinding, MTLBindingAccess, MTLBindingType,
    MTLBlendFactor, MTLBlendOperation, MTLBlitCommandEncoder, MTLBlitOption, MTLBuffer,
    MTLClearColor, MTLColorWriteMask, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
    MTLCompareFunction, MTLComputeCommandEncoder, MTLCullMode, MTLDataType,
    MTLDepthStencilDescriptor, MTLDepthStencilState, MTLDevice, MTLFunction, MTLGPUFamily,
    MTLIndexType, MTLLoadAction, MTLOrigin, MTLPipelineOption, MTLPixelFormat, MTLPrimitiveType,
    MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState, MTLResidencySet, MTLResource, MTLResourceOptions, MTLSamplerState,
    MTLScissorRect, MTLShaderValidation, MTLSharedEvent, MTLSize, MTLStencilDescriptor,
    MTLStencilOperation, MTLStorageMode, MTLStoreAction, MTLTexture, MTLTextureBinding,
    MTLTextureDescriptor, MTLTextureUsage, MTLTriangleFillMode, MTLViewport,
    MTLVisibilityResultMode, MTLWinding,
};

use xenora_ref::graphics::{
    RefColorFormat, RefCullMode, RefFillMode, RefPrimitiveTopology, RefRasterState,
};
use xenora_texture::{Bc1Subresource, Bc1Upload};

use super::{
    ComputeInput, MetalError, NativeCompute, check_command_status, compile_options,
    complete_command, find_function, validate_source,
};
use crate::cache_key::{AttachmentKey, BindingLayout, PipelineKey, ShaderIdentity, Specialization};
use crate::dxbc::{DXBC_ATTRIBUTE_BUFFER_START, NativeVertexLayout};

const MAX_PIXELS: usize = 4096;
/// Largest triangle-list vertex count a single geometry draw may submit.
const MAX_GEOMETRY_VERTICES: u32 = 65_535;
/// Largest Metal buffer index a geometry draw may bind.
const MAX_GEOMETRY_SLOT: u8 = 30;
const PIXEL_FORMAT: MTLPixelFormat = MTLPixelFormat::RGBA8Unorm;
/// The cache-key identifier of an RGBA8 attachment, as graphics passes use.
const RGBA8_FORMAT_ID: u16 = 1;

/// One vertex or constant buffer bound by its Metal buffer index.
///
/// The caller names the bytes for each slot explicitly. The renderer does not
/// interpret the bytes; the translated shader's declared ABI does.
#[derive(Clone, Copy, Debug)]
pub struct MetalBufferStream<'a> {
    pub slot: u8,
    pub bytes: &'a [u8],
}

// PHOENIX_V37_4_NATIVE_BINDINGS
/// Explicit shader-stage resource namespace. Texture and sampler slots are
/// separate, and the same slot number can legally be used in both stages.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum MetalResourceStage {
    Vertex,
    Fragment,
}

#[derive(Clone, Copy)]
pub struct MetalTextureBinding<'a> {
    pub stage: MetalResourceStage,
    pub slot: u8,
    pub texture: &'a crate::texture_pipeline::MetalRgba8Texture,
}
#[derive(Clone, Copy)]
pub struct MetalSamplerBinding<'a> {
    pub stage: MetalResourceStage,
    pub slot: u8,
    pub sampler: &'a crate::sampler::MetalSampler,
}

fn phoenix_v374_slots<I>(actual: I, expected: &[u8], label: &str) -> Result<(), MetalError>
where
    I: IntoIterator<Item = u8>,
{
    let mut actual: Vec<u8> = actual.into_iter().collect();
    actual.sort_unstable();
    if actual.iter().any(|&s| s > 31)
        || actual.windows(2).any(|p| p[0] == p[1])
        || actual != expected
    {
        return Err(MetalError::new(
            "multi-resource binding",
            format!("{label}: supplied {actual:?}, reflected {expected:?}"),
        ));
    }
    Ok(())
}

struct GeometryStreams<'a> {
    vertex: &'a [MetalBufferStream<'a>],
    constants: &'a [MetalBufferStream<'a>],
    vertex_count: u32,
}

/// A GPU timeline on the render device. Signal commands use the render
/// context's queue; queue waits use a separate Metal command queue.
pub struct MetalRenderFence {
    event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    signal_queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    wait_queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    state: Mutex<RenderFenceState>,
}

struct RenderFenceState {
    pending_signal: Option<EventCommand>,
    enqueued_value: u64,
    failed: bool,
}

struct EventCommand(Retained<ProtocolObject<dyn MTLCommandBuffer>>);

// SAFETY: As with the compute submission table, committed Metal command
// buffers move between threads under exclusive access. We only query status
// and release the retained command under the pending-signal mutex.
unsafe impl Send for EventCommand {}

impl MetalRenderFence {
    /// Schedule an update after already-committed work on the render queue.
    /// At most one signal per fence remains in flight.
    pub fn signal(&self, value: u64) -> Result<u64, MetalError> {
        autoreleasepool(|_| {
            let mut state = self.state()?;
            if value < state.enqueued_value || value == u64::MAX {
                return Err(MetalError::new(
                    "render fence signal",
                    "reserved or decreasing value",
                ));
            }
            if let Some(previous) = state.pending_signal.as_ref() {
                Self::finish(previous, Duration::from_secs(1))?;
            }
            let command = Self::event_command(&self.signal_queue)?;
            command
                .0
                .encodeSignalEvent_value((*self.event).as_ref(), value);
            command.0.commit();
            state.pending_signal = Some(command);
            state.enqueued_value = value;
            Ok(self.event.signaledValue())
        })
    }

    /// Read the completed shared-event value and surface a failed command.
    pub fn completed_value(&self) -> Result<u64, MetalError> {
        autoreleasepool(|_| {
            let mut state = self.state()?;
            Self::retire_signal(&mut state)?;
            Ok(self.event.signaledValue())
        })
    }

    /// Wait on the host without enqueueing any GPU work.
    pub fn host_wait(&self, value: u64, timeout: Duration) -> Result<u64, MetalError> {
        let completed = self.completed_value()?;
        if completed < value {
            // Round down: a sub-millisecond budget is a poll.
            let millis = u64::try_from(timeout.min(Duration::from_secs(1)).as_millis()).unwrap();
            if millis != 0 {
                self.event.waitUntilSignaledValue_timeoutMS(value, millis);
            }
        }
        self.completed_value()
    }

    /// Encode a wait on another Metal queue once a producer has been
    /// committed. The wait value is a signal the producer scheduled with
    /// [`Self::signal`]. A value that was never enqueued is refused rather
    /// than treated as complete, because the event will not reach it on its
    /// own.
    pub fn queue_wait(&self, value: u64, timeout: Duration) -> Result<u64, MetalError> {
        autoreleasepool(|_| {
            let mut state = self.state()?;
            Self::retire_signal(&mut state)?;
            if value > state.enqueued_value {
                return Err(MetalError::new(
                    "render fence",
                    "producer value has not been enqueued",
                ));
            }
            // An already-reached value is complete even with a zero budget.
            let completed = self.event.signaledValue();
            if completed >= value {
                return Ok(completed);
            }
            if timeout.is_zero() {
                return Err(MetalError::new(
                    "render fence",
                    "queue wait budget exhausted",
                ));
            }
            let command = Self::event_command(&self.wait_queue)?;
            command
                .0
                .encodeWaitForEvent_value((*self.event).as_ref(), value);
            command.0.commit();
            if let Err(error) = Self::finish(&command, timeout.min(Duration::from_secs(1))) {
                // Retire this fence permanently and release the wait buffer
                // even if the producer failed. The sentinel is never returned
                // by completed_value, and no dependent draw is submitted.
                state.failed = true;
                self.event.setSignaledValue(u64::MAX);
                return Err(error);
            }
            Self::retire_signal(&mut state)?;
            Ok(self.event.signaledValue())
        })
    }

    fn state(&self) -> Result<std::sync::MutexGuard<'_, RenderFenceState>, MetalError> {
        let state = self
            .state
            .lock()
            .map_err(|_| MetalError::new("render fence", "state poisoned"))?;
        if state.failed {
            return Err(MetalError::new(
                "render fence",
                "previous queue wait failed",
            ));
        }
        Ok(state)
    }

    fn retire_signal(state: &mut RenderFenceState) -> Result<(), MetalError> {
        if let Some(command) = state.pending_signal.as_ref() {
            let status = command.0.status();
            if super::is_terminal(status) {
                check_command_status(&command.0, status)?;
                state.pending_signal = None;
            }
        }
        Ok(())
    }

    fn event_command(
        queue: &ProtocolObject<dyn MTLCommandQueue>,
    ) -> Result<EventCommand, MetalError> {
        queue
            .commandBuffer()
            .map(EventCommand)
            .ok_or_else(|| MetalError::new("render fence commandBuffer", "allocation failed"))
    }

    fn finish(command: &EventCommand, timeout: Duration) -> Result<(), MetalError> {
        let started = Instant::now();
        loop {
            let status = command.0.status();
            if super::is_terminal(status) {
                return check_command_status(&command.0, status);
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(MetalError::new(
                    "render fence",
                    "event command deadline exceeded",
                ));
            }
            std::thread::sleep(remaining.min(Duration::from_micros(250)));
        }
    }
}

impl NativeCompute {
    /// Create a shared event on this context's Metal device.
    pub fn new_render_fence(&self, initial_value: u64) -> Result<MetalRenderFence, MetalError> {
        if initial_value == u64::MAX {
            return Err(MetalError::new("render fence", "reserved initial value"));
        }
        autoreleasepool(|_| {
            let event = self
                .device
                .newSharedEvent()
                .ok_or_else(|| MetalError::new("newSharedEvent", "render fence unavailable"))?;
            let wait_queue = self.device.newCommandQueue().ok_or_else(|| {
                MetalError::new("newCommandQueue", "render fence wait queue unavailable")
            })?;
            event.setSignaledValue(initial_value);
            Ok(MetalRenderFence {
                event,
                signal_queue: self.queue.clone(),
                wait_queue,
                state: Mutex::new(RenderFenceState {
                    pending_signal: None,
                    enqueued_value: initial_value,
                    failed: false,
                }),
            })
        })
    }

    /// Draw one triangle with trusted MSL into a cleared RGBA8Unorm target.
    ///
    /// The entries are ordered vertex, then fragment. Vertex slot zero holds
    /// three clip-space float4 positions. Vertex slot one holds three float4
    /// RGBA colors. The stages must restrict accesses to these inputs and
    /// the single color output. Use only trusted MSL in a process with a wall
    /// deadline. The returned bytes are tightly packed in top-to-bottom rows.
    ///
    /// # Errors
    ///
    /// Returns an error for non-finite inputs, invalid source or extent, or
    /// Metal compilation, setup or completion failure.
    pub fn render_rgba8(
        &self,
        source: &str,
        entries: [&str; 2],
        vertices: &[[f32; 4]; 3],
        colors: &[[f32; 4]; 3],
        [width, height]: [usize; 2],
        clear: [u8; 4],
    ) -> Result<Vec<u8>, MetalError> {
        self.render_rgba8_sampled(
            source,
            entries,
            vertices,
            colors,
            [width, height],
            clear,
            None,
        )
    }

    /// Draw one offscreen triangle and return readback and GPU command time in seconds.
    /// Timing is absent if Metal supplies no usable command timestamps.
    pub fn render_rgba8_profiled(
        &self,
        source: &str,
        entries: [&str; 2],
        vertices: &[[f32; 4]; 3],
        colors: &[[f32; 4]; 3],
        extent: [usize; 2],
        clear: [u8; 4],
    ) -> Result<(Vec<u8>, Option<f64>), MetalError> {
        self.render_rgba8_internal(
            source, entries, vertices, colors, extent, clear, None, None, 1, None,
        )
        .map(|(mut pixels, gpu_time)| (pixels.remove(0), gpu_time))
    }

    /// Draw one triangle with trusted MSL and optional bound sampled texture into a cleared RGBA8Unorm target.
    ///
    /// When `sampled` is provided, the texture is bound to fragment texture slot 0 and
    /// the sampler to fragment sampler slot 0.
    ///
    /// # Errors
    ///
    /// Returns an error for non-finite inputs, invalid source or extent, or
    /// Metal compilation, setup or completion failure.
    #[allow(clippy::too_many_arguments)]
    pub fn render_rgba8_sampled(
        &self,
        source: &str,
        entries: [&str; 2],
        vertices: &[[f32; 4]; 3],
        colors: &[[f32; 4]; 3],
        [width, height]: [usize; 2],
        clear: [u8; 4],
        sampled: Option<(
            &crate::texture_pipeline::MetalRgba8Texture,
            &crate::sampler::MetalSampler,
        )>,
    ) -> Result<Vec<u8>, MetalError> {
        self.render_rgba8_internal(
            source,
            entries,
            vertices,
            colors,
            [width, height],
            clear,
            sampled.map(|(texture, sampler)| (texture.raw(), sampler)),
            None,
            1,
            None,
        )
        .map(|(mut pixels, _)| pixels.remove(0))
    }

    /// Draw using a live placement texture without a staging copy. The owning
    /// heap's residency set is attached to this draw before encoding begins.
    #[allow(clippy::too_many_arguments)]
    pub fn render_rgba8_sampled_heap(
        &self,
        source: &str,
        entries: [&str; 2],
        vertices: &[[f32; 4]; 3],
        colors: &[[f32; 4]; 3],
        extent: [usize; 2],
        clear: [u8; 4],
        texture: &crate::HeapTexture,
        sampler: &crate::MetalSampler,
    ) -> Result<Vec<u8>, MetalError> {
        let binding = texture.sample_on(self.device())?;
        if !std::ptr::eq(Retained::as_ptr(&sampler.raw().device()), self.device()) {
            return Err(MetalError::new(
                "device mismatch",
                "sampler belongs to a different Metal device",
            ));
        }
        self.render_rgba8_internal(
            source,
            entries,
            vertices,
            colors,
            extent,
            clear,
            Some((binding.texture, sampler)),
            Some(&binding.residency),
            1,
            None,
        )
        .map(|(mut pixels, _)| pixels.remove(0))
    }

    /// As [`Self::render_rgba8_sampled`], with level 0 of a BC1 upload bound
    /// natively as a `BC1_RGBA` texture to fragment texture slot 0 and the
    /// sampler to fragment sampler slot 0.
    ///
    /// # Errors
    ///
    /// As [`Self::render_rgba8_sampled`], and for an invalid BC1 level.
    #[allow(clippy::too_many_arguments)]
    pub fn render_rgba8_sampled_bc1(
        &self,
        source: &str,
        entries: [&str; 2],
        vertices: &[[f32; 4]; 3],
        colors: &[[f32; 4]; 3],
        extent: [usize; 2],
        clear: [u8; 4],
        texture: &Bc1Upload<'_>,
        sampler: &crate::sampler::MetalSampler,
    ) -> Result<Vec<u8>, MetalError> {
        let level = texture
            .subresource(0, 0)
            .map_err(|error| MetalError::new("texture subresource", format!("{error:?}")))?;
        self.validate_bc_extent(level.width, level.height, "BC1")?;
        let bc1 = self.new_bc1_texture(&level)?;
        self.render_rgba8_internal(
            source,
            entries,
            vertices,
            colors,
            extent,
            clear,
            Some((&bc1, sampler)),
            None,
            1,
            None,
        )
        .map(|(mut pixels, _)| pixels.remove(0))
    }

    /// Draw one triangle into one through four contiguous RGBA8 color
    /// attachments and return each tightly packed readback in attachment order.
    /// The shader and vertex-input contract is the same as
    /// [`Self::render_rgba8`]; only the number of enabled color targets differs.
    ///
    /// # Errors
    ///
    /// As [`Self::render_rgba8`], plus an error when `target_count` is outside
    /// the bounded 1..=4 range.
    #[allow(clippy::too_many_arguments)]
    pub fn render_rgba8_mrt(
        &self,
        source: &str,
        entries: [&str; 2],
        vertices: &[[f32; 4]; 3],
        colors: &[[f32; 4]; 3],
        extent: [usize; 2],
        clear: [u8; 4],
        target_count: usize,
    ) -> Result<Vec<Vec<u8>>, MetalError> {
        self.render_rgba8_internal(
            source,
            entries,
            vertices,
            colors,
            extent,
            clear,
            None,
            None,
            target_count,
            None,
        )
        .map(|(pixels, _)| pixels)
    }

    /// Draw a triangle list with the caller's explicit buffer bindings into a
    /// cleared RGBA8Unorm target.
    ///
    /// Vertex buffers are bound at their named vertex buffer indices and
    /// constant buffers at their named indices in both the vertex and fragment
    /// stages. Every bound stream must be a non-empty multiple of four bytes,
    /// every slot must be unique across both sets and at most 30, and the
    /// vertex count must be a nonzero multiple of three. The shader's used
    /// bindings are checked against these slots before encoding, so a shader
    /// that reads an unbound buffer is rejected instead of being given
    /// undefined data.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid binding, count or extent, or for Metal
    /// compilation, setup or completion failure.
    #[allow(clippy::too_many_arguments)]
    pub fn render_geometry_rgba8(
        &self,
        source: &str,
        entries: [&str; 2],
        vertex_buffers: &[MetalBufferStream<'_>],
        constant_buffers: &[MetalBufferStream<'_>],
        vertex_count: u32,
        [width, height]: [usize; 2],
        clear: [u8; 4],
        sampled: Option<(
            &crate::texture_pipeline::MetalRgba8Texture,
            &crate::sampler::MetalSampler,
        )>,
    ) -> Result<Vec<u8>, MetalError> {
        validate_geometry_streams(vertex_buffers, constant_buffers)?;
        if vertex_count == 0 || vertex_count > MAX_GEOMETRY_VERTICES || vertex_count % 3 != 0 {
            return Err(MetalError::new(
                "geometry draw",
                "expected a nonzero triangle-list vertex count",
            ));
        }
        let streams = GeometryStreams {
            vertex: vertex_buffers,
            constants: constant_buffers,
            vertex_count,
        };
        self.render_rgba8_internal(
            source,
            entries,
            &[[0.0; 4]; 3],
            &[[0.0; 4]; 3],
            [width, height],
            clear,
            sampled.map(|(texture, sampler)| (texture.raw(), sampler)),
            None,
            1,
            Some(&streams),
        )
        .map(|(mut pixels, _)| pixels.remove(0))
    }

    /// Upload one caller buffer as a shared Metal buffer of whole words.
    fn new_stream_buffer(
        &self,
        bytes: &[u8],
    ) -> Result<Retained<ProtocolObject<dyn MTLBuffer>>, MetalError> {
        let words: Vec<u32> = bytes
            .chunks_exact(4)
            .map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
            .collect();
        self.new_buffer(&words)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_rgba8_internal(
        &self,
        source: &str,
        entries: [&str; 2],
        vertices: &[[f32; 4]; 3],
        colors: &[[f32; 4]; 3],
        [width, height]: [usize; 2],
        clear: [u8; 4],
        sampled: Option<(
            &ProtocolObject<dyn MTLTexture>,
            &crate::sampler::MetalSampler,
        )>,
        residency: Option<&ProtocolObject<dyn MTLResidencySet>>,
        target_count: usize,
        geometry: Option<&GeometryStreams<'_>>,
    ) -> Result<(Vec<Vec<u8>>, Option<f64>), MetalError> {
        let pixels = width
            .checked_mul(height)
            .filter(|&count| (1..=MAX_PIXELS).contains(&count))
            .ok_or_else(|| MetalError::new("render bounds", "expected 1..=4096 pixels"))?;
        if !(1..=4).contains(&target_count) {
            return Err(MetalError::new(
                "render bounds",
                "expected 1..=4 contiguous color targets",
            ));
        }
        validate_source(source, &entries)?;
        if geometry.is_none()
            && vertices
                .iter()
                .chain(colors)
                .flatten()
                .any(|value| !value.is_finite())
        {
            return Err(MetalError::new(
                "render input",
                "expected finite vertex data",
            ));
        }

        autoreleasepool(|_| {
            let key = rgba8_pipeline_key(source, entries, target_count, sampled.is_some())?;
            let system_bindings = TranslatedSystemBindings::declared(source)?;
            system_bindings.validate_available(u8::from(sampled.is_some()), false)?;
            let build = || {
                let options = compile_options()?;
                let library = self.compile_library(source, &options)?;
                let vertex = find_function(&library, entries[0])?;
                let fragment = find_function(&library, entries[1])?;
                let descriptor = MTLRenderPipelineDescriptor::new();
                descriptor.setVertexFunction(Some(&vertex));
                descriptor.setFragmentFunction(Some(&fragment));
                for index in 0..target_count {
                    // SAFETY: target_count is bounded at four contiguous slots.
                    unsafe {
                        descriptor
                            .colorAttachments()
                            .objectAtIndexedSubscript(index)
                    }
                    .setPixelFormat(PIXEL_FORMAT);
                }
                // The key says whether a texture and sampler are bound, so a
                // cached pipeline has passed this check for the same bindings.
                let mut reflection: Option<Retained<MTLAutoreleasedRenderPipelineReflection>> =
                    None;
                let pipeline = self
                    .device
                    .newRenderPipelineStateWithDescriptor_options_reflection_error(
                        &descriptor,
                        MTLPipelineOption::BindingInfo,
                        Some(&mut reflection),
                    )
                    .map_err(|error| {
                        MetalError::new(
                            "newRenderPipelineStateWithDescriptor",
                            error.localizedDescription().to_string(),
                        )
                    })?;
                let reflection = reflection.ok_or_else(|| {
                    MetalError::new(
                        "newRenderPipelineStateWithDescriptor",
                        "pipeline reflection was unavailable",
                    )
                })?;
                match geometry {
                    Some(streams) => validate_geometry_render_bindings(
                        &reflection,
                        streams.vertex,
                        streams.constants,
                        sampled.is_some(),
                    )?,
                    None => validate_sampled_render_bindings(
                        &reflection,
                        sampled.is_some(),
                        system_bindings,
                    )?,
                }
                verify_render_validation(&pipeline)?;
                Ok(pipeline)
            };
            let pipeline = self.cached_render_pipeline(key, source, entries, build)?;
            let lod_bias = system_bindings
                .lod_bias
                .then(|| self.new_buffer(&[0; 4]))
                .transpose()?;
            let sampling_fault = system_bindings
                .sampling_fault
                .then(|| self.new_buffer(&[0]))
                .transpose()?;
            let gather = if system_bindings.gather_sampler_mask & 1 != 0 {
                let (_, sampler) = sampled
                    .ok_or_else(|| MetalError::new("translated gather", "missing sampler 0"))?;
                Some(gather_sampler(self.device(), sampler)?)
            } else {
                None
            };
            // SAFETY: The nonzero dimensions are bounded by MAX_PIXELS, and
            // RGBA8Unorm is a renderable format on the selected Apple family.
            let texture_descriptor = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    PIXEL_FORMAT,
                    width,
                    height,
                    false,
                )
            };
            texture_descriptor.setStorageMode(MTLStorageMode::Shared);
            texture_descriptor.setUsage(MTLTextureUsage::RenderTarget);
            let textures = (0..target_count)
                .map(|_| {
                    self.device
                        .newTextureWithDescriptor(&texture_descriptor)
                        .ok_or_else(|| {
                            MetalError::new(
                                "newTextureWithDescriptor",
                                "render target allocation failed",
                            )
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let pass = MTLRenderPassDescriptor::renderPassDescriptor();
            let [red, green, blue, alpha] = clear.map(|value| f64::from(value) / 255.0);
            for (index, texture) in textures.iter().enumerate() {
                // SAFETY: target_count is bounded at four contiguous slots.
                let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(index) };
                attachment.setTexture(Some(texture));
                attachment.setLoadAction(MTLLoadAction::Clear);
                attachment.setClearColor(MTLClearColor {
                    red,
                    green,
                    blue,
                    alpha,
                });
                attachment.setStoreAction(MTLStoreAction::Store);
            }

            let mut fixed_buffers = None;
            if geometry.is_none() {
                let positions = self.new_buffer(
                    vertices
                        .map(|vertex| vertex.map(f32::to_bits))
                        .as_flattened(),
                )?;
                let colors =
                    self.new_buffer(colors.map(|color| color.map(f32::to_bits)).as_flattened())?;
                fixed_buffers = Some((positions, colors));
            }
            let mut geometry_vertex = Vec::new();
            let mut geometry_constants = Vec::new();
            if let Some(streams) = geometry {
                for stream in streams.vertex {
                    geometry_vertex.push((stream.slot, self.new_stream_buffer(stream.bytes)?));
                }
                for stream in streams.constants {
                    geometry_constants.push((stream.slot, self.new_stream_buffer(stream.bytes)?));
                }
            }
            let command = self.queue.commandBuffer().ok_or_else(|| {
                MetalError::new("commandBuffer", "render command buffer creation failed")
            })?;
            if let Some(set) = residency {
                if !command.respondsToSelector(sel!(useResidencySet:)) {
                    return Err(MetalError::new(
                        MetalError::RESIDENCY_UNAVAILABLE,
                        "MTLCommandBuffer lacks useResidencySet:",
                    ));
                }
                command.useResidencySet(set);
            }
            let encoder = command
                .renderCommandEncoderWithDescriptor(&pass)
                .ok_or_else(|| {
                    MetalError::new(
                        "renderCommandEncoderWithDescriptor",
                        "render encoder creation failed",
                    )
                })?;
            encoder.setRenderPipelineState(&pipeline);
            encoder.setViewport(MTLViewport {
                originX: 0.0,
                originY: 0.0,
                width: width as f64,
                height: height as f64,
                znear: 0.0,
                zfar: 1.0,
            });
            // SAFETY: Every buffer is allocated by this device, and the caller
            // validated that each bound stream is a non-empty multiple of four
            // bytes. A fixed draw always supplies three float4 records, and a
            // geometry draw binds only the slots the caller named.
            unsafe {
                if let Some((positions, colors)) = &fixed_buffers {
                    encoder.setVertexBuffer_offset_atIndex(Some(positions), 0, 0);
                    encoder.setVertexBuffer_offset_atIndex(Some(colors), 0, 1);
                }
                for (slot, buffer) in &geometry_vertex {
                    encoder.setVertexBuffer_offset_atIndex(Some(buffer), 0, usize::from(*slot));
                }
                for (slot, buffer) in &geometry_constants {
                    encoder.setVertexBuffer_offset_atIndex(Some(buffer), 0, usize::from(*slot));
                    encoder.setFragmentBuffer_offset_atIndex(Some(buffer), 0, usize::from(*slot));
                }
                if let Some((tex, samp)) = sampled {
                    encoder.setFragmentTexture_atIndex(Some(tex), 0);
                    encoder.setFragmentSamplerState_atIndex(Some(samp.raw()), 0);
                }
                if let Some(gather) = &gather {
                    encoder.setFragmentSamplerState_atIndex(Some(gather.raw()), 4);
                }
                if let Some(lod_bias) = &lod_bias {
                    encoder.setFragmentBuffer_offset_atIndex(Some(lod_bias), 0, 4);
                }
                if let Some(sampling_fault) = &sampling_fault {
                    encoder.setFragmentBuffer_offset_atIndex(Some(sampling_fault), 0, 5);
                }
                encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
                let vertex_count = geometry.map(|streams| streams.vertex_count).unwrap_or(3);
                encoder.drawPrimitives_vertexStart_vertexCount(
                    MTLPrimitiveType::Triangle,
                    0,
                    usize::try_from(vertex_count).unwrap_or(3),
                );
            }
            encoder.endEncoding();
            complete_command(&command)?;
            check_sampling_fault(sampling_fault.as_deref())?;

            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width,
                    height,
                    depth: 1,
                },
            };
            let mut output = Vec::with_capacity(target_count);
            for texture in &textures {
                let mut target = vec![0; pixels * 4];
                // SAFETY: GPU writes have completed, and the initialized output
                // allocation fits the entire shared texture with tightly packed rows.
                unsafe {
                    texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                        NonNull::from(target.as_mut_slice()).cast(),
                        width * 4,
                        region,
                        0,
                    );
                }
                output.push(target);
            }
            let gpu_start = command.GPUStartTime();
            let gpu_seconds = command.GPUEndTime() - gpu_start;
            let gpu_time = (gpu_start > 0.0 && gpu_seconds.is_finite() && gpu_seconds > 0.0)
                .then_some(gpu_seconds);
            Ok((output, gpu_time))
        })
    }
}

#[derive(Clone, Copy, Default)]
struct TranslatedSystemBindings {
    lod_bias: bool,
    sampling_fault: bool,
    gather_sampler_mask: u8,
    texture_mask: u8,
    sampler_mask: u8,
    instances: bool,
}

impl TranslatedSystemBindings {
    /// The compiler emits these exact declarations. Metal reflection can
    /// omit real bindings after driver pipeline reuse, so it must not be
    /// the authority for which declared resources need to be populated.
    fn declared(source: &str) -> Result<Self, MetalError> {
        let invalid = || {
            MetalError::new(
                "translated binding contract",
                "invalid reserved system binding declaration",
            )
        };
        let lod_bias = source.contains("constant float* xenora_lod_bias [[buffer(4)]]");
        let sampling_fault =
            source.contains("device atomic_uint* xenora_sampling_fault [[buffer(5)]]");
        if (source.contains("xenora_lod_bias")
            && !lod_bias
            && !source.contains("constant float* xenora_lod_bias [[buffer(7)]]"))
            || (source.contains("xenora_sampling_fault")
                && !sampling_fault
                && !source.contains("device atomic_uint* xenora_sampling_fault [[buffer(8)]]"))
        {
            return Err(invalid());
        }
        let mut declared = Self {
            lod_bias,
            sampling_fault,
            instances: source.contains("device const float4* instances [[buffer(6)]]"),
            ..Self::default()
        };
        for slot in 0..4 {
            let gather_name = format!("xenora_gather_sampler{slot}");
            let gather_declaration = format!("sampler {gather_name} [[sampler({})]]", slot + 4);
            if source.contains(&gather_declaration) {
                declared.gather_sampler_mask |= 1 << slot;
            } else if source.contains(&gather_name) {
                return Err(invalid());
            }
            if [
                "texture2d<float, access::sample>",
                "texture2d_array<float, access::sample>",
                "texturecube<float, access::sample>",
                "depth2d<float>",
                "depth2d_array<float>",
                "depthcube<float>",
            ]
            .iter()
            .any(|kind| source.contains(&format!("{kind} tex{slot} [[texture({slot})]]")))
            {
                declared.texture_mask |= 1 << slot;
            }
            if source.contains(&format!("sampler samp{slot} [[sampler({slot})]]")) {
                declared.sampler_mask |= 1 << slot;
            }
        }
        // Reject any other reserved gather name, including an unsupported
        // logical slot, rather than letting an omitted reflection hide it.
        for (offset, name) in source.match_indices("xenora_gather_sampler") {
            let suffix = &source[offset + name.len()..];
            let slot = suffix.as_bytes().first().copied();
            if !matches!(slot, Some(b'0'..=b'3'))
                || suffix
                    .as_bytes()
                    .get(1)
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            {
                return Err(invalid());
            }
        }
        Ok(declared)
    }

    fn validate_available(self, sampled_mask: u8, instances: bool) -> Result<(), MetalError> {
        let required = self.texture_mask | self.sampler_mask | self.gather_sampler_mask;
        if required & !sampled_mask != 0
            || (self.sampling_fault || self.lod_bias) && sampled_mask == 0
            || self.instances && !instances
        {
            return Err(MetalError::new(
                "translated binding contract",
                "missing declared sampled resource or instance stream",
            ));
        }
        Ok(())
    }

    /// Always validate reflected reserved bindings, even if Metal reports
    /// them unused. Ordinary bindings retain their existing reflection rules.
    fn validate_reserved(self, binding: &ProtocolObject<dyn MTLBinding>) -> Option<bool> {
        let slot = binding.index();
        let name = binding.name().to_string();
        let kind = binding.r#type();
        let read_only = binding.access() == MTLBindingAccess::ReadOnly;
        if name == "xenora_lod_bias" || kind == MTLBindingType::Buffer && slot == 4 {
            return Some(
                self.lod_bias
                    && name == "xenora_lod_bias"
                    && kind == MTLBindingType::Buffer
                    && slot == 4
                    && read_only,
            );
        }
        if name == "xenora_sampling_fault" || kind == MTLBindingType::Buffer && slot == 5 {
            return Some(
                self.sampling_fault
                    && name == "xenora_sampling_fault"
                    && kind == MTLBindingType::Buffer
                    && slot == 5
                    && binding.access() == MTLBindingAccess::ReadWrite,
            );
        }
        if name.starts_with("xenora_gather_sampler")
            || kind == MTLBindingType::Sampler && (4..8).contains(&slot)
        {
            return Some(
                kind == MTLBindingType::Sampler
                    && (4..8).contains(&slot)
                    && read_only
                    && name == format!("xenora_gather_sampler{}", slot - 4)
                    && self.gather_sampler_mask & (1 << (slot - 4)) != 0,
            );
        }
        None
    }
}

fn check_sampling_fault(fault: Option<&ProtocolObject<dyn MTLBuffer>>) -> Result<(), MetalError> {
    if let Some(fault) = fault {
        // SAFETY: the shared buffer holds exactly one initialized u32, and
        // this helper is called only after GPU completion.
        let flags = unsafe { fault.contents().cast::<u32>().as_ptr().read() };
        if flags != 0 {
            return Err(MetalError::new(
                "translated image sample domain",
                "a fragment used invalid texture coordinates, LOD or gradients",
            ));
        }
    }
    Ok(())
}

/// Validate the caller's explicit buffer sets before any GPU work.
///
/// An empty stream cannot satisfy a declared constant buffer and is rejected
/// rather than bound as a zero-length allocation. Slot collisions are rejected
/// because the vertex stage shares one buffer index space between vertex and
/// constant buffers.
fn validate_geometry_streams(
    vertex: &[MetalBufferStream<'_>],
    constants: &[MetalBufferStream<'_>],
) -> Result<(), MetalError> {
    let mut slots = Vec::new();
    for stream in vertex.iter().chain(constants) {
        if stream.slot > MAX_GEOMETRY_SLOT {
            return Err(MetalError::new(
                "geometry binding",
                format!("buffer slot {} exceeds the supported range", stream.slot),
            ));
        }
        if stream.bytes.is_empty() || stream.bytes.len() % 4 != 0 {
            return Err(MetalError::new(
                "geometry binding",
                format!(
                    "buffer slot {} holds {} bytes; expected a nonzero multiple of four",
                    stream.slot,
                    stream.bytes.len()
                ),
            ));
        }
        if slots.contains(&stream.slot) {
            return Err(MetalError::new(
                "geometry binding",
                format!("buffer slot {} is bound twice", stream.slot),
            ));
        }
        slots.push(stream.slot);
    }
    Ok(())
}

/// Validate an explicit-ABI draw against the pipeline reflection.
///
/// Every used vertex binding must be a buffer the caller bound in either the
/// vertex or constant set. Every used fragment binding must be a constant
/// buffer, or the single sampled texture/sampler pair when it was supplied.
fn validate_geometry_render_bindings(
    reflection: &MTLAutoreleasedRenderPipelineReflection,
    vertex: &[MetalBufferStream<'_>],
    constants: &[MetalBufferStream<'_>],
    sampled: bool,
) -> Result<(), MetalError> {
    let bound = |bindings: &[MetalBufferStream<'_>], index| {
        bindings
            .iter()
            .any(|stream| usize::from(stream.slot) == index)
    };
    let vertex_bindings = reflection.vertexBindings();
    for index in 0..vertex_bindings.count() {
        let binding = vertex_bindings.objectAtIndex(index);
        if !binding.isUsed() {
            continue;
        }
        let slot = binding.index();
        if binding.r#type() != MTLBindingType::Buffer
            || !(bound(vertex, slot) || bound(constants, slot))
        {
            return Err(MetalError::new(
                "validate render reflection",
                format!("vertex buffer {slot} is not bound by the caller"),
            ));
        }
    }
    let fragment_bindings = reflection.fragmentBindings();
    for index in 0..fragment_bindings.count() {
        let binding = fragment_bindings.objectAtIndex(index);
        if !binding.isUsed() {
            continue;
        }
        let slot = binding.index();
        let supported = match binding.r#type() {
            MTLBindingType::Buffer => bound(constants, slot),
            MTLBindingType::Texture | MTLBindingType::Sampler => sampled && slot == 0,
            _ => false,
        };
        if !supported {
            return Err(MetalError::new(
                "validate render reflection",
                format!("fragment binding {slot} is not bound by the caller"),
            ));
        }
    }
    Ok(())
}

fn gather_sampler(
    device: &ProtocolObject<dyn MTLDevice>,
    sampler: &crate::sampler::MetalSampler,
) -> Result<crate::sampler::MetalSampler, MetalError> {
    crate::sampler::MetalSampler::new(
        device,
        xenora_texture::SamplerDesc {
            min_lod: 0.0,
            max_lod: 0.0,
            mip_filter: xenora_texture::FilterMode::Nearest,
            explicit_mip: None,
            ..*sampler.desc()
        },
    )
}

/// Validate the fixed binding contract of the bounded textured render
/// primitive against the shader reflection emitted by Metal. Vertex buffer 0
/// is positions and vertex buffer 1 is colors; fragment texture/sampler 0 are
/// available only when the caller bound them. Any other used resource is
/// rejected before encoding instead of relying on Metal validation to fault
/// or silently dropping the mismatch.
fn validate_sampled_render_bindings(
    reflection: &MTLAutoreleasedRenderPipelineReflection,
    sampled: bool,
    system_bindings: TranslatedSystemBindings,
) -> Result<(), MetalError> {
    validate_render_vertex_bindings(&reflection.vertexBindings())?;
    validate_render_fragment_bindings(&reflection.fragmentBindings(), sampled, system_bindings)
}

fn validate_render_vertex_bindings(
    bindings: &objc2_foundation::NSArray<ProtocolObject<dyn MTLBinding>>,
) -> Result<(), MetalError> {
    for index in 0..bindings.count() {
        let binding = bindings.objectAtIndex(index);
        if !binding.isUsed() {
            continue;
        }
        if binding.r#type() != MTLBindingType::Buffer || binding.index() > 1 {
            return Err(MetalError::new(
                "validate render reflection",
                format!(
                    "vertex binding {} is outside the position/color buffer contract",
                    binding.index()
                ),
            ));
        }
    }
    Ok(())
}

fn validate_render_fragment_bindings(
    bindings: &objc2_foundation::NSArray<ProtocolObject<dyn MTLBinding>>,
    sampled: bool,
    system_bindings: TranslatedSystemBindings,
) -> Result<(), MetalError> {
    for index in 0..bindings.count() {
        let binding = bindings.objectAtIndex(index);
        let slot = binding.index();
        let supported = if let Some(supported) = system_bindings.validate_reserved(&binding) {
            supported
        } else if !binding.isUsed() {
            continue;
        } else {
            match binding.r#type() {
                MTLBindingType::Texture | MTLBindingType::Sampler => sampled && slot == 0,
                _ => false,
            }
        };
        if !supported {
            return Err(MetalError::new(
                "validate render reflection",
                format!("fragment binding {slot} is outside the bound texture/sampler contract"),
            ));
        }
    }
    Ok(())
}

pub(crate) fn verify_render_validation(
    pipeline: &ProtocolObject<dyn MTLRenderPipelineState>,
) -> Result<(), MetalError> {
    if std::env::var("MTL_SHADER_VALIDATION").as_deref() != Ok("1") {
        return Ok(());
    }
    if !pipeline.respondsToSelector(sel!(shaderValidation)) {
        return Err(MetalError::new(
            "shaderValidation",
            "the runtime lacks the render pipeline state query",
        ));
    }
    // SAFETY: The selector exists and the newly created pipeline is private
    // to this thread. Its non-atomic property is read before encoding.
    if unsafe { pipeline.shaderValidation() } != MTLShaderValidation::Enabled {
        return Err(MetalError::new(
            "shaderValidation",
            "shader validation requested but inactive for the render pipeline",
        ));
    }
    Ok(())
}

const DEPTH_FORMAT: MTLPixelFormat = MTLPixelFormat::Depth32Float;
const MAX_DEPTH_DRAWS: usize = 16;

const DEPTH_SOURCE: &str = r"
#include <metal_stdlib>
using namespace metal;

vertex float4 depth_vertex(uint id [[vertex_id]],
                           const device float4 *positions [[buffer(0)]]) {
    return positions[id];
}

fragment float4 depth_flat(constant float4 &color [[buffer(0)]]) {
    return color;
}

fragment float4 depth_textured(float4 position [[position]],
                               texture2d<float> image [[texture(0)]],
                               constant float2 &extent [[buffer(0)]]) {
    constexpr sampler nearest(coord::normalized, filter::nearest, address::clamp_to_edge);
    return image.sample(nearest, position.xy / extent);
}
";

const DEPTH_READBACK: &str = r"
#include <metal_stdlib>
using namespace metal;
kernel void read_depth(depth2d<float, access::read> depth [[texture(0)]],
                       device uint *output [[buffer(1)]],
                       uint index [[thread_position_in_grid]]) {
    uint width = depth.get_width();
    output[index] = as_type<uint>(depth.read(uint2(index % width, index / width)));
}
";

/// Comparison of a fragment's depth against the stored depth; it passes when
/// `fragment <compare> stored` holds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DepthCompare {
    Never,
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    Always,
}

impl DepthCompare {
    pub(crate) fn metal(self) -> MTLCompareFunction {
        match self {
            Self::Never => MTLCompareFunction::Never,
            Self::Less => MTLCompareFunction::Less,
            Self::Equal => MTLCompareFunction::Equal,
            Self::LessEqual => MTLCompareFunction::LessEqual,
            Self::Greater => MTLCompareFunction::Greater,
            Self::NotEqual => MTLCompareFunction::NotEqual,
            Self::GreaterEqual => MTLCompareFunction::GreaterEqual,
            Self::Always => MTLCompareFunction::Always,
        }
    }
}

/// Depth test and write enable of one draw.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DepthState {
    pub compare: DepthCompare,
    pub write: bool,
}

impl DepthState {
    /// No depth test and no depth write: the only state allowed without a
    /// depth attachment.
    pub const DISABLED: Self = Self {
        compare: DepthCompare::Always,
        write: false,
    };
}

/// Colour source of one depth-pass draw.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DepthFill {
    /// A constant RGBA8 colour.
    Flat([u8; 4]),
    /// The pass's BC1 texture, sampled with nearest filtering at the pixel centre.
    Bc1Texture,
}

/// One triangle of a depth pass: three clip-space positions, colour and depth state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthDraw {
    pub positions: [[f32; 4]; 3],
    pub fill: DepthFill,
    pub depth: DepthState,
}

/// An offscreen pass of up to 16 triangles drawn in order into a cleared
/// RGBA8Unorm target with viewport depth range 0..1.
///
/// With `clear_depth`, the pass has a `Depth32Float` attachment cleared to that
/// value and stored after the pass. Without it, the pass has no depth
/// attachment and every draw must use [`DepthState::DISABLED`].
#[derive(Clone, Copy, Debug)]
pub struct DepthPass<'a> {
    pub extent: [usize; 2],
    pub clear_color: [u8; 4],
    pub clear_depth: Option<f32>,
    pub draws: &'a [DepthDraw],
    /// A validated BC1 upload whose base level of layer 0 is uploaded to a
    /// native `BC1_RGBA` texture as the original blocks, without CPU decoding.
    pub texture: Option<&'a Bc1Upload<'a>>,
}

/// Colour bytes, tightly packed top-to-bottom, and the stored depth values
/// when the pass has a depth attachment.
#[derive(Clone, Debug, PartialEq)]
pub struct DepthOutput {
    pub color: Vec<u8>,
    pub depth: Option<Vec<f32>>,
}

impl NativeCompute {
    /// Draw a depth-tested offscreen pass and read back colour and depth.
    ///
    /// Each draw sets its own depth state before drawing, so depth compare,
    /// clear and write enable act exactly as the pass describes. The stored
    /// depth is read back by a compute kernel that returns each value as
    /// the texture read gives it, without numeric conversion.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid extent, too many draws, non-finite
    /// positions, a depth state without depth attachment, a non-finite clear
    /// depth or one outside 0..=1, a textured draw without texture, unavailable
    /// BC compression (operation `supportsBCTextureCompression`), or Metal
    /// setup or execution failure.
    pub fn render_depth(&self, pass: &DepthPass<'_>) -> Result<DepthOutput, MetalError> {
        let [width, height] = pass.extent;
        let pixels = width
            .checked_mul(height)
            .filter(|&count| (1..=MAX_PIXELS).contains(&count))
            .ok_or_else(|| MetalError::new("render bounds", "expected 1..=4096 pixels"))?;
        validate_depth_pass(pass)?;
        let bc1 = pass
            .texture
            .map(|upload| {
                let level = upload.subresource(0, 0).map_err(|error| {
                    MetalError::new("texture subresource", format!("{error:?}"))
                })?;
                self.validate_bc_extent(level.width, level.height, "BC1")?;
                self.new_bc1_texture(&level)
            })
            .transpose()?;

        autoreleasepool(|_| {
            let depth_format = if pass.clear_depth.is_some() {
                DEPTH_FORMAT
            } else {
                MTLPixelFormat::Invalid
            };
            let flat = self.depth_pipeline("depth_flat", false, depth_format)?;
            let textured = self.depth_pipeline("depth_textured", true, depth_format)?;
            let color = self.new_target(
                PIXEL_FORMAT,
                width,
                height,
                MTLStorageMode::Shared,
                MTLTextureUsage::RenderTarget,
            )?;
            let pass_descriptor = MTLRenderPassDescriptor::renderPassDescriptor();
            // SAFETY: Slot zero is the only color attachment for this pass.
            let attachment = unsafe {
                pass_descriptor
                    .colorAttachments()
                    .objectAtIndexedSubscript(0)
            };
            attachment.setTexture(Some(&color));
            attachment.setLoadAction(MTLLoadAction::Clear);
            let [red, green, blue, alpha] = pass.clear_color.map(|value| f64::from(value) / 255.0);
            attachment.setClearColor(MTLClearColor {
                red,
                green,
                blue,
                alpha,
            });
            attachment.setStoreAction(MTLStoreAction::Store);
            let depth = pass
                .clear_depth
                .map(|clear| {
                    let texture = self.new_target(
                        DEPTH_FORMAT,
                        width,
                        height,
                        MTLStorageMode::Private,
                        MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
                    )?;
                    let depth_attachment = pass_descriptor.depthAttachment();
                    depth_attachment.setTexture(Some(&texture));
                    depth_attachment.setLoadAction(MTLLoadAction::Clear);
                    depth_attachment.setClearDepth(f64::from(clear));
                    depth_attachment.setStoreAction(MTLStoreAction::Store);
                    Ok::<_, MetalError>(texture)
                })
                .transpose()?;

            // A pass without draws still clears and stores both attachments.
            let words: Vec<u32> = pass
                .draws
                .iter()
                .flat_map(|draw| draw.positions.as_flattened())
                .map(|value| value.to_bits())
                .collect();
            let positions = (!words.is_empty())
                .then(|| self.new_buffer(&words))
                .transpose()?;
            // Everything fallible is resolved before encoding starts, so an
            // error never leaves an encoder without endEncoding.
            let states = pass
                .draws
                .iter()
                .map(|draw| {
                    depth
                        .as_ref()
                        .map(|_| self.depth_state(draw.depth))
                        .transpose()
                })
                .collect::<Result<Vec<_>, _>>()?;
            let command = self.queue.commandBuffer().ok_or_else(|| {
                MetalError::new("commandBuffer", "render command buffer creation failed")
            })?;
            let encoder = command
                .renderCommandEncoderWithDescriptor(&pass_descriptor)
                .ok_or_else(|| {
                    MetalError::new(
                        "renderCommandEncoderWithDescriptor",
                        "render encoder creation failed",
                    )
                })?;
            encoder.setViewport(MTLViewport {
                originX: 0.0,
                originY: 0.0,
                width: width as f64,
                height: height as f64,
                znear: 0.0,
                zfar: 1.0,
            });
            let extent = [width as f32, height as f32];
            for (index, (draw, state)) in pass.draws.iter().zip(&states).enumerate() {
                if let Some(state) = state {
                    encoder.setDepthStencilState(Some(state));
                }
                // SAFETY: The position buffer holds three float4s per draw and
                // the vertex stage reads only this draw's three. Fragment
                // constants are copied by Metal and match the declared types.
                // The texture, when bound, is a live BC1 texture of this device.
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(positions.as_deref(), index * 48, 0);
                    match draw.fill {
                        DepthFill::Flat(rgba) => {
                            encoder.setRenderPipelineState(&flat);
                            let rgba = rgba.map(|value| f32::from(value) / 255.0);
                            encoder.setFragmentBytes_length_atIndex(
                                NonNull::from(&rgba).cast(),
                                size_of_val(&rgba),
                                0,
                            );
                        }
                        DepthFill::Bc1Texture => {
                            encoder.setRenderPipelineState(&textured);
                            encoder.setFragmentTexture_atIndex(bc1.as_deref(), 0);
                            encoder.setFragmentBytes_length_atIndex(
                                NonNull::from(&extent).cast(),
                                size_of_val(&extent),
                                0,
                            );
                        }
                    }
                    encoder.drawPrimitives_vertexStart_vertexCount(
                        MTLPrimitiveType::Triangle,
                        0,
                        3,
                    );
                }
            }
            encoder.endEncoding();
            complete_command(&command)?;

            let mut output = vec![0; pixels * 4];
            // SAFETY: GPU writes have completed, and the initialized output
            // allocation fits the entire shared texture with tightly packed rows.
            unsafe {
                color.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(output.as_mut_slice()).cast(),
                    width * 4,
                    whole(width, height),
                    0,
                );
            }
            let depth = depth
                .map(|texture| {
                    self.run(
                        DEPTH_READBACK,
                        "read_depth",
                        ComputeInput::Texture(&texture, pixels),
                    )
                    .map(|profile| profile.output.into_iter().map(f32::from_bits).collect())
                })
                .transpose()?;
            Ok(DepthOutput {
                color: output,
                depth,
            })
        })
    }

    /// The cached pipeline of one fragment stage of [`DEPTH_SOURCE`].
    fn depth_pipeline(
        &self,
        entry: &str,
        textured: bool,
        depth_format: MTLPixelFormat,
    ) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, MetalError> {
        let key = fixture_pipeline_key(entry, textured, depth_format == DEPTH_FORMAT, 0)?;
        self.cached_render_pipeline(key, DEPTH_SOURCE, ["depth_vertex", entry], || {
            let descriptor = self.fixture_descriptor(entry)?;
            descriptor.setDepthAttachmentPixelFormat(depth_format);
            self.build_fixture_pipeline(&descriptor)
        })
    }

    /// A descriptor drawing [`DEPTH_SOURCE`] into one RGBA8 attachment.
    fn fixture_descriptor(
        &self,
        entry: &str,
    ) -> Result<Retained<MTLRenderPipelineDescriptor>, MetalError> {
        let options = compile_options()?;
        let library = self.compile_library(DEPTH_SOURCE, &options)?;
        let vertex = find_function(&library, "depth_vertex")?;
        let fragment = find_function(&library, entry)?;
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setVertexFunction(Some(&vertex));
        descriptor.setFragmentFunction(Some(&fragment));
        // SAFETY: Slot zero is the only color attachment for this pipeline.
        unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) }
            .setPixelFormat(PIXEL_FORMAT);
        Ok(descriptor)
    }

    fn build_fixture_pipeline(
        &self,
        descriptor: &MTLRenderPipelineDescriptor,
    ) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, MetalError> {
        let pipeline = self
            .device
            .newRenderPipelineStateWithDescriptor_error(descriptor)
            .map_err(|error| {
                MetalError::new(
                    "newRenderPipelineStateWithDescriptor",
                    error.localizedDescription().to_string(),
                )
            })?;
        verify_render_validation(&pipeline)?;
        Ok(pipeline)
    }

    fn depth_state(
        &self,
        state: DepthState,
    ) -> Result<Retained<ProtocolObject<dyn MTLDepthStencilState>>, MetalError> {
        let descriptor = MTLDepthStencilDescriptor::new();
        descriptor.setDepthCompareFunction(state.compare.metal());
        descriptor.setDepthWriteEnabled(state.write);
        self.device
            .newDepthStencilStateWithDescriptor(&descriptor)
            .ok_or_else(|| {
                MetalError::new(
                    "newDepthStencilStateWithDescriptor",
                    "depth state creation failed",
                )
            })
    }

    fn new_target(
        &self,
        format: MTLPixelFormat,
        width: usize,
        height: usize,
        storage: MTLStorageMode,
        usage: MTLTextureUsage,
    ) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MetalError> {
        // SAFETY: Callers validate nonzero target dimensions and require the
        // device's supported render-target formats before allocation.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, width, height, false,
            )
        };
        descriptor.setStorageMode(storage);
        descriptor.setUsage(usage);
        self.device
            .newTextureWithDescriptor(&descriptor)
            .ok_or_else(|| {
                MetalError::new(
                    "newTextureWithDescriptor",
                    "render target allocation failed",
                )
            })
    }

    fn new_bc1_texture(
        &self,
        level: &Bc1Subresource<'_>,
    ) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MetalError> {
        let texture = self.new_target(
            MTLPixelFormat::BC1_RGBA,
            level.width,
            level.height,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
        )?;
        // Apple documents a zero stride for a single compressed block row.
        let bytes_per_row = if level.height <= 4 {
            0
        } else {
            level.row_pitch
        };
        // SAFETY: The region spans the whole level. The level comes only from
        // `Bc1Upload::subresource`, whose layout validation guarantees that the
        // bytes hold every block row, including partial edge blocks, at this
        // block-aligned stride.
        unsafe {
            texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                whole(level.width, level.height),
                0,
                NonNull::from(level.bytes).cast(),
                bytes_per_row,
            );
        }
        Ok(texture)
    }
}

const MAX_INDEXED_VERTICES: usize = 1024;
const MAX_INDICES: usize = 4096;

/// An index buffer of 16- or 32-bit unsigned indices.
#[derive(Clone, Copy, Debug)]
pub enum IndexBuffer<'a> {
    U16(&'a [u16]),
    U32(&'a [u32]),
}

impl IndexBuffer<'_> {
    fn len(self) -> usize {
        match self {
            Self::U16(indices) => indices.len(),
            Self::U32(indices) => indices.len(),
        }
    }

    fn index(self, position: usize) -> u32 {
        match self {
            Self::U16(indices) => u32::from(indices[position]),
            Self::U32(indices) => indices[position],
        }
    }

    fn restart(self) -> u32 {
        match self {
            Self::U16(_) => u32::from(u16::MAX),
            Self::U32(_) => u32::MAX,
        }
    }

    fn size(self) -> usize {
        match self {
            Self::U16(_) => 2,
            Self::U32(_) => 4,
        }
    }

    /// The indices packed into little-endian words, the last one zero-padded.
    fn words(self) -> Vec<u32> {
        match self {
            Self::U16(indices) => indices
                .chunks(2)
                .map(|pair| {
                    u32::from(pair[0]) | pair.get(1).map_or(0, |&high| u32::from(high) << 16)
                })
                .collect(),
            Self::U32(indices) => indices.to_vec(),
        }
    }
}

/// One indexed triangle-list draw: `index_count` indices from `start_index`,
/// each fetching vertex `index + base_vertex`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndexedDraw {
    pub start_index: usize,
    pub index_count: usize,
    pub base_vertex: i32,
    pub fill: DepthFill,
}

/// An offscreen pass of up to 16 indexed draws, in order, into a cleared
/// RGBA8Unorm target without depth attachment.
#[derive(Clone, Copy, Debug)]
pub struct IndexedPass<'a> {
    pub extent: [usize; 2],
    pub clear_color: [u8; 4],
    /// Up to 1024 clip-space float4 positions.
    pub vertices: &'a [[f32; 4]],
    /// Up to 4096 indices shared by every draw.
    pub indices: IndexBuffer<'a>,
    pub draws: &'a [IndexedDraw],
    /// As [`DepthPass::texture`], for [`DepthFill::Bc1Texture`] draws.
    pub texture: Option<&'a Bc1Upload<'a>>,
}

impl NativeCompute {
    /// Draw an indexed offscreen pass and read back its colour.
    ///
    /// Each draw is one native `drawIndexedPrimitives` call on the pass's
    /// index buffer with the draw's start offset and signed base vertex, so
    /// Metal itself fetches the vertices. Every fetched vertex is checked
    /// against the vertex buffer first: out-of-range fetches and raw
    /// primitive-restart values are rejected, never left to the GPU. Base vertex needs no capability query: the
    /// Apple family 7 that [`NativeCompute::new`] requires supports it.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid extent, too many draws, vertices or
    /// indices, non-finite positions, an index count that is zero or not a
    /// multiple of 3, an index range past the buffer, a primitive-restart
    /// index, a fetched vertex outside the vertex buffer, a textured draw without texture, unavailable BC
    /// compression (operation `supportsBCTextureCompression`), or Metal setup
    /// or execution failure.
    pub fn render_indexed(&self, pass: &IndexedPass<'_>) -> Result<Vec<u8>, MetalError> {
        let [width, height] = pass.extent;
        let pixels = width
            .checked_mul(height)
            .filter(|&count| (1..=MAX_PIXELS).contains(&count))
            .ok_or_else(|| MetalError::new("render bounds", "expected 1..=4096 pixels"))?;
        validate_indexed_pass(pass)?;
        let bc1 = pass
            .texture
            .map(|upload| {
                let level = upload.subresource(0, 0).map_err(|error| {
                    MetalError::new("texture subresource", format!("{error:?}"))
                })?;
                self.validate_bc_extent(level.width, level.height, "BC1")?;
                self.new_bc1_texture(&level)
            })
            .transpose()?;

        autoreleasepool(|_| {
            let flat = self.depth_pipeline("depth_flat", false, MTLPixelFormat::Invalid)?;
            let textured = self.depth_pipeline("depth_textured", true, MTLPixelFormat::Invalid)?;
            let color = self.new_target(
                PIXEL_FORMAT,
                width,
                height,
                MTLStorageMode::Shared,
                MTLTextureUsage::RenderTarget,
            )?;
            let pass_descriptor = MTLRenderPassDescriptor::renderPassDescriptor();
            // SAFETY: Slot zero is the only color attachment for this pass.
            let attachment = unsafe {
                pass_descriptor
                    .colorAttachments()
                    .objectAtIndexedSubscript(0)
            };
            attachment.setTexture(Some(&color));
            attachment.setLoadAction(MTLLoadAction::Clear);
            let [red, green, blue, alpha] = pass.clear_color.map(|value| f64::from(value) / 255.0);
            attachment.setClearColor(MTLClearColor {
                red,
                green,
                blue,
                alpha,
            });
            attachment.setStoreAction(MTLStoreAction::Store);
            let positions: Vec<u32> = pass
                .vertices
                .as_flattened()
                .iter()
                .map(|value| value.to_bits())
                .collect();
            let positions = self.new_buffer(&positions)?;
            let indices = self.new_buffer(&pass.indices.words())?;
            let index_type = match pass.indices {
                IndexBuffer::U16(_) => MTLIndexType::UInt16,
                IndexBuffer::U32(_) => MTLIndexType::UInt32,
            };
            let command = self.queue.commandBuffer().ok_or_else(|| {
                MetalError::new("commandBuffer", "render command buffer creation failed")
            })?;
            let encoder = command
                .renderCommandEncoderWithDescriptor(&pass_descriptor)
                .ok_or_else(|| {
                    MetalError::new(
                        "renderCommandEncoderWithDescriptor",
                        "render encoder creation failed",
                    )
                })?;
            encoder.setViewport(MTLViewport {
                originX: 0.0,
                originY: 0.0,
                width: width as f64,
                height: height as f64,
                znear: 0.0,
                zfar: 1.0,
            });
            let extent = [width as f32, height as f32];
            for draw in pass.draws {
                // SAFETY: Validation proved that every index the draw reads lies
                // inside the index buffer, that the offset is a multiple of the
                // index size, and that every `index + base_vertex` names a float4
                // of the position buffer, the only memory the vertex stage reads.
                // Fragment constants are copied by Metal and match the declared
                // types. The texture, when bound, is a live BC1 texture of this
                // device; both buffers outlive the command.
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(Some(&positions), 0, 0);
                    match draw.fill {
                        DepthFill::Flat(rgba) => {
                            encoder.setRenderPipelineState(&flat);
                            let rgba = rgba.map(|value| f32::from(value) / 255.0);
                            encoder.setFragmentBytes_length_atIndex(
                                NonNull::from(&rgba).cast(),
                                size_of_val(&rgba),
                                0,
                            );
                        }
                        DepthFill::Bc1Texture => {
                            encoder.setRenderPipelineState(&textured);
                            encoder.setFragmentTexture_atIndex(bc1.as_deref(), 0);
                            encoder.setFragmentBytes_length_atIndex(
                                NonNull::from(&extent).cast(),
                                size_of_val(&extent),
                                0,
                            );
                        }
                    }
                    encoder.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount_baseVertex_baseInstance(
                        MTLPrimitiveType::Triangle,
                        draw.index_count,
                        index_type,
                        &indices,
                        draw.start_index * pass.indices.size(),
                        1,
                        draw.base_vertex as isize,
                        0,
                    );
                }
            }
            encoder.endEncoding();
            complete_command(&command)?;

            let mut output = vec![0; pixels * 4];
            // SAFETY: GPU writes have completed, and the initialized output
            // allocation fits the entire shared texture with tightly packed rows.
            unsafe {
                color.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(output.as_mut_slice()).cast(),
                    width * 4,
                    whole(width, height),
                    0,
                );
            }
            Ok(output)
        })
    }
}

fn validate_indexed_pass(pass: &IndexedPass<'_>) -> Result<(), MetalError> {
    let invalid = |reason: String| Err(MetalError::new("indexed pass", reason));
    if pass.draws.len() > MAX_DEPTH_DRAWS {
        return invalid("expected at most 16 draws".to_owned());
    }
    if !(1..=MAX_INDEXED_VERTICES).contains(&pass.vertices.len())
        || !(1..=MAX_INDICES).contains(&pass.indices.len())
    {
        return invalid("expected 1..=1024 vertices and 1..=4096 indices".to_owned());
    }
    if pass
        .vertices
        .as_flattened()
        .iter()
        .any(|value| !value.is_finite())
    {
        return Err(MetalError::new(
            "render input",
            "expected finite vertex data",
        ));
    }
    for (number, draw) in pass.draws.iter().enumerate() {
        if draw.index_count == 0 || !draw.index_count.is_multiple_of(3) {
            return invalid(format!(
                "draw {number}: index count must be a nonzero multiple of 3"
            ));
        }
        let end = draw
            .start_index
            .checked_add(draw.index_count)
            .filter(|&end| end <= pass.indices.len())
            .ok_or_else(|| {
                MetalError::new(
                    "indexed pass",
                    format!("draw {number}: index range past the index buffer"),
                )
            })?;
        for position in draw.start_index..end {
            let index = pass.indices.index(position);
            // Metal documents 0xFFFF / 0xFFFFFFFF as the primitive-restart value
            // of indexed draws without defining it for triangle lists, so the
            // raw value is rejected whatever the base vertex.
            if index == pass.indices.restart() {
                return invalid(format!(
                    "draw {number}: index {position} is the primitive-restart value"
                ));
            }
            let vertex = i64::from(index) + i64::from(draw.base_vertex);
            if !(0..pass.vertices.len() as i64).contains(&vertex) {
                return invalid(format!(
                    "draw {number}: index {position} fetches vertex {vertex} outside the vertex buffer"
                ));
            }
        }
        if draw.fill == DepthFill::Bc1Texture && pass.texture.is_none() {
            return invalid("textured draw without texture".to_owned());
        }
    }
    Ok(())
}

fn validate_depth_pass(pass: &DepthPass<'_>) -> Result<(), MetalError> {
    if pass.draws.len() > MAX_DEPTH_DRAWS {
        return Err(MetalError::new("depth pass", "expected at most 16 draws"));
    }
    if pass
        .draws
        .iter()
        .flat_map(|draw| draw.positions.as_flattened())
        .any(|value| !value.is_finite())
    {
        return Err(MetalError::new(
            "render input",
            "expected finite vertex data",
        ));
    }
    if let Some(clear) = pass.clear_depth
        && !(0.0..=1.0).contains(&clear)
    {
        return Err(MetalError::new(
            "depth pass",
            "expected a clear depth in 0..=1",
        ));
    }
    if pass.clear_depth.is_none()
        && pass
            .draws
            .iter()
            .any(|draw| draw.depth != DepthState::DISABLED)
    {
        return Err(MetalError::new(
            "depth pass",
            "a depth test or write needs a depth attachment",
        ));
    }
    if pass.texture.is_none()
        && pass
            .draws
            .iter()
            .any(|draw| draw.fill == DepthFill::Bc1Texture)
    {
        return Err(MetalError::new(
            "depth pass",
            "textured draw without texture",
        ));
    }
    Ok(())
}

/// Largest width of one translated indexed scene.
pub const MAX_TRANSLATED_SCENE_WIDTH: usize = 1920;
/// Largest height of one translated indexed scene.
pub const MAX_TRANSLATED_SCENE_HEIGHT: usize = 1080;
/// Largest bytes in one logical translated constant buffer.
pub const MAX_TRANSLATED_CONSTANT_BUFFER_BYTES: usize = 4096;

const TRANSLATED_SCENE_DEPTH_READBACK: &str = r"
#include <metal_stdlib>
using namespace metal;
kernel void read_depth(depth2d<float, access::read> depth [[texture(0)]],
                       device uint *output [[buffer(1)]],
                       constant uint2 &domain [[buffer(2)]],
                       uint index [[thread_position_in_grid]]) {
    uint width = depth.get_width();
    for (uint pixel = index; pixel < domain.x; pixel += domain.y) {
        output[pixel] = as_type<uint>(depth.read(uint2(pixel % width, pixel / width)));
    }
}
";

/// One logical constant buffer used by a translated RDNA2 graphics pipeline.
/// `slot` is the logical `b0`-`b3` slot. The vertex stage maps it to Metal
/// buffer slots 2 through 5 because slots 0 and 1 carry positions and vertex
/// attributes; the fragment stage maps it to Metal buffer slots 0 through 3.
#[derive(Clone, Copy, Debug)]
pub struct TranslatedConstantBuffer<'a> {
    pub slot: u8,
    pub bytes: &'a [u8],
}

/// Depth state of a translated indexed scene. The depth attachment is
/// `Depth32Float`, cleared to `clear` before the single indexed draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranslatedDepth {
    pub clear: f32,
    pub compare: DepthCompare,
    pub write: bool,
}

/// A native texture view and sampler bound at matching fragment slots.
pub struct TranslatedSampledTexture<'a> {
    pub slot: u8,
    pub texture: &'a ProtocolObject<dyn MTLTexture>,
    pub sampler: &'a crate::sampler::MetalSampler,
    pub lod_bias: f32,
}

/// A complete indexed triangle-list draw through MSL generated by
/// `xenora_shader::compile_graphics`. Metal performs the indexed fetch in one
/// draw, so all instances share one persistent depth attachment in API order.
pub struct TranslatedIndexedScene<'a> {
    pub source: &'a str,
    /// Vertex then fragment entry names.
    pub entries: [&'a str; 2],
    pub extent: [usize; 2],
    pub clear_color: [u8; 4],
    /// Clip-space input positions, float4 per vertex, bound at vertex buffer 0.
    pub positions: &'a [[f32; 4]],
    /// Vertex attributes (texture coordinates in the translated ABI), float4
    /// per vertex, bound at vertex buffer 1.
    pub attributes: &'a [[f32; 4]],
    pub indices: IndexBuffer<'a>,
    pub start_index: usize,
    pub index_count: usize,
    pub base_vertex: i32,
    pub instance_count: usize,
    pub start_instance_location: usize,
    /// Optional float4 stream indexed by the absolute Metal instance_id.
    pub instances: Option<&'a [[f32; 4]]>,
    pub sampled_textures: &'a [TranslatedSampledTexture<'a>],
    /// RGBA8 sampled texture and sampler for fragment texture/sampler slot 0.
    pub texture: Option<(
        &'a crate::texture_pipeline::MetalRgba8Texture,
        &'a crate::sampler::MetalSampler,
    )>,
    pub vertex_constants: &'a [TranslatedConstantBuffer<'a>],
    pub fragment_constants: &'a [TranslatedConstantBuffer<'a>],
    /// When present, a depth attachment and its test/write state.
    pub depth: Option<TranslatedDepth>,
}

/// Exact tightly packed color bytes and stored depth values.
#[derive(Clone, Debug, PartialEq)]
pub struct TranslatedIndexedOutput {
    pub color: Vec<u8>,
    pub depth: Option<Vec<f32>>,
}

/// Initial contents of a translated attachment, either a uniform clear or
/// exactly one tightly packed image from the previous draw.
#[derive(Clone, Copy, Debug)]
pub enum TranslatedLoad<'a, C, T> {
    Clear(C),
    Load(&'a [T]),
}

/// One RGBA8 target with independent blend and channel-write state.
#[derive(Clone, Copy, Debug)]
pub struct TranslatedColorAttachment<'a> {
    pub load: TranslatedLoad<'a, [u8; 4], u8>,
    pub blend: Option<BlendState>,
    pub write_mask: ColorWriteMask,
}

#[derive(Clone, Copy, Debug)]
pub struct TranslatedDepthAttachment<'a> {
    pub load: TranslatedLoad<'a, f32, f32>,
    pub compare: DepthCompare,
    pub write: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TranslatedStencilOperation {
    Keep,
    Zero,
    Replace,
    IncrementClamp,
    DecrementClamp,
    Invert,
    IncrementWrap,
    DecrementWrap,
}

impl TranslatedStencilOperation {
    fn metal(self) -> MTLStencilOperation {
        match self {
            Self::Keep => MTLStencilOperation::Keep,
            Self::Zero => MTLStencilOperation::Zero,
            Self::Replace => MTLStencilOperation::Replace,
            Self::IncrementClamp => MTLStencilOperation::IncrementClamp,
            Self::DecrementClamp => MTLStencilOperation::DecrementClamp,
            Self::Invert => MTLStencilOperation::Invert,
            Self::IncrementWrap => MTLStencilOperation::IncrementWrap,
            Self::DecrementWrap => MTLStencilOperation::DecrementWrap,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TranslatedStencilFace {
    pub compare: DepthCompare,
    pub fail: TranslatedStencilOperation,
    pub depth_fail: TranslatedStencilOperation,
    pub pass: TranslatedStencilOperation,
}

#[derive(Clone, Copy, Debug)]
pub struct TranslatedStencilAttachment<'a> {
    pub load: TranslatedLoad<'a, u8, u8>,
    pub front: TranslatedStencilFace,
    pub back: TranslatedStencilFace,
    pub reference: u8,
    pub read_mask: u8,
    pub write_mask: u8,
}

/// One translated indexed draw with explicit attachment state. The legacy
/// scene supplies geometry, shaders, and bindings; its clear and depth fields
/// are superseded by these attachments. Shader metadata comes from the
/// trusted translated compiler, with constant extents in unrounded bytes.
pub struct TranslatedIndexedPass<'a> {
    pub scene: &'a TranslatedIndexedScene<'a>,
    pub colors: &'a [TranslatedColorAttachment<'a>],
    pub depth: Option<TranslatedDepthAttachment<'a>>,
    pub stencil: Option<TranslatedStencilAttachment<'a>>,
    /// Left, top, right, bottom in target pixels (exclusive right/bottom).
    pub scissor: Option<[usize; 4]>,
    pub front_counter_clockwise: bool,
    pub vertex_constant_buffer_bytes: [usize; 4],
    pub fragment_constant_buffer_bytes: [usize; 4],
    pub writes_depth: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranslatedIndexedPassOutput {
    pub colors: Vec<Vec<u8>>,
    pub depth: Option<Vec<f32>>,
    pub stencil: Option<Vec<u8>>,
}

/// Cull modes used by a bounded DXBC triangle-list render.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DxbcCullMode {
    None,
    Front,
    Back,
}

pub(super) type NativeTexture = Retained<ProtocolObject<dyn MTLTexture>>;

#[derive(Default)]
pub(super) struct TranslatedNativeSurfaces {
    pub colors: Vec<NativeTexture>,
    pub depth: Option<NativeTexture>,
    visible_fragments: Option<usize>,
    pixel_uavs: [Vec<u32>; 8],
}

// Preserve native DXBC input attributes at 19..26. The ordinary DXBC
// vertex pass reserves b0 at 2, extra constants at 10..16, IDs at 9,
// and explicit extra registers at 17.
const DXBC_VERTEX_SRV_SLOTS: [usize; 8] = [3, 4, 5, 6, 27, 28, 29, 30];

pub(crate) type DxbcPassReadback = (TranslatedIndexedPassOutput, Option<usize>, [Vec<u32>; 8]);

pub(crate) struct DxbcStageBindings<'a> {
    pub vertex_textures: [Option<&'a ProtocolObject<dyn MTLTexture>>; 8],
    pub vertex_samplers: [Option<&'a crate::MetalSampler>; 8],
    pub extra_vertex_registers: &'a [[[f32; 4]; 6]],
    pub textures: [Option<&'a ProtocolObject<dyn MTLTexture>>; 8],
    pub samplers: [Option<&'a crate::MetalSampler>; 8],
    pub vertex_constants: [&'a [u32]; 8],
    pub pixel_constants: [&'a [u32]; 8],
    pub vertex_buffers: [&'a [u32]; 8],
    pub pixel_buffers: [&'a [u32]; 8],
    pub pixel_uavs: [&'a [u32]; 8],
}

#[derive(Default)]
pub(super) struct ExtendedTranslatedPass<'a> {
    pub vertex_textures: &'a [TranslatedSampledTexture<'a>],
    pub raster: RefRasterState,
    pub color_formats: &'a [RefColorFormat],
    pub color_surfaces: &'a [Option<NativeTexture>],
    pub depth_surface: Option<&'a NativeTexture>,
    pub strict_texture_types: bool,
    pub dxbc_viewport: Option<[f32; 6]>,
    pub dxbc_count_visibility: bool,
    pub dxbc_depth_bias: Option<(f32, f32, f32)>,
    pub dxbc_vertex_ids: Option<&'a [[u32; 2]]>,
    pub dxbc_stage_bindings: Option<&'a DxbcStageBindings<'a>>,
    pub dxbc_color_formats: &'a [crate::dxbc::ColorFormat],
}

impl ExtendedTranslatedPass<'_> {
    fn format(&self, slot: usize) -> MTLPixelFormat {
        if let Some(format) = self.dxbc_color_formats.get(slot) {
            return format.metal();
        }
        match self
            .color_formats
            .get(slot)
            .copied()
            .unwrap_or(RefColorFormat::Rgba8Unorm)
        {
            RefColorFormat::Rgba8Unorm => PIXEL_FORMAT,
            RefColorFormat::R32Float => MTLPixelFormat::R32Float,
        }
    }

    fn color_bytes(&self, slot: usize) -> usize {
        self.dxbc_color_formats
            .get(slot)
            .map_or(4, |format| format.texel_bytes())
    }
}

impl NativeCompute {
    /// Execute one translated indexed scene and synchronously read back its
    /// color and depth attachments. The source remains trusted MSL at this
    /// layer; the guest-facing loader separately requires it to come from
    /// `xenora_shader::compile_graphics` and supplies the matching constant
    /// buffer metadata.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid bounds, non-finite vertex data, malformed
    /// indices, duplicate or malformed constant buffers, cross-device texture
    /// or sampler objects, invalid depth state, a shader whose reflection is
    /// outside the translated binding contract, or Metal setup/execution failure.
    pub fn render_translated_indexed(
        &self,
        scene: &TranslatedIndexedScene<'_>,
    ) -> Result<TranslatedIndexedOutput, MetalError> {
        let colors = [TranslatedColorAttachment {
            load: TranslatedLoad::Clear(scene.clear_color),
            blend: None,
            write_mask: ColorWriteMask::ALL,
        }];
        let pass = TranslatedIndexedPass {
            scene,
            colors: &colors,
            depth: scene.depth.map(|depth| TranslatedDepthAttachment {
                load: TranslatedLoad::Clear(depth.clear),
                compare: depth.compare,
                write: depth.write,
            }),
            stencil: None,
            scissor: None,
            front_counter_clockwise: false,
            vertex_constant_buffer_bytes: [0; 4],
            fragment_constant_buffer_bytes: [0; 4],
            writes_depth: false,
        };
        let output = self
            .render_translated_pass_inner(&pass, true, &ExtendedTranslatedPass::default())?
            .0;
        Ok(TranslatedIndexedOutput {
            color: output.colors.into_iter().next().expect("one color target"),
            depth: output.depth,
        })
    }

    /// Execute one draw into one to four RGBA8 targets and optional depth and
    /// stencil planes. Every output image is returned in tightly packed form.
    /// The extended pipeline is constructed with all immutable attachment
    /// state and validates reflection for this call.
    ///
    /// # Errors
    /// Invalid attachment state, shader metadata, device capabilities, or Metal failure.
    pub fn render_translated_indexed_pass(
        &self,
        pass: &TranslatedIndexedPass<'_>,
    ) -> Result<TranslatedIndexedPassOutput, MetalError> {
        if pass.colors.is_empty() {
            return Err(MetalError::new(
                "translated indexed pass",
                "expected one to four color attachments",
            ));
        }
        Ok(self
            .render_translated_pass_inner(pass, false, &ExtendedTranslatedPass::default())?
            .0)
    }

    /// Execute a preflighted DXBC triangle list using the same native
    /// attachment load/store and readback path as translated graphics.
    /// Position, auxiliary and vertex constant buffers occupy slots 0, 1 and
    /// 2 respectively; additional shader bindings remain subject to reflection
    /// and the supplied scene contract. A viewport supplies x, y, width,
    /// height, minimum depth and maximum depth.
    ///
    /// # Errors
    /// Refuses invalid viewport, geometry, bindings, attachments, device
    /// capability or native submission failure.
    pub fn render_dxbc_pass(
        &self,
        pass: &TranslatedIndexedPass<'_>,
        viewport: [f32; 6],
        cull: DxbcCullMode,
    ) -> Result<TranslatedIndexedPassOutput, MetalError> {
        self.render_dxbc_pass_with_visibility(
            pass,
            viewport,
            cull,
            false,
            false,
            None,
            None,
            None,
            &[],
        )
        .map(|(output, _, _)| output)
    }

    /// Execute the DXBC pass, optionally reading Metal's count of visible
    /// samples from the render pass's visibility result buffer.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_dxbc_pass_with_visibility(
        &self,
        pass: &TranslatedIndexedPass<'_>,
        viewport: [f32; 6],
        cull: DxbcCullMode,
        wireframe: bool,
        count_visibility: bool,
        depth_bias: Option<(f32, f32, f32)>,
        system_ids: Option<&[[u32; 2]]>,
        stage_bindings: Option<&DxbcStageBindings<'_>>,
        color_formats: &[crate::dxbc::ColorFormat],
    ) -> Result<DxbcPassReadback, MetalError> {
        let [x, y, width, height, near, far] = viewport;
        if viewport.iter().any(|value| !value.is_finite())
            || width <= 0.0
            || height <= 0.0
            || x.abs() > 32767.0
            || y.abs() > 32767.0
            || width > 32767.0
            || height > 32767.0
            || !(0.0..=1.0).contains(&near)
            || !(near..=1.0).contains(&far)
            || pass
                .scene
                .vertex_constants
                .iter()
                .any(|binding| binding.slot != 0)
            || !pass.scene.fragment_constants.is_empty()
            || pass.colors.len() > 4
            || pass.writes_depth
                != pass
                    .scene
                    .source
                    .contains("dxbc_depth_range [[buffer(18)]]")
            || depth_bias.is_some_and(|(constant, slope, clamp)| {
                !constant.is_finite()
                    || !slope.is_finite()
                    || !clamp.is_finite()
                    || pass.depth.is_none()
                    || pass.writes_depth
            })
        {
            return Err(MetalError::new(
                "DXBC raster",
                "viewport or bindings outside profile",
            ));
        }
        let raster = RefRasterState {
            cull: match cull {
                DxbcCullMode::None => RefCullMode::None,
                DxbcCullMode::Front => RefCullMode::Front,
                DxbcCullMode::Back => RefCullMode::Back,
            },
            fill: if wireframe {
                RefFillMode::Wireframe
            } else {
                RefFillMode::Solid
            },
            ..Default::default()
        };
        let (output, surfaces) = self.render_translated_pass_inner(
            pass,
            false,
            &ExtendedTranslatedPass {
                raster,
                dxbc_viewport: Some(viewport),
                dxbc_count_visibility: count_visibility,
                dxbc_depth_bias: depth_bias,
                dxbc_vertex_ids: system_ids,
                dxbc_stage_bindings: stage_bindings,
                dxbc_color_formats: color_formats,
                ..Default::default()
            },
        )?;
        Ok((output, surfaces.visible_fragments, surfaces.pixel_uavs))
    }

    pub(super) fn render_translated_pass_inner(
        &self,
        draw: &TranslatedIndexedPass<'_>,
        legacy: bool,
        extended: &ExtendedTranslatedPass<'_>,
    ) -> Result<(TranslatedIndexedPassOutput, TranslatedNativeSurfaces), MetalError> {
        let scene = draw.scene;
        validate_translated_scene(scene, legacy, extended)?;
        if !legacy {
            validate_translated_pass(draw, extended)?;
        }
        if draw.stencil.is_some() && !self.device.supportsFamily(MTLGPUFamily::Apple7) {
            return Err(MetalError::new(
                "translated stencil",
                "Apple GPU family 7 required",
            ));
        }
        let depth_format = if draw.stencil.is_some() {
            MTLPixelFormat::Depth32Float_Stencil8
        } else {
            DEPTH_FORMAT
        };
        if let Some((texture, sampler)) = scene.texture {
            if !std::ptr::eq(Retained::as_ptr(&texture.raw().device()), self.device()) {
                return Err(MetalError::new(
                    "device mismatch",
                    "sampled texture belongs to a different Metal device",
                ));
            }
            if sampler.comparison().is_some() {
                return Err(MetalError::new(
                    "translated sampler",
                    "comparison sampler requires a depth texture",
                ));
            }
            if !std::ptr::eq(Retained::as_ptr(&sampler.raw().device()), self.device()) {
                return Err(MetalError::new(
                    "device mismatch",
                    "sampler belongs to a different Metal device",
                ));
            }
        }

        for binding in scene
            .sampled_textures
            .iter()
            .chain(extended.vertex_textures)
        {
            if binding.sampler.comparison().is_some()
                && binding.texture.pixelFormat() != MTLPixelFormat::Depth32Float
            {
                return Err(MetalError::new(
                    "translated sampler",
                    "comparison sampler requires a depth texture",
                ));
            }
            if !std::ptr::eq(Retained::as_ptr(&binding.texture.device()), self.device())
                || !std::ptr::eq(
                    Retained::as_ptr(&binding.sampler.raw().device()),
                    self.device(),
                )
            {
                return Err(MetalError::new(
                    "device mismatch",
                    "sampled bindings belong to a different device",
                ));
            }
        }

        autoreleasepool(|_| {
            let fragment_source = scene
                .source
                .split_once(&format!("{}(", scene.entries[1]))
                .map_or(scene.source, |(_, body)| body);
            let mut system_bindings = if extended.dxbc_stage_bindings.is_some() {
                TranslatedSystemBindings::default()
            } else {
                TranslatedSystemBindings::declared(fragment_source)?
            };
            system_bindings.instances = scene
                .source
                .contains("device const float4* instances [[buffer(6)]]");
            let vertex_source = scene
                .source
                .split_once(&format!("{}(", scene.entries[0]))
                .map_or("", |(_, body)| {
                    body.split("\nfragment ").next().unwrap_or(body)
                });
            let vertex_lod =
                vertex_source.contains("constant float* xenora_lod_bias [[buffer(7)]]");
            let vertex_fault =
                vertex_source.contains("device atomic_uint* xenora_sampling_fault [[buffer(8)]]");
            if vertex_source.contains("xenora_lod_bias") && !vertex_lod
                || vertex_source.contains("xenora_sampling_fault") && !vertex_fault
                || (vertex_lod || vertex_fault) && extended.vertex_textures.is_empty()
            {
                return Err(MetalError::new(
                    "translated binding contract",
                    "invalid vertex sampling system binding declaration",
                ));
            }
            let sampled_mask = scene
                .sampled_textures
                .iter()
                .fold(u8::from(scene.texture.is_some()), |mask, binding| {
                    mask | (1 << binding.slot)
                });
            system_bindings.validate_available(sampled_mask, scene.instances.is_some())?;
            let native_layout =
                if extended.dxbc_viewport.is_some() && scene.source.contains("[[attribute(0)]]") {
                    let extra = extended
                        .dxbc_stage_bindings
                        .map_or(&[][..], |bindings| bindings.extra_vertex_registers);
                    Some(NativeVertexLayout::new(
                        scene.positions,
                        scene.attributes,
                        extra,
                        scene.instance_count,
                    )?)
                } else {
                    None
                };
            let build = || {
                let options = compile_options()?;
                let library = self.compile_library(scene.source, &options)?;
                let vertex = find_function(&library, scene.entries[0])?;
                let fragment = find_function(&library, scene.entries[1])?;
                let descriptor = MTLRenderPipelineDescriptor::new();
                descriptor.setVertexFunction(Some(&vertex));
                descriptor.setFragmentFunction(Some(&fragment));
                if let Some(layout) = &native_layout {
                    descriptor.setVertexDescriptor(Some(&layout.descriptor()));
                }
                for (slot, target) in draw.colors.iter().enumerate() {
                    // SAFETY: Pass validation bounds the color count to four.
                    let attachment =
                        unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(slot) };
                    attachment.setPixelFormat(extended.format(slot));
                    attachment.setWriteMask(target.write_mask.metal());
                    attachment.setBlendingEnabled(target.blend.is_some());
                    if let Some(blend) = target.blend {
                        attachment.setSourceRGBBlendFactor(blend.source_rgb.metal());
                        attachment.setDestinationRGBBlendFactor(blend.destination_rgb.metal());
                        attachment.setRgbBlendOperation(blend.rgb_operation.metal());
                        attachment.setSourceAlphaBlendFactor(blend.source_alpha.metal());
                        attachment.setDestinationAlphaBlendFactor(blend.destination_alpha.metal());
                        attachment.setAlphaBlendOperation(blend.alpha_operation.metal());
                    }
                }
                descriptor.setDepthAttachmentPixelFormat(if draw.depth.is_some() {
                    depth_format
                } else {
                    MTLPixelFormat::Invalid
                });
                descriptor.setStencilAttachmentPixelFormat(if draw.stencil.is_some() {
                    depth_format
                } else {
                    MTLPixelFormat::Invalid
                });
                let mut reflection: Option<Retained<MTLAutoreleasedRenderPipelineReflection>> =
                    None;
                let pipeline = self
                    .device
                    .newRenderPipelineStateWithDescriptor_options_reflection_error(
                        &descriptor,
                        MTLPipelineOption::BindingInfo,
                        Some(&mut reflection),
                    )
                    .map_err(|error| {
                        MetalError::new(
                            "newRenderPipelineStateWithDescriptor",
                            error.localizedDescription().to_string(),
                        )
                    })?;
                let reflection = reflection.ok_or_else(|| {
                    MetalError::new(
                        "newRenderPipelineStateWithDescriptor",
                        "pipeline reflection was unavailable",
                    )
                })?;
                validate_translated_reflection(
                    scene,
                    &reflection,
                    system_bindings,
                    extended,
                    vertex_lod,
                    vertex_fault,
                )?;
                verify_render_validation(&pipeline)?;
                Ok(pipeline)
            };
            // The legacy key describes its single unblended RGBA8 attachment.
            // Extended pipeline state is richer than that key; compile it anew.
            let pipeline = if legacy {
                self.cached_render_pipeline(
                    translated_scene_key(scene)?,
                    scene.source,
                    scene.entries,
                    build,
                )?
            } else {
                build()?
            };
            let [width, height] = scene.extent;
            let pixels = width * height;
            let pass = MTLRenderPassDescriptor::renderPassDescriptor();
            let visibility = extended
                .dxbc_count_visibility
                .then(|| self.new_buffer(&[0, 0]))
                .transpose()?;
            if let Some(buffer) = &visibility {
                pass.setVisibilityResultBuffer(Some(buffer));
            }
            let mut colors = Vec::with_capacity(draw.colors.len());
            for (slot, target) in draw.colors.iter().enumerate() {
                let retained = extended.color_surfaces.get(slot).and_then(Option::as_ref);
                let color = if let Some(surface) = retained {
                    surface.clone()
                } else {
                    self.new_target(
                        extended.format(slot),
                        width,
                        height,
                        MTLStorageMode::Shared,
                        MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
                    )?
                };
                // SAFETY: Every slot is bounded to 0..4 and every Load image
                // contains the checked width * height * texel size bytes.
                let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(slot) };
                attachment.setTexture(Some(&color));
                match target.load {
                    TranslatedLoad::Clear(rgba) => {
                        attachment.setLoadAction(MTLLoadAction::Clear);
                        let [red, green, blue, alpha] =
                            if extended.format(slot) == MTLPixelFormat::R32Float {
                                [f64::from(f32::from_le_bytes(rgba)), 0.0, 0.0, 1.0]
                            } else {
                                rgba.map(|value| f64::from(value) / 255.0)
                            };
                        attachment.setClearColor(MTLClearColor {
                            red,
                            green,
                            blue,
                            alpha,
                        });
                    }
                    TranslatedLoad::Load(bytes) => {
                        if retained.is_none() {
                            unsafe {
                                color.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                                    whole(width, height),
                                    0,
                                    NonNull::from(bytes).cast(),
                                    width * extended.color_bytes(slot),
                                );
                            }
                        }
                        attachment.setLoadAction(MTLLoadAction::Load);
                    }
                }
                attachment.setStoreAction(MTLStoreAction::Store);
                colors.push(color);
            }
            let depth_texture = (draw.depth.is_some() || draw.stencil.is_some())
                .then(|| {
                    if let Some(surface) = extended.depth_surface {
                        Ok(surface.clone())
                    } else {
                        self.new_target(
                            depth_format,
                            width,
                            height,
                            MTLStorageMode::Private,
                            MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
                        )
                    }
                })
                .transpose()?;
            if let Some(texture) = &depth_texture {
                if let Some(depth) = draw.depth {
                    let attachment = pass.depthAttachment();
                    attachment.setTexture(Some(texture));
                    attachment.setStoreAction(MTLStoreAction::Store);
                    match depth.load {
                        TranslatedLoad::Clear(value) => {
                            attachment.setLoadAction(MTLLoadAction::Clear);
                            attachment.setClearDepth(f64::from(value));
                        }
                        TranslatedLoad::Load(values) => {
                            attachment.setLoadAction(MTLLoadAction::Load);
                            if extended.depth_surface.is_none() {
                                let bytes: Vec<u8> = values
                                    .iter()
                                    .flat_map(|value| value.to_le_bytes())
                                    .collect();
                                self.transfer_translated_plane(
                                    texture,
                                    scene.extent,
                                    4,
                                    if draw.stencil.is_some() {
                                        MTLBlitOption::DepthFromDepthStencil
                                    } else {
                                        MTLBlitOption::None
                                    },
                                    Some(&bytes),
                                )?;
                            }
                        }
                    }
                }
                if let Some(stencil) = draw.stencil {
                    let attachment = pass.stencilAttachment();
                    attachment.setTexture(Some(texture));
                    attachment.setStoreAction(MTLStoreAction::Store);
                    match stencil.load {
                        TranslatedLoad::Clear(value) => {
                            attachment.setLoadAction(MTLLoadAction::Clear);
                            attachment.setClearStencil(u32::from(value));
                        }
                        TranslatedLoad::Load(bytes) => {
                            attachment.setLoadAction(MTLLoadAction::Load);
                            self.transfer_translated_plane(
                                texture,
                                scene.extent,
                                1,
                                MTLBlitOption::StencilFromDepthStencil,
                                Some(bytes),
                            )?;
                        }
                    }
                }
            }

            let vertex_buffers = if let Some(layout) = &native_layout {
                layout
                    .streams
                    .iter()
                    .enumerate()
                    .map(|(register, words)| {
                        Ok((
                            DXBC_ATTRIBUTE_BUFFER_START + register,
                            self.new_buffer(words)?,
                        ))
                    })
                    .collect::<Result<Vec<_>, MetalError>>()?
            } else {
                [scene.positions, scene.attributes]
                    .into_iter()
                    .enumerate()
                    .map(|(slot, records)| {
                        let words: Vec<u32> = records
                            .as_flattened()
                            .iter()
                            .map(|value| value.to_bits())
                            .collect();
                        Ok((slot, self.new_buffer(&words)?))
                    })
                    .collect::<Result<Vec<_>, MetalError>>()?
            };
            let system_ids = extended
                .dxbc_vertex_ids
                .map(|ids| self.new_buffer(ids.as_flattened()))
                .transpose()?;
            let instances = scene
                .instances
                .filter(|records| !records.is_empty())
                .map(|records| {
                    let words = records
                        .as_flattened()
                        .iter()
                        .map(|value| value.to_bits())
                        .collect::<Vec<_>>();
                    self.new_buffer(&words)
                })
                .transpose()?;
            let mut lod_bias = [0_u32; 4];
            for binding in scene.sampled_textures {
                lod_bias[usize::from(binding.slot)] = binding.lod_bias.to_bits();
            }
            let lod_bias = system_bindings
                .lod_bias
                .then(|| self.new_buffer(&lod_bias))
                .transpose()?;
            let sampling_fault = system_bindings
                .sampling_fault
                .then(|| self.new_buffer(&[0]))
                .transpose()?;
            let mut vertex_bias = [0_u32; 4];
            for binding in extended.vertex_textures {
                vertex_bias[usize::from(binding.slot)] = binding.lod_bias.to_bits();
            }
            let vertex_bias = vertex_lod
                .then(|| self.new_buffer(&vertex_bias))
                .transpose()?;
            let vertex_fault_buffer = vertex_fault.then(|| self.new_buffer(&[0])).transpose()?;
            let mut gather_samplers = Vec::new();
            for slot in 0..4 {
                if system_bindings.gather_sampler_mask & (1 << slot) == 0 {
                    continue;
                }
                let sampler = scene
                    .sampled_textures
                    .iter()
                    .find(|binding| usize::from(binding.slot) == slot)
                    .map(|binding| binding.sampler)
                    .or_else(|| {
                        if slot == 0 {
                            scene.texture.map(|(_, sampler)| sampler)
                        } else {
                            None
                        }
                    })
                    .ok_or_else(|| MetalError::new("translated gather", "missing sampler"))?;
                gather_samplers.push((slot + 4, gather_sampler(self.device(), sampler)?));
            }
            let indices = self.new_buffer(&scene.indices.words())?;
            let vertex_constants = scene
                .vertex_constants
                .iter()
                .map(|binding| {
                    let words = binding
                        .bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|word| u32::from_le_bytes(*word))
                        .collect::<Vec<_>>();
                    self.new_buffer(&words)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let fragment_constants = scene
                .fragment_constants
                .iter()
                .map(|binding| {
                    let words = binding
                        .bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|word| u32::from_le_bytes(*word))
                        .collect::<Vec<_>>();
                    self.new_buffer(&words)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut dxbc_vertex_constants = Vec::new();
            let mut dxbc_pixel_constants = Vec::new();
            let mut dxbc_pixel_uavs = Vec::new();
            if let Some(bindings) = extended.dxbc_stage_bindings {
                if native_layout.is_none() && !bindings.extra_vertex_registers.is_empty() {
                    let words: Vec<u32> = bindings
                        .extra_vertex_registers
                        .iter()
                        .flatten()
                        .flatten()
                        .map(|value| value.to_bits())
                        .collect();
                    dxbc_vertex_constants.push((17, self.new_buffer(&words)?));
                }
                for (slot, words) in bindings.vertex_constants.iter().enumerate().skip(1) {
                    if !words.is_empty() {
                        dxbc_vertex_constants.push((9 + slot, self.new_buffer(words)?));
                    }
                }
                for (slot, words) in bindings.pixel_constants.iter().enumerate() {
                    if !words.is_empty() {
                        dxbc_pixel_constants.push((10 + slot, self.new_buffer(words)?));
                    }
                }
                for (slot, words) in bindings.vertex_buffers.iter().enumerate() {
                    if !words.is_empty() {
                        dxbc_vertex_constants
                            .push((DXBC_VERTEX_SRV_SLOTS[slot], self.new_buffer(words)?));
                    }
                }
                for (slot, words) in bindings.pixel_buffers.iter().enumerate() {
                    if !words.is_empty() {
                        dxbc_pixel_constants.push((19 + slot, self.new_buffer(words)?));
                    }
                }
                for (slot, words) in bindings.pixel_uavs.iter().enumerate() {
                    if !words.is_empty() {
                        dxbc_pixel_uavs.push((slot, self.new_buffer(words)?));
                    }
                }
            }
            let dxbc_depth_range = if let Some([_, _, _, _, near, far]) =
                extended.dxbc_viewport.filter(|_| draw.writes_depth)
            {
                Some(self.new_buffer(&[near.to_bits(), far.to_bits()])?)
            } else {
                None
            };
            let depth_state = if draw.depth.is_some() || draw.stencil.is_some() {
                let descriptor = MTLDepthStencilDescriptor::new();
                if let Some(depth) = draw.depth {
                    descriptor.setDepthCompareFunction(depth.compare.metal());
                    descriptor.setDepthWriteEnabled(depth.write);
                }
                if let Some(stencil) = draw.stencil {
                    let face = |face: TranslatedStencilFace| {
                        let desc = MTLStencilDescriptor::new();
                        desc.setStencilCompareFunction(face.compare.metal());
                        desc.setStencilFailureOperation(face.fail.metal());
                        desc.setDepthFailureOperation(face.depth_fail.metal());
                        desc.setDepthStencilPassOperation(face.pass.metal());
                        desc.setReadMask(u32::from(stencil.read_mask));
                        desc.setWriteMask(u32::from(stencil.write_mask));
                        desc
                    };
                    descriptor.setFrontFaceStencil(Some(&face(stencil.front)));
                    descriptor.setBackFaceStencil(Some(&face(stencil.back)));
                }
                Some(
                    self.device
                        .newDepthStencilStateWithDescriptor(&descriptor)
                        .ok_or_else(|| {
                            MetalError::new(
                                "newDepthStencilStateWithDescriptor",
                                "translated depth/stencil state creation failed",
                            )
                        })?,
                )
            } else {
                None
            };
            let index_type = match scene.indices {
                IndexBuffer::U16(_) => MTLIndexType::UInt16,
                IndexBuffer::U32(_) => MTLIndexType::UInt32,
            };

            let command = self.queue.commandBuffer().ok_or_else(|| {
                MetalError::new("commandBuffer", "render command buffer creation failed")
            })?;
            let encoder = command
                .renderCommandEncoderWithDescriptor(&pass)
                .ok_or_else(|| {
                    MetalError::new(
                        "renderCommandEncoderWithDescriptor",
                        "render encoder creation failed",
                    )
                })?;
            encoder.setRenderPipelineState(&pipeline);
            if let Some(depth_state) = depth_state {
                encoder.setDepthStencilState(Some(&depth_state));
            }
            let viewport = match extended.dxbc_viewport {
                Some([x, y, w, h, near, far]) => MTLViewport {
                    originX: f64::from(x),
                    originY: f64::from(y),
                    width: f64::from(w),
                    height: f64::from(h),
                    znear: f64::from(near),
                    zfar: f64::from(far),
                },
                None => MTLViewport {
                    originX: 0.0,
                    originY: 0.0,
                    width: width as f64,
                    height: height as f64,
                    znear: 0.0,
                    zfar: 1.0,
                },
            };
            encoder.setViewport(viewport);
            encoder.setFrontFacingWinding(if draw.front_counter_clockwise {
                MTLWinding::CounterClockwise
            } else {
                MTLWinding::Clockwise
            });
            encoder.setCullMode(match extended.raster.cull {
                RefCullMode::None => MTLCullMode::None,
                RefCullMode::Front => MTLCullMode::Front,
                RefCullMode::Back => MTLCullMode::Back,
            });
            encoder.setTriangleFillMode(match extended.raster.fill {
                RefFillMode::Solid => MTLTriangleFillMode::Fill,
                RefFillMode::Wireframe => MTLTriangleFillMode::Lines,
            });
            if let Some(stencil) = draw.stencil {
                encoder.setStencilReferenceValue(u32::from(stencil.reference));
            }
            if let Some((constant, slope, clamp)) = extended.dxbc_depth_bias {
                encoder.setDepthBias_slopeScale_clamp(constant, slope, clamp);
            }
            if visibility.is_some() {
                encoder.setVisibilityResultMode_offset(MTLVisibilityResultMode::Counting, 0);
            }
            let visible = draw
                .scissor
                .is_none_or(|[left, top, right, bottom]| left < right && top < bottom);
            if let Some([left, top, right, bottom]) = draw.scissor
                && visible
            {
                encoder.setScissorRect(MTLScissorRect {
                    x: left,
                    y: top,
                    width: right - left,
                    height: bottom - top,
                });
            }
            // SAFETY: Validation bounded every vertex, index range and fetched
            // vertex. All buffers and textures belong to this device and live
            // until after completion. Reflection proved every used binding is
            // one of the slots populated here: legacy positions/attributes
            // at buffers 0/1 or native DXBC stage inputs at buffers 19..27,
            // logical vertex constant buffers at slots
            // 2+slot, instances at vertex buffer 6, logical fragment constants
            // at slot, LOD bias at fragment buffer 4, and texture/sampler 0..3.
            unsafe {
                for (slot, buffer) in &vertex_buffers {
                    encoder.setVertexBuffer_offset_atIndex(Some(buffer), 0, *slot);
                }
                if let Some(ids) = &system_ids {
                    encoder.setVertexBuffer_offset_atIndex(Some(ids), 0, 9);
                }
                for (binding, buffer) in scene.vertex_constants.iter().zip(&vertex_constants) {
                    encoder.setVertexBuffer_offset_atIndex(
                        Some(buffer),
                        0,
                        usize::from(binding.slot) + 2,
                    );
                }
                for (binding, buffer) in scene.fragment_constants.iter().zip(&fragment_constants) {
                    encoder.setFragmentBuffer_offset_atIndex(
                        Some(buffer),
                        0,
                        usize::from(binding.slot),
                    );
                }
                if let Some((texture, sampler)) = scene.texture {
                    encoder.setFragmentTexture_atIndex(Some(texture.raw()), 0);
                    encoder.setFragmentSamplerState_atIndex(Some(sampler.raw()), 0);
                }
                for (slot, buffer) in &dxbc_vertex_constants {
                    encoder.setVertexBuffer_offset_atIndex(Some(buffer), 0, *slot);
                }
                for (slot, buffer) in &dxbc_pixel_constants {
                    encoder.setFragmentBuffer_offset_atIndex(Some(buffer), 0, *slot);
                }
                for (slot, buffer) in &dxbc_pixel_uavs {
                    encoder.setFragmentBuffer_offset_atIndex(Some(buffer), 0, *slot);
                }
                if let Some(range) = &dxbc_depth_range {
                    encoder.setFragmentBuffer_offset_atIndex(Some(range), 0, 18);
                }
                if let Some(bindings) = extended.dxbc_stage_bindings {
                    for (slot, texture) in bindings.vertex_textures.iter().enumerate() {
                        if let Some(texture) = texture {
                            encoder.setVertexTexture_atIndex(Some(texture), slot);
                        }
                    }
                    for (slot, sampler) in bindings.vertex_samplers.iter().enumerate() {
                        if let Some(sampler) = sampler {
                            encoder.setVertexSamplerState_atIndex(Some(sampler.raw()), slot);
                        }
                    }
                    for (slot, texture) in bindings.textures.iter().enumerate() {
                        if let Some(texture) = texture {
                            encoder.setFragmentTexture_atIndex(Some(texture), slot);
                        }
                    }
                    for (slot, sampler) in bindings.samplers.iter().enumerate() {
                        if let Some(sampler) = sampler {
                            encoder.setFragmentSamplerState_atIndex(Some(sampler.raw()), slot);
                        }
                    }
                }
                for binding in scene.sampled_textures {
                    let slot = usize::from(binding.slot);
                    encoder.setFragmentTexture_atIndex(Some(binding.texture), slot);
                    encoder.setFragmentSamplerState_atIndex(Some(binding.sampler.raw()), slot);
                }
                for (slot, sampler) in &gather_samplers {
                    encoder.setFragmentSamplerState_atIndex(Some(sampler.raw()), *slot);
                }
                for binding in extended.vertex_textures {
                    let slot = usize::from(binding.slot);
                    encoder.setVertexTexture_atIndex(Some(binding.texture), slot);
                    encoder.setVertexSamplerState_atIndex(Some(binding.sampler.raw()), slot);
                }
                if let Some(bias) = &vertex_bias {
                    encoder.setVertexBuffer_offset_atIndex(Some(bias), 0, 7);
                }
                if let Some(fault) = &vertex_fault_buffer {
                    encoder.setVertexBuffer_offset_atIndex(Some(fault), 0, 8);
                }
                if let Some(instances) = &instances {
                    encoder.setVertexBuffer_offset_atIndex(Some(instances), 0, 6);
                }
                if let Some(lod_bias) = &lod_bias {
                    encoder.setFragmentBuffer_offset_atIndex(Some(lod_bias), 0, 4);
                }
                if let Some(sampling_fault) = &sampling_fault {
                    encoder.setFragmentBuffer_offset_atIndex(Some(sampling_fault), 0, 5);
                }
                if visible && scene.instance_count != 0 {
                    encoder.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount_baseVertex_baseInstance(
                        match extended.raster.topology {
                            RefPrimitiveTopology::TriangleList => MTLPrimitiveType::Triangle,
                            RefPrimitiveTopology::TriangleStrip => MTLPrimitiveType::TriangleStrip,
                            RefPrimitiveTopology::LineList => MTLPrimitiveType::Line,
                        },
                        scene.index_count,
                        index_type,
                        &indices,
                        scene.start_index * scene.indices.size(),
                        scene.instance_count,
                        scene.base_vertex as isize,
                        scene.start_instance_location,
                    );
                }
            }
            encoder.endEncoding();
            complete_command(&command)?;
            check_sampling_fault(sampling_fault.as_deref())?;
            check_sampling_fault(vertex_fault_buffer.as_deref())?;

            let visible_fragments = visibility
                .as_ref()
                .map(|buffer| {
                    // SAFETY: the visibility buffer has two initialized words;
                    // the render command completed and Metal writes an unsigned
                    // 64-bit count at the aligned offset zero.
                    let count = unsafe { buffer.contents().cast::<u64>().as_ptr().read() };
                    usize::try_from(count)
                        .map_err(|_| MetalError::new("DXBC visibility", "sample count overflow"))
                })
                .transpose()?;
            let mut pixel_uavs = std::array::from_fn(|_| Vec::new());
            for (slot, buffer) in &dxbc_pixel_uavs {
                let words = buffer.length() / size_of::<u32>();
                // SAFETY: this shared buffer holds an aligned, initialized
                // u32 aperture; the render command has completed.
                pixel_uavs[*slot] = unsafe {
                    std::slice::from_raw_parts(buffer.contents().cast::<u32>().as_ptr(), words)
                }
                .to_vec();
            }
            let retained = TranslatedNativeSurfaces {
                colors: colors.clone(),
                depth: depth_texture.clone(),
                visible_fragments,
                pixel_uavs,
            };
            let colors = colors
                .into_iter()
                .enumerate()
                .map(|(slot, color)| {
                    let texel_bytes = extended.color_bytes(slot);
                    let mut output = vec![0; pixels * texel_bytes];
                    // SAFETY: GPU writes completed and the shared destination holds the entire image.
                    unsafe {
                        color.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                            NonNull::from(output.as_mut_slice()).cast(),
                            width * texel_bytes,
                            whole(width, height),
                            0,
                        );
                    }
                    output
                })
                .collect();
            let mut depth = None;
            let mut stencil = None;
            if let Some(texture) = depth_texture {
                if draw.depth.is_some() {
                    depth = Some(if legacy {
                        self.read_translated_depth_exact(&texture, pixels)?
                    } else {
                        let bytes = self.transfer_translated_plane(
                            &texture,
                            scene.extent,
                            4,
                            if draw.stencil.is_some() {
                                MTLBlitOption::DepthFromDepthStencil
                            } else {
                                MTLBlitOption::None
                            },
                            None,
                        )?;
                        bytes
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .copied()
                            .map(f32::from_le_bytes)
                            .collect()
                    });
                }
                if draw.stencil.is_some() {
                    stencil = Some(self.transfer_translated_plane(
                        &texture,
                        scene.extent,
                        1,
                        MTLBlitOption::StencilFromDepthStencil,
                        None,
                    )?);
                }
            }
            Ok((
                TranslatedIndexedPassOutput {
                    colors,
                    depth,
                    stencil,
                },
                retained,
            ))
        })
    }

    /// Upload a D32_FLOAT snapshot for DXBC comparison sampling, using a
    /// private depth texture and the same checked staging blit as depth
    /// attachment load/readback.
    pub(crate) fn dxbc_depth_sample_texture(
        &self,
        extent: [usize; 2],
        words: &[u32],
    ) -> Result<NativeTexture, MetalError> {
        let [width, height] = extent;
        if !(1..=crate::dxbc::MAX_DIMENSION).contains(&width)
            || !(1..=crate::dxbc::MAX_DIMENSION).contains(&height)
            || words.len() != width * height
            || words
                .iter()
                .any(|&word| !(0.0..=1.0).contains(&f32::from_bits(word)))
        {
            return Err(MetalError::new(
                "DXBC shadow texture",
                "invalid depth snapshot",
            ));
        }
        autoreleasepool(|_| {
            let texture = self.new_target(
                MTLPixelFormat::Depth32Float,
                width,
                height,
                MTLStorageMode::Private,
                MTLTextureUsage::ShaderRead,
            )?;
            let bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            self.transfer_translated_plane(&texture, extent, 4, MTLBlitOption::None, Some(&bytes))?;
            Ok(texture)
        })
    }

    /// Transfer one depth/stencil plane through a shared staging buffer. Each
    /// row is padded to 256 bytes; caller-facing image rows remain tight.
    fn transfer_translated_plane(
        &self,
        texture: &ProtocolObject<dyn MTLTexture>,
        [width, height]: [usize; 2],
        texel_bytes: usize,
        option: MTLBlitOption,
        upload: Option<&[u8]>,
    ) -> Result<Vec<u8>, MetalError> {
        self.transfer_translated_subresource(
            texture,
            [width, height],
            texel_bytes,
            option,
            upload,
            [0, 0],
        )
    }

    pub(super) fn transfer_translated_subresource(
        &self,
        texture: &ProtocolObject<dyn MTLTexture>,
        [width, height]: [usize; 2],
        texel_bytes: usize,
        option: MTLBlitOption,
        upload: Option<&[u8]>,
        [slice, mip]: [usize; 2],
    ) -> Result<Vec<u8>, MetalError> {
        let row = width * texel_bytes;
        let stride = row.next_multiple_of(256);
        let len = stride * height;
        let staging = self
            .device
            .newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared)
            .ok_or_else(|| {
                MetalError::new("translated plane transfer", "staging allocation failed")
            })?;
        let command = self.queue.commandBuffer().ok_or_else(|| {
            MetalError::new(
                "translated plane transfer",
                "command buffer creation failed",
            )
        })?;
        let blit = command
            .blitCommandEncoder()
            .ok_or_else(|| MetalError::new("translated plane transfer", "blit creation failed"))?;
        let region = whole(width, height);
        // SAFETY: The scene bounds dimensions, each upload is validated to
        // contain all tight rows, and the staging buffer holds every padded
        // row. Texture and buffer outlive the command's completion.
        unsafe {
            if let Some(bytes) = upload {
                for (y, source) in bytes.chunks_exact(row).enumerate() {
                    copy_nonoverlapping(
                        source.as_ptr(),
                        staging.contents().cast::<u8>().as_ptr().add(y * stride),
                        row,
                    );
                }
                blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin_options(&staging, 0, stride, len, region.size, texture, slice, mip, region.origin, option);
            } else {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage_options(texture, slice, mip, region.origin, region.size, &staging, 0, stride, len, option);
            }
        }
        blit.endEncoding();
        complete_command(&command)?;
        let mut output = Vec::new();
        if upload.is_none() {
            output.resize(row * height, 0);
            // SAFETY: The GPU command completed and the allocated buffers
            // contain exactly the padded source and tight destination rows.
            unsafe {
                for (y, target) in output.chunks_exact_mut(row).enumerate() {
                    copy_nonoverlapping(
                        staging.contents().cast::<u8>().as_ptr().add(y * stride),
                        target.as_mut_ptr(),
                        row,
                    );
                }
            }
        }
        Ok(output)
    }

    /// Read every depth texel with a bounded grid-stride compute dispatch.
    fn read_translated_depth_exact(
        &self,
        texture: &ProtocolObject<dyn MTLTexture>,
        pixels: usize,
    ) -> Result<Vec<f32>, MetalError> {
        autoreleasepool(|_| {
            let layout = BindingLayout::empty()
                .with_texture(0)?
                .with_buffer(1)?
                .with_buffer(2)?;
            let (pipeline, _, _) = self.prepare_compute_pipeline(
                TRANSLATED_SCENE_DEPTH_READBACK,
                "read_depth",
                layout,
            )?;
            let byte_len = pixels
                .checked_mul(4)
                .ok_or_else(|| MetalError::new("depth readback", "output byte length overflow"))?;
            let output = self
                .device
                .newBufferWithLength_options(byte_len, MTLResourceOptions::StorageModeShared)
                .ok_or_else(|| {
                    MetalError::new("newBufferWithLength", "depth output allocation failed")
                })?;
            let threads = pixels.min(4096);
            let domain_bytes = [pixels as u32, threads as u32]
                .into_iter()
                .flat_map(u32::to_ne_bytes)
                .collect::<Vec<_>>();
            let domain_words = domain_bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_le_bytes(*word))
                .collect::<Vec<_>>();
            let domain = self.new_buffer(&domain_words)?;
            let command = self.queue.commandBuffer().ok_or_else(|| {
                MetalError::new(
                    "commandBuffer",
                    "depth readback command buffer creation failed",
                )
            })?;
            let encoder = command.computeCommandEncoder().ok_or_else(|| {
                MetalError::new(
                    "computeCommandEncoder",
                    "depth readback encoder creation failed",
                )
            })?;
            encoder.setComputePipelineState(&pipeline);
            // SAFETY: The texture and buffers belong to this device and live
            // until completion. The kernel writes only pixel indices below
            // domain.x, whose output allocation is exactly pixels words.
            unsafe {
                encoder.setTexture_atIndex(Some(texture), 0);
                encoder.setBuffer_offset_atIndex(Some(&output), 0, 1);
                encoder.setBuffer_offset_atIndex(Some(&domain), 0, 2);
            }
            let width = threads.min(64);
            encoder.dispatchThreads_threadsPerThreadgroup(super::size(threads), super::size(width));
            encoder.endEncoding();
            complete_command(&command)?;
            let mut words = vec![0_u32; pixels];
            // SAFETY: GPU writes are complete, the shared buffer has exactly
            // pixels words and the initialized destination has the same length.
            unsafe {
                copy_nonoverlapping(
                    output.contents().cast::<u32>().as_ptr(),
                    words.as_mut_ptr(),
                    pixels,
                );
            }
            Ok(words.into_iter().map(f32::from_bits).collect())
        })
    }
}

fn validate_translated_scene(
    scene: &TranslatedIndexedScene<'_>,
    legacy: bool,
    extended: &ExtendedTranslatedPass<'_>,
) -> Result<(), MetalError> {
    let invalid = |reason: &str| Err(MetalError::new("translated indexed scene", reason));
    let [width, height] = scene.extent;
    let maximum = if extended.dxbc_viewport.is_some() {
        [crate::dxbc::MAX_DIMENSION; 2]
    } else {
        [MAX_TRANSLATED_SCENE_WIDTH, MAX_TRANSLATED_SCENE_HEIGHT]
    };
    if !(1..=maximum[0]).contains(&width) || !(1..=maximum[1]).contains(&height) {
        return invalid("extent outside the bounded target");
    }
    validate_source(scene.source, &scene.entries)?;
    let declares_ids = scene
        .source
        .contains("device const uint2* system_ids [[buffer(9)]]");
    if extended.dxbc_viewport.is_some()
        && (declares_ids != extended.dxbc_vertex_ids.is_some()
            || extended
                .dxbc_vertex_ids
                .is_some_and(|ids| ids.len() != scene.positions.len()))
    {
        return invalid("DXBC vertex system ID metadata does not match the shader or stream");
    }
    if scene.positions.len() != scene.attributes.len()
        || !(1..=MAX_INDEXED_VERTICES).contains(&scene.positions.len())
        || !(1..=MAX_INDICES).contains(&scene.indices.len())
    {
        return invalid("positions/attributes or indices outside the bounded counts");
    }
    if extended.dxbc_viewport.is_none()
        && scene
            .positions
            .iter()
            .chain(scene.attributes)
            .flatten()
            .any(|value| !value.is_finite())
    {
        return Err(MetalError::new(
            "render input",
            "expected finite vertex data",
        ));
    }
    let count_valid = match extended.raster.topology {
        RefPrimitiveTopology::TriangleList => {
            scene.index_count != 0 && scene.index_count.is_multiple_of(3)
        }
        RefPrimitiveTopology::TriangleStrip => scene.index_count >= 3,
        RefPrimitiveTopology::LineList => {
            scene.index_count != 0 && scene.index_count.is_multiple_of(2)
        }
    };
    if !count_valid
        || extended.raster.primitive_restart
            && extended.raster.topology != RefPrimitiveTopology::TriangleStrip
    {
        return invalid("invalid topology, index count or restart state");
    }
    let end = scene
        .start_index
        .checked_add(scene.index_count)
        .filter(|&end| end <= scene.indices.len())
        .ok_or_else(|| {
            MetalError::new("translated indexed scene", "index range past the buffer")
        })?;
    let native_attributes =
        extended.dxbc_viewport.is_some() && scene.source.contains("[[attribute(0)]]");
    let vertex_count = if native_attributes {
        if scene.instance_count == 0
            || scene.start_instance_location != 0
            || !scene.positions.len().is_multiple_of(scene.instance_count)
        {
            return invalid("invalid native DXBC vertex or instance range");
        }
        scene.positions.len() / scene.instance_count
    } else {
        scene.positions.len()
    };
    for position in scene.start_index..end {
        let index = scene.indices.index(position);
        if index == scene.indices.restart() {
            if extended.raster.primitive_restart {
                continue;
            }
            return invalid("primitive-restart index without restart enabled");
        }
        let vertex = i64::from(index) + i64::from(scene.base_vertex);
        if !(0..vertex_count as i64).contains(&vertex) {
            return invalid("an index fetches a vertex outside the vertex buffers");
        }
    }
    let instance_end = scene
        .start_instance_location
        .checked_add(scene.instance_count)
        .filter(|&end| u32::try_from(end).is_ok())
        .ok_or_else(|| MetalError::new("translated indexed scene", "instance range overflow"))?;
    if scene.instance_count > 1024
        || scene
            .index_count
            .checked_mul(scene.instance_count)
            .is_none_or(|work| work > 65536)
    {
        return invalid("instance count or indexed instance work exceeds bounds");
    }
    if let Some(records) = scene.instances
        && (scene.instance_count != 0 && instance_end > records.len()
            || records.iter().flatten().any(|value| !value.is_finite()))
    {
        return invalid("instance range or data is invalid");
    }
    let mut sampled_slots = [false; 4];
    sampled_slots[0] = scene.texture.is_some();
    for binding in scene.sampled_textures {
        let slot = usize::from(binding.slot);
        if slot >= sampled_slots.len() || sampled_slots[slot] || !binding.lod_bias.is_finite() {
            return invalid("invalid or duplicate sampled texture slot");
        }
        sampled_slots[slot] = true;
    }
    let mut vertex_slots = [false; 4];
    for binding in extended.vertex_textures {
        let slot = usize::from(binding.slot);
        if slot >= vertex_slots.len() || vertex_slots[slot] || !binding.lod_bias.is_finite() {
            return invalid("invalid or duplicate vertex sampled texture slot");
        }
        vertex_slots[slot] = true;
    }
    validate_translated_constants(scene.vertex_constants, extended.dxbc_viewport.is_some())?;
    validate_translated_constants(scene.fragment_constants, extended.dxbc_viewport.is_some())?;
    if legacy
        && let Some(depth) = scene.depth
        && (!(0.0..=1.0).contains(&depth.clear)
            || (!depth.write && depth.compare == DepthCompare::Never))
    {
        return invalid("invalid depth clear or unreachable depth-write state");
    }
    Ok(())
}

fn validate_translated_pass(
    draw: &TranslatedIndexedPass<'_>,
    extended: &ExtendedTranslatedPass<'_>,
) -> Result<(), MetalError> {
    let dxbc = extended.dxbc_viewport.is_some();
    let invalid = |reason| MetalError::new("translated indexed pass", reason);
    let [width, height] = draw.scene.extent;
    let pixels = width * height;
    if draw.colors.len() > 4
        || draw.colors.is_empty() && draw.depth.is_none() && draw.stencil.is_none()
    {
        return Err(invalid(
            "expected at least one attachment and at most four color attachments",
        ));
    }
    if !extended.dxbc_color_formats.is_empty()
        && extended.dxbc_color_formats.len() != draw.colors.len()
    {
        return Err(invalid("DXBC color formats do not match attachments"));
    }
    for (slot, color) in draw.colors.iter().enumerate() {
        match color.load {
            TranslatedLoad::Load(bytes) if bytes.len() != pixels * extended.color_bytes(slot) => {
                return Err(invalid("color load has incorrect byte length"));
            }
            TranslatedLoad::Clear(_) if !extended.dxbc_color_formats.is_empty() => {
                return Err(invalid("typed DXBC clear requires packed attachment bytes"));
            }
            _ => {}
        }
    }
    if draw.writes_depth && draw.depth.is_none() {
        return Err(invalid("shader depth output needs a depth attachment"));
    }
    if let Some(depth) = draw.depth {
        let valid = |value: &f32| (0.0..=1.0).contains(value);
        let valid_load = match depth.load {
            TranslatedLoad::Clear(value) => valid(&value),
            TranslatedLoad::Load(values) => values.len() == pixels && values.iter().all(valid),
        };
        if !valid_load {
            return Err(invalid("invalid depth clear or load image"));
        }
    }
    if let Some(stencil) = draw.stencil
        && let TranslatedLoad::Load(bytes) = stencil.load
        && bytes.len() != pixels
    {
        return Err(invalid("stencil load has incorrect byte length"));
    }
    if let Some([left, top, right, bottom]) = draw.scissor
        && (left > right || top > bottom || right > width || bottom > height)
    {
        return Err(invalid("scissor outside target or reversed"));
    }
    for (bindings, expected) in [
        (
            draw.scene.vertex_constants,
            draw.vertex_constant_buffer_bytes,
        ),
        (
            draw.scene.fragment_constants,
            draw.fragment_constant_buffer_bytes,
        ),
    ] {
        for (slot, required) in expected.into_iter().enumerate() {
            let actual = bindings
                .iter()
                .find(|binding| usize::from(binding.slot) == slot)
                .map_or(0, |binding| binding.bytes.len());
            let valid_extent = if dxbc {
                required <= 65536 && required.is_multiple_of(16) && actual == required
            } else {
                required <= MAX_TRANSLATED_CONSTANT_BUFFER_BYTES
                    && actual == required.next_multiple_of(256)
            };
            if !valid_extent {
                return Err(invalid(
                    "constant buffer length or stage differs from compiler metadata",
                ));
            }
        }
    }
    Ok(())
}

fn validate_translated_constants(
    constants: &[TranslatedConstantBuffer<'_>],
    dxbc: bool,
) -> Result<(), MetalError> {
    let mut seen = [false; 4];
    for binding in constants {
        let slot = usize::from(binding.slot);
        if slot >= 4 || seen[slot] {
            return Err(MetalError::new(
                "translated indexed scene",
                "constant buffers must use unique logical b0-b3 slots",
            ));
        }
        seen[slot] = true;
        let len = binding.bytes.len();
        let valid = if dxbc {
            (16..=65536).contains(&len) && len.is_multiple_of(16)
        } else {
            (256..=MAX_TRANSLATED_CONSTANT_BUFFER_BYTES).contains(&len) && len.is_multiple_of(256)
        };
        if !valid {
            return Err(MetalError::new(
                "translated indexed scene",
                "constant buffer length outside the selected profile",
            ));
        }
    }
    Ok(())
}

fn translated_scene_key(scene: &TranslatedIndexedScene<'_>) -> Result<PipelineKey, MetalError> {
    let mut vertex = BindingLayout::empty().with_buffer(0)?.with_buffer(1)?;
    for binding in scene.vertex_constants {
        vertex = vertex.with_buffer(usize::from(binding.slot) + 2)?;
    }
    if scene.instances.is_some() {
        vertex = vertex.with_buffer(6)?;
    }
    let mut fragment = BindingLayout::empty();
    for binding in scene.fragment_constants {
        fragment = fragment.with_buffer(usize::from(binding.slot))?;
    }
    if scene.texture.is_some() {
        fragment = fragment.with_texture(0)?.with_sampler(0)?;
    }
    for binding in scene.sampled_textures {
        fragment = fragment
            .with_texture(usize::from(binding.slot))?
            .with_sampler(usize::from(binding.slot))?;
    }
    Ok(PipelineKey::render(
        (ShaderIdentity::new(scene.source, scene.entries[0]), vertex),
        (
            ShaderIdentity::new(scene.source, scene.entries[1]),
            fragment,
        ),
        Specialization::current(crate::archive::current_shader_validation()),
        AttachmentKey {
            color_formats: [RGBA8_FORMAT_ID, 0, 0, 0],
            color_count: 1,
            depth_format: u16::from(scene.depth.is_some()),
            sample_count: 1,
            blend: 0,
        },
    ))
}

fn validate_translated_reflection(
    scene: &TranslatedIndexedScene<'_>,
    reflection: &MTLAutoreleasedRenderPipelineReflection,
    system_bindings: TranslatedSystemBindings,
    extended: &ExtendedTranslatedPass<'_>,
    vertex_lod: bool,
    vertex_fault: bool,
) -> Result<(), MetalError> {
    let mut vertex_constants = [false; 4];
    for binding in scene.vertex_constants {
        vertex_constants[usize::from(binding.slot)] = true;
    }
    let native_attributes =
        extended.dxbc_viewport.is_some() && scene.source.contains("[[attribute(0)]]");
    for index in 0..reflection.vertexBindings().count() {
        let binding = reflection.vertexBindings().objectAtIndex(index);
        let slot = binding.index();
        let name = binding.name().to_string();
        let kind = binding.r#type();
        let read_only = binding.access() == MTLBindingAccess::ReadOnly;
        let supported = if extended.dxbc_viewport.is_some()
            && (name == "system_ids" || kind == MTLBindingType::Buffer && slot == 9)
        {
            extended.dxbc_vertex_ids.is_some()
                && name == "system_ids"
                && kind == MTLBindingType::Buffer
                && slot == 9
                && read_only
        } else if native_attributes
            && kind == MTLBindingType::Buffer
            && (DXBC_ATTRIBUTE_BUFFER_START..DXBC_ATTRIBUTE_BUFFER_START + 8).contains(&slot)
        {
            read_only
        } else if name == "extra_registers" || kind == MTLBindingType::Buffer && slot == 17 {
            !native_attributes
                && name == "extra_registers"
                && kind == MTLBindingType::Buffer
                && slot == 17
                && read_only
                && extended
                    .dxbc_stage_bindings
                    .is_some_and(|bindings| !bindings.extra_vertex_registers.is_empty())
        } else if kind == MTLBindingType::Buffer
            && (10..17).contains(&slot)
            && extended.dxbc_stage_bindings.is_some()
        {
            read_only
                && extended
                    .dxbc_stage_bindings
                    .is_some_and(|bindings| !bindings.vertex_constants[slot - 9].is_empty())
        } else if name == "xenora_sampling_fault" || kind == MTLBindingType::Buffer && slot == 8 {
            vertex_fault
                && kind == MTLBindingType::Buffer
                && slot == 8
                && name == "xenora_sampling_fault"
                && binding.access() == MTLBindingAccess::ReadWrite
        } else if name == "xenora_lod_bias" || kind == MTLBindingType::Buffer && slot == 7 {
            vertex_lod
                && kind == MTLBindingType::Buffer
                && slot == 7
                && name == "xenora_lod_bias"
                && read_only
        } else if !binding.isUsed() {
            continue;
        } else {
            read_only
                && match kind {
                    MTLBindingType::Buffer
                        if extended.dxbc_stage_bindings.is_some()
                            && DXBC_VERTEX_SRV_SLOTS.contains(&slot) =>
                    {
                        extended.dxbc_stage_bindings.is_some_and(|bindings| {
                            DXBC_VERTEX_SRV_SLOTS
                                .iter()
                                .position(|&binding| binding == slot)
                                .is_some_and(|index| !bindings.vertex_buffers[index].is_empty())
                        })
                    }
                    MTLBindingType::Buffer => {
                        (!native_attributes && slot <= 1)
                            || (2..6).contains(&slot) && vertex_constants[slot - 2]
                            || slot == 6 && scene.instances.is_some()
                    }
                    MTLBindingType::Texture if extended.dxbc_stage_bindings.is_some() => extended
                        .dxbc_stage_bindings
                        .and_then(|bindings| bindings.vertex_textures.get(slot))
                        .and_then(|texture| *texture)
                        .is_some_and(|texture| reflected_texture_matches(&binding, texture, true)),
                    MTLBindingType::Sampler if extended.dxbc_stage_bindings.is_some() => {
                        extended.dxbc_stage_bindings.is_some_and(|bindings| {
                            bindings
                                .vertex_samplers
                                .get(slot)
                                .is_some_and(Option::is_some)
                        })
                    }
                    MTLBindingType::Texture => extended
                        .vertex_textures
                        .iter()
                        .find(|resource| usize::from(resource.slot) == slot)
                        .is_some_and(|resource| {
                            reflected_texture_matches(
                                &binding,
                                resource.texture,
                                extended.strict_texture_types,
                            )
                        }),
                    MTLBindingType::Sampler => extended
                        .vertex_textures
                        .iter()
                        .any(|resource| usize::from(resource.slot) == slot),
                    _ => false,
                }
        };
        if !supported {
            return Err(MetalError::new(
                "validate render reflection",
                format!("vertex binding {slot} is outside the translated scene contract"),
            ));
        }
    }
    let mut fragment_constants = [false; 4];
    for binding in scene.fragment_constants {
        fragment_constants[usize::from(binding.slot)] = true;
    }
    let has_sampled_slot = |slot| {
        scene.texture.is_some() && slot == 0
            || scene
                .sampled_textures
                .iter()
                .any(|binding| usize::from(binding.slot) == slot)
    };
    for index in 0..reflection.fragmentBindings().count() {
        let binding = reflection.fragmentBindings().objectAtIndex(index);
        let slot = binding.index();
        let supported = if extended.dxbc_viewport.is_some()
            && binding.r#type() == MTLBindingType::Buffer
            && slot == 18
        {
            binding.name().to_string() == "dxbc_depth_range"
                && binding.access() == MTLBindingAccess::ReadOnly
        } else if let Some(bindings) = extended.dxbc_stage_bindings {
            if !binding.isUsed() {
                continue;
            }
            if binding.r#type() == MTLBindingType::Buffer && slot < 8 {
                binding.name().to_string() == format!("output_{slot}")
                    && binding.access() == MTLBindingAccess::ReadWrite
                    && !bindings.pixel_uavs[slot].is_empty()
            } else {
                binding.access() == MTLBindingAccess::ReadOnly
                    && match binding.r#type() {
                        MTLBindingType::Texture => bindings
                            .textures
                            .get(slot)
                            .and_then(|texture| *texture)
                            .or_else(|| {
                                scene
                                    .sampled_textures
                                    .iter()
                                    .find(|resource| usize::from(resource.slot) == slot)
                                    .map(|resource| resource.texture)
                            })
                            .or_else(|| {
                                if slot == 0 {
                                    scene.texture.map(|(texture, _)| texture.raw())
                                } else {
                                    None
                                }
                            })
                            .is_some_and(|texture| {
                                reflected_texture_matches(&binding, texture, true)
                            }),
                        MTLBindingType::Sampler => {
                            bindings.samplers.get(slot).is_some_and(Option::is_some)
                                || has_sampled_slot(slot)
                        }
                        MTLBindingType::Buffer if (10..18).contains(&slot) => {
                            !bindings.pixel_constants[slot - 10].is_empty()
                        }
                        MTLBindingType::Buffer if (19..27).contains(&slot) => {
                            !bindings.pixel_buffers[slot - 19].is_empty()
                        }
                        _ => false,
                    }
            }
        } else if let Some(supported) = system_bindings.validate_reserved(&binding) {
            supported
        } else if !binding.isUsed() {
            continue;
        } else {
            binding.access() == MTLBindingAccess::ReadOnly
                && match binding.r#type() {
                    MTLBindingType::Buffer => slot < 4 && fragment_constants[slot],
                    MTLBindingType::Texture => scene
                        .sampled_textures
                        .iter()
                        .find(|resource| usize::from(resource.slot) == slot)
                        .map(|resource| resource.texture)
                        .or_else(|| {
                            if slot == 0 {
                                scene.texture.map(|(texture, _)| texture.raw())
                            } else {
                                None
                            }
                        })
                        .is_some_and(|texture| {
                            reflected_texture_matches(
                                &binding,
                                texture,
                                extended.strict_texture_types,
                            )
                        }),
                    MTLBindingType::Sampler => has_sampled_slot(slot),
                    _ => false,
                }
        };
        if !supported {
            return Err(MetalError::new(
                "validate render reflection",
                format!("fragment binding {slot} is outside the translated scene contract"),
            ));
        }
    }
    Ok(())
}

fn reflected_texture_matches(
    binding: &ProtocolObject<dyn MTLBinding>,
    texture: &ProtocolObject<dyn MTLTexture>,
    strict_float: bool,
) -> bool {
    let Some(protocol) = <dyn MTLTextureBinding>::protocol() else {
        return false;
    };
    if !binding.conformsToProtocol(protocol) {
        return false;
    }
    // SAFETY: The Objective-C runtime verified the binding conforms to the
    // MTLTextureBinding protocol. ProtocolObject is a representation of the
    // same underlying object regardless of its protocol parameter.
    let binding = unsafe {
        NonNull::from(binding)
            .cast::<ProtocolObject<dyn MTLTextureBinding>>()
            .as_ref()
    };
    binding.textureType() == texture.textureType()
        && binding.isDepthTexture() == (texture.pixelFormat() == MTLPixelFormat::Depth32Float)
        && (!strict_float || binding.textureDataType() == MTLDataType::Float)
}

fn whole(width: usize, height: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height,
            depth: 1,
        },
    }
}

/// A blend factor, as Metal defines it for the RGB and the alpha channel.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BlendFactor {
    Zero,
    One,
    SourceColor,
    OneMinusSourceColor,
    SourceAlpha,
    OneMinusSourceAlpha,
    DestinationColor,
    OneMinusDestinationColor,
    DestinationAlpha,
    OneMinusDestinationAlpha,
}

impl BlendFactor {
    fn metal(self) -> MTLBlendFactor {
        match self {
            Self::Zero => MTLBlendFactor::Zero,
            Self::One => MTLBlendFactor::One,
            Self::SourceColor => MTLBlendFactor::SourceColor,
            Self::OneMinusSourceColor => MTLBlendFactor::OneMinusSourceColor,
            Self::SourceAlpha => MTLBlendFactor::SourceAlpha,
            Self::OneMinusSourceAlpha => MTLBlendFactor::OneMinusSourceAlpha,
            Self::DestinationColor => MTLBlendFactor::DestinationColor,
            Self::OneMinusDestinationColor => MTLBlendFactor::OneMinusDestinationColor,
            Self::DestinationAlpha => MTLBlendFactor::DestinationAlpha,
            Self::OneMinusDestinationAlpha => MTLBlendFactor::OneMinusDestinationAlpha,
        }
    }
}

/// A blend operation combining the weighted source and destination; `Min`
/// and `Max` take the unweighted values and ignore the factors.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BlendOperation {
    Add,
    Subtract,
    ReverseSubtract,
    Min,
    Max,
}

impl BlendOperation {
    fn metal(self) -> MTLBlendOperation {
        match self {
            Self::Add => MTLBlendOperation::Add,
            Self::Subtract => MTLBlendOperation::Subtract,
            Self::ReverseSubtract => MTLBlendOperation::ReverseSubtract,
            Self::Min => MTLBlendOperation::Min,
            Self::Max => MTLBlendOperation::Max,
        }
    }
}

/// Separate RGB and alpha blend equations of one draw.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BlendState {
    pub source_rgb: BlendFactor,
    pub destination_rgb: BlendFactor,
    pub rgb_operation: BlendOperation,
    pub source_alpha: BlendFactor,
    pub destination_alpha: BlendFactor,
    pub alpha_operation: BlendOperation,
}

/// The colour channels a draw writes; the others keep the stored value.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ColorWriteMask {
    pub red: bool,
    pub green: bool,
    pub blue: bool,
    pub alpha: bool,
}

impl ColorWriteMask {
    pub const ALL: Self = Self {
        red: true,
        green: true,
        blue: true,
        alpha: true,
    };

    fn metal(self) -> MTLColorWriteMask {
        [
            (self.red, MTLColorWriteMask::Red),
            (self.green, MTLColorWriteMask::Green),
            (self.blue, MTLColorWriteMask::Blue),
            (self.alpha, MTLColorWriteMask::Alpha),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(MTLColorWriteMask::None, |mask, (_, bit)| mask | bit)
    }
}

/// One flat-coloured triangle of a blend pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlendDraw {
    pub positions: [[f32; 4]; 3],
    pub color: [u8; 4],
    /// `None` disables blending: the source replaces the masked channels.
    pub blend: Option<BlendState>,
    pub write_mask: ColorWriteMask,
}

/// An offscreen pass of up to 16 triangles drawn in order into a cleared
/// RGBA8Unorm target without depth attachment.
#[derive(Clone, Copy, Debug)]
pub struct BlendPass<'a> {
    pub extent: [usize; 2],
    pub clear_color: [u8; 4],
    pub draws: &'a [BlendDraw],
}

impl NativeCompute {
    /// Draw a blended, write-masked offscreen pass and read back its colour.
    ///
    /// Blend state and write mask are pipeline state in Metal, so each draw
    /// gets its own pipeline built from exactly the draw's settings.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid extent, too many draws, non-finite
    /// positions, or Metal setup or execution failure.
    pub fn render_blend(&self, pass: &BlendPass<'_>) -> Result<Vec<u8>, MetalError> {
        let [width, height] = pass.extent;
        let pixels = width
            .checked_mul(height)
            .filter(|&count| (1..=MAX_PIXELS).contains(&count))
            .ok_or_else(|| MetalError::new("render bounds", "expected 1..=4096 pixels"))?;
        if pass.draws.len() > MAX_DEPTH_DRAWS {
            return Err(MetalError::new("blend pass", "expected at most 16 draws"));
        }
        if pass
            .draws
            .iter()
            .flat_map(|draw| draw.positions.as_flattened())
            .any(|value| !value.is_finite())
        {
            return Err(MetalError::new(
                "render input",
                "expected finite vertex data",
            ));
        }

        autoreleasepool(|_| {
            let pipelines = pass
                .draws
                .iter()
                .map(|draw| self.blend_pipeline(draw))
                .collect::<Result<Vec<_>, _>>()?;
            let color = self.new_target(
                PIXEL_FORMAT,
                width,
                height,
                MTLStorageMode::Shared,
                MTLTextureUsage::RenderTarget,
            )?;
            let pass_descriptor = MTLRenderPassDescriptor::renderPassDescriptor();
            // SAFETY: Slot zero is the only color attachment for this pass.
            let attachment = unsafe {
                pass_descriptor
                    .colorAttachments()
                    .objectAtIndexedSubscript(0)
            };
            attachment.setTexture(Some(&color));
            attachment.setLoadAction(MTLLoadAction::Clear);
            let [red, green, blue, alpha] = pass.clear_color.map(|value| f64::from(value) / 255.0);
            attachment.setClearColor(MTLClearColor {
                red,
                green,
                blue,
                alpha,
            });
            attachment.setStoreAction(MTLStoreAction::Store);
            let words: Vec<u32> = pass
                .draws
                .iter()
                .flat_map(|draw| draw.positions.as_flattened())
                .map(|value| value.to_bits())
                .collect();
            let positions = (!words.is_empty())
                .then(|| self.new_buffer(&words))
                .transpose()?;
            let command = self.queue.commandBuffer().ok_or_else(|| {
                MetalError::new("commandBuffer", "render command buffer creation failed")
            })?;
            let encoder = command
                .renderCommandEncoderWithDescriptor(&pass_descriptor)
                .ok_or_else(|| {
                    MetalError::new(
                        "renderCommandEncoderWithDescriptor",
                        "render encoder creation failed",
                    )
                })?;
            encoder.setViewport(MTLViewport {
                originX: 0.0,
                originY: 0.0,
                width: width as f64,
                height: height as f64,
                znear: 0.0,
                zfar: 1.0,
            });
            for (index, (draw, pipeline)) in pass.draws.iter().zip(&pipelines).enumerate() {
                encoder.setRenderPipelineState(pipeline);
                let rgba = draw.color.map(|value| f32::from(value) / 255.0);
                // SAFETY: The position buffer holds three float4s per draw and
                // the vertex stage reads only this draw's three. The fragment
                // constant is copied by Metal and matches the declared float4.
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(positions.as_deref(), index * 48, 0);
                    encoder.setFragmentBytes_length_atIndex(
                        NonNull::from(&rgba).cast(),
                        size_of_val(&rgba),
                        0,
                    );
                    encoder.drawPrimitives_vertexStart_vertexCount(
                        MTLPrimitiveType::Triangle,
                        0,
                        3,
                    );
                }
            }
            encoder.endEncoding();
            complete_command(&command)?;

            let mut output = vec![0; pixels * 4];
            // SAFETY: GPU writes have completed, and the initialized output
            // allocation fits the entire shared texture with tightly packed rows.
            unsafe {
                color.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(output.as_mut_slice()).cast(),
                    width * 4,
                    whole(width, height),
                    0,
                );
            }
            Ok(output)
        })
    }

    /// The cached pipeline of one draw's blend equation and write mask.
    fn blend_pipeline(
        &self,
        draw: &BlendDraw,
    ) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, MetalError> {
        let key = fixture_pipeline_key("depth_flat", false, false, blend_bits(draw))?;
        self.cached_render_pipeline(key, DEPTH_SOURCE, ["depth_vertex", "depth_flat"], || {
            let descriptor = self.fixture_descriptor("depth_flat")?;
            // SAFETY: Slot zero is the only color attachment for this pipeline.
            let attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
            attachment.setWriteMask(draw.write_mask.metal());
            attachment.setBlendingEnabled(draw.blend.is_some());
            if let Some(blend) = draw.blend {
                attachment.setSourceRGBBlendFactor(blend.source_rgb.metal());
                attachment.setDestinationRGBBlendFactor(blend.destination_rgb.metal());
                attachment.setRgbBlendOperation(blend.rgb_operation.metal());
                attachment.setSourceAlphaBlendFactor(blend.source_alpha.metal());
                attachment.setDestinationAlphaBlendFactor(blend.destination_alpha.metal());
                attachment.setAlphaBlendOperation(blend.alpha_operation.metal());
            }
            self.build_fixture_pipeline(&descriptor)
        })
    }
}

/// The key of a translated or hosted RGBA8 triangle pipeline: positions and
/// colours at vertex buffers 0 and 1, and optionally a texture and sampler.
fn rgba8_pipeline_key(
    source: &str,
    entries: [&str; 2],
    targets: usize,
    sampled: bool,
) -> Result<PipelineKey, MetalError> {
    let mut fragment = BindingLayout::empty();
    if sampled {
        fragment = fragment.with_texture(0)?.with_sampler(0)?;
    }
    let mut color_formats = [0_u16; 4];
    color_formats[..targets].fill(RGBA8_FORMAT_ID);
    Ok(PipelineKey::render(
        (
            ShaderIdentity::new(source, entries[0]),
            BindingLayout::empty().with_buffer(0)?.with_buffer(1)?,
        ),
        (ShaderIdentity::new(source, entries[1]), fragment),
        Specialization::current(crate::archive::current_shader_validation()),
        AttachmentKey {
            color_formats,
            color_count: targets as u8,
            depth_format: 0,
            sample_count: 1,
            blend: 0,
        },
    ))
}

/// The key of a [`DEPTH_SOURCE`] pipeline.
fn fixture_pipeline_key(
    entry: &str,
    textured: bool,
    depth: bool,
    blend: u64,
) -> Result<PipelineKey, MetalError> {
    let mut fragment = BindingLayout::empty().with_buffer(0)?;
    if textured {
        fragment = fragment.with_texture(0)?;
    }
    Ok(PipelineKey::render(
        (
            ShaderIdentity::new(DEPTH_SOURCE, "depth_vertex"),
            BindingLayout::empty().with_buffer(0)?,
        ),
        (ShaderIdentity::new(DEPTH_SOURCE, entry), fragment),
        Specialization::current(crate::archive::current_shader_validation()),
        AttachmentKey {
            color_formats: [RGBA8_FORMAT_ID, 0, 0, 0],
            color_count: 1,
            depth_format: u16::from(depth),
            sample_count: 1,
            blend,
        },
    ))
}

/// An exact, nonzero encoding of a blend draw's attachment state: the write
/// mask in bits 0 to 3, a set bit 4, then the blend flag and equation.
fn blend_bits(draw: &BlendDraw) -> u64 {
    let mut bits = draw.write_mask.metal().0 as u64 | 1 << 4;
    if let Some(blend) = draw.blend {
        bits |= 1 << 5;
        for (shift, value) in [
            (8, blend.source_rgb.metal().0),
            (16, blend.destination_rgb.metal().0),
            (24, blend.rgb_operation.metal().0),
            (32, blend.source_alpha.metal().0),
            (40, blend.destination_alpha.metal().0),
            (48, blend.alpha_operation.metal().0),
        ] {
            bits |= (value as u64) << shift;
        }
    }
    bits
}

#[cfg(test)]
mod translated_binding_tests {
    use super::TranslatedSystemBindings;

    #[test]
    fn compiler_declarations_require_bindings_even_without_reflection() {
        let source = r"
            device const float4* instances [[buffer(6)]],
            texture2d<float, access::sample> tex0 [[texture(0)]],
            texture2d<float, access::sample> tex1 [[texture(1)]],
            sampler samp0 [[sampler(0)]],
            sampler xenora_gather_sampler1 [[sampler(5)]],
            constant float* xenora_lod_bias [[buffer(4)]],
            device atomic_uint* xenora_sampling_fault [[buffer(5)]]
        ";
        let bindings = TranslatedSystemBindings::declared(source).unwrap();
        assert!(bindings.lod_bias);
        assert!(bindings.sampling_fault);
        assert_eq!(bindings.gather_sampler_mask, 0b0010);
        assert_eq!(bindings.texture_mask, 0b0011);
        assert_eq!(bindings.sampler_mask, 0b0001);
        assert!(bindings.instances);
        assert!(bindings.validate_available(0b0011, true).is_ok());
        assert!(bindings.validate_available(0b0001, true).is_err());
        assert!(bindings.validate_available(0b0010, true).is_err());
        assert!(bindings.validate_available(0b0011, false).is_err());
    }

    #[test]
    fn reserved_bindings_must_have_exact_abi_declarations() {
        for source in [
            "constant float* xenora_lod_bias [[buffer(3)]]",
            "device atomic_uint* xenora_sampling_fault [[buffer(4)]]",
            "sampler xenora_gather_sampler1 [[sampler(4)]]",
            "sampler xenora_gather_sampler4 [[sampler(8)]]",
        ] {
            assert!(
                TranslatedSystemBindings::declared(source).is_err(),
                "{source}"
            );
        }
    }
}

/// Supported render-target pixel formats for prepared native Metal pipelines.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PreparedRenderTargetFormat {
    Rgba8Unorm,
    Bgra8Unorm,
    Rgba16Float,
    R8Unorm,
    Rgba8Srgb,
    Bgra8Srgb,
    Rgb10A2Unorm,
    Rg11B10Float,
}

impl PreparedRenderTargetFormat {
    pub const fn phoenix_v366_bpp(self) -> usize {
        match self {
            Self::Rgba16Float => 8,
            Self::R8Unorm => 1,
            _ => 4,
        }
    }
    /// Map a documented `DXGI_FORMAT` code to a Metal render-target format.
    #[must_use]
    pub const fn from_dxgi(format: u32) -> Option<Self> {
        match format {
            28 => Some(Self::Rgba8Unorm),
            87 => Some(Self::Bgra8Unorm),
            10 => Some(Self::Rgba16Float),
            61 => Some(Self::R8Unorm),
            29 => Some(Self::Rgba8Srgb),
            91 => Some(Self::Bgra8Srgb),
            24 => Some(Self::Rgb10A2Unorm),
            26 => Some(Self::Rg11B10Float),
            _ => None,
        }
    }

    const fn metal(self) -> MTLPixelFormat {
        match self {
            Self::Rgba8Unorm => MTLPixelFormat::RGBA8Unorm,
            Self::Bgra8Unorm => MTLPixelFormat::BGRA8Unorm,
            Self::Rgba16Float => MTLPixelFormat::RGBA16Float,
            Self::R8Unorm => MTLPixelFormat::R8Unorm,
            Self::Rgba8Srgb => MTLPixelFormat::RGBA8Unorm_sRGB,
            Self::Bgra8Srgb => MTLPixelFormat::BGRA8Unorm_sRGB,
            Self::Rgb10A2Unorm => MTLPixelFormat::RGB10A2Unorm,
            Self::Rg11B10Float => MTLPixelFormat::RG11B10Float,
        }
    }
}

/// Supported depth/stencil attachment formats for prepared native Metal pipelines.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PreparedDepthFormat {
    None,
    Depth32Float,
    Depth24UnormStencil8,
    Depth32FloatStencil8,
}

impl PreparedDepthFormat {
    /// Map a documented `DXGI_FORMAT` code to a Metal depth/stencil format.
    #[must_use]
    pub const fn from_dxgi(format: u32) -> Option<Self> {
        match format {
            0 => Some(Self::None),
            40 => Some(Self::Depth32Float),
            45 => Some(Self::Depth24UnormStencil8),
            20 => Some(Self::Depth32FloatStencil8),
            _ => None,
        }
    }

    const fn metal(self) -> MTLPixelFormat {
        match self {
            Self::None => MTLPixelFormat::Invalid,
            Self::Depth32Float => MTLPixelFormat::Depth32Float,
            Self::Depth24UnormStencil8 => MTLPixelFormat::Depth24Unorm_Stencil8,
            Self::Depth32FloatStencil8 => MTLPixelFormat::Depth32Float_Stencil8,
        }
    }
}

/// Per-attachment blend and write-mask state for a prepared Metal pipeline.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PreparedBlendAttachment {
    pub blend: Option<BlendState>,
    pub write_mask: ColorWriteMask,
}

impl Default for PreparedBlendAttachment {
    fn default() -> Self {
        Self {
            blend: None,
            write_mask: ColorWriteMask::ALL,
        }
    }
}

/// Description used to compile, validate, and cache a native `MTLRenderPipelineState`.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PreparedPipelineDesc {
    pub msl: String,
    pub entries: [String; 2],
    pub color_formats: Vec<PreparedRenderTargetFormat>,
    pub depth_format: PreparedDepthFormat,
    pub sample_count: u32,
    pub attachments: Vec<PreparedBlendAttachment>,
}

impl PreparedPipelineDesc {
    /// Construct a default single-RGBA8Unorm pipeline description for compiled MSL.
    #[must_use]
    pub fn single_rgba8(msl: String, vertex_entry: &str, fragment_entry: &str) -> Self {
        Self {
            msl,
            entries: [vertex_entry.to_string(), fragment_entry.to_string()],
            color_formats: vec![PreparedRenderTargetFormat::Rgba8Unorm],
            depth_format: PreparedDepthFormat::None,
            sample_count: 1,
            attachments: vec![PreparedBlendAttachment::default()],
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct PreparedPipelineKey {
    msl: String,
    entries: [String; 2],
    color_formats: Vec<PreparedRenderTargetFormat>,
    depth_format: PreparedDepthFormat,
    sample_count: u32,
    attachments: Vec<PreparedBlendAttachment>,
}

/// A compiled and validated native `MTLRenderPipelineState` with reflected binding slots.
pub struct PreparedRenderPipeline {
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    pub color_formats: Vec<PreparedRenderTargetFormat>,
    pub depth_format: PreparedDepthFormat,
    pub sample_count: u32,
    pub vertex_buffer_slots: Vec<u8>,
    pub fragment_buffer_slots: Vec<u8>,
    pub vertex_texture_slots: Vec<u8>,
    pub vertex_sampler_slots: Vec<u8>,
    pub fragment_texture_slots: Vec<u8>,
    pub fragment_sampler_slots: Vec<u8>,
}

// SAFETY: Metal pipeline state objects are immutable once created and safe to share across threads.
unsafe impl Send for PreparedRenderPipeline {}
// SAFETY: Metal pipeline state objects are immutable once created and safe to share across threads.
unsafe impl Sync for PreparedRenderPipeline {}

impl std::fmt::Debug for PreparedRenderPipeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedRenderPipeline")
            .field("color_formats", &self.color_formats)
            .field("depth_format", &self.depth_format)
            .field("sample_count", &self.sample_count)
            .field("vertex_buffer_slots", &self.vertex_buffer_slots)
            .field("fragment_buffer_slots", &self.fragment_buffer_slots)
            .field("fragment_texture_slots", &self.fragment_texture_slots)
            .field("fragment_sampler_slots", &self.fragment_sampler_slots)
            .finish()
    }
}

fn collect_binding_slots(
    bindings: &objc2_foundation::NSArray<ProtocolObject<dyn MTLBinding>>,
    kind: MTLBindingType,
) -> Vec<u8> {
    let mut slots = Vec::new();
    for binding in bindings {
        if binding.r#type() == kind && binding.isUsed() {
            if let Ok(slot) = u8::try_from(binding.index()) {
                slots.push(slot);
            }
        }
    }
    slots.sort_unstable();
    slots.dedup();
    slots
}

impl NativeCompute {
    /// Compile MSL, resolve entry points, build an `MTLRenderPipelineState` with
    /// reflection, and cache it by full pipeline state identity.
    pub fn prepare_render_pipeline(
        &self,
        desc: &PreparedPipelineDesc,
    ) -> Result<std::sync::Arc<PreparedRenderPipeline>, MetalError> {
        if !(1..=8).contains(&desc.color_formats.len()) {
            return Err(MetalError::new(
                "prepare_render_pipeline",
                "expected 1..=8 color attachments",
            ));
        }
        if !desc.attachments.is_empty() && desc.attachments.len() != desc.color_formats.len() {
            return Err(MetalError::new(
                "prepare_render_pipeline",
                "attachment blend state count must match color format count",
            ));
        }
        if desc.sample_count == 0
            || !self
                .device
                .supportsTextureSampleCount(desc.sample_count as usize)
        {
            return Err(MetalError::new(
                "prepare_render_pipeline",
                format!("unsupported sample count {}", desc.sample_count),
            ));
        }
        let entries_ref = [desc.entries[0].as_str(), desc.entries[1].as_str()];
        validate_source(&desc.msl, &entries_ref)?;

        let key = PreparedPipelineKey {
            msl: desc.msl.clone(),
            entries: desc.entries.clone(),
            color_formats: desc.color_formats.clone(),
            depth_format: desc.depth_format,
            sample_count: desc.sample_count,
            attachments: if desc.attachments.is_empty() {
                vec![PreparedBlendAttachment::default(); desc.color_formats.len()]
            } else {
                desc.attachments.clone()
            },
        };

        {
            let cache = self
                .prepared_render_pipelines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(hit) = cache.get(&key) {
                return Ok(std::sync::Arc::clone(hit));
            }
        }

        let prepared = autoreleasepool(|_| -> Result<PreparedRenderPipeline, MetalError> {
            let options = compile_options()?;
            let library = self.compile_library(&desc.msl, &options)?;
            let vertex = find_function(&library, &desc.entries[0])?;
            let fragment = find_function(&library, &desc.entries[1])?;
            let descriptor = MTLRenderPipelineDescriptor::new();
            descriptor.setVertexFunction(Some(&vertex));
            descriptor.setFragmentFunction(Some(&fragment));
            descriptor.setRasterSampleCount(desc.sample_count as usize);

            for (index, format) in desc.color_formats.iter().enumerate() {
                // SAFETY: color_formats.len() is validated to be in 1..=8.
                let attachment = unsafe {
                    descriptor
                        .colorAttachments()
                        .objectAtIndexedSubscript(index)
                };
                attachment.setPixelFormat(format.metal());
                let blend_cfg = key.attachments[index];
                attachment.setWriteMask(blend_cfg.write_mask.metal());
                attachment.setBlendingEnabled(blend_cfg.blend.is_some());
                if let Some(blend) = blend_cfg.blend {
                    attachment.setSourceRGBBlendFactor(blend.source_rgb.metal());
                    attachment.setDestinationRGBBlendFactor(blend.destination_rgb.metal());
                    attachment.setRgbBlendOperation(blend.rgb_operation.metal());
                    attachment.setSourceAlphaBlendFactor(blend.source_alpha.metal());
                    attachment.setDestinationAlphaBlendFactor(blend.destination_alpha.metal());
                    attachment.setAlphaBlendOperation(blend.alpha_operation.metal());
                }
            }

            if desc.depth_format != PreparedDepthFormat::None {
                descriptor.setDepthAttachmentPixelFormat(desc.depth_format.metal());
                if matches!(
                    desc.depth_format,
                    PreparedDepthFormat::Depth24UnormStencil8
                        | PreparedDepthFormat::Depth32FloatStencil8
                ) {
                    descriptor.setStencilAttachmentPixelFormat(desc.depth_format.metal());
                }
            }

            let mut reflection: Option<Retained<MTLAutoreleasedRenderPipelineReflection>> = None;
            let pipeline = self
                .device
                .newRenderPipelineStateWithDescriptor_options_reflection_error(
                    &descriptor,
                    MTLPipelineOption::BindingInfo,
                    Some(&mut reflection),
                )
                .map_err(|error| {
                    MetalError::new(
                        "newRenderPipelineStateWithDescriptor",
                        error.localizedDescription().to_string(),
                    )
                })?;
            let reflection = reflection.ok_or_else(|| {
                MetalError::new(
                    "newRenderPipelineStateWithDescriptor",
                    "pipeline reflection was unavailable",
                )
            })?;
            verify_render_validation(&pipeline)?;

            let vertex_buffer_slots =
                collect_binding_slots(&reflection.vertexBindings(), MTLBindingType::Buffer);
            let fragment_buffer_slots =
                collect_binding_slots(&reflection.fragmentBindings(), MTLBindingType::Buffer);
            let vertex_texture_slots =
                collect_binding_slots(&reflection.vertexBindings(), MTLBindingType::Texture);
            let vertex_sampler_slots =
                collect_binding_slots(&reflection.vertexBindings(), MTLBindingType::Sampler);
            let fragment_texture_slots =
                collect_binding_slots(&reflection.fragmentBindings(), MTLBindingType::Texture);
            let fragment_sampler_slots =
                collect_binding_slots(&reflection.fragmentBindings(), MTLBindingType::Sampler);

            Ok(PreparedRenderPipeline {
                pipeline,
                color_formats: desc.color_formats.clone(),
                depth_format: desc.depth_format,
                sample_count: desc.sample_count,
                vertex_buffer_slots,
                fragment_buffer_slots,
                vertex_texture_slots,
                vertex_sampler_slots,
                fragment_texture_slots,
                fragment_sampler_slots,
            })
        })?;

        let arc = std::sync::Arc::new(prepared);
        let mut cache = self
            .prepared_render_pipelines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = cache
            .entry(key)
            .or_insert_with(|| std::sync::Arc::clone(&arc));
        Ok(std::sync::Arc::clone(entry))
    }

    /// Number of cached prepared render pipelines.
    #[must_use]
    pub fn prepared_pipeline_cache_len(&self) -> usize {
        self.prepared_render_pipelines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Clear all cached prepared render pipelines.
    pub fn clear_prepared_pipeline_cache(&self) {
        self.prepared_render_pipelines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Draw geometry into an RGBA8Unorm target using an already-prepared native pipeline.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with_prepared_pipeline(
        &self,
        prepared: &PreparedRenderPipeline,
        vertex_buffers: &[MetalBufferStream<'_>],
        constant_buffers: &[MetalBufferStream<'_>],
        index_buffer: Option<(&[u32], u32)>,
        vertex_count: u32,
        instance_count: u32,
        [width, height]: [usize; 2],
        clear: [u8; 4],
        initial_pixels: Option<&[u8]>,
        sampled: Option<(
            &crate::texture_pipeline::MetalRgba8Texture,
            &crate::sampler::MetalSampler,
        )>,
    ) -> Result<Vec<u8>, MetalError> {
        self.render_prepared_impl(
            prepared,
            vertex_buffers,
            constant_buffers,
            index_buffer,
            vertex_count,
            instance_count,
            [width, height],
            clear,
            initial_pixels,
            sampled,
            None,
            false,
            None,
            None,
        )
    }

    /// Checked draw path for translated V36 shaders; the fault word is
    /// owned by the renderer, not supplied by guest memory.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with_prepared_pipeline_checked(
        &self,
        prepared: &PreparedRenderPipeline,
        root: MetalBufferStream<'_>,
        index_buffer: Option<(&[u32], u32)>,
        vertex_count: u32,
        instance_count: u32,
        extent: [usize; 2],
        clear: [u8; 4],
        initial_pixels: Option<&[u8]>,
        fault_slot: u8,
    ) -> Result<Vec<u8>, MetalError> {
        if root.bytes.len() < 16 || root.bytes.len() % 4 != 0 {
            return Err(MetalError::new("V36 root ABI", "short or unaligned packet"));
        }
        let declared =
            u32::from_le_bytes(root.bytes[..4].try_into().expect("checked header")) as usize;
        let expected = declared.checked_add(19).map(|n| n & !3);
        if declared == 0 || expected != Some(root.bytes.len()) {
            return Err(MetalError::new(
                "V36 root ABI",
                "declared extent disagrees with actual Metal buffer",
            ));
        }
        self.render_prepared_impl(
            prepared,
            &[root],
            &[],
            index_buffer,
            vertex_count,
            instance_count,
            extent,
            clear,
            initial_pixels,
            None,
            Some(fault_slot),
            false,
            None,
            None,
        )
    }

    /// Return native format bytes (not normalized RGBA8). Checked V36 root
    /// and fault ABI is identical to the existing RGBA8 wrapper.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with_prepared_pipeline_raw_checked(
        &self,
        prepared: &PreparedRenderPipeline,
        root: MetalBufferStream<'_>,
        index_buffer: Option<(&[u32], u32)>,
        vertex_count: u32,
        instance_count: u32,
        extent: [usize; 2],
        clear: [u8; 4],
        initial_pixels: Option<&[u8]>,
        fault_slot: u8,
    ) -> Result<Vec<u8>, MetalError> {
        if root.bytes.len() < 16 || root.bytes.len() % 4 != 0 {
            return Err(MetalError::new("V36.6 root ABI", "invalid packet"));
        }
        let declared = u32::from_le_bytes(root.bytes[..4].try_into().unwrap()) as usize;
        if declared == 0 || declared.checked_add(19).map(|n| n & !3) != Some(root.bytes.len()) {
            return Err(MetalError::new("V36.6 root ABI", "extent mismatch"));
        }
        self.render_prepared_impl(
            prepared,
            &[root],
            &[],
            index_buffer,
            vertex_count,
            instance_count,
            extent,
            clear,
            initial_pixels,
            None,
            Some(fault_slot),
            true,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn phoenix_v368_render_depth_checked(
        &self,
        prepared: &PreparedRenderPipeline,
        root: MetalBufferStream<'_>,
        indices: Option<(&[u32], u32)>,
        count: u32,
        extent: [usize; 2],
        clear: [u8; 4],
        initial: Option<&[u8]>,
        fault_slot: u8,
        depth: &crate::resources::PhoenixV16Msaa,
        state: DepthState,
    ) -> Result<Vec<u8>, MetalError> {
        if root.bytes.len() < 16 || root.bytes.len() % 4 != 0 {
            return Err(MetalError::new("V36.8 root", "bad packet"));
        }
        let n = u32::from_le_bytes(root.bytes[..4].try_into().unwrap()) as usize;
        if n == 0 || n.checked_add(19).map(|v| v & !3) != Some(root.bytes.len()) {
            return Err(MetalError::new("V36.8 root", "extent mismatch"));
        }
        self.render_prepared_impl(
            prepared,
            &[root],
            &[],
            indices,
            count,
            1,
            extent,
            clear,
            initial,
            None,
            Some(fault_slot),
            true,
            Some((depth, state)),
            None,
        )
    }

    /// Same checked shader ABI, with explicit D3D12 symmetric stencil state.
    #[allow(clippy::too_many_arguments)]
    pub fn phoenix_v371_render_stencil_checked(
        &self,
        prepared: &PreparedRenderPipeline,
        root: MetalBufferStream<'_>,
        indices: Option<(&[u32], u32)>,
        count: u32,
        extent: [usize; 2],
        clear: [u8; 4],
        initial: Option<&[u8]>,
        fault_slot: u8,
        depth: &crate::resources::PhoenixV16Msaa,
        state: DepthState,
        stencil: [u32; 7],
        reference: u32,
    ) -> Result<Vec<u8>, MetalError> {
        if root.bytes.len() < 16 || root.bytes.len() % 4 != 0 {
            return Err(MetalError::new("V37.1 root", "bad packet"));
        }
        let n = u32::from_le_bytes(root.bytes[..4].try_into().unwrap()) as usize;
        if n == 0 || n.checked_add(19).map(|v| v & !3) != Some(root.bytes.len()) {
            return Err(MetalError::new("V37.1 root", "extent mismatch"));
        }
        self.render_prepared_impl(
            prepared,
            &[root],
            &[],
            indices,
            count,
            1,
            extent,
            clear,
            initial,
            None,
            Some(fault_slot),
            true,
            Some((depth, state)),
            Some((stencil, reference)),
        )
    }
    fn phoenix_v371_depth_state(
        &self,
        state: DepthState,
        stencil: [u32; 7],
    ) -> Result<Retained<ProtocolObject<dyn MTLDepthStencilState>>, MetalError> {
        use objc2_metal::{MTLStencilDescriptor, MTLStencilOperation as O};
        if stencil[0] == 0 {
            return self.depth_state(state);
        }
        let err = || MetalError::new("V37.1 stencil", "invalid stencil state");
        if stencil[0] != 1 || stencil[1] > 255 || stencil[2] > 255 {
            return Err(err());
        }
        let op = |n| {
            Ok(match n {
                1 => O::Keep,
                2 => O::Zero,
                3 => O::Replace,
                4 => O::IncrementClamp,
                5 => O::DecrementClamp,
                6 => O::Invert,
                7 => O::IncrementWrap,
                8 => O::DecrementWrap,
                _ => return Err(err()),
            })
        };
        let compare = match stencil[6] {
            1 => DepthCompare::Never,
            2 => DepthCompare::Less,
            3 => DepthCompare::Equal,
            4 => DepthCompare::LessEqual,
            5 => DepthCompare::Greater,
            6 => DepthCompare::NotEqual,
            7 => DepthCompare::GreaterEqual,
            8 => DepthCompare::Always,
            _ => return Err(err()),
        };
        let face = MTLStencilDescriptor::new();
        face.setStencilCompareFunction(compare.metal());
        face.setStencilFailureOperation(op(stencil[3])?);
        face.setDepthFailureOperation(op(stencil[4])?);
        face.setDepthStencilPassOperation(op(stencil[5])?);
        face.setReadMask(stencil[1]);
        face.setWriteMask(stencil[2]);
        let d = MTLDepthStencilDescriptor::new();
        d.setDepthCompareFunction(state.compare.metal());
        d.setDepthWriteEnabled(state.write);
        d.setFrontFaceStencil(Some(&face));
        d.setBackFaceStencil(Some(&face));
        self.device
            .newDepthStencilStateWithDescriptor(&d)
            .ok_or_else(|| MetalError::new("V37.1 stencil", "native state creation failed"))
    }

    /// Draw independently authored, bounds-checked translated MSL with
    /// multiple sampled resources. The caller must prove buffer extents and
    /// texture initialization before calling. Returns native format bytes.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with_resource_bindings(
        &self,
        prepared: &PreparedRenderPipeline,
        vertex_buffers: &[MetalBufferStream<'_>],
        constant_buffers: &[MetalBufferStream<'_>],
        indices: Option<(&[u32], u32)>,
        vertex_count: u32,
        instance_count: u32,
        extent: [usize; 2],
        clear: [u8; 4],
        initial: Option<&[u8]>,
        textures: &[MetalTextureBinding<'_>],
        samplers: &[MetalSamplerBinding<'_>],
        fault_slot: Option<u8>,
        depth: Option<(&crate::resources::PhoenixV16Msaa, DepthState)>,
        stencil: Option<([u32; 7], u32)>,
    ) -> Result<Vec<u8>, MetalError> {
        self.render_prepared_bindings_impl(
            prepared,
            vertex_buffers,
            constant_buffers,
            indices,
            vertex_count,
            instance_count,
            extent,
            clear,
            initial,
            textures,
            samplers,
            fault_slot,
            true,
            depth,
            stencil,
        )
    }

    // Preserve the original single-sampler API for existing callers.
    #[allow(clippy::too_many_arguments)]
    fn render_prepared_impl(
        &self,
        prepared: &PreparedRenderPipeline,
        vertex_buffers: &[MetalBufferStream<'_>],
        constant_buffers: &[MetalBufferStream<'_>],
        indices: Option<(&[u32], u32)>,
        vertex_count: u32,
        instance_count: u32,
        extent: [usize; 2],
        clear: [u8; 4],
        initial: Option<&[u8]>,
        sampled: Option<(
            &crate::texture_pipeline::MetalRgba8Texture,
            &crate::sampler::MetalSampler,
        )>,
        fault_slot: Option<u8>,
        raw_format: bool,
        depth: Option<(&crate::resources::PhoenixV16Msaa, DepthState)>,
        stencil: Option<([u32; 7], u32)>,
    ) -> Result<Vec<u8>, MetalError> {
        let mut textures = Vec::new();
        let mut samplers = Vec::new();
        if let Some((texture, sampler)) = sampled {
            // A legacy caller may supply a pair to a pipeline that uses only
            // one of the two objects. Do not bind unused objects.
            if prepared.fragment_texture_slots.contains(&0) {
                textures.push(MetalTextureBinding {
                    stage: MetalResourceStage::Fragment,
                    slot: 0,
                    texture,
                });
            }
            if prepared.fragment_sampler_slots.contains(&0) {
                samplers.push(MetalSamplerBinding {
                    stage: MetalResourceStage::Fragment,
                    slot: 0,
                    sampler,
                });
            }
        }
        self.render_prepared_bindings_impl(
            prepared,
            vertex_buffers,
            constant_buffers,
            indices,
            vertex_count,
            instance_count,
            extent,
            clear,
            initial,
            &textures,
            &samplers,
            fault_slot,
            raw_format,
            depth,
            stencil,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_prepared_bindings_impl(
        &self,
        prepared: &PreparedRenderPipeline,
        vertex_buffers: &[MetalBufferStream<'_>],
        constant_buffers: &[MetalBufferStream<'_>],
        index_buffer: Option<(&[u32], u32)>,
        vertex_count: u32,
        instance_count: u32,
        [width, height]: [usize; 2],
        clear: [u8; 4],
        initial_pixels: Option<&[u8]>,
        textures: &[MetalTextureBinding<'_>],
        samplers: &[MetalSamplerBinding<'_>],
        fault_slot: Option<u8>,
        raw_format: bool,
        depth: Option<(&crate::resources::PhoenixV16Msaa, DepthState)>,
        stencil_state: Option<([u32; 7], u32)>,
    ) -> Result<Vec<u8>, MetalError> {
        validate_geometry_streams(vertex_buffers, constant_buffers)?;
        if let Some(slot) = fault_slot {
            if slot > MAX_GEOMETRY_SLOT
                || vertex_buffers
                    .iter()
                    .chain(constant_buffers)
                    .any(|s| s.slot == slot)
                || !prepared.vertex_buffer_slots.contains(&slot)
            {
                return Err(MetalError::new(
                    "V36 fault ABI",
                    "invalid reflected fault binding",
                ));
            }
        }
        if prepared.color_formats.len() != 1
            || ((depth.is_some()
                && prepared.depth_format != PreparedDepthFormat::Depth32FloatStencil8)
                || (depth.is_none() && prepared.depth_format != PreparedDepthFormat::None))
            || prepared.sample_count != 1
            || (!raw_format && prepared.color_formats[0] != PreparedRenderTargetFormat::Rgba8Unorm)
        {
            return Err(MetalError::new(
                "render_with_prepared_pipeline",
                "unsupported attachment configuration",
            ));
        }
        let format = prepared.color_formats[0];
        let bpp = format.phoenix_v366_bpp();
        if instance_count == 0 {
            return Err(MetalError::new(
                "render_with_prepared_pipeline",
                "instance_count must be nonzero",
            ));
        }
        if vertex_count == 0
            || vertex_count > MAX_GEOMETRY_VERTICES
            || !vertex_count.is_multiple_of(3)
        {
            return Err(MetalError::new(
                "render_with_prepared_pipeline",
                "expected a nonzero triangle-list vertex count",
            ));
        }
        let limit = if fault_slot.is_some() || raw_format {
            4096usize * 4096
        } else {
            MAX_PIXELS
        }; // PHOENIX_V44_EXPLICIT_NATIVE
        let pixels = width
            .checked_mul(height)
            .filter(|&n| n > 0 && n <= limit && width <= 4096 && height <= 4096)
            .ok_or_else(|| MetalError::new("render bounds", "unsupported render target extent"))?;
        if let Some(existing) = initial_pixels
            && existing.len() != pixels * bpp
        {
            return Err(MetalError::new(
                "render_with_prepared_pipeline",
                "initial_pixels length does not match viewport",
            ));
        }

        for &slot in &prepared.vertex_buffer_slots {
            let bound = vertex_buffers.iter().any(|s| s.slot == slot)
                || constant_buffers.iter().any(|s| s.slot == slot);
            if !bound && fault_slot != Some(slot) {
                return Err(MetalError::new(
                    "render_with_prepared_pipeline",
                    format!("missing required vertex buffer binding at slot {slot}"),
                ));
            }
        }
        for &slot in &prepared.fragment_buffer_slots {
            let bound = constant_buffers.iter().any(|s| s.slot == slot);
            if !bound && fault_slot != Some(slot) {
                return Err(MetalError::new(
                    "render_with_prepared_pipeline",
                    format!("missing required fragment constant buffer binding at slot {slot}"),
                ));
            }
        }
        for (stage, ts, ss) in [
            (
                MetalResourceStage::Vertex,
                &prepared.vertex_texture_slots,
                &prepared.vertex_sampler_slots,
            ),
            (
                MetalResourceStage::Fragment,
                &prepared.fragment_texture_slots,
                &prepared.fragment_sampler_slots,
            ),
        ] {
            phoenix_v374_slots(
                textures.iter().filter(|b| b.stage == stage).map(|b| b.slot),
                ts,
                "textures",
            )?;
            phoenix_v374_slots(
                samplers.iter().filter(|b| b.stage == stage).map(|b| b.slot),
                ss,
                "samplers",
            )?;
        }
        if stencil_state.is_some() && depth.is_none() {
            return Err(MetalError::new(
                "multi-resource binding",
                "stencil requires depth/stencil attachment",
            ));
        }

        autoreleasepool(|_| {
            // SAFETY: The nonzero dimensions are bounded by MAX_PIXELS, and RGBA8Unorm is renderable.
            let texture_descriptor = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    format.metal(),
                    width,
                    height,
                    false,
                )
            };
            texture_descriptor.setStorageMode(MTLStorageMode::Shared);
            texture_descriptor.setUsage(MTLTextureUsage::RenderTarget);
            let texture = self
                .device
                .newTextureWithDescriptor(&texture_descriptor)
                .ok_or_else(|| {
                    MetalError::new(
                        "newTextureWithDescriptor",
                        "render target allocation failed",
                    )
                })?;

            let pass = MTLRenderPassDescriptor::renderPassDescriptor();
            let [red, green, blue, alpha] = clear.map(|value| f64::from(value) / 255.0);
            // SAFETY: Slot 0 is always present on MTLRenderPassDescriptor.
            let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
            color.setTexture(Some(&texture));
            if let Some(existing) = initial_pixels {
                let region = MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width,
                        height,
                        depth: 1,
                    },
                };
                // SAFETY: existing has length width * height * 4 and texture is RGBA8Unorm Shared.
                unsafe {
                    texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                        region,
                        0,
                        NonNull::new(existing.as_ptr().cast_mut().cast()).expect("non-null pixels"),
                        width * bpp,
                    );
                }
                color.setLoadAction(MTLLoadAction::Load);
            } else {
                color.setLoadAction(MTLLoadAction::Clear);
                color.setClearColor(MTLClearColor {
                    red,
                    green,
                    blue,
                    alpha,
                });
            }
            color.setStoreAction(MTLStoreAction::Store);
            let zstate = if let Some((token, state)) = depth {
                let tex = token.phoenix_v368_depth_texture()?;
                if tex.width() != width || tex.height() != height {
                    return Err(MetalError::new("V36.8 DSV", "extent mismatch"));
                }
                let z = pass.depthAttachment();
                z.setTexture(Some(tex));
                z.setLoadAction(MTLLoadAction::Load);
                z.setStoreAction(MTLStoreAction::Store);
                let stencil = pass.stencilAttachment();
                stencil.setTexture(Some(tex));
                stencil.setLoadAction(MTLLoadAction::Load);
                stencil.setStoreAction(MTLStoreAction::Store);
                Some(if let Some((stencil, _)) = stencil_state {
                    self.phoenix_v371_depth_state(state, stencil)?
                } else {
                    self.depth_state(state)?
                })
            } else {
                None
            };

            let command = self.queue.commandBuffer().ok_or_else(|| {
                MetalError::new("commandBuffer", "command buffer creation failed")
            })?;
            let encoder = command
                .renderCommandEncoderWithDescriptor(&pass)
                .ok_or_else(|| {
                    MetalError::new(
                        "renderCommandEncoderWithDescriptor",
                        "encoder creation failed",
                    )
                })?;
            encoder.setRenderPipelineState(&prepared.pipeline);
            if let Some(z) = zstate.as_ref() {
                encoder.setDepthStencilState(Some(z));
                if let Some((_, reference)) = stencil_state {
                    encoder.setStencilReferenceValue(reference & 255);
                }
            }
            encoder.setViewport(MTLViewport {
                originX: 0.0,
                originY: 0.0,
                width: width as f64,
                height: height as f64,
                znear: 0.0,
                zfar: 1.0,
            });

            let fault_buffer = if let Some(slot) = fault_slot {
                let buffer = self.new_buffer(&[0u32])?;
                // SAFETY: slot is validated and storage is retained through completion.
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(Some(&buffer), 0, usize::from(slot));
                    encoder.setFragmentBuffer_offset_atIndex(Some(&buffer), 0, usize::from(slot));
                }
                Some(buffer)
            } else {
                None
            };
            let mut retained_buffers = Vec::new();
            for stream in vertex_buffers {
                let buffer = self.new_stream_buffer(stream.bytes)?;
                // SAFETY: stream.slot <= MAX_GEOMETRY_SLOT.
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(
                        Some(&buffer),
                        0,
                        usize::from(stream.slot),
                    )
                };
                retained_buffers.push(buffer);
            }
            for stream in constant_buffers {
                let buffer = self.new_stream_buffer(stream.bytes)?;
                // SAFETY: stream.slot <= MAX_GEOMETRY_SLOT.
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(
                        Some(&buffer),
                        0,
                        usize::from(stream.slot),
                    )
                };
                // SAFETY: stream.slot <= MAX_GEOMETRY_SLOT.
                unsafe {
                    encoder.setFragmentBuffer_offset_atIndex(
                        Some(&buffer),
                        0,
                        usize::from(stream.slot),
                    )
                };
                retained_buffers.push(buffer);
            }
            // SAFETY: every binding matches a unique reflected slot. The
            // caller retains texture and sampler objects through completion.
            unsafe {
                for b in textures {
                    match b.stage {
                        MetalResourceStage::Vertex => encoder
                            .setVertexTexture_atIndex(Some(b.texture.raw()), usize::from(b.slot)),
                        MetalResourceStage::Fragment => encoder
                            .setFragmentTexture_atIndex(Some(b.texture.raw()), usize::from(b.slot)),
                    }
                }
                for b in samplers {
                    match b.stage {
                        MetalResourceStage::Vertex => encoder.setVertexSamplerState_atIndex(
                            Some(b.sampler.raw()),
                            usize::from(b.slot),
                        ),
                        MetalResourceStage::Fragment => encoder.setFragmentSamplerState_atIndex(
                            Some(b.sampler.raw()),
                            usize::from(b.slot),
                        ),
                    }
                }
            }

            if let Some((indices, index_count)) = index_buffer {
                if index_count == 0
                    || !index_count.is_multiple_of(3)
                    || indices.len() < index_count as usize
                {
                    return Err(MetalError::new(
                        "render_with_prepared_pipeline",
                        "invalid index buffer count",
                    ));
                }
                let ib = self.new_buffer(&indices[..index_count as usize])?;
                // SAFETY: index buffer is validated to hold at least index_count u32 indices.
                unsafe {
                    encoder.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount(
                        MTLPrimitiveType::Triangle,
                        index_count as usize,
                        MTLIndexType::UInt32,
                        &ib,
                        0,
                        instance_count as usize,
                    );
                }
                retained_buffers.push(ib);
            } else {
                // SAFETY: vertex_count is a nonzero multiple of 3 and instance_count > 0.
                unsafe {
                    encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                        MTLPrimitiveType::Triangle,
                        0,
                        vertex_count as usize,
                        instance_count as usize,
                    );
                }
            }
            encoder.endEncoding();
            complete_command(&command)?;
            if let Some(buffer) = fault_buffer {
                // SAFETY: the renderer allocated one shared u32, initialized it,
                // and waited for the command buffer to complete before reading.
                let status = unsafe { buffer.contents().cast::<u32>().as_ptr().read() };
                if status != 0 {
                    return Err(MetalError::new(
                        "V36 shader execution",
                        format!("translated graphics fault bits {status:#x}"),
                    ));
                }
            }
            drop(retained_buffers);

            let mut out = vec![0u8; pixels * bpp];
            let region = MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: MTLSize {
                    width,
                    height,
                    depth: 1,
                },
            };
            // SAFETY: out has length width * height * 4 and texture is RGBA8Unorm Shared.
            unsafe {
                texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::new(out.as_mut_ptr().cast()).expect("non-null pixel buffer"),
                    width * bpp,
                    region,
                    0,
                );
            }
            Ok(out)
        })
    }
}

/// One draw in a prepared native attachment pass. The pipeline's color and
/// depth formats must match the pass; buffer bindings are checked against
/// Metal reflection. This is a bounded host API, not a console DSV contract.
pub struct PhoenixV366DepthDraw<'a> {
    pub pipeline: &'a PreparedRenderPipeline,
    pub vertex_buffers: &'a [MetalBufferStream<'a>],
    pub constants: &'a [MetalBufferStream<'a>],
    pub vertex_count: u32,
    pub depth: DepthState,
}

impl NativeCompute {
    /// Execute explicit color clear in its actual native pixel format.
    pub fn phoenix_v366_clear_color(
        &self,
        format: PreparedRenderTargetFormat,
        [w, h]: [usize; 2],
        rgba: [f32; 4],
    ) -> Result<Vec<u8>, MetalError> {
        if w == 0 || h == 0 || w > 4096 || h > 4096 || rgba.iter().any(|x| !x.is_finite()) {
            return Err(MetalError::new("V36.6 clear", "invalid extent or color"));
        }
        autoreleasepool(|_| {
            let texture = self.new_target(
                format.metal(),
                w,
                h,
                MTLStorageMode::Shared,
                MTLTextureUsage::RenderTarget,
            )?;
            let pass = MTLRenderPassDescriptor::renderPassDescriptor();
            let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
            color.setTexture(Some(&texture));
            color.setLoadAction(MTLLoadAction::Clear);
            color.setStoreAction(MTLStoreAction::Store);
            let [red, green, blue, alpha] = rgba.map(f64::from);
            color.setClearColor(MTLClearColor {
                red,
                green,
                blue,
                alpha,
            });
            let command = self
                .queue
                .commandBuffer()
                .ok_or_else(|| MetalError::new("V36.6 clear", "command buffer"))?;
            let encoder = command
                .renderCommandEncoderWithDescriptor(&pass)
                .ok_or_else(|| MetalError::new("V36.6 clear", "encoder"))?;
            encoder.endEncoding();
            complete_command(&command)?;
            let bpp = format.phoenix_v366_bpp();
            let mut output = vec![0; w * h * bpp];
            // SAFETY: shared texture, GPU completion observed, exact allocation.
            unsafe {
                texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(output.as_mut_slice()).cast(),
                    w * bpp,
                    whole(w, h),
                    0,
                );
            }
            Ok(output)
        })
    }

    /// Native single-sample depth pass. Color is returned in its true storage
    /// representation; D32 depth is read back through the existing compute
    /// path. D32S8 uses an actual combined attachment, with stencil testing
    /// disabled, and returns color only. No depth state is inferred from MSL.
    pub fn phoenix_v366_depth_pass(
        &self,
        extent: [usize; 2],
        format: PreparedRenderTargetFormat,
        depth_format: PreparedDepthFormat,
        clear_color: [f32; 4],
        clear_depth: f32,
        draws: &[PhoenixV366DepthDraw<'_>],
    ) -> Result<(Vec<u8>, Option<Vec<f32>>), MetalError> {
        let [w, h] = extent;
        let pixels = w
            .checked_mul(h)
            .filter(|n| *n > 0 && *n <= MAX_PIXELS)
            .ok_or_else(|| MetalError::new("V36.6 depth pass", "invalid extent"))?;
        if !matches!(
            depth_format,
            PreparedDepthFormat::Depth32Float | PreparedDepthFormat::Depth32FloatStencil8
        ) || !clear_depth.is_finite()
            || !(0.0..=1.0).contains(&clear_depth)
            || clear_color.iter().any(|x| !x.is_finite())
            || draws.is_empty()
            || draws.len() > 16
        {
            return Err(MetalError::new(
                "V36.6 depth pass",
                "invalid attachment or draw count",
            ));
        }
        for d in draws {
            let p = d.pipeline;
            validate_geometry_streams(d.vertex_buffers, d.constants)?;
            if p.color_formats.as_slice() != [format]
                || p.depth_format != depth_format
                || p.sample_count != 1
                || d.vertex_count == 0
                || d.vertex_count > MAX_GEOMETRY_VERTICES
                || !d.vertex_count.is_multiple_of(3)
                || !p.fragment_texture_slots.is_empty()
                || !p.fragment_sampler_slots.is_empty()
                || p.vertex_buffer_slots.iter().any(|slot| {
                    !d.vertex_buffers
                        .iter()
                        .chain(d.constants.iter())
                        .any(|s| s.slot == *slot)
                })
                || p.fragment_buffer_slots
                    .iter()
                    .any(|slot| !d.constants.iter().any(|s| s.slot == *slot))
            {
                return Err(MetalError::new(
                    "V36.6 depth pass",
                    "pipeline attachment or reflected binding mismatch",
                ));
            }
        }
        autoreleasepool(|_| {
            let color = self.new_target(
                format.metal(),
                w,
                h,
                MTLStorageMode::Shared,
                MTLTextureUsage::RenderTarget,
            )?;
            let depth = self.new_target(
                depth_format.metal(),
                w,
                h,
                MTLStorageMode::Private,
                MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
            )?;
            let pass = MTLRenderPassDescriptor::renderPassDescriptor();
            let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
            attachment.setTexture(Some(&color));
            attachment.setLoadAction(MTLLoadAction::Clear);
            attachment.setStoreAction(MTLStoreAction::Store);
            let [red, green, blue, alpha] = clear_color.map(f64::from);
            attachment.setClearColor(MTLClearColor {
                red,
                green,
                blue,
                alpha,
            });
            let z = pass.depthAttachment();
            z.setTexture(Some(&depth));
            z.setLoadAction(MTLLoadAction::Clear);
            z.setClearDepth(f64::from(clear_depth));
            z.setStoreAction(MTLStoreAction::Store);
            if depth_format == PreparedDepthFormat::Depth32FloatStencil8 {
                let stencil = pass.stencilAttachment();
                stencil.setTexture(Some(&depth));
                stencil.setLoadAction(MTLLoadAction::Clear);
                stencil.setClearStencil(0);
                stencil.setStoreAction(MTLStoreAction::Store);
            }
            // Build all fallible buffers and depth states before beginning an encoder.
            let mut jobs = Vec::with_capacity(draws.len());
            for d in draws {
                let state = self.depth_state(d.depth)?;
                let mut buffers = Vec::new();
                for (stream, is_constant) in d
                    .vertex_buffers
                    .iter()
                    .map(|s| (s, false))
                    .chain(d.constants.iter().map(|s| (s, true)))
                {
                    buffers.push((
                        stream.slot,
                        is_constant,
                        self.new_stream_buffer(stream.bytes)?,
                    ));
                }
                jobs.push((state, buffers));
            }
            let command = self
                .queue
                .commandBuffer()
                .ok_or_else(|| MetalError::new("V36.6 depth pass", "command buffer"))?;
            let encoder = command
                .renderCommandEncoderWithDescriptor(&pass)
                .ok_or_else(|| MetalError::new("V36.6 depth pass", "encoder"))?;
            encoder.setViewport(MTLViewport {
                originX: 0.0,
                originY: 0.0,
                width: w as f64,
                height: h as f64,
                znear: 0.0,
                zfar: 1.0,
            });
            for (draw, (state, buffers)) in draws.iter().zip(jobs.iter()) {
                encoder.setRenderPipelineState(&draw.pipeline.pipeline);
                encoder.setDepthStencilState(Some(state));
                for (slot, both, buffer) in buffers {
                    unsafe {
                        encoder.setVertexBuffer_offset_atIndex(Some(buffer), 0, usize::from(*slot));
                        if *both {
                            encoder.setFragmentBuffer_offset_atIndex(
                                Some(buffer),
                                0,
                                usize::from(*slot),
                            );
                        }
                    }
                }
                unsafe {
                    encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                        MTLPrimitiveType::Triangle,
                        0,
                        draw.vertex_count as usize,
                        1,
                    );
                }
            }
            encoder.endEncoding();
            complete_command(&command)?;
            let bpp = format.phoenix_v366_bpp();
            let mut output = vec![0; pixels * bpp];
            unsafe {
                color.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(output.as_mut_slice()).cast(),
                    w * bpp,
                    whole(w, h),
                    0,
                );
            }
            let depth = if depth_format == PreparedDepthFormat::Depth32Float {
                Some(
                    self.run(
                        DEPTH_READBACK,
                        "read_depth",
                        ComputeInput::Texture(&depth, pixels),
                    )?
                    .output
                    .into_iter()
                    .map(f32::from_bits)
                    .collect(),
                )
            } else {
                None
            };
            Ok((output, depth))
        })
    }
}
