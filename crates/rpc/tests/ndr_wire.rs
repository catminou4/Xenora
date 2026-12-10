// SPDX-License-Identifier: GPL-3.0-or-later
use std::{collections::BTreeMap, process::Command};
use xenora_rpc::{
    mes,
    ndr::{
        ArrayKind, Correlation, CorrelationBase, CorrelationOp, Endian, Error, Field, Graph,
        PointerKind, Scalar, Syntax, Type, Value, decode, encode, parse_ndr20,
    },
    ndr64::parse_ndr64,
};

fn field(offset: u32, ty: Type) -> Field {
    Field { offset, ty }
}
fn ptr(kind: PointerKind, ty: Type) -> Type {
    Type::Pointer {
        kind,
        target: Box::new(ty),
    }
}
fn scalar(scalar: Scalar) -> Type {
    Type::Scalar(scalar)
}

fn example() -> (Type, Graph) {
    let full = ptr(PointerKind::Full, scalar(Scalar::ULong));
    let nested = ptr(
        PointerKind::Unique,
        ptr(
            PointerKind::Unique,
            Type::String {
                wide: true,
                conformant: true,
                max_count: None,
                conformance: None,
            },
        ),
    );
    let union = Type::Union {
        switch: Scalar::Long,
        arms: vec![(7, scalar(Scalar::UShort))],
        default: None,
        encapsulated: false,
        size: 2,
        arm_offset: 0,
        correlation: Some(Correlation {
            base: CorrelationBase::Normal,
            scalar: Scalar::Long,
            operation: CorrelationOp::Identity,
            offset: -40,
        }),
    };
    let array = Type::Array {
        kind: ArrayKind::Conformant,
        element: Box::new(scalar(Scalar::Byte)),
        conformance: Some(Correlation {
            base: CorrelationBase::Constant,
            scalar: Scalar::ULong,
            operation: CorrelationOp::Identity,
            offset: 3,
        }),
        variance: None,
    };
    let ty = Type::Struct {
        alignment: 8,
        size: 48,
        fields: vec![
            field(0, scalar(Scalar::Long)),
            field(8, full.clone()),
            field(16, full),
            field(24, nested.clone()),
            field(32, nested),
            field(40, union),
            field(48, array),
        ],
    };
    let graph = Graph {
        root: Value::Struct(vec![
            Value::Scalar(7),
            Value::Pointer(Some(1)),
            Value::Pointer(Some(1)),
            Value::Pointer(Some(2)),
            Value::Pointer(None),
            Value::Union {
                discriminant: 7,
                value: Box::new(Value::Scalar(0x3344)),
            },
            Value::Array {
                max_count: 3,
                offset: 0,
                values: vec![
                    Value::Scalar(0x11),
                    Value::Scalar(0x22),
                    Value::Scalar(0x33),
                ],
            },
        ]),
        referents: BTreeMap::from([
            (1, Value::Scalar(0x12345678)),
            (2, Value::Pointer(Some(3))),
            (
                3,
                Value::String {
                    max_count: 4,
                    units: vec![78, 68, 82, 0],
                },
            ),
        ]),
    };
    (ty, graph)
}
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        write!(s, "{b:02x}").unwrap();
        s
    })
}
#[test]
fn independent_python_object_bytes() {
    let script = format!("{}/tests/wire_oracle.py", env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("python3")
        .arg(script)
        .output()
        .expect("Python oracle must run");
    assert!(output.status.success(), "{:?}", output.stderr);
    let expected = String::from_utf8(output.stdout).unwrap();
    let (ty, graph) = example();
    let mut actual = Vec::new();
    for (syntax, endian) in [
        (Syntax::Ndr20, Endian::Little),
        (Syntax::Ndr20, Endian::Big),
        (Syntax::Ndr64, Endian::Little),
    ] {
        let body = encode(syntax, endian, &ty, &graph).unwrap();
        let pickle = mes::encode(syntax, endian, &ty, &graph).unwrap();
        assert_eq!(
            decode(syntax, endian, &ty, &body).unwrap(),
            (graph.clone(), body.len())
        );
        assert_eq!(
            mes::decode(syntax, &ty, &pickle).unwrap(),
            (graph.clone(), pickle.len())
        );
        assert_eq!(
            mes::align_size(syntax, endian, &ty, &graph).unwrap(),
            pickle.len()
        );
        actual.push(hex(&body));
        actual.push(hex(&pickle));
        for prefix in 0..body.len() {
            assert!(
                decode(syntax, endian, &ty, &body[..prefix]).is_err(),
                "body prefix {prefix}"
            );
        }
        for prefix in 0..pickle.len() {
            assert!(
                mes::decode(syntax, &ty, &pickle[..prefix]).is_err(),
                "pickle prefix {prefix}"
            );
        }
    }
    assert_eq!(actual.join("\n") + "\n", expected);
}

#[test]
fn invalid_counts_referents_formats_and_drep_fail() {
    let (ty, mut graph) = example();
    assert_eq!(
        encode(Syntax::Ndr64, Endian::Big, &ty, &graph),
        Err(Error::InvalidDrep)
    );
    assert_eq!(Endian::from_drep(0x12), Err(Error::InvalidDrep));
    graph.referents.remove(&1);
    assert_eq!(
        encode(Syntax::Ndr20, Endian::Little, &ty, &graph),
        Err(Error::InvalidReferent)
    );
    let bad = [0xff; 8];
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &bad),
        Err(Error::Limit)
    );
    // FC_UP with an offset from its offset field back to its own beginning.
    assert_eq!(
        parse_ndr20(&[0x12, 0, 0xfe, 0xff][..], 0),
        Err(Error::Cycle)
    );
}

