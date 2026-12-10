// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(feature = "gpu-tests")]

mod common;
use common::*;
use xenora_dxil::interp::{
    Bindings, HeapResource, RayQueryBackend, RayQueryCandidate, RayQueryHit, RayQueryRay,
    SamplerDescriptor, Texture2D, dispatch, render_meshlets, render_triangle, run_mesh_pipeline,
};
use xenora_dxil::msl::{compile, compile_bindless_raster, compile_image_store, compile_raster};
use xenora_metal::{
    BindlessTexture2D, MetalSampler, NativeCompute,
    texture_pipeline::{MetalRgba8Texture, Rgba8MipLevel, Rgba8TextureDesc},
};
use xenora_ref::guest_compute::Dispatch;
use xenora_texture::SamplerDesc;

#[test]
fn native_wave_compute_matches_cpu_and_analytic_words() {
    let compute = module(COMPUTE);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = compute_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_words());
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: GROUPS,
        group_width: WAVE_SIZE,
        cbv: vec![BIAS, 0, 0, 0],
        srv: [input_words(), Vec::new(), Vec::new(), Vec::new()],
        uav: [vec![0; WORDS as usize], Vec::new(), Vec::new(), Vec::new()],
    };
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected_words());
    eprintln!("DXIL compute: {}", device.device_name());
}

#[test]
fn native_raster_matches_cpu_and_analytic_pixels() {
    let vs = module(VERTEX);
    let ps = module(PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = graphics_bindings();
    let cpu = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    assert_eq!(cpu, expected_pixels());
    let source = compile_raster(&vs, &ps).unwrap();
    let gpu = device
        .render_rgba8(
            &source,
            ["dxil_vertex", "dxil_fragment"],
            &POSITIONS,
            &[COLOR; 3],
            EXTENT,
            CLEAR,
        )
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu, cpu);
    assert_eq!(gpu, expected_pixels());
    eprintln!("DXIL raster: {}", device.device_name());
}

#[test]
fn native_raster_indirect_command_matches_cpu_exact_pixels() {
    let vs = module(VERTEX);
    let ps = module(PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = graphics_bindings();
    let cpu = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    let source = compile_raster(&vs, &ps).unwrap();
    let gpu = device
        .render_rgba8_indirect(
            &source,
            ["dxil_vertex", "dxil_fragment"],
            &POSITIONS,
            &[COLOR; 3],
            EXTENT,
            CLEAR,
        )
        .unwrap_or_else(|error| {
            panic!(
                "{error}
{source}"
            )
        });
    assert_eq!(gpu, cpu);
    assert_eq!(gpu, expected_pixels());
    eprintln!("DXIL indirect raster: {}", device.device_name());
}

#[test]
fn native_raster_indexed_matches_cpu_exact_pixels() {
    let vs = module(VERTEX);
    let ps = module(PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = graphics_bindings();
    let cpu = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    let source = compile_raster(&vs, &ps).unwrap();
    let gpu = device
        .render_rgba8_indexed(
            &source,
            ["dxil_vertex", "dxil_fragment"],
            &POSITIONS,
            &[COLOR; 3],
            EXTENT,
            CLEAR,
        )
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu, cpu);
    assert_eq!(gpu, expected_pixels());
    eprintln!("DXIL indexed raster: {}", device.device_name());
}

#[test]
fn native_sm62_structured_buffer_matches_cpu_and_analytic_words() {
    let compute = module(STRUCTURED);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = structured_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_structured_words());
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: GROUPS,
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: [structured_input(), Vec::new(), Vec::new(), Vec::new()],
        uav: [
            vec![STRUCTURED_SENTINEL; WORDS as usize * 4],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
    };
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected_structured_words());
}

#[test]
fn native_sampled_raster_matches_cpu_and_analytic_pixels() {
    let vs = module(VERTEX);
    let ps = module(SAMPLED_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let texture = sample_texture();
    let desc = Rgba8TextureDesc::new(texture.width as usize, texture.height as usize, 1).unwrap();
    let mip = Rgba8MipLevel::new_packed(
        0,
        texture.width as usize,
        texture.height as usize,
        &texture.rgba8,
    );
    let gpu_texture = MetalRgba8Texture::upload(device.device(), desc, &[mip]).unwrap();
    let sampler = MetalSampler::new(device.device(), SamplerDesc::nearest_clamp()).unwrap();
    let mut bindings = graphics_bindings();
    bindings.texture = Some(texture);
    let cpu = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    assert_eq!(cpu, expected_sampled_pixels());
    let source = compile_raster(&vs, &ps).unwrap();
    let gpu = device
        .render_rgba8_sampled(
            &source,
            ["dxil_vertex", "dxil_fragment"],
            &POSITIONS,
            &[COLOR; 3],
            EXTENT,
            CLEAR,
            Some((&gpu_texture, &sampler)),
        )
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu, cpu);
    assert_eq!(gpu, expected_sampled_pixels());
}

