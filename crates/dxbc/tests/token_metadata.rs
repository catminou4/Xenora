// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent field-level witnesses for extended public token and signature layouts.

use xenora_dxbc::container::{Chunk, Container, Reflection};
use xenora_dxbc::decode::{ComponentSelection, OperandModifier, Shader};

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn extended_signature_records_preserve_stream_and_precision() {
    // Legacy OSG5 adds a stream word. The *_1 variants also add min precision.
    for (tag, precision) in [
        (*b"ISG1", true),
        (*b"OSG1", true),
        (*b"PSG1", true),
        (*b"OSG5", false),
    ] {
        let name = if precision { 40 } else { 36 };
        let mut data = words(&[1, 8, 2, name, 3, 0, 3, 5, 0x050f]);
        if precision {
            data.extend(words(&[1]));
        }
        data.extend(b"TEXCOORD\0");
        data.resize(data.len().next_multiple_of(4), 0);
        let bytes = Container::build(&[Chunk {
            fourcc: tag,
            data: &data,
        }])
        .unwrap();
        let container = Container::parse(&bytes).unwrap();
        let signature = match &tag {
            b"ISG1" => container.input_signature(),
            b"PSG1" => container.patch_signature(),
            _ => container.output_signature(),
        }
        .unwrap();
        let entry = &signature[0];
        assert_eq!(
            (entry.name.as_str(), entry.semantic_index, entry.register),
            ("TEXCOORD", 3, 5)
        );
        assert_eq!(
            (entry.stream, entry.min_precision),
            (2, u32::from(precision))
        );
        assert_eq!((entry.mask, entry.read_write_mask), (15, 5));
    }
}

#[test]
fn sm51_binding_space_and_identifier() {
    // One SM5.1 texture binding, two independently addressed register-space fields.
    let mut data = words(&[
        0,
        0,
        1,
        60,
        0x4353_0501,
        0,
        100,
        u32::from_le_bytes(*b"RD11"),
        60,
        24,
        40,
        40,
        36,
        12,
        0,
        108,
        2,
        5,
        4,
        0,
        7,
        2,
        0,
        4,
        9,
    ]);
    data.extend(b"creator\0resource\0");
    let reflection = Reflection::parse(&data).unwrap();
    let resource = &reflection.resource_bindings[0];
    assert_eq!(resource.name, "resource");
    assert_eq!(
        (
            resource.bind_point,
            resource.bind_count,
            resource.space,
            resource.id
        ),
        (7, 2, 4, 9)
    );
}

#[test]
fn dynamic_cbv_operand_and_modifier_decode_from_public_bitfields() {
    // mov_sat r0.xyz, -|cb0[1+r1.x].yzxx|. The CB operand has two
    // immediate-index dimensions, with immediate-plus-relative in dimension 1.
    let dest = 2 | (7 << 4) | (1 << 20);
    let source = 2 | (1 << 2) | (1 << 4) | (2 << 6) | (8 << 12) | (2 << 20) | (3 << 25) | (1 << 31);
    let relative = 2 | (2 << 2) | (1 << 20);
    let program = words(&[
        0x0001_0050,
        11,
        (9 << 24) | (1 << 13) | 54,
        dest,
        0,
        source,
        1 | (3 << 6),
        0,
        1,
        relative,
        1,
    ]);
    let shader = Shader::decode(&program).unwrap();
    let mov = &shader.instructions[0];
    assert_eq!(mov.controls, 1 << 13);
    assert_eq!(mov.operands[0].components, ComponentSelection::Mask(7));
    let cb = &mov.operands[1];
    assert_eq!(cb.modifier, OperandModifier::AbsNeg);
    assert_eq!(cb.components, ComponentSelection::Swizzle([1, 2, 0, 0]));
    assert_eq!(cb.indices[0].immediate, Some(0));
    assert_eq!(cb.indices[1].immediate, Some(1));
    let relative = cb.indices[1].relative.as_ref().unwrap();
    assert_eq!(relative.kind, 0);
    assert_eq!(relative.components, ComponentSelection::Select(0));
    assert_eq!(relative.indices[0].immediate, Some(1));
}