#[test]
fn public_ndr20_descriptors() {
    // FC_BOGUS_STRUCT, alignment 8, native size 16, no conformant tail,
    // pointer layout at offset 12. FC_LONG, FC_ALIGNM8, FC_POINTER, FC_END.
    let bytes = [
        0x1a, 7, 16, 0, 0, 0, 6, 0, 8, 0x39, 0x36, 0x5b, 0x12, 8, 9, 0x5c,
    ];
    let ty = parse_ndr20(&bytes[..], 0).unwrap();
    assert_eq!(
        ty,
        Type::Struct {
            alignment: 8,
            size: 16,
            fields: vec![
                field(0, scalar(Scalar::Long)),
                field(8, ptr(PointerKind::Unique, scalar(Scalar::ULong)))
            ]
        }
    );
    for prefix in 0..16 {
        assert!(parse_ndr20(&bytes[..prefix], 0).is_err(), "prefix {prefix}");
    }
    let array = [0x1b, 3, 4, 0, 0x40, 0, 3, 0, 9, 0x5b];
    assert_eq!(
        parse_ndr20(&array[..], 0).unwrap(),
        Type::Array {
            kind: ArrayKind::Conformant,
            element: Box::new(scalar(Scalar::ULong)),
            conformance: Some(Correlation {
                base: CorrelationBase::Constant,
                scalar: Scalar::ULong,
                operation: CorrelationOp::Identity,
                offset: 3
            }),
            variance: None
        }
    );
}

#[test]
fn public_ndr64_pointer_and_bogus_structure() {
    let mut bytes = [0; 128];
    // Guest descriptor region begins at address 8.
    bytes[8..16].copy_from_slice(&[0x34, 7, 3, 0, 16, 0, 0, 0]);
    bytes[32..40].copy_from_slice(&80u64.to_le_bytes());
    bytes[40] = 5;
    bytes[48..52].copy_from_slice(&[0x90, 0, 4, 0]);
    bytes[56] = 0x14;
    bytes[64] = 0x93;
    bytes[80] = 0x23;
    bytes[88..96].copy_from_slice(&104u64.to_le_bytes());
    bytes[104] = 6;
    let ty = parse_ndr64(&bytes[..], 8).unwrap();
    assert_eq!(
        ty,
        Type::Struct {
            alignment: 8,
            size: 16,
            fields: vec![
                field(0, scalar(Scalar::Long)),
                field(8, ptr(PointerKind::Full, scalar(Scalar::ULong)))
            ]
        }
    );
    bytes[88..96].copy_from_slice(&8u64.to_le_bytes());
    assert_eq!(parse_ndr64(&bytes[..], 8), Err(Error::Cycle));
}

#[test]
fn deterministic_corruption_exercises_bounded_readers() {
    let (ty, graph) = example();
    let wire = encode(Syntax::Ndr20, Endian::Little, &ty, &graph).unwrap();
    let mut state = 0x1234_5678u32;
    for _ in 0..16_384 {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let mut bytes = wire.clone();
        let index = state as usize % bytes.len();
        bytes[index] ^= (state >> 8) as u8;
        let _ = decode(Syntax::Ndr20, Endian::Little, &ty, &bytes);
        let mut descriptor = [0u8; 64];
        for byte in &mut descriptor {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            *byte = state as u8;
        }
        let _ = parse_ndr20(&descriptor[..], 0);
        let _ = parse_ndr64(&descriptor[..], 1);
    }
}

#[test]
fn primitive_type_serialization_v1_omits_private_header() {
    let ty = scalar(Scalar::ULong);
    let graph = Graph {
        root: Value::Scalar(0x11223344),
        referents: BTreeMap::new(),
    };
    let encoded = mes::encode(Syntax::Ndr20, Endian::Big, &ty, &graph).unwrap();
    assert_eq!(
        encoded,
        [
            1, 0, 8, 0, 0xcc, 0xcc, 0xcc, 0xcc, 0x11, 0x22, 0x33, 0x44, 0, 0, 0, 0
        ]
    );
    assert_eq!(
        mes::decode(Syntax::Ndr20, &ty, &encoded).unwrap(),
        (graph, 16)
    );
}

#[test]
fn procedure_parameters_share_alignment_origin() {
    use xenora_rpc::ndr::{decode_parameters, encode_parameters};
    let params = [
        (
            scalar(Scalar::Byte),
            Graph {
                root: Value::Scalar(1),
                referents: BTreeMap::new(),
            },
        ),
        (
            scalar(Scalar::Hyper),
            Graph {
                root: Value::Scalar(0x0102030405060708),
                referents: BTreeMap::new(),
            },
        ),
        (
            scalar(Scalar::Long),
            Graph {
                root: Value::Scalar(0xfedcba98),
                referents: BTreeMap::new(),
            },
        ),
    ];
    let encoded = encode_parameters(Syntax::Ndr20, Endian::Little, &params).unwrap();
    assert_eq!(
        encoded,
        [
            1, 0, 0, 0, 0, 0, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1, 0x98, 0xba, 0xdc, 0xfe
        ]
    );
    let types: Vec<_> = params.iter().map(|(ty, _)| ty.clone()).collect();
    let graphs: Vec<_> = params.iter().map(|(_, graph)| graph.clone()).collect();
    assert_eq!(
        decode_parameters(Syntax::Ndr20, Endian::Little, &types, &encoded).unwrap(),
        graphs
    );
    assert!(decode_parameters(Syntax::Ndr20, Endian::Little, &types, &encoded[..19]).is_err());
}

#[test]
fn narrow_signed_scalar_keeps_native_bits() {
    let ty = scalar(Scalar::Enum16);
    let graph = Graph {
        root: Value::Scalar(32767),
        referents: BTreeMap::new(),
    };
    let wire = encode(Syntax::Ndr20, Endian::Little, &ty, &graph).unwrap();
    assert_eq!(wire, [255, 127]);
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &[255, 255]),
        Err(Error::InvalidFormat)
    );
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &wire).unwrap(),
        (graph, 2)
    );
    let ty = scalar(Scalar::Int3264);
    let graph = Graph {
        root: Value::Scalar(u64::MAX),
        referents: BTreeMap::new(),
    };
    let wire = encode(Syntax::Ndr20, Endian::Little, &ty, &graph).unwrap();
    assert_eq!(wire, [255, 255, 255, 255]);
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &wire).unwrap(),
        (graph, 4)
    );
}