#[test]
fn native_argument_buffer_smoke_samples_first_texture() {
    let device = NativeCompute::new().expect("native Metal device");
    const SOURCE: &str = r#"
#include <metal_stdlib>
using namespace metal;
vertex float4 arg_vertex(uint id [[vertex_id]], device const float4* positions [[buffer(0)]]) { return positions[id]; }
struct Table { array<texture2d<float>, 2> textures [[id(0)]]; array<sampler, 1> samplers [[id(2)]]; };
fragment float4 arg_fragment(float4 p [[position]], constant Table& table [[buffer(0)]]) {
    return table.textures[0].sample(table.samplers[0], float2(0.5f), level(0.0f));
}
"#;
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let textures = [
        BindlessTexture2D {
            width: 1,
            height: 1,
            rgba8: &red,
        },
        BindlessTexture2D {
            width: 1,
            height: 1,
            rgba8: &blue,
        },
    ];
    let sampler = MetalSampler::new(device.device(), SamplerDesc::nearest_clamp()).unwrap();
    let gpu = device
        .render_bindless_rgba8(
            SOURCE,
            ["arg_vertex", "arg_fragment"],
            &POSITIONS,
            &[COLOR; 3],
            &textures,
            &[&sampler],
            EXTENT,
            CLEAR,
        )
        .unwrap_or_else(|error| panic!("{error}\n{SOURCE}"));
    assert_eq!(gpu, red.repeat(EXTENT[0] * EXTENT[1]));
}

#[test]
fn native_argument_buffer_smoke_dynamic_texture_index() {
    let device = NativeCompute::new().expect("native Metal device");
    const SOURCE: &str = r#"
#include <metal_stdlib>
using namespace metal;
vertex float4 dyn_vertex(uint id [[vertex_id]], device const float4* positions [[buffer(0)]]) { return positions[id]; }
struct Table { array<texture2d<float>, 2> textures [[id(0)]]; array<sampler, 1> samplers [[id(2)]]; };
fragment float4 dyn_fragment(float4 p [[position]], constant Table& table [[buffer(0)]]) {
    uint index = uint(p.x) / 4u;
    return table.textures[index].sample(table.samplers[0], float2(0.5f), level(0.0f));
}
"#;
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let textures = [
        BindlessTexture2D {
            width: 1,
            height: 1,
            rgba8: &red,
        },
        BindlessTexture2D {
            width: 1,
            height: 1,
            rgba8: &blue,
        },
    ];
    let sampler = MetalSampler::new(device.device(), SamplerDesc::nearest_clamp()).unwrap();
    let gpu = device
        .render_bindless_rgba8(
            SOURCE,
            ["dyn_vertex", "dyn_fragment"],
            &POSITIONS,
            &[COLOR; 3],
            &textures,
            &[&sampler],
            EXTENT,
            CLEAR,
        )
        .unwrap_or_else(|error| panic!("{error}\n{SOURCE}"));
    let expected: Vec<u8> = (0..EXTENT[1])
        .flat_map(|_| (0..EXTENT[0]).flat_map(|x| if x < 4 { red } else { blue }))
        .collect();
    assert_eq!(gpu, expected);
}

#[test]
fn native_sm66_bindless_heaps_match_cpu_exact_pixels() {
    let vs = module(VERTEX);
    let ps = module(BINDLESS_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let solid = |rgba: [u8; 4]| Texture2D {
        width: 1,
        height: 1,
        rgba8: rgba.to_vec(),
    };
    let textures = [solid([255, 0, 0, 255]), solid([0, 0, 255, 255])];
    let mut bindings = graphics_bindings();
    bindings.resource_heap = textures
        .iter()
        .cloned()
        .map(HeapResource::Texture)
        .collect();
    bindings.sampler_heap = vec![SamplerDescriptor];
    let cpu = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    let expected: Vec<u8> = (0..EXTENT[1])
        .flat_map(|_| {
            (0..EXTENT[0]).flat_map(|x| {
                if x < 4 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                }
            })
        })
        .collect();
    assert_eq!(cpu, expected);

    let source = compile_bindless_raster(&vs, &ps, 2, 1).unwrap();
    let sampler = MetalSampler::new(device.device(), SamplerDesc::nearest_clamp()).unwrap();
    let native_textures = textures
        .iter()
        .map(|texture| BindlessTexture2D {
            width: texture.width as usize,
            height: texture.height as usize,
            rgba8: &texture.rgba8,
        })
        .collect::<Vec<_>>();
    let gpu = device
        .render_bindless_rgba8(
            &source,
            ["dxil_vertex", "dxil_fragment"],
            &POSITIONS,
            &[COLOR; 3],
            &native_textures,
            &[&sampler],
            EXTENT,
            CLEAR,
        )
        .unwrap_or_else(|error| {
            panic!(
                "{error}
{source}"
            )
        });
    assert_eq!(gpu, cpu);
    assert_eq!(gpu, expected);
    eprintln!("DXIL bindless raster: {}", device.device_name());
}

