// SPDX-License-Identifier: GPL-3.0-or-later

//! Hyperion tier-2 locked-atomic and persistent-cache witness. Four guest
//! threads stress LOCK XADD and LOCK CMPXCHG in deterministic patterns while
//! the harness runs the witness interpreted, translated at quantum
//! boundaries and on 2/4 parallel workers. The final group re-executes the
//! witness against one on-disk JIT cache directory: the cold and warm runs
//! must produce identical outcomes, with the warm run additionally proving
//! inside the engine-level tests that restored blocks are verified hits.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use xenora_loader::cpu::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
    run_synthetic_startup_scheduled_parallel, run_synthetic_startup_scheduled_parallel_with_budget,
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
            .join(format!("hyperion-lse-{}", std::process::id()));
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/compat_fixtures/build-hyperion-lse-parallel-cache.sh");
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
    std::fs::read(output.join("hyperion-lse-parallel-cache.exe")).unwrap()
}

fn imports() -> (Arc<ServicesState>, ImportRegistry) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    (state, imports)
}

fn finish(
    result: Result<xenora_loader::startup::StartupResult, Box<dyn std::error::Error>>,
) -> (ExitReason, usize) {
    let result = result.expect("start the lse witness");
    (
        result.execution.exit_reason,
        result.execution.instructions_executed,
    )
}

fn run_dbt(bytes: &[u8], quantum: usize) -> (ExitReason, usize) {
    let (state, imports) = imports();
    finish(run_synthetic_startup_scheduled(
        bytes,
        LAYOUT,
        imports,
        Arc::clone(&state),
        400_000_000,
        quantum,
        |_| {},
    ))
}

fn run_interpreted(bytes: &[u8]) -> (ExitReason, usize) {
    let (state, imports) = imports();
    finish(run_synthetic_startup_interpreted_scheduled(
        bytes,
        LAYOUT,
        imports,
        Arc::clone(&state),
        400_000_000,
        64,
        |_| {},
    ))
}

fn run_parallel(bytes: &[u8], workers: usize) -> (ExitReason, usize) {
    let (state, imports) = imports();
    finish(run_synthetic_startup_scheduled_parallel(
        bytes,
        LAYOUT,
        imports,
        Arc::clone(&state),
        400_000_000,
        64,
        workers,
        |_| {},
    ))
}

fn run_parallel_cached(bytes: &[u8], workers: usize, cache: &Path) -> (ExitReason, usize) {
    let (state, imports) = imports();
    finish(run_synthetic_startup_scheduled_parallel_with_budget(
        bytes,
        LAYOUT,
        imports,
        Arc::clone(&state),
        400_000_000,
        64,
        workers,
        xenora_loader::pe::DEFAULT_MAPPED_IMAGE_BUDGET,
        Some(cache),
        |_| {},
    ))
}

#[test]
fn lse_witness_passes_interpreted_translated_and_parallel() {
    let bytes = fixture();
    let (exit, instructions) = run_interpreted(&bytes);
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
    for workers in [2, 4] {
        let (exit, instructions) = run_parallel(&bytes, workers);
        assert_eq!(
            exit,
            ExitReason::ProcessExit(0),
            "parallel workers {workers}; {instructions} guest instructions"
        );
    }
}

#[test]
fn lse_witness_cold_and_warm_cache_runs_are_identical() {
    let bytes = fixture();
    let root =
        std::env::temp_dir().join(format!("xenora-hyperion-lse-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let cold = run_parallel_cached(&bytes, 4, &root);
    let warm = run_parallel_cached(&bytes, 4, &root);
    assert_eq!(cold.0, ExitReason::ProcessExit(0), "cold run");
    // The witness's output is its exit status: every total is verified inside
    // the guest. Parallel turn-taking makes the host-side instruction count
    // scheduling-dependent, so it is not part of the compared output.
    assert_eq!(
        cold.0, warm.0,
        "the warm cache run must reproduce the cold run's output exactly"
    );
    std::fs::remove_dir_all(&root).unwrap();
}