#[test]
fn flat_ndr64_pointer_structure_uses_pointer_layout() {
    let mut bytes = [0u8; 96];
    // FC64_PSTRUCT header followed by FC64_NO_REPEAT, instance offset,
    // pointer descriptor and FC64_END.
    bytes[8..16].copy_from_slice(&[0x31, 7, 1, 0, 16, 0, 0, 0]);
    bytes[16] = 0x80;
    bytes[24..28].copy_from_slice(&8u32.to_le_bytes());
    bytes[32] = 0x21;
    bytes[40..48].copy_from_slice(&64u64.to_le_bytes());
    bytes[48] = 0x93;
    bytes[64] = 5;
    let ty = parse_ndr64(&bytes[..], 8).unwrap();
    let mut fields: Vec<_> = (0..8)
        .map(|offset| field(offset, scalar(Scalar::Byte)))
        .collect();
    fields.push(field(8, ptr(PointerKind::Unique, scalar(Scalar::Long))));
    assert_eq!(
        ty,
        Type::Struct {
            fields,
            alignment: 8,
            size: 16
        }
    );
    let mut values: Vec<_> = (0..8).map(Value::Scalar).collect();
    values.push(Value::Pointer(Some(1)));
    let graph = Graph {
        root: Value::Struct(values),
        referents: BTreeMap::from([(1, Value::Scalar(0x87654321))]),
    };
    let wire = encode(Syntax::Ndr64, Endian::Little, &ty, &graph).unwrap();
    assert_eq!(
        wire,
        [
            0, 1, 2, 3, 4, 5, 6, 7, 0, 0, 2, 0, 0, 0, 0, 0, 0x21, 0x43, 0x65, 0x87
        ]
    );
    assert_eq!(
        decode(Syntax::Ndr64, Endian::Little, &ty, &wire).unwrap(),
        (graph, 20)
    );
}

#[test]
fn bounded_pointer_depth_and_alias_types() {
    use xenora_rpc::ndr::MAX_DEPTH;
    let mut ty = scalar(Scalar::Byte);
    let mut referents = BTreeMap::from([(1, Value::Scalar(7))]);
    for id in 2..=(MAX_DEPTH as u64 + 2) {
        ty = ptr(PointerKind::Unique, ty);
        referents.insert(id, Value::Pointer(Some(id - 1)));
    }
    let graph = Graph {
        root: Value::Pointer(Some(MAX_DEPTH as u64 + 2)),
        referents,
    };
    assert_eq!(
        encode(Syntax::Ndr20, Endian::Little, &ty, &graph),
        Err(Error::Limit)
    );

    let ty = Type::Struct {
        alignment: 8,
        size: 16,
        fields: vec![
            field(0, ptr(PointerKind::Full, scalar(Scalar::ULong))),
            field(8, ptr(PointerKind::Full, scalar(Scalar::Hyper))),
        ],
    };
    let graph = Graph {
        root: Value::Struct(vec![Value::Pointer(Some(1)), Value::Pointer(Some(1))]),
        referents: BTreeMap::from([(1, Value::Scalar(0))]),
    };
    assert_eq!(
        encode(Syntax::Ndr20, Endian::Little, &ty, &graph),
        Err(Error::TypeMismatch)
    );
    let bytes = [0, 0, 2, 0, 0, 0, 2, 0];
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &bytes),
        Err(Error::InvalidReferent)
    );
}

#[test]
fn ndr64_trailing_gap_matches_primary_specification_and_oracle() {
    let fixed = Type::Struct {
        alignment: 4,
        size: 8,
        fields: vec![
            field(0, scalar(Scalar::Long)),
            field(4, scalar(Scalar::Short)),
        ],
    };
    let first = Value::Struct(vec![Value::Scalar(0x11223344), Value::Scalar(0x5566)]);
    let second = Value::Struct(vec![Value::Scalar(0x99aabbcc), Value::Scalar(0x7788)]);
    let graph = |root| Graph {
        root,
        referents: BTreeMap::new(),
    };
    let array = |kind, element| Type::Array {
        kind,
        element: Box::new(element),
        conformance: None,
        variance: None,
    };
    let values = vec![Value::Scalar(1), Value::Scalar(2), Value::Scalar(3)];
    let mut cases = vec![
        (fixed.clone(), graph(first.clone())),
        (
            array(ArrayKind::Fixed(2), fixed.clone()),
            graph(Value::Array {
                max_count: 2,
                offset: 0,
                values: vec![first.clone(), second],
            }),
        ),
    ];
    for (kind, count, offset) in [
        (ArrayKind::Conformant, 3, 0),
        (ArrayKind::Varying(5), 5, 1),
        (ArrayKind::ConformantVarying, 5, 1),
    ] {
        cases.push((
            Type::Struct {
                alignment: 4,
                size: 8,
                fields: vec![
                    field(0, scalar(Scalar::Long)),
                    field(4, scalar(Scalar::Short)),
                    field(8, array(kind, scalar(Scalar::Byte))),
                ],
            },
            graph(Value::Struct(vec![
                Value::Scalar(0x11223344),
                Value::Scalar(0x5566),
                Value::Array {
                    max_count: count,
                    offset,
                    values: values.clone(),
                },
            ])),
        ));
    }
    let output = Command::new("python3")
        .arg(format!(
            "{}/tests/wire_oracle.py",
            env!("CARGO_MANIFEST_DIR")
        ))
        .arg("--trailing-gap")
        .output()
        .expect("Python trailing-gap oracle must run");
    assert!(output.status.success(), "{:?}", output.stderr);
    let expected = String::from_utf8(output.stdout).unwrap();
    let mut actual = Vec::new();
    for (ty, graph) in cases {
        let bytes = encode(Syntax::Ndr64, Endian::Little, &ty, &graph).unwrap();
        assert_eq!(
            decode(Syntax::Ndr64, Endian::Little, &ty, &bytes).unwrap(),
            (graph, bytes.len())
        );
        for prefix in 0..bytes.len() {
            assert!(decode(Syntax::Ndr64, Endian::Little, &ty, &bytes[..prefix]).is_err());
        }
        actual.push(hex(&bytes));
    }
    assert_eq!(actual.join("\n") + "\n", expected);

    // The NDR20 representation does not carry NDR64's trailing gap.
    let ndr20 = encode(Syntax::Ndr20, Endian::Little, &fixed, &graph(first)).unwrap();
    assert_eq!(ndr20, [0x44, 0x33, 0x22, 0x11, 0x66, 0x55]);
}

