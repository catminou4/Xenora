// SPDX-License-Identifier: GPL-3.0-or-later
//! Original PE32+ witness for the desktop d3d12.dll runtime slice: a compute
//! pass generates the indirect command count and DispatchMesh arguments, then
//! ExecuteIndirect rasterizes the bounded DXIL mesh pipeline. The same guest
//! is executed on the interpreter and the ARM64 DBT at scheduling quanta 1/64.

use std::sync::Arc;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/d3d12-mesh-indirect/witness.exe");

#[derive(Clone, Copy)]
enum Engine {
    Interpreter,
    Dbt,
}

fn verify(engine: Engine, quantum: usize) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let outcome = match engine {
        Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            quantum,
            |_| {},
        ),
        Engine::Dbt => run_synthetic_startup_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            quantum,
            |_| {},
        ),
    }
    .expect("start D3D12 mesh-indirect guest");
    assert_eq!(
        outcome.execution.exit_reason,
        ExitReason::ProcessExit(66),
        "witness must reach its final verification (line-numbered exits otherwise)"
    );
    assert_eq!(state.exit_status(), Some(66));
}

#[test]
fn d3d12_mesh_indirect_interpreter() {
    for quantum in [1, 64] {
        verify(Engine::Interpreter, quantum);
    }
}

#[test]
fn d3d12_mesh_indirect_dbt() {
    for quantum in [1, 64] {
        verify(Engine::Dbt, quantum);
    }
}

#[cfg(feature = "gpu-tests")]
#[allow(dead_code)]
#[path = "../../cli/src/d3d12_metal_backend.rs"]
mod d3d12_metal_backend;

#[cfg(feature = "gpu-tests")]
fn verify_native(engine: Engine) {
    use xenora_metal::NativeCompute;

    let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
    eprintln!("D3D12 mesh-indirect witness on {}", gpu.device_name());
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let backend = d3d12_metal_backend::install(&state, gpu);
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let outcome = match engine {
        Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            64,
            |_| {},
        ),
        Engine::Dbt => run_synthetic_startup_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            64,
            |_| {},
        ),
    }
    .expect("start natively accelerated D3D12 mesh-indirect guest");
    assert_eq!(outcome.execution.exit_reason, ExitReason::ProcessExit(66));
    assert_eq!(state.exit_status(), Some(66));
    assert_eq!(backend.compute_calls(), 4);
    assert_eq!(backend.mesh_calls(), 2);
}

#[cfg(feature = "gpu-tests")]
#[test]
fn d3d12_mesh_indirect_native_metal() {
    verify_native(Engine::Interpreter);
    verify_native(Engine::Dbt);
}
