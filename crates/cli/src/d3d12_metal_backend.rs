// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded native Metal adapter for the desktop D3D12 DXIL service.
//!
//! The CPU-reference service remains the semantic oracle. This adapter only
//! executes explicitly bounded mesh/compute profiles and reports unsupported
//! inputs back to the service where the backend interface permits it.

use std::sync::Arc;

use xenora_loader::ServicesState;
use xenora_loader::services::{
    ComputeBackendOutcome, ComputeExecutionBackend, ComputeRayScene, MeshExecutionBackend,
    MeshHeapResources, MeshPipeline, set_compute_backend, set_mesh_backend,
};
use xenora_metal::{MetalSampler, NativeCompute};

pub struct NativeD3d12Backend {
    gpu: Arc<NativeCompute>,
    mesh_calls: std::sync::atomic::AtomicUsize,
    compute_calls: std::sync::atomic::AtomicUsize,
}

impl NativeD3d12Backend {
    pub fn new(gpu: Arc<NativeCompute>) -> Self {
        Self {
            gpu,
            mesh_calls: std::sync::atomic::AtomicUsize::new(0),
            compute_calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn mesh_calls(&self) -> usize {
        self.mesh_calls.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn compute_calls(&self) -> usize {
        self.compute_calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl MeshExecutionBackend for NativeD3d12Backend {
    fn render_mesh(
        &self,
        pipeline: &MeshPipeline,
        groups: [u32; 3],
        width: usize,
        height: usize,
        initial: &[u8],
        heaps: Option<&MeshHeapResources>,
    ) -> Result<Vec<u8>, String> {
        let amplification = pipeline.amplification().ok_or("missing amplification")?;
        let payload_bytes = pipeline
            .mesh()
            .mesh
            .as_ref()
            .ok_or("missing mesh state")?
            .payload_bytes as usize;
        let result = if let Some(heaps) = heaps {
            let source = xenora_dxil::msl::compile_mesh_pipeline_bindless(
                amplification,
                pipeline.mesh(),
                pipeline.pixel(),
                heaps.textures().len() as u32,
                heaps.sampler_count() as u32,
            )
            .map_err(|error| error.to_string())?;
            let sampler = MetalSampler::new(
                self.gpu.device(),
                xenora_texture::SamplerDesc::nearest_clamp(),
            )
            .map_err(|error| error.to_string())?;
            let textures = heaps
                .textures()
                .iter()
                .map(|(width, height, rgba8)| xenora_metal::BindlessTexture2D {
                    width: *width,
                    height: *height,
                    rgba8,
                })
                .collect::<Vec<_>>();
            let samplers = vec![&sampler; heaps.sampler_count()];
            self.gpu
                .render_bindless_mesh_rgba8(xenora_metal::BindlessMeshDraw {
                    draw: xenora_metal::MeshDraw {
                        source: &source,
                        entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
                        object_threadgroups: groups,
                        object_threads: amplification.threads,
                        mesh_threads: pipeline.mesh().threads,
                        payload_bytes,
                        extent: [width, height],
                        clear: [0, 0, 0, 0],
                        initial: Some(initial),
                        indirect: false,
                    },
                    textures: &textures,
                    samplers: &samplers,
                })
                .map_err(|error| error.to_string())
        } else {
            let source = xenora_dxil::msl::compile_mesh_pipeline(
                amplification,
                pipeline.mesh(),
                pipeline.pixel(),
            )
            .map_err(|error| error.to_string())?;
            self.gpu
                .render_mesh_rgba8(xenora_metal::MeshDraw {
                    source: &source,
                    entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
                    object_threadgroups: groups,
                    object_threads: amplification.threads,
                    mesh_threads: pipeline.mesh().threads,
                    payload_bytes,
                    extent: [width, height],
                    clear: [0, 0, 0, 0],
                    initial: Some(initial),
                    indirect: false,
                })
                .map_err(|error| error.to_string())
        };
        if result.is_ok() {
            self.mesh_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        result
    }
}

impl ComputeExecutionBackend for NativeD3d12Backend {
    fn execute_compute(
        &self,
        module: &xenora_dxil::dxil::Module,
        groups: [u32; 3],
        bindings: &mut xenora_dxil::interp::Bindings,
        ray_scene: Option<&ComputeRayScene>,
    ) -> Result<ComputeBackendOutcome, String> {
        fn four_slots(values: &[Vec<u32>]) -> [Vec<u32>; 4] {
            std::array::from_fn(|index| values.get(index).cloned().unwrap_or_default())
        }

        if !bindings.resource_heap.is_empty()
            || !bindings.sampler_heap.is_empty()
            || bindings.texture.is_some()
            || bindings.cbv.len() > 1
            || bindings.srv.len() > 4
            || bindings.uav.len() > 4
            || module.threads[1] != 1
            || module.threads[2] != 1
            || module.threads[0] == 0
            || !module.threads[0].is_multiple_of(32)
        {
            return Ok(ComputeBackendOutcome::Unsupported);
        }
        if bindings.raytracing.is_some() && ray_scene.is_none() {
            return Ok(ComputeBackendOutcome::Unsupported);
        }
        let source = match xenora_dxil::msl::compile(module) {
            Ok(source) => source,
            Err(_) => return Ok(ComputeBackendOutcome::Unsupported),
        };
        let dispatch = xenora_ref::guest_compute::Dispatch {
            thread_group_count: groups,
            group_width: module.threads[0],
            cbv: bindings.cbv.first().cloned().unwrap_or_default(),
            srv: four_slots(&bindings.srv),
            uav: four_slots(&bindings.uav),
        };
        let output = if bindings.raytracing.is_some() {
            use xenora_metal::raytracing::{
                BuildOptions, Instance, InstanceOptions, RaytracingContext, TriangleGeometry,
                TriangleIndices,
            };
            let scene_input = ray_scene.expect("checked ray scene");
            let raytracing =
                RaytracingContext::new(&self.gpu).map_err(|error| error.to_string())?;
            let mut bottom_levels = Vec::with_capacity(scene_input.blas.len());
            for blas in &scene_input.blas {
                let mut vertices = Vec::with_capacity(blas.triangles.len() * 36);
                for triangle in &blas.triangles {
                    for point in triangle {
                        for value in point {
                            vertices.extend_from_slice(&value.to_le_bytes());
                        }
                    }
                }
                let indices = (0..blas.triangles.len() as u32 * 3).collect::<Vec<_>>();
                bottom_levels.push(
                    raytracing
                        .build_bottom_level(
                            &TriangleGeometry {
                                vertices: &vertices,
                                vertex_count: blas.triangles.len() * 3,
                                vertex_stride: 12,
                                indices: TriangleIndices::U32(&indices),
                                opaque: blas.opaque,
                            },
                            BuildOptions::default(),
                        )
                        .map_err(|error| error.to_string())?,
                );
            }
            let bottom_refs = bottom_levels.iter().collect::<Vec<_>>();
            let instances = scene_input
                .instances
                .iter()
                .map(|instance| {
                    Ok(Instance {
                        transform: instance.transform,
                        structure_index: instance.structure_index,
                        mask: u8::try_from(instance.mask)
                            .map_err(|_| "instance mask outside u8".to_owned())?,
                        options: InstanceOptions {
                            opaque: scene_input.blas[instance.structure_index as usize].opaque,
                            disable_triangle_culling: false,
                        },
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let scene = raytracing
                .build_top_level(&bottom_refs, &instances)
                .map_err(|error| error.to_string())?;
            self.gpu
                .run_guest_dispatch_raytracing(&source, &dispatch, &scene)
                .map_err(|error| error.to_string())?
        } else {
            self.gpu
                .run_guest_dispatch(&source, &dispatch)
                .map_err(|error| error.to_string())?
        };
        for (slot, words) in output.iter().enumerate() {
            if bindings.uav.len() <= slot {
                bindings.uav.resize(slot + 1, Vec::new());
            }
            bindings.uav[slot] = words.clone();
        }
        self.compute_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(ComputeBackendOutcome::Executed)
    }
}

/// Install the bounded native D3D12 mesh and compute executors for a hosted
/// guest session. This is explicit `--graphics-backend metal` opt-in behavior;
/// unsupported inputs continue to use the CPU-reference implementation.
pub fn install(state: &ServicesState, gpu: Arc<NativeCompute>) -> Arc<NativeD3d12Backend> {
    let backend = Arc::new(NativeD3d12Backend::new(gpu));
    set_mesh_backend(state, backend.clone());
    set_compute_backend(state, backend.clone());
    backend
}
