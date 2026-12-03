// SPDX-License-Identifier: GPL-3.0-or-later

//! Reproduce on Apple Silicon with `cargo test --locked --target
//! aarch64-apple-darwin -p xenora-loader --test guest_msvc_threadpool_work`.
//! The test builds the original witness with native ARM64 clang and lld.
//! To build the image separately, run
//! `sh fixtures/pe/msvc-threadpool-work/build.sh OUTPUT`.
//!
//! The witness uses the Microsoft STL and Win32 threadpool imports together:
//! callback arguments, invocation counts, callback resubmission,
//! cancellation, overflow with no loss of already queued work, and close.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::startup::{StartupLayout, run_synthetic_startup_scheduled};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};

#[test]
fn stl_and_win32_threadpool_work_objects_share_the_documented_state() {
    let output = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("msvc-threadpool-work-{}", std::process::id()));
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/pe/msvc-threadpool-work/build.sh");
    let build = Command::new("sh")
        .arg(script)
        .arg(&output)
        .output()
        .expect("build the original threadpool work witness");
    assert!(
        build.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let image =
        std::fs::read(output.join("msvc-threadpool-work.exe")).expect("read the compiled PE");
    let probe = probe_pe_bytes(&image, &ProbeConfig::default()).expect("inspect PE imports");
    assert_eq!(probe.import_error, None);
    for (module, symbol) in [
        ("msvcp140_atomic_wait.dll", "__std_create_threadpool_work"),
        ("msvcp140_atomic_wait.dll", "__std_submit_threadpool_work"),
        (
            "msvcp140_atomic_wait.dll",
            "__std_bulk_submit_threadpool_work",
        ),
        (
            "msvcp140_atomic_wait.dll",
            "__std_wait_for_threadpool_work_callbacks",
        ),
        ("msvcp140_atomic_wait.dll", "__std_close_threadpool_work"),
        ("kernel32.dll", "CreateThreadpoolWork"),
        ("kernel32.dll", "SubmitThreadpoolWork"),
        ("kernel32.dll", "WaitForThreadpoolWorkCallbacks"),
        ("kernel32.dll", "CloseThreadpoolWork"),
    ] {
        assert!(
            probe.imports.iter().any(|import| {
                import.dll.eq_ignore_ascii_case(module) && import.symbol == symbol
            }),
            "missing import {module}!{symbol}"
        );
    }

    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    state
        .set_program_arguments(&["msvc-threadpool-work.exe"])
        .unwrap();
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let result = run_synthetic_startup_scheduled(
        &image,
        StartupLayout {
            image_base: 0x2_5000_0000,
            stack_top: 0x2_0001_0000,
            tls_base: 0x3_0000_0000,
        },
        imports,
        Arc::clone(&state),
        2_000_000,
        64,
        |_| {},
    )
    .unwrap_or_else(|error| panic!("threadpool work witness: {error}"));
    assert_eq!(
        result.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "{}",
        String::from_utf8_lossy(&state.standard_error())
    );
    assert_eq!(state.exit_status(), Some(0));

    std::fs::remove_dir_all(&output).expect("remove generated fixture images");
}
