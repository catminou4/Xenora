// SPDX-License-Identifier: GPL-3.0-or-later

//! Original PE32+ instanced translated MRT witness. The fixture tests the
//! command-list boundary and reads back four stages into its own PE section.

use std::sync::Arc;
use xenora_loader::graphics::GraphicsBackendId;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup, run_synthetic_startup_interpreted_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/guest-translated-instancing.exe");
const IMAGE_BASE: u64 = 0x1_4000_0000;
const WIDTH: usize = 8;
const HEIGHT: usize = 3;
const PIXELS: usize = WIDTH * HEIGHT;
const FRAME_BYTES: usize = PIXELS * 4;
const STAGE_BYTES: usize = 16 + 4 * FRAME_BYTES + PIXELS;
const REPORT_BYTES: usize = 4 * STAGE_BYTES;

#[derive(Clone, Copy)]
enum Engine {
    Interpreter,
    Dbt,
}

fn services() -> Arc<ServicesState> {
    Arc::new(ServicesState::new(Arc::new(MockClock::new(0))))
}

fn expected(backend: u32) -> [u8; REPORT_BYTES] {
    let mut report = [0; REPORT_BYTES];
    // The 90-degree transform and global -1/8 x offset make a rectangle
    // covering two columns by three rows; each absolute instance offsets it
    // by another half clip-space unit (two columns). The diagonal of a 2x3
    // rectangle never passes through one of these pixel centers.
    for (stage, draws) in [1u32, 2, 1, 1].into_iter().enumerate() {
        let base = stage * STAGE_BYTES;
        for (i, word) in [backend, WIDTH as u32, HEIGHT as u32, draws]
            .into_iter()
            .enumerate()
        {
            report[base + 4 * i..base + 4 * i + 4].copy_from_slice(&word.to_le_bytes());
        }
        for pixel in 0..PIXELS {
            let stripe = pixel % WIDTH / 2;
            let mut colors = [[0; 4]; 3];
            let (depth, stencil) = match stage {
                0 | 1 => {
                    // t0's view starts at the 8x8 compressed level. Wrap
                    // (-1/16) and mirror (17/16) select its bottom right
                    // yellow endpoint, or the 4x4 magenta endpoint at LOD1.
                    colors[0] = if stripe.is_multiple_of(2) {
                        [255, 255, 0, 255]
                    } else {
                        [255, 0, 255, 255]
                    };
                    // t1 is red at 4x4, green at 2x2. The only interior
                    // bilinear tap has weight 1/16 or 9/64 respectively.
                    // The explicit half-level bias averages the two, over
                    // an opaque black border: (255/32, 255*9/128, 0, 255).
                    colors[1] = [8, 18, 0, 255];
                    (0.5f32, 7u8)
                }
                2 => {
                    // Explicit gradients 1/4 * 8 = 2 select level one,
                    // whose red/blue BC1 palette selector 2 is (2R+B)/3.
                    colors[0] = [170, 0, 85, 255];
                    // Gather bottom-left, bottom-right, top-right, top-left:
                    // only top-right lies inside the base red texture.
                    colors[1] = [0, 0, 255, 0];
                    // t2 views two levels starting at 2x2. The shader
                    // exports (width/8, height/8, depth, mip_count/8).
                    colors[2] = [64, 64, 255, 64];
                    (0.75f32, 9u8)
                }
                _ => {
                    // Absolute IDs 1,2,3,4 converted to float and multiplied
                    // by 1/8. The instance zero sentinel must never render.
                    colors[0] = [((stripe + 1) * 32) as u8, 0, 0, 255];
                    (0.75f32, 11u8)
                }
            };
            for (slot, color) in colors.into_iter().enumerate() {
                let at = base + 16 + slot * FRAME_BYTES + pixel * 4;
                report[at..at + 4].copy_from_slice(&color);
            }
            let at = base + 16 + 3 * FRAME_BYTES + pixel * 4;
            report[at..at + 4].copy_from_slice(&depth.to_le_bytes());
            report[base + 16 + 4 * FRAME_BYTES + pixel] = stencil;
        }
    }
    report
}

