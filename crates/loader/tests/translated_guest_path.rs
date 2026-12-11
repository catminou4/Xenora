// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end translated RDNA2 graphics through the guest-facing graphics
//! context: a root b0 constant buffer, an indexed multi-triangle draw, a
//! sampled texture and a D32 depth attachment.

use std::sync::Arc;
use xenora_loader::cpu::CpuState;
use xenora_loader::graphics::{GraphicsHandle, ResourceStates};
use xenora_loader::imports::{ImportRegistry, Win64Args};
use xenora_loader::memory::{GuestMemory, MemoryPermissions};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};

#[cfg(feature = "gpu-tests")]
use xenora_loader::graphics::{GraphicsError, TranslatedDraw, TranslatedDrawOutput};
#[cfg(feature = "gpu-tests")]
use xenora_metal::sampler::MetalSampler;
#[cfg(feature = "gpu-tests")]
use xenora_metal::texture_pipeline::{MetalRgba8Texture, Rgba8MipLevel, Rgba8TextureDesc};
#[cfg(feature = "gpu-tests")]
use xenora_metal::{
    DepthCompare, IndexBuffer, NativeCompute, TranslatedConstantBuffer, TranslatedDepth,
    TranslatedIndexedScene,
};
#[cfg(feature = "gpu-tests")]
use xenora_shader::{PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT};
#[cfg(feature = "gpu-tests")]
use xenora_texture::SamplerDesc as MetalSamplerDesc;

const WIDTH: usize = 512;
const HEIGHT: usize = 512;
const VERTEX_ADDRESS: u64 = 0x10_0000;
const INDEX_ADDRESS: u64 = 0x11_0000;
const TEXTURE_ADDRESS: u64 = 0x12_0000;
const CBV_ADDRESS: u64 = 0x13_0000;
const VS_ADDRESS: u64 = 0x14_0000;
const PS_ADDRESS: u64 = 0x15_0000;
const RTS0_ADDRESS: u64 = 0x16_0000;
const HANDLE_ADDRESS: u64 = 0x17_0000;
const STACK_ADDRESS: u64 = 0x18_0000;
const E_INVALIDARG_HRESULT: u64 = 0x8007_0057;
const E_FAIL_HRESULT: u64 = 0x8000_4005;
const E_ACCESSDENIED_HRESULT: u64 = 0x8007_0005;

