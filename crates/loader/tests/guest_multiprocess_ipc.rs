// SPDX-License-Identifier: GPL-3.0-or-later

//! Original PE32+ parent/child witness. A failed expectation returns the
//! corresponding source line in fixtures/pe/multiprocess-ipc/entry.c.

use std::sync::Arc;
use xenora_loader::cpu::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};

const IMAGE: &[u8] = include_bytes!("../../../fixtures/pe/multiprocess-ipc/multiprocess-ipc.exe");
const LAYOUT: StartupLayout = StartupLayout {
    image_base: 0x2_5000_0000,
    stack_top: 0x2_0001_0000,
    tls_base: 0x3_0000_0000,
};

#[test]
fn parent_child_ipc_and_job_lifetime_on_both_engines() {
    for interpreted in [false, true] {
        for quantum in [1, 64] {
            let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
            state
                .set_program_arguments(&["multiprocess-ipc.exe", "parent"])
                .unwrap();
            state.set_spawn_image("multiprocess-ipc.exe", IMAGE);
            let mut registry = ImportRegistry::new();
            register_standard_services(&mut registry, Arc::clone(&state));
            let result = if interpreted {
                run_synthetic_startup_interpreted_scheduled(
                    IMAGE,
                    LAYOUT,
                    registry,
                    Arc::clone(&state),
                    2_000_000,
                    quantum,
                    |_| {},
                )
            } else {
                run_synthetic_startup_scheduled(
                    IMAGE,
                    LAYOUT,
                    registry,
                    Arc::clone(&state),
                    2_000_000,
                    quantum,
                    |_| {},
                )
            }
            .unwrap();
            assert_eq!(
                result.execution.exit_reason,
                ExitReason::ProcessExit(0),
                "interpreted={interpreted}, quantum={quantum}",
            );
            assert_eq!(state.open_handle_count(), 0);
        }
    }
}
