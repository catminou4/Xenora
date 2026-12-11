// SPDX-License-Identifier: GPL-3.0-or-later
mod common;

use common::*;
use xenora_dxil::{
    Error,
    bitcode::{parse_bitcode, program_bitcode},
    dxil::Stage,
    inspect_part, parse_dxbc,
};

#[test]
fn original_dxbc_programs_decode_with_stage_metadata() {
    for (fixture, kind, stage, minor) in [
        (COMPUTE, 5, Stage::Compute, 0),
        (VERTEX, 1, Stage::Vertex, 0),
        (PIXEL, 0, Stage::Pixel, 0),
        (STRUCTURED, 5, Stage::Compute, 2),
        (STRUCTURED_LEGACY, 5, Stage::Compute, 0),
        (SAMPLED_PIXEL, 0, Stage::Pixel, 0),
        (IMAGE_STORE, 5, Stage::Compute, 0),
        (WAVE_OPS, 5, Stage::Compute, 3),
        (SCALAR_CAST, 5, Stage::Compute, 1),
        (FMA, 5, Stage::Compute, 0),
        (SCALAR_OPS, 5, Stage::Compute, 0),
    ] {
        let (header, blocks) = inspect_part(fixture, *b"DXIL").unwrap();
        assert_eq!(header.shader_kind, kind);
        assert_eq!((header.shader_major, header.shader_minor), (6, minor));
        assert_eq!((header.dxil_major, header.dxil_minor), (1, minor));
        assert!(blocks.iter().any(|block| block.id == 8));
        let parsed = module(fixture);
        assert_eq!(parsed.stage, stage);
        assert_eq!(parsed.shader_model, (6, u32::from(minor)));
        assert_eq!(parsed.entry, "main");
    }
    let compute = module(COMPUTE);
    assert_eq!(compute.threads, [32, 1, 1]);
    assert_eq!(compute.blocks.len(), 3);
    assert_eq!(compute.resources.len(), 3);
    assert_eq!(compute.shader_flags, (1 << 4) | (1 << 19));
    assert_eq!(module(WAVE_OPS).threads, [64, 1, 1]);
    assert_eq!(module(FMA).threads, [32, 1, 1]);
    assert_eq!(module(FMA).shader_flags, (1 << 2) | (1 << 4) | (1 << 6));
}

#[test]
fn malformed_containers_and_semantic_records_are_refused() {
    for (name, fixture) in [
        (
            "invalid abbreviation",
            &include_bytes!("../../../fixtures/dxil/bad-abbrev.dxil")[..],
        ),
        (
            "wrong digest",
            &include_bytes!("../../../fixtures/dxil/bad-digest.dxil")[..],
        ),
        (
            "invalid phi predecessor",
            &include_bytes!("../../../fixtures/dxil/bad-phi.dxil")[..],
        ),
        (
            "unknown dx.op opcode",
            &include_bytes!("../../../fixtures/dxil/bad-opcode.dxil")[..],
        ),
    ] {
        assert!(parse_dxbc(fixture).is_err(), "{name} was accepted");
    }
}

#[test]
fn all_container_prefixes_and_bitcode_truncations_are_bounded() {
    for fixture in [
        COMPUTE,
        VERTEX,
        PIXEL,
        STRUCTURED,
        STRUCTURED_LEGACY,
        SAMPLED_PIXEL,
        IMAGE_STORE,
        WAVE_OPS,
        SCALAR_CAST,
        FMA,
        SCALAR_OPS,
    ] {
        for size in 0..fixture.len() {
            assert!(parse_dxbc(&fixture[..size]).is_err());
        }
        let (_, bitcode) = program_bitcode(&fixture[44..]).unwrap();
        for size in 0..bitcode.len() {
            let _ = parse_bitcode(&bitcode[..size]);
        }
    }
}

#[test]
fn every_single_bit_mutation_in_original_bitcodes_is_bounded() {
    for fixture in [
        COMPUTE,
        VERTEX,
        PIXEL,
        STRUCTURED,
        STRUCTURED_LEGACY,
        SAMPLED_PIXEL,
        IMAGE_STORE,
        WAVE_OPS,
        SCALAR_CAST,
        FMA,
        SCALAR_OPS,
    ] {
        let (_, bitcode) = program_bitcode(&fixture[44..]).unwrap();
        let mut mutated = bitcode.to_vec();
        for offset in 0..bitcode.len() {
            for bit in 0..8 {
                mutated[offset] ^= 1 << bit;
                // Some mutations still describe valid IR. Neither structural
                // decoding nor semantic reconstruction may panic.
                if let Ok(blocks) = parse_bitcode(&mutated) {
                    let _ = xenora_dxil::dxil::decode(&blocks)
                        .and_then(|module| xenora_dxil::validate::validate(&module));
                }
                mutated[offset] ^= 1 << bit;
            }
        }
    }
}

#[test]
fn stat_is_inspectable_but_only_dxil_is_executable() {
    use xenora_dxbc::container::{Chunk, Container};

    let original = Container::parse(COMPUTE).unwrap();
    let bitcode = original.chunk(*b"DXIL").unwrap();
    let stat_only = Container::build(&[Chunk {
        fourcc: *b"STAT",
        data: bitcode,
    }])
    .unwrap();
    assert_eq!(
        inspect_part(&stat_only, *b"STAT").unwrap(),
        inspect_part(COMPUTE, *b"DXIL").unwrap()
    );
    assert_eq!(
        parse_dxbc(&stat_only).unwrap_err(),
        Error::InvalidContainer("missing program part")
    );
    let both = Container::build(&[
        Chunk {
            fourcc: *b"STAT",
            data: bitcode,
        },
        Chunk {
            fourcc: *b"DXIL",
            data: bitcode,
        },
    ])
    .unwrap();
    assert!(inspect_part(&both, *b"STAT").is_ok());
    assert_eq!(module(&both).entry, "main");
    assert_eq!(
        inspect_part(&both, *b"RDEF").unwrap_err(),
        Error::InvalidContainer("not a bitcode program part")
    );
}

