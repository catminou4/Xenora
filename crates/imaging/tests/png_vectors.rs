// SPDX-License-Identifier: GPL-3.0-or-later
use std::{fs, path::PathBuf};
use xenora_imaging::{Container, decode};

fn fixture(name: &str) -> Vec<u8> {
    fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/imaging")
            .join(name),
    )
    .expect("original PNG fixture")
}

#[test]
fn adam7_witness_pixels() {
    let (container, image) = decode(&fixture("adam7.png")).unwrap();
    assert_eq!(container, Container::Png);
    assert_eq!((image.width, image.height), (8, 8));
    for y in 0..8u8 {
        for x in 0..8u8 {
            let offset = (usize::from(y) * 8 + usize::from(x)) * 4;
            assert_eq!(
                &image.rgba[offset..offset + 4],
                &[
                    x * 31,
                    y * 29,
                    (x + y) * 17,
                    x.wrapping_mul(19).wrapping_add(y.wrapping_mul(23))
                ]
            );
        }
    }
}

#[test]
fn color_types_depths_filters_and_transparency() {
    for (color, depths) in [
        (0, &[1, 2, 4, 8, 16][..]),
        (2, &[8, 16][..]),
        (3, &[1, 2, 4, 8][..]),
        (4, &[8, 16][..]),
        (6, &[8, 16][..]),
    ] {
        for &depth in depths {
            for suffix in ["plain", "adam7"] {
                let bytes = fixture(&format!("png-{color}-{depth}-{suffix}.png"));
                let (container, image) = decode(&bytes).unwrap();
                assert_eq!(container, Container::Png);
                assert_eq!((image.width, image.height), (9, 7));
                let bound = if color == 3 {
                    (1u32 << depth).min(4)
                } else {
                    1u32 << depth
                };
                let scale = |value: u32| ((value * 255 + (bound - 1) / 2) / (bound - 1)) as u8;
                let sample = |x: u32, y: u32, c: u32| (x * 719 + y * 1151 + c * 3769) % bound;
                for y in 0..7u32 {
                    for x in 0..9u32 {
                        let v = |c| scale(sample(x, y, c));
                        let gray = v(0);
                        let keyed = sample(x, y, 0) == sample(2, 1, 0);
                        let alpha = if keyed { 0 } else { 255 };
                        let expected = match color {
                            0 => [gray, gray, gray, alpha],
                            2 => [gray, v(1), v(2), alpha],
                            3 => match sample(x, y, 0) {
                                0 => [9, 19, 29, 0],
                                1 => [39, 49, 59, 128],
                                2 => [69, 79, 89, 255],
                                _ => [99, 109, 119, 255],
                            },
                            4 => [gray, gray, gray, v(1)],
                            6 => [gray, v(1), v(2), v(3)],
                            _ => unreachable!(),
                        };
                        let offset = ((y * 9 + x) * 4) as usize;
                        assert_eq!(
                            &image.rgba[offset..offset + 4],
                            &expected,
                            "type {color}, depth {depth}, {suffix}, pixel ({x},{y})"
                        );
                    }
                }
                for end in 0..bytes.len() {
                    assert!(
                        decode(&bytes[..end]).is_err(),
                        "type {color}, depth {depth}, {suffix}, truncation {end}"
                    );
                }
            }
        }
    }
}

#[test]
fn every_single_bit_mutation_is_rejected() {
    let mut bytes = fixture("adam7.png");
    for index in 0..bytes.len() {
        for bit in 0..8 {
            bytes[index] ^= 1 << bit;
            assert!(decode(&bytes).is_err(), "bit {bit} in byte {index}");
            bytes[index] ^= 1 << bit;
        }
    }
}
