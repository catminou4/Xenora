// SPDX-License-Identifier: GPL-3.0-or-later

//! An original compiled PE checks the documented dialog keyboard subset:
//! Tab moves focus to the next tab stop, Enter commands the default button and
//! Escape commands IDCANCEL, for both A and W modeless dialogs.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::startup::{StartupLayout, run_synthetic_startup_scheduled};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};

#[test]
fn dialog_keyboard_navigation_uses_the_unified_dispatcher() {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("user32-dialog-keyboard-{}", std::process::id()));
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/compat_fixtures/build-user32-dialog-keyboard.sh");
    let build = Command::new("sh")
        .arg(script)
        .arg(&directory)
        .output()
        .expect("build the original dialog keyboard guest");
    assert!(build.status.success(), "{build:?}");

    let bytes = std::fs::read(directory.join("user32-dialog-keyboard.exe")).unwrap();
    let inspected = probe_pe_bytes(&bytes, &ProbeConfig::default()).expect("inspect fixture PE");
    assert_eq!(inspected.import_error, None);
    for symbol in [
        "CreateDialogIndirectParamA",
        "CreateDialogIndirectParamW",
        "IsDialogMessageA",
        "IsDialogMessageW",
        "SetFocus",
        "GetFocus",
        "PostMessageA",
        "PostMessageW",
        "GetMessageA",
        "GetMessageW",
    ] {
        assert!(
            inspected.imports.iter().any(|entry| {
                entry.dll.eq_ignore_ascii_case("user32.dll") && entry.symbol == symbol
            }),
            "missing user32.dll!{symbol}",
        );
    }

    for quantum in [1, 64, 1024] {
        let clock = Arc::new(MockClock::new(116_444_736_000_000_000));
        let state = Arc::new(ServicesState::new(clock));
        let mut registry = ImportRegistry::new();
        register_standard_services(&mut registry, Arc::clone(&state));
        let result = run_synthetic_startup_scheduled(
            &bytes,
            StartupLayout {
                image_base: 0x1_5000_0000,
                stack_top: 0x2_0001_0000,
                tls_base: 0x3_0000_0000,
            },
            registry,
            Arc::clone(&state),
            500_000,
            quantum,
            |_| {},
        )
        .expect("start the original dialog keyboard guest");
        assert_eq!(
            result.execution.exit_reason,
            ExitReason::ProcessExit(0),
            "quantum {quantum}"
        );
        assert!(result.dbt_metrics.dbt_dispatches > 0, "quantum {quantum}");
        assert_eq!(state.exit_status(), Some(0), "quantum {quantum}");
    }
}
