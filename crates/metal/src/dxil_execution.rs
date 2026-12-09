// SPDX-License-Identifier: GPL-3.0-or-later

//! Production native execution engines for the bounded DXIL mesh, bindless
//! and compute research profiles.
//!
//! These engines are the single implementation of native DXIL execution used
//! by the production runtime and by the gpu-tests verification harness alike.
//! They never silently substitute CPU execution: a workload outside the
//! bounded native profile is reported as classified-unsupported so the caller
//! can record explicit evidence before choosing the CPU reference, and a
//! native execution failure remains a hard error.

use xenora_dxil::dxil::Module;
use xenora_dxil::interp::Bindings;

use crate::raytracing::{
    BuildOptions, Instance, InstanceOptions, RaytracingContext, TriangleGeometry, TriangleIndices,
};
use crate::{
    BindlessMeshDraw, BindlessTexture2D, MeshDraw, MetalError, MetalSampler, NativeCompute,
};

/// Classified reason a DXIL compute dispatch is outside the bounded native
/// execution profile. The CPU reference remains the semantic oracle for these
/// shapes; the reason exists so callers can record explicit evidence instead
/// of silently falling back.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComputeUnsupported {
    /// SM 6.6 descriptor heaps are bound; native heap compute is outside the
    /// admitted profile.
    ResourceHeapBound,
    /// A legacy direct texture binding is present.
    TextureBinding,
    /// More than one constant buffer is bound.
    CbvCount,
    /// More than four SRV or four UAV slots are bound.
    BufferSlotCount,
    /// Threadgroup shape is not one-dimensional or not a nonzero multiple of
    /// the wave width.
    ThreadShape,
    /// The shader consumes raytracing but no triangle scene input was
    /// supplied.
    MissingRayScene,
    /// The DXIL module is outside the admitted MSL lowering profile.
    MslLowering,
}

/// Outcome of a native compute execution attempt.
#[derive(Debug)]
pub enum ComputeExecution {
    /// Native execution completed; these are the four UAV output slots.
    Executed([Vec<u32>; 4]),
    /// The workload is outside the bounded native profile for a classified
    /// reason; nothing executed natively.
    Unsupported(ComputeUnsupported),
}

/// Triangle scene input for native raytracing compute execution, decoded from
/// the caller's acceleration-structure state. This is a neutral host
/// contract; it is not a DXR or Xbox layout.
pub struct RaySceneInput<'a> {
    /// Bottom-level triangle geometry: vertex triples and the opaque flag of
    /// each BLAS, in BLAS order.
    pub blas: &'a [(Vec<[[f32; 3]; 3]>, bool)],
    /// Top-level instances as (transform, structure index, mask).
    pub instances: &'a [RayInstanceInput],
}

/// One neutral top-level instance description.
#[derive(Clone, Copy, Debug)]
pub struct RayInstanceInput {
    pub transform: [[f32; 4]; 3],
    pub structure_index: u32,
    pub mask: u32,
}

/// Owned RGBA8 texture input for the bounded bindless mesh fragment profile.
pub struct BindlessHeapInput<'a> {
    /// Contiguous RGBA8 texture2D entries as (width, height, texels).
    pub textures: &'a [(usize, usize, Vec<u8>)],
    /// Number of nearest/clamp sampler entries in the heap.
    pub sampler_count: usize,
}

impl NativeCompute {
    /// Execute one bounded DXIL amplification/mesh/pixel pipeline natively,
    /// rendering into an RGBA8 target whose initial contents are supplied.
    ///
    /// # Errors
    ///
    /// Returns an error when validation or native execution fails. There is no
    /// unsupported-profile fallback in this engine: mesh admission is decided
    /// by the caller, and failure here is a hard native failure.
    #[allow(clippy::too_many_arguments)]
    pub fn render_dxil_mesh_pipeline(
        &self,
        amplification: Option<&Module>,
        mesh: &Module,
        pixel: &Module,
        groups: [u32; 3],
        width: usize,
        height: usize,
        initial: &[u8],
        heaps: Option<&BindlessHeapInput<'_>>,
    ) -> Result<Vec<u8>, MetalError> {
        let amplification = amplification
            .ok_or_else(|| MetalError::new("mesh pipeline", "missing amplification"))?;
        let payload_bytes = mesh
            .mesh
            .as_ref()
            .ok_or_else(|| MetalError::new("mesh pipeline", "missing mesh state"))?
            .payload_bytes as usize;
        if let Some(heaps) = heaps {
            let source = xenora_dxil::msl::compile_mesh_pipeline_bindless(
                amplification,
                mesh,
                pixel,
                heaps.textures.len() as u32,
                heaps.sampler_count as u32,
            )
            .map_err(|error| MetalError::new("mesh bindless MSL lowering", error.to_string()))?;
            let sampler =
                MetalSampler::new(self.device(), xenora_texture::SamplerDesc::nearest_clamp())
                    .map_err(|error| MetalError::new("mesh bindless sampler", error.to_string()))?;
            let textures = heaps
                .textures
                .iter()
                .map(|(width, height, rgba8)| BindlessTexture2D {
                    width: *width,
                    height: *height,
                    rgba8,
                })
                .collect::<Vec<_>>();
            let samplers = vec![&sampler; heaps.sampler_count];
            self.render_bindless_mesh_rgba8(BindlessMeshDraw {
                draw: MeshDraw {
                    source: &source,
                    entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
                    object_threadgroups: groups,
                    object_threads: amplification.threads,
                    mesh_threads: mesh.threads,
                    payload_bytes,
                    extent: [width, height],
                    clear: [0, 0, 0, 0],
                    initial: Some(initial),
                    indirect: false,
                },
                textures: &textures,
                samplers: &samplers,
            })
        } else {
            let source = xenora_dxil::msl::compile_mesh_pipeline(amplification, mesh, pixel)
                .map_err(|error| MetalError::new("mesh MSL lowering", error.to_string()))?;
            self.render_mesh_rgba8(MeshDraw {
                source: &source,
                entries: ["dxil_object", "dxil_mesh", "dxil_mesh_fragment"],
                object_threadgroups: groups,
                object_threads: amplification.threads,
                mesh_threads: mesh.threads,
                payload_bytes,
                extent: [width, height],
                clear: [0, 0, 0, 0],
                initial: Some(initial),
                indirect: false,
            })
        }
    }

