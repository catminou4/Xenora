// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic single-bit changes to the independently encoded frames.
//! Some changes are legitimate alternative encodings. Those must yield
//! repeatable finite PCM; rejected mutations must preserve overlap history.

use xenora_xaudio2::xma::Xma2Data;
use xenora_xaudio2::xma_decoder::XmaDecoder;

#[test]
fn single_bit_mutations_are_deterministic_and_failed_frames_are_transactional() {
    for (channels, packet) in [
        (1, include_bytes!("xma_vectors/mono.xma").as_slice()),
        (1, include_bytes!("xma_vectors/vector.xma").as_slice()),
        (2, include_bytes!("xma_vectors/stereo.xma").as_slice()),
        (2, include_bytes!("xma_vectors/coupled.xma").as_slice()),
    ] {
        let data = Xma2Data::parse(packet, 1).unwrap();
        let frames = &data.streams()[0].frames;
        let mut accepted = 0;
        let mut rejected = 0;
        for bit in 0..usize::from(frames[1].bit_len) {
            let mut mutated = frames[1].clone();
            mutated.bytes[bit / 8] ^= 1 << (7 - bit % 8);

            let mut left = XmaDecoder::new(channels, 48_000).unwrap();
            let mut right = XmaDecoder::new(channels, 48_000).unwrap();
            assert_eq!(
                left.decode_frame(&frames[0]).unwrap(),
                right.decode_frame(&frames[0]).unwrap()
            );
            match (left.decode_frame(&mutated), right.decode_frame(&mutated)) {
                (Ok(a), Ok(b)) => {
                    accepted += 1;
                    assert_eq!(a.len(), 512 * channels);
                    assert!(a.iter().all(|value| value.is_finite()));
                    assert_eq!(a, b, "mutated bit {bit}");
                    assert_eq!(
                        left.decode_frame(&frames[2]).unwrap(),
                        right.decode_frame(&frames[2]).unwrap(),
                        "mutated bit {bit} subsequent overlap"
                    );
                }
                (Err(a), Err(b)) => {
                    rejected += 1;
                    assert_eq!(format!("{a:?}"), format!("{b:?}"), "mutated bit {bit}");
                    let mut clean = XmaDecoder::new(channels, 48_000).unwrap();
                    clean.decode_frame(&frames[0]).unwrap();
                    assert_eq!(
                        left.decode_frame(&frames[1]).unwrap(),
                        clean.decode_frame(&frames[1]).unwrap(),
                        "rejected bit {bit} changed overlap"
                    );
                }
                mismatched => {
                    panic!("mutation of bit {bit} changed classification: {mismatched:?}")
                }
            }
        }
        assert!(accepted > 0, "expected some valid alternative encodings");
        assert!(rejected > 0, "expected malformed encodings to be refused");
    }
}

#[test]
fn deterministic_packet_format_and_truncation_campaign() {
    // Cycle three independent input domains, changing the selected bit/length
    // with a fixed xorshift state. A malformed input must never panic.
    use xenora_xaudio2::WaveFormat;
    let original = include_bytes!("xma_vectors/transitions.xma");
    let parsed = Xma2Data::parse(original, 1).unwrap();
    let frame = &parsed.streams()[0].frames[1];
    let mut header = [0u8; 52];
    for (offset, bytes) in [
        (0, &0x166u16.to_le_bytes()[..]),
        (2, &1u16.to_le_bytes()),
        (4, &48_000u32.to_le_bytes()),
        (8, &64_000u32.to_le_bytes()),
        (12, &2u16.to_le_bytes()),
        (14, &16u16.to_le_bytes()),
        (16, &34u16.to_le_bytes()),
        (18, &1u16.to_le_bytes()),
        (20, &4u32.to_le_bytes()),
        (24, &2048u32.to_le_bytes()),
        (28, &2048u32.to_le_bytes()),
        (36, &2048u32.to_le_bytes()),
        (48, &[0, 4, 1, 0]),
    ] {
        header[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
    assert!(WaveFormat::parse(&header).is_ok());
    let mut seed = 0xa35c_921eu32;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    let mut refused = [0usize; 3];
    for case in 0..3072 {
        match case % 3 {
            0 => {
                let mut mutated = original.to_vec();
                let selected = random() % (mutated.len() * 8);
                mutated[selected / 8] ^= 1 << (selected % 8);
                if case % 2 == 0 {
                    mutated.truncate(random() % mutated.len());
                }
                let first = Xma2Data::parse(&mutated, 1);
                let second = Xma2Data::parse(&mutated, 1);
                match (first, second) {
                    (Ok(a), Ok(b)) => assert_eq!(a.streams(), b.streams()),
                    (Err(a), Err(b)) => {
                        refused[0] += 1;
                        assert_eq!(a, b);
                    }
                    _ => panic!("packet mutation {case} changed classification"),
                }
            }
            1 => {
                let mut mutated = header;
                let selected = random() % (mutated.len() * 8);
                mutated[selected / 8] ^= 1 << (selected % 8);
                let length = if case % 2 == 0 {
                    random() % mutated.len()
                } else {
                    mutated.len()
                };
                let first = WaveFormat::parse(&mutated[..length]);
                let second = WaveFormat::parse(&mutated[..length]);
                refused[1] += usize::from(first.is_err());
                assert_eq!(first, second);
            }
            _ => {
                let mut mutated = frame.clone();
                let bytes = random() % mutated.bytes.len();
                mutated.bytes.truncate(bytes);
                // Preserve the declared bit count so this is definitely
                // truncated, rather than another valid short frame.
                let mut left = XmaDecoder::new(1, 48_000).unwrap();
                let mut right = left.clone();
                let a = left.decode_frame(&mutated);
                let b = right.decode_frame(&mutated);
                assert!(a.is_err());
                refused[2] += 1;
                assert_eq!(a, b);
                assert_eq!(left.decode_frame(frame), right.decode_frame(frame));
            }
        }
    }
    assert!(refused.iter().all(|&count| count > 0), "{refused:?}");
}

#[test]
fn every_logical_bit_truncation_is_rejected_transactionally() {
    for (channels, packet) in [
        (1, include_bytes!("xma_vectors/mono.xma").as_slice()),
        (1, include_bytes!("xma_vectors/transitions.xma").as_slice()),
        (2, include_bytes!("xma_vectors/coupled.xma").as_slice()),
    ] {
        let parsed = Xma2Data::parse(packet, 1).unwrap();
        let frames = &parsed.streams()[0].frames;
        let mut seeded = XmaDecoder::new(channels, 48_000).unwrap();
        seeded.decode_frame(&frames[0]).unwrap();
        let frame = &frames[1];
        let mut reference = seeded.clone();
        let expected = reference.decode_frame(frame).unwrap();
        for bit_len in 0..usize::from(frame.bit_len) {
            let mut truncated = frame.clone();
            truncated.bit_len = bit_len as u16;
            truncated.bytes.truncate(bit_len.div_ceil(8));
            // Supply the new exact prefix for cuts long enough to hold it,
            // exercising the syntax reader beyond the outer length check.
            if bit_len >= 15 {
                truncated.bytes[0] = (bit_len >> 7) as u8;
                truncated.bytes[1] = (truncated.bytes[1] & 1) | ((bit_len as u8) << 1);
            }
            let mut decoder = seeded.clone();
            let error = decoder.decode_frame(&truncated);
            assert!(
                error.is_err(),
                "accepted a truncated frame at {bit_len} bits"
            );
            assert_eq!(error, seeded.clone().decode_frame(&truncated));
            assert_eq!(decoder.decode_frame(frame).unwrap(), expected);
        }
    }
}
