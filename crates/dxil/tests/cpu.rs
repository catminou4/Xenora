// SPDX-License-Identifier: GPL-3.0-or-later
mod common;
use common::*;
use xenora_dxil::interp::{
    Bindings, HeapResource, RayQueryBackend, RayQueryCandidate, RayQueryHit, RayQueryRay,
    SamplerDescriptor, Texture2D, dispatch, render_meshlets, render_triangle, run_mesh_pipeline,
};
use xenora_dxil::parse_dxbc;

#[test]
fn wave_and_groupshared_compute_matches_analytic_words() {
    let compute = module(COMPUTE);
    let mut bindings = compute_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_words());
}

#[test]
fn bounded_loop_is_enforced() {
    let infinite = include_bytes!("../../../fixtures/dxil/bad-loop.dxil");
    if let Ok(compute) = parse_dxbc(infinite) {
        let mut bindings = compute_bindings();
        assert!(dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).is_err());
    }
}

#[test]
fn raster_matches_analytic_pixels() {
    let vs = module(VERTEX);
    let ps = module(PIXEL);
    let mut bindings = graphics_bindings();
    let actual = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    assert_eq!(actual, expected_pixels());
}

#[test]
fn sm62_masked_structured_buffer_matches_analytic_words() {
    let compute = module(STRUCTURED);
    let mut bindings = structured_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_structured_words());
}

#[test]
fn sampled_raster_matches_analytic_pixels() {
    let vs = module(VERTEX);
    let ps = module(SAMPLED_PIXEL);
    let mut bindings = graphics_bindings();
    bindings.texture = Some(sample_texture());
    let actual = render_triangle(&vs, &ps, &mut bindings, &POSITIONS, EXTENT, CLEAR).unwrap();
    assert_eq!(actual, expected_sampled_pixels());
}

#[test]
fn image_store_matches_analytic_texels() {
    let compute = module(IMAGE_STORE);
    let mut bindings = image_store_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.texture.unwrap().rgba8, expected_image_store());
}

#[test]
fn sm63_wave_reductions_and_parallel_phi_match_analytic_words() {
    let compute = module(WAVE_OPS);
    let mut bindings = wave_ops_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_wave_ops());
}

#[test]
fn sm61_fractional_conversion_truncates_toward_zero() {
    let compute = module(SCALAR_CAST);
    let mut bindings = cast_bindings(-0.5, -7, 2);
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    // Fractional unsigned inputs between -1 and 0 truncate to representable
    // zero, and signed division truncates toward zero. Fourth word untouched.
    assert_eq!(
        bindings.uav[0],
        [0, 0, (-3i32) as u32, STRUCTURED_SENTINEL].repeat(WAVE_SIZE as usize)
    );
}

#[test]
fn numeric_operations_refuse_out_of_range_conversion_and_signed_div_overflow() {
    use xenora_dxil::Error;
    let compute = module(SCALAR_CAST);
    let mut bad_cast = cast_bindings(-1.25, -7, 2);
    assert_eq!(
        dispatch(&compute, &mut bad_cast, [1, 1, 1], WAVE_SIZE),
        Err(Error::Execution("float to integer out of range"))
    );
    let mut bad_div = cast_bindings(0.5, i32::MIN, -1);
    assert_eq!(
        dispatch(&compute, &mut bad_div, [1, 1, 1], WAVE_SIZE),
        Err(Error::Execution("signed division overflow"))
    );
}

#[test]
fn sm60_legacy_structured_load_store_matches_analytic_words() {
    let compute = module(STRUCTURED_LEGACY);
    let mut bindings = structured_bindings();
    dispatch(&compute, &mut bindings, GROUPS, WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_legacy_structured_words());
}

#[test]
fn sm60_double_fma_matches_independent_known_answers() {
    let compute = module(FMA);
    let mut bindings = fma_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_fma_words());
}

