// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_d3d9::{
    bytecode::{parse, parse_bytes, parse_prefix},
    interp::{Constants, Inputs, run_quad},
    msl,
};
const VS: &[u8] = include_bytes!("relative.vs.bin");
const PS: &[u8] = include_bytes!("quad.ps.bin");
const EXPECTED: &[u8] = include_bytes!("quad.expected.bin");
fn words(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}
#[test]
fn relative_vertex_addressing() {
    let shader = parse_bytes(VS).unwrap();
    let mut constants = Constants::default();
    constants.float[2] = [1., 2., 3., 4.];
    let mut input = Inputs::default();
    input.inputs[0][0] = 1.75;
    let output = run_quad(&shader, &[input; 4], &constants, |_| [0.; 4]).unwrap();
    assert_eq!(output[0].position, [1., 2., 3., 4.]);
    input.inputs[0][0] = -1.;
    assert!(run_quad(&shader, &[input; 4], &constants, |_| [0.; 4]).is_err());
}
#[test]
fn quad_derivative_rep_lod_and_kill() {
    let shader = parse_bytes(PS).unwrap();
    let mut input = [Inputs::default(); 4];
    for (n, (u, v)) in [(0., 0.), (0.25, 0.), (0., 0.5), (0.25, 0.5)]
        .into_iter()
        .enumerate()
    {
        input[n].inputs[0] = [u, v, 0., 1.];
    }
    input[3].inputs[1][2] = -1.;
    let output = run_quad(&shader, &input, &Constants::default(), |s| {
        assert_eq!(s.sampler, 0);
        [s.coords[0], s.coords[1], s.lod.unwrap(), 1.]
    })
    .unwrap();
    let actual: Vec<_> = output
        .iter()
        .flat_map(|o| o.colors[..2].iter().flatten().map(|v| v.to_bits()))
        .collect();
    assert_eq!(actual, words(EXPECTED));
    assert_eq!(output.map(|o| o.discarded), [false, false, false, true]);
}
#[test]
fn prefix_and_versions() {
    let mut shader = words(VS);
    let count = shader.len();
    shader.extend_from_slice(&[0xffff, 0x12345678]);
    let (_, read) = parse_prefix(&shader).unwrap();
    assert_eq!(read, count);
    assert!(parse(&shader).is_err());
    let sm1 = [0xfffe0101, 1, 0xc00f0000, 0x90e40000, 0xffff];
    let sm2 = [0xffff0200, 0x02000001, 0x800f0800, 0xa0e40000, 0xffff];
    assert!(parse(&sm1).is_ok());
    assert!(parse(&sm2).is_ok());
    let unbalanced = [0xffff0300, 0x0000002b, 0xffff];
    assert!(parse(&unbalanced).is_err());
}
#[test]
fn generated_msl_contains_stage_operations() {
    let msl = msl::emit(&parse_bytes(VS).unwrap(), &parse_bytes(PS).unwrap()).unwrap();
    for op in [
        "d3d9_vertex",
        "d3d9_fragment",
        "dfdx(",
        "dfdy(",
        "level(",
        "discard_fragment()",
        "[[color(1)]]",
    ] {
        assert!(msl.contains(op), "missing {op}");
    }
}
#[test]
fn bounded_malformed_streams() {
    let mut rng = 0x6f31abcd_u32;
    for bytes in [VS, PS] {
        for n in 0..bytes.len() {
            assert!(parse_bytes(&bytes[..n]).is_err());
        }
        let reference = words(bytes);
        for _ in 0..20_000 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut changed = reference.clone();
            let index = rng as usize % changed.len();
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            changed[index] ^= rng;
            let _ = parse(&changed);
        }
    }
}

