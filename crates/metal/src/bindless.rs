// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded native execution for the SM 6.6 bindless texture/sampler raster ABI.

use std::mem::size_of;
use std::ptr::NonNull;

use objc2::rc::autoreleasepool;
use objc2::runtime::ProtocolObject;
use objc2::sel;
use objc2_foundation::NSObjectProtocol;
use objc2_metal::{
    MTLAllocation, MTLArgumentBuffersTier, MTLBuffer, MTLClearColor, MTLCommandBuffer,
    MTLCommandEncoder, MTLCommandQueue, MTLDevice, MTLLoadAction, MTLPixelFormat, MTLPrimitiveType,
    MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderStages, MTLResidencySet, MTLResidencySetDescriptor, MTLResourceID, MTLResourceOptions,
    MTLResourceUsage, MTLSamplerState, MTLStorageMode, MTLStoreAction, MTLTexture,
    MTLTextureDescriptor, MTLTextureUsage, MTLViewport,
};

use super::render::{MAX_PIXELS, rgba8_pipeline_key};
use super::{MetalError, NativeCompute, complete_command, find_function, validate_source};
use crate::sampler::MetalSampler;

/// One tightly packed RGBA8 texture in the bounded SM 6.6 resource heap.
#[derive(Clone, Copy, Debug)]
pub struct BindlessTexture2D<'a> {
    pub width: usize,
    pub height: usize,
    pub rgba8: &'a [u8],
}

const _: () = assert!(size_of::<MTLResourceID>() == size_of::<u64>());

pub(crate) fn resource_id_word(id: MTLResourceID) -> u64 {
    // SAFETY: the compile-time assertion above establishes that the opaque
    // single-word Metal resource ID has exactly the representation size written
    // into Metal 3 argument buffers. The value is copied, not reinterpreted.
    unsafe { std::mem::transmute::<MTLResourceID, u64>(id) }
}

impl NativeCompute {
    /// Execute the bounded one-triangle bindless raster profile through a
    /// Metal 3 argument buffer. Texture entries occupy the first consecutive
    /// resource-ID words and sampler entries follow them, matching
    /// `compile_bindless_raster`.
    ///
    /// This is limited to RGBA8 normalized-coordinate sampling and is a native
    /// execution witness for the CPU reference profile, not general bindless
    /// support. Samplers must be created with argument-buffer support.
    #[allow(clippy::too_many_arguments)]
    pub fn render_bindless_rgba8(
        &self,
        source: &str,
        entries: [&str; 2],
        vertices: &[[f32; 4]; 3],
        colors: &[[f32; 4]; 3],
        textures: &[BindlessTexture2D<'_>],
        samplers: &[&MetalSampler],
        [width, height]: [usize; 2],
        clear: [u8; 4],
    ) -> Result<Vec<u8>, MetalError> {
        let pixels = width
            .checked_mul(height)
            .filter(|&count| (1..=MAX_PIXELS).contains(&count))
            .ok_or_else(|| MetalError::new("render bounds", "expected 1..=4096 pixels"))?;
        validate_source(source, &entries)?;
        if self.device.argumentBuffersSupport() != MTLArgumentBuffersTier::Tier2 {
            return Err(MetalError::new(
                MetalError::ARGUMENT_BUFFER_UNAVAILABLE,
                "Metal argument buffers tier 2 is required for bindless resource IDs",
            ));
        }
        if !(1..=64).contains(&textures.len()) || !(1..=16).contains(&samplers.len()) {
            return Err(MetalError::new(
                "bindless descriptor table",
                "expected 1..=64 textures and 1..=16 samplers",
            ));
        }
        for sampler in samplers {
            if !sampler.supports_argument_buffers() {
                return Err(MetalError::new(
                    MetalError::ARGUMENT_BUFFER_UNAVAILABLE,
                    "bindless sampler was not created with argument-buffer support",
                ));
            }
        }
        if vertices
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
        for texture in textures {
            let count = texture
                .width
                .checked_mul(texture.height)
                .ok_or_else(|| MetalError::new("bindless texture", "texture extent overflow"))?;
            if count == 0 || count > MAX_PIXELS || count * 4 != texture.rgba8.len() {
                return Err(MetalError::new(
                    "bindless texture",
                    "invalid RGBA8 extent or byte count",
                ));
            }
        }

        autoreleasepool(|_| {
            let key = rgba8_pipeline_key(source, entries, 1, false)?;
            let build = || {
                let options = super::compile_options()?;
                let library = self.compile_library(source, &options)?;
                let vertex = find_function(&library, entries[0])?;
                let fragment = find_function(&library, entries[1])?;
                let descriptor = MTLRenderPipelineDescriptor::new();
                descriptor.setVertexFunction(Some(&vertex));
                descriptor.setFragmentFunction(Some(&fragment));
                // SAFETY: the single color attachment index is in bounds.
                unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) }
                    .setPixelFormat(MTLPixelFormat::RGBA8Unorm);
                self.device
                    .newRenderPipelineStateWithDescriptor_error(&descriptor)
                    .map_err(|error| {
                        MetalError::new(
                            "newRenderPipelineStateWithDescriptor",
                            error.localizedDescription().to_string(),
                        )
                    })
            };
            let pipeline = self.cached_render_pipeline(key, source, &entries, build)?;

            let native_textures = textures
                .iter()
                .map(|input| {
                    // SAFETY: dimensions are nonzero and bounded above.
                    let descriptor = unsafe {
                        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                            MTLPixelFormat::RGBA8Unorm,
                            input.width,
                            input.height,
                            false,
                        )
                    };
                    descriptor.setStorageMode(MTLStorageMode::Shared);
                    descriptor.setUsage(MTLTextureUsage::ShaderRead);
                    let texture = self
                        .device
                        .newTextureWithDescriptor(&descriptor)
                        .ok_or_else(|| {
                            MetalError::new(
                                "newTextureWithDescriptor",
                                "bindless texture allocation failed",
                            )
                        })?;
                    let region = MTLRegion {
                        origin: objc2_metal::MTLOrigin { x: 0, y: 0, z: 0 },
                        size: objc2_metal::MTLSize {
                            width: input.width,
                            height: input.height,
                            depth: 1,
                        },
                    };
                    // SAFETY: the validated tightly packed input covers the entire region.
                    unsafe {
                        texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                            region,
                            0,
                            NonNull::from(input.rgba8).cast(),
                            input.width * 4,
                        );
                    }
                    Ok(texture)
                })
                .collect::<Result<Vec<_>, MetalError>>()?;

