// SPDX-License-Identifier: GPL-3.0-or-later

//! Original PE32+ witness: WIC public COM calls, guest VFS and memory, and
//! decoded pixels presented through the existing synthetic DXGI path.

use std::sync::Arc;
use xenora_loader::graphics::GraphicsBackendId;
use xenora_loader::services::{
    MockClock, PackageDriveConfig, ServicesState, register_standard_services,
};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

const GUEST: &[u8] = include_bytes!("../../../fixtures/pe/guest-wincodec.exe");

fn expected(frame: usize, x: u8, y: u8) -> [u8; 4] {
    match frame {
        0 => [
            x * 31,
            y * 29,
            (x + y) * 17,
            x.wrapping_mul(19).wrapping_add(y.wrapping_mul(23)),
        ],
        1 => {
            let gray = if x < 4 { 80 } else { 176 };
            [gray, gray, gray, 255]
        }
        2 => [x * 32, y * 32, 64, 128],
        3 => match (x / 4, y / 4) {
            (0, 0) => [255, 0, 0, 255],
            (1, 0) => [0, 255, 0, 255],
            (0, 1) => [0, 0, 255, 255],
            _ => [255, 255, 255, 255],
        },
        _ => unreachable!(),
    }
}

#[test]
fn wic_guest_pipeline() {
    for interpreted in [false, true] {
        for quantum in [1, 64] {
            let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
            state
                .mount_package_drive(&PackageDriveConfig {
                    package_root: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../fixtures/imaging"),
                    overlay_root: None,
                })
                .expect("mount original imaging fixtures read-only");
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
                    4_000_000,
                    quantum,
                    |_| {},
                )
            } else {
                run_synthetic_startup_scheduled(
                    GUEST,
                    layout,
                    imports,
                    Arc::clone(&state),
                    4_000_000,
                    quantum,
                    |_| {},
                )
            }
            .expect("execute original WIC guest");
            assert_eq!(
                outcome.execution.exit_reason,
                ExitReason::ProcessExit(0),
                "interpreted={interpreted}, quantum={quantum}"
            );
            assert_eq!(state.exit_status(), Some(0));
            if !interpreted {
                assert!(outcome.dbt_metrics.dbt_dispatches > 0);
            }
            let graphics = state.graphics.lock().unwrap();
            assert_eq!(graphics.dxgi_total_presented_frames(), 4);
            let frames = graphics.dxgi_presented_frames();
            assert_eq!(frames.len(), 4);
            for (index, frame) in frames.iter().enumerate() {
                assert_eq!(frame.sequence, index as u64 + 1);
                assert_eq!((frame.width, frame.height), (8, 8));
                assert_eq!(frame.format, if index % 2 == 0 { 28 } else { 87 });
                assert_eq!(frame.backend, GraphicsBackendId::SoftwareReference);
                assert_eq!(frame.pixels.len(), 256);
                for (i, pixel) in frame.pixels.as_chunks::<4>().0.iter().enumerate() {
                    let expected = expected(index, (i % 8) as u8, (i / 8) as u8);
                    assert_eq!(
                        *pixel, expected,
                        "engine {interpreted}, quantum {quantum}, frame {index}, pixel {i}"
                    );
                }
            }
        }
    }
}
