// SPDX-License-Identifier: GPL-3.0-or-later

//! ABI coverage outside the full authored PE witness. Layouts and expected
//! results are literal public Win64 values, using the production registry.

mod support;
use support::*;

const DS: &str = "dsound.dll";
const MM: &str = "winmm.dll";
const IMPORTS: &[(&str, &str)] = &[
    (DS, "DirectSoundCreate"),
    (DS, "DirectSoundCreate8"),
    (DS, "DirectSoundCaptureCreate"),
    (DS, "DirectSoundCaptureCreate8"),
    (DS, "DirectSoundEnumerateA"),
    (DS, "DirectSoundEnumerateW"),
    (DS, "DirectSoundCaptureEnumerateA"),
    (DS, "DirectSoundCaptureEnumerateW"),
    (DS, "GetDeviceID"),
    (DS, "DirectSoundFullDuplexCreate"),
    (DS, "DirectSoundFullDuplexCreate8"),
    (MM, "waveOutGetDevCapsA"),
    (MM, "waveOutGetDevCapsW"),
    (MM, "waveInGetDevCapsA"),
    (MM, "waveInGetDevCapsW"),
    (MM, "waveOutOpen"),
    (MM, "waveOutSetVolume"),
    (MM, "waveOutGetVolume"),
    (MM, "waveOutPrepareHeader"),
    (MM, "waveOutWrite"),
    (MM, "waveOutReset"),
    (MM, "waveOutClose"),
    (MM, "waveOutGetErrorTextA"),
    (MM, "waveOutGetErrorTextW"),
    (MM, "waveInOpen"),
    (MM, "waveInPrepareHeader"),
    (MM, "waveInAddBuffer"),
    (MM, "waveInReset"),
    (MM, "waveInGetPosition"),
    (MM, "waveInClose"),
    (MM, "mmioOpenA"),
    (MM, "mmioClose"),
    (MM, "mmioGetInfo"),
    (MM, "mmioAdvance"),
    (MM, "mmioRead"),
    (MM, "mmioStringToFOURCCA"),
    (MM, "mmioStringToFOURCCW"),
    ("kernel32.dll", "GetCurrentThreadId"),
    ("user32.dll", "RegisterClassExW"),
    ("user32.dll", "CreateWindowExW"),
    ("user32.dll", "DestroyWindow"),
    ("user32.dll", "PeekMessageW"),
];

fn format(guest: &mut Guest, address: u64) {
    guest
        .memory
        .write_bytes(
            address,
            &[
                1, 0, 2, 0, 0x80, 0xbb, 0, 0, 0, 0xee, 2, 0, 4, 0, 16, 0, 0, 0,
            ],
        )
        .unwrap();
}

#[test]
fn directsound_exports_and_device_ids() {
    // LPDSENUMCALLBACK: increase the count through the guest context pointer,
    // return TRUE to request the next device. No host callback is involved.
    let callback = vec![0x41, 0xff, 0x01, 0xb8, 1, 0, 0, 0, 0xc3];
    let mut guest = Guest::new(IMPORTS, &[callback]);
    let output = SCRATCH + 0x100;
    for symbol in [
        "DirectSoundCreate",
        "DirectSoundCreate8",
        "DirectSoundCaptureCreate",
        "DirectSoundCaptureCreate8",
    ] {
        assert_ne!(guest.call(symbol, &[0, 0, 0]), 0);
        assert_eq!(guest.call(symbol, &[0, output, 1]), 0x8004_0110);
        assert_eq!(guest.u64_at(output), 0);
        assert_eq!(guest.call(symbol, &[0, output, 0]), 0);
        let object = guest.u64_at(output);
        assert_ne!(object, 0);
        assert_ne!(guest.u64_at(object), 0);
    }
    for symbol in [
        "DirectSoundEnumerateA",
        "DirectSoundEnumerateW",
        "DirectSoundCaptureEnumerateA",
        "DirectSoundCaptureEnumerateW",
    ] {
        guest.memory.write_u32(output, 0).unwrap();
        assert_ne!(guest.call(symbol, &[0, output]), 0);
        assert_eq!(guest.call(symbol, &[routine(0), output]), 0);
        assert_eq!(
            guest.u32_at(output),
            2,
            "default plus one synthetic endpoint"
        );
    }
    // DSDEVID_DefaultPlayback and DSDEVID_DefaultCapture are distinct aliases.
    let playback = [
        0, 0, 0xf0, 0xde, 0x6d, 0x9c, 0xed, 0x47, 0xaa, 0xf1, 0x4d, 0xda, 0x8f, 0x2b, 0x5c, 0x03,
    ];
    let input = SCRATCH + 0x120;
    guest.memory.write_bytes(input, &playback).unwrap();
    assert_eq!(guest.call("GetDeviceID", &[input, output]), 0);
    let playback_id = guest.u64_at(output + 8);
    assert_ne!(playback_id, 0);
    guest.memory.write_u8(input, 1).unwrap();
    assert_eq!(guest.call("GetDeviceID", &[input, output]), 0);
    assert_ne!(guest.u64_at(output + 8), playback_id);
    assert_ne!(guest.call("GetDeviceID", &[0, output]), 0);
    // Public DSCBUFFERDESC and DSBUFFERDESC with no effects; full duplex must
    // either publish all three COM interface pointers or report an error.
    let pcm = SCRATCH + 0x200;
    let capture = SCRATCH + 0x240;
    let render = SCRATCH + 0x280;
    format(&mut guest, pcm);
    for desc in [capture, render] {
        guest.memory.write_bytes(desc, &[0; 40]).unwrap();
        guest.memory.write_u32(desc, 40).unwrap();
        guest.memory.write_u32(desc + 8, 1920).unwrap();
        guest.memory.write_u64(desc + 16, pcm).unwrap();
    }
    for symbol in [
        "DirectSoundFullDuplexCreate",
        "DirectSoundFullDuplexCreate8",
    ] {
        assert_eq!(
            guest.call(
                symbol,
                &[
                    0,
                    0,
                    capture,
                    render,
                    1,
                    2,
                    output,
                    output + 8,
                    output + 16,
                    0
                ]
            ),
            0
        );
        for address in [output, output + 8, output + 16] {
            assert_ne!(guest.u64_at(address), 0);
        }
    }
}