#[test]
fn c706_reference_pointer_arrays_and_unspecified_cells() {
    // C706 chapter 14, Embedded Reference Pointers (14.3.12.2):
    // https://pubs.opengroup.org/onlinepubs/9629399/chap14.htm
    let element = ptr(PointerKind::Ref, scalar(Scalar::ULong));
    let ty = Type::Array {
        kind: ArrayKind::Fixed(2),
        element: Box::new(element.clone()),
        conformance: None,
        variance: None,
    };
    let array = Value::Array {
        max_count: 2,
        offset: 0,
        values: vec![Value::Pointer(Some(1)), Value::Pointer(Some(2))],
    };
    let referents = BTreeMap::from([
        (1, Value::Scalar(0x11223344)),
        (2, Value::Scalar(0x55667788)),
    ]);
    let graph = Graph {
        root: array.clone(),
        referents: referents.clone(),
    };
    // A standalone array has two unspecified four-byte cells before its referents.
    let canonical = [
        0, 0, 2, 0, 4, 0, 2, 0, 0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55,
    ];
    assert_eq!(
        encode(Syntax::Ndr20, Endian::Little, &ty, &graph).unwrap(),
        canonical
    );
    let mut arbitrary = canonical;
    arbitrary[..8].fill(0);
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &arbitrary).unwrap(),
        (graph.clone(), 16)
    );
    // The embedded-array exception transmits no pointer cells. The body
    // consists of the first and final byte only, followed by aligned pointees.
    let structure = Type::Struct {
        alignment: 8,
        size: 32,
        fields: vec![
            field(0, scalar(Scalar::Byte)),
            field(8, ty.clone()),
            field(24, scalar(Scalar::Byte)),
        ],
    };
    let graph = Graph {
        root: Value::Struct(vec![Value::Scalar(0xa1), array, Value::Scalar(0xb2)]),
        referents,
    };
    let expected = [
        0xa1, 0xb2, 0, 0, 0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55,
    ];
    assert_eq!(
        encode(Syntax::Ndr20, Endian::Little, &structure, &graph).unwrap(),
        expected
    );
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &structure, &expected).unwrap(),
        (graph.clone(), 12)
    );
    for prefix in 0..expected.len() {
        assert!(
            decode(
                Syntax::Ndr20,
                Endian::Little,
                &structure,
                &expected[..prefix]
            )
            .is_err()
        );
    }
    // The containing structure retains the C706 14.3.1 alignment of
    // its array's pointer element type even though pointer cells are omitted.
    let preceding = Graph {
        root: Value::Scalar(0xcc),
        referents: BTreeMap::new(),
    };
    let params = [
        (scalar(Scalar::Byte), preceding),
        (structure.clone(), graph.clone()),
    ];
    let wire = xenora_rpc::ndr::encode_parameters(Syntax::Ndr20, Endian::Little, &params).unwrap();
    assert_eq!(&wire[..4], &[0xcc, 0, 0, 0]);
    assert_eq!(&wire[4..], &expected);
    // MS-RPCE 2.2.5.3.5.1 explicitly discards the special case for
    // NDR64 and makes the in-place marker non-null.
    let wire = encode(Syntax::Ndr64, Endian::Little, &structure, &graph).unwrap();
    assert_eq!(wire.len(), 40);
    assert_eq!(
        &wire[8..24],
        &[0, 0, 2, 0, 0, 0, 0, 0, 8, 0, 2, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        decode(Syntax::Ndr64, Endian::Little, &structure, &wire).unwrap(),
        (graph, 40)
    );
    let mut invalid = wire;
    invalid[8..16].fill(0);
    assert_eq!(
        decode(Syntax::Ndr64, Endian::Little, &structure, &invalid),
        Err(Error::InvalidReferent)
    );
}

#[test]
fn full_referent_identifiers_are_consecutive_and_aliases_reuse_them() {
    // C706 chapter 14, Top-level Full Pointers (14.3.11.1) extends
    // its identifier rule to embedded full pointers.
    let unique = ptr(PointerKind::Unique, scalar(Scalar::ULong));
    let full = ptr(PointerKind::Full, scalar(Scalar::ULong));
    let ty = Type::Struct {
        alignment: 8,
        size: 32,
        fields: vec![
            field(0, unique),
            field(8, full.clone()),
            field(16, full.clone()),
            field(24, full),
        ],
    };
    let graph = Graph {
        root: Value::Struct(vec![
            Value::Pointer(Some(1)),
            Value::Pointer(Some(2)),
            Value::Pointer(Some(3)),
            Value::Pointer(Some(2)),
        ]),
        referents: BTreeMap::from([
            (1, Value::Scalar(11)),
            (2, Value::Scalar(22)),
            (3, Value::Scalar(33)),
        ]),
    };
    let bytes = encode(Syntax::Ndr20, Endian::Little, &ty, &graph).unwrap();
    assert_eq!(
        bytes,
        [
            0, 0, 2, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 11, 0, 0, 0, 22, 0, 0, 0, 33, 0, 0, 0
        ]
    );
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &bytes).unwrap(),
        (graph, 28)
    );
}