#[test]
fn sm60_scalar_ops_match_independent_known_answers() {
    let compute = module(SCALAR_OPS);
    let mut bindings = scalar_ops_bindings();
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(bindings.uav[0], expected_scalar_ops_words());
}

#[test]
fn mesh_and_amplification_modules_decode_and_validate() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH);
    assert_eq!(amplification.stage, xenora_dxil::dxil::Stage::Amplification);
    assert_eq!(mesh.stage, xenora_dxil::dxil::Stage::Mesh);
    assert_eq!(mesh.mesh.as_ref().unwrap().max_vertices, 3);
    assert_eq!(mesh.primitive_outputs.len(), 2);
}

#[test]
fn amplification_mesh_payload_and_outputs_execute_on_cpu() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH);
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(meshlets.len(), 2);
    for meshlet in &meshlets {
        assert_eq!(meshlet.vertices.len(), 3);
        assert_eq!(meshlet.indices, [[0, 1, 2]]);
        assert_eq!(meshlet.primitives[0][0][0], 1);
        assert_eq!(meshlet.culled, [false]);
    }
}

#[test]
fn amplification_mesh_pixel_pipeline_rasterizes_exact_cpu_witness() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH);
    let pixel = module(MESH_PIXEL);
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let image = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    assert_eq!(image.len(), EXTENT[0] * EXTENT[1] * 4);
    // Independent raster oracle for the canonical isosceles triangle. The two
    // meshlets are identical, so depth ties leave the same color either way.
    let screen = [(1.0f64, 7.0f64), (4.0, 1.0), (7.0, 7.0)];
    let shade = [0.25f64, 0.5, 0.75];
    let area = (screen[1].0 - screen[0].0) * (screen[2].1 - screen[0].1)
        - (screen[1].1 - screen[0].1) * (screen[2].0 - screen[0].0);
    let mut covered = 0usize;
    for y in 0..EXTENT[1] {
        for x in 0..EXTENT[0] {
            let p = [x as f64 + 0.5, y as f64 + 0.5];
            let e0 = (screen[2].0 - screen[1].0) * (p[1] - screen[1].1)
                - (screen[2].1 - screen[1].1) * (p[0] - screen[1].0);
            let e1 = (screen[0].0 - screen[2].0) * (p[1] - screen[2].1)
                - (screen[0].1 - screen[2].1) * (p[0] - screen[2].0);
            let e2 = (screen[1].0 - screen[0].0) * (p[1] - screen[0].1)
                - (screen[1].1 - screen[0].1) * (p[0] - screen[0].0);
            let inside = [e0, e1, e2].iter().all(|e| *e >= 0.0);
            let offset = (y * EXTENT[0] + x) * 4;
            if inside {
                covered += 1;
                let value = (e0 / area).mul_add(
                    shade[0],
                    (e1 / area).mul_add(shade[1], e2 / area * shade[2]),
                );
                let byte = (value.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
                assert_eq!(
                    &image[offset..offset + 4],
                    &[byte, byte, byte, 255],
                    "pixel {x},{y}"
                );
            } else {
                assert_eq!(&image[offset..offset + 4], &CLEAR, "clear pixel {x},{y}");
            }
        }
    }
    assert!(covered > 0);
}

#[test]
fn sm66_bindless_texture_and_sampler_heaps_execute_with_dynamic_index() {
    let pixel = module(BINDLESS_PIXEL);
    let solid = |rgba: [u8; 4]| Texture2D {
        width: 1,
        height: 1,
        rgba8: rgba.to_vec(),
    };
    let mut bindings = Bindings {
        resource_heap: vec![
            HeapResource::Texture(solid([255, 0, 0, 255])),
            HeapResource::Texture(solid([0, 0, 255, 255])),
        ],
        sampler_heap: vec![SamplerDescriptor],
        ..Default::default()
    };
    // One full-screen triangle input position is unused by this pass-through
    // witness; run each pixel input directly through the public pixel entry.
    for x in 0..8u32 {
        let inputs = [[x as f32 + 0.5, 0.5, 0.0, 1.0], [0.0; 4]];
        let output = xenora_dxil::interp::run_pixel(&pixel, &mut bindings, &inputs)
            .unwrap()
            .unwrap();
        let expected = if x < 4 {
            [1.0, 0.0, 0.0, 1.0]
        } else {
            [0.0, 0.0, 1.0, 1.0]
        };
        for component in 0..4 {
            assert_eq!(
                output[0][component], expected[component],
                "x{x} c{component}"
            );
        }
    }
}

