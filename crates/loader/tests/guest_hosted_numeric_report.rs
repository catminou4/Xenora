// SPDX-License-Identifier: GPL-3.0-or-later

//! Reproduce on Apple Silicon with `cargo test --locked --target
//! aarch64-apple-darwin -p xenora-loader --test guest_hosted_numeric_report`.
//! The test builds the original hosted C program with native MinGW-w64
//! GCC at `-O1` and `-O2`. To build the images separately, run
//! `sh fixtures/pe/hosted-numeric-report/build.sh OUTPUT`.
//!
//! Numeric records are parsed with the UCRT `strtod` in decimal and
//! hexadecimal forms, scaled with `ldexp` and reported as exact little-endian
//! binary64 bytes. Malformed and out-of-range inputs are rejected before any
//! report exists, and a fresh run of the valid input reproduces the identical
//! report. This evidence covers the conversions exercised together in one
//! hosted workload; it is not an acceptance of all of R1.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::startup::{StartupLayout, run_synthetic_startup_scheduled};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};

const INPUT: &str = "C:\\hosted-numeric-input.bin";
const REPORT: &str = "C:\\hosted-numeric-report.bin";

fn expected_report() -> Vec<u8> {
    // 0.5 scaled by 2^3, 1.25 by 2^-1, 0x1.8p+2 (=6.0) by 2^2, 0x1p-2 (=0.25) by 2^4.
    let mut bytes = Vec::new();
    for value in [4.0f64, 0.625, 24.0, 4.0] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

#[test]
fn hosted_numeric_report_exercises_strtod_and_ldexp_together() {
    let output = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("hosted-numeric-report-{}", std::process::id()));
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/pe/hosted-numeric-report/build.sh");
    let build = Command::new("sh")
        .arg(script)
        .arg(&output)
        .output()
        .expect("build the original hosted numeric report program");
    assert!(
        build.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let expected = expected_report();
    for optimization in ["O1", "O2"] {
        let name = format!("hosted-numeric-report-{optimization}.exe");
        let image = std::fs::read(output.join(&name)).expect("read the compiled PE");
        let probe = probe_pe_bytes(&image, &ProbeConfig::default()).expect("inspect PE imports");
        assert_eq!(probe.import_error, None, "{name}");
        for symbol in ["strtod", "ldexp", "strtol", "fwrite", "memcpy"] {
            assert!(
                probe.imports.iter().any(|import| import.symbol == symbol),
                "{name}: missing hosted import {symbol}"
            );
        }

        // The valid mode runs twice in fresh state: the binary report must be
        // reproducible exactly, not just plausible.
        for (mode, expected_status, expect_report) in [
            ("valid", 0, true),
            ("malformed", 22, false),
            ("out-of-range", 22, false),
            ("valid", 0, true),
        ] {
            let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
            state.set_program_arguments(&[&name, mode]).unwrap();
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
            .unwrap_or_else(|error| panic!("{name} {mode}: {error}"));
            assert_eq!(
                result.execution.exit_reason,
                ExitReason::ProcessExit(expected_status),
                "{name} {mode}: {}",
                String::from_utf8_lossy(&state.standard_error())
            );
            assert_eq!(state.exit_status(), Some(expected_status), "{name} {mode}");
            assert_eq!(state.file_contents(INPUT), None, "{name} {mode}");
            if expect_report {
                assert_eq!(
                    state.file_contents(REPORT).as_deref(),
                    Some(expected.as_slice()),
                    "{name} {mode}: exact binary report"
                );
            } else {
                assert_eq!(state.file_contents(REPORT), None, "{name} {mode}");
            }
            assert_eq!(state.open_handle_count(), 0, "{name} {mode}");
        }
    }

    std::fs::remove_dir_all(&output).expect("remove generated fixture images");
}
