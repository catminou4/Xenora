// SPDX-License-Identifier: GPL-3.0-or-later

//! Additional independently encoded vector coefficient and split-tile checks.

use xenora_xaudio2::xma::Xma2Data;
use xenora_xaudio2::xma_decoder::XmaDecoder;

#[test]
fn explicit_vector_coefficient_at_index_one() {
    let data = Xma2Data::parse(include_bytes!("xma_vectors/vector.xma"), 1).unwrap();
    let mut decoder = XmaDecoder::new(1, 48_000).unwrap();
    let output: Vec<f32> = data.streams()[0]
        .frames
        .iter()
        .flat_map(|frame| decoder.decode_frame(frame).unwrap())
        .collect();
    let expected = include_bytes!("xma_vectors/vector.f32");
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
fn two_half_size_silent_subframes() {
    let data = Xma2Data::parse(include_bytes!("xma_vectors/split-silence.xma"), 1).unwrap();
    let mut decoder = XmaDecoder::new(1, 48_000).unwrap();
    let samples = decoder.decode_frame(&data.streams()[0].frames[0]).unwrap();
    assert_eq!(samples, vec![0.0; 512]);
}