#[test]
fn relative_input_banks_and_stage_constraints() {
    // vs_3_0: mova a0.x, c0.x; mov o0, v0[a0.x]
    let vs = [
        0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, 0x0200001f, 0x80000005, 0x900f0001,
        0x0200001f, 0x80000000, 0xe00f0000, 0x0200002e, 0xb0010000, 0xa0000000, 0x03000001,
        0xe00f0000, 0x90e42000, 0xb0000000, 0xffff,
    ];
    let shader = parse(&vs).unwrap();
    let mut inputs = Inputs::default();
    inputs.inputs[1] = [1., 2., 3., 4.];
    let mut constants = Constants::default();
    constants.float[0][0] = 1.;
    assert_eq!(
        run_quad(&shader, &[inputs; 4], &constants, |_| [0.; 4]).unwrap()[0].position,
        [1., 2., 3., 4.]
    );
    constants.float[0][0] = 16.;
    assert!(run_quad(&shader, &[inputs; 4], &constants, |_| [0.; 4]).is_err());
    // ps_3_0: loop aL,i0 with count 1, initial aL=1; mov r0,v0[aL]
    let ps = [
        0xffff0300, 0x0200001f, 0x80000005, 0x900f0000, 0x0200001f, 0x80010005, 0x900f0001,
        0x05000030, 0xf00f0000, 1, 1, 0, 0, 0x0200001b, 0xf0e40800, 0xf0e40000, 0x03000001,
        0x800f0000, 0x90e42000, 0xf0000800, 0x0000001d, 0x02000001, 0x800f0800, 0x80e40000, 0xffff,
    ];
    let shader = parse(&ps).unwrap();
    assert_eq!(
        run_quad(&shader, &[inputs; 4], &constants, |_| [0.; 4]).unwrap()[0].colors[0],
        [1., 2., 3., 4.]
    );
    let mut invalid = ps;
    invalid[10] = 10; // first loop counter outside 10 ps_3_0 input registers
    let shader = parse(&invalid).unwrap();
    assert!(run_quad(&shader, &[inputs; 4], &constants, |_| [0.; 4]).is_err());
    invalid = ps;
    invalid[18] = 0xa0e42000; // ps constant relative indexing forbidden
    assert!(parse(&invalid).is_err());
    invalid = ps;
    invalid[19] = 0xb0000000; // ps a0 relative addressing forbidden
    assert!(parse(&invalid).is_err());
}

#[test]
fn rejects_invalid_operand_forms() {
    // VS cannot write pixel color, PS cannot write vertex output or read c224.
    for shader in [
        [0xfffe0300, 0x02000001, 0x800f0800, 0xa0e40000, 0xffff],
        [0xffff0300, 0x02000001, 0xe00f0000, 0xa0e40000, 0xffff],
        [0xffff0300, 0x02000001, 0x800f0800, 0xa0e400e0, 0xffff],
        [0xffff0300, 0x0200002e, 0xb0010000, 0xa0000000, 0xffff],
        [0xfffe0101, 0x00000023, 0x800f0000, 0xa0e40000, 0xffff],
        // Depth must have replicated source and implicit full mask.
        [0xffff0300, 0x02000001, 0x900f0800, 0xa0e40000, 0xffff],
        [0xffff0300, 0x02000001, 0x90010800, 0xa0000000, 0xffff],
    ] {
        assert!(parse(&shader).is_err(), "{shader:08x?}");
    }
    assert!(parse(&[0xffff0300, 0x02000001, 0x900f0800, 0xa0000000, 0xffff]).is_ok());
    // texldl must target a temporary; sampler swizzles are unsupported.
    let texture = [
        0xffff0300, 0x0200001f, 0x90000000, 0xa00f0800, 0x0300005f, 0x800f0000, 0xa0e40000,
        0xa0e40800, 0xffff,
    ];
    assert!(parse(&texture).is_ok());
    let mut bad = texture;
    bad[5] = 0x800f0800;
    assert!(parse(&bad).is_err());
    bad = texture;
    bad[7] = 0xa0000800;
    assert!(parse(&bad).is_err());
    // Predication is restricted to replicated predicate components.
    let pred = [
        0xffff0300, 0x13000001, 0x800f0000, 0xa0e40000, 0xb0001000, 0xffff,
    ];
    assert!(parse(&pred).is_ok());
    let mut bad = pred;
    bad[4] = 0xb0e41000;
    assert!(parse(&bad).is_err());
}

