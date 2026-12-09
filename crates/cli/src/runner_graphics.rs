// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared graphics adapters for hosted PE workers.

use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::frame_profile::MetalRenderProfile;

use xenora_loader::ServicesState;
use xenora_loader::graphics::dxgi::DxgiPresentRequest;
use xenora_loader::graphics::{
    D3D12_TEXTURE_ADDRESS_MODE_BORDER, D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
    D3D12_TEXTURE_ADDRESS_MODE_MIRROR, D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE,
    D3D12_TEXTURE_ADDRESS_MODE_WRAP, FenceOperation, GraphicsBackendId, GraphicsError, NativeFence,
    SamplerDesc as GuestSamplerDesc, TextureFormat, TexturedDraw, TranslatedDraw,
};
    AbiGeometryDraw, CompiledRdna2Pipeline, D3D12_TEXTURE_ADDRESS_MODE_BORDER,
    D3D12_TEXTURE_ADDRESS_MODE_CLAMP, D3D12_TEXTURE_ADDRESS_MODE_MIRROR,
    D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE, D3D12_TEXTURE_ADDRESS_MODE_WRAP, FenceOperation,
    GraphicsBackendId, GraphicsError, NativeFence, Rdna2Draw, SamplerDesc as GuestSamplerDesc,
    TextureFormat, TexturedDraw,
};
use xenora_loader::memory_ledger::{self, MetalMemoryReading};
use xenora_metal::frame::MetalFrameBackend;
use xenora_metal::presentation::MetalGuestPresenter;
use xenora_metal::sampler::MetalSampler;
use xenora_metal::texture_pipeline::{MetalRgba8Texture, Rgba8MipLevel, Rgba8TextureDesc};
use xenora_metal::{
    DepthCompare, IndexBuffer, NativeCompute, TranslatedConstantBuffer, TranslatedDepth,
    TranslatedIndexedScene,
};
use xenora_shader::{Architecture, PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT, compile_graphics};
    MetalBufferStream, MetalPresenter, NativeCompute, PreparedPipelineDesc, PreparedRenderPipeline,
    PresentationResolution, PresentationStats, UpscaleFilter,
};
use xenora_shader::{
    Architecture, PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT, compile_graphics,
    compile_graphics_with_abi,
};
use xenora_texture::{AddressMode, Bc1Upload, Bc1UploadDesc, BorderColor, SamplerDesc};

#[derive(Clone, Copy)]
pub enum Backend {
    Reference,
    Metal,
}

impl Backend {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "reference" => Some(Self::Reference),
            "metal" => Some(Self::Metal),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Reference => "reference",
            Self::Metal => "metal",
        }
    }

    pub fn id(self) -> GraphicsBackendId {
        match self {
            Self::Reference => GraphicsBackendId::SoftwareReference,
            Self::Metal => GraphicsBackendId::MetalNative,
        }
    }
}

pub fn compile_rgba_shader() -> Result<String, Box<dyn Error>> {
    Ok(compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../fixtures/rdna2/x9-constant-vs.bin"),
        include_bytes!("../../../fixtures/rdna2/x9-constant-ps.bin"),
    )?
    .msl)
}

/// Pixel stage that interpolates parameter 0 and samples `tex0` through
/// `samp0`: the translated `image_sample_lz` pair used by guest texture
/// binding. The vertex stage is the repository's varying fixture.
const IMAGE_SAMPLE_LZ_PS: &[u8] = &[
    0x00, 0x00, 0x08, 0xc8, 0x01, 0x00, 0x09, 0xc8, 0x00, 0x01, 0x0c, 0xc8, 0x01, 0x01, 0x0d, 0xc8,
    0x08, 0x0f, 0x9c, 0xf0, 0x02, 0x04, 0x40, 0x00, 0x0f, 0x18, 0x00, 0xf8, 0x04, 0x05, 0x06, 0x07,
    0x00, 0x00, 0x81, 0xbf,
];

pub fn compile_sampled_shader() -> Result<String, Box<dyn Error>> {
    Ok(compile_graphics(
        Architecture::Gfx1030,
        include_bytes!("../../../fixtures/rdna2/x9-varying-vs.bin"),
        IMAGE_SAMPLE_LZ_PS,
    )?
    .msl)
}

pub type WindowFrameObserver = Arc<dyn Fn(&[u8], usize, usize, u64) + Send + Sync>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresentationConfig {
    pub resolution: PresentationResolution,
    pub fullscreen: bool,
    pub explicit_output_resolution: bool,
}

pub fn install_metal(state: &ServicesState) -> Result<(), Box<dyn Error>> {
    install_metal_with_config(state, None, None, PresentationConfig::default(), None)
}

pub fn install_metal_with_observer(
    state: &ServicesState,
    observer: WindowFrameObserver,
) -> Result<(), Box<dyn Error>> {
    install_metal_with_config(state, None, Some(observer), PresentationConfig::default(), None)
}

pub fn install_metal_profiled(
    state: &ServicesState,
    profile: Arc<MetalRenderProfile>,
) -> Result<(), Box<dyn Error>> {
    install_metal_with_config(state, Some(profile), None, PresentationConfig::default(), None)
}

pub fn install_metal_with_config(
    state: &ServicesState,
    profile: Option<Arc<MetalRenderProfile>>,
    frame_observer: Option<WindowFrameObserver>,
    config: PresentationConfig,
    stats_out: Option<Arc<Mutex<Option<PresentationStats>>>>,
) -> Result<(), Box<dyn Error>> {
    config.resolution.validate()?;
    install_metal_backend(state, profile, frame_observer, config, stats_out)
}

#[path = "d3d11_metal_backend.rs"]
mod d3d11_metal_backend;
#[path = "d3d9_metal_backend.rs"]
mod d3d9_metal_backend;