#[test]
fn ndr64_prefix_indirection_uses_result_scalar_and_correct_scope() {
    // Derived from Microsoft's public MIDL-produced metadata for
    // length_is(*sizeRead): commit 29ddb4238a5443b7499e82934c90cc898861c5e7,
    // TestSuites/ADFamily/src/MS-FRS2/FRS2Stubs/ms-frs2_s.c and ms-frs2.idl.
    // Original synthetic descriptor with a different argument offset.
    let mut bytes = [0u8; 256];
    bytes[8..16].copy_from_slice(&[0x41, 3, 0, 0, 4, 0, 0, 0]);
    bytes[16..24].copy_from_slice(&48u64.to_le_bytes());
    bytes[24..28].copy_from_slice(&4u32.to_le_bytes());
    bytes[32..40].copy_from_slice(&80u64.to_le_bytes());
    bytes[48..64].copy_from_slice(&[0, 0, 0, 0, 4, 5, 6, 0, 3, 8, 0, 0, 24, 0, 0, 0]);
    bytes[80] = 6;
    let expected = |base| Type::Array {
        kind: ArrayKind::Conformant,
        element: Box::new(scalar(Scalar::ULong)),
        conformance: Some(Correlation {
            base,
            scalar: Scalar::ULong,
            operation: CorrelationOp::Dereference,
            offset: 24,
        }),
        variance: None,
    };
    assert_eq!(
        parse_ndr64(&bytes[..], 8).unwrap(),
        expected(CorrelationBase::TopLevel)
    );

    // Embed the same expression inside an attributed pointer in a structure.
    bytes[96..104].copy_from_slice(&[0x34, 7, 3, 0, 8, 0, 0, 0]);
    bytes[120..128].copy_from_slice(&160u64.to_le_bytes());
    bytes[128] = 0x14;
    bytes[136] = 0x93;
    bytes[160] = 0x21;
    bytes[168..176].copy_from_slice(&8u64.to_le_bytes());
    assert_eq!(
        parse_ndr64(&bytes[..], 96).unwrap(),
        Type::Struct {
            alignment: 8,
            size: 8,
            fields: vec![field(
                0,
                ptr(PointerKind::Unique, expected(CorrelationBase::Pointer))
            )],
        }
    );

    // Replace verified indirection with an unestablished operator.
    bytes[53] = 0xff;
    assert_eq!(parse_ndr64(&bytes[..], 8), Err(Error::Unsupported));
    bytes[53] = 5;
    bytes[57] = 6; // operand is no longer a native pointer-sized variable
    assert_eq!(parse_ndr64(&bytes[..], 8), Err(Error::InvalidFormat));
}

#[test]
fn ndr20_expression_table_and_ndr64_prefix_arithmetic() {
    use xenora_rpc::ndr::parse_ndr20_with_expression_tables;
    // Numeric record metadata from public RpcView commit
    // 9f60360b5daf9e9b446e45d12a52daa57eeed9d3, file
    // RpcDecompiler/internalRpcDecompTypeDefs.h, corroborated token
    // layouts from Microsoft ndr64types.h. Original fixture computes
    // (array_count * 2) - 1 = 5 from source count 3.
    let mut bytes = [0u8; 256];
    bytes[8..18].copy_from_slice(&[0x1b, 3, 4, 0, 0x20, 0x5d, 1, 0, 9, 0x5b]);
    bytes[34..36].copy_from_slice(&4u16.to_le_bytes()); // pOffset[1] -> format+4
    bytes[68..96].copy_from_slice(&[
        4, 0x0f, 0, 0, 4, 0x10, 0, 0, 3, 9, 0xe8, 0xff, 1, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1, 0,
        0, 0,
    ]);
    assert_eq!(parse_ndr20(&bytes[..], 8), Err(Error::Unsupported));
    let ty20 = parse_ndr20_with_expression_tables(&bytes[..], 8, false, 32, 64).unwrap();
    let Type::Array {
        conformance: Some(corr20),
        ..
    } = &ty20
    else {
        panic!("expected correlated conformant array")
    };
    assert_eq!(corr20.base, CorrelationBase::TopLevel);
    assert_eq!(
        corr20.evaluate_with(|scalar, offset, deref| {
            assert_eq!((scalar, offset, deref), (Scalar::ULong, -24, false));
            Ok(3)
        }),
        Ok(5)
    );

    bytes[104..112].copy_from_slice(&[0x41, 3, 0, 0, 4, 0, 0, 0]);
    bytes[112..120].copy_from_slice(&160u64.to_le_bytes());
    bytes[120..124].copy_from_slice(&4u32.to_le_bytes());
    bytes[128..136].copy_from_slice(&208u64.to_le_bytes());
    bytes[160..196].copy_from_slice(&[
        1, 0, 0, 0, // descriptor flags
        4, 0x0f, 0, 0, 4, 0x10, 0, 0, 3, 6, 0, 0, 0xe8, 0xff, 0xff, 0xff, 1, 0, 0, 0, 2, 0, 0, 0,
        1, 0, 0, 0, 1, 0, 0, 0,
    ]);
    bytes[208] = 6;
    let ty64 = parse_ndr64(&bytes[..], 104).unwrap();
    let Type::Array {
        conformance: Some(corr64),
        ..
    } = &ty64
    else {
        panic!("expected correlated conformant array")
    };
    assert_eq!(corr64, corr20);
    assert_eq!(corr64.evaluate_with(|_, _, _| Ok(3)), Ok(5));
    let output = Command::new("python3")
        .arg(format!(
            "{}/tests/wire_oracle.py",
            env!("CARGO_MANIFEST_DIR")
        ))
        .arg("--expression-count")
        .output()
        .expect("Python expression oracle must run");
    assert!(output.status.success());
    let mut actual = Vec::new();
    for (syntax, ty, corr) in [
        (Syntax::Ndr20, &ty20, corr20),
        (Syntax::Ndr64, &ty64, corr64),
    ] {
        let count = corr.evaluate_with(|_, _, _| Ok(3)).unwrap() as u64;
        let graph = Graph {
            root: Value::Array {
                max_count: count,
                offset: 0,
                values: (1..=count).map(Value::Scalar).collect(),
            },
            referents: BTreeMap::new(),
        };
        actual.push(hex(&encode(syntax, Endian::Little, ty, &graph).unwrap()));
        actual.push(hex(
            &mes::encode(syntax, Endian::Little, ty, &graph).unwrap()
        ));
    }
    assert_eq!(
        actual.join("\n") + "\n",
        String::from_utf8(output.stdout).unwrap()
    );
}