#[test]
fn wave_caps_volume_and_reset() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let addr = SCRATCH + 0x100;
    for (symbol, size, channels) in [
        ("waveOutGetDevCapsA", 52, 44),
        ("waveOutGetDevCapsW", 84, 76),
        ("waveInGetDevCapsA", 48, 44),
        ("waveInGetDevCapsW", 80, 76),
    ] {
        assert_eq!(guest.call(symbol, &[1, addr, size]), 2);
        assert_eq!(guest.call(symbol, &[0, addr, size]), 0);
        assert_eq!(guest.u16_at(addr + channels), 2);
    }
    let pcm = SCRATCH + 0x200;
    format(&mut guest, pcm);
    assert_eq!(guest.call("waveOutOpen", &[addr, 0, pcm, 0, 0, 0]), 0);
    let output = guest.u64_at(addr);
    assert_eq!(guest.call("waveOutSetVolume", &[output, 0x4000_8000]), 0);
    assert_eq!(guest.call("waveOutGetVolume", &[output, addr]), 0);
    assert_eq!(guest.u32_at(addr), 0x4000_8000);
    assert_eq!(guest.call("waveOutGetErrorTextA", &[34, addr + 8, 4]), 0);
    assert_eq!(guest.u32_at(addr + 8), u32::from_le_bytes(*b"Buf\0"));
    assert_eq!(guest.call("waveOutGetErrorTextW", &[34, addr + 8, 4]), 0);
    assert_eq!(guest.u16_at(addr + 8), u16::from(b'B'));
    assert_eq!(guest.u16_at(addr + 14), 0);
    assert_ne!(
        guest.call("waveOutGetErrorTextA", &[0xffff, addr + 8, 4]),
        0
    );
    let header = SCRATCH + 0x240;
    guest.memory.write_u64(header, SCRATCH + 0x400).unwrap();
    guest.memory.write_u32(header + 8, 192).unwrap();
    assert_eq!(guest.call("waveOutPrepareHeader", &[output, header, 48]), 0);
    assert_eq!(guest.call("waveOutWrite", &[output, header, 48]), 0);
    assert_eq!(guest.call("waveOutReset", &[output]), 0);
    assert_eq!(guest.u32_at(header + 24), 3);
    assert_eq!(guest.call("waveOutClose", &[output]), 0);
    assert_eq!(guest.call("waveInOpen", &[addr, 0, pcm, 0, 0, 0]), 0);
    let input = guest.u64_at(addr);
    guest.memory.write_u32(header + 24, 0).unwrap();
    assert_eq!(guest.call("waveInPrepareHeader", &[input, header, 48]), 0);
    assert_eq!(guest.call("waveInAddBuffer", &[input, header, 48]), 0);
    assert_eq!(guest.call("waveInReset", &[input]), 0);
    assert_eq!(guest.u32_at(header + 24), 3);
    guest.memory.write_u32(addr, 2).unwrap();
    assert_eq!(guest.call("waveInGetPosition", &[input, addr, 12]), 0);
    assert_eq!(guest.u32_at(addr + 4), 0);
    assert_eq!(guest.call("waveInClose", &[input]), 0);
}