fn install_metal_backend(
    state: &ServicesState,
    profile: Option<Arc<MetalRenderProfile>>,
    frame_observer: Option<WindowFrameObserver>,
    config: PresentationConfig,
    stats_out: Option<Arc<Mutex<Option<PresentationStats>>>>,
) -> Result<(), Box<dyn Error>> {
    let flat_msl = compile_rgba_shader()?;
    let sampled_msl = compile_sampled_shader()?;
    let gpu = Arc::new(NativeCompute::new()?);
    d3d11_metal_backend::install(state, Arc::clone(&gpu));
    d3d9_metal_backend::install(state, Arc::clone(&gpu));
    let presenter = Arc::new(MetalGuestPresenter::new(Arc::clone(&gpu))?);
    let d3d9_presenter = Arc::clone(&presenter);
    use xenora_loader::services::d3d9::{self, PresentRequest};
    d3d9::set_presenter(state, move |request| match request {
        PresentRequest::Present {
            device,
            width,
            height,
            pixels,
        } => d3d9_presenter
            .present(device, width, height, pixels)
            .map(Some)
            .map_err(|e| e.to_string()),
        PresentRequest::Release(device) => d3d9_presenter
            .release(device)
            .map(|()| None)
            .map_err(|e| e.to_string()),
    });

    if memory_ledger::is_active() {
        let device_owner = Arc::downgrade(&gpu);
        memory_ledger::register_metal_device(move || {
            let reading = device_owner.upgrade()?.device_memory_snapshot();
            Some(MetalMemoryReading {
                allocated_bytes: reading.allocated_bytes,
                recommended_working_set_bytes: reading.recommended_working_set_bytes,
                max_buffer_length_bytes: reading.max_buffer_length_bytes,
                unified_memory: reading.unified_memory,
                highest_known_apple_family: reading.highest_known_apple_family,
                metal4_family_supported: reading.metal4_family_supported,
                argument_buffer_tier: reading.argument_buffer_tier,
                bc_texture_compression_supported: reading.bc_texture_compression_supported,
                max_threads_per_threadgroup: reading.max_threads_per_threadgroup,
                max_threadgroup_memory_bytes: reading.max_threadgroup_memory_bytes,
            })
        });
    }
    let mut graphics = state
        .graphics
        .lock()
        .map_err(|_| "the hosted graphics context is poisoned")?;
    graphics.set_dxgi_present_backend(move |request| match request {
        DxgiPresentRequest::Present(frame) => presenter
            .present(frame.swapchain, frame.width, frame.height, &frame.pixels)
            .map(Some)
            .map_err(backend_error),
        DxgiPresentRequest::Release(swapchain) => presenter
            .release(swapchain)
            .map(|()| None)
            .map_err(backend_error),
    let msaa_gpu=Arc::clone(&gpu);
    graphics.set_phoenix_v16_msaa_factory(move |d,alias|{
        let previous=match alias {Some(t)=>Some(t.as_ref().downcast_ref::<xenora_metal::resources::PhoenixV16Msaa>().ok_or(GraphicsError::Unsupported("MSAA token type"))?),None=>None};
        let fmt=if d.depth{20}else if d.samples>1{28}else{u32::from_le_bytes(d.clear[..4].try_into().unwrap())};
        let result=msaa_gpu.phoenix_v370_place_typed(d.width,d.height,d.samples,d.depth,usize::try_from(d.bytes).map_err(|_|GraphicsError::InvalidDescriptor)?,previous,fmt).map_err(backend_error)?;
        Ok(Arc::new(result) as xenora_loader::graphics::PhoenixV16MsaaToken)
    });
    let clear_gpu=Arc::clone(&gpu);
    graphics.set_phoenix_v18_clear(move |token,clear|{
        use xenora_loader::graphics::PhoenixV18Clear;
        let resource=token.downcast_ref::<xenora_metal::resources::PhoenixV16Msaa>().ok_or(GraphicsError::InvalidDescriptor)?;
        let (c,d,s)=match clear{PhoenixV18Clear::Color(c)=>(Some(c),None,None),PhoenixV18Clear::Depth{flags,depth,stencil}=>(None,(flags&1!=0).then_some(depth),(flags&2!=0).then_some(stencil))};
        clear_gpu.phoenix_v18_clear_msaa(resource,c,d,s).map_err(backend_error)
    });
    let v368_resolve_gpu=Arc::clone(&gpu);
    graphics.set_phoenix_v368_resolve(move |token|{
        let r=token.downcast_ref::<xenora_metal::resources::PhoenixV16Msaa>().ok_or(GraphicsError::InvalidDescriptor)?;
        v368_resolve_gpu.phoenix_v368_resolve_rgba8(r).map_err(backend_error)
    });
    let v369_gpu=Arc::clone(&gpu);
    graphics.set_phoenix_v369_alpha_read(move |token|{
        let native=token.downcast_ref::<xenora_metal::resources::PhoenixV16Msaa>().ok_or(GraphicsError::InvalidDescriptor)?;
        v369_gpu.phoenix_v370_read_color(native).map_err(backend_error)
    });
    let v370_gpu=Arc::clone(&gpu);
    graphics.set_phoenix_v370_bgra_write(move |token,bytes|{
        let native=token.downcast_ref::<xenora_metal::resources::PhoenixV16Msaa>().ok_or(GraphicsError::InvalidDescriptor)?;
        v370_gpu.phoenix_v370_write_bgra(native,bytes).map_err(backend_error)
    });
    let fence_gpu = Arc::clone(&gpu);
    graphics.set_native_fence_factory(move |initial| {
        let fence = fence_gpu.new_render_fence(initial).map_err(backend_error)?;
        let adapter: NativeFence = Box::new(move |operation| {
            match operation {
                FenceOperation::CompletedValue => fence.completed_value(),
                FenceOperation::Signal(value) => fence.signal(value),
                FenceOperation::QueueWait { value, timeout } => fence.queue_wait(value, timeout),
                FenceOperation::HostWait { value, timeout } => fence.host_wait(value, timeout),
            }
            .map_err(backend_error)
        });
        Ok(adapter)
    })?;
    graphics.set_frame_backend(MetalFrameBackend::new(&gpu)?)?;
    let compute_gpu = Arc::clone(&gpu);
    graphics.set_metal_compute_backend(move |source, dispatch| {
        compute_gpu
            .run_guest_dispatch(source, dispatch)
            .map_err(backend_error)
    });
    let flat_gpu = Arc::clone(&gpu);
    let flat_profile = profile.clone();
    graphics.set_metal_backend(move |vertices, (width, height), clear| {
        profile_draw(flat_profile.as_deref(), |profiled| {
            let entries = [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT];
            let colors = &[[0.0; 4]; 3];
            let extent = [width, height];
            if profiled {
                flat_gpu.render_rgba8_profiled(&flat_msl, entries, vertices, colors, extent, clear)
            } else {
                flat_gpu
                    .render_rgba8(&flat_msl, entries, vertices, colors, extent, clear)
                    .map(|pixels| (pixels, None))
            }
            .map_err(backend_error)
        })
    });
    let sampled_gpu = Arc::clone(&gpu);
    let sampled_profile = profile.clone();
    graphics.set_metal_textured_backend(move |draw| {
        profile_draw(sampled_profile.as_deref(), |_| {
            render_sampled(&sampled_gpu, &sampled_msl, draw).map(|pixels| (pixels, None))
        })
    });
    let translated_gpu = Arc::clone(&gpu);
    graphics.set_metal_translated_backend(move |draw| render_translated(&translated_gpu, draw));
    if gpu.supports_raytracing() {
        graphics.set_raytracing_backend(
            xenora_metal::raytracing::PersistentRaytracingBackend::new(&gpu)?,
        )?;
    }
    let cache = std::sync::Mutex::new(xenora_metal::TranslatedSurfaceCache::new());
    graphics.set_metal_translated_pass_backend(move |pass| {
        cache
            .lock()
            .map_err(|_| GraphicsError::BackendError("translated surface cache poisoned".into()))?
            .render(
                &gpu,
                pass.msl,
                [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT],
                &pass.draw,
                pass.vertex_constant_buffer_bytes,
                pass.fragment_constant_buffer_bytes,
                pass.writes_depth,
                xenora_metal::TranslatedSurfaceBindings {
                    colors: pass.color_resources,
                    depth: pass.depth_resource,
                    fragment_textures: pass.fragment_resources,
                    vertex_textures: pass.vertex_resources,
                },
            )
            .map_err(backend_error)
    let rdna2_gpu = Arc::clone(&gpu);
    let rdna2_profile = profile;
    graphics.set_rdna2_pipeline_backend(
        |vs, ps| {
            let compiled = compile_graphics(Architecture::Gfx1030, vs, ps)
                .map_err(|err| GraphicsError::BackendError(format!("RDNA2 compile: {err}")))?;
            Ok(CompiledRdna2Pipeline {
                uses_textures: compiled.msl.contains("texture2d<float>"),
                msl: compiled.msl,
                prepared: None,
            })
        },
        move |draw: &Rdna2Draw<'_>| {
            profile_draw(rdna2_profile.as_deref(), |profiled| {
                let entries = [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT];
                if let (Some(texcoords), Some(texture), Some(sampler)) =
                    (draw.texcoords, draw.texture, draw.sampler)
                {
                    let sampled = TexturedDraw {
                        positions: draw.positions,
                        texcoords,
                        viewport: draw.viewport,
                        clear_color: draw.clear_color,
                        texture,
                        sampler,
                    };
                    render_sampled(&rdna2_gpu, draw.msl, &sampled).map(|pixels| (pixels, None))
                } else {
                    let colors = &[[0.0; 4]; 3];
                    let extent = [draw.viewport.0, draw.viewport.1];
                    if profiled {
                        rdna2_gpu.render_rgba8_profiled(
                            draw.msl,
                            entries,
                            &draw.positions,
                            colors,
                            extent,
                            draw.clear_color,
                        )
                    } else {
                        rdna2_gpu
                            .render_rgba8(
                                draw.msl,
                                entries,
                                &draw.positions,
                                colors,
                                extent,
                                draw.clear_color,
                            )
                            .map(|pixels| (pixels, None))
                    }
                    .map_err(backend_error)
                }
            })
        },
    );

    // Explicit-ABI guest pipelines: the compiler receives the pipeline's
    // declared ABI, prepares the native Metal pipeline state, and the renderer
    // binds exactly the streams the caller supplies.

    // PHOENIX_V40_WAVE_RUNNER: the same real device owned by the hosted runner.
    let fragment_gpu = Arc::clone(&gpu);
    graphics.set_phoenix_v40_fragment_backend(move |code, snapshot, vgprs, interpolated| {
        phoenix_v40_native_fragment(&fragment_gpu, code, snapshot, vgprs, interpolated)
    });
    let abi_compile_gpu = Arc::clone(&gpu);
    let abi_gpu = Arc::clone(&gpu);
    graphics.set_rdna2_abi_pipeline_backend(
        move |vs, ps, abi| {
            let compiled = compile_graphics_with_abi(Architecture::Gfx1030, vs, ps, abi)
                .map_err(|err| GraphicsError::BackendError(format!("RDNA2 ABI compile: {err}")))?;
            let prepared = abi_compile_gpu
                .prepare_render_pipeline(&PreparedPipelineDesc::single_rgba8(
                    compiled.msl.clone(),
                    VERTEX_ENTRY_POINT,
                    PIXEL_ENTRY_POINT,
                ))
                .map_err(backend_error)?;
            Ok(CompiledRdna2Pipeline {
                uses_textures: compiled.msl.contains("texture2d<float>"),
                msl: compiled.msl,
                prepared: Some(Arc::clone(&prepared) as Arc<dyn std::any::Any + Send + Sync>),
            })
        },
        move |draw: &AbiGeometryDraw<'_>| {
            // PHOENIX_V39_PRODUCTION_DRAW: preserve the declared draw contract.
            let expected = phoenix_v39_rgba_extent(draw.viewport, draw.vertex_count,
                draw.instance_count, draw.initial_pixels, draw.texture.is_some(), draw.sampler.is_some())?;
            let vertex: Vec<MetalBufferStream<'_>> = draw
                .vertex_buffers
                .iter()
                .map(|stream| MetalBufferStream {
                    slot: stream.slot,
                    bytes: &stream.bytes,
                })
                .collect();
            let constants: Vec<MetalBufferStream<'_>> = draw
                .constant_buffers
                .iter()
                .map(|stream| MetalBufferStream {
                    slot: stream.slot,
                    bytes: &stream.bytes,
                })
                .collect();
            let prepared = draw.prepared
                .and_then(|any| any.downcast_ref::<PreparedRenderPipeline>())
                .ok_or(GraphicsError::NativeMetalRequired)?;
            {
                let uploaded = if let (Some(tex), Some(samp)) = (draw.texture, draw.sampler) {
                    let expanded;
                    let upload_bytes = match tex.format {
                        TextureFormat::Rgba8Unorm => tex.bytes,
                        TextureFormat::R8Unorm => {
                            if tex.bytes.len() != tex.format.level_size(tex.width, tex.height) {
                                return Err(GraphicsError::InvalidDescriptor);
                            }
                            expanded = tex.bytes.iter().flat_map(|&r| [r, 0, 0, 255]).collect::<Vec<u8>>();
                            expanded.as_slice()
                        }
                        _ => return Err(GraphicsError::Unsupported("explicit-ABI texture format")),
                    };
                    let address = |mode| match mode {
                        D3D12_TEXTURE_ADDRESS_MODE_CLAMP => Ok(AddressMode::ClampToEdge),
                        D3D12_TEXTURE_ADDRESS_MODE_WRAP => Ok(AddressMode::Wrap),
                        D3D12_TEXTURE_ADDRESS_MODE_MIRROR => Ok(AddressMode::Mirror),
                        D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE => Ok(AddressMode::MirrorOnce),
                        D3D12_TEXTURE_ADDRESS_MODE_BORDER => Ok(AddressMode::ClampToBorder),
                        _ => Err(GraphicsError::Unsupported("sampler address mode")),
                    };
                    let mut sampler_desc = SamplerDesc::nearest_clamp();
                    phoenix_v368_apply_sampler(&mut sampler_desc,&samp)?;
                    sampler_desc.address_u = address(samp.address_u)?;
                    sampler_desc.address_v = address(samp.address_v)?;
                    sampler_desc.border_color = border_color(&samp)?;
                    let sampler =
                        MetalSampler::new(abi_gpu.device(), sampler_desc).map_err(backend_error)?;
                    let desc = Rgba8TextureDesc::new(tex.width as usize, tex.height as usize, 1)
                        .map_err(backend_error)?;
                    let level = Rgba8MipLevel::new_packed(
                        0,
                        tex.width as usize,
                        tex.height as usize,
                        upload_bytes,
                    );
                    let texture = MetalRgba8Texture::upload(abi_gpu.device(), desc, &[level])
                        .map_err(backend_error)?;
                    Some((texture, sampler))
                } else {
                    None
                };
                let pixels = abi_gpu
                    .render_with_prepared_pipeline(
                        prepared,
                        &vertex,
                        &constants,
                        None,
                        draw.vertex_count,
                        draw.instance_count,
                        [draw.viewport.0, draw.viewport.1],
                        draw.clear_color,
                        draw.initial_pixels,
                        uploaded.as_ref().map(|(t, s)| (t, s)),
                    )
                    .map_err(backend_error)?;
                phoenix_v39_exact_pixels(pixels, expected)
            }
        },
    );

    // PHOENIX_V43_STAGE_ABI: compile and prepare the two distinct stage ABIs.
    let stage_gpu = Arc::clone(&gpu);
    graphics.set_phoenix_v43_stage_compiler(move |vs, ps, va, pa| {
        let compiled = xenora_shader::compile_graphics_with_stage_abi(Architecture::Gfx1030, vs, ps, va, pa)
            .map_err(|e| GraphicsError::BackendError(format!("V43 stage ABI compile: {e}")))?;
        let prepared = stage_gpu.prepare_render_pipeline(&PreparedPipelineDesc::single_rgba8(
            compiled.msl.clone(), VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT)).map_err(backend_error)?;
        Ok(CompiledRdna2Pipeline {
            uses_textures: compiled.msl.contains("texture2d<float>"), msl: compiled.msl,
            prepared: Some(prepared as Arc<dyn std::any::Any + Send + Sync>),
        })
    });

    // PHOENIX_V44_EXPLICIT_NATIVE: translated explicit IA with exact
    // attachment formats and separately bound VS/PS streams.
    let v44_compile_gpu=Arc::clone(&gpu);
    let v44_render_gpu=Arc::clone(&gpu);
    graphics.set_phoenix_v44_backend(move |vs,ps,va,pa,color,depth,blend| {
        let compiled=xenora_shader::compile_graphics_with_stage_abi(Architecture::Gfx1030,vs,ps,va,pa)
            .map_err(|e|GraphicsError::BackendError(format!("V44 explicit shader compile: {e}")))?;
        let mut desc=PreparedPipelineDesc::single_rgba8(compiled.msl.clone(),VERTEX_ENTRY_POINT,PIXEL_ENTRY_POINT);
        desc.color_formats[0]=xenora_metal::PreparedRenderTargetFormat::from_dxgi(color).ok_or(GraphicsError::InvalidDescriptor)?;
        desc.depth_format=xenora_metal::PreparedDepthFormat::from_dxgi(depth).ok_or(GraphicsError::InvalidDescriptor)?;
        desc.attachments[0]=phoenix_v371_native_blend(blend)?;
        let prepared=v44_compile_gpu.prepare_render_pipeline(&desc).map_err(backend_error)?;
        let mut expected_t:Vec<_>=pa.texture_bindings.iter().map(|b|b.texture).collect();expected_t.sort_unstable();expected_t.dedup();
        let mut expected_s:Vec<_>=pa.texture_bindings.iter().map(|b|b.sampler_index).collect();expected_s.sort_unstable();expected_s.dedup();
        if prepared.fragment_texture_slots!=expected_t||prepared.fragment_sampler_slots!=expected_s||!prepared.vertex_texture_slots.is_empty()||!prepared.vertex_sampler_slots.is_empty(){
            return Err(GraphicsError::BackendError("V46 texture/sampler Metal reflection mismatch".into()));
        }
        Ok(CompiledRdna2Pipeline{uses_textures:!expected_t.is_empty(),msl:compiled.msl,prepared:Some(prepared as Arc<dyn std::any::Any+Send+Sync>)})
    },move |draw| {
        let prepared=draw.prepared.downcast_ref::<PreparedRenderPipeline>().ok_or(GraphicsError::NativeMetalRequired)?;
        let vertex:Vec<_>=draw.vertex_buffers.iter().map(|b|MetalBufferStream{slot:b.slot,bytes:&b.bytes}).collect();
        let constants:Vec<_>=draw.constant_buffers.iter().map(|b|MetalBufferStream{slot:b.slot,bytes:&b.bytes}).collect();
        let depth=if let Some(token)=draw.depth {
            use xenora_metal::{DepthCompare as C,DepthState};
            let compare=match draw.depth_state[0]{1=>C::Never,2=>C::Less,3=>C::Equal,4=>C::LessEqual,5=>C::Greater,6=>C::NotEqual,7=>C::GreaterEqual,8=>C::Always,_=>return Err(GraphicsError::InvalidDescriptor)};
            let d=token.downcast_ref::<xenora_metal::resources::PhoenixV16Msaa>().ok_or(GraphicsError::InvalidDescriptor)?;
            Some((d,DepthState{compare,write:draw.depth_state[1]!=0}))
        }else{None};
        let stencil=if depth.is_some()&&draw.stencil[0]!=0{Some((draw.stencil,draw.stencil_reference))}else{None};

        // PHOENIX_V46_FIRST_DRAW_RECOVERY: upload only the actual resolved
        // view, and bind all reflected fragment texture/sampler slots.
        let mut uploaded=Vec::new();
        for tex in draw.textures {
            if tex.visibility!=5{return Err(GraphicsError::InvalidDescriptor);}
            let expanded;
            let bytes=match tex.format {
                TextureFormat::Rgba8Unorm=>tex.bytes,
                TextureFormat::R8Unorm=>{expanded=tex.bytes.iter().flat_map(|&r|[r,0,0,255]).collect::<Vec<_>>();expanded.as_slice()},
                _=>return Err(GraphicsError::Unsupported("V46 sampled format")),
            };
            let desc=Rgba8TextureDesc::new(tex.width as usize,tex.height as usize,1).map_err(backend_error)?;
            let level=Rgba8MipLevel::new_packed(0,tex.width as usize,tex.height as usize,bytes);
            uploaded.push((tex.slot,MetalRgba8Texture::upload(v44_render_gpu.device(),desc,&[level]).map_err(backend_error)?));
        }
        let mut native_samplers=Vec::new();
        for item in draw.samplers {
            if item.visibility!=5{return Err(GraphicsError::InvalidDescriptor);}
            let s=item.desc;
            let mut desc=SamplerDesc::nearest_clamp();
            use xenora_texture::FilterMode;
            if s.filter&!0x15!=0||s.mip_lod_bias!=0.||s.min_lod!=0.||s.max_lod.is_nan()||s.max_lod<0.{return Err(GraphicsError::InvalidDescriptor);}
            let f=|mask|if s.filter&mask!=0{FilterMode::Linear}else{FilterMode::Nearest};
            desc.min_filter=f(0x10);desc.mag_filter=f(4);desc.mip_filter=f(1);desc.min_lod=s.min_lod;desc.max_lod=s.max_lod;
            let address=|mode|match mode{D3D12_TEXTURE_ADDRESS_MODE_CLAMP=>Ok(AddressMode::ClampToEdge),D3D12_TEXTURE_ADDRESS_MODE_WRAP=>Ok(AddressMode::Wrap),D3D12_TEXTURE_ADDRESS_MODE_MIRROR=>Ok(AddressMode::Mirror),D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE=>Ok(AddressMode::MirrorOnce),D3D12_TEXTURE_ADDRESS_MODE_BORDER=>Ok(AddressMode::ClampToBorder),_=>Err(GraphicsError::InvalidDescriptor)};
            desc.address_u=address(s.address_u)?;desc.address_v=address(s.address_v)?;desc.border_color=border_color(s)?;
            native_samplers.push((item.slot,MetalSampler::new(v44_render_gpu.device(),desc).map_err(backend_error)?));
        }
        let textures:Vec<_>=uploaded.iter().map(|(slot,texture)|xenora_metal::MetalTextureBinding{stage:xenora_metal::MetalResourceStage::Fragment,slot:*slot,texture}).collect();
        let samplers:Vec<_>=native_samplers.iter().map(|(slot,sampler)|xenora_metal::MetalSamplerBinding{stage:xenora_metal::MetalResourceStage::Fragment,slot:*slot,sampler}).collect();
        v44_render_gpu.render_with_resource_bindings(prepared,&vertex,&constants,None,draw.vertex_count,1,
            [draw.viewport.0,draw.viewport.1],draw.clear,draw.initial,&textures,&samplers,None,depth,stencil).map_err(backend_error)
    });

    // V36: compile the exact shader pair and use the prepared native cache.
    let v36_compile_gpu=Arc::clone(&gpu);
    let v36_render_gpu=Arc::clone(&gpu);
    graphics.set_phoenix_v36_graphics_backend(
        move |vs,ps,color_format,depth_format,blend| {
            use xenora_shader::phoenix_v36_graphics as v36;
            let compiled=v36::compile(vs,ps,&v36::Abi::new(0))
                .map_err(|e|GraphicsError::BackendError(format!("V36 graphics compile: {e}")))?;
            let mut desc=PreparedPipelineDesc::single_rgba8(compiled.msl.clone(),v36::VERTEX_ENTRY,v36::PIXEL_ENTRY);
            desc.color_formats[0]=xenora_metal::PreparedRenderTargetFormat::from_dxgi(color_format).ok_or(GraphicsError::InvalidDescriptor)?;
            desc.depth_format=xenora_metal::PreparedDepthFormat::from_dxgi(depth_format).ok_or(GraphicsError::InvalidDescriptor)?;
            desc.attachments[0]=phoenix_v371_native_blend(blend)?;
            let prepared=v36_compile_gpu.prepare_render_pipeline(&desc).map_err(backend_error)?;
            if !prepared.vertex_buffer_slots.contains(&0) || !prepared.vertex_buffer_slots.contains(&v36::FAULT_SLOT) {
                return Err(GraphicsError::BackendError("V36 shader reflection disagrees with root/fault ABI".into()));
            }
            Ok(CompiledRdna2Pipeline{uses_textures:false,msl:compiled.msl,prepared:Some(prepared as Arc<dyn std::any::Any+Send+Sync>)})
        },
        move |draw| {
            let prepared=draw.prepared.downcast_ref::<PreparedRenderPipeline>().ok_or(GraphicsError::NativeMetalRequired)?;
            if let Some(token)=draw.depth{
                use xenora_metal::{DepthCompare as C,DepthState};
                let compare=match draw.depth_state[0]{1=>C::Never,2=>C::Less,3=>C::Equal,4=>C::LessEqual,5=>C::Greater,6=>C::NotEqual,7=>C::GreaterEqual,8=>C::Always,_=>return Err(GraphicsError::InvalidDescriptor)};
                let depth=token.downcast_ref::<xenora_metal::resources::PhoenixV16Msaa>().ok_or(GraphicsError::InvalidDescriptor)?;
                return v36_render_gpu.phoenix_v371_render_stencil_checked(prepared,MetalBufferStream{slot:0,bytes:draw.root_packet},draw.indices.map(|i|(i,draw.vertex_count)),draw.vertex_count,[draw.viewport.0,draw.viewport.1],draw.clear_color,draw.initial_pixels,xenora_shader::phoenix_v36_graphics::FAULT_SLOT,depth,DepthState{compare,write:draw.depth_state[1]!=0},draw.stencil_state,draw.stencil_reference).map_err(backend_error);
            }
            if draw.color_format!=28 {
                return v36_render_gpu.render_with_prepared_pipeline_raw_checked(
                    prepared,MetalBufferStream{slot:0,bytes:draw.root_packet},
                    draw.indices.map(|i|(i,draw.vertex_count)),draw.vertex_count,1,
                    [draw.viewport.0,draw.viewport.1],draw.clear_color,draw.initial_pixels,
                    xenora_shader::phoenix_v36_graphics::FAULT_SLOT).map_err(backend_error);
            }
            v36_render_gpu.render_with_prepared_pipeline_checked(
                prepared,MetalBufferStream{slot:0,bytes:draw.root_packet},
                draw.indices.map(|i|(i,draw.vertex_count)),draw.vertex_count,1,
                [draw.viewport.0,draw.viewport.1],draw.clear_color,draw.initial_pixels,
                xenora_shader::phoenix_v36_graphics::FAULT_SLOT).map_err(backend_error)
        },
    );
    let v366_clear_gpu=Arc::clone(&gpu);
    graphics.set_phoenix_v36_6_color_clear(move |format,extent,color|{
        let format=xenora_metal::PreparedRenderTargetFormat::from_dxgi(format).ok_or(GraphicsError::InvalidDescriptor)?;
        v366_clear_gpu.phoenix_v366_clear_color(format,extent,color).map_err(backend_error)
    });
    struct HeadlessPresenter(MetalPresenter);

    // SAFETY: Constructed exclusively with `new_headless_presenter` (which holds
    // Metal device/queue/shared-event/ring textures, without a CoreAnimation layer)
    // and synchronized behind a `Mutex`.
    unsafe impl Send for HeadlessPresenter {}

    let present_gpu = Arc::clone(&gpu);
    let presenter_slot: Mutex<Option<HeadlessPresenter>> = Mutex::new(None);
    let scaled_headless = config.explicit_output_resolution && frame_observer.is_none();
    graphics.set_native_presenter(move |pixels, width, height, sequence| {
        let mut guard = presenter_slot
            .lock()
            .map_err(|_| backend_error("presenter lock poisoned"))?;
        let target_extent = if scaled_headless {
            config.resolution.extent()
        } else {
            (width, height)
        };
        let presenter = &mut match guard.as_mut() {
            Some(existing) => {
                if existing.0.extent() != target_extent {
                    existing
                        .0
                        .resize(target_extent.0, target_extent.1)
                        .map_err(backend_error)?;
                }
                existing
            }
            None => {
                let created = present_gpu
                    .new_headless_presenter(target_extent.0, target_extent.1)
                    .map_err(backend_error)?;
                guard.insert(HeadlessPresenter(created))
            }
        }
        .0;
        let mut frame = presenter.acquire_frame().map_err(backend_error)?;
        if scaled_headless {
            frame
                .encode_present_rgba8_scaled(
                    pixels,
                    width,
                    height,
                    UpscaleFilter::Bilinear,
                    config.resolution.aspect_ratio(),
                )
                .map_err(backend_error)?;
            let presented = frame.finish_and_wait().map_err(backend_error)?;
            // Verify full-frame RGBA8 readback on the first and milestone frames
            // without imposing per-frame multi-megabyte CPU readbacks on every frame.
            if sequence == 1 || sequence % 120 == 0 {
                // SAFETY: `finish_and_wait` completed the GPU render pass writing
                // to `presented.texture`, and the mutex prevents concurrent reuse.
                let readback = unsafe {
                    MetalPresenter::read_texture_rgba8(
                        &presented.texture,
                        target_extent.0,
                        target_extent.1,
                    )
                }
                .map_err(backend_error)?;
                if readback.len() != target_extent.0 * target_extent.1 * 4 {
                    return Err(backend_error(
                        "native Metal scaled presentation readback size mismatch",
                    ));
                }
            }
        } else {
            frame.encode_upload_rgba8(pixels).map_err(backend_error)?;
            let presented = frame.finish_and_wait().map_err(backend_error)?;
            // SAFETY: `finish_and_wait` completed the Metal command buffer writing to
            // `presented.texture`, and the lock prevents any concurrent reuse.
            let readback =
                unsafe { MetalPresenter::read_texture_rgba8(&presented.texture, width, height) }
                    .map_err(backend_error)?;
            if readback != pixels {
                return Err(backend_error(
                    "native Metal presentation readback mismatch",
                ));
            }
        }
        if let Some(stats_sink) = &stats_out
            && let Ok(mut slot) = stats_sink.lock()
        {
            *slot = Some(presenter.stats().clone());
        }
        if let Some(observer) = &frame_observer {
            observer(pixels, width, height, sequence);
        }
        Ok(())
    });
    Ok(())
}

fn profile_draw(
    profile: Option<&MetalRenderProfile>,
    draw: impl FnOnce(bool) -> Result<(Vec<u8>, Option<f64>), GraphicsError>,
) -> Result<Vec<u8>, GraphicsError> {
    let Some(profile) = profile else {
        return draw(false).map(|(pixels, _)| pixels);
    };
    let started = Instant::now();
    let (pixels, gpu_seconds) = draw(true)?;
    let elapsed = Instant::now()
        .checked_duration_since(started)
        .ok_or_else(|| backend_error("Metal profile clock moved backwards"))?;
    let gpu_elapsed = gpu_seconds
        .filter(|&seconds| seconds > 0.0)
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    profile
        .record(elapsed, gpu_elapsed)
        .map_err(backend_error)?;
    Ok(pixels)
}

/// Submit one guest textured draw through the production Metal device.
fn render_sampled(
    gpu: &NativeCompute,
    msl: &str,
    draw: &TexturedDraw<'_>,
) -> Result<Vec<u8>, GraphicsError> {
    let address = |mode| match mode {
        D3D12_TEXTURE_ADDRESS_MODE_CLAMP => Ok(AddressMode::ClampToEdge),
        D3D12_TEXTURE_ADDRESS_MODE_WRAP => Ok(AddressMode::Wrap),
        D3D12_TEXTURE_ADDRESS_MODE_MIRROR => Ok(AddressMode::Mirror),
        D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE => Ok(AddressMode::MirrorOnce),
        D3D12_TEXTURE_ADDRESS_MODE_BORDER => Ok(AddressMode::ClampToBorder),
        _ => Err(GraphicsError::Unsupported("sampler address mode")),
    };
    let mut sampler_desc = SamplerDesc::nearest_clamp();
    phoenix_v368_apply_sampler(&mut sampler_desc,&draw.sampler)?;
    sampler_desc.address_u = address(draw.sampler.address_u)?;
    sampler_desc.address_v = address(draw.sampler.address_v)?;
    sampler_desc.border_color = border_color(&draw.sampler)?;
    let sampler = MetalSampler::new(gpu.device(), sampler_desc).map_err(backend_error)?;
    let entries = [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT];
    let extent = [draw.viewport.0, draw.viewport.1];
    let width = draw.texture.width as usize;
    let height = draw.texture.height as usize;
    match draw.texture.format {
        TextureFormat::Rgba8Unorm | TextureFormat::R8Unorm => {
            let expanded;
            let bytes = if draw.texture.format == TextureFormat::R8Unorm {
                if draw.texture.bytes.len() != draw.texture.format.level_size(draw.texture.width, draw.texture.height) {
                    return Err(GraphicsError::InvalidDescriptor);
                }
                expanded = draw.texture.bytes.iter().flat_map(|&r| [r, 0, 0, 255]).collect::<Vec<u8>>();
                expanded.as_slice()
            } else { draw.texture.bytes };
            let desc = Rgba8TextureDesc::new(width, height, 1).map_err(backend_error)?;
            let level = Rgba8MipLevel::new_packed(0, width, height, bytes);
            let texture =
                MetalRgba8Texture::upload(gpu.device(), desc, &[level]).map_err(backend_error)?;
            gpu.render_rgba8_sampled(
                msl,
                entries,
                &draw.positions,
                &draw.texcoords,
                extent,
                draw.clear_color,
                Some((&texture, &sampler)),
            )
            .map_err(backend_error)
        }
        TextureFormat::R32Uint => Err(GraphicsError::Unsupported(
            "integer (R32_UINT) texture sampling in the native RGBA8 renderer",
        )),
        TextureFormat::Bc1Unorm => {
            let row_pitch = width.div_ceil(4) * 8;
            let desc = Bc1UploadDesc {
                width,
                height,
                mips: 1,
                layers: 1,
                format: 1,
                usage: 1,
                row_pitch,
                slice_pitch: row_pitch * height.div_ceil(4),
            };
            let upload = Bc1Upload::new(draw.texture.bytes, desc)
                .map_err(|error| GraphicsError::BackendError(format!("BC1 upload: {error:?}")))?;
            gpu.render_rgba8_sampled_bc1(
                msl,
                entries,
                &draw.positions,
                &draw.texcoords,
                extent,
                draw.clear_color,
                &upload,
                &sampler,
            )
            .map_err(backend_error)
        }
        _ => Err(GraphicsError::Unsupported(
            "texture format on legacy authored draw",
        )),
    }
}

/// Submit one complete translated indexed draw through the production Metal device.
fn render_translated(
    gpu: &NativeCompute,
    draw: &TranslatedDraw<'_>,
) -> Result<xenora_loader::graphics::TranslatedDrawOutput, GraphicsError> {
    let texture = draw
        .texture
        .map(|view| {
            let desc = Rgba8TextureDesc::new(view.width as usize, view.height as usize, 1)
                .map_err(backend_error)?;
            let level =
                Rgba8MipLevel::new_packed(0, view.width as usize, view.height as usize, view.bytes);
            MetalRgba8Texture::upload(gpu.device(), desc, &[level]).map_err(backend_error)
        })
        .transpose()?;
    let sampler =
        MetalSampler::new(gpu.device(), SamplerDesc::nearest_clamp()).map_err(backend_error)?;
    let texture_binding = texture.as_ref().map(|texture| (texture, &sampler));
    let constants = draw.constant_buffer.map(|bytes| {
        [
            TranslatedConstantBuffer { slot: 0, bytes },
        ]
    });
    let (vertex_constants, fragment_constants) = if let Some(constants) = &constants {
        (&constants[..1], &constants[1..])
    } else {
        (&[][..], &[][..])
    };
    let indices = match (draw.indices16, draw.indices32) {
        (Some(indices), None) => IndexBuffer::U16(indices),
        (None, Some(indices)) => IndexBuffer::U32(indices),
        _ => {
            return Err(GraphicsError::InvalidDescriptor);
        }
    };
    let output = gpu
        .render_translated_indexed(&TranslatedIndexedScene {
            source: draw.msl,
            entries: [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT],
            extent: draw.extent,
            clear_color: draw.clear_color,
            positions: draw.positions,
            attributes: draw.attributes,
            indices,
            start_index: draw.start_index,
            index_count: draw.index_count,
            base_vertex: draw.base_vertex,
            instance_count: 1,
            start_instance_location: 0,
            instances: None,
            sampled_textures: &[],
            texture: texture_binding,
            vertex_constants,
            fragment_constants,
            depth: draw.depth.map(|(clear, test, write)| TranslatedDepth {
                clear,
                compare: if test {
                    DepthCompare::Less
                } else {
                    DepthCompare::Always
                },
                write,
            }),
        })
        .map_err(backend_error)?;
    Ok(xenora_loader::graphics::TranslatedDrawOutput {
        color: output.color,
        depth: output.depth,
    })

// PHOENIX_V39_PRODUCTION_DRAW
/// The explicit-ABI adapter must not silently lose state in a legacy fallback.
fn phoenix_v39_rgba_extent(extent: (usize, usize), vertices: u32, instances: u32,
    initial: Option<&[u8]>, has_texture: bool, has_sampler: bool,
) -> Result<usize, GraphicsError> {
    if vertices == 0 || vertices % 3 != 0 || instances == 0 ||
       extent.0 == 0 || extent.1 == 0 || has_texture != has_sampler {
        return Err(GraphicsError::InvalidDescriptor);
    }
    let bytes = extent.0.checked_mul(extent.1).and_then(|n| n.checked_mul(4))
        .ok_or(GraphicsError::InvalidDescriptor)?;
    if initial.is_some_and(|p| p.len() != bytes) {
        return Err(GraphicsError::InvalidDescriptor);
    }
    Ok(bytes)
}

fn phoenix_v39_exact_pixels(pixels: Vec<u8>, expected: usize) -> Result<Vec<u8>, GraphicsError> {
    if pixels.len() != expected {
        return Err(GraphicsError::BackendError(format!(
            "native explicit-ABI readback: expected {expected} bytes, got {}", pixels.len())));
    }
    Ok(pixels)
}

#[cfg(test)]
#[test]
fn phoenix_v39_explicit_abi_contract() {
    let initial = [0u8; 64];
    assert_eq!(phoenix_v39_rgba_extent((4,4),3,2,Some(&initial),false,false).unwrap(),64);
    assert!(phoenix_v39_rgba_extent((4,4),3,0,None,false,false).is_err());
    assert!(phoenix_v39_rgba_extent((4,4),4,1,None,false,false).is_err());
    assert!(phoenix_v39_rgba_extent((0,4),3,1,None,false,false).is_err());
    assert!(phoenix_v39_rgba_extent((usize::MAX,2),3,1,None,false,false).is_err());
    assert!(phoenix_v39_rgba_extent((4,4),3,1,Some(&initial[..63]),false,false).is_err());
    assert!(phoenix_v39_rgba_extent((4,4),3,1,None,true,false).is_err());
    assert!(phoenix_v39_rgba_extent((4,4),3,1,None,false,true).is_err());
    assert_eq!(phoenix_v39_exact_pixels(initial.to_vec(),64).unwrap(),initial);
    assert!(phoenix_v39_exact_pixels(vec![0;63],64).is_err());
    assert!(phoenix_v39_exact_pixels(vec![0;65],64).is_err());
}

// PHOENIX_V40_WAVE_RUNNER
/// Evaluate complete, pre-interpolated waves. All payloads come from the
/// V38 snapshot and caller; no fake shader or implicit raster coverage.
fn phoenix_v40_native_fragment(
    gpu: &NativeCompute, code: &[u8], snapshot: &xenora_loader::cci::V38FragmentSnapshot,
    vgprs: &[u32], interpolated: &[f32],
) -> Result<Vec<[f32; 4]>, GraphicsError> {
    use xenora_metal::MetalComputeBufferLayout;
    use xenora_shader::phoenix_v36_wave::{compile_fragment_runtime, ENTRY};
    let abi = snapshot.abi().map_err(backend_error)?;
    let invocations = abi.runtime.base.invocations as usize;
    if invocations == 0 || invocations % 64 != 0 {
        return Err(GraphicsError::InvalidDescriptor);
    }
    let output_words = invocations.checked_mul(4).ok_or(GraphicsError::InvalidDescriptor)?;
    let input = snapshot.packet(vgprs, interpolated).map_err(backend_error)?;
    if input.len() != abi.packet_words().map_err(backend_error)? {
        return Err(GraphicsError::InvalidDescriptor);
    }
    let source = compile_fragment_runtime(code, &abi).map_err(backend_error)?;
    let layouts = [
        MetalComputeBufferLayout { slot: 0, words: input.len(), writable: false },
        MetalComputeBufferLayout { slot: 1, words: output_words, writable: true },
    ];
    let prepared = gpu.prepare_compute_bindings(&source, ENTRY, [64, 1, 1], &layouts)
        .map_err(backend_error)?;
    // A non-finite sentinel makes missing writes observable rather than black.
    let output = vec![f32::NAN.to_bits(); output_words];
    let groups = u32::try_from(invocations / 64).map_err(backend_error)?;
    let result = gpu.dispatch_compute_bindings(&prepared, [groups as _, 1, 1],
        &[(0, &input), (1, &output)]).map_err(backend_error)?;
    if result.len() != 1 || result[0].0 != 1 || result[0].1.len() != output_words {
        return Err(GraphicsError::BackendError("V40 unexpected Metal readback bindings".into()));
    }
    abi.read_colors(&result[0].1).map_err(backend_error)
}

fn backend_error(error: impl std::fmt::Display) -> GraphicsError {
    GraphicsError::BackendError(error.to_string())
}

/// The border colour a native Metal sampler can hold. The loader refuses a
/// colour Metal cannot represent when an axis reads the border, and D3D12
/// ignores the colour when no axis does.
fn phoenix_v368_apply_sampler(out:&mut SamplerDesc,guest:&GuestSamplerDesc)->Result<(),GraphicsError>{
    use xenora_texture::FilterMode;
    if !std::env::var_os("XENORA_PHOENIX_V36_8_SAMPLERS").is_some_and(|v|v=="1"){return Ok(());}
    if guest.filter&!0x15!=0||guest.mip_lod_bias!=0.0||guest.min_lod!=0.0||guest.max_lod.is_nan()||guest.max_lod<0.0{return Err(GraphicsError::InvalidDescriptor);}
    let f=|mask|if guest.filter&mask!=0{FilterMode::Linear}else{FilterMode::Nearest};
    out.min_filter=f(0x10);out.mag_filter=f(4);out.mip_filter=f(1);out.min_lod=guest.min_lod;out.max_lod=guest.max_lod;Ok(())
}
fn border_color(sampler: &GuestSamplerDesc) -> Result<BorderColor, GraphicsError> {
    let colour = sampler.border_color;
    if colour == [0.0, 0.0, 0.0, 0.0] {
        return Ok(BorderColor::TransparentBlack);
    }
    if colour == [0.0, 0.0, 0.0, 1.0] {
        return Ok(BorderColor::OpaqueBlack);
    }
    if colour == [1.0, 1.0, 1.0, 1.0] {
        return Ok(BorderColor::OpaqueWhite);
    }
    if [sampler.address_u, sampler.address_v, sampler.address_w]
        .contains(&D3D12_TEXTURE_ADDRESS_MODE_BORDER)
    {
        return Err(GraphicsError::Unsupported(
            "sampler border colour other than transparent black, opaque black or opaque white",
        ));
    }
    // No axis reads the border, so D3D12 ignores the colour.
    Ok(BorderColor::TransparentBlack)
}

pub fn trace(state: &ServicesState) {
    let Ok(graphics) = state.graphics.lock() else {
        return;
    };
    if let Some(frame) = graphics.dxgi_presented_frames().back() {
        let backend = match frame.backend {
            GraphicsBackendId::SoftwareReference => Backend::Reference.name(),
            GraphicsBackendId::MetalNative => Backend::Metal.name(),
        };
        eprintln!(
            "trace dxgi backend={backend} frames={} last_sequence={} swapchain={} width={} height={} format={}",
            graphics.dxgi_total_presented_frames(),
            frame.sequence,
            frame.swapchain,
            frame.width,
            frame.height,
            frame.format,
        );
    }
    let swapchain = Arc::clone(&graphics.last_swapchain_presentation);
    let presentation = Arc::clone(&graphics.last_presentation);
    drop(graphics);
    if let Ok(sc_guard) = swapchain.lock()
        && let Some(frame) = sc_guard.as_ref()
    {
        let backend = match frame.backend {
            GraphicsBackendId::SoftwareReference => Backend::Reference.name(),
            GraphicsBackendId::MetalNative => Backend::Metal.name(),
        };
        eprintln!(
            "trace graphics backend={backend} frames={} last_draws={} width={} height={}",
            frame.present_sequence, frame.draw_count, frame.width, frame.height,
        );
        return;
    }
    let Ok(frame) = presentation.lock() else {
        return;
    };
    let backend = match frame.backend {
        Some(GraphicsBackendId::SoftwareReference) => Backend::Reference.name(),
        Some(GraphicsBackendId::MetalNative) => Backend::Metal.name(),
        None => "none",
    };
    eprintln!(
        "trace graphics backend={backend} frames={} last_draws={} width={} height={}",
        frame.frame_index, frame.draw_count, frame.width, frame.height,
    );
}

/// True only when at least one genuinely rendered guest frame completed on
/// native Metal and was explicitly presented through DXGI `Present`/`Present1`.
pub fn native_frame_presented(state: &ServicesState) -> bool {
    let Ok(g) = state.graphics.lock() else {
        return false;
    };
    if g.phoenix_v36_5_native_draw_presented() { return true; }
    let Ok(latest) = g.last_swapchain_presentation.lock() else {
        return false;
    };
    let Some(f) = latest.as_ref() else {
        return false;
    };
    f.backend == GraphicsBackendId::MetalNative
        && f.draw_count > 0
        && f.present_sequence > 0
        && f.submitted_ns <= f.gpu_completed_ns
        && f.gpu_completed_ns <= f.presented_ns
        && f.width.checked_mul(f.height).and_then(|n| n.checked_mul(4)) == Some(f.pixels.len())
        && !f.pixels.is_empty()
}

/// Explicit opt-in for the independently authored, digest-pinned DXIL witness.
/// The host prepares every input and the trusted native renderer. The guest
/// supplies only the already supported exact shader pair; no guest pathname
/// or executable is ever forwarded to the host.
pub fn install_phoenix_fixture_dxil(
    state: &ServicesState,
    guest: &[u8],
) -> Result<(), Box<dyn Error>> {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let Some(dir) = std::env::var_os("XENORA_PHOENIX_FIXTURE_DIR") else {
        return Ok(());
    };
    let dir = std::path::PathBuf::from(dir).canonicalize()?;
    let pin = std::fs::read_to_string(dir.join("guest.sha256"))?;
    if format!("{:x}", Sha256::digest(guest)) != pin.trim() {
        return Err("PHOENIX fixture provider requires the exact authored PE".into());
    }
    let read = |name: &str| -> Result<Vec<u8>, Box<dyn Error>> {
        let path = dir.join(name);
        let meta = std::fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > 1024 * 1024 {
            return Err("invalid provisioned fixture artifact".into());
        }
        Ok(std::fs::read(path)?)
    };
    let vs = read("vertex.dxil")?;
    let red = read("red.dxil")?;
    let green = read("green.dxil")?;
    let expected = [read("red.rgba")?, read("green.rgba")?];
    if expected.iter().any(|b| b.len() != 64 * 64 * 4) {
        return Err("unexpected fixture reference extent".into());
    }
    let helper = dir.join("draw");
    if !std::fs::symlink_metadata(&helper)?.is_file() {
        return Err("native fixture helper missing".into());
    }
    let sequence = AtomicUsize::new(0);
    state.graphics.lock().map_err(|_| "graphics context poisoned")?.set_provisioned_dxil_renderer(
        vec![(vs.clone(),red),(vs,green)],
        move |id,(w,h),background| {
            if (w,h)!=(64,64) || id>1 || background.len()!=64*64*4 {
                return Err(GraphicsError::Unsupported("authored DXIL witness extent or shader"));
            }
            let n = sequence.fetch_add(1,Ordering::Relaxed);
            if n>=2 {return Err(GraphicsError::Unsupported("authored DXIL witness draw limit"));}
            let input=dir.join(format!("input-{n}.rgba"));
            let output=dir.join(format!("output-{n}.rgba"));
            std::fs::write(&input,background).map_err(backend_error)?;
            let ps=if id==0{"red.metallib"}else{"green.metallib"};
            let result=std::process::Command::new(&helper)
                .arg(dir.join("vertex.metallib")).arg(dir.join(ps))
                .arg("64").arg("64").arg(&input).arg(&output)
                .output().map_err(backend_error)?;
            if !result.status.success(){return Err(backend_error(String::from_utf8_lossy(&result.stderr)));}
            let pixels=std::fs::read(output).map_err(backend_error)?;
            if pixels!=expected[id as usize] {return Err(backend_error("native DXIL fixture pixel mismatch"));}
            eprintln!("PHOENIX standalone DXIL native draw verified: sequence={} shader={} extent=64x64",n+1,id);
            Ok(pixels)
        }
    )?;
    Ok(())
}

/// A completed GPU draw is not a DXGI presentation. Do not treat a clear or
/// copy-only submission as GPU rendering evidence.
pub fn native_draw_completed(state: &ServicesState) -> bool {
    let Ok(g) = state.graphics.lock() else {
        return false;
    };
    if let Ok(latest) = g.last_swapchain_presentation.lock()
        && let Some(f) = latest.as_ref()
    {
        return f.backend == GraphicsBackendId::MetalNative
            && f.draw_count > 0
            && f.present_sequence > 0
            && f.width.checked_mul(f.height).and_then(|n| n.checked_mul(4))
                == Some(f.pixels.len())
            && !f.pixels.is_empty();
    }
    let Ok(f) = g.last_presentation.lock() else {
        return false;
    };
    f.backend == Some(GraphicsBackendId::MetalNative)
        && f.draw_count > 0
        && f.frame_index > 0
        && f.width.checked_mul(f.height).and_then(|n| n.checked_mul(4)) == Some(f.pixels.len())
        && !f.pixels.is_empty()
}

#[cfg(test)]
mod sampler_tests {
    use super::*;
    use xenora_loader::graphics::{SamplerDesc as GuestSampler, TextureView};

    #[test]
    fn failed_draw_callback_does_not_add_to_profile() {
        use crate::frame_profile::FrameProfiler;

        let profile = Arc::new(MetalRenderProfile::default());
        let mut frame = FrameProfiler::new(Some(Arc::clone(&profile)));
        let now = Instant::now();
        frame.begin_input(now).unwrap();
        let result = profile_draw(Some(&profile), |profiled| {
            assert!(profiled);
            Err(GraphicsError::Unsupported("test"))
        });
        assert!(matches!(result, Err(GraphicsError::Unsupported("test"))));
        assert_eq!(
            frame.present(1, now).unwrap().report_line(),
            "frame-profile sequence=1 input_to_present_ns=0 present_to_present_ns=none metal_render_readback_ns=none metal_draws=0 metal_gpu_command_ns=none metal_gpu_timed_draws=0"
        );
    }

    #[test]
    fn profile_draw_preserves_pixels_and_records_only_usable_gpu_times() {
        use crate::frame_profile::FrameProfiler;

        let pixels = [1, 2, 3, 4];
        let result = profile_draw(None, |profiled| {
            assert!(!profiled);
            Ok((pixels.to_vec(), None))
        });
        assert_eq!(result.unwrap(), pixels);
        assert!(matches!(
            profile_draw(None, |profiled| {
                assert!(!profiled);
                Err(GraphicsError::Unsupported("test"))
            }),
            Err(GraphicsError::Unsupported("test"))
        ));

        let profile = Arc::new(MetalRenderProfile::default());
        let mut frame = FrameProfiler::new(Some(Arc::clone(&profile)));
        frame.begin_input(Instant::now()).unwrap();
        let result = profile_draw(Some(&profile), |profiled| {
            assert!(profiled);
            Ok((pixels.to_vec(), Some(0.000_000_125)))
        });
        assert_eq!(result.unwrap(), pixels);
        let line = frame.present(1, Instant::now()).unwrap().report_line();
        assert!(line.ends_with("metal_draws=1 metal_gpu_command_ns=125 metal_gpu_timed_draws=1"));
        frame.begin_input(Instant::now()).unwrap();
        for seconds in [f64::NAN, f64::INFINITY, f64::MAX, -1.0, 0.0] {
            let result = profile_draw(Some(&profile), |_| Ok((pixels.to_vec(), Some(seconds))));
            assert_eq!(result.unwrap(), pixels);
        }
        let line = frame.present(2, Instant::now()).unwrap().report_line();
        assert!(line.ends_with("metal_draws=5 metal_gpu_command_ns=none metal_gpu_timed_draws=0"));
    }

    #[test]
    #[ignore = "requires native Metal on Apple Silicon"]
    fn hosted_sampler_honours_address_modes_on_both_axes() {
        let gpu = NativeCompute::new().expect("native Metal device");
        let msl = compile_sampled_shader().expect("translated shader");
        let rgba = [10, 0, 0, 255, 20, 0, 0, 255, 30, 0, 0, 255, 40, 0, 0, 255];
        for vertical in [false, true] {
            for (mode, coordinate, expected) in [
                (D3D12_TEXTURE_ADDRESS_MODE_CLAMP, -0.375, 10),
                (D3D12_TEXTURE_ADDRESS_MODE_WRAP, -0.375, 30),
                (D3D12_TEXTURE_ADDRESS_MODE_MIRROR, -0.375, 20),
                (D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE, -0.375, 20),
                (D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE, -1.375, 40),
            ] {
                let mut guest_sampler = GuestSampler::point_clamp();
                if vertical {
                    guest_sampler.address_v = mode;
                } else {
                    guest_sampler.address_u = mode;
                }
                let coord = if vertical {
                    [0.5, coordinate, 0.0, 0.0]
                } else {
                    [coordinate, 0.5, 0.0, 0.0]
                };
                let draw = TexturedDraw {
                    positions: [
                        [-1.0, 1.0, 0.5, 1.0],
                        [3.0, 1.0, 0.5, 1.0],
                        [-1.0, -3.0, 0.5, 1.0],
                    ],
                    texcoords: [coord; 3],
                    viewport: (1, 1),
                    clear_color: [0, 0, 255, 255],
                    texture: TextureView {
                        format: TextureFormat::Rgba8Unorm,
                        width: if vertical { 1 } else { 4 },
                        height: if vertical { 4 } else { 1 },
                        bytes: &rgba,
                    },
                    sampler: guest_sampler,
                };
                assert_eq!(
                    render_sampled(&gpu, &msl, &draw).unwrap(),
                    [expected, 0, 0, 255],
                    "mode {mode}, vertical {vertical}"
                );
            }
        }
    }

    /// Exercise the production loader-to-Metal translated indexed adapter,
    /// including texture upload, both constant-buffer stage bindings, the
    /// index type conversion and depth-state mapping. The geometric oracle is
    /// independent: the oversized transformed triangle covers the whole 16×16
    /// target at depth 0.5 and samples the white texel everywhere.
    #[test]
    #[ignore = "requires native Metal on Apple Silicon"]
    fn production_translated_adapter_matches_reference_and_analytic_output() {
        let gpu = NativeCompute::new().expect("native Metal device");
        let positions = vec![
            [-2.0, -2.0, 0.5, 1.0],
            [6.0, -2.0, 0.5, 1.0],
            [-2.0, 6.0, 0.5, 1.0],
        ];
        let attributes = vec![[0.75, 0.75, 0.0, 1.0]; 3];
        let indices = [0_u16, 1, 2];
        let texture = [255_u8, 255, 255, 255].repeat(4);
        let mut constants = vec![0_u8; 256];
        for (index, value) in [
            0.5_f32, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]
        .iter()
        .enumerate()
        {
            constants[index * 4..index * 4 + 4].copy_from_slice(&(*value).to_le_bytes());
        }
        let draw = TranslatedDraw {
            msl: &compile_graphics(
                Architecture::Gfx1030,
                include_bytes!("../../../fixtures/rdna2/x9-mvp-vs.bin"),
                include_bytes!("../../../fixtures/rdna2/x9-sample-ps.bin"),
            )
            .expect("translated fixture")
            .msl,
            extent: [16, 16],
            clear_color: [0, 0, 0, 255],
            positions: &positions,
            attributes: &attributes,
            indices16: Some(&indices),
            indices32: None,
            start_index: 0,
            index_count: 3,
            base_vertex: 0,
            texture: Some(TextureView {
                format: TextureFormat::Rgba8Unorm,
                width: 2,
                height: 2,
                bytes: &texture,
            }),
            constant_buffer: Some(&constants),
            depth: Some((1.0, true, true)),
        };
        let actual = render_translated(&gpu, &draw).expect("production Metal adapter");

        let reference =
            xenora_ref::graphics::render_translated(&xenora_ref::graphics::RefTranslatedScene {
                vertex_shader: include_bytes!("../../../fixtures/rdna2/x9-mvp-vs.bin"),
                pixel_shader: include_bytes!("../../../fixtures/rdna2/x9-sample-ps.bin"),
                extent: [16, 16],
                clear_color: [0, 0, 0, 255],
                positions: &positions,
                attributes: &attributes,
                indices: xenora_ref::indexed::RefIndices::U16(&indices),
                start_index: 0,
                index_count: 3,
                base_vertex: 0,
                texture: Some((&texture, 2, 2)),
                constant_buffers: &[xenora_ref::graphics::RefConstantBuffer {
                    slot: 0,
                    bytes: &constants,
                }],
                depth: Some(xenora_ref::graphics::RefTranslatedDepth {
                    clear: 1.0,
                    compare: xenora_ref::depth::CompareFunction::Less,
                    write: true,
                }),
            })
            .expect("software reference");
        let reference_color = reference.color.into_iter().flatten().collect::<Vec<_>>();
        assert_eq!(actual.color, reference_color);
        assert_eq!(actual.depth, reference.depth);
        assert_eq!(actual.color, [255, 255, 255, 255].repeat(16 * 16));
        assert_eq!(actual.depth, Some(vec![0.5; 16 * 16]));
    }

    /// BORDER (#2085): coordinate -0.375 is texel index -2, outside the
    /// four-texel texture, so it reads the border colour; 0.375 is texel 1.
    #[test]
    #[ignore = "requires native Metal on Apple Silicon"]
    fn hosted_sampler_reads_each_border_colour_outside_the_texture() {
        let gpu = NativeCompute::new().expect("native Metal device");
        let msl = compile_sampled_shader().expect("translated shader");
        let rgba = [10, 0, 0, 255, 20, 0, 0, 255, 30, 0, 0, 255, 40, 0, 0, 255];
        for vertical in [false, true] {
            for (colour, outside) in [
                ([0.0, 0.0, 0.0, 0.0], [0, 0, 0, 0]),
                ([0.0, 0.0, 0.0, 1.0], [0, 0, 0, 255]),
                ([1.0, 1.0, 1.0, 1.0], [255, 255, 255, 255]),
            ] {
                for (coordinate, expected) in [(-0.375, outside), (0.375, [20, 0, 0, 255])] {
                    let mut guest_sampler = GuestSampler::point_clamp();
                    guest_sampler.border_color = colour;
                    if vertical {
                        guest_sampler.address_v = D3D12_TEXTURE_ADDRESS_MODE_BORDER;
                    } else {
                        guest_sampler.address_u = D3D12_TEXTURE_ADDRESS_MODE_BORDER;
                    }
                    let coord = if vertical {
                        [0.5, coordinate, 0.0, 0.0]
                    } else {
                        [coordinate, 0.5, 0.0, 0.0]
                    };
                    let draw = TexturedDraw {
                        positions: [
                            [-1.0, 1.0, 0.5, 1.0],
                            [3.0, 1.0, 0.5, 1.0],
                            [-1.0, -3.0, 0.5, 1.0],
                        ],
                        texcoords: [coord; 3],
                        viewport: (1, 1),
                        clear_color: [0, 0, 255, 255],
                        texture: TextureView {
                            format: TextureFormat::Rgba8Unorm,
                            width: if vertical { 1 } else { 4 },
                            height: if vertical { 4 } else { 1 },
                            bytes: &rgba,
                        },
                        sampler: guest_sampler,
                    };
                    assert_eq!(
                        render_sampled(&gpu, &msl, &draw).unwrap(),
                        expected,
                        "{colour:?} at {coordinate}, vertical {vertical}"
                    );
                }
            }
        }
    }
}

// PHOENIX_FIRST_LIGHT_V16

// PHOENIX_FIRST_LIGHT_V18


fn phoenix_v371_native_blend(b:[u8;8])->Result<xenora_metal::PreparedBlendAttachment,GraphicsError>{
    use xenora_metal::{BlendFactor as F,BlendOperation as O,BlendState,ColorWriteMask,PreparedBlendAttachment};
    let factor=|n|Ok(match n{1=>F::Zero,2=>F::One,3=>F::SourceColor,4=>F::OneMinusSourceColor,5=>F::SourceAlpha,6=>F::OneMinusSourceAlpha,7=>F::DestinationAlpha,8=>F::OneMinusDestinationAlpha,9=>F::DestinationColor,10=>F::OneMinusDestinationColor,_=>return Err(GraphicsError::InvalidDescriptor)});
    let operation=|n|Ok(match n{1=>O::Add,2=>O::Subtract,3=>O::ReverseSubtract,4=>O::Min,5=>O::Max,_=>return Err(GraphicsError::InvalidDescriptor)});
    if b[0]>1||b[1]&!15!=0{return Err(GraphicsError::InvalidDescriptor);}
    Ok(PreparedBlendAttachment{blend:if b[0]==0{None}else{Some(BlendState{source_rgb:factor(b[2])?,destination_rgb:factor(b[3])?,rgb_operation:operation(b[4])?,source_alpha:factor(b[5])?,destination_alpha:factor(b[6])?,alpha_operation:operation(b[7])?})},write_mask:ColorWriteMask{red:b[1]&1!=0,green:b[1]&2!=0,blue:b[1]&4!=0,alpha:b[1]&8!=0}})
}
#[cfg(test)]
#[test]
fn phoenix_v37_1_blend_map(){
    use xenora_metal::BlendFactor as F;
    let b=phoenix_v371_native_blend([1,15,9,6,1,2,6,1]).unwrap();let z=b.blend.unwrap();assert_eq!(z.source_rgb,F::DestinationColor);assert_eq!(z.destination_rgb,F::OneMinusSourceAlpha);assert!(b.write_mask.alpha);
    let b=phoenix_v371_native_blend([0,0,0,0,0,0,0,0]).unwrap();assert!(b.blend.is_none());assert!(!b.write_mask.red);
}
