// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio Compression Manager (`msacm32.dll`) through the guest import table.
//!
//! The G.711 expectations come from `tests/acm_oracle.py`, which derives them
//! from the ITU-T G.711 tables and never runs the Rust code. The ADPCM and
//! resampling checks use this service only, so they measure the loader path.

mod support;

use support::*;

const ACM: &str = "msacm32.dll";
const KERNEL32: &str = "kernel32.dll";

const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "VirtualAlloc"),
    (ACM, "acmGetVersion"),
    (ACM, "acmMetrics"),
    (ACM, "acmFormatSuggest"),
    (ACM, "acmStreamOpen"),
    (ACM, "acmStreamClose"),
    (ACM, "acmStreamSize"),
    (ACM, "acmStreamPrepareHeader"),
    (ACM, "acmStreamUnprepareHeader"),
    (ACM, "acmStreamConvert"),
];

const FORMAT_SOURCE: u64 = SCRATCH;
const FORMAT_DEST: u64 = SCRATCH + 0x40;
const HEADER: u64 = SCRATCH + 0x80;
const HANDLE_OUT: u64 = SCRATCH + 0x160;
const SIZE_OUT: u64 = SCRATCH + 0x168;
const SOURCE: u64 = SCRATCH + 0x200;
const DEST: u64 = SCRATCH + 0xC00;
const SUGGESTED: u64 = SCRATCH + 0x1C0;

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_ALAW: u16 = 0x0006;
const WAVE_FORMAT_MULAW: u16 = 0x0007;
const WAVE_FORMAT_IMA_ADPCM: u16 = 0x0011;
const MMSYSERR_NOERROR: u64 = 0;
const ACMSTREAMHEADER_SIZE: u32 = 144;

const VECTORS: &str = include_str!("vectors/acm_g711.txt");

fn write_format(
    memory: &mut xenora_loader::memory::GuestMemory,
    address: u64,
    tag: u16,
    channels: u16,
    rate: u32,
    block_align: u16,
    bits: u16,
) {
    memory.write_u16(address, tag).unwrap();
    memory.write_u16(address + 2, channels).unwrap();
    memory.write_u32(address + 4, rate).unwrap();
    memory
        .write_u32(address + 8, rate * u32::from(block_align))
        .unwrap();
    memory.write_u16(address + 12, block_align).unwrap();
    memory.write_u16(address + 14, bits).unwrap();
    memory.write_u16(address + 16, 0).unwrap();
}

fn open_stream(guest: &mut Guest) -> u64 {
    guest.memory.write_bytes(HANDLE_OUT, &[0; 8]).unwrap();
    let result = guest.call(
        "acmStreamOpen",
        &[HANDLE_OUT, FORMAT_SOURCE, FORMAT_DEST, 0, 0, 0, 0],
    );
    assert_eq!(result, MMSYSERR_NOERROR);
    guest.u64_at(HANDLE_OUT)
}

fn prepare(guest: &mut Guest, handle: u64, source_bytes: u32, dest_bytes: u32) {
    guest
        .memory
        .write_bytes(HEADER, &[0; ACMSTREAMHEADER_SIZE as usize])
        .unwrap();
    guest
        .memory
        .write_u32(HEADER, ACMSTREAMHEADER_SIZE)
        .unwrap();
    guest.memory.write_u64(HEADER + 16, SOURCE).unwrap();
    guest.memory.write_u32(HEADER + 24, source_bytes).unwrap();
    guest.memory.write_u64(HEADER + 40, DEST).unwrap();
    guest.memory.write_u32(HEADER + 48, dest_bytes).unwrap();
    let result = guest.call(
        "acmStreamPrepareHeader",
        &[handle, HEADER, u64::from(ACMSTREAMHEADER_SIZE), 0],
    );
    assert_eq!(result, MMSYSERR_NOERROR);
}

fn convert(guest: &mut Guest, handle: u64, source_bytes: u32, dest_bytes: u32) -> u32 {
    prepare(guest, handle, source_bytes, dest_bytes);
    let result = guest.call("acmStreamConvert", &[handle, HEADER, 0]);
    assert_eq!(result, MMSYSERR_NOERROR);
    guest.u32_at(HEADER + 52)
}

fn oracle_lines(kind: &str) -> Vec<(u8, i16)> {
    VECTORS
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            if parts.next()? != kind {
                return None;
            }
            let code = parts.next()?.parse().ok()?;
            let sample = parts.next()?.parse().ok()?;
            Some((code, sample))
        })
        .collect()
}

