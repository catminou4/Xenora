// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent exact-byte and malformed-input regression checks for RIFF/WAVE.
//!
//! Expected byte layouts and integer sample mappings are constructed directly
//! from the public RIFF/WAVE field layout and signed integer scaling rules;
//! they are not produced by copying this implementation's output wholesale.

use xenora_audio_wave::{WaveEncoding, WaveError, decode_interleaved, encode_interleaved};

fn riff(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = b"WAVE".to_vec();
    for (id, payload) in chunks {
        body.extend_from_slice(*id);
        body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        body.extend_from_slice(payload);
        if payload.len() % 2 != 0 {
            body.push(0);
        }
    }
    let mut output = b"RIFF".to_vec();
    output.extend_from_slice(&(body.len() as u32).to_le_bytes());
    output.extend_from_slice(&body);
    output
}

fn format_chunk(tag: u16, channels: u16, rate: u32, bits: u16) -> Vec<u8> {
    let bytes = usize::from(bits / 8);
    let align = usize::from(channels) * bytes;
    let mut output = Vec::new();
    output.extend_from_slice(&tag.to_le_bytes());
    output.extend_from_slice(&channels.to_le_bytes());
    output.extend_from_slice(&rate.to_le_bytes());
    output.extend_from_slice(&(rate * align as u32).to_le_bytes());
    output.extend_from_slice(&(align as u16).to_le_bytes());
    output.extend_from_slice(&bits.to_le_bytes());
    output
}

fn extensible_format_chunk(channels: u16, rate: u32, bits: u16, valid: u16, mask: u32) -> Vec<u8> {
    let mut output = format_chunk(0xfffe, channels, rate, bits);
    output.extend_from_slice(&22u16.to_le_bytes());
    output.extend_from_slice(&valid.to_le_bytes());
    output.extend_from_slice(&mask.to_le_bytes());
    output.extend_from_slice(&1u16.to_le_bytes());
    output.extend_from_slice(&[
        0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
    ]);
    output
}

fn wave(format: Vec<u8>, data: Vec<u8>) -> Vec<u8> {
    riff(&[(b"fmt ", format), (b"data", data)])
}

fn assert_close(actual: f32, expected: f64) {
    let error = (f64::from(actual) - expected).abs();
    assert!(
        error <= 1.0e-7,
        "actual {actual}, expected {expected}, error {error}"
    );
}

#[test]
fn pcm16_encoder_writes_exact_canonical_riff_bytes() {
    let bytes = encode_interleaved(&[0.0, -1.0, 0.5], 1, 8_000, WaveEncoding::Pcm16).unwrap();
    let expected: Vec<u8> = vec![
        0x52, 0x49, 0x46, 0x46, 0x2a, 0x00, 0x00, 0x00, 0x57, 0x41, 0x56, 0x45, 0x66, 0x6d, 0x74,
        0x20, 0x10, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x40, 0x1f, 0x00, 0x00, 0x80, 0x3e,
        0x00, 0x00, 0x02, 0x00, 0x10, 0x00, 0x64, 0x61, 0x74, 0x61, 0x06, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x80, 0x00, 0x40,
    ];
    assert_eq!(bytes, expected);

    let decoded = decode_interleaved(&bytes).unwrap();
    assert_eq!(decoded.encoding, WaveEncoding::Pcm16);
    assert_eq!(decoded.sample_rate, 8_000);
    assert_eq!(decoded.channels, 1);
    assert_eq!(decoded.frames, 3);
    assert_eq!(decoded.samples, vec![0.0, -1.0, 0.5]);
}