struct NativeReferenceRayBackend {
    backend: xenora_ref::raytracing::SoftwareBackend,
    tlas: u64,
}

impl std::fmt::Debug for NativeReferenceRayBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NativeReferenceRayBackend")
            .field("tlas", &self.tlas)
            .finish_non_exhaustive()
    }
}

impl RayQueryBackend for NativeReferenceRayBackend {
    fn trace_closest(
        &self,
        binding: usize,
        ray: &RayQueryRay,
    ) -> Result<Option<RayQueryHit>, String> {
        use xenora_ref::raytracing::{Backend, Ray, TraceOptions};
        if binding != 0 || ray.mask > u32::from(u8::MAX) {
            return Err("binding or mask outside reference scene".to_owned());
        }
        let input = Ray {
            origin: ray.origin,
            direction: ray.direction,
            t_min: ray.t_min,
            t_max: ray.t_max,
            mask: ray.mask as u8,
        };
        let hit = self
            .backend
            .trace(self.tlas, &[input], TraceOptions::default())
            .map_err(|error| error.to_string())?
            .remove(0);
        Ok(hit.map(|hit| RayQueryHit {
            distance: hit.distance,
            primitive_id: hit.primitive_id,
            instance_id: hit.instance_id,
            barycentric: hit.barycentric,
        }))
    }

    fn trace_candidates(
        &self,
        binding: usize,
        ray: &RayQueryRay,
    ) -> Result<Vec<RayQueryCandidate>, String> {
        use xenora_ref::raytracing::Ray;
        if binding != 0 || ray.mask > u32::from(u8::MAX) {
            return Err("binding or mask outside reference scene".to_owned());
        }
        let input = Ray {
            origin: ray.origin,
            direction: ray.direction,
            t_min: ray.t_min,
            t_max: ray.t_max,
            mask: ray.mask as u8,
        };
        Ok(self
            .backend
            .trace_candidates(self.tlas, &input)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|candidate| RayQueryCandidate {
                hit: RayQueryHit {
                    distance: candidate.hit.distance,
                    primitive_id: candidate.hit.primitive_id,
                    instance_id: candidate.hit.instance_id,
                    barycentric: candidate.hit.barycentric,
                },
                opaque: candidate.opaque,
            })
            .collect())
    }
}

