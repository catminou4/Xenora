// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_imaging::{
    Container, Image, ScaleMode, decode, decode_frames, encode, encode_bmp, encode_jpeg,
};

const GIF: &[u8] = include_bytes!("vectors/animated.gif");
const TIFF: &[u8] = include_bytes!("vectors/strip-be.tiff");

#[test]
fn animated_interlaced_gif() {
    let (container, frames) = decode_frames(GIF).unwrap();
    assert_eq!(container, Container::Gif);
    assert_eq!(frames.len(), 4);
    let expected = include_bytes!("vectors/animated.rgba");
    for (frame, expected) in frames
        .iter()
        .zip(expected.as_chunks::<{ 4 * 8 * 4 }>().0.iter())
    {
        assert_eq!((frame.width, frame.height), (4, 8));
        assert_eq!(&frame.rgba, expected);
    }
}

#[test]
fn tiff_byte_order_strips_and_tiles() {
    for (input, expected) in [
        (
            &include_bytes!("vectors/strip-le.tiff")[..],
            &include_bytes!("vectors/strip-le.rgba")[..],
        ),
        (TIFF, &include_bytes!("vectors/strip-be.rgba")[..]),
        (
            &include_bytes!("vectors/tiles-le.tiff")[..],
            &include_bytes!("vectors/tiles-le.rgba")[..],
        ),
    ] {
        let (container, image) = decode(input).unwrap();
        assert_eq!(container, Container::Tiff);
        assert_eq!((image.width, image.height), (3, 3));
        assert_eq!(image.rgba, expected);
    }
    let mut cycle = TIFF.to_vec();
    let count = u16::from_be_bytes(cycle[8..10].try_into().unwrap()) as usize;
    cycle[10 + count * 12..14 + count * 12].copy_from_slice(&8u32.to_be_bytes());
    assert!(decode_frames(&cycle).is_err());
}

#[test]
fn encoders_and_transforms() {
    let mut rgba = Vec::new();
    for y in 0..16u8 {
        for x in 0..16u8 {
            rgba.extend([x * 12, y * 12, (x + y) * 7, 255]);
        }
    }
    let image = Image {
        width: 16,
        height: 16,
        rgba,
    };
    if let Ok(directory) = std::env::var("XENORA_IMAGING_ORACLE_DIR") {
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            std::path::Path::new(&directory).join("input.rgba"),
            &image.rgba,
        )
        .unwrap();
    }
    for (container, extension) in [
        (Container::Png, "png"),
        (Container::Bmp, "bmp"),
        (Container::Gif, "gif"),
        (Container::Jpeg, "jpg"),
    ] {
        let bytes = encode(container, &image).unwrap();
        if let Ok(directory) = std::env::var("XENORA_IMAGING_ORACLE_DIR") {
            std::fs::write(
                std::path::Path::new(&directory).join(format!("encoded.{extension}")),
                &bytes,
            )
            .unwrap();
        }
        let (actual, decoded) = decode(&bytes).unwrap();
        assert_eq!(actual, container);
        if container == Container::Jpeg {
            let squared_error: f64 = image
                .rgba
                .iter()
                .zip(&decoded.rgba)
                .enumerate()
                .filter(|(i, _)| i % 4 != 3)
                .map(|(_, (&a, &b))| (f64::from(a) - f64::from(b)).powi(2))
                .sum();
            let mse = squared_error / (16. * 16. * 3.);
            assert!(10. * (255. * 255. / mse).log10() > 30.);
        } else {
            assert_eq!(decoded, image);
        }
    }
    for alpha in [false, true] {
        for top_down in [false, true] {
            let bmp = encode_bmp(&image, alpha, top_down).unwrap();
            assert_eq!(decode(&bmp).unwrap().1, image);
        }
    }
    let jpeg = encode_jpeg(&image, 90, true).unwrap();
    let result = decode(&jpeg).unwrap().1;
    let mse = image
        .rgba
        .iter()
        .zip(&result.rgba)
        .enumerate()
        .filter(|(i, _)| i % 4 != 3)
        .map(|(_, (&a, &b))| (f64::from(a) - f64::from(b)).powi(2))
        .sum::<f64>()
        / (16. * 16. * 3.);
    assert!(10. * (255. * 255. / mse).log10() > 30.);
    if let Ok(directory) = std::env::var("XENORA_IMAGING_ORACLE_DIR") {
        std::fs::write(
            std::path::Path::new(&directory).join("encoded420.jpg"),
            jpeg,
        )
        .unwrap();
    }
    let source = Image {
        width: 3,
        height: 2,
        rgba: (0..6).flat_map(|v| [v, v, v, 255]).collect(),
    };
    let rotate = source.flip_rotate(1).unwrap();
    assert_eq!((rotate.width, rotate.height), (2, 3));
    assert_eq!(
        rotate
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .collect::<Vec<_>>(),
        [3, 0, 4, 1, 5, 2]
    );
    let clipped = source.clip(1, 0, 2, 1).unwrap();
    assert_eq!(clipped.rgba, [1, 1, 1, 255, 2, 2, 2, 255]);
    assert_eq!(
        source.scale(1, 1, ScaleMode::Fant).unwrap().rgba,
        [3, 3, 3, 255]
    );
    assert_eq!(source.scale(3, 2, ScaleMode::Cubic).unwrap(), source);
}

#[test]
fn deterministic_malformed_inputs_8192() {
    let mut random = 0x13579bdfu32;
    for i in 0..8192 {
        random = random.wrapping_mul(1664525).wrapping_add(1013904223);
        let bytes = if i & 1 == 0 { GIF } else { TIFF };
        let mut malformed = bytes.to_vec();
        // Mutate the trailing payload/IFD fields and avoid unrelated resource
        // allocation noise from inflated logical-screen dimensions.
        let pos = 16 + random as usize % (bytes.len() - 16);
        malformed[pos] ^= (random >> 24) as u8;
        if i % 5 == 0 {
            malformed.truncate(pos);
        }
        let _ = decode_frames(&malformed);
    }
}

#[test]
fn gif_dictionary_width_and_resets() {
    let mut random = 0xabcdef12u32;
    let rgba = (0..128 * 128)
        .flat_map(|_| {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let r = (random >> 24) as u8;
            [r, 255 - r, r ^ 123, 255]
        })
        .collect();
    let image = Image {
        width: 128,
        height: 128,
        rgba,
    };
    let bytes = encode(Container::Gif, &image).unwrap();
    assert_eq!(decode(&bytes).unwrap().1, image);
    if let Ok(directory) = std::env::var("XENORA_IMAGING_ORACLE_DIR") {
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            std::path::Path::new(&directory).join("dictionary.rgba"),
            &image.rgba,
        )
        .unwrap();
        std::fs::write(
            std::path::Path::new(&directory).join("dictionary.gif"),
            bytes,
        )
        .unwrap();
    }
}
