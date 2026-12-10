// SPDX-License-Identifier: GPL-3.0-or-later
//! Original PE32+ guest connecting 3D compute, deferred MRT rendering,
//! instancing, stencil, queries and DXGI composition.

use std::sync::Arc;
use xenora_loader::graphics::GraphicsBackendId;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/d3d11-game-pipeline/witness.exe");
const SIDE: usize = 128;

#[derive(Clone, Copy, Debug)]
enum Engine {
    Interpreter,
    Dbt,
}

fn services() -> Arc<ServicesState> {
    Arc::new(ServicesState::new(Arc::new(MockClock::new(0))))
}

fn run_guest(
    state: &Arc<ServicesState>,
    bytes: &[u8],
    engine: Engine,
    quantum: usize,
) -> ExitReason {
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let outcome = match engine {
        Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
            bytes,
            layout,
            imports,
            Arc::clone(state),
            20_000_000,
            quantum,
            |_| {},
        ),
        Engine::Dbt => run_synthetic_startup_scheduled(
            bytes,
            layout,
            imports,
            Arc::clone(state),
            20_000_000,
            quantum,
            |_| {},
        ),
    }
    .expect("start original multi-pass guest");
    outcome.execution.exit_reason
}

fn verify(state: Arc<ServicesState>, engine: Engine, quantum: usize, backend: GraphicsBackendId) {
    assert_eq!(
        run_guest(&state, GUEST, engine, quantum),
        ExitReason::ProcessExit(0),
        "guest failure (positive exit code is witness.c line): {engine:?}, q={quantum}"
    );
    assert_eq!(state.exit_status(), Some(0));
    // The guest checks exact 0 and 10,000 tick query values around
    // Sleep(1). The independent clock observation confirms the elapsed ticks.
    assert_eq!(state.clock.performance_count(), 10_000);
    let graphics = state.graphics.lock().unwrap();
    let frames = graphics.dxgi_presented_frames();
    assert_eq!(graphics.dxgi_total_presented_frames(), 1);
    assert_eq!(frames.len(), 1);
    let frame = &frames[0];
    assert_eq!(
        (frame.width, frame.height, frame.backend),
        (SIDE as u32, SIDE as u32, backend)
    );
    assert_eq!(frame.pixels.len(), SIDE * SIDE * 4);
    for (index, actual) in frame.pixels.as_chunks::<4>().0.iter().enumerate() {
        let col = index % SIDE >= SIDE / 2;
        let row = index / SIDE >= SIDE / 2;
        // MRT0 provides green, MRT1 inverted parity in blue, the biased
        // depth-map comparison provides red, and derivatives choose the
        // alternating-alpha BC1 mip for the last channel.
        let expected = [
            !col as u8 * 255,
            row as u8 * 255,
            (col == row) as u8 * 255,
            (index % SIDE / 32).is_multiple_of(2) as u8 * 255,
        ];
        assert_eq!(
            *actual,
            expected,
            "pixel [{},{}]",
            index % SIDE,
            index / SIDE
        );
    }
}

#[test]
fn d3d11_game_pipeline_interpreter() {
    for quantum in [1, 64] {
        verify(
            services(),
            Engine::Interpreter,
            quantum,
            GraphicsBackendId::SoftwareReference,
        );
    }
}

#[test]
fn d3d11_game_pipeline_dbt() {
    for quantum in [1, 64] {
        verify(
            services(),
            Engine::Dbt,
            quantum,
            GraphicsBackendId::SoftwareReference,
        );
    }
}

#[test]
fn invalid_d3d11_game_pipeline_calls_are_refused() {
    const CASES: &[(&str, &[u8])] = &[
        (
            "retired command list",
            include_bytes!("../../../fixtures/pe/d3d11-game-pipeline/retired-list.exe"),
        ),
        (
            "foreign device",
            include_bytes!("../../../fixtures/pe/d3d11-game-pipeline/wrong-device.exe"),
        ),
        (
            "attachment extent mismatch",
            include_bytes!("../../../fixtures/pe/d3d11-game-pipeline/mismatched-attachments.exe"),
        ),
    ];
    for &(name, guest) in CASES {
        for engine in [Engine::Interpreter, Engine::Dbt] {
            for quantum in [1, 64] {
                let state = services();
                assert_eq!(
                    run_guest(&state, guest, engine, quantum),
                    ExitReason::ProcessExit(0x8007_0057),
                    "{name}: {engine:?}, q={quantum}"
                );
                assert_eq!(
                    state.graphics.lock().unwrap().dxgi_total_presented_frames(),
                    0
                );
            }
        }
    }
}

#[cfg(feature = "gpu-tests")]
#[path = "../../cli/src/d3d11_metal_backend.rs"]
mod d3d11_metal_backend;

#[cfg(feature = "gpu-tests")]
#[test]
fn d3d11_game_pipeline_native_metal() {
    use xenora_loader::graphics::{GraphicsError, dxgi::DxgiPresentRequest};
    use xenora_metal::{NativeCompute, presentation::MetalGuestPresenter};
    let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
    eprintln!("D3D11 multi-pass witness on {}", gpu.device_name());
    for engine in [Engine::Interpreter, Engine::Dbt] {
        for quantum in [1, 64] {
            let state = services();
            d3d11_metal_backend::install(&state, Arc::clone(&gpu));
            let presenter =
                MetalGuestPresenter::new(Arc::clone(&gpu)).expect("native Metal presenter");
            state
                .graphics
                .lock()
                .unwrap()
                .set_dxgi_present_backend(move |request| {
                    match request {
                        DxgiPresentRequest::Present(frame) => presenter
                            .present(frame.swapchain, frame.width, frame.height, &frame.pixels)
                            .map(Some),
                        DxgiPresentRequest::Release(chain) => {
                            presenter.release(chain).map(|()| None)
                        }
                    }
                    .map_err(|error| GraphicsError::BackendError(error.to_string()))
                });
            verify(state, engine, quantum, GraphicsBackendId::MetalNative);
        }
    }
}