fn compare(actual: &[u8], expected: &[u8], native: bool) {
    assert_eq!(actual.len(), REPORT_BYTES);
    for (i, (&actual, &expected)) in actual.iter().zip(expected).enumerate() {
        let stage = i / STAGE_BYTES;
        let offset = i % STAGE_BYTES;
        // Only RGB of the bilinear/trilinear attachment may differ by one
        // UNORM8 LSB. BC1 point, alpha, gather, queries, IDs, depth, stencil,
        // unused slots and metadata are required to match exactly.
        let filtered_rgb = native
            && stage < 2
            && (16 + FRAME_BYTES..16 + 2 * FRAME_BYTES).contains(&offset)
            && (offset - 16) % 4 != 3;
        if filtered_rgb {
            assert!(
                actual.abs_diff(expected) <= 1,
                "stage {stage}, byte {offset}: {actual} vs {expected}"
            );
        } else {
            assert_eq!(actual, expected, "stage {stage}, byte {offset}");
        }
    }
}

fn run_guest(
    state: Arc<ServicesState>,
    engine: Engine,
    backend: GraphicsBackendId,
) -> [u8; REPORT_BYTES] {
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: IMAGE_BASE,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let run = match engine {
        Engine::Dbt => run_synthetic_startup(GUEST, layout, imports, 1_000_000),
        Engine::Interpreter => run_synthetic_startup_interpreted_scheduled(
            GUEST,
            layout,
            imports,
            Arc::clone(&state),
            1_000_000,
            128,
            |_| {},
        ),
    }
    .expect("run translated instancing PE");
    assert_eq!(
        run.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "nonzero status is fixture source line"
    );
    assert_eq!(state.exit_status(), Some(0));
    if matches!(engine, Engine::Dbt) {
        assert!(run.dbt_metrics.native_bytes_emitted > 0);
    }
    let section = run
        .image
        .pe
        .sections
        .iter()
        .find(|section| section.name == ".inst")
        .unwrap();
    let mut bytes = [0; REPORT_BYTES];
    run.image
        .memory
        .read_bytes(IMAGE_BASE + u64::from(section.virtual_address), &mut bytes)
        .unwrap();
    let native = backend == GraphicsBackendId::MetalNative;
    compare(&bytes, &expected(u32::from(native)), native);
    let graphics = state.graphics.lock().unwrap();
    let presentation = graphics.last_presentation.lock().unwrap();
    assert_eq!(presentation.backend, Some(backend));
    assert_eq!(presentation.draw_count, 1);
    assert_eq!(
        presentation.pixels,
        bytes[3 * STAGE_BYTES + 16..3 * STAGE_BYTES + 16 + FRAME_BYTES]
    );
    bytes
}

#[test]
fn translated_instancing_indirect_mips_reference_both_engines() {
    let dbt = run_guest(
        services(),
        Engine::Dbt,
        GraphicsBackendId::SoftwareReference,
    );
    let interpreter = run_guest(
        services(),
        Engine::Interpreter,
        GraphicsBackendId::SoftwareReference,
    );
    assert_eq!(dbt, interpreter);
}

#[cfg(feature = "gpu-tests")]
#[test]
fn translated_instancing_indirect_mips_native_parity() {
    use xenora_loader::graphics::GraphicsError;
    use xenora_metal::NativeCompute;
    use xenora_shader::{PIXEL_ENTRY_POINT, VERTEX_ENTRY_POINT};
    let mut reference = run_guest(
        services(),
        Engine::Dbt,
        GraphicsBackendId::SoftwareReference,
    );
    let gpu = Arc::new(NativeCompute::new().expect("native Metal device"));
    eprintln!("translated instancing on {}", gpu.device_name());
    let state = services();
    state
        .graphics
        .lock()
        .unwrap()
        .set_metal_translated_pass_backend(move |pass| {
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
    let native = run_guest(state, Engine::Dbt, GraphicsBackendId::MetalNative);
    for stage in 0..4 {
        reference[stage * STAGE_BYTES] = 1;
    }
    compare(&native, &reference, true);
    let differences: Vec<_> = native
        .iter()
        .zip(&reference)
        .filter_map(|(&gpu, &cpu)| (gpu != cpu).then_some(gpu.abs_diff(cpu)))
        .collect();
    eprintln!(
        "attachment/report parity: {} differing bytes, maximum {} LSB across {REPORT_BYTES} bytes after backend ID normalization",
        differences.len(),
        differences.iter().copied().max().unwrap_or(0)
    );
}
