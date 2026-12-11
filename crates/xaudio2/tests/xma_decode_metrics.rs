// SPDX-License-Identifier: GPL-3.0-or-later

//! Differential temporal and spectral checks against the independently
//! generated full-window PCM for the mixed-size, multiband XMA2 signal.

use std::f64::consts::TAU;
use xenora_xaudio2::xma::Xma2Data;
use xenora_xaudio2::xma_decoder::XmaDecoder;

fn band_energies(pcm: &[f32]) -> (usize, [f64; 8]) {
    let mut energies = [0.; 8];
    let mut peak = (0usize, 0.);
    // An ordinary direct Fourier sum, independent of the decoder's inverse
    // cosine FFT. Normalize both waveforms identically over 512 bins.
    for k in 0..pcm.len() / 2 {
        let mut re = 0.;
        let mut im = 0.;
        for (n, &sample) in pcm.iter().enumerate() {
            let (sin, cos) = (TAU * (k * n) as f64 / pcm.len() as f64).sin_cos();
            re += f64::from(sample) * cos;
            im += f64::from(sample) * sin;
        }
        let magnitude = (re * re + im * im) / (pcm.len() as f64).powi(2);
        energies[k * energies.len() / (pcm.len() / 2)] += magnitude;
        if magnitude > peak.1 {
            peak = (k, magnitude);
        }
    }
    (peak.0, energies)
}

#[test]
fn mixed_size_signal_has_expected_peak_bands_and_temporal_correlation() {
    let xma = Xma2Data::parse(include_bytes!("xma_vectors/transitions.xma"), 1).unwrap();
    let mut decoder = XmaDecoder::new(1, 48_000).unwrap();
    let actual: Vec<_> = xma.streams()[0]
        .frames
        .iter()
        .flat_map(|frame| decoder.decode_frame(frame).unwrap())
        .collect();
    let expected: Vec<_> = include_bytes!("xma_vectors/transitions.f32")
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect();
    assert_eq!(actual.len(), expected.len());
    let mut signal = 0.;
    let mut decoded = 0.;
    let mut noise = 0.;
    let mut cross = 0.;
    let mut peak_error: f64 = 0.;
    for (&a, &b) in actual.iter().zip(&expected) {
        let (a, b) = (f64::from(a), f64::from(b));
        signal += b * b;
        decoded += a * a;
        noise += (a - b).powi(2);
        cross += a * b;
        peak_error = peak_error.max((a - b).abs());
    }
    assert!(signal > 0. && decoded > 0.);
    assert!(10. * (signal / noise.max(f64::MIN_POSITIVE)).log10() > 90.);
    assert!(cross / (signal * decoded).sqrt() > 0.999999);
    assert!(peak_error < 2e-7);
    // Exact transition placement also constrains adjacent-sample differences.
    for (a, b) in actual.windows(2).zip(expected.windows(2)) {
        assert!(((a[1] - a[0]) - (b[1] - b[0])).abs() < 4e-7);
    }
    for (a, b) in actual
        .as_chunks::<512>()
        .0
        .iter()
        .zip(expected.as_chunks::<512>().0)
    {
        let (actual_peak, actual_bands) = band_energies(a);
        let (expected_peak, expected_bands) = band_energies(b);
        assert_eq!(actual_peak, expected_peak);
        let total: f64 = expected_bands.iter().sum();
        for (actual, expected) in actual_bands.iter().zip(expected_bands) {
            assert!((actual - expected).abs() <= total * 1e-5 + 1e-14);
        }
    }
}