fn rayquery_vertices() -> Vec<u8> {
    [-1.0f32, -1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect()
}

fn reference_rayquery_scene(opaque: bool) -> NativeReferenceRayBackend {
    use xenora_ref::raytracing::{
        Backend, IDENTITY_TRANSFORM, Instance, InstanceOptions, SoftwareBackend, TriangleGeometry,
        TriangleIndices,
    };
    let mut backend = SoftwareBackend::default();
    let vertices = rayquery_vertices();
    let indices = [0u32, 1, 2];
    let blas = backend
        .create_blas(&TriangleGeometry {
            vertices: &vertices,
            vertex_count: 3,
            vertex_stride: 12,
            indices: TriangleIndices::U32(&indices),
            opaque,
        })
        .unwrap();
    let tlas = backend
        .create_tlas(
            &[blas],
            &[
                Instance {
                    transform: [
                        [1.0, 0.0, 0.0, 10.0],
                        [0.0, 1.0, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 0.0],
                    ],
                    structure_index: 0,
                    mask: 0xff,
                    options: InstanceOptions {
                        opaque,
                        disable_triangle_culling: false,
                    },
                },
                Instance {
                    transform: IDENTITY_TRANSFORM,
                    structure_index: 0,
                    mask: 0xff,
                    options: InstanceOptions {
                        opaque,
                        disable_triangle_culling: false,
                    },
                },
            ],
        )
        .unwrap();
    NativeReferenceRayBackend { backend, tlas }
}

fn reference_ray_multihit_scene() -> NativeReferenceRayBackend {
    use xenora_ref::raytracing::{
        Backend, IDENTITY_TRANSFORM, Instance, InstanceOptions, SoftwareBackend, TriangleGeometry,
        TriangleIndices,
    };
    let mut backend = SoftwareBackend::default();
    let vertices = rayquery_vertices();
    let indices = [0u32, 1, 2];
    let blas = backend
        .create_blas(&TriangleGeometry {
            vertices: &vertices,
            vertex_count: 3,
            vertex_stride: 12,
            indices: TriangleIndices::U32(&indices),
            opaque: false,
        })
        .unwrap();
    let options = InstanceOptions {
        opaque: false,
        disable_triangle_culling: false,
    };
    let near = Instance {
        transform: IDENTITY_TRANSFORM,
        structure_index: 0,
        mask: 0xff,
        options,
    };
    let mut far = near;
    far.transform[2][3] = -1.0;
    let tlas = backend.create_tlas(&[blas], &[near, far]).unwrap();
    NativeReferenceRayBackend { backend, tlas }
}

#[test]
fn native_sm65_rayquery_matches_cpu_and_software_bvh() {
    use xenora_metal::raytracing::{
        BuildOptions, IDENTITY_TRANSFORM, Instance, InstanceOptions, RaytracingContext,
        TriangleGeometry, TriangleIndices,
    };
    let compute = module(RAYQUERY_COMPUTE);
    let device = NativeCompute::new().expect("native Metal device");
    if !device.supports_raytracing() {
        panic!("test host does not support Metal ray tracing");
    }
    let mut bindings = Bindings {
        uav: vec![vec![0; WAVE_SIZE as usize * 16]],
        raytracing: Some(std::sync::Arc::new(reference_rayquery_scene(true))),
        ..Default::default()
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = bindings.uav[0].clone();
    let expected_lane = [
        0,
        1,
        1.0f32.to_bits(),
        0.25f32.to_bits(),
        0.5f32.to_bits(),
        0,
        1,
        1,
        0.0f32.to_bits(),
        0.0f32.to_bits(),
        1.0f32.to_bits(),
        0.0f32.to_bits(),
        0.0f32.to_bits(),
        (-1.0f32).to_bits(),
        0.0f32.to_bits(),
        0x5150,
    ];
    for lane in 0..WAVE_SIZE as usize {
        assert_eq!(&cpu[lane * 16..(lane + 1) * 16], &expected_lane);
    }

    let vertices = rayquery_vertices();
    let indices = [0u32, 1, 2];
    let raytracing = RaytracingContext::new(&device).unwrap();
    let blas = raytracing
        .build_bottom_level(
            &TriangleGeometry {
                vertices: &vertices,
                vertex_count: 3,
                vertex_stride: 12,
                indices: TriangleIndices::U32(&indices),
                opaque: true,
            },
            BuildOptions::default(),
        )
        .unwrap();
    let scene = raytracing
        .build_top_level(
            &[&blas],
            &[
                Instance {
                    transform: [
                        [1.0, 0.0, 0.0, 10.0],
                        [0.0, 1.0, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 0.0],
                    ],
                    structure_index: 0,
                    mask: 0xff,
                    options: InstanceOptions {
                        opaque: true,
                        disable_triangle_culling: false,
                    },
                },
                Instance {
                    transform: IDENTITY_TRANSFORM,
                    structure_index: 0,
                    mask: 0xff,
                    options: InstanceOptions {
                        opaque: true,
                        disable_triangle_culling: false,
                    },
                },
            ],
        )
        .unwrap();
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|_| Vec::new()),
        uav: [
            vec![0; WAVE_SIZE as usize * 16],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
    };
    let gpu = device
        .run_guest_dispatch_raytracing(&source, &config, &scene)
        .unwrap_or_else(|error| {
            panic!(
                "{error}
{source}"
            )
        });
    assert_eq!(gpu[0], cpu);
    eprintln!("DXIL RayQuery compute: {}", device.device_name());
}

#[test]
fn native_sm65_nonopaque_rayquery_matches_cpu_and_software_bvh() {
    use xenora_metal::raytracing::{
        BuildOptions, IDENTITY_TRANSFORM, Instance, InstanceOptions, RaytracingContext,
        TriangleGeometry, TriangleIndices,
    };
    let compute = module(RAYQUERY_NONOPAQUE_COMPUTE);
    let device = NativeCompute::new().expect("native Metal device");
    if !device.supports_raytracing() {
        panic!("test host does not support Metal ray tracing");
    }
    let mut bindings = Bindings {
        uav: vec![vec![0; WAVE_SIZE as usize * 8]],
        raytracing: Some(std::sync::Arc::new(reference_rayquery_scene(false))),
        ..Default::default()
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = bindings.uav[0].clone();
    for lane in 0..WAVE_SIZE as usize {
        let committed = lane % 2 == 0;
        let expected = [
            1,
            0,
            0,
            u32::from(committed),
            if committed { 1.0f32.to_bits() } else { 0 },
            0,
            u32::from(committed),
            0x5250,
        ];
        assert_eq!(&cpu[lane * 8..(lane + 1) * 8], &expected, "cpu lane {lane}");
    }

    let vertices = rayquery_vertices();
    let indices = [0u32, 1, 2];
    let raytracing = RaytracingContext::new(&device).unwrap();
    let blas = raytracing
        .build_bottom_level(
            &TriangleGeometry {
                vertices: &vertices,
                vertex_count: 3,
                vertex_stride: 12,
                indices: TriangleIndices::U32(&indices),
                opaque: false,
            },
            BuildOptions::default(),
        )
        .unwrap();
    let scene = raytracing
        .build_top_level(
            &[&blas],
            &[
                Instance {
                    transform: [
                        [1.0, 0.0, 0.0, 10.0],
                        [0.0, 1.0, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 0.0],
                    ],
                    structure_index: 0,
                    mask: 0xff,
                    options: InstanceOptions {
                        opaque: false,
                        disable_triangle_culling: false,
                    },
                },
                Instance {
                    transform: IDENTITY_TRANSFORM,
                    structure_index: 0,
                    mask: 0xff,
                    options: InstanceOptions {
                        opaque: false,
                        disable_triangle_culling: false,
                    },
                },
            ],
        )
        .unwrap();
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|_| Vec::new()),
        uav: [
            vec![0; WAVE_SIZE as usize * 8],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
    };
    let gpu = device
        .run_guest_dispatch_raytracing(&source, &config, &scene)
        .unwrap_or_else(|error| {
            panic!(
                "{error}
{source}"
            )
        });
    assert_eq!(gpu[0], cpu);
    eprintln!("DXIL non-opaque RayQuery compute: {}", device.device_name());
}

#[test]
fn native_sm65_nonopaque_rayquery_traverses_multiple_candidates() {
    use xenora_metal::raytracing::{
        BuildOptions, IDENTITY_TRANSFORM, Instance, InstanceOptions, RaytracingContext,
        TriangleGeometry, TriangleIndices,
    };
    let compute = module(RAYQUERY_MULTIHIT_COMPUTE);
    let device = NativeCompute::new().expect("native Metal device");
    if !device.supports_raytracing() {
        panic!("test host does not support Metal ray tracing");
    }
    let mut bindings = Bindings {
        uav: vec![vec![0; WAVE_SIZE as usize * 12]],
        raytracing: Some(std::sync::Arc::new(reference_ray_multihit_scene())),
        ..Default::default()
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = bindings.uav[0].clone();
    let expected = [1, 0, 1, 0, 0, 1, 2.0f32.to_bits(), 0, 1, 0x5251, 0, 0];
    for lane in 0..WAVE_SIZE as usize {
        assert_eq!(
            &cpu[lane * 12..(lane + 1) * 12],
            &expected,
            "cpu lane {lane}"
        );
    }

    let vertices = rayquery_vertices();
    let indices = [0u32, 1, 2];
    let raytracing = RaytracingContext::new(&device).unwrap();
    let blas = raytracing
        .build_bottom_level(
            &TriangleGeometry {
                vertices: &vertices,
                vertex_count: 3,
                vertex_stride: 12,
                indices: TriangleIndices::U32(&indices),
                opaque: false,
            },
            BuildOptions::default(),
        )
        .unwrap();
    let options = InstanceOptions {
        opaque: false,
        disable_triangle_culling: false,
    };
    let near = Instance {
        transform: IDENTITY_TRANSFORM,
        structure_index: 0,
        mask: 0xff,
        options,
    };
    let mut far = near;
    far.transform[2][3] = -1.0;
    let scene = raytracing.build_top_level(&[&blas], &[near, far]).unwrap();
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|_| Vec::new()),
        uav: [
            vec![0; WAVE_SIZE as usize * 12],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
    };
    let gpu = device
        .run_guest_dispatch_raytracing(&source, &config, &scene)
        .unwrap_or_else(|error| {
            panic!(
                "{error}
{source}"
            )
        });
    assert_eq!(gpu[0], cpu);
    eprintln!(
        "DXIL multi-candidate RayQuery compute: {}",
        device.device_name()
    );
}

#[test]
fn native_image_store_matches_cpu_and_analytic_texels() {
    let compute = module(IMAGE_STORE);
    let device = NativeCompute::new().expect("native Metal device");
    let initial = store_texture();
    let desc = Rgba8TextureDesc::new(8, 8, 1).unwrap();
    let mip = Rgba8MipLevel::new_packed(0, 8, 8, &initial.rgba8);
    let texture = MetalRgba8Texture::upload(device.device(), desc, &[mip]).unwrap();
    let mut bindings = image_store_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = bindings.texture.unwrap().rgba8;
    assert_eq!(cpu, expected_image_store());
    // NativeCompute's existing typed image ABI takes the 8-dword public
    // resource descriptor at the head of input; remaining lanes are padding.
    let mut input = vec![1, 0xc380_0000, 0x8001_c001, 0x9000_0fac, 0, 0, 0, 0];
    input.resize(WAVE_SIZE as usize, 0);
    let source = compile_image_store(&compute).unwrap();
    device
        .run_words_typed_image_store(&source, "dxil_image_store", &input, &texture)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    let gpu = texture
        .read_back(device.device(), device.queue(), 0)
        .unwrap();
    assert_eq!(gpu, cpu);
    assert_eq!(gpu, expected_image_store());
}

#[test]
fn native_sm63_wave_reductions_and_parallel_phi_match_cpu_and_analytic_words() {
    let compute = module(WAVE_OPS);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = wave_ops_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_wave_ops());
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: 64,
        cbv: Vec::new(),
        srv: std::array::from_fn(|_| Vec::new()),
        uav: [
            vec![0; WORDS as usize * 4],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
    };
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected_wave_ops());
}