            let argument_len = textures.len() + samplers.len();
            let argument_bytes = argument_len
                .checked_mul(size_of::<u64>())
                .ok_or_else(|| MetalError::new("bindless argument buffer", "size overflow"))?;
            let argument_buffer = self
                .device
                .newBufferWithLength_options(argument_bytes, MTLResourceOptions::StorageModeShared)
                .ok_or_else(|| {
                    MetalError::new(
                        "newBufferWithLength",
                        "bindless argument buffer allocation failed",
                    )
                })?;
            // SAFETY: the shared buffer is argument_bytes long and every write
            // is within the tightly packed Metal 3 resource-ID array. Texture
            // IDs occupy the first entries and sampler IDs follow, matching the
            // generated argument-buffer layout.
            unsafe {
                let words = argument_buffer.contents().as_ptr().cast::<u64>();
                for (index, texture) in native_textures.iter().enumerate() {
                    words
                        .add(index)
                        .write(resource_id_word(texture.gpuResourceID()));
                }
                for (index, sampler) in samplers.iter().enumerate() {
                    words
                        .add(textures.len() + index)
                        .write(resource_id_word(sampler.raw().gpuResourceID()));
                }
            }
            // The shared-buffer CPU writes are complete before command submission.
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);

            let residency_set = if self
                .device
                .respondsToSelector(sel!(newResidencySetWithDescriptor:error:))
            {
                let descriptor = MTLResidencySetDescriptor::new();
                // SAFETY: capacity is bounded by the validated table maximum.
                unsafe { descriptor.setInitialCapacity(textures.len() + 5) };
                let set = self
                    .device
                    .newResidencySetWithDescriptor_error(&descriptor)
                    .map_err(|error| {
                        MetalError::new(
                            "newResidencySetWithDescriptor",
                            error.localizedDescription().to_string(),
                        )
                    })?;
                for texture in &native_textures {
                    let allocation: &ProtocolObject<dyn MTLAllocation> =
                        ProtocolObject::from_ref(&**texture);
                    set.addAllocation(allocation);
                }
                Some(set)
            } else {
                None
            };

            // SAFETY: nonzero dimensions are bounded and RGBA8 is renderable.
            let target_descriptor = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::RGBA8Unorm,
                    width,
                    height,
                    false,
                )
            };
            target_descriptor.setStorageMode(MTLStorageMode::Shared);
            target_descriptor.setUsage(MTLTextureUsage::RenderTarget);
            let target = self
                .device
                .newTextureWithDescriptor(&target_descriptor)
                .ok_or_else(|| {
                    MetalError::new(
                        "newTextureWithDescriptor",
                        "render target allocation failed",
                    )
                })?;
            let pass = MTLRenderPassDescriptor::renderPassDescriptor();
            // SAFETY: the single color attachment index is in bounds.
            let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
            attachment.setTexture(Some(&target));
            attachment.setLoadAction(MTLLoadAction::Clear);
            let [red, green, blue, alpha] = clear.map(|value| f64::from(value) / 255.0);
            attachment.setClearColor(MTLClearColor {
                red,
                green,
                blue,
                alpha,
            });
            attachment.setStoreAction(MTLStoreAction::Store);

            let positions = self.new_buffer(
                vertices
                    .map(|vertex| vertex.map(f32::to_bits))
                    .as_flattened(),
            )?;
            let colors =
                self.new_buffer(colors.map(|color| color.map(f32::to_bits)).as_flattened())?;
            if let Some(set) = &residency_set {
                let allocations: [&ProtocolObject<dyn MTLAllocation>; 5] = [
                    ProtocolObject::from_ref(&*target),
                    ProtocolObject::from_ref(&*argument_buffer),
                    ProtocolObject::from_ref(&*positions),
                    ProtocolObject::from_ref(&*colors),
                    ProtocolObject::from_ref(&*pipeline),
                ];
                for allocation in allocations {
                    set.addAllocation(allocation);
                }
                set.commit();
                set.requestResidency();
            }

            let command = self.queue.commandBuffer().ok_or_else(|| {
                MetalError::new("commandBuffer", "render command buffer creation failed")
            })?;
            if let Some(set) = &residency_set {
                if !command.respondsToSelector(sel!(useResidencySet:)) {
                    return Err(MetalError::new(
                        MetalError::RESIDENCY_UNAVAILABLE,
                        "MTLCommandBuffer lacks useResidencySet:",
                    ));
                }
                command.useResidencySet(set);
            }
            let render = command
                .renderCommandEncoderWithDescriptor(&pass)
                .ok_or_else(|| {
                    MetalError::new(
                        "renderCommandEncoderWithDescriptor",
                        "render encoder creation failed",
                    )
                })?;
            render.setRenderPipelineState(&pipeline);
            render.setViewport(MTLViewport {
                originX: 0.0,
                originY: 0.0,
                width: width as f64,
                height: height as f64,
                znear: 0.0,
                zfar: 1.0,
            });
            // SAFETY: all buffers/textures originate from this device, match the
            // generated bounded ABI, and remain alive until completion below.
            unsafe {
                render.setVertexBuffer_offset_atIndex(Some(&positions), 0, 0);
                render.setVertexBuffer_offset_atIndex(Some(&colors), 0, 1);
                render.setFragmentBuffer_offset_atIndex(Some(&argument_buffer), 0, 0);
                for texture in &native_textures {
                    render.useResource_usage_stages(
                        ProtocolObject::from_ref(&**texture),
                        MTLResourceUsage::Read,
                        MTLRenderStages::Fragment,
                    );
                }
                render.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
            }
            render.endEncoding();
            complete_command(&command)?;

            let mut output = vec![0; pixels * 4];
            let region = MTLRegion {
                origin: objc2_metal::MTLOrigin { x: 0, y: 0, z: 0 },
                size: objc2_metal::MTLSize {
                    width,
                    height,
                    depth: 1,
                },
            };
            // SAFETY: rendering completed and output exactly covers the shared texture.
            unsafe {
                target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(output.as_mut_slice()).cast(),
                    width * 4,
                    region,
                    0,
                );
            }
            Ok(output)
        })
    }
}
