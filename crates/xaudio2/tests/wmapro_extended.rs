// SPDX-License-Identifier: GPL-3.0-or-later

//! Independently encoded table-one VLCs, default coupling, intended LFE
//! cutoff, extended quantizers and maximum tile partitions.

use xenora_xaudio2::xma_decoder::WmaProDecoder;

fn decode(decoder: &mut WmaProDecoder, raw: &[u8]) -> Vec<f32> {
    let bit_len = usize::from(u16::from_be_bytes([raw[0], raw[1]]) >> 1);
    decoder.decode_frame(raw, bit_len).unwrap()
}

fn compare(actual: &[f32], expected: &[u8]) {
    assert_eq!(actual.len() * 4, expected.len());
    for (i, (&sample, reference)) in actual.iter().zip(expected.as_chunks::<4>().0).enumerate() {
        let reference = f32::from_le_bytes(*reference);
        assert!(
            sample.is_finite() && (sample - reference).abs() < 2e-7,
            "PCM sample {i}: expected {reference}, got {sample}"
        );
    }
}

#[test]
fn three_channel_default_coupling_and_table_one() {
    let mut decoder = WmaProDecoder::new(3, 48_000, 7, 16, 0x40, 2048).unwrap();
    let samples = decode(
        &mut decoder,
        include_bytes!("xma_vectors/default-coupling.wma"),
    );
    compare(&samples, include_bytes!("xma_vectors/default-coupling.f32"));
}

#[test]
fn intended_lfe_cutoff_preserves_bin_19_but_omits_bin_20() {
    // Same encoded spectra through two profiles. Only the public cutoff
    // interpretation changes; see independent oracle source for uncertainty.
    let raw = include_bytes!("xma_vectors/lfe-cutoff.wma");
    let mut masked = WmaProDecoder::new(4, 48_000, 0xf, 16, 0x40, 2048).unwrap();
    let mut unmasked = WmaProDecoder::new(4, 48_000, 0, 16, 0x40, 2048).unwrap();
    compare(
        &decode(&mut masked, raw),
        include_bytes!("xma_vectors/lfe-cutoff.f32"),
    );
    compare(
        &decode(&mut unmasked, raw),
        include_bytes!("xma_vectors/lfe-full.f32"),
    );
}

#[test]
fn sixteen_and_thirty_two_nonzero_partitions_with_extended_quantizers() {
    for (size, flags, first, second, expected) in [
        (
            2048,
            0x60,
            include_bytes!("xma_vectors/partition-16-first.wma").as_slice(),
            include_bytes!("xma_vectors/partition-16-second.wma").as_slice(),
            include_bytes!("xma_vectors/partition-16.f32").as_slice(),
        ),
        (
            4096,
            0x6a,
            include_bytes!("xma_vectors/partition-32-first.wma").as_slice(),
            include_bytes!("xma_vectors/partition-32-second.wma").as_slice(),
            include_bytes!("xma_vectors/partition-32.f32").as_slice(),
        ),
    ] {
        let mut decoder = WmaProDecoder::new(1, 48_000, 4, 16, flags, 2048).unwrap();
        assert_eq!(decoder.frame_samples(), size);
        let mut output = decode(&mut decoder, first);
        output.extend(decode(&mut decoder, second));
        compare(&output, expected);
    }
}