#[test]
fn typed_metal_vertex_attributes() {
    use xenora_d3d9::raster::{VertexElement, VertexFormat};
    let vs = parse_bytes(VS).unwrap();
    let ps = parse_bytes(PS).unwrap();
    let layout = [
        VertexFormat::Float1,
        VertexFormat::Float2,
        VertexFormat::Float3,
        VertexFormat::Float4,
        VertexFormat::D3dColor,
        VertexFormat::Ubyte4,
        VertexFormat::Ubyte4N,
        VertexFormat::Short2N,
        VertexFormat::Short4N,
    ]
    .into_iter()
    .enumerate()
    .map(|(register, format)| VertexElement {
        stream: 0,
        offset: 0,
        format,
        register,
    })
    .collect::<Vec<_>>();
    let msl = msl::emit_layout(&vs, &ps, &layout).unwrap();
    for expected in [
        "float a0 [[attribute(0)]]",
        "float2 a1 [[attribute(1)]]",
        "float3 a2 [[attribute(2)]]",
        "float4 a4 [[attribute(4)]]",
        "uint4 a5 [[attribute(5)]]",
        "float2 a7 [[attribute(7)]]",
        "v[0]=float4(attributes.a0,0.0f,0.0f,1.0f)",
        "v[5]=float4(attributes.a5)",
        "v[7]=float4(attributes.a7,0.0f,1.0f)",
    ] {
        assert!(msl.contains(expected), "missing {expected}");
    }
    assert!(msl::emit_layout(&vs, &ps, &[layout[0], layout[0]]).is_err());
}

const CTAB: &[u8] = include_bytes!("ctab.ps.bin");
#[test]
fn ctab_type_tree_and_register_defaults() {
    use xenora_d3d9::bytecode::{ParameterClass as Class, ParameterType as Type};
    let shader = parse_bytes(CTAB).unwrap();
    let constants = &shader.constants;
    assert_eq!(constants.len(), 5);
    let settings = &constants[0];
    assert_eq!(
        (
            &*settings.name,
            settings.register_set,
            settings.register_index,
            settings.register_count
        ),
        ("settings", 2, 0, 2)
    );
    let ty = &settings.type_info;
    assert_eq!(ty.class, Class::Struct);
    assert_eq!(ty.elements, 1);
    assert_eq!(ty.members.len(), 2);
    assert_eq!(ty.members[0].name, "tint");
    assert_eq!(ty.members[0].type_info.class, Class::Vector);
    assert_eq!(ty.members[0].type_info.parameter_type, Type::Float);
    assert_eq!(ty.members[0].type_info.columns, 4);
    let nested = &ty.members[1];
    assert_eq!(nested.name, "nested");
    assert_eq!(nested.type_info.class, Class::Struct);
    assert_eq!(nested.type_info.members[0].name, "strength");
    assert_eq!(nested.type_info.members[0].type_info.class, Class::Scalar);
    assert_eq!(
        settings.default_words.as_deref(),
        Some(
            [1f32, 2., 3., 4., 5., 0., 0., 0.]
                .map(f32::to_bits)
                .as_slice()
        )
    );
    assert_eq!(constants[1].type_info.parameter_type, Type::Bool);
    assert_eq!(constants[1].default_words.as_deref(), Some([1].as_slice()));
    assert_eq!(constants[2].type_info.parameter_type, Type::Int);
    assert_eq!(
        constants[2].default_words.as_deref(),
        Some([0xffff_fffe, 0, 17, 42].as_slice())
    );
    assert_eq!(constants[3].type_info.class, Class::Object);
    assert_eq!(constants[3].type_info.parameter_type, Type::Sampler2D);
    assert_eq!(constants[3].default_words, None);
    let matrices = &constants[4];
    assert_eq!(
        (
            &*matrices.name,
            matrices.register_index,
            matrices.register_count
        ),
        ("transforms", 2, 4)
    );
    assert_eq!(matrices.type_info.class, Class::MatrixColumns);
    assert_eq!(
        (
            matrices.type_info.rows,
            matrices.type_info.columns,
            matrices.type_info.elements
        ),
        (3, 2, 2)
    );
    assert!(shader.constant_metadata_bytes() >= std::mem::size_of_val(constants.as_slice()));
    // CTAB default data is metadata. Only an explicit shader-register write or
    // D3DX SetDefaults applies values; simply parsing must not initialize c0.
    let out = run_quad(
        &shader,
        &[Inputs::default(); 4],
        &Constants::default(),
        |_| [0.; 4],
    )
    .unwrap();
    assert_eq!(out[0].colors[0], [0.; 4]);
}

