// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end Toolhelp32 snapshot and PSAPI witness in the ARM64 DBT at two
//! quanta and in the interpreter.
//!
//! `fixtures/pe/psapi-toolhelp32/build.sh` builds the freestanding guest and
//! its auxiliary DLL with the native ARM64 Clang and LLD. The guest creates a
//! live suspended worker, a private heap with blocks, a file-backed view, a
//! loaded DLL and private pages, then checks every enumeration and failure
//! path from inside the guest, exiting with the failing contract's own code.
//! Its expectations come from the public Microsoft Learn contracts for
//! `tlhelp32.h` and `psapi.h`, not from a run.

use std::sync::Arc;
use xenora_loader::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::module_store::ProvisionedModuleStore;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};

const IMAGE: &[u8] = include_bytes!("../../../fixtures/pe/psapi-toolhelp32/psapi-toolhelp32.exe");
const AUXILIARY: &[u8] = include_bytes!("../../../fixtures/pe/psapi-toolhelp32/xenora_tpaux.dll");
const BUDGET: usize = 20_000_000;

fn layout() -> StartupLayout {
    StartupLayout {
        image_base: 0x2_7000_0000,
        stack_top: 0x2_1001_0000,
        tls_base: 0x3_2000_0000,
    }
}

fn state_with_modules() -> (Arc<ServicesState>, ImportRegistry) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    state
        .set_program_arguments(&["psapi-toolhelp32.exe"])
        .unwrap();
    state.set_spawn_image("psapi-toolhelp32.exe", IMAGE);
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    let mut store = ProvisionedModuleStore::new();
    store
        .insert("xenora_tpaux.dll", AUXILIARY, &registry)
        .expect("provisioned auxiliary DLL");
    state.set_provisioned_modules(store);
    (state, registry)
}

#[test]
fn psapi_and_toolhelp32_agree_in_the_dbt_quantum_64() {
    let (state, registry) = state_with_modules();
    let result = run_synthetic_startup_scheduled(
        IMAGE,
        layout(),
        registry,
        Arc::clone(&state),
        BUDGET,
        64,
        |_| {},
    )
    .unwrap_or_else(|error| panic!("psapi-toolhelp32 quantum 64: {error}"));
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn psapi_and_toolhelp32_agree_in_the_dbt_quantum_1() {
    let (state, registry) = state_with_modules();
    let result = run_synthetic_startup_scheduled(
        IMAGE,
        layout(),
        registry,
        Arc::clone(&state),
        BUDGET,
        1,
        |_| {},
    )
    .unwrap_or_else(|error| panic!("psapi-toolhelp32 quantum 1: {error}"));
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn psapi_and_toolhelp32_agree_in_the_interpreter() {
    let (state, registry) = state_with_modules();
    let result = run_synthetic_startup_interpreted_scheduled(
        IMAGE,
        layout(),
        registry,
        Arc::clone(&state),
        BUDGET,
        64,
        |_| {},
    )
    .unwrap_or_else(|error| panic!("psapi-toolhelp32 interpreter: {error}"));
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}