/// A standalone RTS0 version-1 payload with three root parameters: a
/// pixel-visible SRV table at parameter 0, a pixel-visible sampler table at
/// parameter 1 and a direct root CBV descriptor for b0 at parameter 2.
fn translated_rts0_payload() -> Vec<u8> {
    let mut bytes = vec![0_u8; 124];
    let set = |at: usize, value: u32, bytes: &mut [u8]| {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    // Header: version 1, three parameters, first header at byte 24, payload
    // end at byte 124 and no root flags.
    for (at, value) in [(0, 1), (4, 3), (8, 24), (16, 124), (20, 0)] {
        set(at, value, &mut bytes);
    }
    // Parameter headers: kind, visibility and payload offset.
    for (at, kind, visibility, payload) in [(24, 0, 5, 60), (36, 0, 5, 88), (48, 2, 0, 116)] {
        set(at, kind, &mut bytes);
        set(at + 4, visibility, &mut bytes);
        set(at + 8, payload, &mut bytes);
    }
    // SRV table: one range at byte 68, kind 0, one descriptor at t0.
    set(60, 1, &mut bytes);
    set(64, 68, &mut bytes);
    for (at, value) in [(68, 0), (72, 1), (76, 0), (80, 0), (84, 0)] {
        set(at, value, &mut bytes);
    }
    // Sampler table: one range at byte 96, kind 3, one descriptor at s0.
    set(88, 1, &mut bytes);
    set(92, 96, &mut bytes);
    for (at, value) in [(96, 3), (100, 1), (104, 0), (108, 0), (112, 0)] {
        set(at, value, &mut bytes);
    }
    // Direct root CBV descriptor: b0, register space 0.
    set(116, 0, &mut bytes);
    set(120, 0, &mut bytes);
    bytes
}

/// Invoke one registered `xenora_graphics.dll` export through its production
/// service handler and require S_OK. Arguments after the first four are
/// written at the Win64 stack locations the service reads.
fn export_call(
    registry: &ImportRegistry,
    memory: &mut GuestMemory,
    name: &str,
    registers: [u64; 4],
    stack: &[u64],
) {
    for (index, value) in stack.iter().enumerate() {
        memory
            .write_u64(STACK_ADDRESS + 40 + index as u64 * 8, *value)
            .expect("stack argument write");
    }
    let args = Win64Args {
        rcx: registers[0],
        rdx: registers[1],
        r8: registers[2],
        r9: registers[3],
        rsp: STACK_ADDRESS,
    };
    let result = export_hresult(registry, memory, name, args);
    assert_eq!(result, 0, "{name} returned HRESULT {result:#x}");
}

fn export_hresult(
    registry: &ImportRegistry,
    memory: &mut GuestMemory,
    name: &str,
    args: Win64Args,
) -> u64 {
    let mut cpu = CpuState::new(0, STACK_ADDRESS);
    (registry
        .binding("xenora_graphics.dll", name)
        .unwrap_or_else(|| panic!("missing xenora_graphics.dll export {name}"))
        .handler)(&args, &mut cpu, memory)
    .unwrap_or_else(|reason| panic!("{name} stopped guest execution: {reason:?}"))
}

fn handle_at(memory: &GuestMemory, slot: u64) -> u64 {
    memory
        .read_u64(HANDLE_ADDRESS + slot * 8)
        .expect("output handle")
}

fn create_handle(
    registry: &ImportRegistry,
    memory: &mut GuestMemory,
    name: &str,
    registers: [u64; 3],
    slot: u64,
    stack: &[u64],
) -> u64 {
    let out = HANDLE_ADDRESS + slot * 8;
    export_call(
        registry,
        memory,
        name,
        [registers[0], registers[1], registers[2], out],
        stack,
    );
    handle_at(memory, slot)
}

/// Independently derive the scene from its geometry and texture. Neither the
/// CPU reference nor the Metal implementation is used as the oracle.
fn expected_scene() -> (Vec<u8>, Vec<u8>) {
    let mut expected = Vec::new();
    let mut expected_depth = Vec::new();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let foreground = (128..383).contains(&x) && (128..384).contains(&y);
            let color = if foreground {
                [255, 255, 255, 255]
            } else if y < 256 {
                if x < 256 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 255]
                }
            } else if x < 256 {
                [0, 0, 255, 255]
            } else {
                [255, 255, 255, 255]
            };
            expected.extend_from_slice(&color);
            expected_depth
                .extend_from_slice(&(if foreground { 0.25_f32 } else { 0.5 }).to_le_bytes());
        }
    }
    (expected, expected_depth)
}

#[cfg(feature = "gpu-tests")]
fn backend_error(error: impl std::fmt::Display) -> GraphicsError {
    GraphicsError::BackendError(error.to_string())
}