fn ctab_dword(at: usize) -> u32 {
    u32::from_le_bytes(CTAB[12 + at..16 + at].try_into().unwrap())
}
fn ctab_mutation(at: usize, data: &[u8]) -> Vec<u8> {
    let mut bytes = CTAB.to_vec();
    bytes[12 + at..12 + at + data.len()].copy_from_slice(data);
    bytes
}
#[test]
fn ctab_rejects_invalid_ranges_types_members_and_defaults() {
    let root = ctab_dword(28 + 12) as usize;
    let members = ctab_dword(root + 12) as usize;
    let member_type = ctab_dword(members + 4) as usize;
    let default = ctab_dword(28 + 16);
    let payload_len =
        (((u32::from_le_bytes(CTAB[4..8].try_into().unwrap()) >> 16) & 0x7fff) - 1) * 4;
    for (at, value) in [
        (4, u32::MAX),               // creator string
        (24, payload_len),           // target string just beyond CTAB
        (8, 0xfffe0300),             // shader version mismatch
        (12, 513),                   // constant-count cap
        (16, 4),                     // constant array overlaps header
        (28, u32::MAX),              // constant name
        (28 + 12, payload_len - 4),  // incomplete TYPEINFO
        (28 + 16, payload_len - 4),  // incomplete FLOAT4 defaults
        (28 + 16, root as u32),      // default overlaps TYPEINFO
        (root + 12, payload_len),    // invalid member array offset
        (members + 4, root as u32),  // cyclic member type
        (members + 4, payload_len),  // invalid member type
        (members, u32::MAX),         // invalid member name
        (28 + 20 * 3 + 16, default), // sampler defaults unsupported
    ] {
        assert!(
            parse_bytes(&ctab_mutation(at, &value.to_le_bytes())).is_err(),
            "corrupt CTAB DWORD at {at}"
        );
    }
    for (at, value) in [
        (28 + 4, 4u16),        // unknown register set
        (28 + 6, 223),         // register range extends beyond ps_3_0 c223
        (28 + 8, 0),           // empty register count
        (28 + 10, 1),          // reserved field
        (root, 6),             // invalid class
        (member_type + 2, 19), // unsupported data type
        (member_type + 6, 5),  // float vector dimension >4
        (member_type + 8, 0),  // zero array extent
        (root + 10, 1025),     // member count exceeds limit
    ] {
        assert!(
            parse_bytes(&ctab_mutation(at, &value.to_le_bytes())).is_err(),
            "corrupt CTAB WORD at {at}"
        );
    }
    let first = words(CTAB);
    let comment_end = 2 + (((first[1] >> 16) & 0x7fff) as usize);
    let mut duplicate = first[..comment_end].to_vec();
    duplicate.extend_from_slice(&first[1..]);
    assert!(parse(&duplicate).is_err());
}

#[test]
fn ctab_type_tree_depth_is_bounded() {
    let input = words(CTAB);
    let comment_end = 2 + (((input[1] >> 16) & 0x7fff) as usize);
    let mut table = CTAB[12..comment_end * 4].to_vec();
    let root = ctab_dword(28 + 12) as usize;
    let old_members = ctab_dword(root + 12) as usize;
    let name = ctab_dword(old_members);
    let mut child = ctab_dword(old_members + 4);
    // Append seventeen single-member types. Each node shares the original
    // member-name string, but the graph is acyclic and exceeds the depth cap.
    for _ in 0..17 {
        let member = table.len() as u32;
        table.extend(name.to_le_bytes());
        table.extend(child.to_le_bytes());
        child = table.len() as u32;
        for field in [5u16, 0, 1, 1, 1, 1] {
            table.extend(field.to_le_bytes());
        }
        table.extend(member.to_le_bytes());
    }
    table[40..44].copy_from_slice(&child.to_le_bytes());
    let payload = words(&table);
    let mut shader = vec![
        input[0],
        0xfffe | ((payload.len() as u32 + 1) << 16),
        0x42415443,
    ];
    shader.extend(payload);
    shader.extend_from_slice(&input[comment_end..]);
    let error = parse(&shader).unwrap_err();
    assert!(
        error.message.contains("type recursion or node limit"),
        "{error}"
    );
}