fn companded_matches_the_oracle(tag: u16, kind: &str) {
    let vectors = oracle_lines(kind);
    let mut guest = Guest::new(IMPORTS, &[]);
    write_format(&mut guest.memory, FORMAT_SOURCE, tag, 1, 8000, 1, 8);
    write_format(
        &mut guest.memory,
        FORMAT_DEST,
        WAVE_FORMAT_PCM,
        1,
        8000,
        2,
        16,
    );
    let handle = open_stream(&mut guest);
    let codes: Vec<u8> = vectors.iter().map(|(code, _)| *code).collect();
    guest.memory.write_bytes(SOURCE, &codes).unwrap();
    let written = convert(&mut guest, handle, codes.len() as u32, 256);
    assert_eq!(written as usize, codes.len() * 2);
    for (index, (_, expected)) in vectors.iter().enumerate() {
        let actual = guest.u16_at(DEST + 2 * index as u64) as i16;
        assert_eq!(
            actual, *expected,
            "{kind} code {} decoded to {actual}",
            index
        );
    }
    assert_eq!(guest.call("acmStreamClose", &[handle, 0]), MMSYSERR_NOERROR);
}

#[test]
fn mulaw_to_pcm_matches_the_python_oracle() {
    companded_matches_the_oracle(WAVE_FORMAT_MULAW, "mulaw");
}

#[test]
fn alaw_to_pcm_matches_the_python_oracle() {
    companded_matches_the_oracle(WAVE_FORMAT_ALAW, "alaw");
}

#[test]
fn ima_stereo_split_conversion_equals_one_call() {
    const FRAMES_PER_BLOCK: usize = 1 + (512 - 8) * 2 / 2;
    const BLOCKS: usize = 3;
    let frames = FRAMES_PER_BLOCK * BLOCKS;
    let samples: Vec<i16> = (0..frames * 2)
        .map(|index| ((index as f64 * 0.09).sin() * 12_000.0) as i16)
        .collect();
    let mut pcm = vec![0u8; samples.len() * 2];
    for (index, sample) in samples.iter().enumerate() {
        pcm[2 * index..2 * index + 2].copy_from_slice(&sample.to_le_bytes());
    }

    let mut guest = Guest::new(IMPORTS, &[]);
    // PCM 16-bit stereo to IMA ADPCM stereo.
    write_format(
        &mut guest.memory,
        FORMAT_SOURCE,
        WAVE_FORMAT_PCM,
        2,
        8000,
        4,
        16,
    );
    write_format(
        &mut guest.memory,
        FORMAT_DEST,
        WAVE_FORMAT_IMA_ADPCM,
        2,
        8000,
        512,
        4,
    );
    let encoder = open_stream(&mut guest);
    guest.memory.write_bytes(SOURCE, &pcm).unwrap();
    let encoded_bytes = convert(&mut guest, encoder, pcm.len() as u32, 2048);
    assert_eq!(encoded_bytes as usize, BLOCKS * 512);
    let mut encoded = vec![0u8; encoded_bytes as usize];
    guest.memory.read_bytes(DEST, &mut encoded).unwrap();
    assert_eq!(
        guest.call("acmStreamClose", &[encoder, 0]),
        MMSYSERR_NOERROR
    );

    // Decode the whole block stream in one call, then block by block.
    write_format(
        &mut guest.memory,
        FORMAT_SOURCE,
        WAVE_FORMAT_IMA_ADPCM,
        2,
        8000,
        512,
        4,
    );
    write_format(
        &mut guest.memory,
        FORMAT_DEST,
        WAVE_FORMAT_PCM,
        2,
        8000,
        4,
        16,
    );
    let whole = open_stream(&mut guest);
    guest.memory.write_bytes(SOURCE, &encoded).unwrap();
    let whole_bytes = convert(&mut guest, whole, encoded.len() as u32, 1024);
    assert_eq!(whole_bytes as usize, frames * 4);
    let mut expected = vec![0u8; whole_bytes as usize];
    guest.memory.read_bytes(DEST, &mut expected).unwrap();
    assert_eq!(guest.call("acmStreamClose", &[whole, 0]), MMSYSERR_NOERROR);

    let split = open_stream(&mut guest);
    let mut collected = Vec::new();
    for block in 0..BLOCKS {
        let start = block * 512;
        guest
            .memory
            .write_bytes(SOURCE, &encoded[start..start + 512])
            .unwrap();
        let written = convert(&mut guest, split, 512, 1024);
        assert_eq!(written as usize, FRAMES_PER_BLOCK * 4);
        let mut part = vec![0u8; written as usize];
        guest.memory.read_bytes(DEST, &mut part).unwrap();
        collected.extend(part);
    }
    assert_eq!(collected, expected);
    assert_eq!(guest.call("acmStreamClose", &[split, 0]), MMSYSERR_NOERROR);
}