#[test]
fn bindless_descriptor_heap_index_out_of_range_is_refused() {
    let pixel = module(&include_bytes!("../../../fixtures/dxil/bad-bindless-heap-index.dxil")[..]);
    let solid = |rgba: [u8; 4]| Texture2D {
        width: 1,
        height: 1,
        rgba8: rgba.to_vec(),
    };
    let mut bindings = Bindings {
        resource_heap: vec![
            HeapResource::Texture(solid([255, 0, 0, 255])),
            HeapResource::Texture(solid([0, 0, 255, 255])),
        ],
        sampler_heap: vec![SamplerDescriptor],
        ..Default::default()
    };
    let inputs = [[0.5, 0.5, 0.0, 1.0], [0.0; 4]];
    let error = xenora_dxil::interp::run_pixel(&pixel, &mut bindings, &inputs).unwrap_err();
    let text = format!("{error:?}");
    assert!(text.contains("descriptor heap index"), "{text}");
}

#[test]
fn sm66_dot_atomics_and_wave_ops_match_independent_oracle() {
    let compute = module(SM66_OPS);
    let packed_a = 0x80ff_017fu32;
    let packed_b = 0x7fff_8001u32;
    let input: Vec<u32> = (0..WAVE_SIZE)
        .flat_map(|lane| [lane, packed_a, packed_b, 100 + lane])
        .collect();
    let mut bindings = Bindings {
        srv: vec![input],
        uav: vec![vec![0; 1030]],
        ..Default::default()
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let dot = |signed_bytes: bool, lane: u32| {
        let mut sum = (100 + lane) as i32;
        for byte in 0..4 {
            let mut a = ((packed_a >> (8 * byte)) & 0xff) as i32;
            let mut b = ((packed_b >> (8 * byte)) & 0xff) as i32;
            if signed_bytes {
                a = (a as i8) as i32;
                b = (b as i8) as i32;
            }
            sum = sum.wrapping_add(a.wrapping_mul(b));
        }
        sum as u32
    };
    for lane in 0..WAVE_SIZE {
        let at = lane as usize * 8;
        let words = &bindings.uav[0][at..at + 8];
        assert_eq!(words[0], dot(true, lane), "signed dot lane {lane}");
        assert_eq!(words[1], dot(false, lane), "unsigned dot lane {lane}");
        assert_eq!(words[2], 1 << lane, "waveMatch lane {lane}");
        assert_eq!(
            words[3],
            lane * lane.saturating_sub(1) / 2,
            "prefix lane {lane}"
        );
        assert_eq!(words[4], lane, "atomic32 old lane {lane}");
        assert_eq!(words[5], lane, "atomic64 old lane {lane}");
        assert_eq!(words[6], 0);
        assert_eq!(words[7], lane);
    }
    assert_eq!(bindings.uav[0][1024], WAVE_SIZE);
    assert_eq!(bindings.uav[0][1026], WAVE_SIZE);
    assert_eq!(bindings.uav[0][1027], 0);
}

#[test]
fn mesh_pair_lowers_to_metal3_source() {
    let object = module(AMPLIFICATION);
    let mesh = module(MESH);
    let source = xenora_dxil::msl::compile_mesh_pair(&object, &mesh).unwrap();
    assert!(source.contains("#include <metal_mesh>"));
    assert!(source.contains("[[object, max_total_threads_per_threadgroup(1)]]"));
    assert!(source.contains("[[mesh, max_total_threads_per_threadgroup(1)]]"));
    assert!(source.contains("object_data DxPayload &payload [[payload]]"));
    assert!(source.contains("metal::mesh<DxMeshVertex, DxMeshPrimitive"));
    assert!(source.contains("[[primitive_culled]]"));
    assert!(source.contains("mgp.set_threadgroups_per_grid(object_launch)"));
    assert!(source.contains("mesh_out.set_primitive_count(mesh_num_primitives)"));
    let pixel = module(MESH_PIXEL);
    let pipeline = xenora_dxil::msl::compile_mesh_pipeline(&object, &mesh, &pixel).unwrap();
    assert!(pipeline.contains("fragment float4 dxil_mesh_fragment(DxMeshPs input [[stage_in]])"));
    assert!(pipeline.contains("input.vert.v1[3]"));
}

#[test]
fn mesh_primitive_id_is_flat_while_vertex_color_interpolates() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH);
    let pixel = module(MESH_PIXEL);
    let primitive_pixel = module(MESH_PRIMITIVE_PIXEL);
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let interpolated =
        render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    let flat = render_meshlets(
        &mesh,
        &primitive_pixel,
        &mut bindings,
        &meshlets,
        EXTENT,
        CLEAR,
    )
    .unwrap();
    let mut covered = 0usize;
    for pixel_index in 0..EXTENT[0] * EXTENT[1] {
        let offset = pixel_index * 4;
        let interpolated_pixel = &interpolated[offset..offset + 4];
        let flat_pixel = &flat[offset..offset + 4];
        if interpolated_pixel == CLEAR {
            assert_eq!(flat_pixel, CLEAR, "clear pixel {pixel_index}");
        } else {
            covered += 1;
            assert_eq!(
                flat_pixel[0], 64,
                "scaled flat primitive ID pixel {pixel_index}"
            );
            assert_eq!(
                flat_pixel[1..],
                interpolated_pixel[1..],
                "interpolated color pixel {pixel_index}"
            );
            assert_eq!(flat_pixel[3], 255);
        }
    }
    assert_eq!(covered, 18);
}
#[test]
fn amplification_select_rejects_one_candidate_and_preserves_distinct_payloads() {
    let amplification = module(AMPLIFICATION_SELECT);
    let mesh = module(MESH_PAYLOAD_SELECT);
    let primitive_pixel = module(MESH_PRIMITIVE_PIXEL);
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [3, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(
        meshlets.len(),
        2,
        "final amplification candidate must be absent"
    );
    assert_eq!(meshlets[0].primitives[0][0][0], 1);
    assert_eq!(meshlets[0].primitives[1][0][0], 2);
    assert_eq!(meshlets[0].culled, vec![false, true]);
    assert_eq!(meshlets[1].primitives[0][0][0], 2);
    assert_eq!(meshlets[1].primitives[1][0][0], 3);
    assert_eq!(meshlets[1].culled, vec![true, false]);
    let image = render_meshlets(
        &mesh,
        &primitive_pixel,
        &mut bindings,
        &meshlets,
        EXTENT,
        CLEAR,
    )
    .unwrap();
    let mut red64 = 0usize;
    let mut red191 = 0usize;
    for pixel in image.as_chunks::<4>().0 {
        if *pixel == CLEAR {
            continue;
        }
        match pixel[0] {
            64 => red64 += 1,
            191 => red191 += 1,
            other => panic!("unexpected payload-selected primitive byte {other}"),
        }
        assert_eq!(pixel[1], pixel[2]);
        assert_eq!(pixel[3], 255);
    }
    assert_eq!((red64, red191), (9, 9));
}

#[test]
fn multi_primitive_mesh_preserves_distinct_flat_primitive_ids() {
    let amplification = module(AMPLIFICATION);
    let mesh = module(MESH_MULTI);
    let primitive_pixel = module(MESH_PRIMITIVE_PIXEL);
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert_eq!(meshlets.len(), 2);
    for meshlet in &meshlets {
        assert_eq!(meshlet.indices, vec![[0, 1, 2], [3, 4, 5]]);
        assert_eq!(meshlet.primitives[0][0][0], 1);
        assert_eq!(meshlet.primitives[1][0][0], 2);
        assert_eq!(
            meshlet.culled,
            vec![meshlet.group[0] != 0, meshlet.group[0] == 0]
        );
    }
    let image = render_meshlets(
        &mesh,
        &primitive_pixel,
        &mut bindings,
        &meshlets,
        EXTENT,
        CLEAR,
    )
    .unwrap();
    let mut red64 = 0usize;
    let mut red128 = 0usize;
    for pixel in image.as_chunks::<4>().0 {
        if *pixel == CLEAR {
            continue;
        }
        match pixel[0] {
            64 => red64 += 1,
            128 => red128 += 1,
            other => panic!("unexpected scaled primitive ID byte {other}"),
        }
        assert_eq!(pixel[1], pixel[2]);
        assert_eq!(pixel[3], 255);
    }
    assert_eq!((red64, red128), (9, 9));
}

#[test]
fn mesh_cull_primitive_positive_witness_is_empty() {
    let amplification = module(AMPLIFICATION_CULL);
    let mesh = module(MESH);
    let pixel = module(MESH_PIXEL);
    let mut bindings = Bindings::default();
    let meshlets =
        run_mesh_pipeline(&amplification, &mesh, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    assert!(!meshlets.is_empty());
    assert!(
        meshlets
            .iter()
            .all(|meshlet| meshlet.culled.iter().all(|&culled| culled))
    );
    let image = render_meshlets(&mesh, &pixel, &mut bindings, &meshlets, EXTENT, CLEAR).unwrap();
    assert!(image.as_chunks::<4>().0.iter().all(|pixel| *pixel == CLEAR));
}

#[test]
fn bindless_pixel_lowers_to_resource_array_source() {
    let vertex = module(VERTEX);
    let pixel = module(BINDLESS_PIXEL);
    let source = xenora_dxil::msl::compile_bindless_raster(&vertex, &pixel, 2, 1).unwrap();
    assert!(source.contains("array<texture2d<float>, 2> textures [[id(0)]]"));
    assert!(source.contains("array<sampler, 1> samplers [[id(2)]]"));
    assert!(source.contains("constant DxDescriptorTable& descriptors [[buffer(0)]]"));
    assert!(source.contains("0x40000000u"));
    assert!(source.contains("0x80000000u"));
    assert!(source.contains("descriptors.textures[texture_index"));
}

#[test]
fn bindless_mesh_fragment_lowers_to_resource_array_source() {
    let amplification = module(AMPLIFICATION_SELECT);
    let mesh = module(MESH_PAYLOAD_SELECT);
    let pixel = module(BINDLESS_PIXEL);
    let source =
        xenora_dxil::msl::compile_mesh_pipeline_bindless(&amplification, &mesh, &pixel, 2, 1)
            .unwrap();
    assert!(source.contains("[[object"));
    assert!(source.contains("[[mesh"));
    assert!(source.contains("array<texture2d<float>, 2> textures [[id(0)]]"));
    assert!(source.contains("array<sampler, 1> samplers [[id(2)]]"));
    assert!(source.contains("constant DxDescriptorTable& descriptors [[buffer(0)]]"));
    assert!(source.contains("descriptors.textures[texture_index"));
    assert!(
        xenora_dxil::msl::compile_mesh_pipeline_bindless(&amplification, &mesh, &pixel, 0, 1,)
            .is_err()
    );
}

struct ReferenceRayBackend {
    backend: xenora_ref::raytracing::SoftwareBackend,
    tlas: u64,
}

impl std::fmt::Debug for ReferenceRayBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReferenceRayBackend")
            .field("tlas", &self.tlas)
            .finish_non_exhaustive()
    }
}

