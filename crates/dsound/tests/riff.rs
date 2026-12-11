// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_dsound::riff::{self, RIFF};

#[test]
fn padded_siblings_and_truncated_chunks() {
    let bytes = b"RIFF\x18\0\0\0WAVEJUNK\x01\0\0\0x\0data\x02\0\0\0yz";
    riff::validate(bytes).unwrap();
    let wave = riff::find(
        bytes,
        0,
        bytes.len(),
        Some(RIFF),
        Some(u32::from_le_bytes(*b"WAVE")),
    )
    .unwrap();
    let data = riff::find(
        bytes,
        wave.content_start(),
        wave.end,
        Some(u32::from_le_bytes(*b"data")),
        None,
    )
    .unwrap();
    assert_eq!(&bytes[data.data..data.end], b"yz");
    for n in 1..bytes.len() {
        assert!(riff::validate(&bytes[..n]).is_err(), "{n}");
    }
}

#[test]
fn deterministic_fragmented_riff_inputs() {
    let mut seed = 0x3b_u32;
    for n in 0..10_000 {
        let mut bytes = b"RIFF\x18\0\0\0WAVEJUNK\x01\0\0\0x\0data\x02\0\0\0yz".to_vec();
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let index = seed as usize % bytes.len();
        bytes[index] ^= (seed >> 16) as u8;
        if n % 2 == 0 {
            bytes.truncate(seed as usize % bytes.len());
        }
        let _ = riff::validate(&bytes);
        let _ = riff::find(&bytes, 0, bytes.len(), Some(RIFF), None);
    }
}

#[test]
fn rejects_excessive_container_depth() {
    let mut bytes = b"data\x02\0\0\0xy".to_vec();
    for _ in 0..riff::MAX_DEPTH + 1 {
        let mut outer = b"LIST".to_vec();
        outer.extend_from_slice(&((bytes.len() + 4) as u32).to_le_bytes());
        outer.extend_from_slice(b"WAVE");
        outer.extend_from_slice(&bytes);
        bytes = outer;
    }
    assert_eq!(riff::validate(&bytes), Err(riff::Error::Depth));
}

#[test]
fn validates_search_range_even_without_any_chunks() {
    let bytes = [0; 4];
    assert_eq!(
        riff::find(&bytes, 5, 5, None, None),
        Err(riff::Error::Bounds)
    );
    assert_eq!(
        riff::find(&bytes, 4, 3, None, None),
        Err(riff::Error::Bounds)
    );
    assert_eq!(
        riff::find(&bytes, 4, 4, None, None),
        Err(riff::Error::NotFound)
    );
}