#[test]
fn duplicate_executable_dxil_parts_are_refused() {
    use xenora_dxbc::container::{Chunk, Container};

    let original = Container::parse(COMPUTE).unwrap();
    let bitcode = original.chunk(*b"DXIL").unwrap();
    let duplicate = Container::build(&[
        Chunk {
            fourcc: *b"DXIL",
            data: bitcode,
        },
        Chunk {
            fourcc: *b"DXIL",
            data: bitcode,
        },
    ])
    .unwrap();
    // The retail checksum and outer chunk bounds are valid. Duplicate
    // executable admission must be refused by xenora-dxil.
    assert_eq!(Container::parse(&duplicate).unwrap().chunks.len(), 2);
    assert_eq!(
        parse_dxbc(&duplicate).unwrap_err(),
        Error::InvalidContainer("duplicate program part")
    );
}

#[test]
fn header_and_metadata_disagreements_are_refused_with_valid_container_digest() {
    use xenora_dxbc::container::{Chunk, Container};

    let original = Container::parse(COMPUTE).unwrap();
    let program = original.chunk(*b"DXIL").unwrap();
    for (offset, word) in [
        (0, 0x0005_0061u32), // SM6.1 header, SM6.0 metadata
        (0, 0x0001_0060),    // vertex header, compute metadata
        (12, 0x0000_0101),   // DXIL 1.1 header, 1.0 metadata
    ] {
        let mut changed = program.to_vec();
        changed[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        let wrapped = Container::build(&[Chunk {
            fourcc: *b"DXIL",
            data: &changed,
        }])
        .unwrap();
        assert!(Container::parse(&wrapped).is_ok());
        assert!(inspect_part(&wrapped, *b"DXIL").is_ok());
        assert_eq!(
            parse_dxbc(&wrapped).unwrap_err(),
            Error::InvalidDxil("shader header and metadata disagree")
        );
    }
}

#[test]
fn public_type_annotations_are_retained() {
    use xenora_dxil::dxil::MetadataNode;

    let compute = module(COMPUTE);
    let annotation = &compute.metadata.names["dx.typeAnnotations"];
    assert_eq!(annotation.len(), 1);
    let MetadataNode::Node(fields) = &compute.metadata.nodes[annotation[0] as usize] else {
        panic!("expected a structure annotation node");
    };
    assert_eq!(fields.len(), 3);
    let MetadataNode::Value(id) = compute.metadata.nodes[fields[1] as usize - 1] else {
        panic!("expected a typed undef metadata value");
    };
    assert_eq!(compute.type_names[&compute.values[id].ty], "cb");
    let MetadataNode::Node(members) = &compute.metadata.nodes[fields[2] as usize - 1] else {
        panic!("expected a byte size and four member annotations");
    };
    assert_eq!(members.len(), 5);
    for (member, expected) in members[1..]
        .iter()
        .zip(["bias", "padding0", "padding1", "padding2"])
    {
        let MetadataNode::Node(tags) = &compute.metadata.nodes[*member as usize - 1] else {
            panic!("expected field annotation");
        };
        assert_eq!(tags.len(), 6);
        let MetadataNode::Text(name) = &compute.metadata.nodes[tags[1] as usize - 1] else {
            panic!("expected an annotated field name");
        };
        assert_eq!(name, expected);
    }
}

#[test]
fn seeded_multi_bit_corruption_and_truncation_are_bounded() {
    // Reproducible xorshift32 stream, independent of the reader and with
    // multiple errors in the same bitstream rather than isolated bit flips.
    let mut state = 0x6d2b_79f5u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize
    };
    let fixtures = [
        COMPUTE,
        VERTEX,
        PIXEL,
        STRUCTURED,
        STRUCTURED_LEGACY,
        SAMPLED_PIXEL,
        IMAGE_STORE,
        WAVE_OPS,
        SCALAR_CAST,
        FMA,
        SCALAR_OPS,
    ];
    for trial in 0..1024 {
        let fixture = fixtures[next() % fixtures.len()];
        let (_, original) = program_bitcode(&fixture[44..]).unwrap();
        let mut mutated = original.to_vec();
        let flips = 2 + next() % 7;
        for _ in 0..flips {
            let offset = next() % mutated.len();
            mutated[offset] ^= 1 << (next() % 8);
        }
        if trial % 2 == 0 {
            // Retain alignment for a substantial portion of shortened
            // streams so that structural block decoding is exercised.
            let size = 4 * (next() % (mutated.len() / 4));
            mutated.truncate(size);
        }
        if let Ok(blocks) = parse_bitcode(&mutated) {
            let _ = xenora_dxil::dxil::decode(&blocks)
                .and_then(|module| xenora_dxil::validate::validate(&module));
        }
    }
}

#[test]
fn fma_requires_double_and_extended_double_shader_flags() {
    use xenora_dxil::validate::validate;

    let mut parsed = module(FMA);
    parsed.shader_flags &= !(1 << 6);
    assert_eq!(
        validate(&parsed),
        Err(Error::InvalidDxil("missing Fma shader flags"))
    );
    parsed.shader_flags |= 1 << 6;
    parsed.shader_flags &= !(1 << 2);
    assert_eq!(
        validate(&parsed),
        Err(Error::InvalidDxil("missing double precision shader flag"))
    );
}
