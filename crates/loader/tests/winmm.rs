// SPDX-License-Identifier: GPL-3.0-or-later

//! Multimedia time, timer, joystick and wave-device services, called by
//! translated guest code through a bound import table.
//!
//! Expected values come from the public `timeapi.h`, `joystickapi.h` and
//! `mmeapi.h` documentation, the Microsoft x64 calling convention and the
//! injected clock, not from the handlers.

mod support;

use std::sync::Arc;
use support::*;
use xenora_loader::cpu::ExitReason;
use xenora_loader::services::{Clock, JoystickState, MockClock, ServicesState};

const WINMM: &str = "winmm.dll";
const TICKS_PER_MILLI: u64 = 10_000;
const TIME_PERIODIC: u64 = 0x0000_0001;
/// Written by the timer callback: its five arguments and its call count.
const LOG: u64 = SCRATCH + 0x100;

const IMPORTS: &[(&str, &str)] = &[
    (WINMM, "timeGetTime"),
    (WINMM, "timeGetSystemTime"),
    (WINMM, "timeGetDevCaps"),
    (WINMM, "timeBeginPeriod"),
    (WINMM, "timeEndPeriod"),
    (WINMM, "timeSetEvent"),
    (WINMM, "timeKillEvent"),
    (WINMM, "joyGetPosEx"),
    (WINMM, "waveOutGetNumDevs"),
    (WINMM, "waveInGetNumDevs"),
    (WINMM, "midiOutGetNumDevs"),
    (WINMM, "midiInGetNumDevs"),
    (WINMM, "auxGetNumDevs"),
    (WINMM, "waveOutOpen"),
    (WINMM, "waveOutClose"),
    (WINMM, "waveOutPrepareHeader"),
    (WINMM, "waveOutUnprepareHeader"),
    (WINMM, "waveOutWrite"),
    (WINMM, "waveOutGetPosition"),
    (WINMM, "waveOutPause"),
    (WINMM, "waveOutRestart"),
    (WINMM, "waveOutReset"),
    (WINMM, "waveOutGetVolume"),
    (WINMM, "waveOutSetVolume"),
    (WINMM, "waveOutGetDevCapsW"),
    (WINMM, "waveOutGetErrorTextW"),
    (WINMM, "waveInOpen"),
    (WINMM, "waveInClose"),
    (WINMM, "waveInPrepareHeader"),
    (WINMM, "waveInUnprepareHeader"),
    (WINMM, "waveInAddBuffer"),
    (WINMM, "waveInStart"),
    (WINMM, "waveInStop"),
    (WINMM, "waveInReset"),
    (WINMM, "waveInGetPosition"),
    (WINMM, "mmioOpenW"),
    (WINMM, "mmioClose"),
    (WINMM, "mmioDescend"),
    (WINMM, "mmioAscend"),
    (WINMM, "mmioRead"),
    (WINMM, "mmioSeek"),
    (WINMM, "mmioGetInfo"),
    (WINMM, "mmioSetInfo"),
    (WINMM, "mmioAdvance"),
    (WINMM, "mmioStringToFOURCCW"),
];

fn guest(routines: &[Vec<u8>]) -> (Guest, Arc<MockClock>) {
    let clock = Arc::new(MockClock::new(0));
    let state = ServicesState::new(Arc::clone(&clock) as Arc<dyn Clock>);
    (Guest::with_state(IMPORTS, routines, state), clock)
}

