// SPDX-License-Identifier: GPL-3.0-or-later

//! Descriptor decoding and validation for the bounded synthetic graphics ABI.

use super::GraphicsError;
use xenora_ref::blend::{RefBlend, RefBlendFactor, RefBlendOperation};
use xenora_ref::depth::CompareFunction;
use xenora_ref::graphics::{
    RefCullMode, RefFillMode, RefPrimitiveTopology, RefRasterState, RefStencilFace,
    RefStencilOperation,
};

#[derive(Clone, Copy, Debug)]
pub struct TranslatedColorState {
    pub blend: Option<RefBlend>,
    pub mask: [bool; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct TranslatedStencilState {
    pub read_mask: u8,
    pub write_mask: u8,
    pub front: RefStencilFace,
    pub back: RefStencilFace,
}

#[derive(Clone, Debug)]
pub struct TranslatedPipelineConfig {
    pub colors: Vec<TranslatedColorState>,
    pub depth_compare: CompareFunction,
    pub depth_write: bool,
    pub stencil: Option<TranslatedStencilState>,
    pub front_counter_clockwise: bool,
    pub raster: RefRasterState,
}

#[derive(Clone, Copy, Debug)]
pub struct TranslatedConstantBinding {
    pub address: u64,
    pub byte_length: usize,
}

impl TranslatedConstantBinding {
    pub fn validate(self) -> Result<Self, GraphicsError> {
        if self.address == 0
            || !self.address.is_multiple_of(256)
            || !(256..=4096).contains(&self.byte_length)
            || !self.byte_length.is_multiple_of(256)
            || self.address.checked_add(self.byte_length as u64).is_none()
        {
            return Err(GraphicsError::InvalidDescriptor);
        }
        Ok(self)
    }
}

/// The guest descriptor is a fixed sequence of 48 little-endian DWORDs.
/// Enumerations use the public D3D12 numeric values within this synthetic ABI.
impl TranslatedPipelineConfig {
    pub const BYTE_LENGTH: usize = 192;
    pub const EXTENDED_BYTE_LENGTH: usize = 208;

    pub fn decode(bytes: &[u8]) -> Result<Self, GraphicsError> {
        Self::decode_config(bytes, false)
    }

    pub fn decode_extended(bytes: &[u8]) -> Result<Self, GraphicsError> {
        Self::decode_config(bytes, true)
    }

    fn decode_config(bytes: &[u8], extended: bool) -> Result<Self, GraphicsError> {
        let length = if extended {
            Self::EXTENDED_BYTE_LENGTH
        } else {
            Self::BYTE_LENGTH
        };
        let words = bytes.as_chunks::<4>();
        if !words.1.is_empty() || words.0.len() != length / 4 {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let words: Vec<u32> = words
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect();
        let count = words[0] as usize;
        if count > 4 || (count == 0 && !extended) || words[7] != 0 {
            return Err(GraphicsError::InvalidDescriptor);
        }
        let mut colors = Vec::with_capacity(count);
        for (index, words) in words[8..40].as_chunks::<8>().0.iter().enumerate() {
            if index >= count {
                if words.iter().any(|word| *word != 0) {
                    return Err(GraphicsError::InvalidDescriptor);
                }
                continue;
            }
            if words[0] > 15 {
                return Err(GraphicsError::InvalidDescriptor);
            }
            let blend = if boolean(words[1])? {
                Some(RefBlend {
                    source_rgb: blend_factor(words[2])?,
                    destination_rgb: blend_factor(words[3])?,
                    rgb_operation: blend_operation(words[4])?,
                    source_alpha: alpha_blend_factor(words[5])?,
                    destination_alpha: alpha_blend_factor(words[6])?,
                    alpha_operation: blend_operation(words[7])?,
                })
            } else {
                if words[2..].iter().any(|word| *word != 0) {
                    return Err(GraphicsError::InvalidDescriptor);
                }
                None
            };
            colors.push(TranslatedColorState {
                blend,
                mask: std::array::from_fn(|channel| words[0] & (1 << channel) != 0),
            });
        }
        let stencil = if boolean(words[3])? {
            Some(TranslatedStencilState {
                read_mask: u8::try_from(words[4]).map_err(|_| GraphicsError::InvalidDescriptor)?,
                write_mask: u8::try_from(words[5]).map_err(|_| GraphicsError::InvalidDescriptor)?,
                front: stencil_face(&words[40..44])?,
                back: stencil_face(&words[44..48])?,
            })
        } else {
            if words[4..6]
                .iter()
                .chain(&words[40..48])
                .any(|word| *word != 0)
            {
                return Err(GraphicsError::InvalidDescriptor);
            }
            None
        };
        let raster = if extended {
            let cull = match words[48] {
                1 => RefCullMode::None,
                2 => RefCullMode::Front,
                3 => RefCullMode::Back,
                _ => return Err(GraphicsError::InvalidDescriptor),
            };
            let fill = match words[49] {
                2 => RefFillMode::Wireframe,
                3 => RefFillMode::Solid,
                _ => return Err(GraphicsError::InvalidDescriptor),
            };
            let topology = match words[50] {
                2 => RefPrimitiveTopology::LineList,
                4 => RefPrimitiveTopology::TriangleList,
                5 => RefPrimitiveTopology::TriangleStrip,
                _ => return Err(GraphicsError::InvalidDescriptor),
            };
            let primitive_restart = boolean(words[51])?;
            if primitive_restart && topology != RefPrimitiveTopology::TriangleStrip {
                return Err(GraphicsError::InvalidDescriptor);
            }
            RefRasterState {
                cull,
                fill,
                topology,
                primitive_restart,
            }
        } else {
            RefRasterState::default()
        };
        Ok(Self {
            colors,
            depth_compare: compare(words[1])?,
            depth_write: boolean(words[2])?,
            stencil,
            front_counter_clockwise: boolean(words[6])?,
            raster,
        })
    }
}

fn boolean(word: u32) -> Result<bool, GraphicsError> {
    match word {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(GraphicsError::InvalidDescriptor),
    }
}

fn compare(word: u32) -> Result<CompareFunction, GraphicsError> {
    match word {
        1 => Ok(CompareFunction::Never),
        2 => Ok(CompareFunction::Less),
        3 => Ok(CompareFunction::Equal),
        4 => Ok(CompareFunction::LessEqual),
        5 => Ok(CompareFunction::Greater),
        6 => Ok(CompareFunction::NotEqual),
        7 => Ok(CompareFunction::GreaterEqual),
        8 => Ok(CompareFunction::Always),
        _ => Err(GraphicsError::InvalidDescriptor),
    }
}

fn blend_factor(word: u32) -> Result<RefBlendFactor, GraphicsError> {
    match word {
        1 => Ok(RefBlendFactor::Zero),
        2 => Ok(RefBlendFactor::One),
        3 => Ok(RefBlendFactor::SourceColor),
        4 => Ok(RefBlendFactor::OneMinusSourceColor),
        5 => Ok(RefBlendFactor::SourceAlpha),
        6 => Ok(RefBlendFactor::OneMinusSourceAlpha),
        7 => Ok(RefBlendFactor::DestinationAlpha),
        8 => Ok(RefBlendFactor::OneMinusDestinationAlpha),
        9 => Ok(RefBlendFactor::DestinationColor),
        10 => Ok(RefBlendFactor::OneMinusDestinationColor),
        _ => Err(GraphicsError::InvalidDescriptor),
    }
}

fn alpha_blend_factor(word: u32) -> Result<RefBlendFactor, GraphicsError> {
    // D3D12 excludes color-named factors from the alpha equation.
    if matches!(word, 3 | 4 | 9 | 10) {
        return Err(GraphicsError::InvalidDescriptor);
    }
    blend_factor(word)
}

fn blend_operation(word: u32) -> Result<RefBlendOperation, GraphicsError> {
    match word {
        1 => Ok(RefBlendOperation::Add),
        2 => Ok(RefBlendOperation::Subtract),
        3 => Ok(RefBlendOperation::ReverseSubtract),
        4 => Ok(RefBlendOperation::Min),
        5 => Ok(RefBlendOperation::Max),
        _ => Err(GraphicsError::InvalidDescriptor),
    }
}

fn stencil_operation(word: u32) -> Result<RefStencilOperation, GraphicsError> {
    match word {
        1 => Ok(RefStencilOperation::Keep),
        2 => Ok(RefStencilOperation::Zero),
        3 => Ok(RefStencilOperation::Replace),
        4 => Ok(RefStencilOperation::IncrementClamp),
        5 => Ok(RefStencilOperation::DecrementClamp),
        6 => Ok(RefStencilOperation::Invert),
        7 => Ok(RefStencilOperation::IncrementWrap),
        8 => Ok(RefStencilOperation::DecrementWrap),
        _ => Err(GraphicsError::InvalidDescriptor),
    }
}

fn stencil_face(words: &[u32]) -> Result<RefStencilFace, GraphicsError> {
    Ok(RefStencilFace {
        compare: compare(words[0])?,
        fail: stencil_operation(words[1])?,
        depth_fail: stencil_operation(words[2])?,
        pass: stencil_operation(words[3])?,
    })
}

pub(crate) fn decode_stencil_reference(word: u64) -> Result<u8, GraphicsError> {
    u8::try_from(word).map_err(|_| GraphicsError::InvalidDescriptor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor() -> [u32; 48] {
        [
            2, 2, 1, 1, 0x0f, 0xf0, 1, 0, // header
            0x05, 1, 3, 8, 2, 7, 2, 5, // color 0
            0x0a, 0, 0, 0, 0, 0, 0, 0, // color 1
            0, 0, 0, 0, 0, 0, 0, 0, // unused color 2
            0, 0, 0, 0, 0, 0, 0, 0, // unused color 3
            6, 3, 4, 8, // front stencil
            7, 6, 5, 2, // back stencil
        ]
    }

    fn decode(words: [u32; 48]) -> Result<TranslatedPipelineConfig, GraphicsError> {
        let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        TranslatedPipelineConfig::decode(&bytes)
    }

    fn reject(words: [u32; 48]) {
        assert_eq!(decode(words).unwrap_err(), GraphicsError::InvalidDescriptor);
    }

    #[test]
    fn decodes_exact_descriptor() {
        let decoded = decode(descriptor()).unwrap();
        assert_eq!(decoded.colors.len(), 2);
        assert_eq!(decoded.depth_compare, CompareFunction::Less);
        assert!(decoded.depth_write);
        assert!(decoded.front_counter_clockwise);
        assert_eq!(decoded.colors[0].mask, [true, false, true, false]);
        assert_eq!(
            decoded.colors[0].blend,
            Some(RefBlend {
                source_rgb: RefBlendFactor::SourceColor,
                destination_rgb: RefBlendFactor::OneMinusDestinationAlpha,
                rgb_operation: RefBlendOperation::Subtract,
                source_alpha: RefBlendFactor::DestinationAlpha,
                destination_alpha: RefBlendFactor::One,
                alpha_operation: RefBlendOperation::Max,
            })
        );
        assert_eq!(decoded.colors[1].mask, [false, true, false, true]);
        assert!(decoded.colors[1].blend.is_none());
        let stencil = decoded.stencil.unwrap();
        assert_eq!((stencil.read_mask, stencil.write_mask), (0x0f, 0xf0));
        assert_eq!(stencil.front.compare, CompareFunction::NotEqual);
        assert_eq!(stencil.front.fail, RefStencilOperation::Replace);
        assert_eq!(
            stencil.front.depth_fail,
            RefStencilOperation::IncrementClamp
        );
        assert_eq!(stencil.front.pass, RefStencilOperation::DecrementWrap);
        assert_eq!(stencil.back.compare, CompareFunction::GreaterEqual);
        assert_eq!(stencil.back.fail, RefStencilOperation::Invert);
        assert_eq!(stencil.back.depth_fail, RefStencilOperation::DecrementClamp);
        assert_eq!(stencil.back.pass, RefStencilOperation::Zero);
    }

    #[test]
    fn accepts_all_active_color_counts_and_masks() {
        for count in 1..=4 {
            for (mask, expected) in [
                (0, [false, false, false, false]),
                (1, [true, false, false, false]),
                (2, [false, true, false, false]),
                (3, [true, true, false, false]),
                (4, [false, false, true, false]),
                (5, [true, false, true, false]),
                (6, [false, true, true, false]),
                (7, [true, true, true, false]),
                (8, [false, false, false, true]),
                (9, [true, false, false, true]),
                (10, [false, true, false, true]),
                (11, [true, true, false, true]),
                (12, [false, false, true, true]),
                (13, [true, false, true, true]),
                (14, [false, true, true, true]),
                (15, [true, true, true, true]),
            ] {
                let mut words = [0; 48];
                words[0] = count;
                words[1] = 8;
                for offset in 0..count as usize {
                    words[8 + offset * 8] = mask;
                }
                let config = decode(words).unwrap();
                assert_eq!(config.colors.len(), count as usize);
                for color in config.colors {
                    assert_eq!(color.mask, expected);
                    assert!(color.blend.is_none());
                }
                assert!(!config.depth_write);
                assert!(!config.front_counter_clockwise);
                assert!(config.stencil.is_none());
            }
        }
    }

    #[test]
    fn decodes_every_comparison_for_depth_and_each_stencil_face() {
        use CompareFunction::*;
        for (value, expected) in [
            (1, Never),
            (2, Less),
            (3, Equal),
            (4, LessEqual),
            (5, Greater),
            (6, NotEqual),
            (7, GreaterEqual),
            (8, Always),
        ] {
            let mut words = descriptor();
            words[1] = value;
            words[40] = value;
            words[44] = value;
            let config = decode(words).unwrap();
            assert_eq!(config.depth_compare, expected);
            let stencil = config.stencil.unwrap();
            assert_eq!(stencil.front.compare, expected);
            assert_eq!(stencil.back.compare, expected);
        }
    }

    #[test]
    fn decodes_every_stencil_operation_in_every_field() {
        use RefStencilOperation::*;
        for (value, expected) in [
            (1, Keep),
            (2, Zero),
            (3, Replace),
            (4, IncrementClamp),
            (5, DecrementClamp),
            (6, Invert),
            (7, IncrementWrap),
            (8, DecrementWrap),
        ] {
            let mut words = descriptor();
            for index in [41, 42, 43, 45, 46, 47] {
                words[index] = value;
            }
            let stencil = decode(words).unwrap().stencil.unwrap();
            for face in [stencil.front, stencil.back] {
                assert_eq!(face.fail, expected);
                assert_eq!(face.depth_fail, expected);
                assert_eq!(face.pass, expected);
            }
        }
    }

    #[test]
    fn decodes_every_rgb_factor_and_allowed_alpha_factor() {
        use RefBlendFactor::*;
        for (value, expected) in [
            (1, Zero),
            (2, One),
            (3, SourceColor),
            (4, OneMinusSourceColor),
            (5, SourceAlpha),
            (6, OneMinusSourceAlpha),
            (7, DestinationAlpha),
            (8, OneMinusDestinationAlpha),
            (9, DestinationColor),
            (10, OneMinusDestinationColor),
        ] {
            let mut words = descriptor();
            for index in [10, 11] {
                words[index] = value;
            }
            let rgb = decode(words).unwrap().colors[0].blend.unwrap();
            assert_eq!(rgb.source_rgb, expected);
            assert_eq!(rgb.destination_rgb, expected);
            if matches!(value, 3 | 4 | 9 | 10) {
                for index in [13, 14] {
                    let mut invalid = words;
                    invalid[index] = value;
                    reject(invalid);
                }
            } else {
                words[13] = value;
                words[14] = value;
                let alpha = decode(words).unwrap().colors[0].blend.unwrap();
                assert_eq!(alpha.source_alpha, expected);
                assert_eq!(alpha.destination_alpha, expected);
            }
        }
    }

    #[test]
    fn decodes_every_blend_operation_in_both_equations() {
        use RefBlendOperation::*;
        for (value, expected) in [
            (1, Add),
            (2, Subtract),
            (3, ReverseSubtract),
            (4, Min),
            (5, Max),
        ] {
            let mut words = descriptor();
            words[12] = value;
            words[15] = value;
            let blend = decode(words).unwrap().colors[0].blend.unwrap();
            assert_eq!(blend.rgb_operation, expected);
            assert_eq!(blend.alpha_operation, expected);
        }
    }

    #[test]
    fn rejects_malformed_descriptor_length() {
        let bytes: Vec<u8> = descriptor()
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert_eq!(bytes.len(), 192);
        for length in [0, 1, 188, 191] {
            assert_eq!(
                TranslatedPipelineConfig::decode(&bytes[..length]).unwrap_err(),
                GraphicsError::InvalidDescriptor,
            );
        }
        for extra in [1, 4] {
            let mut long = bytes.clone();
            long.resize(bytes.len() + extra, 0);
            assert_eq!(
                TranslatedPipelineConfig::decode(&long).unwrap_err(),
                GraphicsError::InvalidDescriptor,
            );
        }
    }

    #[test]
    fn rejects_invalid_count_reserved_fields_masks_and_flags() {
        for (index, value) in [
            (0, 0),
            (0, 5),
            (0, u32::MAX),
            (7, 1),
            (8, 16),
            (16, 16),
            (2, 2),
            (3, 2),
            (6, 2),
            (9, 2),
            (17, 2),
            (4, 256),
            (5, 256),
        ] {
            let mut words = descriptor();
            words[index] = value;
            reject(words);
        }
        for index in 24..40 {
            let mut words = descriptor();
            words[index] = 1;
            reject(words);
        }
        for index in 18..24 {
            let mut words = descriptor();
            words[index] = 1;
            reject(words);
        }
        for index in [4, 5, 40, 41, 42, 43, 44, 45, 46, 47] {
            let mut words = descriptor();
            words[3..6].fill(0);
            words[40..48].fill(0);
            words[index] = 1;
            reject(words);
        }
    }

    #[test]
    fn rejects_invalid_enabled_enum_values() {
        for (indices, invalid_values) in [
            (&[1, 40, 44, 41, 42, 43, 45, 46, 47][..], [0, 9]),
            (&[10, 11, 13, 14][..], [0, 11]),
            (&[12, 15][..], [0, 6]),
        ] {
            for &index in indices {
                for value in invalid_values {
                    let mut words = descriptor();
                    words[index] = value;
                    reject(words);
                }
            }
        }
    }

    #[test]
    fn accepts_full_stencil_mask_and_reference_range() {
        for mask in 0..=255 {
            let mut words = descriptor();
            words[4] = mask;
            words[5] = 255 - mask;
            let stencil = decode(words).unwrap().stencil.unwrap();
            assert_eq!(u32::from(stencil.read_mask), mask);
            assert_eq!(u32::from(stencil.write_mask), 255 - mask);
            assert_eq!(
                decode_stencil_reference(u64::from(mask)).unwrap(),
                mask as u8
            );
        }
        for reference in [256, u32::MAX.into(), u64::MAX] {
            assert_eq!(
                decode_stencil_reference(reference).unwrap_err(),
                GraphicsError::InvalidDescriptor
            );
        }
    }

    #[test]
    fn checks_constant_buffer_range_size_alignment_and_overflow() {
        for byte_length in (256..=4096).step_by(256) {
            let binding = TranslatedConstantBinding {
                address: 256,
                byte_length,
            }
            .validate()
            .unwrap();
            assert_eq!(binding.address, 256);
            assert_eq!(binding.byte_length, byte_length);
        }
        let last_address = u64::MAX - 255;
        for (address, byte_length) in [
            (0, 256),
            (1, 256),
            (257, 256),
            (256, 0),
            (256, 255),
            (256, 257),
            (256, 4097),
            (256, 4352),
            (256, usize::MAX),
            (last_address, 256),
            (last_address - 256, 512),
        ] {
            assert_eq!(
                (TranslatedConstantBinding {
                    address,
                    byte_length
                })
                .validate()
                .unwrap_err(),
                GraphicsError::InvalidDescriptor
            );
        }
        assert!(
            (TranslatedConstantBinding {
                address: last_address - 256,
                byte_length: 256,
            })
            .validate()
            .is_ok()
        );
    }
}
