// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows Multimedia (`winmm.dll`) through the guest import table.
//!
//! The wave images and the expected device output come from
//! `tests/winmm_oracle.py`, which builds them from the public RIFF and
//! WAVEFORMATEX rules, the ITU-T G.711 expansion and the documented decode
//! rule. The MIDI note state comes from the status-byte rules of the MIDI 1.0
//! wire format, and the sequencer length from the Standard MIDI File tempo map.
//! Nothing in the oracle runs the Rust code.

mod support;

use support::*;

const WINMM: &str = "winmm.dll";
const KERNEL32: &str = "kernel32.dll";

const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "VirtualAlloc"),
    (WINMM, "PlaySoundW"),
    (WINMM, "PlaySoundA"),
    (WINMM, "sndPlaySoundW"),
    (WINMM, "midiOutGetNumDevs"),
    (WINMM, "midiOutGetDevCapsW"),
    (WINMM, "midiOutOpen"),
    (WINMM, "midiOutClose"),
    (WINMM, "midiOutShortMsg"),
    (WINMM, "midiOutLongMsg"),
    (WINMM, "midiOutPrepareHeader"),
    (WINMM, "midiOutUnprepareHeader"),
    (WINMM, "midiOutReset"),
    (WINMM, "midiOutGetVolume"),
    (WINMM, "midiOutSetVolume"),
    (WINMM, "midiOutGetID"),
    (WINMM, "mixerGetNumDevs"),
    (WINMM, "mixerOpen"),
    (WINMM, "mixerClose"),
    (WINMM, "mixerGetDevCapsW"),
    (WINMM, "mixerGetLineInfoW"),
    (WINMM, "mixerGetLineControlsW"),
    (WINMM, "mixerGetControlDetailsW"),
    (WINMM, "mixerSetControlDetails"),
    (WINMM, "mciSendStringW"),
    (WINMM, "mciSendStringA"),
    (WINMM, "mciGetErrorStringW"),
    (WINMM, "mciGetErrorStringA"),
    (WINMM, "mciGetDeviceIDW"),
    (WINMM, "mciGetDeviceIDA"),
];

const SND_ASYNC: u64 = 0x0001;
const SND_MEMORY: u64 = 0x0004;
const SND_LOOP: u64 = 0x0008;
const SND_NOSTOP: u64 = 0x0010;
const SND_PURGE: u64 = 0x0040;
const SND_FILENAME: u64 = 0x0002_0000;
const SND_RESOURCE: u64 = 0x0004_0004;

const MMSYSERR_NOERROR: u64 = 0;
const MMSYSERR_INVALHANDLE: u64 = 5;
const MMSYSERR_NOTSUPPORTED: u64 = 8;
const MMSYSERR_INVALPARAM: u64 = 11;
const MIDIERR_UNPREPARED: u64 = 64;

const MCIERR_INVALID_DEVICE_ID: u64 = 257;
const MCIERR_UNRECOGNIZED_COMMAND: u64 = 261;
const MCIERR_MISSING_COMMAND_STRING: u64 = 267;
const MCIERR_PARAM_OVERFLOW: u64 = 268;
const MCIERR_BAD_INTEGER: u64 = 270;
const MCIERR_FILE_NOT_FOUND: u64 = 275;
const MCIERR_DUPLICATE_ALIAS: u64 = 289;
const MCIERR_BAD_TIME_FORMAT: u64 = 293;
const MCI_MODE_PLAY: u64 = 526;

const MIXERR_INVALCONTROL: u64 = 1025;
const MIXERR_INVALVALUE: u64 = 1026;

const MIDIHDR_SIZE: u64 = 120;
const MHDR_DONE: u32 = 0x1;
const MHDR_PREPARED: u32 = 0x2;

const VECTORS: &str = include_str!("vectors/winmm.txt");

fn wave(name: &str) -> Vec<u8> {
    for line in VECTORS.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("wav") || parts.next() != Some(name) {
            continue;
        }
        let hex = parts.next().expect("a wave image");
        let mut bytes = Vec::with_capacity(hex.len() / 2);
        for index in (0..hex.len()).step_by(2) {
            bytes.push(u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"));
        }
        return bytes;
    }
    panic!("no wave image named {name}");
}