/// `void CALLBACK TimeProc(UINT uTimerID, UINT uMsg, DWORD_PTR dwUser,
/// DWORD_PTR dw1, DWORD_PTR dw2)`: store every argument in `LOG`, count the
/// call and return. `dw2` is the fifth Win64 stack argument.
fn timer_routine() -> Vec<u8> {
    let mut code = vec![0x48, 0xB8]; // mov rax, LOG
    code.extend_from_slice(&LOG.to_le_bytes());
    code.extend_from_slice(&[
        0x48, 0x89, 0x08, // mov [rax], rcx
        0x48, 0x89, 0x50, 0x08, // mov [rax+8], rdx
        0x4C, 0x89, 0x40, 0x10, // mov [rax+16], r8
        0x4C, 0x89, 0x48, 0x18, // mov [rax+24], r9
        0x48, 0x8B, 0x4C, 0x24, 0x28, // mov rcx, [rsp+40]
        0x48, 0x89, 0x48, 0x20, // mov [rax+32], rcx
        0x48, 0xFF, 0x40, 0x28, // inc qword [rax+40]
        0xC3, // ret
    ]);
    code
}

#[test]
fn clock_milliseconds_follow_the_injected_clock() {
    let (mut guest, clock) = guest(&[]);
    assert_eq!(guest.call("timeGetTime", &[]), 0);
    clock.advance(10 * TICKS_PER_MILLI);
    assert_eq!(guest.call("timeGetTime", &[]), 10);
    clock.advance(990 * TICKS_PER_MILLI);
    assert_eq!(guest.call("timeGetTime", &[]), 1000);
    // The counter is monotone modulo 2^32 milliseconds.
    clock.advance((u64::from(u32::MAX) + 1 - 1000) * TICKS_PER_MILLI);
    assert_eq!(guest.call("timeGetTime", &[]), 0);
}

#[test]
fn system_time_and_device_caps_use_the_documented_layout() {
    let (mut guest, clock) = guest(&[]);
    clock.advance(3 * TICKS_PER_MILLI);
    assert_eq!(guest.call("timeGetSystemTime", &[SCRATCH, 4]), 129);
    assert_eq!(guest.call("timeGetSystemTime", &[SCRATCH, 8]), 0);
    assert_eq!(guest.u32_at(SCRATCH), 1); // TIME_MS
    assert_eq!(guest.u32_at(SCRATCH + 4), 3); // u.ms
    // A larger buffer still receives the eight documented bytes.
    assert_eq!(guest.call("timeGetSystemTime", &[SCRATCH + 0x20, 12]), 0);
    assert_eq!(guest.u32_at(SCRATCH + 0x20), 1);
    assert_eq!(guest.u32_at(SCRATCH + 0x24), 3);
    assert!(matches!(
        guest.fails("timeGetSystemTime", &[SCRATCH + 0xFFC, 12]),
        ExitReason::MemoryFault(_)
    ));

    assert_eq!(guest.call("timeGetDevCaps", &[SCRATCH + 0x40, 4]), 97);
    assert_eq!(guest.call("timeGetDevCaps", &[SCRATCH + 0x40, 8]), 0);
    assert_eq!(guest.u32_at(SCRATCH + 0x40), 1); // wPeriodMin
    assert_eq!(guest.u32_at(SCRATCH + 0x44), 65_535); // wPeriodMax
    // A larger buffer is accepted, as the synthetic timer device does.
    assert_eq!(guest.call("timeGetDevCaps", &[SCRATCH + 0x40, 12]), 0);
    assert_eq!(guest.call("timeGetDevCaps", &[0, 8]), 97);
    assert!(matches!(
        guest.fails("timeGetDevCaps", &[SCRATCH + 0xFFC, 8]),
        ExitReason::MemoryFault(_)
    ));
}

#[test]
fn period_services_are_balanced_and_bounded() {
    let (mut guest, _) = guest(&[]);
    assert_eq!(guest.call("timeBeginPeriod", &[0]), 97);
    assert_eq!(guest.call("timeBeginPeriod", &[65_536]), 97);
    assert_eq!(guest.call("timeBeginPeriod", &[1]), 0);
    assert_eq!(guest.call("timeBeginPeriod", &[1]), 0);
    // Ending a period that was never begun fails.
    assert_eq!(guest.call("timeEndPeriod", &[2]), 97);
    assert_eq!(guest.call("timeEndPeriod", &[1]), 0);
    assert_eq!(guest.call("timeEndPeriod", &[1]), 0);
    assert_eq!(guest.call("timeEndPeriod", &[1]), 97);
    // The full documented 1-to-65535 millisecond range is accepted, and bits
    // above a 32-bit argument are not part of it.
    assert_eq!(guest.call("timeBeginPeriod", &[65_535]), 0);
    assert_eq!(guest.call("timeEndPeriod", &[0xFFFF_FFFF_0000_FFFF]), 0);
}

