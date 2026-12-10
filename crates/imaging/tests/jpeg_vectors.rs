// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_imaging::{Container, Error, decode};

const RESTART420: &[u8] = include_bytes!("../../../fixtures/imaging/restart420.jpg");

const VECTORS: &[(&[u8], &[u8], u32, u32)] = &[
    (
        RESTART420,
        include_bytes!("../../../fixtures/imaging/restart420.rgba"),
        32,
        16,
    ),
    (
        include_bytes!("../../../fixtures/imaging/color444.jpg"),
        include_bytes!("../../../fixtures/imaging/color444.rgba"),
        9,
        9,
    ),
    (
        include_bytes!("../../../fixtures/imaging/color422.jpg"),
        include_bytes!("../../../fixtures/imaging/color422.rgba"),
        19,
        8,
    ),
    (
        include_bytes!("../../../fixtures/imaging/gray16quant.jpg"),
        include_bytes!("../../../fixtures/imaging/gray16quant.rgba"),
        8,
        8,
    ),
    (
        include_bytes!("../../../fixtures/imaging/restartcycle.jpg"),
        include_bytes!("../../../fixtures/imaging/restartcycle.rgba"),
        80,
        1,
    ),
];

#[test]
fn known_jpeg_pixels() {
    for &(jpeg, expected, width, height) in VECTORS {
        let (container, image) = decode(jpeg).expect("synthetic baseline JPEG");
        assert_eq!(container, Container::Jpeg);
        assert_eq!((image.width, image.height), (width, height));
        assert_eq!(image.rgba, expected);
    }
}

#[test]
fn malformed_jpeg_refused() {
    let mut progressive = RESTART420.to_vec();
    let sof = progressive
        .windows(2)
        .position(|pair| pair == [0xff, 0xc0])
        .unwrap();
    progressive[sof + 1] = 0xc2;
    assert!(matches!(
        decode(&progressive),
        Err(Error::Unsupported("progressive/arithmetic JPEG"))
    ));
    progressive[sof + 1] = 0xc9;
    assert!(matches!(
        decode(&progressive),
        Err(Error::Unsupported("progressive/arithmetic JPEG"))
    ));

    let mut restart = RESTART420.to_vec();
    let marker = restart
        .windows(2)
        .position(|pair| pair == [0xff, 0xd0])
        .unwrap();
    restart[marker + 1] = 0xd1;
    assert!(decode(&restart).is_err());

    let mut oversized = RESTART420.to_vec();
    oversized[sof + 5..sof + 9].fill(0xff);
    assert!(decode(&oversized).is_err());
}

#[test]
fn truncation_and_single_bit_mutations_are_bounded() {
    for &(jpeg, _, _, _) in VECTORS {
        for end in 0..jpeg.len() {
            assert!(
                decode(&jpeg[..end]).is_err(),
                "accepted truncated JPEG at {end}"
            );
        }
        let mut bytes = jpeg.to_vec();
        for index in 0..bytes.len() {
            for bit in 0..8 {
                bytes[index] ^= 1 << bit;
                if let Ok((_, image)) = decode(&bytes) {
                    assert_eq!(
                        image.rgba.len(),
                        image.width as usize * image.height as usize * 4
                    );
                }
                bytes[index] ^= 1 << bit;
            }
        }
    }
}

#[test]
fn unsupported_rgb_and_adobe_transforms_are_refused() {
    let mut rgb = RESTART420.to_vec();
    let sof = rgb
        .windows(2)
        .position(|pair| pair == [0xff, 0xc0])
        .unwrap();
    for (index, id) in b"RGB".iter().enumerate() {
        rgb[sof + 10 + 3 * index] = *id;
    }
    assert!(matches!(
        decode(&rgb),
        Err(Error::Unsupported("JPEG RGB color transform"))
    ));
    for transform in [0, 2] {
        let mut adobe = RESTART420[..2].to_vec();
        adobe.extend([0xff, 0xee, 0, 14]);
        adobe.extend(b"Adobe");
        adobe.extend([0, 100, 0, 0, 0, 0, transform]);
        adobe.extend(&RESTART420[2..]);
        assert!(matches!(
            decode(&adobe),
            Err(Error::Unsupported("JPEG Adobe color transform"))
        ));
    }
}