#[test]
fn pcm8_pcm24_pcm32_and_float_decode_independent_vectors() {
    let pcm8 = wave(format_chunk(1, 1, 8_000, 8), vec![0, 128, 255]);
    let decoded = decode_interleaved(&pcm8).unwrap();
    assert_eq!(decoded.frames, 3);
    assert_close(decoded.samples[0], -1.0);
    assert_close(decoded.samples[1], 0.0);
    assert_close(decoded.samples[2], 127.0 / 128.0);

    let pcm24 = wave(
        format_chunk(1, 1, 8_000, 24),
        vec![0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0xff, 0xff, 0x7f],
    );
    let decoded = decode_interleaved(&pcm24).unwrap();
    assert_close(decoded.samples[0], 0.0);
    assert_close(decoded.samples[1], -1.0);
    assert_close(decoded.samples[2], 8_388_607.0 / 8_388_608.0);

    let pcm32 = wave(
        format_chunk(1, 1, 8_000, 32),
        i32::MIN
            .to_le_bytes()
            .into_iter()
            .chain(i32::MAX.to_le_bytes())
            .collect(),
    );
    let decoded = decode_interleaved(&pcm32).unwrap();
    assert_close(decoded.samples[0], -1.0);
    assert_close(decoded.samples[1], 2_147_483_647.0 / 2_147_483_648.0);

    let float = wave(
        format_chunk(3, 1, 8_000, 32),
        (-0.25f32)
            .to_le_bytes()
            .into_iter()
            .chain(0.75f32.to_le_bytes())
            .collect(),
    );
    let decoded = decode_interleaved(&float).unwrap();
    assert_eq!(decoded.samples, vec![-0.25, 0.75]);
}

#[test]
fn extensible_pcm_layout_and_channel_mask_are_preserved() {
    let format = extensible_format_chunk(2, 48_000, 16, 16, 0x3);
    let data = vec![0, 0, 0, 0];
    let bytes = wave(format, data);
    let decoded = decode_interleaved(&bytes).unwrap();
    assert_eq!(decoded.encoding, WaveEncoding::Pcm16);
    assert_eq!(decoded.channels, 2);
    assert_eq!(decoded.channel_mask, Some(0x3));
}

#[test]
fn unknown_odd_sized_chunks_are_skipped_with_padding() {
    let bytes = riff(&[
        (b"JUNK", vec![1, 2, 3]),
        (b"fmt ", format_chunk(1, 1, 8_000, 8)),
        (b"data", vec![128]),
    ]);
    let decoded = decode_interleaved(&bytes).unwrap();
    assert_eq!(decoded.samples, vec![0.0]);
}

#[test]
fn integer_encode_decode_roundtrips_use_documented_scaling() {
    for encoding in [
        WaveEncoding::Pcm8,
        WaveEncoding::Pcm16,
        WaveEncoding::Pcm24,
        WaveEncoding::Pcm32,
    ] {
        let input = [-1.0, -0.5, 0.0, 0.5, 1.0];
        let bytes = encode_interleaved(&input, 1, 48_000, encoding).unwrap();
        let decoded = decode_interleaved(&bytes).unwrap();
        let quantum = match encoding {
            WaveEncoding::Pcm8 => 1.0 / 128.0,
            WaveEncoding::Pcm16 => 1.0 / 32_768.0,
            WaveEncoding::Pcm24 => 1.0 / 8_388_608.0,
            WaveEncoding::Pcm32 => 1.0 / 2_147_483_648.0,
            WaveEncoding::Float32 => unreachable!(),
        };
        for (actual, expected) in decoded.samples.iter().zip(input) {
            assert!(
                (f64::from(*actual) - f64::from(expected)).abs() <= quantum + 1.0e-7,
                "{encoding:?}: actual {actual}, expected {expected}"
            );
        }
    }
}

#[test]
fn malformed_riff_structure_and_data_alignment_are_rejected() {
    assert_eq!(decode_interleaved(b"not wave"), Err(WaveError::InvalidRiff));

    let mut missing_pad = riff(&[(b"fmt ", format_chunk(1, 1, 8_000, 8)), (b"data", vec![0])]);
    missing_pad.pop();
    let declared_size = missing_pad.len() as u32 - 8;
    missing_pad[4..8].copy_from_slice(&declared_size.to_le_bytes());
    assert_eq!(
        decode_interleaved(&missing_pad),
        Err(WaveError::InvalidRiff)
    );

    let data_before_format = riff(&[(b"data", vec![0]), (b"fmt ", format_chunk(1, 1, 8_000, 8))]);
    assert_eq!(
        decode_interleaved(&data_before_format),
        Err(WaveError::InvalidRiff)
    );

    let mut bad_align = format_chunk(1, 1, 8_000, 16);
    bad_align[12..14].copy_from_slice(&1u16.to_le_bytes());
    let bytes = wave(bad_align, vec![0, 0]);
    assert_eq!(decode_interleaved(&bytes), Err(WaveError::MalformedFormat));

    let bytes = wave(format_chunk(1, 1, 8_000, 16), vec![0]);
    assert_eq!(decode_interleaved(&bytes), Err(WaveError::MalformedData));
}

