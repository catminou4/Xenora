// SPDX-License-Identifier: GPL-3.0-or-later

mod common;
use common::*;
use xenora_dxbc::container::{Chunk, Container, checksum};
use xenora_dxbc::decode::{Shader, ShaderStage};
use xenora_dxbc::disasm::disassemble;
use xenora_dxbc::interp::{execute_compute, render_triangle};
use xenora_dxbc::msl::{compute_msl, graphics_msl};

#[test]
fn public_container_metadata_and_disassembly() {
    let compute = Container::parse(CS).unwrap();
    assert_eq!(compute.shader().unwrap().stage, ShaderStage::Compute);
    assert_eq!(
        compute.shader().unwrap().thread_group_size(),
        Some([4, 1, 1])
    );
    assert_eq!(
        compute.reflection().unwrap().constant_buffers[0].variables[0].name,
        "Bias"
    );
    let resources = compute.reflection().unwrap().resource_bindings;
    assert_eq!(
        resources
            .iter()
            .map(|r| (r.name.as_str(), r.kind, r.bind_point))
            .collect::<Vec<_>>(),
        [("Constants", 0, 0), ("Words", 5, 0), ("Output", 8, 0)]
    );
    assert_eq!(compute.statistics().unwrap().temp_register_count(), 6);
    assert!(compute.chunk(*b"RTS0").is_some());
    let text = disassemble(&compute.shader().unwrap());
    for mnemonic in [
        "cs_5_0",
        "ld_structured",
        "atomic_iadd",
        "sync",
        "loop",
        "breakc_nz",
    ] {
        assert!(text.contains(mnemonic), "missing {mnemonic}: {text}");
    }
    let vertex = Container::parse(VS).unwrap();
    assert_eq!(vertex.shader().unwrap().stage, ShaderStage::Vertex);
    assert_eq!(vertex.input_signature().unwrap()[0].name, "POSITION");
    assert_eq!(vertex.output_signature().unwrap()[0].system_value, 1);
    assert_eq!(vertex.output_signature().unwrap()[1].register, 1);
    let pixel = Container::parse(PS).unwrap();
    assert_eq!(pixel.shader().unwrap().stage, ShaderStage::Pixel);
    assert_eq!(pixel.input_signature().unwrap()[0].name, "TEXCOORD");
    assert!(disassemble(&pixel.shader().unwrap()).contains("discard_nz"));
    assert!(Container::parse(&Container::build(&compute.chunks).unwrap()).is_ok());
}

#[test]
fn original_compute_words_and_msl() {
    let cs = shader(CS);
    assert_eq!(execute_compute(&cs, &INPUT).unwrap(), EXPECTED_WORDS);
    let msl = compute_msl(&cs, INPUT.len()).unwrap();
    assert!(msl.contains("threadgroup_barrier"));
    assert!(msl.contains("atomic_fetch_add_explicit"));
    assert!(execute_compute(&cs, &INPUT[..7]).is_err());
}

#[test]
fn original_raster_pixels_and_msl() {
    let vs = shader(VS);
    let ps = shader(PS);
    let tex = texture();
    let msl = graphics_msl(&vs, &ps).unwrap();
    assert!(msl.contains("discard_fragment"));
    assert!(msl.contains("texture2d"));
    for (perspective, positions, constants) in [
        (false, POSITIONS, CONSTANTS),
        (true, PERSPECTIVE_POSITIONS, PERSPECTIVE_CONSTANTS),
    ] {
        let actual =
            render_triangle(&vs, &ps, &positions, &constants, EXTENT, CLEAR, Some(&tex)).unwrap();
        assert_eq!(
            actual,
            expected_pixels(perspective),
            "perspective={perspective}"
        );
    }
    assert!(render_triangle(&vs, &ps, &POSITIONS, &CONSTANTS, EXTENT, CLEAR, None).is_err());
}

#[test]
fn deterministic_container_and_token_robustness() {
    for bytes in [CS, VS, PS] {
        let container = Container::parse(bytes).unwrap();
        assert_eq!(&checksum(&bytes[20..]), &bytes[4..20]);
        for len in 0..bytes.len() {
            assert!(Container::parse(&bytes[..len]).is_err(), "prefix {len}");
        }
        let mut candidate = bytes.to_vec();
        for offset in 0..candidate.len() {
            for bit in 0..8 {
                candidate[offset] ^= 1 << bit;
                assert!(
                    Container::parse(&candidate).is_err(),
                    "bit {bit}, byte {offset}"
                );
                candidate[offset] ^= 1 << bit;
            }
        }
        // Structural checks are independent of the checksum rejection.
        let mut overlap = bytes.to_vec();
        overlap.copy_within(32..36, 36);
        assert!(Container::parse_with_checksum(&overlap, false).is_err());
        let mut outside = bytes.to_vec();
        outside[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Container::parse_with_checksum(&outside, false).is_err());
        let code = container.chunk(*b"SHEX").unwrap();
        for length in 0..code.len() {
            assert!(Shader::decode(&code[..length]).is_err());
        }
        // Direct token decoding also receives bitwise changes without a
        // container checksum, so its own bounds and typed errors are exercised.
        let mut token_candidate = code.to_vec();
        for offset in 0..token_candidate.len() {
            for bit in 0..8 {
                token_candidate[offset] ^= 1 << bit;
                let _ = Shader::decode(&token_candidate);
                token_candidate[offset] ^= 1 << bit;
            }
        }
        // Validate nested metadata from changed payloads after a structural
        // admission succeeds, independently of the default checksum gate.
        for offset in (0..candidate.len()).step_by(3) {
            candidate[offset] ^= 0x80;
            if let Ok(partial) = Container::parse_with_checksum(&candidate, false) {
                let _ = partial.shader();
                let _ = partial.reflection();
                let _ = partial.input_signature();
                let _ = partial.output_signature();
                let _ = partial.statistics();
            }
            candidate[offset] ^= 0x80;
        }
    }
}

#[test]
fn structural_and_semantic_refusals() {
    let container = Container::parse(CS).unwrap();
    let shader_chunk = container.chunk(*b"SHEX").unwrap();
    assert!(
        Container::build(&[
            Chunk {
                fourcc: *b"SHEX",
                data: shader_chunk
            },
            Chunk {
                fourcc: *b"SHDR",
                data: shader_chunk
            },
        ])
        .is_err()
    );
    let vs = Container::parse(VS).unwrap();
    let mut mask = vs.chunk(*b"ISGN").unwrap().to_vec();
    mask[8 + 20] |= 0x80;
    let invalid = Container::build(&[Chunk {
        fourcc: *b"ISGN",
        data: &mask,
    }])
    .unwrap();
    assert!(
        Container::parse(&invalid)
            .unwrap()
            .input_signature()
            .is_err()
    );

    let mut bad = shader(CS);
    bad.instructions.retain(|i| i.opcode != 22);
    assert!(execute_compute(&bad, &INPUT).is_err());
    let mut bad = shader(CS);
    bad.instructions
        .iter_mut()
        .find(|i| i.opcode == 104)
        .unwrap()
        .data[0] = 1;
    assert!(execute_compute(&bad, &INPUT).is_err());
    let mut bad = shader(CS);
    bad.instructions
        .iter_mut()
        .find(|i| i.opcode == 155)
        .unwrap()
        .data[0] = 0;
    assert!(execute_compute(&bad, &INPUT).is_err());
    assert!(compute_msl(&bad, INPUT.len()).is_err());
}