#[test]
fn native_sm60_legacy_structured_load_store_matches_cpu_and_analytic_words() {
    let compute = module(STRUCTURED_LEGACY);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = structured_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_legacy_structured_words());
    let source = compile(&compute).unwrap();
    let config = Dispatch {
        thread_group_count: GROUPS,
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: [structured_input(), Vec::new(), Vec::new(), Vec::new()],
        uav: [
            vec![STRUCTURED_SENTINEL; WORDS as usize * 4],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ],
    };
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected_legacy_structured_words());
}

#[test]
fn native_sm61_fractional_conversion_matches_cpu_and_analytic_words() {
    let compute = module(SCALAR_CAST);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = cast_bindings(-0.5, -7, 2);
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|index| bindings.srv.get(index).cloned().unwrap_or_default()),
        uav: std::array::from_fn(|index| bindings.uav.get(index).cloned().unwrap_or_default()),
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let expected = [0, 0, (-3i32) as u32, STRUCTURED_SENTINEL].repeat(WAVE_SIZE as usize);
    assert_eq!(bindings.uav[0], expected);
    let source = compile(&compute).unwrap();
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected);
}

#[test]
fn native_sm60_double_fma_matches_cpu_and_independent_known_answers() {
    let compute = module(FMA);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = fma_bindings();
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|index| bindings.srv.get(index).cloned().unwrap_or_default()),
        uav: std::array::from_fn(|index| bindings.uav.get(index).cloned().unwrap_or_default()),
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let expected = expected_fma_words();
    assert_eq!(bindings.uav[0], expected);
    let source = compile(&compute).unwrap();
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected);
}

