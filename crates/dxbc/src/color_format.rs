// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed color storage for the bounded software output merger.

use crate::DxbcError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorFormat {
    Rgba8,
    R8Unorm,
    R32Float,
    Rgba16Float,
    Rgba32Float,
    R11G11B10Float,
}

impl ColorFormat {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 | Self::R32Float | Self::R11G11B10Float => 4,
            Self::R8Unorm => 1,
            Self::Rgba16Float => 8,
            Self::Rgba32Float => 16,
        }
    }

    pub fn decode(self, bytes: &[u8]) -> Result<[f32; 4], DxbcError> {
        self.validate_length(bytes)?;
        let mut color = [0.0, 0.0, 0.0, 1.0];
        match self {
            Self::Rgba8 | Self::R8Unorm => {
                for (value, byte) in color.iter_mut().zip(bytes) {
                    *value = f32::from(*byte) / 255.0;
                }
            }
            Self::R32Float => {
                color[0] = f32::from_le_bytes(bytes.try_into().unwrap());
            }
            Self::Rgba32Float => {
                for (value, field) in color.iter_mut().zip(bytes.as_chunks::<4>().0) {
                    *value = f32::from_le_bytes(*field);
                }
            }
            Self::Rgba16Float => {
                for (value, field) in color.iter_mut().zip(bytes.as_chunks::<2>().0) {
                    let bits = u32::from(u16::from_le_bytes(*field));
                    *value = decode_small_float(bits & 0x7fff, 10);
                    if bits & 0x8000 != 0 {
                        *value = -*value;
                    }
                }
            }
            Self::R11G11B10Float => {
                let packed = u32::from_le_bytes(bytes.try_into().unwrap());
                color[0] = decode_small_float(packed & 0x7ff, 6);
                color[1] = decode_small_float((packed >> 11) & 0x7ff, 6);
                color[2] = decode_small_float(packed >> 22, 5);
            }
        }
        if color.iter().any(|value| !value.is_finite()) {
            return Err(DxbcError::new(0, "nonfinite stored color unsupported"));
        }
        Ok(color)
    }

    /// Encodes enabled channels, preserving every bit of the other channels.
    /// Nonfinite inputs are outside this oracle's scope.
    pub fn encode(self, color: [f32; 4], bytes: &mut [u8], mask: u8) -> Result<(), DxbcError> {
        self.validate_length(bytes)?;
        if mask & !0xf != 0 || color.iter().any(|value| !value.is_finite()) {
            return Err(DxbcError::new(0, "invalid color or write mask"));
        }
        let mut result = [0u8; 16];
        result[..bytes.len()].copy_from_slice(bytes);
        match self {
            Self::Rgba8 | Self::R8Unorm => {
                for (channel, byte) in result[..bytes.len()].iter_mut().enumerate() {
                    if mask & (1 << channel) != 0 {
                        *byte =
                            (f64::from(color[channel].clamp(0.0, 1.0)) * 255.0 + 0.5).floor() as u8;
                    }
                }
            }
            Self::R32Float => {
                if mask & 1 != 0 {
                    result[..4].copy_from_slice(&color[0].to_le_bytes());
                }
            }
            Self::Rgba32Float => {
                for (channel, field) in result.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    if mask & (1 << channel) != 0 {
                        *field = color[channel].to_le_bytes();
                    }
                }
            }
            Self::Rgba16Float => {
                for (channel, field) in result[..8].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    if mask & (1 << channel) != 0 {
                        let value = color[channel];
                        let sign = (value.to_bits() >> 16) & 0x8000;
                        let bits = sign | encode_small_float(value.abs(), 10);
                        field.copy_from_slice(&(bits as u16).to_le_bytes());
                    }
                }
            }
            Self::R11G11B10Float => {
                let mut packed = u32::from_le_bytes(bytes.try_into().unwrap());
                for (channel, (offset, mantissa)) in
                    [(0, 6), (11, 6), (22, 5)].into_iter().enumerate()
                {
                    if mask & (1 << channel) != 0 {
                        let field_mask = (1 << (mantissa + 5)) - 1;
                        let bits = encode_small_float(color[channel].max(0.0), mantissa);
                        packed = (packed & !(field_mask << offset)) | (bits << offset);
                    }
                }
                result[..4].copy_from_slice(&packed.to_le_bytes());
            }
        }
        bytes.copy_from_slice(&result[..bytes.len()]);
        Ok(())
    }

    fn validate_length(self, bytes: &[u8]) -> Result<(), DxbcError> {
        if bytes.len() != self.bytes_per_pixel() {
            return Err(DxbcError::new(0, "incorrect typed color byte length"));
        }
        Ok(())
    }
}

