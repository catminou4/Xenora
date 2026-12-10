// SPDX-License-Identifier: GPL-3.0-or-later

//! Original Win64 procedure descriptors, callback allocators and SEH scopes
//! drive the production registry under both guest execution engines.

use std::sync::Arc;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const WITNESS: &[u8] = include_bytes!("../../../fixtures/pe/rpcrt4-ndr/witness.exe");

fn run(interpreted: bool, quantum: usize) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_5000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let result = if interpreted {
        run_synthetic_startup_interpreted_scheduled(
            WITNESS,
            layout,
            imports,
            Arc::clone(&state),
            5_000_000,
            quantum,
            |_| {},
        )
    } else {
        run_synthetic_startup_scheduled(
            WITNESS,
            layout,
            imports,
            Arc::clone(&state),
            5_000_000,
            quantum,
            |_| {},
        )
    }
    .expect("boot original RPC and MES PE32+");
    assert_eq!(
        result.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "RPC witness assertion number (see pickling.h/procedure_pickling.h/invocation.h), interpreted={interpreted} quantum={quantum}; RIP={:#x}",
        result.execution.final_state.rip
    );
    assert_eq!(state.exit_status(), Some(0));
    if !interpreted {
        assert!(result.dbt_metrics.dbt_dispatches > 0);
    }
}

#[test]
fn guest_rpcrt4_ndr_interpreter() {
    for quantum in [1, 64] {
        run(true, quantum);
    }
}

#[test]
fn guest_rpcrt4_ndr_dbt() {
    for quantum in [1, 64] {
        run(false, quantum);
    }
}
