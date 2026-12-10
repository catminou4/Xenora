// SPDX-License-Identifier: GPL-3.0-or-later

//! Full analytic waveforms for unequal transform transitions, scale changes,
//! and sparse multi-band escaped run/level coefficients.

use xenora_xaudio2::xma::Xma2Data;
use xenora_xaudio2::xma_decoder::XmaDecoder;

fn compare(packet: &[u8], expected: &[u8]) {
    let data = Xma2Data::parse(packet, 1).unwrap();
    let mut decoder = XmaDecoder::new(1, 48_000).unwrap();
    let output: Vec<f32> = data.streams()[0]
        .frames
        .iter()
        .flat_map(|frame| decoder.decode_frame(frame).unwrap())
        .collect();
    assert_eq!(output.len() * 4, expected.len());
    for (index, (&sample, reference)) in output
        .iter()
        .zip(expected.as_chunks::<4>().0.iter())
        .enumerate()
    {
        let reference = f32::from_le_bytes(*reference);
        assert!(
            sample.is_finite() && (sample - reference).abs() < 2e-7,
            "sample {index}: expected {reference}, got {sample}"
        );
    }
}

#[test]
fn asymmetric_sine_windows_and_scale_updates_match_full_waveform() {
    compare(
        include_bytes!("xma_vectors/transitions.xma"),
        include_bytes!("xma_vectors/transitions.f32"),
    );
}

#[test]
fn recursive_vector_code_and_magnitude_escape() {
    compare(
        include_bytes!("xma_vectors/vector-escape.xma"),
        include_bytes!("xma_vectors/vector-escape.f32"),
    );
}