/// The same thin loader-to-Metal adaptation used by the hosted runner. It is
/// kept here because `xenora-loader` cannot depend on the CLI crate.
#[cfg(feature = "gpu-tests")]
fn render_translated(
    gpu: &NativeCompute,
    draw: &TranslatedDraw<'_>,
) -> Result<TranslatedDrawOutput, GraphicsError> {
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
    let sampler = MetalSampler::new(gpu.device(), MetalSamplerDesc::nearest_clamp())
        .map_err(backend_error)?;
    let texture_binding = texture.as_ref().map(|texture| (texture, &sampler));
    let constants = draw.constant_buffer.map(|bytes| {
        [
            TranslatedConstantBuffer { slot: 0, bytes },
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
        _ => return Err(GraphicsError::InvalidDescriptor),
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
    Ok(TranslatedDrawOutput {
        color: output.color,
        depth: output.depth,
    })
}

#[cfg(feature = "gpu-tests")]
fn install_metal_backend(graphics: &mut xenora_loader::graphics::GraphicsContext) {
    let gpu = std::sync::Arc::new(NativeCompute::new().expect("native Metal device"));
    let translated_gpu = std::sync::Arc::clone(&gpu);
    graphics.set_metal_translated_backend(move |draw| render_translated(&translated_gpu, draw));
}

fn execute_scene(native_metal: bool) -> (Vec<u8>, Vec<u8>) {
    execute_scene_with_options(native_metal, false, true, None)
        .expect("translated guest scene execution")
}

#[derive(Clone, Copy)]
enum InvalidScene {
    VertexCopyDest,
    IndexCopyDest,
    ForeignQueue,
}

fn execute_scene_with_options(
    native_metal: bool,
    second_draw: bool,
    bind_cbv: bool,
    invalid: Option<InvalidScene>,
) -> Result<(Vec<u8>, Vec<u8>), u64> {
    let positions: [[f32; 4]; 7] = [
        [-2.0, -2.0, 0.5, 1.0],
        [6.0, -2.0, 0.5, 1.0],
        [-2.0, 6.0, 0.5, 1.0],
        [-1.0, -1.0, 0.25, 1.0],
        [0.992_187_5, -1.0, 0.25, 1.0],
        [-1.0, 1.0, 0.25, 1.0],
        [0.992_187_5, 1.0, 0.25, 1.0],
    ];
    let attributes: [[f32; 4]; 7] = [
        [0.0, 1.0, 0.0, 1.0],
        [2.0, 1.0, 0.0, 1.0],
        [0.0, -1.0, 0.0, 1.0],
        [0.75, 0.75, 0.0, 1.0],
        [0.75, 0.75, 0.0, 1.0],
        [0.75, 0.75, 0.0, 1.0],
        [0.75, 0.75, 0.0, 1.0],
    ];
    let mut vertices = Vec::new();
    for (position, attribute) in positions.iter().zip(attributes) {
        for value in position.iter().chain(attribute.iter()) {
            vertices.extend_from_slice(&(*value).to_le_bytes());
        }
    }
    let indices = [0_u16, 1, 2, 3, 4, 5, 5, 4, 6];
    let index_bytes = indices
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect::<Vec<_>>();
    let texels: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];
    let mut matrix = [0_u8; 256];
    for (index, value) in [
        0.5_f32, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
    .iter()
    .enumerate()
    {
        matrix[index * 4..index * 4 + 4].copy_from_slice(&(*value).to_le_bytes());
    }

    let mut memory = GuestMemory::new();
    memory
        .map_region(VERTEX_ADDRESS, 0x100_000, MemoryPermissions::READ_WRITE)
        .expect("input memory");
    memory
        .write_bytes(VERTEX_ADDRESS, &vertices)
        .expect("vertex bytes");
    memory
        .write_bytes(INDEX_ADDRESS, &index_bytes)
        .expect("index bytes");
    memory
        .write_bytes(TEXTURE_ADDRESS, &texels)
        .expect("texture bytes");
    memory
        .write_bytes(CBV_ADDRESS, &matrix)
        .expect("matrix bytes");
    let vertex_shader = include_bytes!("../../../fixtures/rdna2/x9-mvp-vs.bin");
    let pixel_shader = include_bytes!("../../../fixtures/rdna2/x9-sample-ps.bin");
    memory
        .write_bytes(VS_ADDRESS, vertex_shader)
        .expect("vertex shader bytes");
    memory
        .write_bytes(PS_ADDRESS, pixel_shader)
        .expect("pixel shader bytes");
    let rts0 = translated_rts0_payload();
    memory
        .write_bytes(RTS0_ADDRESS, &rts0)
        .expect("RTS0 payload bytes");

    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    #[cfg(feature = "gpu-tests")]
    if native_metal {
        install_metal_backend(&mut state.graphics.lock().expect("graphics state"));
    }
    #[cfg(not(feature = "gpu-tests"))]
    assert!(!native_metal);
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    let registry = registry;

    let device = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateDevice",
        [HANDLE_ADDRESS, 0, 0],
        0,
        &[],
    );
    let queue = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateCommandQueue",
        [device, 0, HANDLE_ADDRESS + 8],
        1,
        &[],
    );
    let allocator = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateCommandAllocator",
        [device, 0, HANDLE_ADDRESS + 16],
        2,
        &[],
    );
    let list = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateCommandList",
        [device, allocator, 0],
        3,
        &[],
    );
    let vertex_buffer = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateBuffer",
        [device, VERTEX_ADDRESS, vertices.len() as u64],
        4,
        &[],
    );
    let index_buffer = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateBuffer",
        [device, INDEX_ADDRESS, index_bytes.len() as u64],
        5,
        &[],
    );
    // `XenoraCreateTexture2D` takes its DXGI format in r9 rather than a handle
    // output slot, so create it explicitly instead of through the helper.
    export_call(
        &registry,
        &mut memory,
        "XenoraCreateTexture2D",
        [device, 2, 2, 28],
        &[TEXTURE_ADDRESS, HANDLE_ADDRESS + 6 * 8],
    );
    let texture = handle_at(&memory, 6);
    let target = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateRenderTarget",
        [device, WIDTH as u64, HEIGHT as u64],
        7,
        &[],
    );
    let depth_target = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateDepthStencil",
        [device, WIDTH as u64, HEIGHT as u64],
        8,
        &[],
    );
    let srv_heap = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateDescriptorHeap",
        [device, 0, 1],
        9,
        &[],
    );
    let sampler_heap = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateDescriptorHeap",
        [device, 1, 1],
        10,
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraCreateShaderResourceView",
        [device, srv_heap, 0, texture],
        &[28],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraCreateSampler",
        [device, sampler_heap, 0, 0],
        &[1, 1, 1],
    );
    let root_signature = create_handle(
        &registry,
        &mut memory,
        "XenoraCreateRootSignatureRts0",
        [device, RTS0_ADDRESS, rts0.len() as u64],
        11,
        &[],
    );
    let pipeline = {
        export_call(
            &registry,
            &mut memory,
            "XenoraCreateGraphicsPipelineState",
            [
                device,
                root_signature,
                VS_ADDRESS,
                vertex_shader.len() as u64,
            ],
            &[
                PS_ADDRESS,
                pixel_shader.len() as u64,
                HANDLE_ADDRESS + 12 * 8,
            ],
        );
        handle_at(&memory, 12)
    };

    export_call(
        &registry,
        &mut memory,
        "XenoraSetDescriptorHeaps",
        [list, srv_heap, sampler_heap, 0],
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraSetGraphicsRootSignature",
        [list, root_signature, 0, 0],
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraSetGraphicsRootDescriptorTable",
        [list, 0, srv_heap, 0],
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraSetGraphicsRootDescriptorTable",
        [list, 1, sampler_heap, 0],
        &[],
    );
    if bind_cbv {
        export_call(
            &registry,
            &mut memory,
            "XenoraSetGraphicsRootConstantBufferView",
            [list, 2, CBV_ADDRESS, 0],
            &[],
        );
    }
    export_call(
        &registry,
        &mut memory,
        "XenoraSetPipelineState",
        [list, pipeline, 0, 0],
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraSetRenderTarget",
        [list, target, 0xff00_0000, 0],
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraSetDepthStencilTarget",
        [list, depth_target, 0, 0],
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraClearDepthStencilView",
        [list, depth_target, 1.0f32.to_bits() as u64, 0],
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraSetDepthStencilState",
        [list, 1, 1, 0],
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraSetViewport",
        [list, WIDTH as u64, HEIGHT as u64, 0],
        &[],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraSetVertexBuffer",
        [list, 0, vertex_buffer, 0],
        &[32],
    );
    export_call(
        &registry,
        &mut memory,
        "XenoraSetIndexBuffer",
        [list, index_buffer, 0, 57],
        &[],
    );
    // The legacy guest service creates both geometry buffers in the
    // VERTEX_AND_CONSTANT_BUFFER state. Record a transition before drawing.
    if let Some(resource) = match invalid {
        Some(InvalidScene::VertexCopyDest) => Some(vertex_buffer),
        Some(InvalidScene::IndexCopyDest) => Some(index_buffer),
        _ => None,
    } {
        state
            .graphics
            .lock()
            .unwrap()
            .cmd_resource_barrier(
                GraphicsHandle::from_u64(list),
                GraphicsHandle::from_u64(resource),
                ResourceStates::VERTEX_AND_CONSTANT_BUFFER,
                ResourceStates::COPY_DEST,
            )
            .expect("record invalid geometry read state");
    }
    export_call(
        &registry,
        &mut memory,
        "XenoraDrawIndexed",
        [list, 9, 1, 0],
        &[],
    );
    if second_draw {
        // Submit only the background at the same depth. Existing foreground
        // pixels and depth must survive, including if this draw covers them.
        export_call(
            &registry,
            &mut memory,
            "XenoraDrawIndexed",
            [list, 3, 1, 0],
            &[],
        );
    }
    export_call(
        &registry,
        &mut memory,
        "XenoraCloseCommandList",
        [list, 0, 0, 0],
        &[],
    );
    let queue = if matches!(invalid, Some(InvalidScene::ForeignQueue)) {
        let foreign_device = create_handle(
            &registry,
            &mut memory,
            "XenoraCreateDevice",
            [HANDLE_ADDRESS + 20 * 8, 0, 0],
            20,
            &[],
        );
        create_handle(
            &registry,
            &mut memory,
            "XenoraCreateCommandQueue",
            [foreign_device, 0, HANDLE_ADDRESS + 21 * 8],
            21,
            &[],
        )
    } else {
        queue
    };
    let execution = export_hresult(
        &registry,
        &mut memory,
        "XenoraExecuteCommandLists",
        Win64Args {
            rcx: queue,
            rdx: list,
            r8: 0,
            r9: 0,
            rsp: STACK_ADDRESS,
        },
    );
    if execution != 0 {
        return Err(execution);
    }

    let graphics = state.graphics.lock().expect("graphics state");
    let presentation = graphics
        .last_presentation
        .lock()
        .expect("last presentation")
        .clone();
    assert_eq!(presentation.width, WIDTH);
    assert_eq!(presentation.height, HEIGHT);
    assert_eq!(presentation.draw_count, if second_draw { 2 } else { 1 });
    Ok((
        presentation.pixels,
        graphics
            .resource_bytes(GraphicsHandle::from_u64(depth_target))
            .expect("depth bytes")
            .to_vec(),
    ))
}

