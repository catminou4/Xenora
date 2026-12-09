// SPDX-License-Identifier: GPL-3.0-or-later

//! Behavioural tests that do not need the Python oracle: published G.711
//! signature values, round trips, refusals, resampler invariants and the
//! mixing matrix.

use xenora_audio_codecs::CodecError;
use xenora_audio_codecs::adpcm::{
    ImaChannel, MS_STANDARD_COEFFICIENTS, MsChannel, decode_ima_block, decode_ms_block,
    encode_ima_block, encode_ms_block, ima_samples_per_block, ms_samples_per_block,
};
use xenora_audio_codecs::g711::{decode_alaw, decode_mulaw, encode_alaw, encode_mulaw};
use xenora_audio_codecs::mix::{
    ChannelLayout, SPEAKER_BACK_LEFT, SPEAKER_BACK_RIGHT, SPEAKER_FRONT_CENTER, SPEAKER_FRONT_LEFT,
    SPEAKER_FRONT_RIGHT, SPEAKER_LOW_FREQUENCY, conversion_matrix, mix_interleaved,
};
use xenora_audio_codecs::pcm::{
    SampleEncoding, WAVE_FORMAT_ADPCM, WAVE_FORMAT_ALAW, WAVE_FORMAT_EXTENSIBLE,
    WAVE_FORMAT_IEEE_FLOAT, WAVE_FORMAT_IMA_ADPCM, WAVE_FORMAT_MULAW, WAVE_FORMAT_PCM, WaveFormat,
    WaveFormatKind, decode_interleaved, decode_sample, encode_interleaved, encode_sample,
};
use xenora_audio_codecs::resample::{InterleavedResampler, Resampler};

#[test]
fn g711_signature_values_match_the_recommendation() {
    // G.711 µ-law: positive and negative full scale, and the two zero codes.
    assert_eq!(decode_mulaw(0xFF), 0);
    assert_eq!(decode_mulaw(0x7F), 0);
    assert_eq!(decode_mulaw(0x80), 32_124);
    assert_eq!(decode_mulaw(0x00), -32_124);
    // A-law has no exact zero: the two zero codes decode to +8 and -8.
    assert_eq!(decode_alaw(0xD5), 8);
    assert_eq!(decode_alaw(0x55), -8);
    assert_eq!(decode_alaw(0xAA), 32_256);
    assert_eq!(decode_alaw(0x2A), -32_256);
    // Full-scale 16-bit input clips to the outer codes.
    assert_eq!(encode_mulaw(32_767), 0x80);
    assert_eq!(encode_mulaw(-32_768), 0x00);
    assert_eq!(encode_alaw(32_767), 0xAA);
    assert_eq!(encode_alaw(-32_768), 0x2A);
}

#[test]
fn g711_codecs_are_stable_and_bounded() {
    for code in 0..=u8::MAX {
        let mulaw = decode_mulaw(code);
        assert_eq!(decode_mulaw(encode_mulaw(mulaw)), mulaw);
        let alaw = decode_alaw(code);
        assert_eq!(decode_alaw(encode_alaw(alaw)), alaw);
    }
    let mut worst_mulaw = 0i32;
    let mut worst_alaw = 0i32;
    for sample in i16::MIN..=i16::MAX {
        let mulaw = i32::from(decode_mulaw(encode_mulaw(sample)));
        let alaw = i32::from(decode_alaw(encode_alaw(sample)));
        worst_mulaw = worst_mulaw.max((mulaw - i32::from(sample)).abs());
        worst_alaw = worst_alaw.max((alaw - i32::from(sample)).abs());
    }
    // The logarithmic companding error stays under a sixteenth of full scale.
    assert!(worst_mulaw < 2_048, "µ-law worst error {worst_mulaw}");
    assert!(worst_alaw < 2_048, "A-law worst error {worst_alaw}");
}

