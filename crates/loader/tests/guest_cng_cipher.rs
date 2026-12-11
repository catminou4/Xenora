// SPDX-License-Identifier: GPL-3.0-or-later

//! Original freestanding x86-64 guest exercising `BCryptDeriveKeyPBKDF2` and the
//! AES-CBC, ECB and CFB paths of the local bcrypt.dll through normal loader
//! startup, once under the ARM64 DBT and once under the interpreter. The guest
//! exit status identifies the first failed check.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::startup::{
    StartupLayout, StartupResult, run_synthetic_startup_interpreted_scheduled,
    run_synthetic_startup_scheduled,
};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};

const BUDGET: usize = 2_000_000;
const QUANTUM: usize = 1024;

fn build_guest(engine: &str) -> PathBuf {
    let output = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cng-cipher-{engine}-{}", std::process::id()));
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/compat_fixtures/build-cng-cipher-guest.sh");
    let build = Command::new("sh")
        .arg(script)
        .arg(&output)
        .output()
        .expect("build the original CNG cipher guest");
    assert!(
        build.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    output.join("cng-cipher-guest.exe")
}

fn run(interpreted: bool) -> StartupResult {
    let engine = if interpreted { "interpreter" } else { "dbt" };
    let bytes = std::fs::read(build_guest(engine)).unwrap();
    let probe = probe_pe_bytes(&bytes, &ProbeConfig::default()).unwrap();
    assert_eq!(probe.import_error, None);
    assert!(
        probe.imports.iter().any(|entry| entry.dll == "bcrypt.dll"),
        "fixture imports bcrypt.dll"
    );
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_4000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let start = if interpreted {
        run_synthetic_startup_interpreted_scheduled
    } else {
        run_synthetic_startup_scheduled
    };
    let result = start(
        &bytes,
        layout,
        registry,
        Arc::clone(&state),
        BUDGET,
        QUANTUM,
        |_| {},
    )
    .unwrap_or_else(|error| panic!("{engine}: {error:#}"));
    assert_eq!(
        (result.execution.exit_reason, state.exit_status()),
        (ExitReason::ProcessExit(0), Some(0)),
        "{engine} must pass every CNG witness check"
    );
    result
}

#[test]
fn compiled_cng_cipher_guest_passes_on_the_arm64_dbt() {
    assert!(run(false).dbt_metrics.native_bytes_emitted > 0);
}

#[test]
fn compiled_cng_cipher_guest_passes_on_the_interpreter() {
    assert_eq!(run(true).dbt_metrics.native_bytes_emitted, 0);
}