fn expected(name: &str) -> Vec<u32> {
    for line in VECTORS.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("out") || parts.next() != Some(name) {
            continue;
        }
        return parts
            .map(|word| u32::from_str_radix(word, 16).expect("a level"))
            .collect();
    }
    panic!("no expected output named {name}");
}

fn sequencer_file() -> (Vec<u8>, u64) {
    let mut image = Vec::new();
    let mut length = 0;
    for line in VECTORS.lines() {
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("smf") => {
                let hex = parts.next().expect("a file");
                for index in (0..hex.len()).step_by(2) {
                    image.push(u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"));
                }
            }
            Some("smf-length") => {
                length = parts.next().expect("a length").parse().expect("an integer");
            }
            _ => {}
        }
    }
    (image, length)
}

fn midi_vectors() -> Vec<(u32, Vec<(u8, u8)>)> {
    let mut vectors = Vec::new();
    for line in VECTORS.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("midi") {
            continue;
        }
        let message = u32::from_str_radix(parts.next().expect("a message"), 16).expect("hex");
        let notes = parts
            .map(|word| {
                let (channel, key) = word.split_once(':').expect("channel:key");
                (
                    channel.parse().expect("a channel"),
                    u8::from_str_radix(key, 16).expect("a key"),
                )
            })
            .collect();
        vectors.push((message, notes));
    }
    vectors
}

fn write_wide_name(memory: &mut xenora_loader::memory::GuestMemory, address: u64, text: &str) {
    for (index, unit) in text.encode_utf16().enumerate() {
        memory.write_u16(address + index as u64 * 2, unit).unwrap();
    }
    memory
        .write_u16(address + text.encode_utf16().count() as u64 * 2, 0)
        .unwrap();
}

fn write_ascii_name(memory: &mut xenora_loader::memory::GuestMemory, address: u64, text: &str) {
    memory.write_bytes(address, text.as_bytes()).unwrap();
    memory.write_u8(address + text.len() as u64, 0).unwrap();
}

