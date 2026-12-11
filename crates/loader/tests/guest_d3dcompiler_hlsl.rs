// SPDX-License-Identifier: GPL-3.0-or-later

//! Original Win64 live-HLSL compilation witness on both guest CPU engines.

use std::sync::Arc;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/d3dcompiler-hlsl/witness.exe");

const FILE_SHADER: &str = r#"#include "common.hlsli"
RWStructuredBuffer<uint> Output : register(u0);
[numthreads(1,1,1)]
void main(uint3 tid : SV_DispatchThreadID) {
    Output[0] = FILE_VALUE;
}
"#;
const FILE_INCLUDE: &str = "#define FILE_VALUE 9\n";

fn services() -> Arc<ServicesState> {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    state.install_drive_file("shaders\\file.hlsl", FILE_SHADER.as_bytes());
    state.install_drive_file("shaders\\common.hlsli", FILE_INCLUDE.as_bytes());
    state
}

fn verify(state: Arc<ServicesState>, interpreted: bool, quantum: usize) {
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
        8_000_000,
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

#[test]
fn original_hlsl_guest_on_both_engines() {
    for interpreted in [false, true] {
        for quantum in [1, 64] {
            verify(services(), interpreted, quantum);
        }
    }
}

#[cfg(feature = "gpu-tests")]
#[path = "../../cli/src/d3d11_metal_backend.rs"]
mod d3d11_metal_backend;

#[cfg(feature = "gpu-tests")]
#[test]
fn original_hlsl_guest_on_native_metal() {
    use xenora_metal::NativeCompute;
    let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
    eprintln!("live HLSL D3D11 witness on {}", gpu.device_name());
    for interpreted in [false, true] {
        for quantum in [1, 64] {
            let state = services();
            d3d11_metal_backend::install(&state, Arc::clone(&gpu));
            verify(state, interpreted, quantum);
        }
    }
}
