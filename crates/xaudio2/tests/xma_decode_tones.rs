// SPDX-License-Identifier: GPL-3.0-or-later

//! Genuine XMA2 packet streams encoded from a sustained sinusoid and a
//! swept/multitone signal by the independent forward-MDCT encoder.

use xenora_xaudio2::xma::{Xma2Data, XmaPacketHeader};
use xenora_xaudio2::xma_decoder::XmaDecoder;

fn samples(raw: &[u8]) -> Vec<f32> {
    raw.as_chunks::<4>()
        .0
        .iter()
        .map(|value| f32::from_le_bytes(*value))
        .collect()
}

fn compare_tone(name: &str, stream: &[u8], analytic: &[u8], target: &[u8]) {
    assert!(stream.len() > 2048);
    assert!(
        stream
            .as_chunks::<2048>()
            .0
            .iter()
            .any(|packet| XmaPacketHeader::parse(packet).unwrap().prev_frame_bits != 0)
    );
    let parsed = Xma2Data::parse(stream, 1).unwrap();
    assert_eq!(parsed.streams()[0].frames.len(), 24);
    let mut decoder = XmaDecoder::new(1, 48_000).unwrap();
    let output: Vec<_> = parsed.streams()[0]
        .frames
        .iter()
        .flat_map(|frame| decoder.decode_frame(frame).unwrap())
        .collect();
    let analytic = samples(analytic);
    assert_eq!(output.len(), 24 * 512);
    assert_eq!(output.len(), analytic.len());
    for (i, (&value, &reference)) in output.iter().zip(&analytic).enumerate() {
        assert!(
            value.is_finite() && (value - reference).abs() < 2e-7,
            "{name} sample {i}: got {value}, expected {reference}"
        );
    }
    let target = samples(target);
    assert_eq!(target.len(), output.len());
    // The first transform frame is codec priming. The next 23 frames have
    // complete overlap from the original pair of analysis windows.
    let output = &output[512..];
    let target = &target[512..];
    let energy =
        |signal: &[f32]| -> f64 { signal.iter().map(|&value| f64::from(value).powi(2)).sum() };
    let expected_energy = energy(target);
    let error: f64 = output
        .iter()
        .zip(target)
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum();
    let snr = 10.0 * (expected_energy / error).log10();
    eprintln!("{name}: decoded target SNR {snr:.2} dB");
    assert!(snr > 40.0, "{name} SNR {snr} dB");
    let peak =
        |signal: &[f32]| -> f32 { signal.iter().map(|value| value.abs()).fold(0.0, f32::max) };
    assert!(
        (peak(output) - peak(target)).abs() < 0.001,
        "{name} peak mismatch"
    );
    assert!(
        (energy(output) / expected_energy - 1.0).abs() < 0.001,
        "{name} energy mismatch"
    );
}

#[test]
fn sustained_997_hz_sine_crosses_packet_boundaries() {
    compare_tone(
        "sine",
        include_bytes!("xma_vectors/sustained-sine.xma"),
        include_bytes!("xma_vectors/sustained-sine.f32"),
        include_bytes!("xma_vectors/sustained-sine-target.f32"),
    );
}

#[test]
fn swept_multitone_matches_quantized_waveform_and_target() {
    compare_tone(
        "swept multitone",
        include_bytes!("xma_vectors/swept-multitone.xma"),
        include_bytes!("xma_vectors/swept-multitone.f32"),
        include_bytes!("xma_vectors/swept-multitone-target.f32"),
    );
}
