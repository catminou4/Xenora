// SPDX-License-Identifier: GPL-3.0-or-later
//! Original PE32+ witness for DirectStorage Zstandard streaming into live
//! D3D12 COM resources. It runs the same guest on the ARM64 DBT and x86-64
//! interpreter at quanta 1 and 64.

use std::sync::Arc;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/dstorage-zstd-d3d12/witness.exe");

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
    .expect("start DirectStorage Zstd/D3D12 guest");
    assert_eq!(
        outcome.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "witness exits with its source line on failure"
    );
    assert_eq!(state.exit_status(), Some(0));
}

#[test]
fn dstorage_zstd_d3d12_interpreter() {
    for quantum in [1, 64] {
        verify(Engine::Interpreter, quantum);
    }
}

#[test]
fn dstorage_zstd_d3d12_dbt() {
    for quantum in [1, 64] {
        verify(Engine::Dbt, quantum);
    }
}
