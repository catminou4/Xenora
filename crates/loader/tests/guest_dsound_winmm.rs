// SPDX-License-Identifier: GPL-3.0-or-later

//! Original freestanding PE32+ calls DirectSound COM vtables, WinMM and the
//! virtual drive on both guest CPU engines with the same synthetic clock.

use std::sync::Arc;
use xenora_loader::cpu::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};

fn wave_file() -> Vec<u8> {
    // One 10 ms block of literal stereo PCM16. The guest reads and plays it
    // through VFS and mmio, with a known result independent of the renderer.
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(36_u32 + 480 * 4).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt \x10\0\0\0");
    bytes.extend_from_slice(&[1, 0, 2, 0]);
    bytes.extend_from_slice(&48_000_u32.to_le_bytes());
    bytes.extend_from_slice(&192_000_u32.to_le_bytes());
    bytes.extend_from_slice(&[4, 0, 16, 0]);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(480_u32 * 4).to_le_bytes());
    for _ in 0..480 {
        bytes.extend_from_slice(&8192_i16.to_le_bytes());
        bytes.extend_from_slice(&(-4096_i16).to_le_bytes());
    }
    bytes
}

fn run(interpreted: bool, quantum: usize) -> Vec<f32> {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let wave = wave_file();
    state.install_drive_file("tone.wav", &wave);
    state.install_drive_file("bad.wav", &wave[..wave.len() - 1]);
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: 0x1_5000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let bytes = include_bytes!("../../../fixtures/pe/dsound-winmm-audio/dsound-winmm-audio.exe");
    let result = if interpreted {
        run_synthetic_startup_interpreted_scheduled(
            bytes,
            layout,
            registry,
            Arc::clone(&state),
            2_000_000,
            quantum,
            |_| {},
        )
    } else {
        run_synthetic_startup_scheduled(
            bytes,
            layout,
            registry,
            Arc::clone(&state),
            2_000_000,
            quantum,
            |_| {},
        )
    }
    .expect("start the original DirectSound/WinMM fixture");
    assert_eq!(
        result.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "guest exit code identifies the failing check in entry.c"
    );
    assert_eq!(state.legacy_audio_losses(), (0, 0));
    let pcm = state.take_legacy_audio_samples();
    assert!(pcm.len() >= 3 * 480 * 2);
    assert!(pcm.iter().all(|sample| sample.is_finite()));
    // The first source is the constant mono sample with spatial and effect
    // control configured. Its nominal amplitude is 1/4, with center balance.
    assert!(
        pcm[..960]
            .as_chunks::<2>()
            .0
            .iter()
            .all(|frame| { *frame == [0.25, 0.25] })
    );
    // The separate waveOut client sends exactly 480 known stereo frames.
    let matching_wave_frames = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .filter(|s| **s == [0.25, -0.125])
        .count();
    assert_eq!(matching_wave_frames, 480);
    assert!(!state.has_started_dsound());
    pcm
}

#[test]
fn guest_dsound_winmm_dbt_quantum_one() {
    run(false, 1);
}

#[test]
fn guest_dsound_winmm_dbt_quantum_sixty_four() {
    run(false, 64);
}

#[test]
fn guest_dsound_winmm_interpreter() {
    assert_eq!(run(true, 64), run(false, 64));
}

#[test]
fn guest_dsound_winmm_quantum_parity() {
    assert_eq!(run(false, 1), run(false, 64));
}
