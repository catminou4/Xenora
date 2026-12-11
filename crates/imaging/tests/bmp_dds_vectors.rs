// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_imaging::{Container, Error, Image, PixelFormat, ScaleMode, decode};

type Vector = (&'static [u8], &'static [u8], Container, u32, u32);
const VECTORS: &[Vector] = &[
    (
        include_bytes!("../../../fixtures/imaging/bitfields.bmp"),
        include_bytes!("../../../fixtures/imaging/bitfields.bmp.rgba"),
        Container::Bmp,
        8,
        8,
    ),
    (
        include_bytes!("../../../fixtures/imaging/bitfields-v5.bmp"),
        include_bytes!("../../../fixtures/imaging/bitfields-v5.bmp.rgba"),
        Container::Bmp,
        1,
        1,
    ),
    (
        include_bytes!("../../../fixtures/imaging/bitfields565.bmp"),
        include_bytes!("../../../fixtures/imaging/bitfields565.bmp.rgba"),
        Container::Bmp,
        1,
        1,
    ),
    (
        include_bytes!("../../../fixtures/imaging/indexed1.bmp"),
        include_bytes!("../../../fixtures/imaging/indexed1.bmp.rgba"),
        Container::Bmp,
        3,
        2,
    ),
    (
        include_bytes!("../../../fixtures/imaging/indexed4.bmp"),
        include_bytes!("../../../fixtures/imaging/indexed4.bmp.rgba"),
        Container::Bmp,
        3,
        2,
    ),
    (
        include_bytes!("../../../fixtures/imaging/indexed8.bmp"),
        include_bytes!("../../../fixtures/imaging/indexed8.bmp.rgba"),
        Container::Bmp,
        3,
        2,
    ),
    (
        include_bytes!("../../../fixtures/imaging/rgb24.bmp"),
        include_bytes!("../../../fixtures/imaging/rgb24.bmp.rgba"),
        Container::Bmp,
        3,
        1,
    ),
    (
        include_bytes!("../../../fixtures/imaging/rgb32.bmp"),
        include_bytes!("../../../fixtures/imaging/rgb32.bmp.rgba"),
        Container::Bmp,
        3,
        1,
    ),
    (
        include_bytes!("../../../fixtures/imaging/rle8.bmp"),
        include_bytes!("../../../fixtures/imaging/rle8.bmp.rgba"),
        Container::Bmp,
        5,
        3,
    ),
    (
        include_bytes!("../../../fixtures/imaging/dxt1.dds"),
        include_bytes!("../../../fixtures/imaging/dxt1.dds.rgba"),
        Container::Dds,
        8,
        8,
    ),
    (
        include_bytes!("../../../fixtures/imaging/dxt1-alpha.dds"),
        include_bytes!("../../../fixtures/imaging/dxt1-alpha.dds.rgba"),
        Container::Dds,
        3,
        2,
    ),
    (
        include_bytes!("../../../fixtures/imaging/dxt2.dds"),
        include_bytes!("../../../fixtures/imaging/dxt2.dds.rgba"),
        Container::Dds,
        4,
        4,
    ),
    (
        include_bytes!("../../../fixtures/imaging/dxt3.dds"),
        include_bytes!("../../../fixtures/imaging/dxt3.dds.rgba"),
        Container::Dds,
        4,
        4,
    ),
    (
        include_bytes!("../../../fixtures/imaging/dxt4.dds"),
        include_bytes!("../../../fixtures/imaging/dxt4.dds.rgba"),
        Container::Dds,
        4,
        4,
    ),
    (
        include_bytes!("../../../fixtures/imaging/dxt5.dds"),
        include_bytes!("../../../fixtures/imaging/dxt5.dds.rgba"),
        Container::Dds,
        4,
        4,
    ),
    (
        include_bytes!("../../../fixtures/imaging/bc7.dds"),
        include_bytes!("../../../fixtures/imaging/bc7.dds.rgba"),
        Container::Dds,
        4,
        4,
    ),
    (
        include_bytes!("../../../fixtures/imaging/bc4.dds"),
        include_bytes!("../../../fixtures/imaging/bc4.dds.rgba"),
        Container::Dds,
        4,
        4,
    ),
    (
        include_bytes!("../../../fixtures/imaging/bc5.dds"),
        include_bytes!("../../../fixtures/imaging/bc5.dds.rgba"),
        Container::Dds,
        4,
        4,
    ),
    (
        include_bytes!("../../../fixtures/imaging/rgba-dx10.dds"),
        include_bytes!("../../../fixtures/imaging/rgba-dx10.dds.rgba"),
        Container::Dds,
        2,
        1,
    ),
    (
        include_bytes!("../../../fixtures/imaging/rgba-legacy.dds"),
        include_bytes!("../../../fixtures/imaging/rgba-legacy.dds.rgba"),
        Container::Dds,
        2,
        1,
    ),
];