#[test]
fn baseline_and_extended_sm2_profiles_are_distinct() {
    let extended = [
        0xffff0201, 0x0200001f, 0x90000000, 0xa00f0800, // dcl_2d s0
        0x0200001f, 0x80000000, 0xb00f0000, // dcl t0
        0x0200005b, 0x800f0001, 0xb0e40000, // dsx r1,t0
        0x0200005c, 0x800f0002, 0xb0e40000, // dsy r2,t0
        0x0500005d, 0x800f0000, 0xb0e40000, 0xa0e40800, 0x80e40001, 0x80e40002, 0x02000001,
        0x800f0800, 0x80e40000, 0xffff,
    ];
    assert!(parse(&extended).is_ok());
    let mut baseline = extended;
    baseline[0] = 0xffff0200;
    assert!(parse(&baseline).is_err());
    // Each extended-only operation must be refused independently.
    let dsx = [
        0xffff0200, 0x0200005b, 0x800f0000, 0xa0e40000, 0x02000001, 0x800f0800, 0x80e40000, 0xffff,
    ];
    assert!(parse(&dsx).is_err());
    let texldd = [
        0xffff0200, 0x0200001f, 0x90000000, 0xa00f0800, 0x0500005d, 0x800f0000, 0x80e40001,
        0xa0e40800, 0x80e40002, 0x80e40003, 0x02000001, 0x800f0800, 0x80e40000, 0xffff,
    ];
    assert!(parse(&texldd).is_err());
    let predicate = [
        0xffff0201, 0x0301005e, 0xb00f1000, 0xa0000000, 0xa0000001, 0x13000001, 0x800f0000,
        0xa0e40000, 0xb0001000, 0x02000001, 0x800f0800, 0x80e40000, 0xffff,
    ];
    assert!(parse(&predicate).is_ok());
    let mut baseline = predicate;
    baseline[0] = 0xffff0200;
    assert!(parse(&baseline).is_err());
    let vs_pred = [
        0xfffe0201, 0x0301005e, 0xb00f1000, 0xa0000000, 0xa0000001, 0x13000001, 0x800f0000,
        0xa0e40000, 0xb0001000, 0x02000001, 0xc00f0000, 0x80e40000, 0xffff,
    ];
    assert!(parse(&vs_pred).is_ok());
    let mut baseline = vs_pred;
    baseline[0] = 0xfffe0200;
    assert!(parse(&baseline).is_err());
    let vs_static = [
        0xfffe0200, 0x0200002f, 0xe00f0800, 1, 0x01000028, 0xe0000800, 0x02000001, 0x800f0000,
        0xa0e40000, 0x0000002b, 0x02000001, 0xc00f0000, 0x80e40000, 0xffff,
    ];
    assert!(parse(&vs_static).is_ok());
}

#[test]
fn sm2_color_output_requires_full_unconditional_contiguous_movs() {
    let valid = [
        0xffff0200, 0x02000001, 0x800f0801, 0xa0e40001, 0x02000001, 0x800f0800, 0xa0e40000, 0xffff,
    ];
    assert!(parse(&valid).is_ok());
    let mut invalid = valid;
    invalid[2] = 0x800f0802; // gap oC1
    assert!(parse(&invalid).is_err());
    invalid = valid;
    invalid[2] = 0x800f0800; // duplicate oC0
    assert!(parse(&invalid).is_err());
    invalid = valid;
    invalid[5] = 0x800f0802; // no oC0
    assert!(parse(&invalid).is_err());
    for (dst, src) in [
        (0x80010800, 0xa0e40000),
        (0x801f0800, 0xa0e40000),
        (0x800f0800, 0xa0000000),
        (0x800f0800, 0xa1e40000),
    ] {
        assert!(parse(&[0xffff0200, 0x02000001, dst, src, 0xffff]).is_err());
    }
    assert!(
        parse(&[
            0xffff0200, 0x03000002, 0x800f0800, 0xa0e40000, 0xa0e40001, 0xffff
        ])
        .is_err()
    );
    assert!(parse(&[0xffff0200, 0x02000001, 0x800f0000, 0xa0e40000, 0xffff]).is_err());
    let conditional = [
        0xffff0201, 0x0200002f, 0xe00f0800, 1, 0x01000028, 0xe0000800, 0x02000001, 0x800f0800,
        0xa0e40000, 0x0000002b, 0xffff,
    ];
    assert!(parse(&conditional).is_err());
}

#[test]
fn sm3_sparse_color_outputs_are_static() {
    let sparse = [
        0xffff0300, 0x02000001, 0x800f0802, 0xa0e40000, 0x02000001, 0x80010802, 0xa0000001, 0xffff,
    ];
    assert!(parse(&sparse).is_ok());
    let conditional = [
        0xffff0300, 0x0200002f, 0xe00f0800, 1, 0x01000028, 0xe0000800, 0x02000001, 0x800f0800,
        0xa0e40000, 0x0000002b, 0xffff,
    ];
    assert!(parse(&conditional).is_err());
    let predicated = [
        0xffff0300, 0x13000001, 0x800f0800, 0xa0e40000, 0xb0001000, 0xffff,
    ];
    assert!(parse(&predicated).is_err());
}