    /// Execute one bounded one-dimensional DXIL compute dispatch natively.
    ///
    /// The CPU reference remains the semantic oracle; when the workload is
    /// outside the bounded native profile this returns
    /// [`ComputeExecution::Unsupported`] with the classified reason and does
    /// not execute anything natively. Native execution failures are errors.
    ///
    /// # Errors
    ///
    /// Returns an error when native execution itself fails.
    pub fn execute_dxil_compute(
        &self,
        module: &Module,
        groups: [u32; 3],
        bindings: &Bindings,
        ray_scene: Option<&RaySceneInput<'_>>,
    ) -> Result<ComputeExecution, MetalError> {
        fn four_slots(values: &[Vec<u32>]) -> [Vec<u32>; 4] {
            std::array::from_fn(|index| values.get(index).cloned().unwrap_or_default())
        }

        let unsupported = |reason| Ok(ComputeExecution::Unsupported(reason));
        if !bindings.resource_heap.is_empty() {
            return unsupported(ComputeUnsupported::ResourceHeapBound);
        }
        if !bindings.sampler_heap.is_empty() {
            return unsupported(ComputeUnsupported::ResourceHeapBound);
        }
        if bindings.texture.is_some() {
            return unsupported(ComputeUnsupported::TextureBinding);
        }
        if bindings.cbv.len() > 1 || bindings.srv.len() > 4 || bindings.uav.len() > 4 {
            return unsupported(ComputeUnsupported::BufferSlotCount);
        }
        if module.threads[1] != 1
            || module.threads[2] != 1
            || module.threads[0] == 0
            || !module.threads[0].is_multiple_of(32)
        {
            return unsupported(ComputeUnsupported::ThreadShape);
        }
        if bindings.raytracing.is_some() && ray_scene.is_none() {
            return unsupported(ComputeUnsupported::MissingRayScene);
        }
        let source = match xenora_dxil::msl::compile(module) {
            Ok(source) => source,
            Err(_) => return unsupported(ComputeUnsupported::MslLowering),
        };
        let dispatch = xenora_ref::guest_compute::Dispatch {
            thread_group_count: groups,
            group_width: module.threads[0],
            cbv: bindings.cbv.first().cloned().unwrap_or_default(),
            srv: four_slots(&bindings.srv),
            uav: four_slots(&bindings.uav),
        };
        let output = if bindings.raytracing.is_some() {
            let scene_input = ray_scene.expect("ray scene presence checked above");
            let raytracing = RaytracingContext::new(self)
                .map_err(|error| MetalError::new("raytracing context", error.to_string()))?;
            let mut bottom_levels = Vec::with_capacity(scene_input.blas.len());
            for (triangles, opaque) in scene_input.blas {
                let mut vertices = Vec::with_capacity(triangles.len() * 36);
                for triangle in triangles {
                    for point in triangle {
                        for value in point {
                            vertices.extend_from_slice(&value.to_le_bytes());
                        }
                    }
                }
                let indices = (0..triangles.len() as u32 * 3).collect::<Vec<_>>();
                bottom_levels.push(
                    raytracing
                        .build_bottom_level(
                            &TriangleGeometry {
                                vertices: &vertices,
                                vertex_count: triangles.len() * 3,
                                vertex_stride: 12,
                                indices: TriangleIndices::U32(&indices),
                                opaque: *opaque,
                            },
                            BuildOptions::default(),
                        )
                        .map_err(|error| {
                            MetalError::new("raytracing BLAS build", error.to_string())
                        })?,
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
                            opaque: scene_input.blas[instance.structure_index as usize].1,
                            disable_triangle_culling: false,
                        },
                    })
                })
                .collect::<Result<Vec<_>, String>>()
                .map_err(|error| MetalError::new("raytracing instances", error))?;
            let scene = raytracing
                .build_top_level(&bottom_refs, &instances)
                .map_err(|error| MetalError::new("raytracing TLAS build", error.to_string()))?;
            self.run_guest_dispatch_raytracing(&source, &dispatch, &scene)
                .map_err(|error| {
                    MetalError::new("native raytracing compute dispatch", error.to_string())
                })?
        } else {
            self.run_guest_dispatch(&source, &dispatch)
                .map_err(|error| MetalError::new("native compute dispatch", error.to_string()))?
        };
        Ok(ComputeExecution::Executed(output))
    }
}