#[test]
fn g711_encoding_is_monotonic_in_the_signal() {
    let mut previous = decode_mulaw(encode_mulaw(i16::MIN));
    for sample in i16::MIN + 1..=i16::MAX {
        let current = decode_mulaw(encode_mulaw(sample));
        assert!(
            current >= previous,
            "µ-law encoding fell at {sample}: {previous} then {current}"
        );
        previous = current;
    }
    let mut previous = decode_alaw(encode_alaw(i16::MIN));
    for sample in i16::MIN + 1..=i16::MAX {
        let current = decode_alaw(encode_alaw(sample));
        assert!(current >= previous, "A-law encoding fell at {sample}");
        previous = current;
    }
}

#[test]
fn linear_pcm_round_trips_every_sixteen_bit_code() {
    let mut buffer = [0u8; 4];
    for sample in i16::MIN..=i16::MAX {
        let value = f32::from(sample) / 32_768.0;
        encode_sample(SampleEncoding::I16, value, &mut buffer).unwrap();
        assert_eq!(i16::from_le_bytes([buffer[0], buffer[1]]), sample);
        assert_eq!(
            decode_sample(SampleEncoding::I16, &[buffer[0], buffer[1]]).unwrap(),
            value
        );
    }
    for code in 0..=u8::MAX {
        let value = (i32::from(code) - 128) as f32 / 128.0;
        encode_sample(SampleEncoding::U8, value, &mut buffer).unwrap();
        assert_eq!(buffer[0], code);
        assert_eq!(decode_sample(SampleEncoding::U8, &[code]).unwrap(), value);
    }
}

#[test]
fn linear_pcm_clamps_out_of_range_samples() {
    let mut buffer = [0u8; 4];
    encode_sample(SampleEncoding::I16, 4.0, &mut buffer).unwrap();
    assert_eq!(i16::from_le_bytes([buffer[0], buffer[1]]), 32_767);
    encode_sample(SampleEncoding::I16, -4.0, &mut buffer).unwrap();
    assert_eq!(i16::from_le_bytes([buffer[0], buffer[1]]), -32_768);
    encode_sample(SampleEncoding::U8, 9.0, &mut buffer).unwrap();
    assert_eq!(buffer[0], 255);
    encode_sample(SampleEncoding::U8, -9.0, &mut buffer).unwrap();
    assert_eq!(buffer[0], 0);
    assert_eq!(
        encode_sample(SampleEncoding::I16, f32::NAN, &mut buffer),
        Err(CodecError::Format("a sample to encode is not finite"))
    );
    assert!(decode_sample(SampleEncoding::F32, &[0x00, 0x00, 0x80, 0x7F]).is_err());
}

#[test]
fn linear_pcm_buffers_round_trip() {
    let samples: Vec<f32> = (0..64)
        .map(|index| (index as f32 * 0.37).sin() * 0.9)
        .collect();
    for encoding in [
        SampleEncoding::U8,
        SampleEncoding::I16,
        SampleEncoding::I24,
        SampleEncoding::I32,
        SampleEncoding::F32,
    ] {
        let mut bytes = Vec::new();
        encode_interleaved(encoding, &samples, &mut bytes).unwrap();
        assert_eq!(bytes.len(), samples.len() * encoding.bytes());
        let mut decoded = Vec::new();
        decode_interleaved(encoding, &bytes, &mut decoded).unwrap();
        assert_eq!(decoded.len(), samples.len());
        let width = match encoding {
            SampleEncoding::U8 => 1.0 / 127.0,
            SampleEncoding::I16 => 1.0 / 32_767.0,
            SampleEncoding::I24 => 1.0 / 8_388_607.0,
            SampleEncoding::I32 => 1e-7,
            SampleEncoding::F32 => 0.0,
        };
        for (actual, expected) in decoded.iter().zip(&samples) {
            assert!(
                (actual - expected).abs() <= width,
                "{encoding:?}: {actual} vs {expected}"
            );
        }
    }
}

/// Build a `WAVEFORMATEX` header for the given tag and extension bytes.
fn wave_format(tag: u16, channels: u16, rate: u32, align: u16, bits: u16, extra: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&tag.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(align)).to_le_bytes());
    bytes.extend_from_slice(&align.to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(&(extra.len() as u16).to_le_bytes());
    bytes.extend_from_slice(extra);
    bytes
}