#[test]
fn multimedia_timer_calls_the_guest_callback_on_the_clock() {
    let (mut guest, clock) = guest(&[timer_routine()]);
    let id = guest.call("timeSetEvent", &[10, 10, routine(0), 0x1234, TIME_PERIODIC]);
    assert_ne!(id, 0);
    // Nothing is due before the delay has elapsed on the guest clock.
    assert_eq!(guest.call("timeGetTime", &[]), 0);
    assert_eq!(guest.u64_at(LOG + 40), 0);

    clock.advance(10 * TICKS_PER_MILLI);
    assert_eq!(guest.call("timeGetTime", &[]), 10);
    assert_eq!(guest.u64_at(LOG), id); // uTimerID
    assert_eq!(guest.u64_at(LOG + 8), 0); // uMsg: TIMER_CALLBACK_FUNCTION
    assert_eq!(guest.u64_at(LOG + 16), 0x1234); // dwUser
    assert_eq!(guest.u64_at(LOG + 24), 0); // dw1
    assert_eq!(guest.u64_at(LOG + 32), 0); // dw2
    assert_eq!(guest.u64_at(LOG + 40), 1); // one call

    // A periodic timer delivers one callback per elapsed interval.
    clock.advance(10 * TICKS_PER_MILLI);
    assert_eq!(guest.call("timeGetTime", &[]), 20);
    assert_eq!(guest.u64_at(LOG + 40), 2);

    assert_eq!(guest.call("timeKillEvent", &[id]), 0);
    assert_eq!(guest.call("timeKillEvent", &[id]), 11);
    clock.advance(10 * TICKS_PER_MILLI);
    assert_eq!(guest.call("timeGetTime", &[]), 30);
    assert_eq!(guest.u64_at(LOG + 40), 2);

    // A one-shot timer calls back once and then disappears.
    let once = guest.call("timeSetEvent", &[5, 10, routine(0), 0, 0]);
    assert_ne!(once, 0);
    clock.advance(5 * TICKS_PER_MILLI);
    assert_eq!(guest.call("timeGetTime", &[]), 35);
    assert_eq!(guest.u64_at(LOG + 40), 3);
    assert_eq!(guest.u64_at(LOG), once);
    clock.advance(10 * TICKS_PER_MILLI);
    assert_eq!(guest.call("timeGetTime", &[]), 45);
    assert_eq!(guest.u64_at(LOG + 40), 3);
    // Firing removed the one-shot timer, so killing it now fails.
    assert_eq!(guest.call("timeKillEvent", &[once]), 11);
    // A live timer can still be destroyed before it fires.
    let pending = guest.call("timeSetEvent", &[10, 10, routine(0), 0, 0]);
    assert_ne!(pending, 0);
    assert_eq!(guest.call("timeKillEvent", &[pending]), 0);

    // The documented failure is a null identifier and a delay outside range.
    assert_eq!(guest.call("timeSetEvent", &[0, 10, routine(0), 0, 0]), 0);
    assert_eq!(
        guest.call("timeSetEvent", &[10, 10, routine(0), 0, 65_536]),
        0
    );
    // Event-object callbacks and unknown flag bits are not modelled.
    assert_eq!(
        guest.call("timeSetEvent", &[10, 10, routine(0), 0, 0x10]),
        0
    );
    assert_eq!(
        guest.call("timeSetEvent", &[10, 10, routine(0), 0, 0x20]),
        0
    );
    assert_eq!(
        guest.call("timeSetEvent", &[10, 10, routine(0), 0, 0x8000]),
        0
    );

    // The callback pointer is not pre-validated, as on Windows: an invalid
    // callback is accepted and faults the guest when the timer fires.
    let invalid = guest.call("timeSetEvent", &[10, 10, 0, 0, 0]);
    assert_ne!(invalid, 0);
    clock.advance(10 * TICKS_PER_MILLI);
    assert!(matches!(
        guest.fails("timeGetTime", &[]),
        ExitReason::MemoryFault(_)
    ));

    // The timer table is bounded, and every live timer can still be killed.
    let mut ids = Vec::new();
    for _ in 0..16 {
        let id = guest.call("timeSetEvent", &[1000, 10, routine(0), 0, 0]);
        assert_ne!(id, 0);
        ids.push(id);
    }
    assert_eq!(guest.call("timeSetEvent", &[1000, 10, routine(0), 0, 0]), 0);
    for id in ids {
        assert_eq!(guest.call("timeKillEvent", &[id]), 0);
    }
}

