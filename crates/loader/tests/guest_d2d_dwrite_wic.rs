// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end public COM witness for Direct2D vector geometry, layers,
//! DirectWrite shaping, WIC transforms and encoding, and DXGI presentation.

use std::sync::Arc;
use xenora_loader::graphics::GraphicsBackendId;
use xenora_loader::services::dwrite::register_session_font;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/d2d-dwrite-wic-pipeline/guest.exe");
const FONT: &[u8] = include_bytes!("../../../fixtures/fonts/xenora-synth.ttf");
const BACKGROUND: [u8; 4] = [13, 13, 26, 255];

fn services() -> Arc<ServicesState> {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    register_session_font(&state, FONT).expect("register original synthetic font");
    state.install_drive_file("fonts/xenora-synth.ttf", FONT);
    state.install_drive_file(
        "animation.gif",
        include_bytes!("../../../fixtures/pe/d2d-dwrite-wic-pipeline/animation.gif"),
    );
    state.install_drive_file(
        "broken.gif",
        include_bytes!("../../../fixtures/pe/d2d-dwrite-wic-pipeline/broken.gif"),
    );
    state.install_drive_file(
        "image.tif",
        include_bytes!("../../../fixtures/pe/d2d-dwrite-wic-pipeline/image.tif"),
    );
    state.install_drive_file(
        "cyclic.tif",
        include_bytes!("../../../fixtures/pe/d2d-dwrite-wic-pipeline/cyclic.tif"),
    );
    state
}

fn verify_regions(pixels: &[u8]) {
    let px = |x: usize, y: usize| -> [u8; 4] {
        let at = (y * 64 + x) * 4;
        pixels[at..at + 4].try_into().unwrap()
    };
    // Areas far from the curved boundary and the text must be untouched.
    for y in 2..10 {
        for x in 0..40 {
            assert_eq!(px(x, y), BACKGROUND, "background at {x},{y}");
        }
    }
    for y in 31..37 {
        for x in 17..23 {
            assert_eq!(px(x, y), BACKGROUND, "XOR hole at {x},{y}");
        }
    }
    // The second GIF frame's original quadrants are independently defined
    // in generate_images.py. After 2x nearest scaling, CW rotation and
    // repeating bitmap sampling, each quadrant occupies four by four pixels.
    for y in 0..16 {
        for x in 48..64 {
            let expected = match ((x % 8) / 4, (y % 8) / 4) {
                (0, 0) | (1, 1) => [0, 255, 0, 255],
                (1, 0) => [255, 0, 0, 255],
                (0, 1) => [0, 0, 255, 255],
                _ => unreachable!(),
            };
            assert_eq!(px(x, y), expected, "rotated bitmap at {x},{y}");
        }
    }
    // Center of the offset-gradient is red. At half layer opacity over the
    // opaque dark clear it has at most (255+13)/2 red, with more blue on the
    // perimeter. These points lie strictly inside the curved XOR region.
    let center = px(28, 30);
    let farther = px(10, 30);
    assert!(center[0] >= 120 && center[0] <= 136, "gradient {center:?}");
    assert!(farther[0] < center[0] && farther[2] > center[2]);
    assert_eq!(center[3], 255);
    assert_eq!(farther[3], 255);
    let mut white = 0;
    for y in 49..64 {
        for x in 0..64 {
            let pixel = px(x, y);
            if pixel[0] > 160 && pixel[1] > 160 && pixel[2] > 160 {
                white += 1;
            }
        }
    }
    assert!(white > 15, "shaped text produced {white} bright pixels");
}

fn run(
    state: Arc<ServicesState>,
    interpreted: bool,
    quantum: usize,
    backend: GraphicsBackendId,
) -> Vec<u8> {
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let outcome = if interpreted {
        run_synthetic_startup_interpreted_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            12_000_000,
            quantum,
            |_| {},
        )
    } else {
        run_synthetic_startup_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            12_000_000,
            quantum,
            |_| {},
        )
    }
    .expect("execute original graphics pipeline guest");
    assert_eq!(
        outcome.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "guest assertion line is its nonzero exit code; interpreted={interpreted}, quantum={quantum}"
    );
    assert_eq!(state.exit_status(), Some(0));
    if !interpreted {
        assert!(outcome.dbt_metrics.dbt_dispatches > 0);
    }
    let graphics = state.graphics.lock().unwrap();
    assert_eq!(graphics.dxgi_total_presented_frames(), 1);
    let frames = graphics.dxgi_presented_frames();
    let frame = &frames[0];
    assert_eq!((frame.width, frame.height, frame.format), (64, 64, 28));
    assert_eq!(frame.backend, backend);
    assert_eq!(frame.pixels.len(), 64 * 64 * 4);
    verify_regions(&frame.pixels);
    let png_roundtrip = state
        .file_contents("scene.rgba")
        .expect("guest wrote decoded PNG");
    assert_eq!(
        frame.pixels, png_roundtrip,
        "WIC lossless roundtrip agrees with presented scene"
    );
    frame.pixels.clone()
}

#[test]
fn guest_d2d_dwrite_wic_cpu_engines() {
    let reference = run(services(), true, 1, GraphicsBackendId::SoftwareReference);
    for (interpreted, quantum) in [(true, 64), (false, 1), (false, 64)] {
        assert_eq!(
            run(
                services(),
                interpreted,
                quantum,
                GraphicsBackendId::SoftwareReference
            ),
            reference
        );
    }
}

#[test]
#[cfg(feature = "gpu-tests")]
fn guest_d2d_dwrite_wic_native_metal() {
    use xenora_loader::graphics::GraphicsError;
    use xenora_loader::graphics::dxgi::DxgiPresentRequest;
    use xenora_metal::NativeCompute;
    use xenora_metal::presentation::MetalGuestPresenter;

    let reference = run(services(), true, 64, GraphicsBackendId::SoftwareReference);
    let state = services();
    let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
    let presenter = MetalGuestPresenter::new(gpu).expect("native guest presenter");
    state
        .graphics
        .lock()
        .unwrap()
        .set_dxgi_present_backend(move |request| {
            match request {
                DxgiPresentRequest::Present(frame) => presenter
                    .present(frame.swapchain, frame.width, frame.height, &frame.pixels)
                    .map(Some),
                DxgiPresentRequest::Release(chain) => presenter.release(chain).map(|()| None),
            }
            .map_err(|error| GraphicsError::BackendError(error.to_string()))
        });
    assert_eq!(
        run(state, false, 64, GraphicsBackendId::MetalNative),
        reference
    );
}