#[test]
fn translated_guest_indexed_mvp_texture_depth_scene_matches_analytic_pixels_at_512() {
    let (color, depth) = execute_scene(false);
    let (expected_color, expected_depth) = expected_scene();
    assert_eq!(color, expected_color);
    assert_eq!(depth, expected_depth);
}

#[test]
fn translated_guest_path_preserves_attachments_across_two_draws_in_one_command_list() {
    let actual = execute_scene_with_options(false, true, true, None).expect("two translated draws");
    assert_eq!(actual, expected_scene());
}

#[test]
fn translated_guest_path_rejects_a_missing_root_cbv_binding() {
    assert_eq!(
        execute_scene_with_options(false, false, false, None),
        Err(E_FAIL_HRESULT)
    );
}

#[test]
fn translated_guest_path_rejects_geometry_buffers_in_copy_dest_state() {
    for invalid in [InvalidScene::VertexCopyDest, InvalidScene::IndexCopyDest] {
        assert_eq!(
            execute_scene_with_options(false, false, true, Some(invalid)),
            Err(E_ACCESSDENIED_HRESULT)
        );
    }
}

#[test]
fn translated_guest_path_rejects_a_queue_from_another_device() {
    assert_eq!(
        execute_scene_with_options(false, false, true, Some(InvalidScene::ForeignQueue)),
        Err(E_FAIL_HRESULT)
    );
}

