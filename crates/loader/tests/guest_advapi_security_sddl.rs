// SPDX-License-Identifier: GPL-3.0-or-later

//! Original clang/LLD PE32+ witness for the synthetic guest security services.
//! The same image runs on the ARM64 DBT at quanta 1 and 64 and on the
//! x86-64 interpreter; the guest exits 0 only when every documented check
//! passed, and reports the failed check number otherwise.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use xenora_loader::cpu::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn build_fixture() -> Vec<u8> {
    let root = fixture_root();
    let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("guest-advapi-security-sddl-{}", std::process::id()));
    let build = Command::new("sh")
        .arg(root.join("fixtures/pe/advapi-security-sddl/build.sh"))
        .arg(&out)
        .output()
        .expect("run native advapi32 security fixture builder");
    assert!(
        build.status.success(),
        "advapi32 security fixture build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bytes =
        fs::read(out.join("advapi-security-sddl.exe")).expect("read advapi-security-sddl.exe");
    fs::remove_dir_all(out).unwrap();
    bytes
}

fn run(name: &str, bytes: &[u8], quantum: usize, interpreted: bool) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_5000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let result = if interpreted {
        run_synthetic_startup_interpreted_scheduled(
            bytes,
            layout,
            registry,
            Arc::clone(&state),
            4_000_000,
            quantum,
            |_| {},
        )
    } else {
        run_synthetic_startup_scheduled(
            bytes,
            layout,
            registry,
            Arc::clone(&state),
            4_000_000,
            quantum,
            |_| {},
        )
    }
    .unwrap_or_else(|error| panic!("start {name}: {error}"));
    if !interpreted {
        assert!(result.dbt_metrics.native_bytes_emitted > 0, "{name}");
    }
    assert_eq!(
        result.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "{name}: the guest reports the failed check number in fixtures/pe/advapi-security-sddl/entry.c"
    );
    assert_eq!(state.exit_status(), Some(0), "{name}");
}

#[test]
fn guest_advapi_security_sddl_runs_on_both_engines() {
    let bytes = build_fixture();
    run("dbt quantum 1", &bytes, 1, false);
    run("dbt quantum 64", &bytes, 64, false);
    run("interpreter quantum 64", &bytes, 64, true);
}

#[test]
fn advapi_security_sddl_fixture_rebuilds_reproducibly() {
    let root = fixture_root();
    let check = Command::new("sh")
        .arg(root.join("fixtures/pe/advapi-security-sddl/build.sh"))
        .arg("--check")
        .output()
        .expect("run native advapi32 security fixture check");
    assert!(
        check.status.success(),
        "advapi32 security fixture is not reproducible:\n{}\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}
