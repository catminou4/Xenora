// SPDX-License-Identifier: GPL-3.0-or-later

//! Original XMA2 packet submitted through the XAudio2 guest ABI. The
//! independently generated analytic PCM checks the real mixer output.
//! Both guest CPU engines must produce identical results.

use std::sync::Arc;
use xenora_loader::cpu::{CpuState, ExitReason, Interpreter};
use xenora_loader::imports::{ENTRY_RETURN, ImportRegistry, RETURN_SENTINEL_PAGE};
use xenora_loader::memory::MemoryPermissions;
use xenora_loader::pe::ParsedPe;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{StartupLayout, run_synthetic_startup};

const PE: &[u8] = include_bytes!("../../../fixtures/pe/xaudio2-xma2/xaudio2-xma2.exe");
/// The interleaved stereo samples of one 480-frame quantum.
const QUANTUM: usize = 480 * 2;
/// The number of quanta the program renders.
const QUANTA: usize = 3;

fn services() -> (Arc<ServicesState>, ImportRegistry) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    (state, registry)
}

fn run_translated() -> Vec<f32> {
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
    // The stack bounds and the self pointer of the Win64 thread block.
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

/// Checks that the program passed and left nothing behind, and takes its audio.
fn finish(state: &ServicesState, reason: ExitReason) -> Vec<f32> {
    let ExitReason::ProcessExit(line) = reason else {
        panic!("the acceptance program did not exit: {reason:?}");
    };
    assert_eq!(line, 0, "the check at entry.c line {line} failed");
    let diagnostics = state.xaudio2_diagnostics();
    assert_eq!(diagnostics.engines, 0);
    assert_eq!(diagnostics.mastering_voices, 0);
    assert_eq!(diagnostics.source_voices, 0);
    assert_eq!(diagnostics.submix_voices, 0);
    assert_eq!(diagnostics.effects, 0);
    assert_eq!(diagnostics.queued_buffers, 0);
    let audio = state.guest_audio_diagnostics();
    assert_eq!(audio.failures, 0);
    assert_eq!(audio.capture_dropped_frames, 0);
    state.take_guest_audio_samples()
}

#[test]
fn guest_xma2_matches_analytic_pcm_on_both_cpu_engines() {
    let translated = run_translated();
    let interpreted = run_interpreted();
    assert_eq!(translated.len(), QUANTA * QUANTUM);
    assert_eq!(translated, interpreted);
    let raw = include_bytes!("../../xaudio2/tests/xma_vectors/stereo.f32");
    // Priming frame is omitted, then two complete 512-sample frames play.
    let expected = raw[512 * 2 * 4..].as_chunks::<4>().0.iter();
    for (index, (&actual, reference)) in translated.iter().zip(expected).enumerate() {
        let reference = f32::from_le_bytes(*reference);
        assert!(
            (reference - actual).abs() < 2e-7,
            "guest PCM sample {index}: expected {reference}, got {actual}"
        );
    }
    assert!(translated[1024 * 2..].iter().all(|&sample| sample == 0.0));
    assert!(translated.iter().any(|sample| sample.abs() > 0.001));
}

mod scheduled {
    use std::sync::Arc;

    use xenora_loader::cpu::ExitReason;
    use xenora_loader::imports::ImportRegistry;
    use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
    use xenora_loader::startup::{
        StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
    };

    const PE: &[u8] =
        include_bytes!("../../../fixtures/pe/xaudio2-xma2/xaudio2-xma2-scheduled.exe");

    fn run(interpreted: bool, quantum: usize) -> Vec<f32> {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut registry = ImportRegistry::new();
        register_standard_services(&mut registry, Arc::clone(&state));
        let layout = StartupLayout {
            image_base: 0x1_5000_0000,
            stack_top: 0x2_0001_0000,
            tls_base: 0x3_0000_0000,
        };
        let execute = if interpreted {
            run_synthetic_startup_interpreted_scheduled
        } else {
            run_synthetic_startup_scheduled
        };
        let result = execute(
            PE,
            layout,
            registry,
            Arc::clone(&state),
            1_000_000,
            quantum,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            result.execution.exit_reason,
            ExitReason::ProcessExit(0),
            "guest check failed; see scheduled.c line; {:?}",
            state.guest_audio_diagnostics()
        );
        if !interpreted {
            assert!(result.dbt_metrics.instructions_executed > 0);
        }
        let xaudio = state.xaudio2_diagnostics();
        assert_eq!(xaudio.engines, 0);
        assert_eq!(xaudio.queued_buffers, 0);
        let audio = state.guest_audio_diagnostics();
        assert_eq!(audio.failures, 1);
        assert_eq!(audio.capture_dropped_frames, 0);
        state.take_guest_audio_samples()
    }

    fn raw_samples(raw: &[u8]) -> Vec<f32> {
        raw.as_chunks::<4>()
            .0
            .iter()
            .map(|sample| f32::from_le_bytes(*sample))
            .collect()
    }

    fn expected_pcm() -> Vec<f32> {
        let stereo = raw_samples(include_bytes!("../../xaudio2/tests/xma_vectors/stereo.f32"));
        let surround = raw_samples(include_bytes!(
            "../../xaudio2/tests/xma_vectors/surround.f32"
        ));
        let mut expected = Vec::new();
        // Drop the leading priming block. Playback [0,256), then [128,1024)
        // repeats [128,256) exactly once.
        for index in (0..256).chain(128..1024) {
            expected.extend_from_slice(&stereo[(512 + index) * 2..(513 + index) * 2]);
        }
        expected.resize(3 * 480 * 2, 0.0);
        for index in 512..1536 {
            let s = &surround[index * 6..(index + 1) * 6];
            // Default matrix: FL + C/sqrt(2) + BL/sqrt(2) and corresponding
            // FR/BR pair. LFE is omitted by the documented Xenora policy.
            let gain = core::f32::consts::FRAC_1_SQRT_2;
            expected.extend_from_slice(&[
                s[0] + gain * s[2] + gain * s[4],
                s[1] + gain * s[2] + gain * s[5],
            ]);
        }
        // The third and sixth quanta pad completed playback; the final pass
        // encounters the malformed packet before producing any audio.
        expected.resize(7 * 480 * 2, 0.0);
        expected
    }

    #[test]
    fn scheduled_xma2_loops_fragments_callbacks_and_faults_under_both_engines() {
        let reference = expected_pcm();
        let dbt1 = run(false, 1);
        let dbt64 = run(false, 64);
        let interpreted = run(true, 64);
        assert_eq!(dbt1, dbt64);
        assert_eq!(dbt1, interpreted);
        assert_eq!(dbt1.len(), reference.len());
        for (index, (&actual, reference)) in dbt1.iter().zip(reference).enumerate() {
            assert!(
                actual.is_finite() && (actual - reference).abs() < 2e-7,
                "guest PCM sample {index}: expected {reference}, got {actual}"
            );
        }
    }
}