fn read_wide(memory: &xenora_loader::memory::GuestMemory, address: u64) -> String {
    let mut units = Vec::new();
    for index in 0..128 {
        let unit = memory.read_u16(address + index * 2).unwrap();
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16_lossy(&units)
}

fn read_ascii(memory: &xenora_loader::memory::GuestMemory, address: u64) -> String {
    let mut bytes = Vec::new();
    for index in 0..128 {
        let byte = memory.read_u8(address + index).unwrap();
        if byte == 0 {
            break;
        }
        bytes.push(byte);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Run a wide MCI command and return its code.
fn mci(guest: &mut Guest, command: &str, buffer: u64, length: u32) -> u64 {
    write_wide_name(&mut guest.memory, SCRATCH + 0x800, command);
    guest.call(
        "mciSendStringW",
        &[SCRATCH + 0x800, buffer, u64::from(length), 0],
    )
}

/// Run a narrow MCI command and return its code.
fn mci_a(guest: &mut Guest, command: &str, buffer: u64, length: u32) -> u64 {
    write_ascii_name(&mut guest.memory, SCRATCH + 0x900, command);
    guest.call(
        "mciSendStringA",
        &[SCRATCH + 0x900, buffer, u64::from(length), 0],
    )
}

fn check_queue(guest: &mut Guest, name: &str) {
    let levels = expected(name);
    let pcm = guest.state.drain_winmm_pcm(levels.len() / 2);
    assert_eq!(pcm.len(), levels.len(), "{name} frame count");
    for (index, bits) in levels.iter().enumerate() {
        assert_eq!(
            pcm[index].to_bits(),
            *bits,
            "{name} sample {index} of {}",
            levels.len()
        );
    }
}

#[test]
fn play_sound_memory_matches_the_python_oracle() {
    for name in ["pcm16", "u8", "mulaw"] {
        let image = wave(name);
        let mut guest = Guest::new(IMPORTS, &[]);
        guest.memory.write_bytes(SCRATCH, &image).unwrap();
        let played = guest.call("PlaySoundW", &[SCRATCH, 0, SND_MEMORY]);
        assert_eq!(played, 1, "{name} was refused");
        check_queue(&mut guest, name);
    }
}

#[test]
fn play_sound_file_and_purge_control_the_device_queue() {
    let image = wave("pcm16");
    let mut guest = Guest::new(IMPORTS, &[]);
    assert!(guest.state.seed_guest_file("tone.wav", &image));
    write_wide_name(&mut guest.memory, SCRATCH, "tone.wav");
    let played = guest.call("PlaySoundW", &[SCRATCH, 0, SND_FILENAME | SND_ASYNC]);
    assert_eq!(played, 1);
    check_queue(&mut guest, "pcm16");

    // A second asynchronous sound waits until the first is purged.
    assert_eq!(
        guest.call("PlaySoundW", &[SCRATCH, 0, SND_FILENAME | SND_ASYNC]),
        1
    );
    assert_eq!(guest.call("PlaySoundW", &[0, 0, SND_PURGE]), 1);
    assert!(guest.state.drain_winmm_pcm(16).is_empty());

    // The narrow entry point names the same file.
    write_ascii_name(&mut guest.memory, SCRATCH + 0x100, "tone.wav");
    assert_eq!(
        guest.call("PlaySoundA", &[SCRATCH + 0x100, 0, SND_FILENAME]),
        1
    );
    check_queue(&mut guest, "pcm16");

    // A name the drive does not hold is refused and leaves the device alone.
    write_wide_name(&mut guest.memory, SCRATCH, "missing.wav");
    assert_eq!(guest.call("PlaySoundW", &[SCRATCH, 0, SND_FILENAME]), 0);
    assert!(guest.state.drain_winmm_pcm(16).is_empty());
}

#[test]
fn play_sound_refuses_what_it_cannot_play() {
    let image = wave("u8");
    let mut guest = Guest::new(IMPORTS, &[]);
    guest.memory.write_bytes(SCRATCH, &image).unwrap();
    // A module resource needs the resource directory this service does not read.
    assert_eq!(
        guest.call("PlaySoundW", &[SCRATCH, 0x1_4000_0000, SND_MEMORY]),
        0
    );
    // A name that is neither a file nor an image is a system alias.
    assert_eq!(guest.call("PlaySoundW", &[SCRATCH, 0, 0]), 0);
    // A loop needs an asynchronous request.
    assert_eq!(
        guest.call("PlaySoundW", &[SCRATCH, 0, SND_MEMORY | SND_LOOP]),
        0
    );

    assert!(guest.state.seed_guest_file("clock.wav", &image));
    write_wide_name(&mut guest.memory, SCRATCH, "clock.wav");
    // sndPlaySound plays asynchronously by default.
    assert_eq!(guest.call("sndPlaySoundW", &[SCRATCH, 0]), 1);
    assert!(!guest.state.drain_winmm_pcm(1).is_empty());
    // The device is busy, so SND_NOSTOP refuses the next sound.
    assert_eq!(guest.call("sndPlaySoundW", &[SCRATCH, 0]), 1);
    assert_eq!(
        guest.call("sndPlaySoundW", &[SCRATCH, SND_NOSTOP]),
        0,
        "a busy device must refuse a non-stopping sound"
    );
    let queued = guest.state.drain_winmm_pcm(1024);
    assert!(!queued.is_empty());
}

#[test]
fn play_sound_resource_reads_the_guest_image() {
    let image = wave("pcm16");
    let broken = b"RIFF\x10\x00\x00\x00WAVEjunk";
    let mut guest =
        Guest::with_resources(IMPORTS, &[(2, image.as_slice()), (3, broken.as_slice())]);

    // SND_RESOURCE names the WAVE resource of the module's admitted image.
    assert_eq!(
        guest.call("PlaySoundW", &[2, BASE, SND_RESOURCE]),
        1,
        "a WAVE resource by identifier"
    );
    check_queue(&mut guest, "pcm16");

    // A missing identifier is the documented failed call, with no sound.
    assert_eq!(guest.call("PlaySoundW", &[99, BASE, SND_RESOURCE]), 0);
    assert!(guest.state.drain_winmm_pcm(16).is_empty());

    // A payload that is not a wave file is refused, not guessed.
    assert_eq!(guest.call("PlaySoundW", &[3, BASE, SND_RESOURCE]), 0);
    assert!(guest.state.drain_winmm_pcm(16).is_empty());

    // A handle that names no admitted image is refused.
    assert_eq!(
        guest.call("PlaySoundW", &[2, BASE + 0x1000, SND_RESOURCE]),
        0
    );

    // The narrow entry point resolves the same identifier.
    assert_eq!(guest.call("PlaySoundA", &[2, BASE, SND_RESOURCE]), 1);
    check_queue(&mut guest, "pcm16");

    // A null module handle names the main image, as it does on Windows.
    assert_eq!(guest.call("PlaySoundW", &[2, 0, SND_RESOURCE]), 1);
    check_queue(&mut guest, "pcm16");
}

#[test]
fn mci_waveaudio_plays_and_reports_its_length() {
    let image = wave("pcm16");
    let mut guest = Guest::new(IMPORTS, &[]);
    assert!(guest.state.seed_guest_file("tone.wav", &image));
    let buffer = SCRATCH + 0x400;
    guest.memory.write_bytes(buffer, &[0; 128]).unwrap();

    assert_eq!(
        mci(
            &mut guest,
            "open tone.wav type waveaudio alias tone",
            buffer,
            128
        ),
        0
    );
    assert_eq!(mci(&mut guest, "status tone length", buffer, 128), 0);
    assert_eq!(read_wide(&guest.memory, buffer), "1");
    assert_eq!(mci(&mut guest, "status tone mode", buffer, 128), 0);
    assert_eq!(read_wide(&guest.memory, buffer), "530");
    assert_eq!(
        mci(&mut guest, "set tone time format milliseconds", 0, 0),
        0
    );

    write_wide_name(&mut guest.memory, SCRATCH + 0x200, "tone");
    let id = guest.call("mciGetDeviceIDW", &[SCRATCH + 0x200]);
    assert_ne!(id, 0);

    // Play the whole device: the 64 frames of the image.
    assert_eq!(mci(&mut guest, "play tone from 0", 0, 0), 0);
    let levels = expected("pcm16");
    let pcm = guest.state.drain_winmm_pcm(levels.len() / 2);
    assert_eq!(pcm.len(), levels.len());
    for (index, bits) in levels.iter().enumerate() {
        assert_eq!(pcm[index].to_bits(), *bits, "sample {index}");
    }
    assert_eq!(mci(&mut guest, "status tone mode", buffer, 128), 0);
    assert_eq!(read_wide(&guest.memory, buffer), MCI_MODE_PLAY.to_string());
    assert_eq!(mci(&mut guest, "status tone position", buffer, 128), 0);
    assert_eq!(read_wide(&guest.memory, buffer), "1");

    assert_eq!(mci(&mut guest, "close tone", 0, 0), 0);
    // The closed device answers the invalid identifier.
    assert_eq!(
        mci(&mut guest, "status tone length", buffer, 128),
        MCIERR_INVALID_DEVICE_ID
    );

    // The documented text comes back for a known code and not for an unknown one.
    guest.memory.write_bytes(buffer, &[0; 128]).unwrap();
    assert_eq!(
        guest.call(
            "mciGetErrorStringW",
            &[MCIERR_INVALID_DEVICE_ID, buffer, 128]
        ),
        1
    );
    assert!(read_wide(&guest.memory, buffer).contains("identifier"));
    assert_eq!(guest.call("mciGetErrorStringW", &[9999, buffer, 128]), 0);
}

#[test]
fn mci_parser_reports_the_documented_errors() {
    let image = wave("u8");
    let mut guest = Guest::new(IMPORTS, &[]);
    assert!(guest.state.seed_guest_file("chime.wav", &image));
    let buffer = SCRATCH + 0x400;
    assert_eq!(
        mci(&mut guest, "", buffer, 128),
        MCIERR_MISSING_COMMAND_STRING
    );
    assert_eq!(
        mci(&mut guest, "frobnicate chime", buffer, 128),
        MCIERR_UNRECOGNIZED_COMMAND
    );
    assert_eq!(
        mci(&mut guest, "open absent.wav type waveaudio alias a", 0, 0),
        MCIERR_FILE_NOT_FOUND
    );
    assert_eq!(
        mci(&mut guest, "open chime.wav type waveaudio alias a", 0, 0),
        0
    );
    assert_eq!(
        mci(&mut guest, "open chime.wav type waveaudio alias a", 0, 0),
        MCIERR_DUPLICATE_ALIAS
    );
    assert_eq!(mci(&mut guest, "play a from x", 0, 0), MCIERR_BAD_INTEGER);
    assert_eq!(
        mci(&mut guest, "status unknown length", buffer, 128),
        MCIERR_INVALID_DEVICE_ID
    );
    // A reply that does not fit the buffer is the documented overflow.
    assert_eq!(
        mci(&mut guest, "status a length", buffer, 1),
        MCIERR_PARAM_OVERFLOW
    );
    // The narrow command and error-text entry points answer the same way.
    assert_eq!(
        mci_a(&mut guest, "status a length", buffer, 128),
        MMSYSERR_NOERROR
    );
    assert_eq!(read_ascii(&guest.memory, buffer), "1");
    assert_eq!(
        guest.call("mciGetErrorStringA", &[MCIERR_BAD_INTEGER, buffer, 128]),
        1
    );
    assert!(read_ascii(&guest.memory, buffer).contains("integer"));
    write_ascii_name(&mut guest.memory, SCRATCH + 0x200, "a");
    assert_ne!(guest.call("mciGetDeviceIDA", &[SCRATCH + 0x200]), 0);
    write_ascii_name(&mut guest.memory, SCRATCH + 0x200, "b");
    assert_eq!(guest.call("mciGetDeviceIDA", &[SCRATCH + 0x200]), 0);
    // What the parser does not model is refused, not guessed.
    assert_eq!(
        mci(&mut guest, "set a time format bytes", 0, 0),
        MCIERR_BAD_TIME_FORMAT
    );
    assert_eq!(mci(&mut guest, "close a", 0, 0), 0);
    assert_eq!(
        mci(&mut guest, "status a length", buffer, 128),
        MCIERR_INVALID_DEVICE_ID
    );
}

#[test]
fn mci_sequencer_length_comes_from_the_tempo_map() {
    let (image, length) = sequencer_file();
    let mut guest = Guest::new(IMPORTS, &[]);
    assert!(guest.state.seed_guest_file("song.mid", &image));
    let buffer = SCRATCH + 0x400;
    assert_eq!(
        mci(
            &mut guest,
            "open song.mid type sequencer alias song",
            buffer,
            128
        ),
        0
    );
    assert_eq!(mci(&mut guest, "status song length", buffer, 128), 0);
    assert_eq!(read_wide(&guest.memory, buffer), length.to_string());
    assert_eq!(mci(&mut guest, "play song", 0, 0), 0);
    assert_eq!(mci(&mut guest, "status song mode", buffer, 128), 0);
    assert_eq!(read_wide(&guest.memory, buffer), MCI_MODE_PLAY.to_string());
    // A sequencer renders no wave samples: no bank is loaded.
    assert!(guest.state.drain_winmm_pcm(16).is_empty());
    assert_eq!(mci(&mut guest, "close song", 0, 0), 0);
}

#[test]
fn midi_out_follows_the_midi_wire_format() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let caps = SCRATCH;
    assert_eq!(guest.call("midiOutGetNumDevs", &[]), 1);
    assert_eq!(
        guest.call("midiOutGetDevCapsW", &[0, caps, 84]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u16_at(caps + 72), 1, "MOD_MIDIPORT");
    assert_eq!(guest.u16_at(caps + 74), 0, "voices");
    assert_eq!(guest.u16_at(caps + 78), 0xFFFF, "channel mask");
    assert!(read_wide(&guest.memory, caps + 8).contains("MIDI"));
    assert_eq!(
        guest.call("midiOutGetDevCapsW", &[7, caps, 84]),
        2,
        "an unknown device"
    );
    assert_eq!(
        guest.call("midiOutGetDevCapsW", &[0, caps, 40]),
        MMSYSERR_INVALPARAM
    );

    let handle_out = SCRATCH + 0x100;
    assert_eq!(guest.call("midiOutOpen", &[handle_out, 0, 0, 0]), 0);
    let handle = guest.u64_at(handle_out);
    assert_ne!(handle, 0);
    let device = SCRATCH + 0x200;
    assert_eq!(
        guest.call("midiOutGetID", &[handle, device]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(device), 0);
    assert_eq!(guest.call("midiOutSetVolume", &[handle, 0x1234_5678]), 0);
    assert_eq!(guest.call("midiOutGetVolume", &[handle, device]), 0);
    assert_eq!(guest.u32_at(device), 0x1234_5678);

    for (message, notes) in midi_vectors() {
        let code = guest.call("midiOutShortMsg", &[handle, u64::from(message)]);
        assert_eq!(code, 0, "message {message:08x}");
        assert_eq!(
            guest.state.winmm_midi_notes(),
            notes,
            "after message {message:08x}"
        );
    }
    assert_eq!(guest.call("midiOutReset", &[handle]), 0);
    assert!(guest.state.winmm_midi_notes().is_empty());

    // A message without a status byte is refused, not guessed.
    assert_eq!(
        guest.call("midiOutShortMsg", &[handle, 0x40]),
        MMSYSERR_INVALPARAM
    );
    assert_eq!(
        guest.call("midiOutShortMsg", &[99, 0x90]),
        MMSYSERR_INVALHANDLE
    );
    assert_eq!(
        guest.call("midiOutOpen", &[handle_out, 0, 0x1234, 0]),
        MMSYSERR_NOTSUPPORTED,
        "a callback this service never runs"
    );
    // The device queue is untouched by note messages.
    assert!(guest.state.drain_winmm_pcm(8).is_empty());
    assert_eq!(guest.call("midiOutClose", &[handle]), 0);
    assert_eq!(guest.call("midiOutClose", &[handle]), MMSYSERR_INVALHANDLE);
}

#[test]
fn midi_out_long_message_carries_the_header_flags() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let handle_out = SCRATCH + 0x100;
    assert_eq!(guest.call("midiOutOpen", &[handle_out, 0, 0, 0]), 0);
    let handle = guest.u64_at(handle_out);
    let header = SCRATCH + 0x200;
    let payload = SCRATCH + 0x300;
    guest.memory.write_bytes(header, &[0; 120]).unwrap();
    // F0 7E 7F 09 01 F7: a non-real-time system-exclusive message.
    guest
        .memory
        .write_bytes(payload, &[0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7])
        .unwrap();
    guest.memory.write_u64(header, payload).unwrap();
    guest.memory.write_u32(header + 8, 6).unwrap();
    assert_eq!(
        guest.call("midiOutLongMsg", &[handle, header, MIDIHDR_SIZE]),
        MIDIERR_UNPREPARED,
        "a header must be prepared first"
    );
    assert_eq!(
        guest.call("midiOutPrepareHeader", &[handle, header, MIDIHDR_SIZE]),
        0
    );
    assert_eq!(
        guest.u32_at(header + 24) & MHDR_PREPARED,
        MHDR_PREPARED,
        "MHDR_PREPARED"
    );
    assert_eq!(
        guest.call("midiOutPrepareHeader", &[handle, header, 100]),
        MMSYSERR_INVALPARAM,
        "cbmh must be the header size"
    );
    assert_eq!(
        guest.call("midiOutLongMsg", &[handle, header, MIDIHDR_SIZE]),
        0
    );
    assert_eq!(
        guest.u32_at(header + 24) & MHDR_DONE,
        MHDR_DONE,
        "MHDR_DONE after the device finished"
    );
    assert_eq!(
        guest.call("midiOutUnprepareHeader", &[handle, header, MIDIHDR_SIZE]),
        0
    );
    assert_eq!(guest.u32_at(header + 24) & MHDR_PREPARED, 0);
    assert_eq!(
        guest.call("midiOutUnprepareHeader", &[handle, header, MIDIHDR_SIZE]),
        MIDIERR_UNPREPARED
    );

    // A payload that is not one complete system-exclusive message is refused.
    guest.memory.write_bytes(payload, b"\xF0\x7E\x7F").unwrap();
    guest.memory.write_u32(header + 8, 3).unwrap();
    assert_eq!(
        guest.call("midiOutPrepareHeader", &[handle, header, MIDIHDR_SIZE]),
        0
    );
    assert_eq!(
        guest.call("midiOutLongMsg", &[handle, header, MIDIHDR_SIZE]),
        MMSYSERR_INVALPARAM
    );
    assert_eq!(guest.call("midiOutClose", &[handle]), 0);
}

#[test]
fn mixer_controls_scale_the_device_output() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let caps = SCRATCH;
    assert_eq!(guest.call("mixerGetNumDevs", &[]), 1);
    let handle_out = SCRATCH + 0x100;
    assert_eq!(guest.call("mixerOpen", &[handle_out, 0, 0, 0]), 0);
    let handle = guest.u64_at(handle_out);
    assert_eq!(
        guest.call("mixerGetDevCapsW", &[0, caps, 80]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(caps + 76), 1, "cDestinations");
    assert!(read_wide(&guest.memory, caps + 8).contains("mixer"));

    let line = SCRATCH + 0x200;
    guest.memory.write_bytes(line, &[0; 288]).unwrap();
    guest.memory.write_u32(line, 288).unwrap();
    assert_eq!(
        guest.call("mixerGetLineInfoW", &[handle, line, 0]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(line + 32), 4, "DST_SPEAKERS");
    assert_eq!(guest.u32_at(line + 44), 2, "cControls");
    assert_eq!(read_wide(&guest.memory, line + 48), "Speakers");
    assert_eq!(read_wide(&guest.memory, line + 80), "Speakers destination");

    guest.memory.write_bytes(line, &[0; 288]).unwrap();
    guest.memory.write_u32(line, 288).unwrap();
    assert_eq!(
        guest.call("mixerGetLineInfoW", &[handle, line, 1]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(line + 32), 0x1008, "SRC_WAVEOUT");
    assert_eq!(read_wide(&guest.memory, line + 48), "Wave out");
    assert_eq!(read_wide(&guest.memory, line + 80), "Wave out source");

    // The documented count query needs no control array.
    let controls = SCRATCH + 0x300;
    let array = SCRATCH + 0x400;
    let line_id = guest.u32_at(line + 12);
    guest.memory.write_bytes(controls, &[0; 32]).unwrap();
    guest.memory.write_u32(controls, 32).unwrap();
    guest.memory.write_u32(controls + 4, line_id).unwrap();
    assert_eq!(
        guest.call("mixerGetLineControlsW", &[handle, controls, 0]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(controls + 12), 2, "two controls");
    guest.memory.write_u32(controls + 12, 2).unwrap();
    guest.memory.write_u32(controls + 16, 228).unwrap();
    guest.memory.write_u64(controls + 24, array).unwrap();
    assert_eq!(
        guest.call("mixerGetLineControlsW", &[handle, controls, 0]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(array + 4), 1, "volume control");
    assert_eq!(guest.u32_at(array + 8), 0x5003_0001, "CONTROLTYPE_VOLUME");
    assert_eq!(guest.u32_at(array + 232), 2, "mute control");
    assert_eq!(guest.u32_at(array + 236), 0x2001_0002, "CONTROLTYPE_MUTE");

    let details = SCRATCH + 0x600;
    let values = SCRATCH + 0x700;
    guest.memory.write_bytes(details, &[0; 32]).unwrap();
    guest.memory.write_u32(details, 32).unwrap();
    guest.memory.write_u32(details + 4, 1).unwrap();
    guest.memory.write_u32(details + 8, 2).unwrap();
    guest.memory.write_u32(details + 16, 4).unwrap();
    guest.memory.write_u64(details + 24, values).unwrap();
    assert_eq!(
        guest.call("mixerGetControlDetailsW", &[handle, details, 0]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(values), 0xFFFF);
    assert_eq!(guest.u32_at(values + 4), 0xFFFF);

    // Half volume on every channel, then a full-scale constant frame pair.
    let image = full_scale_wave();
    guest.memory.write_bytes(SCRATCH + 0xA00, &image).unwrap();
    guest.memory.write_u32(details + 8, 1).unwrap();
    guest.memory.write_u32(values, 0x8000).unwrap();
    assert_eq!(
        guest.call("mixerSetControlDetails", &[handle, details, 0]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.state.winmm_volume(), (0x8000, 0x8000, false));
    assert_eq!(
        guest.call("PlaySoundW", &[SCRATCH + 0xA00, 0, SND_MEMORY]),
        1
    );
    let half = guest.state.drain_winmm_pcm(4);
    let gain = f32::from(0x8000u16) / f32::from(u16::MAX);
    for (index, value) in half.iter().enumerate() {
        assert!(
            (value - 0.5 * gain).abs() < 1e-4,
            "sample {index} was {value}"
        );
    }

    // Mute silences the device exactly. The first sound has four frames left.
    assert_eq!(guest.state.drain_winmm_pcm(4).len(), 8);
    guest.memory.write_u32(details + 4, 2).unwrap();
    guest.memory.write_u32(details + 8, 1).unwrap();
    guest.memory.write_u32(values, 1).unwrap();
    assert_eq!(
        guest.call("mixerSetControlDetails", &[handle, details, 0]),
        MMSYSERR_NOERROR
    );
    assert!(guest.state.winmm_volume().2);
    assert_eq!(
        guest.call("PlaySoundW", &[SCRATCH + 0xA00, 0, SND_MEMORY]),
        1
    );
    assert!(
        guest
            .state
            .drain_winmm_pcm(4)
            .iter()
            .all(|value| *value == 0.0)
    );
    assert_eq!(
        guest.call("mixerGetControlDetailsW", &[handle, details, 0]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(values), 1);

    // What the device does not have is refused with the documented codes.
    guest.memory.write_u32(details + 4, 99).unwrap();
    assert_eq!(
        guest.call("mixerSetControlDetails", &[handle, details, 0]),
        MIXERR_INVALCONTROL
    );
    guest.memory.write_u32(details + 4, 1).unwrap();
    guest.memory.write_u32(details + 8, 2).unwrap();
    guest.memory.write_u32(values, 70_000).unwrap();
    assert_eq!(
        guest.call("mixerSetControlDetails", &[handle, details, 0]),
        MIXERR_INVALVALUE
    );
    assert_eq!(
        guest.call("mixerGetControlDetailsW", &[9, details, 0]),
        MMSYSERR_INVALHANDLE
    );
    assert_eq!(
        guest.call("mixerGetControlDetailsW", &[handle, details, 1]),
        MMSYSERR_NOTSUPPORTED
    );
    assert_eq!(guest.call("mixerClose", &[handle]), 0);
    assert_eq!(guest.call("mixerClose", &[handle]), MMSYSERR_INVALHANDLE);
}

/// A 48 kHz stereo wave whose pairs are the constant sample 16384, half of full
/// scale, so the mixer gain is the only thing the level shows.
fn full_scale_wave() -> Vec<u8> {
    let frames = 8u32;
    let data: Vec<u8> = (0..frames * 2)
        .flat_map(|_| 16_384i16.to_le_bytes())
        .collect();
    let mut image = Vec::new();
    image.extend_from_slice(b"RIFF");
    image.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    image.extend_from_slice(b"WAVEfmt ");
    image.extend_from_slice(&16u32.to_le_bytes());
    image.extend_from_slice(&1u16.to_le_bytes());
    image.extend_from_slice(&2u16.to_le_bytes());
    image.extend_from_slice(&48_000u32.to_le_bytes());
    image.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
    image.extend_from_slice(&4u16.to_le_bytes());
    image.extend_from_slice(&16u16.to_le_bytes());
    image.extend_from_slice(b"data");
    image.extend_from_slice(&(data.len() as u32).to_le_bytes());
    image.extend_from_slice(&data);
    image
}