#[test]
fn native_sm60_double_fma_seeded_bit_patterns_match_cpu() {
    let compute = module(FMA);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = fma_stress_bindings();
    let groups = [FMA_STRESS_GROUPS, 1, 1];
    let config = Dispatch {
        thread_group_count: groups,
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|index| bindings.srv.get(index).cloned().unwrap_or_default()),
        uav: std::array::from_fn(|index| bindings.uav.get(index).cloned().unwrap_or_default()),
    };
    dispatch(&compute, &mut bindings, groups, WAVE_SIZE).unwrap();
    let source = compile(&compute).unwrap();
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0].len(), bindings.uav[0].len());
    let (actual, actual_remainder) = gpu[0].as_chunks::<2>();
    let (expected, expected_remainder) = bindings.uav[0].as_chunks::<2>();
    assert!(actual_remainder.is_empty() && expected_remainder.is_empty());
    for (lane, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(actual, expected, "Fma lane {lane}");
    }
}

#[test]
fn native_sm60_scalar_ops_match_cpu_and_independent_known_answers() {
    let compute = module(SCALAR_OPS);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = scalar_ops_bindings();
    let config = Dispatch {
        thread_group_count: [1, 1, 1],
        group_width: WAVE_SIZE,
        cbv: Vec::new(),
        srv: std::array::from_fn(|index| bindings.srv.get(index).cloned().unwrap_or_default()),
        uav: std::array::from_fn(|index| bindings.uav.get(index).cloned().unwrap_or_default()),
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let expected = expected_scalar_ops_words();
    assert_eq!(bindings.uav[0], expected);
    let source = compile(&compute).unwrap();
    let gpu = device
        .run_guest_dispatch(&source, &config)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu[0], bindings.uav[0]);
    assert_eq!(gpu[0], expected);
}

#[test]
fn native_mesh_pipeline_matches_cpu_exact_witness() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH);
    let pixel = module(MESH_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    let source = xenora_dxil::msl::compile_mesh_pipeline(&amplification, &mesh, &pixel).unwrap();
    let draw = || xenora_metal::MeshDraw {
        source: &source,
        entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
        object_threadgroups: [1, 1, 1],
        object_threads: amplification.threads,
        mesh_threads: mesh.threads,
        payload_bytes: mesh.mesh.as_ref().unwrap().payload_bytes as usize,
        extent: EXTENT,
        clear: CLEAR,
        initial: None,
        indirect: false,
    };
    let gpu = device
        .render_mesh_rgba8(draw())
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu, cpu);
    let cached = device
        .render_mesh_rgba8(draw())
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(cached, cpu);
    assert!(device.cache_stats().render_pipeline_hits >= 1);
    eprintln!("DXIL mesh pipeline: {}", device.device_name());
}

