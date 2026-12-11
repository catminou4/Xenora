// SPDX-License-Identifier: GPL-3.0-or-later

//! A freestanding PE guest exercising public Windows WinRT ABI declarations.
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use xenora_loader::services::{
    MockClock, ServicesState, XInputControllerState, register_standard_services,
};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ExitReason, ImportRegistry};

#[test]
fn guest_winrt_system() {
    let directory =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("winrt-system-{}", std::process::id()));
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/pe/winrt-system/build.sh");
    let build = Command::new("sh")
        .arg(&script)
        .arg(&directory)
        .output()
        .expect("build witness");
    assert!(
        build.status.success(),
        "{} failed:\n{}{}",
        script.display(),
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let executable = fs::read(directory.join("winrt-system.exe")).expect("read guest PE");
    for quantum in [1, 64] {
        for interpreter in [false, true] {
            let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
            let mut registry = ImportRegistry::new();
            register_standard_services(&mut registry, Arc::clone(&state));
            let host = Arc::clone(&state);
            registry.register(
                "xenora_winrt_system_witness.dll",
                "InjectGamepad",
                move |args, _, _| {
                    assert!(
                        args.rcx <= 1,
                        "fixture supplied an invalid connection state"
                    );
                    let snapshot = (args.rcx == 1).then_some(XInputControllerState {
                        buttons: 0x1110,
                        left_trigger: 255,
                        right_trigger: 128,
                        left_x: i16::MIN,
                        left_y: i16::MAX,
                        right_x: 16384,
                        right_y: -16384,
                    });
                    assert!(host.set_xinput_controller(0, snapshot));
                    Ok(0)
                },
            );
            let layout = StartupLayout {
                image_base: 0x2_5000_0000,
                stack_top: 0x2_0001_0000,
                tls_base: 0x3_0000_0000,
            };
            let run = if interpreter {
                run_synthetic_startup_interpreted_scheduled(
                    &executable,
                    layout,
                    registry,
                    Arc::clone(&state),
                    2_000_000,
                    quantum,
                    |_| {},
                )
            } else {
                run_synthetic_startup_scheduled(
                    &executable,
                    layout,
                    registry,
                    Arc::clone(&state),
                    2_000_000,
                    quantum,
                    |_| {},
                )
            }
            .unwrap_or_else(|error| {
                panic!("interpreter {interpreter}, quantum {quantum}: {error:#}")
            });
            assert_eq!(
                run.execution.exit_reason,
                ExitReason::ProcessExit(0),
                "interpreter {interpreter}, quantum {quantum}"
            );
            if !interpreter {
                assert!(run.dbt_metrics.native_bytes_emitted > 0);
            }
            assert_eq!(state.exit_status(), Some(0));
            assert_eq!(state.open_handle_count(), 0);
        }
    }
}