#[test]
fn joystick_snapshots_round_trip_through_the_documented_structures() {
    let (mut guest, _) = guest(&[]);
    let snapshot = JoystickState {
        x: 100,
        y: 200,
        z: 300,
        r: 400,
        u: 500,
        v: 600,
        buttons: 0x21,
        point_of_view: 9000,
    };
    assert!(guest.state.set_joystick(0, Some(snapshot)));
    assert!(!guest.state.set_joystick(4, Some(snapshot)));

    // A null info is checked before the identifier, as Wine does.
    assert_eq!(guest.call("joyGetPosEx", &[4, 0]), 11);
    assert_eq!(guest.call("joyGetPosEx", &[1, 0]), 11);
    // The caller must set dwSize and dwFlags first.
    assert_eq!(guest.call("joyGetPosEx", &[0, SCRATCH]), 11);
    guest.memory.write_u32(SCRATCH, 52).unwrap();
    guest.memory.write_u32(SCRATCH + 4, 0xff).unwrap();
    assert_eq!(guest.call("joyGetPosEx", &[4, SCRATCH]), 165);
    assert_eq!(guest.call("joyGetPosEx", &[1, SCRATCH]), 167);

    assert_eq!(guest.call("joyGetPosEx", &[0, SCRATCH]), 0);
    assert_eq!(guest.u32_at(SCRATCH), 52);
    assert_eq!(guest.u32_at(SCRATCH + 4), 0xff); // caller flags preserved
    assert_eq!(guest.u32_at(SCRATCH + 8), 100);
    assert_eq!(guest.u32_at(SCRATCH + 12), 200);
    assert_eq!(guest.u32_at(SCRATCH + 16), 300);
    assert_eq!(guest.u32_at(SCRATCH + 20), 400);
    assert_eq!(guest.u32_at(SCRATCH + 24), 500);
    assert_eq!(guest.u32_at(SCRATCH + 28), 600);
    assert_eq!(guest.u32_at(SCRATCH + 32), 0x21);
    assert_eq!(guest.u32_at(SCRATCH + 36), 2); // count of pressed buttons
    assert_eq!(guest.u32_at(SCRATCH + 40), 9000);
    assert_eq!(guest.u32_at(SCRATCH + 48), 0);

    // A larger JOYINFOEX is accepted; the first 52 bytes are written.
    guest.memory.write_u32(SCRATCH, 56).unwrap();
    guest.memory.write_u32(SCRATCH + 4, 0xff).unwrap();
    assert_eq!(guest.call("joyGetPosEx", &[0, SCRATCH]), 0);
    assert_eq!(guest.u32_at(SCRATCH + 36), 2);
    assert_eq!(guest.call("joyGetPosEx", &[0, 0]), 11);

    // Zero flags is refused, and unsupported return flags are ignored but the
    // caller's dwFlags stays as it was.
    guest.memory.write_u32(SCRATCH + 4, 0).unwrap();
    assert_eq!(guest.call("joyGetPosEx", &[0, SCRATCH]), 11);
    guest.memory.write_u32(SCRATCH + 4, 0x801).unwrap();
    assert_eq!(guest.call("joyGetPosEx", &[0, SCRATCH]), 0);
    assert_eq!(guest.u32_at(SCRATCH + 4), 0x801);
    assert_eq!(guest.u32_at(SCRATCH + 8), 100);
    assert_eq!(guest.u32_at(SCRATCH + 12), 0);

    assert!(guest.state.set_joystick(0, None));
    assert_eq!(guest.call("joyGetPosEx", &[0, SCRATCH]), 167);
}