#[test]
fn wave_format_parses_the_modelled_encodings() {
    let pcm = wave_format(WAVE_FORMAT_PCM, 2, 48_000, 4, 16, &[]);
    let format = WaveFormat::parse(&pcm).unwrap();
    assert_eq!(format.kind, WaveFormatKind::Linear(SampleEncoding::I16));
    assert_eq!(format.frames_per_block(), 1);
    assert_eq!(format.channel_mask, 0);

    let float = wave_format(WAVE_FORMAT_IEEE_FLOAT, 1, 44_100, 4, 32, &[]);
    assert_eq!(
        WaveFormat::parse(&float).unwrap().kind,
        WaveFormatKind::Linear(SampleEncoding::F32)
    );

    for (tag, kind) in [
        (WAVE_FORMAT_MULAW, WaveFormatKind::MuLaw),
        (WAVE_FORMAT_ALAW, WaveFormatKind::ALaw),
    ] {
        let header = wave_format(tag, 1, 8_000, 1, 8, &[]);
        assert_eq!(WaveFormat::parse(&header).unwrap().kind, kind);
    }

    let mut ima = Vec::new();
    ima.extend_from_slice(&505u16.to_le_bytes());
    let header = wave_format(WAVE_FORMAT_IMA_ADPCM, 1, 44_100, 256, 4, &ima);
    let format = WaveFormat::parse(&header).unwrap();
    assert_eq!(
        format.kind,
        WaveFormatKind::ImaAdpcm {
            samples_per_block: 505
        }
    );
    assert_eq!(format.frames_per_block(), 505);

    let mut ms = Vec::new();
    ms.extend_from_slice(&500u16.to_le_bytes());
    ms.extend_from_slice(&7u16.to_le_bytes());
    for pair in MS_STANDARD_COEFFICIENTS {
        ms.extend_from_slice(&pair[0].to_le_bytes());
        ms.extend_from_slice(&pair[1].to_le_bytes());
    }
    let header = wave_format(WAVE_FORMAT_ADPCM, 1, 22_050, 256, 4, &ms);
    let format = WaveFormat::parse(&header).unwrap();
    assert_eq!(
        format.kind,
        WaveFormatKind::MsAdpcm {
            samples_per_block: 500,
            coefficients: MS_STANDARD_COEFFICIENTS
        }
    );
}

#[test]
fn extensible_headers_resolve_the_subtype_and_mask() {
    let mut extra = Vec::new();
    extra.extend_from_slice(&16u16.to_le_bytes());
    extra.extend_from_slice(&3u32.to_le_bytes());
    extra.extend_from_slice(&1u32.to_le_bytes());
    extra.extend_from_slice(&[
        0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
    ]);
    let header = wave_format(WAVE_FORMAT_EXTENSIBLE, 2, 48_000, 4, 16, &extra);
    let format = WaveFormat::parse(&header).unwrap();
    assert_eq!(format.kind, WaveFormatKind::Linear(SampleEncoding::I16));
    assert_eq!(format.channel_mask, 3);
    assert_eq!(
        ChannelLayout::from_mask(format.channel_mask, format.channels).unwrap(),
        ChannelLayout::Stereo
    );

    // A foreign SubFormat GUID is an explicit refusal.
    let mut foreign = extra.clone();
    foreign[15] = 0x01;
    let header = wave_format(WAVE_FORMAT_EXTENSIBLE, 2, 48_000, 4, 16, &foreign);
    assert!(matches!(
        WaveFormat::parse(&header),
        Err(CodecError::Unsupported(_))
    ));

    // A mask that does not name one speaker per channel is malformed.
    let mut mismatched = extra.clone();
    mismatched[4..8].copy_from_slice(&0x3Fu32.to_le_bytes());
    let header = wave_format(WAVE_FORMAT_EXTENSIBLE, 2, 48_000, 4, 16, &mismatched);
    assert!(matches!(
        WaveFormat::parse(&header),
        Err(CodecError::Format(_))
    ));

    // Narrower valid bits than the container are not modelled.
    let mut narrow = extra.clone();
    narrow[0..2].copy_from_slice(&12u16.to_le_bytes());
    let header = wave_format(WAVE_FORMAT_EXTENSIBLE, 2, 48_000, 4, 16, &narrow);
    assert!(matches!(
        WaveFormat::parse(&header),
        Err(CodecError::Unsupported(_))
    ));
}