#[test]
fn mmio_ansi_and_fourcc() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let text = SCRATCH + 0x100;
    guest.memory.write_bytes(text, b"fmt \0").unwrap();
    assert_eq!(
        guest.call("mmioStringToFOURCCA", &[text, 0]),
        u32::from_le_bytes(*b"fmt ") as u64
    );
    guest
        .memory
        .write_bytes(text, &[b'w', 0, b'a', 0, 0, 0])
        .unwrap();
    assert_eq!(
        guest.call("mmioStringToFOURCCW", &[text, 0x10]),
        u32::from_le_bytes(*b"WA  ") as u64
    );
    assert_eq!(guest.call("mmioStringToFOURCCW", &[0, 0]), 0);
    let info = SCRATCH + 0x200;
    let buffer = SCRATCH + 0x300;
    guest.memory.write_bytes(buffer, b"abcde").unwrap();
    guest
        .memory
        .write_u32(info + 4, u32::from_le_bytes(*b"MEM "))
        .unwrap();
    guest.memory.write_u32(info + 32, 5).unwrap();
    guest.memory.write_u64(info + 40, buffer).unwrap();
    let handle = guest.call("mmioOpenA", &[0, info, 0]);
    assert_ne!(handle, 0);
    assert_eq!(guest.call("mmioGetInfo", &[handle, info, 0]), 0);
    guest.memory.write_u64(info + 48, buffer + 2).unwrap();
    assert_eq!(guest.call("mmioAdvance", &[handle, info, 0]), 0);
    assert_eq!(guest.call("mmioRead", &[handle, text, 3]), 3);
    assert_eq!(guest.u16_at(text), u16::from_le_bytes(*b"cd"));
    assert_eq!(guest.call("mmioClose", &[handle, 0]), 0);
}

#[test]
fn wave_thread_and_window_callbacks_are_posted_to_guest_queues() {
    // A real guest window procedure accepts WM_NCCREATE and WM_CREATE.
    let mut guest = Guest::new(IMPORTS, &[vec![0xb8, 1, 0, 0, 0, 0xc3]]);
    let format_addr = SCRATCH + 0x100;
    format(&mut guest, format_addr);
    let output = SCRATCH + 0x140;
    let message = SCRATCH + 0x180;
    let class = SCRATCH + 0x200;
    let name = SCRATCH + 0x260;
    guest.memory.write_u32(class, 80).unwrap();
    guest.memory.write_u64(class + 8, routine(0)).unwrap();
    guest.memory.write_u64(class + 64, name).unwrap();
    guest
        .memory
        .write_bytes(name, &[b'W', 0, b'a', 0, b'v', 0, b'e', 0, 0, 0])
        .unwrap();
    assert_ne!(guest.call("RegisterClassExW", &[class]), 0);
    let window = guest.call(
        "CreateWindowExW",
        &[0, name, name, 0, 0, 0, 16, 16, 0, 0, 0, 0],
    );
    assert_ne!(window, 0);
    let thread = guest.call("GetCurrentThreadId", &[]);
    // Calling PeekMessage creates the thread's posted-message queue.
    assert_eq!(
        guest.call("PeekMessageW", &[message, 0, 0x3bb, 0x3bd, 1]),
        0
    );
    for (target, flags, hwnd) in [(thread, 0x20000, 0), (window, 0x10000, window)] {
        assert_eq!(
            guest.call("waveOutOpen", &[output, 0, format_addr, target, 0, flags]),
            0
        );
        let handle = guest.u64_at(output);
        assert_eq!(
            guest.call("PeekMessageW", &[message, hwnd, 0x3bb, 0x3bd, 1]),
            1
        );
        assert_eq!(guest.u64_at(message), hwnd);
        assert_eq!(guest.u32_at(message + 8), 0x3bb); // MM_WOM_OPEN
        assert_eq!(guest.u64_at(message + 16), handle);
        assert_eq!(guest.u64_at(message + 24), 0);
        let header = SCRATCH + 0x300;
        guest.memory.write_bytes(header, &[0; 48]).unwrap();
        guest.memory.write_u64(header, SCRATCH + 0x400).unwrap();
        guest.memory.write_u32(header + 8, 192).unwrap();
        assert_eq!(guest.call("waveOutPrepareHeader", &[handle, header, 48]), 0);
        assert_eq!(guest.call("waveOutWrite", &[handle, header, 48]), 0);
        assert_eq!(guest.call("waveOutReset", &[handle]), 0);
        assert_eq!(
            guest.call("PeekMessageW", &[message, hwnd, 0x3bb, 0x3bd, 1]),
            1
        );
        assert_eq!(guest.u32_at(message + 8), 0x3bd); // MM_WOM_DONE
        assert_eq!(guest.u64_at(message + 16), handle);
        assert_eq!(guest.u64_at(message + 24), header);
        assert_eq!(guest.call("waveOutClose", &[handle]), 0);
        assert_eq!(
            guest.call("PeekMessageW", &[message, hwnd, 0x3bb, 0x3bd, 1]),
            1
        );
        assert_eq!(guest.u32_at(message + 8), 0x3bc); // MM_WOM_CLOSE
        assert_eq!(guest.u64_at(message + 16), handle);
    }
    assert_eq!(guest.call("DestroyWindow", &[window]), 1);
}