#[test]
fn local_dce_procedure_records_match_independent_python_oracle() {
    use xenora_rpc::mes::{
        PROCEDURE_HEADER_SIZE, ProcedureIdentity, decode_procedure, encode_procedure,
        procedure_header, read_procedure_header,
    };
    use xenora_rpc::ndr::{decode_parameters, decode_parameters_prefix, encode_parameters};
    let interface = [
        0x78, 0x56, 0x34, 0x12, 0xcd, 0xab, 0x01, 0xef, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
        0x01, 3, 0, 7, 0,
    ];
    let graph = |value| Graph {
        root: Value::Scalar(value),
        referents: BTreeMap::new(),
    };
    let params = [
        (scalar(Scalar::Byte), graph(0x7e)),
        (scalar(Scalar::Hyper), graph(0x1122334455667788)),
        (
            ptr(PointerKind::Unique, scalar(Scalar::ULong)),
            Graph {
                root: Value::Pointer(Some(1)),
                referents: BTreeMap::from([(1, Value::Scalar(0xdeadbeef))]),
            },
        ),
        (scalar(Scalar::Byte), graph(0x99)),
    ];
    let types: Vec<_> = params.iter().map(|(ty, _)| ty.clone()).collect();
    let graphs: Vec<_> = params.iter().map(|(_, graph)| graph.clone()).collect();
    let output = Command::new("python3")
        .arg(format!(
            "{}/tests/wire_oracle.py",
            env!("CARGO_MANIFEST_DIR")
        ))
        .arg("--procedure")
        .output()
        .expect("Python procedure oracle must run");
    assert!(output.status.success(), "{:?}", output.stderr);
    let expected = String::from_utf8(output.stdout).unwrap();
    let mut vectors = expected.lines();
    let mut all = Vec::new();
    for (syntax, endian) in [
        (Syntax::Ndr20, Endian::Little),
        (Syntax::Ndr20, Endian::Big),
        (Syntax::Ndr64, Endian::Little),
    ] {
        let identity = ProcedureIdentity {
            syntax,
            endian,
            interface,
            number: 13,
        };
        let bytes = encode_procedure(identity, &params).unwrap();
        assert_eq!(bytes.len(), 88);
        assert_eq!(hex(&bytes), vectors.next().unwrap());
        assert_eq!(
            procedure_header(identity).unwrap(),
            &bytes[..PROCEDURE_HEADER_SIZE]
        );
        assert_eq!(read_procedure_header(&bytes), Ok(identity));
        assert_eq!(
            decode_procedure(&types, &bytes),
            Ok((identity, graphs.clone(), 88))
        );
        for prefix in 0..bytes.len() {
            assert_eq!(
                decode_procedure(&types, &bytes[..prefix]),
                Err(Error::Truncated),
                "prefix {prefix}"
            );
        }
        let payload = encode_parameters(syntax, endian, &params).unwrap();
        let body = &bytes[PROCEDURE_HEADER_SIZE..];
        assert_eq!(
            decode_parameters_prefix(syntax, endian, &types, body),
            Ok((graphs.clone(), payload.len()))
        );
        assert_eq!(
            decode_parameters(syntax, endian, &types, body),
            Err(Error::InvalidFormat)
        );
        all.extend_from_slice(&bytes);
    }
    let mut remaining = all.as_slice();
    for (syntax, endian) in [
        (Syntax::Ndr20, Endian::Little),
        (Syntax::Ndr20, Endian::Big),
        (Syntax::Ndr64, Endian::Little),
    ] {
        let identity = ProcedureIdentity {
            syntax,
            endian,
            interface,
            number: 13,
        };
        let (decoded, values, consumed) = decode_procedure(&types, remaining).unwrap();
        assert_eq!((decoded, values, consumed), (identity, graphs.clone(), 88));
        remaining = &remaining[consumed..];
    }
    assert!(remaining.is_empty());
    // Header and parameter integer representations are independent.
    let mixed = vectors.next().unwrap();
    let mixed: Vec<_> = mixed
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    assert_eq!(
        decode_procedure(&types, &mixed),
        Ok((
            ProcedureIdentity {
                syntax: Syntax::Ndr20,
                endian: Endian::Little,
                interface,
                number: 13
            },
            graphs,
            88
        ))
    );
    assert!(vectors.next().is_none());
}

#[test]
fn local_dce_procedure_header_rejects_invalid_metadata() {
    use xenora_rpc::mes::{
        ProcedureIdentity, decode_procedure, procedure_header, read_procedure_header,
    };
    let identity = ProcedureIdentity {
        syntax: Syntax::Ndr20,
        endian: Endian::Little,
        interface: [0; 20],
        number: 0,
    };
    let bytes = procedure_header(identity).unwrap();
    assert_eq!(
        decode_procedure(&[], &bytes),
        Ok((identity, Vec::new(), 56))
    );
    for (offset, value, error) in [
        (0, 2, Error::InvalidFormat),
        (1, 0x10, Error::InvalidDrep),
        (4, 0xff, Error::Unsupported),
        (20, 3, Error::Unsupported),
        (48, 2, Error::InvalidDrep),
        (49, 1, Error::InvalidDrep),
        (50, 1, Error::InvalidDrep),
        (51, 1, Error::InvalidDrep),
    ] {
        let mut malformed = bytes.clone();
        malformed[offset] = value;
        assert_eq!(read_procedure_header(&malformed), Err(error));
    }
    let mut malformed = bytes;
    malformed[44..48].fill(0xff);
    assert_eq!(read_procedure_header(&malformed), Err(Error::InvalidFormat));
    assert_eq!(
        procedure_header(ProcedureIdentity {
            number: u32::MAX,
            ..identity
        }),
        Err(Error::InvalidFormat)
    );
    assert_eq!(
        procedure_header(ProcedureIdentity {
            syntax: Syntax::Ndr64,
            endian: Endian::Big,
            ..identity
        }),
        Err(Error::InvalidDrep)
    );
}