#[test]
fn native_mesh_pipeline_overlay_matches_cpu_exact_witness() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH);
    let pixel = module(MESH_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let initial: Vec<u8> = (0..EXTENT[0] * EXTENT[1] * 4)
        .map(|i| (i as u8).wrapping_mul(3).wrapping_add(5))
        .collect();
    let mut cpu_target = initial.clone();
    xenora_dxil::interp::render_meshlets_over(
        &mesh,
        &pixel,
        &mut bindings,
        &meshlets,
        EXTENT,
        &mut cpu_target,
    )
    .unwrap();
    let source = xenora_dxil::msl::compile_mesh_pipeline(&amplification, &mesh, &pixel).unwrap();
    let gpu = device
        .render_mesh_rgba8(xenora_metal::MeshDraw {
            source: &source,
            entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
            object_threadgroups: [1, 1, 1],
            object_threads: amplification.threads,
            mesh_threads: mesh.threads,
            payload_bytes: mesh.mesh.as_ref().unwrap().payload_bytes as usize,
            extent: EXTENT,
            clear: CLEAR,
            initial: Some(&initial),
            indirect: false,
        })
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    assert_eq!(gpu, cpu_target);
}

#[test]
fn native_mesh_pipeline_binary_archive_roundtrip() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH);
    let pixel = module(MESH_PIXEL);
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    let source = xenora_dxil::msl::compile_mesh_pipeline(&amplification, &mesh, &pixel).unwrap();
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let archive_path = std::env::temp_dir().join(format!(
        "xenora-mesh-archive-{}-{unique}.mtlbin",
        std::process::id()
    ));
    let draw = |device: &NativeCompute| {
        device
            .render_mesh_rgba8(xenora_metal::MeshDraw {
                source: &source,
                entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
                object_threadgroups: [1, 1, 1],
                object_threads: amplification.threads,
                mesh_threads: mesh.threads,
                payload_bytes: mesh.mesh.as_ref().unwrap().payload_bytes as usize,
                extent: EXTENT,
                clear: CLEAR,
                initial: None,
                indirect: false,
            })
            .unwrap_or_else(|error| {
                panic!(
                    "{error}
{source}"
                )
            })
    };

    let first = NativeCompute::new().expect("first native Metal device");
    let archive = first
        .create_binary_archive(Some(&archive_path))
        .expect("create mesh archive");
    first
        .attach_binary_archive(archive)
        .expect("attach new archive");
    assert_eq!(draw(&first), cpu);
    first
        .save_binary_archive(&archive_path)
        .expect("save mesh archive")
        .expect("attached archive byte count");
    drop(first);

    let second = NativeCompute::new().expect("second native Metal device");
    let reopened = second
        .open_binary_archive(&archive_path)
        .expect("open mesh archive");
    second
        .attach_binary_archive(reopened)
        .expect("attach reopened archive");
    assert_eq!(draw(&second), cpu);
    let stats = second.binary_archive_stats().expect("mesh archive stats");
    assert!(stats.opened_existing);
    assert!(stats.archive_lookups >= 1);
    assert!(stats.recorded_functions >= 1);
    let _ = std::fs::remove_file(&archive_path);
}

#[test]
fn native_mesh_pipeline_indirect_command_capability_or_cpu() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH);
    let pixel = module(MESH_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    let source = xenora_dxil::msl::compile_mesh_pipeline(&amplification, &mesh, &pixel).unwrap();
    let result = device.render_mesh_rgba8(xenora_metal::MeshDraw {
        source: &source,
        entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
        object_threadgroups: [1, 1, 1],
        object_threads: amplification.threads,
        mesh_threads: mesh.threads,
        payload_bytes: mesh.mesh.as_ref().unwrap().payload_bytes as usize,
        extent: EXTENT,
        clear: CLEAR,
        initial: None,
        indirect: true,
    });
    if device.supports_mesh_indirect_commands() {
        assert_eq!(
            result.unwrap_or_else(|error| panic!("{error}\n{source}")),
            cpu
        );
    } else {
        let error = result.expect_err("pre-Apple9 indirect mesh must be refused");
        assert_eq!(
            error.operation,
            xenora_metal::MetalError::MESH_INDIRECT_UNAVAILABLE
        );
        assert!(error.is_capability_unavailable());
        eprintln!(
            "indirect mesh unsupported on {}; capability refusal verified",
            device.device_name()
        );
    }
}

