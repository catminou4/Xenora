// SPDX-License-Identifier: GPL-3.0-or-later

//! Hyperion tier-2 original PE32+ computational witness. The guest computes
//! FMA3 matrix products, F16C conversions, a gather whose masked-off lanes
//! point exactly at NULL (no fault may raise), masked loads and stores,
//! 256-bit byte shuffles, 64-bit multiply/divide edges and sub-register
//! upper-bit preservation, checking every result inside the guest itself.
//! This harness runs the same witness through the interpreter, the DBT at
//! scheduler quantum boundaries and parallel workers, requiring the witness's
//! own success exit status in every mode.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use xenora_loader::cpu::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
    run_synthetic_startup_scheduled_parallel,
};

const LAYOUT: StartupLayout = StartupLayout {
    image_base: 0x1_4000_0000,
    stack_top: 0x2_0001_0000,
    tls_base: 0x3_0000_0000,
};

fn fixture() -> Vec<u8> {
    static OUTPUT: OnceLock<PathBuf> = OnceLock::new();
    let output = OUTPUT.get_or_init(|| {
        let output = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("hyperion-avx2-{}", std::process::id()));
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/compat_fixtures/build-hyperion-avx2-matrix-gather.sh");
        let build = Command::new("sh")
            .arg(script)
            .arg(&output)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        output
    });
    std::fs::read(output.join("hyperion-avx2-matrix-gather.exe")).unwrap()
}

fn imports() -> (Arc<ServicesState>, ImportRegistry) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    (state, imports)
}

fn run_dbt(bytes: &[u8], quantum: usize) -> (ExitReason, usize) {
    let (state, imports) = imports();
    let result = run_synthetic_startup_scheduled(
        bytes,
        LAYOUT,
        imports,
        Arc::clone(&state),
        40_000_000,
        quantum,
        |_| {},
    )
    .expect("start the hyperion witness");
    (
        result.execution.exit_reason,
        result.execution.instructions_executed,
    )
}

fn run_interpreted(bytes: &[u8], quantum: usize) -> (ExitReason, usize) {
    let (state, imports) = imports();
    let result = run_synthetic_startup_interpreted_scheduled(
        bytes,
        LAYOUT,
        imports,
        Arc::clone(&state),
        40_000_000,
        quantum,
        |_| {},
    )
    .expect("start the hyperion witness interpreted");
    (
        result.execution.exit_reason,
        result.execution.instructions_executed,
    )
}

fn run_parallel(bytes: &[u8], workers: usize) -> (ExitReason, usize) {
    let (state, imports) = imports();
    let result = run_synthetic_startup_scheduled_parallel(
        bytes,
        LAYOUT,
        imports,
        Arc::clone(&state),
        40_000_000,
        64,
        workers,
        |_| {},
    )
    .expect("start the hyperion witness in parallel");
    (
        result.execution.exit_reason,
        result.execution.instructions_executed,
    )
}

#[test]
fn hyperion_witness_passes_interpreted_and_translated_at_quantum_boundaries() {
    let bytes = fixture();
    let (exit, instructions) = run_interpreted(&bytes, 64);
    assert_eq!(
        exit,
        ExitReason::ProcessExit(0),
        "interpreter; {instructions} guest instructions"
    );
    for quantum in [1, 64] {
        let (exit, instructions) = run_dbt(&bytes, quantum);
        assert_eq!(
            exit,
            ExitReason::ProcessExit(0),
            "dbt quantum {quantum}; {instructions} guest instructions"
        );
        println!("quantum {quantum}: {instructions} guest instructions");
    }
}

#[test]
fn hyperion_witness_passes_on_parallel_workers() {
    let bytes = fixture();
    for workers in [2, 4] {
        let (exit, instructions) = run_parallel(&bytes, workers);
        assert_eq!(
            exit,
            ExitReason::ProcessExit(0),
            "parallel workers {workers}; {instructions} guest instructions"
        );
    }
}
