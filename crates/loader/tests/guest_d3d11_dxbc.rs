// SPDX-License-Identifier: GPL-3.0-or-later
//! Original PE32+ witness for the guest D3D11 resource and shader runtime.

use std::sync::Arc;
use xenora_loader::graphics::GraphicsBackendId;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/d3d11-dxbc/witness.exe");

#[derive(Clone, Copy)]
enum Engine {
    Interpreter,
    Dbt,
}

fn services() -> Arc<ServicesState> {
    Arc::new(ServicesState::new(Arc::new(MockClock::new(0))))
}

fn verify(state: Arc<ServicesState>, engine: Engine, quantum: usize, backend: GraphicsBackendId) {
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let outcome = match engine {
        Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            quantum,
            |_| {},
        ),
        Engine::Dbt => run_synthetic_startup_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            quantum,
            |_| {},
        ),
    }
    .expect("start D3D11 guest");
    assert_eq!(outcome.execution.exit_reason, ExitReason::ProcessExit(0));
    assert_eq!(state.exit_status(), Some(0));
    assert_eq!(xenora_loader::services::d3d11::binding_conflicts(&state), 1);
    let graphics = state.graphics.lock().unwrap();
    let frames = graphics.dxgi_presented_frames();
    assert_eq!(graphics.dxgi_total_presented_frames(), 2);
    assert_eq!(frames.len(), 2);
    for (frame_index, frame) in frames.iter().enumerate() {
        assert_eq!((frame.width, frame.height, frame.backend), (8, 8, backend));
        assert_eq!(frame.pixels.len(), 8 * 8 * 4);
        // Oversized triangle covers the viewport. PS discards u<0.5;
        // green (top-right texel), white (bottom-right texel) survive. The
        // later red triangle is behind the first and fails depth testing.
        for (index, pixel) in frame.pixels.as_chunks::<4>().0.iter().enumerate() {
            let expected = if index % 8 < 4 {
                [17, 33, 65, 255]
            } else if frame_index == 1 {
                [255, 0, 0, 255]
            } else if index / 8 < 4 {
                [0, 255, 0, 255]
            } else {
                [255, 255, 255, 255]
            };
            assert_eq!(
                *pixel,
                expected,
                "frame {frame_index} pixel [{},{}]",
                index % 8,
                index / 8
            );
        }
    }
}

#[test]
fn d3d11_dxbc_interpreter() {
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
fn d3d11_dxbc_dbt() {
    for quantum in [1, 64] {
        verify(
            services(),
            Engine::Dbt,
            quantum,
            GraphicsBackendId::SoftwareReference,
        );
    }
}

#[cfg(feature = "gpu-tests")]
#[path = "../../cli/src/d3d11_metal_backend.rs"]
mod d3d11_metal_backend;

#[cfg(feature = "gpu-tests")]
#[test]
fn d3d11_dxbc_native_metal() {
    use xenora_loader::graphics::{GraphicsError, dxgi::DxgiPresentRequest};
    use xenora_metal::{NativeCompute, presentation::MetalGuestPresenter};
    let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
    eprintln!("D3D11 DXBC witness on {}", gpu.device_name());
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