#[test]
fn known_bmp_and_dds_pixels() {
    for &(encoded, expected, format, width, height) in VECTORS {
        let (container, image) = decode(encoded).expect("synthetic image");
        assert_eq!(container, format);
        assert_eq!((image.width, image.height), (width, height));
        assert_eq!(image.rgba, expected);
    }
}

#[test]
fn dib_without_file_header() {
    let (encoded, expected, _, width, height) = VECTORS[0];
    let (format, image) = decode(&encoded[14..]).unwrap();
    assert_eq!(format, Container::Bmp);
    assert_eq!((image.width, image.height), (width, height));
    assert_eq!(image.rgba, expected);
}

#[test]
fn truncations_and_single_bit_mutations_are_bounded() {
    for &(encoded, _, _, _, _) in VECTORS {
        for end in 0..encoded.len() {
            assert!(
                decode(&encoded[..end]).is_err(),
                "accepted truncation: {end}"
            );
        }
        let mut bytes = encoded.to_vec();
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
fn conversion_exact_and_stride_bounded() {
    let rgba = vec![200, 100, 50, 128, 91, 81, 71, 0];
    let image = Image {
        width: 2,
        height: 1,
        rgba: rgba.clone(),
    };
    for (format, expected) in [
        (PixelFormat::Rgba32, rgba),
        (PixelFormat::Bgra32, vec![50, 100, 200, 128, 71, 81, 91, 0]),
        (PixelFormat::Pbgra32, vec![25, 50, 100, 128, 0, 0, 0, 0]),
        (PixelFormat::Bgr32, vec![50, 100, 200, 0, 71, 81, 91, 0]),
        (PixelFormat::Rgb24, vec![200, 100, 50, 91, 81, 71]),
        (PixelFormat::Bgr24, vec![50, 100, 200, 71, 81, 91]),
        (PixelFormat::Gray8, vec![124, 83]),
    ] {
        assert_eq!(image.pixels(format).unwrap(), expected);
    }
    let padded = [3, 2, 1, 0x99, 0x99, 6, 5, 4];
    let from = Image::from_pixels(1, 2, PixelFormat::Bgr24, 5, &padded).unwrap();
    assert_eq!(from.rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
    assert!(matches!(
        Image::from_pixels(1, 2, PixelFormat::Bgr24, 2, &padded),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        Image::from_pixels(1, 2, PixelFormat::Bgr24, 5, &padded[..7]),
        Err(Error::Truncated)
    ));
    assert!(matches!(
        Image::from_pixels(1, 3, PixelFormat::Bgr24, usize::MAX, &padded),
        Err(Error::Limit)
    ));
    let premultiplied = Image::from_pixels(
        2,
        1,
        PixelFormat::Pbgra32,
        8,
        &[25, 50, 100, 128, 70, 80, 90, 0],
    )
    .unwrap();
    assert_eq!(premultiplied.rgba, [199, 100, 50, 128, 0, 0, 0, 0]);
}

#[test]
fn scaling_nearest_and_linear_pixel_centers() {
    let image = Image {
        width: 2,
        height: 2,
        rgba: vec![
            0, 0, 0, 0, 40, 80, 120, 160, 80, 120, 160, 200, 120, 160, 200, 240,
        ],
    };
    let middle = image.scale(1, 1, ScaleMode::Linear).unwrap();
    assert_eq!(middle.rgba, [60, 90, 120, 150]);
    let nearest = image.scale(4, 4, ScaleMode::Nearest).unwrap();
    for y in 0..4 {
        for x in 0..4 {
            let offset = 4 * (y * 4 + x);
            let original_offset = 4 * ((y / 2) * 2 + x / 2);
            assert_eq!(
                nearest.rgba[offset..offset + 4],
                image.rgba[original_offset..original_offset + 4]
            );
        }
    }
    let linear = image.scale(4, 4, ScaleMode::Linear).unwrap();
    assert_eq!(&linear.rgba[4 * 5..4 * 6], &[30, 48, 65, 83]);
    assert_eq!(&linear.rgba[0..4], &[0, 0, 0, 0]);
    assert_eq!(&linear.rgba[60..64], &[120, 160, 200, 240]);
    assert!(image.scale(0, 1, ScaleMode::Linear).is_err());
    assert!(image.scale(8192, 8192, ScaleMode::Nearest).is_err());
}
