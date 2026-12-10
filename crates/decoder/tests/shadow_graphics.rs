// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_decoder::{
    Architecture::Gfx1030, CompareRelation, GraphicsSampleMode, ImageDimension, Instruction, decode,
};

fn decode_words(words: &[u32]) -> Instruction {
    let bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    decode(Gfx1030, &bytes).unwrap()[0].instruction
}

#[test]
fn llvm_gfx1030_comparison_and_dimensional_encodings() {
    // ARM64 LLVM MC gfx1030 (also AMD RDNA2 guide §§8.2.4–8.2.5, 12.16).
    for (first, dimension, mode) in [
        (0xf0a0_0108, ImageDimension::D2, GraphicsSampleMode::Compare),
        (
            0xf0bc_0108,
            ImageDimension::D2,
            GraphicsSampleMode::CompareLz,
        ),
        (
            0xf0b0_0108,
            ImageDimension::D2,
            GraphicsSampleMode::CompareL,
        ),
        (0xf09c_0128, ImageDimension::D2Array, GraphicsSampleMode::Lz),
        (0xf09c_0118, ImageDimension::Cube, GraphicsSampleMode::Lz),
    ] {
        assert_eq!(
            decode_words(&[first, 0x0080_0204]),
            Instruction::ImageSampleGraphics {
                dst: 2,
                coord: 4,
                resource: 0,
                sampler: 16,
                dmask: 1,
                dimension,
                mode,
            }
        );
    }
    assert_eq!(
        decode_words(&[0x7c2c_0702]),
        Instruction::GraphicsCompareX {
            relation: CompareRelation::GreaterOrEqual,
            src0: 2,
            src1: 3,
        }
    );
    assert_eq!(decode_words(&[0xf800_1890, 0]), Instruction::ExportNull);
}

#[test]
fn refuses_reserved_dimension_modifier_and_overflowed_coordinate_tuple() {
    for words in [
        [0xf0bc_0120u32, 0x0080_0204], // DIM 4 is 1D-array, outside subset
        [0xf0bc_0109, 0x0080_0204],    // extended G16 opcode
        [0xf0bc_0308, 0x0080_0204],    // unsupported multi-channel comparison DMASK
        [0xf0b0_0128, 0x0080_02fd],    // 5-coordinate C_L array tuple overflows VGPRs
        [0xf0bc_0108, 0x4080_0204],    // A16
    ] {
        let bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        assert!(decode(Gfx1030, &bytes).is_err(), "{words:08x?}");
    }
}