#[test]
fn wave_format_refuses_inconsistent_blocks() {
    // A 16-bit stereo header whose block alignment is one sample.
    let header = wave_format(WAVE_FORMAT_PCM, 2, 48_000, 2, 16, &[]);
    assert!(matches!(
        WaveFormat::parse(&header),
        Err(CodecError::Format(_))
    ));
    // An IMA ADPCM header whose declared sample count disagrees with the block.
    let mut ima = Vec::new();
    ima.extend_from_slice(&500u16.to_le_bytes());
    let header = wave_format(WAVE_FORMAT_IMA_ADPCM, 1, 44_100, 256, 4, &ima);
    assert!(matches!(
        WaveFormat::parse(&header),
        Err(CodecError::Format(_))
    ));
    // An unknown tag is unsupported, not malformed.
    let header = wave_format(0x1234, 1, 8_000, 1, 8, &[]);
    assert!(matches!(
        WaveFormat::parse(&header),
        Err(CodecError::Unsupported(_))
    ));
}

fn snr_db(expected: &[i16], actual: &[i16]) -> f64 {
    let mut signal = 0.0;
    let mut noise = 0.0;
    for (expected, actual) in expected.iter().zip(actual) {
        signal += f64::from(*expected) * f64::from(*expected);
        let delta = f64::from(*actual) - f64::from(*expected);
        noise += delta * delta;
    }
    10.0 * (signal / noise.max(f64::EPSILON)).log10()
}

#[test]
fn ima_adpcm_round_trip_keeps_a_sine_recognisable() {
    for (channels, block_align) in [(1usize, 256usize), (2, 512)] {
        let frames = ima_samples_per_block(block_align, channels).unwrap();
        let mut samples = Vec::with_capacity(frames * channels);
        for frame in 0..frames {
            for channel in 0..channels {
                let frequency = 440.0 + 220.0 * channel as f64;
                let value = (0.7
                    * 32_767.0
                    * (2.0 * std::f64::consts::PI * frequency * frame as f64 / 44_100.0).sin())
                .round() as i16;
                samples.push(value);
            }
        }
        let mut encoded = Vec::new();
        encode_ima_block(&samples, channels, block_align, &mut encoded).unwrap();
        assert_eq!(encoded.len(), block_align);
        let mut decoded = Vec::new();
        decode_ima_block(&encoded, channels, &mut decoded).unwrap();
        assert_eq!(decoded.len(), samples.len());
        let quality = snr_db(&samples, &decoded);
        println!("IMA ADPCM {channels} ch SNR: {quality:.2} dB");
        assert!(quality > 15.0, "IMA ADPCM SNR fell to {quality:.2} dB");
    }
}

#[test]
fn microsoft_adpcm_round_trip_keeps_a_sine_recognisable() {
    for (channels, block_align) in [(1usize, 256usize), (2, 512)] {
        let frames = ms_samples_per_block(block_align, channels).unwrap();
        let mut samples = Vec::with_capacity(frames * channels);
        for frame in 0..frames {
            for channel in 0..channels {
                let frequency = 523.0 + 131.0 * channel as f64;
                let value = (0.6
                    * 32_767.0
                    * (2.0 * std::f64::consts::PI * frequency * frame as f64 / 22_050.0).sin())
                .round() as i16;
                samples.push(value);
            }
        }
        let mut encoded = Vec::new();
        encode_ms_block(
            &samples,
            channels,
            &MS_STANDARD_COEFFICIENTS,
            0,
            block_align,
            &mut encoded,
        )
        .unwrap();
        assert_eq!(encoded.len(), block_align);
        let mut decoded = Vec::new();
        decode_ms_block(&encoded, channels, &MS_STANDARD_COEFFICIENTS, &mut decoded).unwrap();
        assert_eq!(decoded.len(), samples.len());
        let quality = snr_db(&samples, &decoded);
        println!("Microsoft ADPCM {channels} ch SNR: {quality:.2} dB");
        assert!(
            quality > 15.0,
            "Microsoft ADPCM SNR fell to {quality:.2} dB"
        );
    }
}