// Original descriptor witnesses from Microsoft Learn's Pointer Layout
// documentation (pointer-layout-tfs). The pointer referents are uint32.
fn repeat_layout(iterations: Option<u16>, array_offset: u16) -> Vec<u8> {
    let mut layout = vec![0x4b, 0x5c];
    if let Some(iterations) = iterations {
        layout.extend_from_slice(&[0x47, 0x5c]);
        layout.extend_from_slice(&iterations.to_le_bytes());
    } else {
        layout.extend_from_slice(&[0x48, 0x49]);
    }
    layout.extend_from_slice(&8u16.to_le_bytes()); // native Win64 element stride
    layout.extend_from_slice(&array_offset.to_le_bytes());
    layout.extend_from_slice(&1u16.to_le_bytes()); // one pointer per element
    layout.extend_from_slice(&[0, 0, 0, 0, 0x12, 8, 9, 0x5c, 0x5b]);
    layout
}

#[test]
fn ndr20_fixed_and_variable_repeat_pointer_arrays() {
    let element = ptr(PointerKind::Unique, scalar(Scalar::ULong));
    let expected = |kind, conformance| Type::Array {
        kind,
        element: Box::new(element.clone()),
        conformance,
        variance: None,
    };
    let mut fixed = vec![0x1d, 3, 16, 0];
    fixed.extend_from_slice(&repeat_layout(Some(2), 0));
    fixed.extend_from_slice(&[8, 0x5b]); // FC_LONG flat pointer placeholder
    let ty = parse_ndr20(fixed.as_slice(), 0).unwrap();
    assert_eq!(ty, expected(ArrayKind::Fixed(2), None));
    let graph = Graph {
        root: Value::Array {
            max_count: 2,
            offset: 0,
            values: vec![Value::Pointer(Some(1)), Value::Pointer(Some(2))],
        },
        referents: BTreeMap::from([(1, Value::Scalar(11)), (2, Value::Scalar(22))]),
    };
    // NDR20 transmits one four-byte cell per pointer, then referents in
    // element order. Native increment is eight bytes, independent of NDR20.
    let wire = [0, 0, 2, 0, 4, 0, 2, 0, 11, 0, 0, 0, 22, 0, 0, 0];
    assert_eq!(
        encode(Syntax::Ndr20, Endian::Little, &ty, &graph).unwrap(),
        wire
    );
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &wire).unwrap(),
        (graph.clone(), 16)
    );
    for prefix in 0..fixed.len() {
        assert!(parse_ndr20(&fixed[..prefix], 0).is_err());
    }
    let mut bad = fixed.clone();
    bad[8] = 3; // wrong iterations
    assert_eq!(parse_ndr20(bad.as_slice(), 0), Err(Error::InvalidFormat));
    bad = fixed.clone();
    bad[10] = 4; // incorrect native repeat increment
    assert_eq!(parse_ndr20(bad.as_slice(), 0), Err(Error::InvalidFormat));
    bad = fixed.clone();
    bad[18] = 4; // offset of the pointer in the first wire element
    assert_eq!(parse_ndr20(bad.as_slice(), 0), Err(Error::InvalidFormat));

    let mut conformant = vec![0x1b, 3, 8, 0, 0x40, 0, 2, 0];
    conformant.extend_from_slice(&repeat_layout(None, 0));
    conformant.extend_from_slice(&[8, 0x5b]);
    let ty = parse_ndr20(conformant.as_slice(), 0).unwrap();
    assert_eq!(
        ty,
        expected(
            ArrayKind::Conformant,
            Some(Correlation {
                base: CorrelationBase::Constant,
                scalar: Scalar::ULong,
                operation: CorrelationOp::Identity,
                offset: 2,
            })
        )
    );
    let mut expected_wire = 2u32.to_le_bytes().to_vec();
    expected_wire.extend_from_slice(&wire);
    assert_eq!(
        encode(Syntax::Ndr20, Endian::Little, &ty, &graph).unwrap(),
        expected_wire
    );
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &expected_wire).unwrap(),
        (graph, 20)
    );
}

#[test]
fn ndr20_nested_repeat_metadata_is_consumed_once() {
    // FC_PSTRUCT contains a fixed array; both the enclosing structure and
    // array descriptor include the complete pointer map.
    let mut format = vec![0x16, 3, 16, 0];
    format.extend_from_slice(&repeat_layout(Some(2), 0));
    format.extend_from_slice(&[0x4c, 0, 3, 0, 0x5b]);
    let child_offset = format.len();
    format.extend_from_slice(&[0x1d, 3, 16, 0]);
    format.extend_from_slice(&repeat_layout(Some(2), 0));
    format.extend_from_slice(&[8, 0x5b]);
    let ty = parse_ndr20(format.as_slice(), 0).unwrap();
    let Type::Struct { fields, .. } = &ty else {
        panic!("structure missing")
    };
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].offset, 0);
    assert_eq!(
        fields[0].ty,
        parse_ndr20(format.as_slice(), child_offset as u64).unwrap()
    );
    let graph = Graph {
        root: Value::Struct(vec![Value::Array {
            max_count: 2,
            offset: 0,
            values: vec![Value::Pointer(Some(1)), Value::Pointer(Some(2))],
        }]),
        referents: BTreeMap::from([(1, Value::Scalar(11)), (2, Value::Scalar(22))]),
    };
    let wire = [0, 0, 2, 0, 4, 0, 2, 0, 11, 0, 0, 0, 22, 0, 0, 0];
    assert_eq!(
        encode(Syntax::Ndr20, Endian::Little, &ty, &graph).unwrap(),
        wire
    );
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &wire).unwrap(),
        (graph, 16)
    );
}