#[test]
fn wave_counts_report_synthetic_devices() {
    let (mut guest, _) = guest(&[]);
    assert_eq!(guest.call("waveOutGetNumDevs", &[]), 1);
    assert_eq!(guest.call("waveInGetNumDevs", &[]), 1);
    assert_eq!(guest.call("midiOutGetNumDevs", &[]), 1);
    for symbol in ["midiInGetNumDevs", "auxGetNumDevs"] {
        assert_eq!(guest.call(symbol, &[]), 0, "{symbol}");
    }
}

fn pcm_format(guest: &mut Guest) -> u64 {
    let format = SCRATCH + 0x200;
    // WAVEFORMATEX, PCM, stereo signed 16-bit, 48 kHz.
    let bytes = [
        1, 0, 2, 0, 0x80, 0xbb, 0, 0, 0, 0xee, 2, 0, 4, 0, 16, 0, 0, 0,
    ];
    guest.memory.write_bytes(format, &bytes).unwrap();
    format
}

#[test]
fn wave_output_fifo_advances_and_calls_completion() {
    let (mut guest, clock) = guest(&[timer_routine()]);
    let format = pcm_format(&mut guest);
    let output = SCRATCH + 0x220;
    let header = SCRATCH + 0x240;
    let pcm = SCRATCH + 0x300;
    let position = SCRATCH + 0x280;
    let samples = [0x00, 0x20, 0x00, 0xc0].repeat(48);
    guest.memory.write_bytes(pcm, &samples).unwrap();
    assert_eq!(
        guest.call("waveOutOpen", &[output, 0, format, SCRATCH, 0, 0x30000]),
        11
    ); // data page is not executable

    assert_eq!(
        guest.call(
            "waveOutOpen",
            &[output, 0xffff_ffff, format, routine(0), 0x1234, 0x30000]
        ),
        0
    );
    let handle = guest.u64_at(output);
    assert_ne!(handle, 0);
    assert_eq!(guest.u64_at(LOG + 8), 0x3bb); // WOM_OPEN
    assert_eq!(guest.u64_at(LOG + 16), 0x1234);
    guest.memory.write_u64(header, pcm).unwrap();
    guest
        .memory
        .write_u32(header + 8, samples.len() as u32)
        .unwrap();
    assert_eq!(guest.call("waveOutWrite", &[handle, header, 48]), 34);
    assert_eq!(guest.call("waveOutPrepareHeader", &[handle, header, 48]), 0);
    assert_eq!(guest.u32_at(header + 24), 2);
    let other_out = output + 8;
    assert_eq!(
        guest.call("waveOutOpen", &[other_out, 0, format, 0, 0, 0]),
        0
    );
    let other = guest.u64_at(other_out);
    assert_eq!(guest.call("waveOutPrepareHeader", &[other, header, 48]), 11);
    assert_eq!(
        guest.call("waveOutUnprepareHeader", &[other, header, 48]),
        11
    );
    assert_eq!(guest.call("waveOutClose", &[other]), 0);

    assert_eq!(guest.call("waveOutWrite", &[handle, header, 48]), 0);
    assert_eq!(guest.u32_at(header + 24), 18);
    assert_eq!(guest.call("waveOutClose", &[handle]), 33);
    assert_eq!(
        guest.call("waveOutUnprepareHeader", &[handle, header, 48]),
        33
    );
    clock.advance(TICKS_PER_MILLI / 2);
    guest.memory.write_u32(position, 2).unwrap(); // TIME_SAMPLES
    assert_eq!(guest.call("waveOutGetPosition", &[handle, position, 12]), 0);
    assert_eq!(guest.u32_at(position + 4), 24);
    assert_eq!(guest.call("waveOutPause", &[handle]), 0);
    clock.advance(TICKS_PER_MILLI);
    assert_eq!(guest.call("waveOutGetPosition", &[handle, position, 12]), 0);
    assert_eq!(guest.u32_at(position + 4), 24);
    assert_eq!(guest.call("waveOutRestart", &[handle]), 0);
    clock.advance(TICKS_PER_MILLI / 2);
    assert_eq!(guest.call("waveOutGetPosition", &[handle, position, 12]), 0);
    assert_eq!(guest.u32_at(position + 4), 48);
    assert_eq!(guest.u32_at(header + 24), 3);
    assert_eq!(guest.u64_at(LOG), handle);
    assert_eq!(guest.u64_at(LOG + 8), 0x3bd); // WOM_DONE
    assert_eq!(guest.u64_at(LOG + 24), header);
    assert_eq!(guest.u64_at(LOG + 40), 2);
    assert_eq!(
        guest.call("waveOutUnprepareHeader", &[handle, header, 48]),
        0
    );
    assert_eq!(guest.call("waveOutClose", &[handle]), 0);
    assert_eq!(guest.u64_at(LOG + 8), 0x3bc); // WOM_CLOSE
}