#[test]
fn adpcm_codecs_refuse_malformed_blocks() {
    // IMA: a step index above the table limit.
    let mut block = vec![0u8; 256];
    block[2] = 89;
    assert!(decode_ima_block(&block, 1, &mut Vec::new()).is_err());
    // IMA: a block that is not a whole number of four-byte words per channel.
    assert!(decode_ima_block(&[0u8; 10], 1, &mut Vec::new()).is_err());
    assert!(matches!(
        ima_samples_per_block(3, 1),
        Err(CodecError::Format(_))
    ));
    assert!(matches!(
        ima_samples_per_block(256, 9),
        Err(CodecError::Unsupported(_))
    ));
    // IMA: the encoder needs exactly one block of samples.
    assert!(encode_ima_block(&[0i16; 8], 1, 256, &mut Vec::new()).is_err());
    assert!(matches!(ImaChannel::new(0, 89), Err(CodecError::Format(_))));

    // Microsoft ADPCM: a predictor index outside the coefficient table.
    let mut ms = vec![0u8; 256];
    ms[0] = 7;
    assert!(decode_ms_block(&ms, 1, &MS_STANDARD_COEFFICIENTS, &mut Vec::new()).is_err());
    // Microsoft ADPCM: a step below the documented minimum.
    let mut small = vec![0u8; 256];
    small[1] = 15;
    assert!(decode_ms_block(&small, 1, &MS_STANDARD_COEFFICIENTS, &mut Vec::new()).is_err());
    assert!(matches!(
        MsChannel::new([256, 0], 15, 0, 0),
        Err(CodecError::Format(_))
    ));
    assert!(matches!(
        ms_samples_per_block(64, 3),
        Err(CodecError::Unsupported(_))
    ));
}

fn deterministic_input(frames: usize, source: u32) -> Vec<f32> {
    (0..frames)
        .map(|frame| {
            0.6 * (2.0 * std::f64::consts::PI * 997.0 * frame as f64 / f64::from(source)).sin()
                + 0.2
                    * (2.0 * std::f64::consts::PI * 11_000.0 * frame as f64 / f64::from(source))
                        .sin()
        })
        .map(|value| value as f32)
        .collect()
}

#[test]
fn resampler_streaming_matches_one_shot_output() {
    let input = deterministic_input(2_000, 48_000);
    for (source, target) in [(48_000, 44_100), (44_100, 48_000), (48_000, 8_000)] {
        let mut one_shot = Resampler::new(source, target).unwrap();
        one_shot.push(&input).unwrap();
        let expected = one_shot.expected_output_frames() as usize;
        let mut whole = vec![0.0f32; expected];
        let mut filled = one_shot.pull(&mut whole);
        filled += one_shot.finish(&mut whole[filled..]);
        assert_eq!(filled, expected);

        let mut streamed = Resampler::new(source, target).unwrap();
        let mut chunked = Vec::new();
        for chunk in input.chunks(37) {
            streamed.push(chunk).unwrap();
            let mut scratch = vec![0.0f32; 21];
            let mut written = 0;
            loop {
                let count = streamed.pull(&mut scratch);
                chunked.extend_from_slice(&scratch[..count]);
                written += count;
                if count < scratch.len() {
                    break;
                }
            }
            let _ = written;
        }
        let remaining = streamed.expected_output_frames() as usize - chunked.len();
        let mut scratch = vec![0.0f32; remaining];
        let count = streamed.finish(&mut scratch);
        chunked.extend_from_slice(&scratch[..count]);
        assert_eq!(chunked.len(), whole.len(), "{source} -> {target} length");
        for (index, (streamed, whole)) in chunked.iter().zip(&whole).enumerate() {
            assert_eq!(
                streamed.to_bits(),
                whole.to_bits(),
                "{source} -> {target} sample {index} depends on the chunking"
            );
        }
    }
}

