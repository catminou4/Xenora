// SPDX-License-Identifier: GPL-3.0-or-later

//! Original Win64 shader-reflection witness on both guest CPU engines.

use std::sync::Arc;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/d3dcompiler-dxbc/witness.exe");

#[test]
fn original_dxbc_guest_on_both_engines() {
    for interpreted in [false, true] {
        for quantum in [1, 64] {
            let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
            let mut imports = ImportRegistry::new();
            register_standard_services(&mut imports, Arc::clone(&state));
            let layout = StartupLayout {
                image_base: 0x1_4000_0000,
                stack_top: 0x2_0001_0000,
                tls_base: 0x3_0000_0000,
            };
            let run = if interpreted {
                run_synthetic_startup_interpreted_scheduled
            } else {
                run_synthetic_startup_scheduled
            };
            let result = run(
                GUEST,
                layout,
                imports,
                Arc::clone(&state),
                4_000_000,
                quantum,
                |_| {},
            )
            .unwrap_or_else(|e| panic!("interpreter={interpreted}, quantum={quantum}: {e:#}"));
            assert_eq!(
                (result.execution.exit_reason, state.exit_status()),
                (ExitReason::ProcessExit(0), Some(0)),
                "interpreter={interpreted}, quantum={quantum}. See witness check codes."
            );
            assert_eq!(result.dbt_metrics.native_bytes_emitted == 0, interpreted);
        }
    }
}
