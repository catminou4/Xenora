// SPDX-License-Identifier: GPL-3.0-or-later

//! Compiled Win32 vectored exception and PAGE_GUARD coverage in both CPU engines.

use std::sync::Arc;
use xenora_loader::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled,
    run_synthetic_startup_scheduled_parallel, run_synthetic_startup_scheduled_with_linking,
};

const IMAGE: &[u8] = include_bytes!("../../../fixtures/pe/veh-pageguard/veh_pageguard.exe");
const INVALID_RIP_IMAGE: &[u8] =
    include_bytes!("../../../fixtures/pe/veh-pageguard/veh_invalid_rip.exe");
const BUDGET: usize = 4_000_000;

fn layout() -> StartupLayout {
    StartupLayout {
        image_base: 0x2_5000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    }
}

fn registry(state: &Arc<ServicesState>) -> ImportRegistry {
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(state));
    registry
}

fn run_dbt(quantum: usize, linking: bool) {
    let clock = Arc::new(MockClock::new(0));
    let state = Arc::new(ServicesState::new(clock));
    let result = run_synthetic_startup_scheduled_with_linking(
        IMAGE,
        layout(),
        registry(&state),
        Arc::clone(&state),
        BUDGET,
        quantum,
        linking,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn veh_and_page_guard_witness_runs_in_the_dbt_quantum_64() {
    for linking in [false, true] {
        run_dbt(64, linking);
    }
}

#[test]
fn veh_and_page_guard_witness_runs_in_the_dbt_quantum_1() {
    for linking in [false, true] {
        run_dbt(1, linking);
    }
}

#[test]
fn veh_and_page_guard_witness_runs_with_two_parallel_workers() {
    let clock = Arc::new(MockClock::new(0));
    let state = Arc::new(ServicesState::new(clock));
    let result = run_synthetic_startup_scheduled_parallel(
        IMAGE,
        layout(),
        registry(&state),
        Arc::clone(&state),
        BUDGET,
        64,
        2,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

#[test]
fn veh_and_page_guard_witness_runs_in_the_interpreter() {
    let clock = Arc::new(MockClock::new(0));
    let state = Arc::new(ServicesState::new(clock));
    let result = run_synthetic_startup_interpreted_scheduled(
        IMAGE,
        layout(),
        registry(&state),
        Arc::clone(&state),
        BUDGET,
        64,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}

fn invalid_rip_result(interpreter: bool) -> ExitReason {
    let clock = Arc::new(MockClock::new(0));
    let state = Arc::new(ServicesState::new(clock));
    let result = if interpreter {
        run_synthetic_startup_interpreted_scheduled(
            INVALID_RIP_IMAGE,
            layout(),
            registry(&state),
            Arc::clone(&state),
            BUDGET,
            64,
            |_| {},
        )
    } else {
        run_synthetic_startup_scheduled_with_linking(
            INVALID_RIP_IMAGE,
            layout(),
            registry(&state),
            Arc::clone(&state),
            BUDGET,
            64,
            true,
            |_| {},
        )
    }
    .unwrap();
    result.execution.exit_reason
}

#[test]
fn a_vectored_handler_cannot_resume_at_an_unfetchable_rip_in_the_dbt() {
    assert_eq!(invalid_rip_result(false), ExitReason::InvalidUnwind);
}

#[test]
fn a_vectored_handler_cannot_resume_at_an_unfetchable_rip_in_the_interpreter() {
    assert_eq!(invalid_rip_result(true), ExitReason::InvalidUnwind);
}