#[test]
fn ndr20_conformant_structure_repeat_locates_terminal_array() {
    // FC_CPSTRUCT, native flat prefix eight bytes; relative tail offset
    // patched after emitting the repeat map and scalar member layout.
    let mut descriptor = vec![0x18, 3, 8, 0, 0, 0];
    descriptor.extend_from_slice(&repeat_layout(None, 8));
    descriptor.extend_from_slice(&[9, 0x40, 0x5b]); // ULONG, 4 native pad, END
    let tail = descriptor.len();
    descriptor[4..6].copy_from_slice(&u16::try_from(tail - 4).unwrap().to_le_bytes());
    descriptor.extend_from_slice(&[0x1b, 3, 8, 0, 0x40, 0, 2, 0, 0x12, 8, 9, 0x5c, 0x5b]);
    let ty = parse_ndr20(descriptor.as_slice(), 0).unwrap();
    let Type::Struct { fields, .. } = &ty else {
        panic!("expected structure")
    };
    assert_eq!(fields[1].offset, 8);
    let graph = Graph {
        root: Value::Struct(vec![
            Value::Scalar(2),
            Value::Array {
                max_count: 2,
                offset: 0,
                values: vec![Value::Pointer(Some(1)), Value::Pointer(Some(2))],
            },
        ]),
        referents: BTreeMap::from([(1, Value::Scalar(11)), (2, Value::Scalar(22))]),
    };
    let wire = [
        2, 0, 0, 0, 2, 0, 0, 0, 0, 0, 2, 0, 4, 0, 2, 0, 11, 0, 0, 0, 22, 0, 0, 0,
    ];
    assert_eq!(
        encode(Syntax::Ndr20, Endian::Little, &ty, &graph).unwrap(),
        wire
    );
    assert_eq!(
        decode(Syntax::Ndr20, Endian::Little, &ty, &wire).unwrap(),
        (graph, 24)
    );
    descriptor[12] = 4; // no array at offset four
    assert!(parse_ndr20(descriptor.as_slice(), 0).is_err());
}

#[test]
fn ndr20_single_pointer_layout_accepts_documented_negative_offset() {
    let descriptor = [
        0x16, 3, 16, 0, 0x4b, 0x5c, 0x46, 0x5c, 0xf8, 0xff, 0xfc, 0xff, 0x12, 8, 9, 0x5c, 0x5b, 9,
        0x39, 8, 0x5b,
    ];
    let ty = parse_ndr20(&descriptor[..], 0).unwrap();
    assert_eq!(
        ty,
        Type::Struct {
            alignment: 4,
            size: 16,
            fields: vec![
                field(0, scalar(Scalar::ULong)),
                field(8, ptr(PointerKind::Unique, scalar(Scalar::ULong)))
            ],
        }
    );
}

#[test]
fn procedure_progress_demands_exact_known_scalar_and_string_spans() {
    use xenora_rpc::mes::{
        PROCEDURE_HEADER_SIZE, ProcedureIdentity, ProcedureProgress, decode_procedure_progress,
        encode_procedure,
    };
    let size = 16_384u64;
    let array = Type::Array {
        kind: ArrayKind::Fixed(size),
        element: Box::new(scalar(Scalar::Byte)),
        conformance: None,
        variance: None,
    };
    let graph = Graph {
        root: Value::Array {
            max_count: size,
            offset: 0,
            values: (0..size).map(|i| Value::Scalar(i % 256)).collect(),
        },
        referents: BTreeMap::new(),
    };
    let wide = Type::String {
        wide: true,
        conformant: true,
        max_count: None,
        conformance: None,
    };
    let text = Graph {
        root: Value::String {
            max_count: 8193,
            units: std::iter::repeat_n(0x61, 8192).chain([0]).collect(),
        },
        referents: BTreeMap::new(),
    };
    for syntax in [Syntax::Ndr20, Syntax::Ndr64] {
        let identity = ProcedureIdentity {
            syntax,
            endian: Endian::Little,
            interface: [0; 20],
            number: 1,
        };
        let params = [(array.clone(), graph.clone()), (wide.clone(), text.clone())];
        let types = [array.clone(), wide.clone()];
        let bytes = encode_procedure(identity, &params).unwrap();
        assert_eq!(
            decode_procedure_progress(&types, &bytes[..1]),
            Ok(ProcedureProgress::NeedBytes(PROCEDURE_HEADER_SIZE))
        );
        let header_end = PROCEDURE_HEADER_SIZE;
        let array_end = header_end + size as usize;
        assert_eq!(
            decode_procedure_progress(&types, &bytes[..header_end]),
            Ok(ProcedureProgress::NeedBytes(array_end))
        );
        assert_eq!(
            decode_procedure_progress(&types, &bytes[..array_end - 1]),
            Ok(ProcedureProgress::NeedBytes(array_end))
        );
        let string_header_end = array_end + 3 * syntax.count_size();
        let string_body_end = string_header_end + 8193 * 2;
        assert_eq!(
            decode_procedure_progress(&types, &bytes[..string_header_end]),
            Ok(ProcedureProgress::NeedBytes(string_body_end))
        );
        assert_eq!(
            decode_procedure_progress(&types, &bytes[..string_body_end]),
            Ok(ProcedureProgress::NeedBytes(bytes.len()))
        );
        assert_eq!(
            decode_procedure_progress(&types, &bytes),
            Ok(ProcedureProgress::Complete(
                identity,
                vec![graph.clone(), text.clone()],
                bytes.len()
            ))
        );

        // Simulate an eight-byte-aligned incremental reader consuming a
        // procedure immediately followed by another. Every requested span
        // stays inside this record, and contiguous arrays avoid thousands
        // of callbacks.
        let mut cursor = 0;
        let mut requests = 0;
        let mut stream = bytes.clone();
        stream.extend_from_slice(&bytes);
        loop {
            match decode_procedure_progress(&types, &stream[..cursor]).unwrap() {
                ProcedureProgress::NeedBytes(required) => {
                    assert!(required > cursor && required <= bytes.len());
                    cursor = (required + 7) & !7;
                    assert!(cursor <= bytes.len());
                    requests += 1;
                    assert!(requests <= 7);
                }
                ProcedureProgress::Complete(_, _, consumed) => {
                    assert_eq!(consumed, bytes.len());
                    assert_eq!(cursor, bytes.len());
                    break;
                }
            }
        }
    }
}
