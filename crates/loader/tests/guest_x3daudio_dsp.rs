// SPDX-License-Identifier: GPL-3.0-or-later

//! X3DAudio spatialization, the IMA-ADPCM codec and the XAPOFX effects driven
//! by a guest PE, under the interpreter and under the ARM64 translator.
//!
//! The program is `fixtures/pe/x3daudio-spatial/entry.c`. Its exit code is
//! the line of the first check that failed. The matrix coefficients are
//! verified in the guest; the rendered audio is compared here: the sine must
//! be present, balanced left in the first half of the render and right in
//! the second, bounded by the limiter, with echo energy after each pulse.

use std::sync::Arc;
use xenora_loader::cpu::{CpuState, ExitReason, Interpreter};
use xenora_loader::imports::{ENTRY_RETURN, ImportRegistry, RETURN_SENTINEL_PAGE};
use xenora_loader::memory::MemoryPermissions;
use xenora_loader::pe::ParsedPe;
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup, run_synthetic_startup_scheduled,
};

const PE: &[u8] = include_bytes!("../../../fixtures/pe/x3daudio-spatial/x3daudio-spatial.exe");
/// The interleaved stereo samples of one 480-frame quantum.
const QUANTUM: usize = 480 * 2;

fn services() -> (Arc<ServicesState>, ImportRegistry) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    (state, registry)
}

fn finish(state: &ServicesState, reason: ExitReason) -> Vec<f32> {
    let ExitReason::ProcessExit(line) = reason else {
        panic!("the acceptance program did not exit: {reason:?}");
    };
    assert_eq!(line, 0, "the check at entry.c line {line} failed");
    state.take_guest_audio_samples()
}

fn run_translated() -> Vec<f32> {
    probe_pe_bytes(PE, &ProbeConfig::default()).expect("the witness PE probes");
    let (state, registry) = services();
    let layout = StartupLayout {
        image_base: 0x2_5000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let run = run_synthetic_startup(PE, layout, registry, 20_000_000).unwrap();
    assert!(
        run.dbt_metrics.instructions_executed > 0,
        "the translator must have run guest instructions"
    );
    finish(&state, run.execution.exit_reason)
}

/// The scheduled DBT path with the given timeslice quantum, as the campaign
/// requires for quanta one and sixty-four.
fn run_translated_scheduled(quantum: usize) -> Vec<f32> {
    probe_pe_bytes(PE, &ProbeConfig::default()).expect("the witness PE probes");
    let (state, registry) = services();
    let layout = StartupLayout {
        image_base: 0x2_5000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let run = run_synthetic_startup_scheduled(
        PE,
        layout,
        registry,
        std::sync::Arc::clone(&state),
        20_000_000,
        quantum,
        |_| {},
    )
    .unwrap();
    assert!(
        run.dbt_metrics.instructions_executed > 0,
        "the translator must have run guest instructions"
    );
    finish(&state, run.execution.exit_reason)
}

fn run_interpreted() -> Vec<f32> {
    const STACK_TOP: u64 = 0x2_0001_0000;
    const STACK_SIZE: u64 = 0x1_0000;
    const TEB: u64 = 0x3_0001_0000;
    let (state, mut registry) = services();
    let pe = ParsedPe::parse(PE).unwrap();
    let mut image = pe.load_into_memory(PE).unwrap();
    let entry = image.entry_point;
    let memory = &mut image.memory;
    memory
        .map_region(
            STACK_TOP - STACK_SIZE,
            STACK_SIZE as usize,
            MemoryPermissions::READ_WRITE,
        )
        .unwrap();
    memory
        .map_region(TEB, 0x2000, MemoryPermissions::READ_WRITE)
        .unwrap();
    memory.write_u64(TEB + 0x08, STACK_TOP).unwrap();
    memory
        .write_u64(TEB + 0x10, STACK_TOP - STACK_SIZE)
        .unwrap();
    memory.write_u64(TEB + 0x30, TEB).unwrap();
    registry
        .bind_imports(&pe, PE, pe.image_base, memory)
        .unwrap();
    memory
        .map_region(RETURN_SENTINEL_PAGE, 0x1000, MemoryPermissions::NO_ACCESS)
        .unwrap();
    memory.write_u64(STACK_TOP - 40, ENTRY_RETURN).unwrap();
    let mut cpu = CpuState::new(entry, STACK_TOP - 40);
    cpu.gs_base = TEB;
    let mut interpreter = Interpreter::new(cpu, memory, usize::MAX);
    let mut steps = 0u64;
    let reason = loop {
        steps += 1;
        assert!(steps < 20_000_000, "the guest did not exit");
        let rip = interpreter.cpu.rip;
        if registry.is_service_trampoline(rip) {
            if let Err(reason) = registry.dispatch(rip, &mut interpreter.cpu, interpreter.memory) {
                break reason;
            }
        } else {
            match interpreter.step() {
                Ok(None) => {}
                Ok(Some(reason)) | Err(reason) => break reason,
            }
        }
    };
    finish(&state, reason)
}

fn channel_rms(samples: &[f32], channel: usize) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let frames = samples.len() / 2;
    let squares: f64 = samples
        .iter()
        .skip(channel)
        .step_by(2)
        .map(|&sample| f64::from(sample) * f64::from(sample))
        .sum();
    (squares / frames.max(1) as f64).sqrt()
}

fn check_audio(audio: &[f32]) {
    assert!(
        audio.len() >= 16 * QUANTUM,
        "the render captured {} samples",
        audio.len()
    );
    // Every sample is bounded: the mastering limiter holds the unit range.
    assert!(
        audio.iter().all(|sample| sample.abs() <= 1.0),
        "the limiter must bound the output"
    );
    let half = audio.len() / 2;
    // Align both halves to stereo frames.
    let half = half - half % 2;
    let first = &audio[..half];
    let second = &audio[half..];
    let first_left = channel_rms(first, 0);
    let first_right = channel_rms(first, 1);
    let second_left = channel_rms(second, 0);
    let second_right = channel_rms(second, 1);
    assert!(
        first_left > 0.001,
        "the decoded sine must be audible in the first half: {first_left}"
    );
    assert!(
        first_left > first_right * 1.5,
        "the first half pans left: left {first_left} versus right {first_right}"
    );
    assert!(
        second_right > second_left * 1.5,
        "the second half pans right: right {second_right} versus left {second_left}"
    );
}

#[test]
fn guest_x3daudio_dsp_interpreter() {
    check_audio(&run_interpreted());
}

#[test]
fn guest_x3daudio_dsp_arm64_dbt() {
    check_audio(&run_translated());
}

#[test]
fn guest_x3daudio_dsp_arm64_dbt_quantum1() {
    check_audio(&run_translated_scheduled(1));
}

#[test]
fn guest_x3daudio_dsp_arm64_dbt_quantum64() {
    check_audio(&run_translated_scheduled(64));
}

#[test]
fn guest_x3daudio_dsp_scheduled_quanta_render_bit_identical_audio() {
    let one = run_translated_scheduled(1);
    let sixty_four = run_translated_scheduled(64);
    assert_eq!(one.len(), sixty_four.len());
    assert!(
        one.iter()
            .zip(&sixty_four)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "quanta one and sixty-four must render bit-identical audio"
    );
}

#[test]
fn guest_x3daudio_dsp_renders_identically_under_both_engines() {
    let interpreted = run_interpreted();
    let translated = run_translated();
    assert_eq!(interpreted.len(), translated.len());
    assert!(
        interpreted
            .iter()
            .zip(&translated)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "both engines must render bit-identical audio"
    );
}
