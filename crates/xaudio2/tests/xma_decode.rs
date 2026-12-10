// SPDX-License-Identifier: GPL-3.0-or-later

//! Independently generated WMA Pro bitstreams and analytic inverse-transform
//! PCM. See xma_decode_oracle.py for source and reference derivation.

use xenora_xaudio2::xma::{Xma2Data, XmaFrame};
use xenora_xaudio2::xma_decoder::XmaDecoder;

fn compare(actual: &[f32], expected: &[u8]) {
    assert_eq!(actual.len() * 4, expected.len());
    for (index, (&actual, reference)) in actual
        .iter()
        .zip(expected.as_chunks::<4>().0.iter())
        .enumerate()
    {
        let reference = f32::from_le_bytes(*reference);
        assert!(
            actual.is_finite() && (actual - reference).abs() < 2.0e-7,
            "PCM sample {index}: expected {reference}, got {actual}"
        );
    }
    assert!(actual.iter().any(|sample| sample.abs() > 0.001));
}

fn decode(packet_bytes: &[u8], streams: usize, stream_channels: usize) -> Vec<f32> {
    let data = Xma2Data::parse(packet_bytes, streams).unwrap();
    let decoded: Vec<Vec<f32>> = data
        .streams()
        .iter()
        .map(|stream| {
            let mut decoder = XmaDecoder::new(stream_channels, 48_000).unwrap();
            stream
                .frames
                .iter()
                .flat_map(|frame| {
                    let samples = decoder.decode_frame(frame).unwrap();
                    assert_eq!(samples.len(), 512 * stream_channels);
                    samples
                })
                .collect()
        })
        .collect();
    let mut interleaved = Vec::new();
    for sample in 0..decoded[0].len() / stream_channels {
        let start = sample * stream_channels;
        for stream in &decoded {
            interleaved.extend_from_slice(&stream[start..start + stream_channels]);
        }
    }
    interleaved
}

#[test]
fn independent_mono_overlap_and_silence() {
    compare(
        &decode(include_bytes!("xma_vectors/mono.xma"), 1, 1),
        include_bytes!("xma_vectors/mono.f32"),
    );
}

#[test]
fn independent_stereo_channel_signs() {
    compare(
        &decode(include_bytes!("xma_vectors/stereo.xma"), 1, 2),
        include_bytes!("xma_vectors/stereo.f32"),
    );
}

#[test]
fn independent_all_band_stereo_coupling() {
    compare(
        &decode(include_bytes!("xma_vectors/coupled.xma"), 1, 2),
        include_bytes!("xma_vectors/coupled.f32"),
    );
}

#[test]
fn independent_five_point_one_stream_interleave() {
    compare(
        &decode(include_bytes!("xma_vectors/surround.xma"), 3, 2),
        include_bytes!("xma_vectors/surround.f32"),
    );
}

fn set_bit(frame: &mut XmaFrame, bit: usize, value: bool) {
    let mask = 1 << (7 - bit % 8);
    if value {
        frame.bytes[bit / 8] |= mask;
    } else {
        frame.bytes[bit / 8] &= !mask;
    }
}

#[test]
fn reserved_bit_and_truncated_frame_are_rejected_without_poisoning_overlap() {
    let data = Xma2Data::parse(include_bytes!("xma_vectors/mono.xma"), 1).unwrap();
    let frames = &data.streams()[0].frames;
    let mut clean = XmaDecoder::new(1, 48_000).unwrap();
    let mut tested = XmaDecoder::new(1, 48_000).unwrap();
    assert_eq!(
        clean.decode_frame(&frames[0]).unwrap(),
        tested.decode_frame(&frames[0]).unwrap()
    );

    let mut reserved = frames[1].clone();
    // Prefix + tiling + DRC + trim + no extended header, then reserved bit.
    set_bit(&mut reserved, 27, true);
    assert!(tested.decode_frame(&reserved).is_err());

    let mut truncated = frames[1].clone();
    truncated.bytes.pop();
    assert!(tested.decode_frame(&truncated).is_err());
    assert_eq!(
        tested.decode_frame(&frames[1]).unwrap(),
        clean.decode_frame(&frames[1]).unwrap()
    );
}