fn negative_service_fixture() -> (ImportRegistry, Arc<ServicesState>, GuestMemory, u64) {
    let mut memory = GuestMemory::new();
    memory
        .map_region(VERTEX_ADDRESS, 0x100_000, MemoryPermissions::READ_WRITE)
        .expect("negative-test memory");
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    export_call(
        &registry,
        &mut memory,
        "XenoraCreateDevice",
        [HANDLE_ADDRESS, 0, 0, 0],
        &[],
    );
    let device = handle_at(&memory, 0);
    (registry, state, memory, device)
}

#[test]
fn translated_pipeline_creation_rejects_a_bad_shader_without_publishing_a_handle() {
    let (registry, _state, mut memory, device) = negative_service_fixture();
    let rts0 = translated_rts0_payload();
    memory
        .write_bytes(RTS0_ADDRESS, &rts0)
        .expect("RTS0 payload bytes");
    export_call(
        &registry,
        &mut memory,
        "XenoraCreateRootSignatureRts0",
        [device, RTS0_ADDRESS, rts0.len() as u64, HANDLE_ADDRESS + 8],
        &[],
    );
    let root_signature = handle_at(&memory, 1);
    let vertex_shader = include_bytes!("../../../fixtures/rdna2/x9-mvp-vs.bin");
    memory
        .write_bytes(VS_ADDRESS, vertex_shader)
        .expect("vertex shader bytes");
    memory
        .write_bytes(PS_ADDRESS, &pixel_shader_prefix())
        .expect("truncated pixel shader bytes");
    memory
        .write_u64(HANDLE_ADDRESS + 16, 0x5afe)
        .expect("pipeline output sentinel");
    for (index, value) in [PS_ADDRESS, 4, HANDLE_ADDRESS + 16].iter().enumerate() {
        memory
            .write_u64(STACK_ADDRESS + 40 + index as u64 * 8, *value)
            .expect("pipeline stack argument");
    }
    let result = export_hresult(
        &registry,
        &mut memory,
        "XenoraCreateGraphicsPipelineState",
        Win64Args {
            rcx: device,
            rdx: root_signature,
            r8: VS_ADDRESS,
            r9: vertex_shader.len() as u64,
            rsp: STACK_ADDRESS,
        },
    );
    assert_eq!(result, E_INVALIDARG_HRESULT);
    assert_eq!(handle_at(&memory, 2), 0x5afe);
}

