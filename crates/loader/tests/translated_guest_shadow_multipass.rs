// SPDX-License-Identifier: GPL-3.0-or-later
//! Original guest shadow, layered texture, raster and resource-transition witness.

use std::sync::Arc;
use xenora_loader::graphics::GraphicsBackendId;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/guest-translated-shadow-multipass.exe");
const REPORT_BYTES: usize = 1856;
const IMAGE_BASE: u64 = 0x1_4000_0000;
const PLANE: usize = 64 * 4;

fn expected() -> [u8; REPORT_BYTES] {
    let mut report = [0; REPORT_BYTES];
    for i in 0..64 {
        let x = i % 8;
        let y = i / 8;
        let visible = x >= 2;
        let color = if visible {
            [if x < 4 { 255 } else { 0 }, 254, 255, 255]
        } else {
            [0; 4]
        };
        let overlay = if y == 1 && x < 6 {
            [255, 0, 0, 255]
        } else {
            color
        };
        let depth = if visible { 0.25_f32 } else { 1.0 };
        let shadow = if x < 4 { 1.0_f32 } else { 0.25 };
        let linear_depth = if x < 4 { (x as f32 + 0.5) / 4.0 } else { 1.0 };
        let r32 = if visible { 1.0_f32 } else { 0.0 };
        let offset = i * 4;
        for (start, bytes) in [
            (0, shadow.to_le_bytes()),
            (PLANE, color),
            (2 * PLANE, r32.to_le_bytes()),
            (3 * PLANE, depth.to_le_bytes()),
            (4 * PLANE + 64, overlay),
            (5 * PLANE + 64, overlay),
            (6 * PLANE + 64, linear_depth.to_le_bytes()),
        ] {
            report[start + offset..start + offset + 4].copy_from_slice(&bytes);
        }
        report[4 * PLANE + i] = if visible { 0x5a } else { 0 };
    }
    report
}

fn state() -> Arc<ServicesState> {
    Arc::new(ServicesState::new(Arc::new(MockClock::new(0))))
}

fn run_guest(
    state: Arc<ServicesState>,
    interpreted: bool,
    backend: GraphicsBackendId,
) -> [u8; REPORT_BYTES] {
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: IMAGE_BASE,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let outcome = if interpreted {
        run_synthetic_startup_interpreted_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            2_000_000,
            64,
            |_| {},
        )
    } else {
        run_synthetic_startup_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            2_000_000,
            64,
            |_| {},
        )
    }
    .expect("execute original multipass PE");
    assert_eq!(
        outcome.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "nonzero guest exit code identifies fixture source line (interpreted={interpreted})"
    );
    assert_eq!(state.exit_status(), Some(0));
    if !interpreted {
        assert!(outcome.dbt_metrics.native_bytes_emitted > 0);
    }
    let section = outcome
        .image
        .pe
        .sections
        .iter()
        .find(|section| section.name == ".shadow")
        .unwrap();
    let mut report = [0; REPORT_BYTES];
    outcome
        .image
        .memory
        .read_bytes(IMAGE_BASE + u64::from(section.virtual_address), &mut report)
        .unwrap();
    for (offset, (actual, expected)) in report.iter().zip(expected()).enumerate() {
        assert_eq!(
            *actual, expected,
            "analytic report byte {offset}, interpreted={interpreted}, backend={backend:?}"
        );
    }
    let graphics = state.graphics.lock().unwrap();
    let frame = graphics.last_presentation.lock().unwrap();
    assert_eq!(frame.backend, Some(backend));
    assert_eq!(frame.pixels, report[5 * PLANE + 64..6 * PLANE + 64]);
    report
}

#[test]
fn multipass_shadow_and_layered_resources_both_cpu_engines() {
    let dbt = run_guest(state(), false, GraphicsBackendId::SoftwareReference);
    let interp = run_guest(state(), true, GraphicsBackendId::SoftwareReference);
    assert_eq!(dbt, interp);
}

#[cfg(feature = "gpu-tests")]
#[test]
fn multipass_shadow_and_layered_resources_native_metal() {
    use std::sync::Mutex;
    use xenora_loader::graphics::GraphicsError;
    use xenora_metal::{NativeCompute, TranslatedSurfaceBindings, TranslatedSurfaceCache};
    use xenora_shader::{PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT};
    let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
    eprintln!("translated multipass on {}", gpu.device_name());
    let native = state();
    let cache = Arc::new(Mutex::new(TranslatedSurfaceCache::new()));
    let render_cache = Arc::clone(&cache);
    native
        .graphics
        .lock()
        .unwrap()
        .set_metal_translated_pass_backend(move |pass| {
            render_cache
                .lock()
                .unwrap()
                .render(
                    &gpu,
                    pass.msl,
                    [VERTEX_ENTRY_POINT, PIXEL_ENTRY_POINT],
                    &pass.draw,
                    pass.vertex_constant_buffer_bytes,
                    pass.fragment_constant_buffer_bytes,
                    pass.writes_depth,
                    TranslatedSurfaceBindings {
                        colors: pass.color_resources,
                        depth: pass.depth_resource,
                        fragment_textures: pass.fragment_resources,
                        vertex_textures: pass.vertex_resources,
                    },
                )
                .map_err(|error| GraphicsError::BackendError(error.to_string()))
        });
    let actual = run_guest(native, false, GraphicsBackendId::MetalNative);
    let reference = run_guest(state(), false, GraphicsBackendId::SoftwareReference);
    assert_eq!(actual, reference);
    let stats = cache.lock().unwrap().stats();
    assert!(stats.sampled_reuses >= 3, "{stats:?}");
    assert!(stats.attachment_reuses >= 1, "{stats:?}");
    eprintln!("successful native surface reuse: {stats:?}");
}
