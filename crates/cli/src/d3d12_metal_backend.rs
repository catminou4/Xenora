// SPDX-License-Identifier: GPL-3.0-or-later

//! Production native Metal backends for the D3D12 service's bounded DXIL mesh
//! and compute profiles. These adapters delegate to the single execution
//! engine implementation in `xenora-metal`; no separate test-only
//! implementation exists.

use std::error::Error;
use std::sync::Arc;

use xenora_loader::ServicesState;
use xenora_loader::services::d3d12::{
    ComputeBackendOutcome, ComputeExecutionBackend, MeshExecutionBackend, install_compute_backend,
    install_mesh_backend,
};
use xenora_metal::NativeCompute;
use xenora_metal::dxil_execution::{
    BindlessHeapInput, ComputeExecution, RayInstanceInput, RaySceneInput,
};

struct MetalMeshBackend {
    gpu: Arc<NativeCompute>,
}

impl MeshExecutionBackend for MetalMeshBackend {
    fn render_mesh(
        &self,
        pipeline: &xenora_loader::services::d3d12::MeshPipeline,
        groups: [u32; 3],
        width: usize,
        height: usize,
        initial: &[u8],
        heaps: Option<&xenora_loader::services::d3d12::MeshHeapResources>,
    ) -> Result<Vec<u8>, String> {
        let heap_input;
        let heaps = match heaps {
            Some(heaps) => {
                heap_input = BindlessHeapInput {
                    textures: &heaps.textures,
                    sampler_count: heaps.sampler_count,
                };
                Some(&heap_input)
            }
            None => None,
        };
        self.gpu
            .render_dxil_mesh_pipeline(
                pipeline.amplification.as_ref(),
                &pipeline.mesh,
                &pipeline.pixel,
                groups,
                width,
                height,
                initial,
                heaps,
            )
            .map_err(|error| error.to_string())
    }
}

struct MetalComputeBackend {
    gpu: Arc<NativeCompute>,
}

impl ComputeExecutionBackend for MetalComputeBackend {
    fn execute_compute(
        &self,
        module: &xenora_dxil::dxil::Module,
        groups: [u32; 3],
        bindings: &mut xenora_dxil::interp::Bindings,
        ray_scene: Option<&xenora_loader::services::d3d12::ComputeRayScene>,
    ) -> Result<ComputeBackendOutcome, String> {
        let instance_list = ray_scene.map(|scene| {
            scene
                .instances
                .iter()
                .map(|instance| RayInstanceInput {
                    transform: instance.transform,
                    structure_index: instance.structure_index,
                    mask: instance.mask,
                })
                .collect::<Vec<_>>()
        });
        let scene_input = ray_scene
            .zip(instance_list.as_ref())
            .map(|(scene, instances)| RaySceneInput {
                blas: &scene.blas,
                instances,
            });
        let execution = self
            .gpu
            .execute_dxil_compute(module, groups, bindings, scene_input.as_ref())
            .map_err(|error| error.to_string())?;
        match execution {
            ComputeExecution::Executed(output) => {
                for (slot, words) in output.iter().enumerate() {
                    if bindings.uav.len() <= slot {
                        bindings.uav.resize(slot + 1, Vec::new());
                    }
                    bindings.uav[slot] = words.clone();
                }
                Ok(ComputeBackendOutcome::Executed)
            }
            ComputeExecution::Unsupported(_) => Ok(ComputeBackendOutcome::Unsupported),
        }
    }
}

/// Install the production native D3D12 execution backends. The device
/// capability profile is probed once and reported in the evidence string;
/// installation never silently skips a backend, and execution shapes outside
/// the native profile degrade to classified CPU-reference fallback inside the
/// service rather than reporting false native success.
pub fn install(state: &ServicesState, gpu: Arc<NativeCompute>) -> Result<String, Box<dyn Error>> {
    let evidence = gpu.capability_profile().evidence_line();
    install_mesh_backend(
        state,
        Arc::new(MetalMeshBackend {
            gpu: Arc::clone(&gpu),
        }),
    );
    install_compute_backend(state, Arc::new(MetalComputeBackend { gpu }));
    Ok(format!(
        "d3d12 native execution backends installed; {evidence}"
    ))
}
