// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end proof that guest thread affinity constrains native parallel
//! worker placement and that current-processor queries observe that placement.

use std::sync::Arc;
use xenora_loader::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{StartupLayout, run_synthetic_startup_scheduled_parallel};

const IMAGE: &[u8] = include_bytes!("../../../fixtures/pe/smp-affinity/smp_affinity.exe");
const BUDGET: usize = 5_000_000;

#[test]
fn affinity_pins_guest_threads_to_their_parallel_workers() {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    let result = run_synthetic_startup_scheduled_parallel(
        IMAGE,
        StartupLayout {
            image_base: 0x2_7000_0000,
            stack_top: 0x2_2001_0000,
            tls_base: 0x3_2000_0000,
        },
        registry,
        state,
        BUDGET,
        64,
        4,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.execution.exit_reason, ExitReason::ProcessExit(0));
}