#[test]
fn resampler_preserves_dc_and_places_an_impulse() {
    for (source, target) in [(48_000, 48_000), (44_100, 48_000), (48_000, 8_000)] {
        let mut constant = Resampler::new(source, target).unwrap();
        constant.push(&vec![0.5f32; 512]).unwrap();
        let frames = constant.expected_output_frames() as usize;
        let mut output = vec![0.0f32; frames];
        let mut filled = constant.pull(&mut output);
        filled += constant.finish(&mut output[filled..]);
        assert_eq!(filled, frames);
        // Skip the ramp at the start and the zero-padded tail.
        let edge = (frames / 8).max(1);
        let settled = &output[edge..frames - edge];
        let worst = settled
            .iter()
            .fold(0.0f32, |worst, value| worst.max((value - 0.5).abs()));
        assert!(worst < 1e-3, "{source} -> {target} DC error {worst}");

        let mut impulse = vec![0.0f32; 512];
        impulse[100] = 1.0;
        let mut resampler = Resampler::new(source, target).unwrap();
        resampler.push(&impulse).unwrap();
        let frames = resampler.expected_output_frames() as usize;
        let mut output = vec![0.0f32; frames];
        let mut filled = resampler.pull(&mut output);
        filled += resampler.finish(&mut output[filled..]);
        assert_eq!(filled, frames);
        let peak = output
            .iter()
            .enumerate()
            .max_by(|left, right| left.1.total_cmp(right.1))
            .unwrap()
            .0;
        let expected = (100.0 * f64::from(target) / f64::from(source)).round() as usize;
        assert!(
            peak.abs_diff(expected) <= 1,
            "{source} -> {target} peak at {peak}, expected {expected}"
        );
    }
}

#[test]
fn resampler_recovers_a_pure_tone() {
    for (source, target) in [
        (44_100, 48_000),
        (48_000, 44_100),
        (48_000, 96_000),
        (96_000, 48_000),
    ] {
        let frames = 4_096;
        let frequency = 1_000.0;
        let input: Vec<f32> = (0..frames)
            .map(|frame| {
                (0.5 * (2.0 * std::f64::consts::PI * frequency * frame as f64 / f64::from(source))
                    .sin()) as f32
            })
            .collect();
        let mut resampler = Resampler::new(source, target).unwrap();
        resampler.push(&input).unwrap();
        let count = resampler.expected_output_frames() as usize;
        let mut output = vec![0.0f32; count];
        let mut filled = resampler.pull(&mut output);
        filled += resampler.finish(&mut output[filled..]);
        assert_eq!(filled, count);
        // Compare against the ideal tone at the target rate, away from the edges.
        let mut signal = 0.0f64;
        let mut noise = 0.0f64;
        for (index, value) in output.iter().enumerate().skip(128).take(count - 256) {
            let ideal = 0.5
                * (2.0 * std::f64::consts::PI * frequency * index as f64 / f64::from(target)).sin();
            signal += ideal * ideal;
            let delta = f64::from(*value) - ideal;
            noise += delta * delta;
        }
        let snr = 10.0 * (signal / noise).log10();
        println!("resampler {source} -> {target} tone SNR: {snr:.2} dB");
        assert!(snr > 45.0, "{source} -> {target} SNR fell to {snr:.2} dB");
    }
}

#[test]
fn resampler_refuses_unbounded_input() {
    assert!(matches!(
        Resampler::new(0, 48_000),
        Err(CodecError::Unsupported(_))
    ));
    assert!(matches!(
        Resampler::new(48_000, 10_000_000),
        Err(CodecError::Unsupported(_))
    ));
    let mut resampler = Resampler::new(48_000, 44_100).unwrap();
    assert!(matches!(
        resampler.push(&[f32::NAN]),
        Err(CodecError::Format(_))
    ));
    resampler.push(&[0.0; 16]).unwrap();
    let expected = resampler.expected_output_frames() as usize;
    let mut output = vec![0.0f32; expected];
    let filled = resampler.finish(&mut output);
    assert_eq!(filled, expected);
    assert!(matches!(resampler.push(&[0.0]), Err(CodecError::Format(_))));
    assert!(resampler.is_drained());
}

