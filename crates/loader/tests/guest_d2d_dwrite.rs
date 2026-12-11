// SPDX-License-Identifier: GPL-3.0-or-later

//! Direct2D/DirectWrite witness: the original compiled PE32+ guest loads a
//! synthetic TrueType font from the virtual file system, lays out wrapped
//! text, rasterizes a bezier path with a linear gradient through a real
//! DXGI swapchain and presents it. The harness verifies the presented
//! frame pixels region by region on the interpreter and the ARM64 DBT.

use std::sync::Arc;
use xenora_loader::services::dwrite::register_session_font;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/guest-d2d-dwrite.exe");
const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/xenora-synth.ttf");

#[derive(Clone, Copy)]
enum Engine {
    Interpreter,
    Dbt,
}

fn services() -> Arc<ServicesState> {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    // The system font collection exposes the clean-room synthetic font;
    // the VFS carries the same bytes plus a corrupt font for negatives.
    register_session_font(&state, FONT).expect("synthetic font registers");
    state.install_drive_file("fonts/xenora-synth.ttf", FONT);
    state.install_drive_file("fonts/corrupt.ttf", &[0u8; 64]);
    state
}

fn verify(state: Arc<ServicesState>, engine: Engine) {
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let outcome = match engine {
        Engine::Dbt => run_synthetic_startup_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            128,
            |_| {},
        ),
        Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            8_000_000,
            128,
            |_| {},
        ),
    }
    .expect("start original Direct2D guest");
    assert_eq!(outcome.execution.exit_reason, ExitReason::ProcessExit(0));
    assert_eq!(state.exit_status(), Some(0));
    let graphics = state.graphics.lock().unwrap();
    let frames = graphics.dxgi_presented_frames();
    assert_eq!(frames.len(), 1, "exactly one presented frame");
    let frame = &frames[0];
    assert_eq!((frame.width, frame.height), (128, 96));
    let px = |x: usize, y: usize| -> [u8; 4] {
        let at = (y * 128 + x) * 4;
        frame.pixels[at..at + 4].try_into().unwrap()
    };
    // Background cleared to (13, 13, 26) opaque — top-left far corner.
    assert_eq!(px(2, 2), [13, 13, 26, 255], "clear color at corner");
    // The gradient ribbon spans x 20..110 over y ~10..80: the interior at
    // mid-height must be non-background. Left edge is blue-ish (0,0,255)
    // toward cyan (0,255,255) at the right.
    let mid = px(60, 60);
    assert_ne!(mid, [13, 13, 26, 255], "ribbon interior painted");
    assert_eq!(mid[0], 0, "gradient green-blue has no red channel");
    let left = px(30, 60);
    let right = px(100, 60);
    assert!(
        right[1] > left[1],
        "green channel increases along the gradient: left {left:?} right {right:?}"
    );
    // Text painted in red near the top-left origin (4,4): some pixel in
    // the band y 4..40 x 4..120 must carry the red text color.
    let mut red_pixels = 0usize;
    for y in 4..40usize {
        for x in 4..120usize {
            let p = px(x, y);
            if p[0] > 150 && p[1] < 80 && p[2] < 80 {
                red_pixels += 1;
            }
        }
    }
    assert!(
        red_pixels > 20,
        "rasterized TrueType text pixels present, got {red_pixels}"
    );
}

#[test]
fn guest_d2d_dwrite_interpreter() {
    verify(services(), Engine::Interpreter);
}

#[test]
fn guest_d2d_dwrite_arm64_dbt() {
    verify(services(), Engine::Dbt);
}

#[test]
#[cfg(feature = "gpu-tests")]
fn guest_d2d_dwrite_arm64_dbt_metal() {
    use xenora_loader::graphics::GraphicsError;
    use xenora_loader::graphics::dxgi::DxgiPresentRequest;
    use xenora_metal::NativeCompute;
    use xenora_metal::presentation::MetalGuestPresenter;
    use xenora_shader::{PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT};

    let state = services();
    let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
    let presenter = MetalGuestPresenter::new(Arc::clone(&gpu)).expect("native guest presenter");
    {
        let mut graphics = state.graphics.lock().unwrap();
        graphics.set_metal_translated_pass_backend(move |pass| {
            gpu.render_translated_draw(
                pass.msl,
                [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT],
                &pass.draw,
                pass.vertex_constant_buffer_bytes,
                pass.fragment_constant_buffer_bytes,
                pass.writes_depth,
            )
            .map_err(|error| GraphicsError::BackendError(error.to_string()))
        });
        graphics.set_dxgi_present_backend(move |request| {
            match request {
                DxgiPresentRequest::Present(frame) => presenter
                    .present(frame.swapchain, frame.width, frame.height, &frame.pixels)
                    .map(Some),
                DxgiPresentRequest::Release(chain) => presenter.release(chain).map(|()| None),
            }
            .map_err(|error| GraphicsError::BackendError(error.to_string()))
        });
    }
    verify(state, Engine::Dbt);
}