#[test]
fn pcm_resampling_keeps_the_tone_above_the_crate_threshold() {
    const FRAMES: usize = 1024;
    const FREQUENCY: f64 = 1000.0;
    let samples: Vec<i16> = (0..FRAMES)
        .map(|index| {
            (0.5 * (2.0 * std::f64::consts::PI * FREQUENCY * index as f64 / 44_100.0).sin()
                * 32_767.0) as i16
        })
        .collect();
    let mut pcm = vec![0u8; FRAMES * 2];
    for (index, sample) in samples.iter().enumerate() {
        pcm[2 * index..2 * index + 2].copy_from_slice(&sample.to_le_bytes());
    }

    let mut guest = Guest::new(IMPORTS, &[]);
    write_format(
        &mut guest.memory,
        FORMAT_SOURCE,
        WAVE_FORMAT_PCM,
        1,
        44_100,
        2,
        16,
    );
    write_format(
        &mut guest.memory,
        FORMAT_DEST,
        WAVE_FORMAT_PCM,
        1,
        48_000,
        2,
        16,
    );
    let handle = open_stream(&mut guest);
    guest.memory.write_bytes(SOURCE, &pcm).unwrap();
    let written = convert(&mut guest, handle, pcm.len() as u32, 4096);
    assert!(written > 0);
    let mut output = vec![0u8; written as usize];
    guest.memory.read_bytes(DEST, &mut output).unwrap();
    let frames = output.len() / 2;
    assert!(frames > 1000, "only {frames} frames");
    let mut signal = 0.0f64;
    let mut noise = 0.0f64;
    for index in 64..frames - 64 {
        let value =
            i16::from_le_bytes([output[2 * index], output[2 * index + 1]]) as f64 / 32_768.0;
        let ideal = 0.5 * (2.0 * std::f64::consts::PI * FREQUENCY * index as f64 / 48_000.0).sin();
        signal += ideal * ideal;
        let delta = value - ideal;
        noise += delta * delta;
    }
    let snr = 10.0 * (signal / noise).log10();
    println!("44.1 kHz to 48 kHz SNR: {snr:.2} dB");
    assert!(snr > 45.0, "SNR fell to {snr:.2} dB");
    assert_eq!(guest.call("acmStreamClose", &[handle, 0]), MMSYSERR_NOERROR);
}

#[test]
fn format_suggestion_answers_sixteen_bit_pcm() {
    let mut guest = Guest::new(IMPORTS, &[]);
    write_format(
        &mut guest.memory,
        FORMAT_SOURCE,
        WAVE_FORMAT_MULAW,
        1,
        8000,
        1,
        8,
    );
    guest.memory.write_bytes(SUGGESTED, &[0; 40]).unwrap();
    let result = guest.call("acmFormatSuggest", &[FORMAT_SOURCE, SUGGESTED, 40, 0]);
    assert_eq!(result, MMSYSERR_NOERROR);
    assert_eq!(guest.u16_at(SUGGESTED), WAVE_FORMAT_PCM);
    assert_eq!(guest.u16_at(SUGGESTED + 2), 1);
    assert_eq!(guest.u32_at(SUGGESTED + 4), 8000);
    assert_eq!(guest.u16_at(SUGGESTED + 14), 16);

    // The one built-in driver opens and closes.
    guest.memory.write_bytes(HANDLE_OUT, &[0; 8]).unwrap();
    assert_eq!(
        guest.call("acmDriverOpen", &[HANDLE_OUT, 0, 0]),
        MMSYSERR_NOERROR
    );
    let driver = guest.u64_at(HANDLE_OUT);
    assert_eq!(guest.call("acmDriverClose", &[driver, 0]), MMSYSERR_NOERROR);

    // The version and the stream size answers are documented constants.
    assert_eq!(guest.call("acmGetVersion", &[]), 0x0400_0000);
    assert_eq!(
        guest.call("acmMetrics", &[0, 50, SIZE_OUT]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(SIZE_OUT), 40);
    assert_eq!(guest.u32_at(SIZE_OUT), 40);

    // A stream of µ-Law to PCM answers its destination size.
    write_format(
        &mut guest.memory,
        FORMAT_DEST,
        WAVE_FORMAT_PCM,
        1,
        8000,
        2,
        16,
    );
    let handle = open_stream(&mut guest);
    assert_eq!(
        guest.call("acmStreamSize", &[handle, 64, SIZE_OUT, 0]),
        MMSYSERR_NOERROR
    );
    assert_eq!(guest.u32_at(SIZE_OUT), 128);
    assert_eq!(guest.call("acmStreamClose", &[handle, 0]), MMSYSERR_NOERROR);
    assert_eq!(guest.call("acmStreamClose", &[handle, 0]), 5);
}
