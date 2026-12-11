// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end Win32 threadpool environment, cleanup-group, instance-finalizer
//! and cooperative-scheduling fixture coverage in the native DBT and interpreter.

use std::sync::Arc;
use xenora_loader::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::module_store::ProvisionedModuleStore;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
    run_synthetic_startup_scheduled_parallel,
};

const IMAGE: &[u8] = include_bytes!("../../../fixtures/pe/threadpool-full/threadpool_full.exe");
const UNLOAD: &[u8] = include_bytes!("../../../fixtures/pe/threadpool-full/xenora_tpunload.dll");
const BUDGET: usize = 5_000_000;

fn layout() -> StartupLayout {
    StartupLayout {
        image_base: 0x2_6000_0000,
        stack_top: 0x2_1001_0000,
        tls_base: 0x3_1000_0000,
    }
}

fn registry(state: &Arc<ServicesState>) -> ImportRegistry {
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(state));
    registry
}

fn state_with_modules() -> (Arc<ServicesState>, ImportRegistry) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let registry = registry(&state);
    let mut store = ProvisionedModuleStore::new();
    store
        .insert("xenora_tpunload.dll", UNLOAD, &registry)
        .unwrap();
    state.set_provisioned_modules(store);
    (state, registry)
}

#[test]
fn threadpool_environment_finalizers_and_cleanup_run_in_the_dbt_quantum_64() {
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
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn threadpool_environment_finalizers_and_cleanup_run_in_the_dbt_quantum_1() {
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
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn threadpool_environment_finalizers_and_cleanup_run_in_the_interpreter() {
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
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn threadpool_environment_finalizers_and_cleanup_run_with_four_parallel_workers() {
    let (state, registry) = state_with_modules();
    let result = run_synthetic_startup_scheduled_parallel(
        IMAGE,
        layout(),
        registry,
        Arc::clone(&state),
        BUDGET,
        64,
        4,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}