#[test]
fn interleaved_resampling_keeps_channels_separate() {
    let left = deterministic_input(1_000, 48_000);
    let mut interleaved = Vec::with_capacity(left.len() * 2);
    for value in &left {
        interleaved.push(*value);
        interleaved.push(0.0);
    }
    let mut resampler = InterleavedResampler::new(48_000, 24_000, 2).unwrap();
    resampler.push_interleaved(&interleaved).unwrap();
    let frames = 500;
    let mut output = vec![0.0f32; frames * 2];
    let mut written = resampler.pull_interleaved(&mut output);
    written += resampler.finish_interleaved(&mut output[written * 2..]);
    assert_eq!(written, frames);
    assert!(output.iter().skip(1).step_by(2).all(|value| *value == 0.0));
    assert!(output.iter().step_by(2).any(|value| value.abs() > 0.1));
}

#[test]
fn mixing_matrix_follows_the_documented_rules() {
    assert_eq!(ChannelLayout::Mono.channels(), 1);
    assert_eq!(ChannelLayout::Stereo.channels(), 2);
    assert_eq!(ChannelLayout::FiveOne.channels(), 6);
    assert_eq!(ChannelLayout::SevenOne.channels(), 8);
    assert_eq!(
        ChannelLayout::SevenOne.mask(),
        SPEAKER_FRONT_LEFT
            | SPEAKER_FRONT_RIGHT
            | SPEAKER_FRONT_CENTER
            | SPEAKER_LOW_FREQUENCY
            | SPEAKER_BACK_LEFT
            | SPEAKER_BACK_RIGHT
            | 0x200
            | 0x400
    );
    assert_eq!(
        ChannelLayout::from_mask(0, 2).unwrap(),
        ChannelLayout::Stereo
    );
    assert!(ChannelLayout::from_mask(0x3F, 2).is_err());

    let identity = conversion_matrix(ChannelLayout::FiveOne, ChannelLayout::FiveOne);
    for (index, weight) in identity.iter().enumerate() {
        let expected = if index % 7 == 0 { 1.0 } else { 0.0 };
        assert_eq!(*weight, expected);
    }

    let stereo = vec![0.5f32, -0.5];
    let mut mono = Vec::new();
    mix_interleaved(
        &stereo,
        ChannelLayout::Stereo,
        ChannelLayout::Mono,
        &mut mono,
    )
    .unwrap();
    assert_eq!(mono, vec![0.0]);

    let mut wider = Vec::new();
    mix_interleaved(
        &stereo,
        ChannelLayout::Stereo,
        ChannelLayout::FiveOne,
        &mut wider,
    )
    .unwrap();
    assert_eq!(wider, vec![0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);

    let mut surround = vec![0.0f32; 6];
    surround[0] = 1.0;
    surround[2] = 1.0;
    surround[4] = 1.0;
    let mut down = Vec::new();
    mix_interleaved(
        &surround,
        ChannelLayout::FiveOne,
        ChannelLayout::Stereo,
        &mut down,
    )
    .unwrap();
    let surround_gain = std::f32::consts::FRAC_1_SQRT_2;
    // Front-left, centre and back-left all contribute to the left output.
    assert!((down[0] - (1.0 + 2.0 * surround_gain)).abs() < 1e-6);
    assert!((down[1] - surround_gain).abs() < 1e-6);

    // Seven-one to five-one folds the side pair into the back pair.
    let mut seven = vec![0.0f32; 8];
    seven[6] = 1.0;
    let mut five = Vec::new();
    mix_interleaved(
        &seven,
        ChannelLayout::SevenOne,
        ChannelLayout::FiveOne,
        &mut five,
    )
    .unwrap();
    assert!((five[4] - surround_gain).abs() < 1e-6);
    assert_eq!(five[5], 0.0);

    assert!(matches!(
        mix_interleaved(
            &[0.0, 0.0, 0.0],
            ChannelLayout::Stereo,
            ChannelLayout::Mono,
            &mut Vec::new()
        ),
        Err(CodecError::Format(_))
    ));
}
