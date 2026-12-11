// SPDX-License-Identifier: GPL-3.0-or-later

//! PDB-backed dbghelp witness on both guest CPU engines: the guest plants
//! matched, mismatched and corrupt databases into the synthetic drives and
//! resolves internal symbols and source lines. The exit code is the success
//! marker 0x42 plus a failure bitset.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use xenora_loader::cpu::ExitReason;
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{ImportRegistry, MockClock, ServicesState, register_standard_services};

const EXE: &str = "dbghelp_pdb.exe";
const LAYOUT: StartupLayout = StartupLayout {
    image_base: 0x1_5000_0000,
    stack_top: 0x2_0001_0000,
    tls_base: 0x3_0000_0000,
};

fn build() -> Vec<u8> {
    let output =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("dbghelp-pdb-{}", std::process::id()));
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/pe/dbghelp-pdb");
    let build = Command::new("sh")
        .arg(source.join("build.sh"))
        .arg(&output)
        .output()
        .expect("run native fixture builder");
    assert!(
        build.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    fs::read(output.join(EXE)).unwrap()
}

fn exit_code(run: &xenora_loader::startup::StartupResult) -> u32 {
    match run.execution.exit_reason {
        ExitReason::ProcessExit(code) => code,
        ref other => panic!("the witness must exit cleanly: {other:?}"),
    }
}

fn witness() -> Vec<u8> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    CACHE.get_or_init(build).clone()
}

fn run_interpreted(exe: &[u8]) -> u32 {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let run = run_synthetic_startup_interpreted_scheduled(
        exe,
        LAYOUT,
        imports,
        Arc::clone(&state),
        20_000_000,
        64,
        |_| {},
    )
    .expect("interpreted startup");
    exit_code(&run)
}

fn run_dbt(exe: &[u8], quantum: usize) -> u32 {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let run = run_synthetic_startup_scheduled(
        exe,
        LAYOUT,
        imports,
        Arc::clone(&state),
        20_000_000,
        quantum,
        |_| {},
    )
    .expect("scheduled startup");
    exit_code(&run)
}

#[test]
fn pdb_witness_passes_on_the_interpreter() {
    let exe = witness();
    assert_eq!(run_interpreted(&exe), 0x42, "every witness check must pass");
}

#[test]
fn pdb_witness_passes_on_dbt_quantum_64() {
    let exe = witness();
    assert_eq!(run_dbt(&exe, 64), 0x42);
}

#[test]
fn pdb_witness_passes_on_dbt_quantum_1() {
    let exe = witness();
    assert_eq!(run_dbt(&exe, 1), 0x42);
}