#[test]
fn wave_input_captures_synthetic_silence_and_stop_returns_partial_header() {
    let (mut guest, clock) = guest(&[]);
    let format = pcm_format(&mut guest);
    let output = SCRATCH + 0x220;
    let header = SCRATCH + 0x240;
    let pcm = SCRATCH + 0x300;
    guest.memory.write_bytes(pcm, &[0xff; 192]).unwrap();
    guest.memory.write_u64(header, pcm).unwrap();
    guest.memory.write_u32(header + 8, 192).unwrap();
    assert_eq!(guest.call("waveInOpen", &[output, 0, format, 0, 0, 0]), 0);
    let handle = guest.u64_at(output);
    assert_eq!(guest.call("waveInPrepareHeader", &[handle, header, 48]), 0);
    assert_eq!(guest.call("waveInAddBuffer", &[handle, header, 48]), 0);
    assert_eq!(guest.call("waveInStart", &[handle]), 0);
    clock.advance(TICKS_PER_MILLI / 2);
    assert_eq!(guest.call("waveInStop", &[handle]), 0);
    assert_eq!(guest.u32_at(header + 12), 96); // 24 stereo frames
    assert_eq!(guest.u32_at(header + 24), 3);
    let mut captured = [0; 192];
    guest.memory.read_bytes(pcm, &mut captured).unwrap();
    assert_eq!(&captured[..96], &[0; 96]);
    assert_eq!(&captured[96..], &[0xff; 96]);
    assert_eq!(
        guest.call("waveInUnprepareHeader", &[handle, header, 48]),
        0
    );
    assert_eq!(guest.call("waveInClose", &[handle]), 0);
}

