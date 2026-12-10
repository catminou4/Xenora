// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end mailslot datagram and transactional named-pipe fixture coverage
//! in the interpreter, cooperative DBT and opt-in parallel scheduler.

use std::sync::Arc;
use xenora_loader::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
    run_synthetic_startup_scheduled_parallel,
};

const IMAGE: &[u8] =
    include_bytes!("../../../fixtures/pe/mailslot-transact-pipe/mailslot_transact_pipe.exe");
const BUDGET: usize = 5_000_000;

fn layout() -> StartupLayout {
    StartupLayout {
        image_base: 0x2_6000_0000,
        stack_top: 0x2_1001_0000,
        tls_base: 0x3_1000_0000,
    }
}

fn state_and_registry() -> (Arc<ServicesState>, ImportRegistry) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    (state, registry)
}

fn run_dbt(quantum: usize) {
    let (state, registry) = state_and_registry();
    let result = run_synthetic_startup_scheduled(
        IMAGE,
        layout(),
        registry,
        Arc::clone(&state),
        BUDGET,
        quantum,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn mailslot_transact_pipe_torture_run_in_the_dbt_quantum_1() {
    run_dbt(1);
}

#[test]
fn mailslot_transact_pipe_torture_run_in_the_dbt_quantum_64() {
    run_dbt(64);
}

#[test]
fn mailslot_transact_pipe_torture_run_in_the_interpreter() {
    let (state, registry) = state_and_registry();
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
fn mailslot_transact_pipe_torture_run_with_four_parallel_workers() {
    let (state, registry) = state_and_registry();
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