fn pixel_shader_prefix() -> [u8; 4] {
    include_bytes!("../../../fixtures/rdna2/x9-sample-ps.bin")[..4]
        .try_into()
        .expect("four-byte prefix")
}

#[test]
fn translated_guest_abi_rejects_misaligned_cbv_and_invalid_depth_extent() {
    let (registry, _state, mut memory, device) = negative_service_fixture();
    export_call(
        &registry,
        &mut memory,
        "XenoraCreateCommandAllocator",
        [device, 0, HANDLE_ADDRESS + 8, 0],
        &[],
    );
    let allocator = handle_at(&memory, 1);
    export_call(
        &registry,
        &mut memory,
        "XenoraCreateCommandList",
        [device, allocator, 0, HANDLE_ADDRESS + 16],
        &[],
    );
    let list = handle_at(&memory, 2);
    let result = export_hresult(
        &registry,
        &mut memory,
        "XenoraSetGraphicsRootConstantBufferView",
        Win64Args {
            rcx: list,
            rdx: 2,
            r8: CBV_ADDRESS + 4,
            r9: 0,
            rsp: STACK_ADDRESS,
        },
    );
    assert_eq!(result, E_INVALIDARG_HRESULT);

    memory
        .write_u64(HANDLE_ADDRESS + 24, 0x5afe)
        .expect("depth output sentinel");
    let result = export_hresult(
        &registry,
        &mut memory,
        "XenoraCreateDepthStencil",
        Win64Args {
            rcx: device,
            rdx: 513,
            r8: 4,
            r9: HANDLE_ADDRESS + 24,
            rsp: STACK_ADDRESS,
        },
    );
    assert_eq!(result, E_INVALIDARG_HRESULT);
    assert_eq!(handle_at(&memory, 3), 0x5afe);
}

#[cfg(feature = "gpu-tests")]
#[test]
fn translated_guest_indexed_mvp_texture_depth_scene_matches_reference_on_metal_at_512() {
    let reference = execute_scene(false);
    let metal = execute_scene(true);
    assert_eq!(
        metal, reference,
        "Metal and reference backend outputs differ"
    );
    let expected = expected_scene();
    assert_eq!(
        metal, expected,
        "Metal output differs from the analytic oracle"
    );
    println!(
        "checked 262144 colors and 262144 depth values through the translated guest path on native Metal"
    );
}