impl RayQueryBackend for ReferenceRayBackend {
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

fn reference_ray_scene(opaque: bool) -> ReferenceRayBackend {
    use xenora_ref::raytracing::{
        Backend, IDENTITY_TRANSFORM, Instance, InstanceOptions, SoftwareBackend, TriangleGeometry,
        TriangleIndices,
    };
    let mut backend = SoftwareBackend::default();
    let vertices: Vec<u8> = [-1.0f32, -1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let indices = [0u32, 1, 2];
    let geometry = TriangleGeometry {
        vertices: &vertices,
        vertex_count: 3,
        vertex_stride: 12,
        indices: TriangleIndices::U32(&indices),
        opaque,
    };
    let blas = backend.create_blas(&geometry).unwrap();
    let instance = Instance {
        transform: IDENTITY_TRANSFORM,
        structure_index: 0,
        mask: 0xff,
        options: InstanceOptions {
            opaque: false,
            disable_triangle_culling: false,
        },
    };
    let mut away = instance;
    away.transform[0][3] = 10.0;
    let tlas = backend.create_tlas(&[blas], &[away, instance]).unwrap();
    ReferenceRayBackend { backend, tlas }
}

#[test]
fn sm65_rayquery_matches_independent_software_bvh() {
    use std::sync::Arc;
    let compute = module(RAYQUERY_COMPUTE);
    let mut bindings = Bindings {
        uav: vec![vec![0; WAVE_SIZE as usize * 16]],
        raytracing: Some(Arc::new(reference_ray_scene(true))),
        ..Default::default()
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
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
        assert_eq!(
            &bindings.uav[0][lane * 16..(lane + 1) * 16],
            &expected_lane,
            "lane {lane}"
        );
    }
}
fn reference_ray_multihit_scene() -> ReferenceRayBackend {
    use xenora_ref::raytracing::{
        Backend, IDENTITY_TRANSFORM, Instance, InstanceOptions, SoftwareBackend, TriangleGeometry,
        TriangleIndices,
    };
    let mut backend = SoftwareBackend::default();
    let vertices: Vec<u8> = [-1.0f32, -1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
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
    ReferenceRayBackend { backend, tlas }
}

#[test]
fn sm65_nonopaque_rayquery_traverses_multiple_candidates() {
    use std::sync::Arc;
    let compute = module(RAYQUERY_MULTIHIT_COMPUTE);
    let mut bindings = Bindings {
        uav: vec![vec![0; WAVE_SIZE as usize * 12]],
        raytracing: Some(Arc::new(reference_ray_multihit_scene())),
        ..Default::default()
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    let expected_lane = [1, 0, 1, 0, 0, 1, 2.0f32.to_bits(), 0, 1, 0x5251, 0, 0];
    for lane in 0..WAVE_SIZE as usize {
        assert_eq!(
            &bindings.uav[0][lane * 12..(lane + 1) * 12],
            &expected_lane,
            "lane {lane}"
        );
    }
}

#[test]
fn sm65_nonopaque_rayquery_candidate_commit_matches_software_bvh() {
    use std::sync::Arc;
    let compute = module(RAYQUERY_NONOPAQUE_COMPUTE);
    let mut bindings = Bindings {
        uav: vec![vec![0; WAVE_SIZE as usize * 8]],
        raytracing: Some(Arc::new(reference_ray_scene(false))),
        ..Default::default()
    };
    dispatch(&compute, &mut bindings, [1, 1, 1], WAVE_SIZE).unwrap();
    for lane in 0..WAVE_SIZE as usize {
        let committed = lane % 2 == 0;
        let expected_lane = [
            1,
            0,
            0,
            u32::from(committed),
            if committed { 1.0f32.to_bits() } else { 0 },
            0,
            u32::from(committed),
            0x5250,
        ];
        assert_eq!(
            &bindings.uav[0][lane * 8..(lane + 1) * 8],
            &expected_lane,
            "lane {lane}"
        );
    }
}