#[test]
fn mmio_memory_navigation_checks_padding_and_parent_bounds() {
    let (mut guest, _) = guest(&[]);
    let bytes = b"RIFF\x18\0\0\0WAVEJUNK\x01\0\0\0x\0data\x02\0\0\0yz";
    let base = SCRATCH + 0x200;
    let info = SCRATCH + 0x300;
    let root = SCRATCH + 0x380;
    let chunk = SCRATCH + 0x3a0;
    let out = SCRATCH + 0x400;
    guest.memory.write_bytes(base, bytes).unwrap();
    guest
        .memory
        .write_u32(info + 4, u32::from_le_bytes(*b"MEM "))
        .unwrap();
    guest
        .memory
        .write_u32(info + 32, bytes.len() as u32)
        .unwrap();
    guest.memory.write_u64(info + 40, base).unwrap();
    let handle = guest.call("mmioOpenW", &[0, info, 0]);
    assert_ne!(handle, 0);
    guest
        .memory
        .write_u32(root + 8, u32::from_le_bytes(*b"WAVE"))
        .unwrap();
    assert_eq!(guest.call("mmioDescend", &[handle, root, 0, 0x20]), 0);
    assert_eq!(guest.u32_at(root), u32::from_le_bytes(*b"RIFF"));
    assert_eq!(guest.u32_at(root + 12), 8);
    guest
        .memory
        .write_u32(chunk, u32::from_le_bytes(*b"data"))
        .unwrap();
    assert_eq!(guest.call("mmioDescend", &[handle, chunk, root, 0x10]), 0);
    assert_eq!(guest.u32_at(chunk + 4), 2);
    assert_eq!(guest.u32_at(chunk + 12), 30);
    assert_eq!(guest.call("mmioRead", &[handle, out, 8]), 2);
    assert_eq!(
        guest.memory.read_u16(out).unwrap(),
        u16::from_le_bytes(*b"yz")
    );
    assert_eq!(guest.call("mmioAscend", &[handle, chunk, 0]), 0);
    assert_eq!(guest.call("mmioAscend", &[handle, root, 0]), 0);
    assert_eq!(guest.call("mmioSeek", &[handle, 0, 0]), 0);
    assert_eq!(guest.call("mmioGetInfo", &[handle, info, 0]), 0);
    assert_eq!(guest.u64_at(info + 48), base);
    guest.memory.write_u64(info + 48, base + 12).unwrap();
    assert_eq!(guest.call("mmioSetInfo", &[handle, info, 0]), 0);
    assert_eq!(guest.call("mmioRead", &[handle, out, 4]), 4);
    assert_eq!(guest.u32_at(out), u32::from_le_bytes(*b"JUNK"));
    assert_eq!(guest.call("mmioClose", &[handle, 0]), 0);

    // A syntactically valid root header claiming a missing last pad/data byte
    // must not let the caller search outside the supplied memory buffer.
    guest.memory.write_bytes(info, &[0; 112]).unwrap();
    guest
        .memory
        .write_u32(info + 4, u32::from_le_bytes(*b"MEM "))
        .unwrap();
    guest
        .memory
        .write_u32(info + 32, bytes.len() as u32 - 1)
        .unwrap();
    guest.memory.write_u64(info + 40, base).unwrap();
    let handle = guest.call("mmioOpenW", &[0, info, 0]);
    assert_ne!(handle, 0);
    assert_eq!(guest.call("mmioDescend", &[handle, root, 0, 0x20]), 265);
    assert_eq!(guest.call("mmioClose", &[handle, 0]), 0);
}

#[test]
fn mmio_reads_virtual_files_without_host_access() {
    let (mut guest, _) = guest(&[]);
    let bytes = b"RIFF\x0e\0\0\0WAVEdata\x02\0\0\0yz";
    guest.state.install_drive_file("sound.wav", bytes);
    let path = SCRATCH + 0x200;
    guest
        .memory
        .write_bytes(
            path,
            &"C:\\sound.wav\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    assert_eq!(guest.call("mmioOpenW", &[path, 0, 1]), 0); // read-only VFS
    let handle = guest.call("mmioOpenW", &[path, 0, 0]);
    assert_ne!(handle, 0);
    let out = SCRATCH + 0x300;
    assert_eq!(
        guest.call("mmioSeek", &[handle, (-2_i32) as u32 as u64, 2]),
        (bytes.len() - 2) as u64
    );
    assert_eq!(guest.call("mmioRead", &[handle, out, 2]), 2);
    assert_eq!(
        guest.memory.read_u16(out).unwrap(),
        u16::from_le_bytes(*b"yz")
    );
    assert_eq!(guest.call("mmioClose", &[handle, 0]), 0);
}
