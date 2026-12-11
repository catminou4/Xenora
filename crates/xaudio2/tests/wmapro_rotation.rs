// SPDX-License-Identifier: GPL-3.0-or-later

//! Generic WMA Pro explicit three-channel rotation and non-XMA frame sizes.

use xenora_xaudio2::xma_decoder::WmaProDecoder;

#[test]
fn explicit_rotation_nonzero_at_1024_and_2048_samples() {
    for (size, flags, bytes, expected) in [
        (
            1024,
            0x44,
            include_bytes!("xma_vectors/rotation-1024.wma").as_slice(),
            include_bytes!("xma_vectors/rotation-1024.f32").as_slice(),
        ),
        (
            2048,
            0x40,
            include_bytes!("xma_vectors/rotation-2048.wma").as_slice(),
            include_bytes!("xma_vectors/rotation-2048.f32").as_slice(),
        ),
    ] {
        let mut decoder = WmaProDecoder::new(3, 48_000, 7, 16, flags, 2048).unwrap();
        assert_eq!(decoder.frame_samples(), size);
        let bit_len = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]) >> 1);
        let actual = decoder.decode_frame(bytes, bit_len).unwrap();
        assert_eq!(actual.len() * 4, expected.len());
        for (i, (&sample, reference)) in actual
            .iter()
            .zip(expected.as_chunks::<4>().0.iter())
            .enumerate()
        {
            let reference = f32::from_le_bytes(*reference);
            assert!(
                sample.is_finite() && (sample - reference).abs() < 2e-7,
                "size {size}, PCM sample {i}: expected {reference}, got {sample}"
            );
        }
    }
}