fn decode_small_float(bits: u32, mantissa: u32) -> f32 {
    let exponent = bits >> mantissa;
    let fraction = bits & ((1 << mantissa) - 1);
    match exponent {
        0 => (fraction as f32) * 2.0f32.powi(-14 - mantissa as i32),
        31 => f32::NAN,
        _ => f32::from_bits(((exponent + 112) << 23) | (fraction << (23 - mantissa))),
    }
}

// D3D11.3 functional specification 3.2.2: finite narrowing uses
// round-toward-zero with signed finite saturation. Section 17.5 requires
// clamping to the render-target range before storing the blended result.
fn encode_small_float(value: f32, mantissa: u32) -> u32 {
    let bits = value.to_bits();
    let exponent = ((bits >> 23) & 255) as i32 - 112;
    let fraction = bits & 0x7f_ffff;
    if exponent >= 31 {
        return (31 << mantissa) - 1;
    }
    if exponent < 1 - mantissa as i32 {
        return 0;
    }
    if exponent > 0 {
        (exponent as u32) << mantissa | (fraction >> (23 - mantissa))
    } else {
        let shift = (24 - mantissa as i32 - exponent) as u32;
        (fraction | 0x80_0000) >> shift
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_channel_defaults_and_mask() {
        let mut bytes = [0u8; 4];
        ColorFormat::R32Float
            .encode([-2.5, 3.0, 4.0, 0.0], &mut bytes, 1)
            .unwrap();
        assert_eq!(bytes, (-2.5f32).to_le_bytes());
        assert_eq!(
            ColorFormat::R32Float.decode(&bytes).unwrap(),
            [-2.5, 0.0, 0.0, 1.0]
        );
        ColorFormat::R32Float
            .encode([1.0; 4], &mut bytes, 14)
            .unwrap();
        assert_eq!(bytes, (-2.5f32).to_le_bytes());
        let mut red = [0u8];
        ColorFormat::R8Unorm.encode([0.5; 4], &mut red, 15).unwrap();
        assert_eq!(red, [128]);
        assert_eq!(
            ColorFormat::R8Unorm.decode(&red).unwrap(),
            [128.0 / 255.0, 0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn half_known_answers_and_mask() {
        let mut bytes = [0u8; 8];
        ColorFormat::Rgba16Float
            .encode([1.0, -2.0, 2.0f32.powi(-24), -0.0], &mut bytes, 15)
            .unwrap();
        assert_eq!(bytes, [0x00, 0x3c, 0x00, 0xc0, 0x01, 0x00, 0x00, 0x80]);
        let decoded = ColorFormat::Rgba16Float.decode(&bytes).unwrap();
        assert_eq!(decoded, [1.0, -2.0, 2.0f32.powi(-24), -0.0]);
        assert_eq!(decoded[3].to_bits(), (-0.0f32).to_bits());
        ColorFormat::Rgba16Float
            .encode([2.0; 4], &mut bytes, 4)
            .unwrap();
        assert_eq!(bytes, [0x00, 0x3c, 0x00, 0xc0, 0x00, 0x40, 0x00, 0x80]);
    }

    #[test]
    fn packed_unsigned_fields_and_negative_clamp() {
        let mut bytes = [0u8; 4];
        ColorFormat::R11G11B10Float
            .encode([1.0, 2.0, 1.0, 0.0], &mut bytes, 15)
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(bytes),
            0x3c0 | (0x400 << 11) | (0x1e0 << 22)
        );
        assert_eq!(
            ColorFormat::R11G11B10Float.decode(&bytes).unwrap(),
            [1.0, 2.0, 1.0, 1.0]
        );
        ColorFormat::R11G11B10Float
            .encode([-1.0, 0.0, 0.0, 0.0], &mut bytes, 1)
            .unwrap();
        assert_eq!(u32::from_le_bytes(bytes), (0x400 << 11) | (0x1e0 << 22));
        ColorFormat::R11G11B10Float
            .encode(
                [2.0f32.powi(-20), 0.0, 2.0f32.powi(-19), 0.0],
                &mut bytes,
                5,
            )
            .unwrap();
        assert_eq!(u32::from_le_bytes(bytes), 1 | (0x400 << 11) | (1 << 22));
    }

    #[test]
    fn truncation_subnormal_boundary_and_saturation() {
        assert_eq!(encode_small_float(1.0 + 2.0f32.powi(-11), 10), 0x3c00);
        assert_eq!(encode_small_float(1.0 + 3.0 * 2.0f32.powi(-11), 10), 0x3c01);
        assert_eq!(encode_small_float(2.0f32.powi(-25), 10), 0);
        assert_eq!(
            encode_small_float(2.0f32.powi(-14) - 2.0f32.powi(-25), 10),
            0x3ff
        );
        assert_eq!(encode_small_float(1.0 + 3.0 * 2.0f32.powi(-7), 6), 0x3c1);
        let mut half = [0; 8];
        ColorFormat::Rgba16Float
            .encode([65536.0, -65536.0, 65504.0, 0.0], &mut half, 15)
            .unwrap();
        assert_eq!(half, [0xff, 0x7b, 0xff, 0xfb, 0xff, 0x7b, 0, 0]);
        let mut packed = [0; 4];
        ColorFormat::R11G11B10Float
            .encode([f32::MAX; 4], &mut packed, 15)
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(packed),
            0x7bf | (0x7bf << 11) | (0x3df << 22)
        );
    }

    #[test]
    fn invalid_inputs_leave_storage_unchanged() {
        let mut bytes = [1; 8];
        for color in [[f32::NAN; 4], [f32::INFINITY; 4]] {
            assert!(
                ColorFormat::Rgba16Float
                    .encode(color, &mut bytes, 15)
                    .is_err()
            );
            assert_eq!(bytes, [1; 8]);
        }
        assert!(
            ColorFormat::Rgba16Float
                .encode([0.0; 4], &mut bytes, 16)
                .is_err()
        );
        assert!(ColorFormat::Rgba16Float.decode(&[0; 7]).is_err());
        assert!(
            ColorFormat::R32Float
                .decode(&f32::INFINITY.to_le_bytes())
                .is_err()
        );
        assert!(
            ColorFormat::R11G11B10Float
                .decode(&0x7c0u32.to_le_bytes())
                .is_err()
        );
        let mut packed = [1; 4];
        assert!(
            ColorFormat::R11G11B10Float
                .encode([1.0, f32::NAN, 1.0, 1.0], &mut packed, 15)
                .is_err()
        );
        assert_eq!(packed, [1; 4]);
    }

    #[test]
    fn rgba32_preserves_exact_f32_words_and_disabled_channels() {
        let mut bytes = [0; 16];
        let first = [-1.0f32, -100.0 / 127.0, -0.0, 10.0];
        ColorFormat::Rgba32Float
            .encode(first, &mut bytes, 15)
            .unwrap();
        assert_eq!(bytes.as_chunks::<4>().0[2], (-0.0f32).to_le_bytes());
        ColorFormat::Rgba32Float
            .encode([0.0, 0.0, 0.0, 1.0], &mut bytes, 8)
            .unwrap();
        assert_eq!(
            ColorFormat::Rgba32Float.decode(&bytes).unwrap(),
            [first[0], first[1], first[2], 1.0]
        );
    }
}