#[test]
fn unsupported_compression_extension_widths_and_bad_masks_are_explicit() {
    let adpcm = wave(format_chunk(2, 1, 8_000, 4), Vec::new());
    assert_eq!(
        decode_interleaved(&adpcm),
        Err(WaveError::UnsupportedFormat)
    );

    let valid24_in32 = wave(extensible_format_chunk(1, 8_000, 32, 24, 0), vec![0; 4]);
    assert_eq!(
        decode_interleaved(&valid24_in32),
        Err(WaveError::UnsupportedFormat)
    );

    let bad_mask = wave(extensible_format_chunk(2, 8_000, 16, 16, 1), vec![0; 4]);
    assert_eq!(
        decode_interleaved(&bad_mask),
        Err(WaveError::MalformedFormat)
    );
}

#[test]
fn parser_rejects_bad_rates_channels_byte_rates_and_duplicate_data() {
    let mut bad_rate = format_chunk(1, 1, 7_999, 16);
    bad_rate[8..12].copy_from_slice(&(7_999u32 * 2).to_le_bytes());
    assert_eq!(
        decode_interleaved(&wave(bad_rate, vec![0, 0])),
        Err(WaveError::InvalidSampleRate)
    );

    let bad_channels = wave(format_chunk(1, 0, 8_000, 16), Vec::new());
    assert_eq!(
        decode_interleaved(&bad_channels),
        Err(WaveError::InvalidChannelCount)
    );

    let mut bad_average = format_chunk(1, 1, 8_000, 16);
    bad_average[8..12].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        decode_interleaved(&wave(bad_average, vec![0, 0])),
        Err(WaveError::MalformedFormat)
    );

    let duplicate_data = riff(&[
        (b"fmt ", format_chunk(1, 1, 8_000, 8)),
        (b"data", vec![128]),
        (b"data", vec![128]),
    ]);
    assert_eq!(
        decode_interleaved(&duplicate_data),
        Err(WaveError::InvalidRiff)
    );
}

#[test]
fn float_encode_decode_roundtrip_is_bit_exact_for_finite_values() {
    let input = [-0.0, -1.0, 0.25, 1.0, f32::MIN_POSITIVE];
    let bytes = encode_interleaved(&input, 1, 48_000, WaveEncoding::Float32).unwrap();
    let decoded = decode_interleaved(&bytes).unwrap();
    assert_eq!(decoded.samples, input);
}

#[test]
fn nonfinite_float_data_and_encoder_input_are_rejected() {
    let float = wave(
        format_chunk(3, 1, 8_000, 32),
        f32::NAN.to_le_bytes().to_vec(),
    );
    assert_eq!(decode_interleaved(&float), Err(WaveError::NonFiniteInput));
    assert_eq!(
        encode_interleaved(&[f32::INFINITY], 1, 8_000, WaveEncoding::Float32),
        Err(WaveError::NonFiniteInput)
    );
}

#[test]
fn encoder_rejects_invalid_dimensions_and_preserves_odd_pcm8_padding() {
    assert_eq!(
        encode_interleaved(&[0.0], 0, 8_000, WaveEncoding::Pcm16),
        Err(WaveError::InvalidChannelCount)
    );
    assert_eq!(
        encode_interleaved(&[0.0], 1, 7_999, WaveEncoding::Pcm16),
        Err(WaveError::InvalidSampleRate)
    );
    assert_eq!(
        encode_interleaved(&[0.0], 2, 8_000, WaveEncoding::Pcm16).err(),
        Some(WaveError::InvalidBuffer)
    );

    let bytes = encode_interleaved(&[0.0], 1, 8_000, WaveEncoding::Pcm8).unwrap();
    assert_eq!(bytes.len() & 1, 0);
    assert_eq!(*bytes.last().unwrap(), 0);
    assert_eq!(decode_interleaved(&bytes).unwrap().samples, vec![0.0]);
}