#[test]
fn native_mesh_pipeline_primitive_attributes_match_cpu_exact_witness() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH_MULTI);
    let pixel = module(MESH_PRIMITIVE_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    let source = xenora_dxil::msl::compile_mesh_pipeline(&amplification, &mesh, &pixel).unwrap();
    assert!(source.contains("DxMeshPrimitive prim;"));
    assert!(source.contains("input.prim.p0"));
    let gpu = device
        .render_mesh_rgba8(xenora_metal::MeshDraw {
            source: &source,
            entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
            object_threadgroups: [1, 1, 1],
            object_threads: amplification.threads,
            mesh_threads: mesh.threads,
            payload_bytes: mesh.mesh.as_ref().unwrap().payload_bytes as usize,
            extent: EXTENT,
            clear: CLEAR,
            initial: None,
            indirect: false,
        })
        .unwrap_or_else(|error| {
            panic!(
                "{error}
{source}"
            )
        });
    assert_eq!(gpu, cpu);
}

#[test]
fn native_mesh_pipeline_payload_select_matches_cpu_exact_witness() {
    let amplification = module(AMPLIFICATION_SELECT);
    let mesh = module(MESH_PAYLOAD_SELECT);
    let pixel = module(MESH_PRIMITIVE_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [3, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(meshlets.len(), 2);
    let cpu = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    let source = xenora_dxil::msl::compile_mesh_pipeline(&amplification, &mesh, &pixel).unwrap();
    let gpu = device
        .render_mesh_rgba8(xenora_metal::MeshDraw {
            source: &source,
            entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
            object_threadgroups: [3, 1, 1],
            object_threads: amplification.threads,
            mesh_threads: mesh.threads,
            payload_bytes: mesh.mesh.as_ref().unwrap().payload_bytes as usize,
            extent: EXTENT,
            clear: CLEAR,
            initial: None,
            indirect: false,
        })
        .unwrap_or_else(|error| {
            panic!(
                "{error}
{source}"
            )
        });
    assert_eq!(gpu, cpu);
}

#[test]
fn native_mesh_pipeline_bindless_matches_cpu_exact_witness() {
    let amplification = module(AMPLIFICATION_SELECT);
    let mesh = module(MESH_PAYLOAD_SELECT);
    let pixel = module(BINDLESS_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let solid = |rgba: [u8; 4]| Texture2D {
        width: 1,
        height: 1,
        rgba8: rgba.to_vec(),
    };
    let textures = [solid([255, 0, 0, 255]), solid([0, 0, 255, 255])];
    let mut bindings = Bindings {
        resource_heap: textures
            .iter()
            .cloned()
            .map(HeapResource::Texture)
            .collect(),
        sampler_heap: vec![SamplerDescriptor],
        ..Bindings::default()
    };
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [3, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(meshlets.len(), 2);
    let cpu = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    let source =
        xenora_dxil::msl::compile_mesh_pipeline_bindless(&amplification, &mesh, &pixel, 2, 1)
            .unwrap();
    let sampler = MetalSampler::new(device.device(), SamplerDesc::nearest_clamp()).unwrap();
    let native_textures = textures
        .iter()
        .map(|texture| BindlessTexture2D {
            width: texture.width as usize,
            height: texture.height as usize,
            rgba8: &texture.rgba8,
        })
        .collect::<Vec<_>>();
    let gpu = device
        .render_bindless_mesh_rgba8(xenora_metal::BindlessMeshDraw {
            draw: xenora_metal::MeshDraw {
                source: &source,
                entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
                object_threadgroups: [3, 1, 1],
                object_threads: amplification.threads,
                mesh_threads: mesh.threads,
                payload_bytes: mesh.mesh.as_ref().unwrap().payload_bytes as usize,
                extent: EXTENT,
                clear: CLEAR,
                initial: None,
                indirect: false,
            },
            textures: &native_textures,
            samplers: &[&sampler],
        })
        .unwrap_or_else(|error| {
            panic!(
                "{error}
{source}"
            )
        });
    assert_eq!(gpu, cpu);
    eprintln!("DXIL bindless mesh pipeline: {}", device.device_name());
}

#[test]
fn native_mesh_pipeline_culls_primitive_exact_witness() {
    let amplification = module(AMPLIFICATION_CULL);
    let mesh = module(MESH);
    let pixel = module(MESH_PIXEL);
    let device = NativeCompute::new().expect("native Metal device");
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let cpu = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    assert!(cpu.as_chunks::<4>().0.iter().all(|pixel| *pixel == CLEAR));
    let source = xenora_dxil::msl::compile_mesh_pipeline(&amplification, &mesh, &pixel).unwrap();
    let gpu = device
        .render_mesh_rgba8(xenora_metal::MeshDraw {
            source: &source,
            entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
            object_threadgroups: [1, 1, 1],
            object_threads: amplification.threads,
            mesh_threads: mesh.threads,
            payload_bytes: mesh.mesh.as_ref().unwrap().payload_bytes as usize,
            extent: EXTENT,
            clear: CLEAR,
            initial: None,
            indirect: false,
        })
        .unwrap_or_else(|error| {
            panic!(
                "{error}
{source}"
            )
        });
    assert_eq!(gpu, cpu);
}
