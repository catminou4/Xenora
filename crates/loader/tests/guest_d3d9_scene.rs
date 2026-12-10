// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end original freestanding Direct3D9 scene using the guest ABI.

use std::sync::Arc;
use xenora_loader::graphics::GraphicsBackendId;
use xenora_loader::services::{
    MockClock, ServicesState, d3d9::diagnostics, register_standard_services,
};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const WITNESS: &[u8] = include_bytes!("../../../fixtures/pe/d3d9-scene/witness.exe");

#[derive(Clone, Copy, Debug)]
enum Engine {
    Interpreter,
    Dbt,
}

fn services() -> Arc<ServicesState> {
    Arc::new(ServicesState::new(Arc::new(MockClock::new(0))))
}

fn assert_backbuffer(image: &[u8], ffp: bool) {
    assert_eq!(image.len(), 8 * 8 * 4);
    for (index, pixel) in image.as_chunks::<4>().0.iter().enumerate() {
        let expected = if ffp {
            [255, 0, 0, 255]
        } else if index % 8 < 4 {
            [0, 0, 0, 255]
        } else {
            [255, 0, 255, 255]
        };
        assert_eq!(*pixel, expected, "pixel ({}, {})", index % 8, index / 8);
    }
}

fn run(state: Arc<ServicesState>, engine: Engine, quantum: usize, backend: GraphicsBackendId) {
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let outcome = match engine {
        Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
            WITNESS,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            quantum,
            |_| {},
        ),
        Engine::Dbt => run_synthetic_startup_scheduled(
            WITNESS,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            quantum,
            |_| {},
        ),
    }
    .expect("boot original D3D9 scene PE32+");
    assert_eq!(
        outcome.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "guest invariant failed at witness.c source line (engine {engine:?}, quantum {quantum})"
    );
    assert_eq!(state.exit_status(), Some(0));
    if matches!(engine, Engine::Dbt) {
        assert!(outcome.dbt_metrics.dbt_dispatches > 0);
    }
    let counts = diagnostics(&state);
    assert_eq!(counts.reference_draws, 3);
    assert_eq!(counts.presents, 2);
    assert_eq!(
        counts.native_draws,
        if backend == GraphicsBackendId::MetalNative {
            3
        } else {
            0
        }
    );
    let graphics = state.graphics.lock().unwrap();
    let frame = graphics.last_presentation.lock().unwrap();
    assert_eq!((frame.width, frame.height, frame.frame_index), (8, 8, 2));
    assert_eq!(frame.backend, Some(backend));
    assert_backbuffer(&frame.pixels, false);
}

#[test]
fn d3d9_scene_interpreter() {
    for quantum in [1, 64] {
        run(
            services(),
            Engine::Interpreter,
            quantum,
            GraphicsBackendId::SoftwareReference,
        );
    }
}

#[test]
fn d3d9_scene_arm64_dbt() {
    for quantum in [1, 64] {
        run(
            services(),
            Engine::Dbt,
            quantum,
            GraphicsBackendId::SoftwareReference,
        );
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn d3d9_scene_native_metal() {
    use std::sync::Mutex;
    use xenora_loader::services::d3d9::{PresentRequest, set_backend, set_presenter};
    use xenora_metal::{NativeCompute, d3d9, presentation::MetalGuestPresenter};

    let gpu = Arc::new(NativeCompute::new().expect("native Apple Silicon Metal"));
    eprintln!("D3D9 scene witness on {}", gpu.device_name());
    for engine in [Engine::Interpreter, Engine::Dbt] {
        for quantum in [1, 64] {
            let state = services();
            let renderer = Arc::clone(&gpu);
            set_backend(&state, move |scene| {
                d3d9::render(&renderer, scene).map_err(|e| e.to_string())
            });
            let presenter = MetalGuestPresenter::new(Arc::clone(&gpu)).expect("Metal presenter");
            let frames = Arc::new(Mutex::new(Vec::new()));
            let captured = Arc::clone(&frames);
            set_presenter(&state, move |request| {
                match request {
                    PresentRequest::Present {
                        device,
                        width,
                        height,
                        pixels,
                    } => presenter
                        .present(device, width, height, pixels)
                        .map(|actual| {
                            captured.lock().unwrap().push(actual.clone());
                            Some(actual)
                        }),
                    PresentRequest::Release(device) => presenter.release(device).map(|()| None),
                }
                .map_err(|e| e.to_string())
            });
            run(state, engine, quantum, GraphicsBackendId::MetalNative);
            let frames = frames.lock().unwrap();
            assert_eq!(frames.len(), 2);
            assert_backbuffer(&frames[0], true);
            assert_backbuffer(&frames[1], false);
        }
    }
}
