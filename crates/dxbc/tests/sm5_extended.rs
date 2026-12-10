// SPDX-License-Identifier: GPL-3.0-or-later
//! Original token witnesses for SM5 bit and conversion operations and 3D IDs.
//! https://learn.microsoft.com/windows/win32/direct3dhlsl/dx-graphics-hlsl-sm5-asm-instructions
use xenora_dxbc::{
    decode::Shader,
    interp::{execute_compute, execute_compute_bound},
    msl::{compute_msl, compute_msl_bound},
};

fn emit(tokens: &mut Vec<u32>, opcode: u32, operands: &[u32]) {
    tokens.push(opcode | ((operands.len() as u32 + 1) << 24));
    tokens.extend(operands);
}

fn shader(mut tokens: Vec<u32>) -> Shader {
    tokens[1] = tokens.len() as u32;
    Shader::decode(
        &tokens
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn math_shader(opcode: u32, operands: &[u32]) -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    emit(&mut tokens, 157, &[0x0011_e0f2, 0]); // u0
    emit(&mut tokens, 155, &[1, 1, 1]);
    emit(&mut tokens, 104, &[1]);
    let mut alu = vec![0x0010_0012, 0]; // r0.x
    for operand in operands {
        alu.extend([0x0000_4001, *operand]);
    }
    emit(&mut tokens, opcode, &alu);
    emit(
        &mut tokens,
        166,
        &[0x0011_e012, 0, 0x0000_4001, 0, 0x0010_000a, 0],
    );
    emit(&mut tokens, 62, &[]);
    shader(tokens)
}

const MATH_CASES: &[(u32, &[u32], u32)] = &[
    // Scalar operands are broadcast for dot products. These finite values
    // have exact binary32 results, independent of contraction or rounding.
    (15, &[0x4000_0000, 0x4040_0000], 0x4140_0000), // dp2: 2*3 * 2 = 12
    (16, &[0x4000_0000, 0x4040_0000], 0x4190_0000), // dp3: 18
    (17, &[0x4000_0000, 0x4040_0000], 0x41c0_0000), // dp4: 24
    (50, &[0x4000_0000, 0x4040_0000, 0xbf80_0000], 0x40a0_0000), // mad: 5
    (68, &[0x4080_0000], 0x3f00_0000),              // rsq(4) = 1/2
    (129, &[0x4080_0000], 0x3e80_0000),             // rcp(4) = 1/4
    (130, &[0x3f80_1000], 0x3c00),                  // tie to even half 1.0
    (130, &[0x3f80_3000], 0x3c02),                  // tie to even half 1.001953125
    (130, &[0x3380_0000], 1),                       // smallest positive half subnormal
    (131, &[0xdead_8000], 0x8000_0000),             // low half only, negative zero
    (131, &[1], 0x3380_0000),
    (134, &[0x8000_0007], 4),
    (135, &[0x0400_0000], 5),
    (135, &[0], 0xffff_ffff),
    (136, &[0x0000_0100], 8),
    (136, &[0], 0xffff_ffff),
    (138, &[6, 28, 0xd000_0000], 13),
    (139, &[6, 28, 0xd000_0000], 0xffff_fffd),
    (138, &[32, 31, 0xffff_ffff], 0),
    (140, &[4, 8, 0xa, 0x1234_5678], 0x1234_5a78),
    (140, &[8, 30, 1, 0xffff_ffff], 0x7fff_ffff),
    (141, &[0x8000_0005], 0xa000_0001),
];

fn sincos_shader(cosine: bool) -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    emit(&mut tokens, 157, &[0x0011_e0f2, 0]);
    emit(&mut tokens, 155, &[1, 1, 1]);
    emit(&mut tokens, 104, &[2]);
    // sincos r0.x, r1.x, l(0): both destination registers are written.
    emit(
        &mut tokens,
        77,
        &[0x0010_0012, 0, 0x0010_0012, 1, 0x0000_4001, 0],
    );
    emit(
        &mut tokens,
        166,
        &[
            0x0011_e012,
            0,
            0x0000_4001,
            0,
            0x0010_000a,
            u32::from(cosine),
        ],
    );
    emit(&mut tokens, 62, &[]);
    shader(tokens)
}

#[test]
fn extended_numeric_and_half_instructions() {
    for &(opcode, operands, expected) in MATH_CASES {
        let cs = math_shader(opcode, operands);
        assert_eq!(
            execute_compute(&cs, &[0]).unwrap(),
            [expected],
            "opcode {opcode}"
        );
        assert!(compute_msl(&cs, 1).is_ok());
    }
    for (cosine, expected) in [(false, 0), (true, 0x3f80_0000)] {
        let cs = sincos_shader(cosine);
        assert_eq!(execute_compute(&cs, &[0]).unwrap(), [expected]);
        assert!(compute_msl(&cs, 1).is_ok());
    }
}

fn grid_shader() -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    emit(&mut tokens, 157, &[0x0011_e0f2, 0]);
    emit(&mut tokens, 95, &[0x0002_0072]); // vThreadID.xyz
    emit(&mut tokens, 95, &[0x0002_1072]); // vThreadGroupID.xyz
    emit(&mut tokens, 95, &[0x0002_2072]); // vThreadIDInGroup.xyz
    emit(&mut tokens, 95, &[0x0002_4001]); // vThreadIDInGroupFlattened
    emit(&mut tokens, 155, &[2, 2, 2]);
    emit(&mut tokens, 104, &[2]);
    // Byte offset = 4 * (tid.x + 4*tid.y + 8*tid.z).
    emit(
        &mut tokens,
        41,
        &[0x0010_0012, 0, 0x0002_002a, 0x0000_4001, 3],
    );
    emit(
        &mut tokens,
        41,
        &[0x0010_0012, 1, 0x0002_001a, 0x0000_4001, 2],
    );
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 0, 0x0010_000a, 0, 0x0010_000a, 1],
    );
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 0, 0x0010_000a, 0, 0x0002_000a],
    );
    emit(
        &mut tokens,
        41,
        &[0x0010_0012, 0, 0x0010_000a, 0, 0x0000_4001, 2],
    );
    // Expected data = group.z * 16 + group.x * 8 + local flattened ID.
    emit(
        &mut tokens,
        35,
        &[0x0010_0012, 1, 0x0002_102a, 0x0000_4001, 2, 0x0002_100a],
    );
    emit(
        &mut tokens,
        35,
        &[0x0010_0012, 1, 0x0010_000a, 1, 0x0000_4001, 8, 0x0002_4001],
    );
    emit(
        &mut tokens,
        166,
        &[0x0011_e012, 0, 0x0010_000a, 0, 0x0010_000a, 1],
    );
    emit(&mut tokens, 62, &[]);
    shader(tokens)
}

const GRID_EXPECTED: [u32; 32] = [
    0, 1, 8, 9, 2, 3, 10, 11, 4, 5, 12, 13, 6, 7, 14, 15, 16, 17, 24, 25, 18, 19, 26, 27, 20, 21,
    28, 29, 22, 23, 30, 31,
];

#[test]
fn grid_dispatch_coordinates_and_group_flattening() {
    let cs = grid_shader();
    assert_eq!(cs.thread_group_size(), Some([2, 2, 2]));
    let groups = [2, 1, 2];
    assert_eq!(
        execute_compute_bound(&cs, &[], &[], &[0; 32], groups).unwrap(),
        GRID_EXPECTED
    );
    let source = compute_msl_bound(&cs, 0, 0, 32, groups).unwrap();
    assert!(source.contains("uint3(4u, 2u, 4u)"));
    assert!(source.contains("uint3(2u, 2u, 2u)"));
    assert!(execute_compute_bound(&cs, &[], &[], &[0; 31], groups).is_err());
    assert!(execute_compute(&cs, &[0; 32]).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_extended_numeric_half_and_grid() {
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    for &(opcode, operands, expected) in MATH_CASES {
        let cs = math_shader(opcode, operands);
        let source = compute_msl_bound(&cs, 0, 0, 1, [1, 1, 1]).unwrap();
        assert_eq!(
            gpu.run_dxbc_compute(&source, &[], &[], &[0], 1, 1).unwrap(),
            [expected],
            "opcode {opcode}"
        );
    }
    for (cosine, expected) in [(false, 0), (true, 0x3f80_0000)] {
        let cs = sincos_shader(cosine);
        let source = compute_msl_bound(&cs, 0, 0, 1, [1, 1, 1]).unwrap();
        assert_eq!(
            gpu.run_dxbc_compute(&source, &[], &[], &[0], 1, 1).unwrap(),
            [expected]
        );
    }
    let cs = grid_shader();
    let source = compute_msl_bound(&cs, 0, 0, 32, [2, 1, 2]).unwrap();
    let actual = gpu
        .run_dxbc_compute_3d(&source, &[], &[], &[0; 32], [2, 2, 2], [2, 1, 2])
        .unwrap();
    assert_eq!(actual, GRID_EXPECTED);
}

fn slots_shader() -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    for slot in [1, 7] {
        emit(&mut tokens, 89, &[0x0020_80f2, slot, 1]);
    }
    for slot in [2, 7] {
        emit(&mut tokens, 162, &[0x0010_70f2, slot, 4]);
    }
    emit(&mut tokens, 157, &[0x0011_e0f2, 3]);
    emit(&mut tokens, 158, &[0x0011_e0f2, 7, 4]);
    emit(&mut tokens, 95, &[0x0002_0072]);
    emit(&mut tokens, 155, &[2, 1, 1]);
    emit(&mut tokens, 104, &[3]);
    // r0 = t2[tid] + cb1[0].x
    emit(
        &mut tokens,
        167,
        &[0x0010_0012, 0, 0x0002_000a, 0x0000_4001, 0, 0x0010_700a, 2],
    );
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 0, 0x0010_000a, 0, 0x0020_800a, 1, 0],
    );
    // r1 = t7[tid] + cb7[0].x + initial u7[tid]
    emit(
        &mut tokens,
        167,
        &[0x0010_0012, 1, 0x0002_000a, 0x0000_4001, 0, 0x0010_700a, 7],
    );
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 1, 0x0010_000a, 1, 0x0020_800a, 7, 0],
    );
    emit(
        &mut tokens,
        167,
        &[0x0010_0012, 2, 0x0002_000a, 0x0000_4001, 0, 0x0011_e00a, 7],
    );
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 1, 0x0010_000a, 1, 0x0010_000a, 2],
    );
    // u3 raw byte address and u7 structured record index.
    emit(
        &mut tokens,
        41,
        &[0x0010_0012, 2, 0x0002_000a, 0x0000_4001, 2],
    );
    emit(
        &mut tokens,
        166,
        &[0x0011_e012, 3, 0x0010_000a, 2, 0x0010_000a, 0],
    );
    emit(
        &mut tokens,
        168,
        &[0x0011_e012, 7, 0x0002_000a, 0x0000_4001, 0, 0x0010_000a, 1],
    );
    emit(&mut tokens, 62, &[]);
    shader(tokens)
}

const CBS: [&[u32]; 8] = [&[], &[10, 0, 0, 0], &[], &[], &[], &[], &[], &[90, 0, 0, 0]];
const SRVS: [&[u32]; 8] = [&[], &[], &[1, 2, 3, 4], &[], &[], &[], &[], &[5, 6, 7, 8]];
const UAVS: [&[u32]; 8] = [
    &[41, 42, 43, 44],
    &[],
    &[],
    &[0, 0, 0, 0, 99],
    &[],
    &[],
    &[],
    &[100, 200, 300, 400, 77],
];

fn expected_slots() -> [Vec<u32>; 8] {
    let mut expected = UAVS.map(<[u32]>::to_vec);
    expected[3] = vec![11, 12, 13, 14, 99];
    expected[7] = vec![195, 296, 397, 498, 77];
    expected
}

#[test]
fn sparse_compute_buffer_slots_and_refusals() {
    use xenora_dxbc::{interp::execute_compute_slots, msl::compute_msl_slots};
    let cs = slots_shader();
    let groups = [2, 1, 1];
    let constants = CBS.map(<[u32]>::len);
    let structured = SRVS.map(<[u32]>::len);
    let uavs = UAVS.map(<[u32]>::len);
    assert_eq!(
        execute_compute_slots(&cs, CBS, SRVS, UAVS, groups).unwrap(),
        expected_slots()
    );
    let source = compute_msl_slots(&cs, constants, structured, uavs, groups).unwrap();
    assert!(source.contains("cb_7 [[buffer(7)]]"));
    assert!(source.contains("input_2 [[buffer(10)]]"));
    assert!(source.contains("output_3 [[buffer(19)]]"));
    assert!(source.contains("output_7 [[buffer(23)]]"));
    assert!(execute_compute_bound(&cs, &[0; 4], &[0; 4], &[0; 4], groups).is_err());
    let mut missing = CBS;
    missing[7] = &[];
    assert!(execute_compute_slots(&cs, missing, SRVS, UAVS, groups).is_err());
    let mut missing = SRVS;
    missing[2] = &[];
    assert!(execute_compute_slots(&cs, CBS, missing, UAVS, groups).is_err());
    let mut missing = UAVS;
    missing[7] = &[0; 3];
    assert!(execute_compute_slots(&cs, CBS, SRVS, missing, groups).is_err());
    let mut missing_write = cs.clone();
    missing_write.instructions.retain(|ins| ins.opcode != 168);
    assert!(execute_compute_slots(&missing_write, CBS, SRVS, UAVS, groups).is_err());
    let mut invalid_slot = cs;
    invalid_slot.instructions[1].operands[0].indices[0].immediate = Some(8);
    assert!(compute_msl_slots(&invalid_slot, constants, structured, uavs, groups).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_sparse_compute_buffer_slots() {
    use xenora_dxbc::msl::compute_msl_slots;
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    let cs = slots_shader();
    let source = compute_msl_slots(
        &cs,
        CBS.map(<[u32]>::len),
        SRVS.map(<[u32]>::len),
        UAVS.map(<[u32]>::len),
        [2, 1, 1],
    )
    .unwrap();
    let actual = gpu
        .run_dxbc_compute_slots(&source, CBS, SRVS, UAVS, [2, 1, 1], [2, 1, 1])
        .unwrap();
    assert_eq!(actual, expected_slots());
}

// Nonreturning and returning atomics use the same public SM5 operation
// definitions. For returning operations the old DWORD is independently
// preserved in u1, with the final value in u0.
const ATOMIC_CASES: &[(u32, u32, u32, u32, u32)] = &[
    (169, 0b1100, 0b1010, 0, 0b1000),
    (170, 0b1100, 0b1010, 0, 0b1110),
    (171, 0b1100, 0b1010, 0, 0b0110),
    (172, 7, 7, 19, 19),
    (172, 7, 8, 19, 7),
    (173, 0xffff_fffe, 5, 0, 3),
    (174, 0xffff_fffd, 2, 0, 2),
    (175, 0xffff_fffd, 2, 0, 0xffff_fffd),
    (176, 0xffff_fffd, 2, 0, 0xffff_fffd),
    (177, 0xffff_fffd, 2, 0, 2),
    (180, 0xffff_fffe, 5, 0, 3),
    (181, 0b1100, 0b1010, 0, 0b1000),
    (182, 0b1100, 0b1010, 0, 0b1110),
    (183, 0b1100, 0b1010, 0, 0b0110),
    (184, 42, 77, 0, 77),
    (185, 7, 7, 19, 19),
    (185, 7, 8, 19, 7),
    (186, 0xffff_fffd, 2, 0, 2),
    (187, 0xffff_fffd, 2, 0, 0xffff_fffd),
    (188, 0xffff_fffd, 2, 0, 0xffff_fffd),
    (189, 0xffff_fffd, 2, 0, 2),
];

fn atomic_shader(op: u32, initial: u32, value: u32, replacement: u32, shared: bool) -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    emit(&mut tokens, 157, &[0x0011_e0f2, 0]);
    if op >= 180 {
        emit(&mut tokens, 157, &[0x0011_e0f2, 1]);
    }
    if shared {
        emit(&mut tokens, 159, &[0x0011_f0f2, 0, 8]); // Raw g0, two DWORDs
        emit(&mut tokens, 95, &[0x0002_2072]); // local ID
    }
    emit(&mut tokens, 95, &[0x0002_0072]);
    emit(&mut tokens, 155, &[2, 1, 1]);
    emit(&mut tokens, 104, &[4]);
    // r0.x = global byte address; r1.x = local byte address.
    emit(
        &mut tokens,
        41,
        &[0x0010_0012, 0, 0x0002_000a, 0x0000_4001, 2],
    );
    if shared {
        emit(
            &mut tokens,
            41,
            &[0x0010_0012, 1, 0x0002_200a, 0x0000_4001, 2],
        );
        emit(
            &mut tokens,
            166,
            &[0x0011_f012, 0, 0x0010_000a, 1, 0x0000_4001, initial],
        );
        emit(&mut tokens, 190 | 0x1800, &[]);
    }
    let mut args = Vec::new();
    if op >= 180 {
        args.extend([0x0010_0012, 2]);
    }
    args.extend([if shared { 0x0011_f012 } else { 0x0011_e012 }, 0]);
    args.extend([0x0010_000a, u32::from(shared), 0x0000_4001, value]);
    if matches!(op, 172 | 185) {
        args.extend([0x0000_4001, replacement]);
    }
    emit(&mut tokens, op, &args);
    if shared {
        emit(&mut tokens, 190 | 0x1800, &[]);
        emit(
            &mut tokens,
            165,
            &[0x0010_0012, 3, 0x0010_000a, 1, 0x0011_f00a, 0],
        );
        emit(
            &mut tokens,
            166,
            &[0x0011_e012, 0, 0x0010_000a, 0, 0x0010_000a, 3],
        );
    }
    if op >= 180 {
        emit(
            &mut tokens,
            166,
            &[0x0011_e012, 1, 0x0010_000a, 0, 0x0010_000a, 2],
        );
    }
    emit(&mut tokens, 62, &[]);
    shader(tokens)
}

fn atomic_case(
    case: (u32, u32, u32, u32, u32),
    shared: bool,
) -> (Shader, [Vec<u32>; 8], [Vec<u32>; 8]) {
    let (op, old, value, replacement, new) = case;
    let cs = atomic_shader(op, old, value, replacement, shared);
    let mut initial: [Vec<u32>; 8] = std::array::from_fn(|_| Vec::new());
    initial[0] = vec![old; 4];
    if op >= 180 {
        initial[1] = vec![0; 4];
    }
    let mut expected = initial.clone();
    expected[0].fill(new);
    if op >= 180 {
        expected[1].fill(old);
    }
    (cs, initial, expected)
}

#[test]
fn all_atomic_operations_and_old_values() {
    use xenora_dxbc::{interp::execute_compute_slots, msl::compute_msl_slots};
    for &case in ATOMIC_CASES {
        for shared in [false, true] {
            let (cs, initial, expected) = atomic_case(case, shared);
            let refs = std::array::from_fn(|slot| initial[slot].as_slice());
            assert_eq!(
                execute_compute_slots(&cs, [&[]; 8], [&[]; 8], refs, [2, 1, 1]).unwrap(),
                expected,
                "opcode {}, shared={shared}",
                case.0
            );
            assert!(
                compute_msl_slots(&cs, [0; 8], [0; 8], refs.map(<[u32]>::len), [2, 1, 1]).is_ok()
            );
        }
    }
}

fn structured_group_shader() -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    emit(&mut tokens, 157, &[0x0011_e0f2, 0]);
    emit(&mut tokens, 160, &[0x0011_f0f2, 0, 8, 2]); // two 8-byte records
    emit(&mut tokens, 95, &[0x0002_0072]);
    emit(&mut tokens, 95, &[0x0002_2072]);
    emit(&mut tokens, 155, &[2, 1, 1]);
    emit(&mut tokens, 104, &[4]);
    // Store 10 + local ID at record byte offset four.
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 0, 0x0002_200a, 0x0000_4001, 10],
    );
    emit(
        &mut tokens,
        168,
        &[0x0011_f012, 0, 0x0002_200a, 0x0000_4001, 4, 0x0010_000a, 0],
    );
    emit(&mut tokens, 190 | 0x1800, &[]);
    // Structured atomic address is record index + byte offset in XY.
    emit(&mut tokens, 54, &[0x0010_0012, 1, 0x0002_200a]);
    emit(&mut tokens, 54, &[0x0010_0022, 1, 0x0000_4001, 4]);
    emit(
        &mut tokens,
        180,
        &[
            0x0010_0012,
            2,
            0x0011_f012,
            0,
            0x0010_0e46,
            1,
            0x0000_4001,
            5,
        ],
    );
    emit(&mut tokens, 190 | 0x1800, &[]);
    emit(
        &mut tokens,
        167,
        &[0x0010_0012, 3, 0x0002_200a, 0x0000_4001, 4, 0x0011_f00a, 0],
    );
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 3, 0x0010_000a, 3, 0x0010_000a, 2],
    );
    emit(
        &mut tokens,
        41,
        &[0x0010_0012, 0, 0x0002_000a, 0x0000_4001, 2],
    );
    emit(
        &mut tokens,
        166,
        &[0x0011_e012, 0, 0x0010_000a, 0, 0x0010_000a, 3],
    );
    emit(&mut tokens, 62, &[]);
    shader(tokens)
}

#[test]
fn structured_threadgroup_memory_and_deterministic_returning_atomic() {
    let cs = structured_group_shader();
    assert_eq!(
        execute_compute_bound(&cs, &[], &[], &[0; 4], [2, 1, 1]).unwrap(),
        [25, 27, 25, 27]
    );
    assert!(compute_msl_bound(&cs, 0, 0, 4, [2, 1, 1]).is_ok());
    let mut bad = cs.clone();
    let atomic = bad
        .instructions
        .iter_mut()
        .find(|ins| ins.opcode == 180)
        .unwrap();
    // r1.x becomes the same constant for both lanes, so potentially
    // ordered atomic returns are refused.
    let mut address = atomic.operands[2].clone();
    address.kind = 4;
    address.indices.clear();
    address.immediate = vec![0, 4, 0, 0];
    atomic.operands[2] = address;
    assert!(execute_compute_bound(&bad, &[], &[], &[0; 4], [2, 1, 1]).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_atomic_operations_and_structured_threadgroup_memory() {
    use xenora_dxbc::msl::compute_msl_slots;
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    for &case in ATOMIC_CASES {
        for shared in [false, true] {
            let (cs, initial, expected) = atomic_case(case, shared);
            let refs = std::array::from_fn(|slot| initial[slot].as_slice());
            let source =
                compute_msl_slots(&cs, [0; 8], [0; 8], refs.map(<[u32]>::len), [2, 1, 1]).unwrap();
            let actual = gpu
                .run_dxbc_compute_slots(&source, [&[]; 8], [&[]; 8], refs, [2, 1, 1], [2, 1, 1])
                .unwrap();
            assert_eq!(actual, expected, "opcode {}, shared={shared}", case.0);
        }
    }
    let cs = structured_group_shader();
    let source = compute_msl_bound(&cs, 0, 0, 4, [2, 1, 1]).unwrap();
    let actual = gpu
        .run_dxbc_compute(&source, &[], &[], &[0; 4], 2, 2)
        .unwrap();
    assert_eq!(actual, [25, 27, 25, 27]);
}

fn raw_and_structured_uav_shader() -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    emit(&mut tokens, 161, &[0x0010_70f2, 7]); // raw t7
    emit(&mut tokens, 157, &[0x0011_e0f2, 3]); // raw u3
    emit(&mut tokens, 158, &[0x0011_e0f2, 7, 4]); // stride-four structured u7
    emit(&mut tokens, 95, &[0x0002_0072]);
    emit(&mut tokens, 155, &[1, 1, 1]);
    emit(&mut tokens, 104, &[3]);
    emit(
        &mut tokens,
        41,
        &[0x0010_0012, 0, 0x0002_000a, 0x0000_4001, 2],
    );
    emit(
        &mut tokens,
        165,
        &[0x0010_0012, 1, 0x0010_000a, 0, 0x0010_700a, 7],
    );
    emit(
        &mut tokens,
        165,
        &[0x0010_0012, 2, 0x0010_000a, 0, 0x0011_e00a, 3],
    );
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 1, 0x0010_000a, 1, 0x0010_000a, 2],
    );
    // Atomic adds sum of t7 and previous u3 to u7, recording previous
    // u7 value in u3. Address has record index in x and offset zero in y.
    emit(&mut tokens, 54, &[0x0010_0012, 2, 0x0002_000a]);
    emit(&mut tokens, 54, &[0x0010_0022, 2, 0x0000_4001, 0]);
    emit(
        &mut tokens,
        180,
        &[
            0x0010_0012,
            2,
            0x0011_e012,
            7,
            0x0010_0e46,
            2,
            0x0010_000a,
            1,
        ],
    );
    emit(
        &mut tokens,
        166,
        &[0x0011_e012, 3, 0x0010_000a, 0, 0x0010_000a, 2],
    );
    emit(&mut tokens, 62, &[]);
    shader(tokens)
}

#[test]
fn raw_srv_uav_reads_and_structured_uav_atomic() {
    use xenora_dxbc::{interp::execute_compute_slots, msl::compute_msl_slots};
    let cs = raw_and_structured_uav_shader();
    let mut input: [&[u32]; 8] = [&[]; 8];
    input[7] = &[1, 2];
    let mut output: [&[u32]; 8] = [&[]; 8];
    output[3] = &[10, 20];
    output[7] = &[100, 200];
    let mut expected = output.map(<[u32]>::to_vec);
    expected[3] = vec![100, 200];
    expected[7] = vec![111, 222];
    assert_eq!(
        execute_compute_slots(&cs, [&[]; 8], input, output, [2, 1, 1]).unwrap(),
        expected
    );
    assert!(
        compute_msl_slots(
            &cs,
            [0; 8],
            input.map(<[u32]>::len),
            output.map(<[u32]>::len),
            [2, 1, 1]
        )
        .is_ok()
    );
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_raw_srv_uav_reads_and_structured_uav_atomic() {
    use xenora_dxbc::msl::compute_msl_slots;
    let cs = raw_and_structured_uav_shader();
    let mut input: [&[u32]; 8] = [&[]; 8];
    input[7] = &[1, 2];
    let mut output: [&[u32]; 8] = [&[]; 8];
    output[3] = &[10, 20];
    output[7] = &[100, 200];
    let mut expected = output.map(<[u32]>::to_vec);
    expected[3] = vec![100, 200];
    expected[7] = vec![111, 222];
    let source = compute_msl_slots(
        &cs,
        [0; 8],
        input.map(<[u32]>::len),
        output.map(<[u32]>::len),
        [2, 1, 1],
    )
    .unwrap();
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    assert_eq!(
        gpu.run_dxbc_compute_slots(&source, [&[]; 8], input, output, [1, 1, 1], [2, 1, 1])
            .unwrap(),
        expected
    );
}

fn bufinfo_shader() -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    emit(&mut tokens, 161, &[0x0010_70f2, 2]);
    emit(&mut tokens, 162, &[0x0010_70f2, 7, 4]);
    emit(&mut tokens, 157, &[0x0011_e0f2, 3]);
    emit(&mut tokens, 158, &[0x0011_e0f2, 7, 4]);
    emit(&mut tokens, 95, &[0x0002_0072]);
    emit(&mut tokens, 155, &[1, 1, 1]);
    emit(&mut tokens, 104, &[3]);
    emit(&mut tokens, 121, &[0x0010_0012, 0, 0x0010_70f2, 2]);
    emit(&mut tokens, 121, &[0x0010_0012, 1, 0x0010_70f2, 7]);
    emit(&mut tokens, 121, &[0x0010_0012, 2, 0x0011_e0f2, 3]);
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 0, 0x0010_000a, 0, 0x0010_000a, 1],
    );
    emit(
        &mut tokens,
        30,
        &[0x0010_0012, 0, 0x0010_000a, 0, 0x0010_000a, 2],
    );
    emit(
        &mut tokens,
        41,
        &[0x0010_0012, 1, 0x0002_000a, 0x0000_4001, 2],
    );
    emit(
        &mut tokens,
        166,
        &[0x0011_e012, 3, 0x0010_000a, 1, 0x0010_000a, 0],
    );
    emit(&mut tokens, 121, &[0x0010_0012, 0, 0x0011_e0f2, 7]);
    emit(
        &mut tokens,
        168,
        &[0x0011_e012, 7, 0x0002_000a, 0x0000_4001, 0, 0x0010_000a, 0],
    );
    emit(&mut tokens, 62, &[]);
    shader(tokens)
}

const BUFINFO_SRVS: [&[u32]; 8] = [&[], &[], &[0; 3], &[], &[], &[], &[], &[0; 5]];
const BUFINFO_UAVS: [&[u32]; 8] = [
    &[],
    &[],
    &[],
    &[0, 0, 7, 8],
    &[],
    &[],
    &[],
    &[0, 0, 9, 10, 11, 12],
];

fn bufinfo_expected() -> [Vec<u32>; 8] {
    let mut expect = BUFINFO_UAVS.map(<[u32]>::to_vec);
    expect[3][..2].fill(12 + 5 + 16);
    expect[7][..2].fill(6);
    expect
}

#[test]
fn bufinfo_uses_view_extent_and_raw_byte_count() {
    use xenora_dxbc::{interp::execute_compute_slots, msl::compute_msl_slots};
    let cs = bufinfo_shader();
    assert_eq!(
        execute_compute_slots(&cs, [&[]; 8], BUFINFO_SRVS, BUFINFO_UAVS, [2, 1, 1]).unwrap(),
        bufinfo_expected()
    );
    assert!(
        compute_msl_slots(
            &cs,
            [0; 8],
            BUFINFO_SRVS.map(<[u32]>::len),
            BUFINFO_UAVS.map(<[u32]>::len),
            [2, 1, 1]
        )
        .is_ok()
    );
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_bufinfo_view_extents() {
    use xenora_dxbc::msl::compute_msl_slots;
    let cs = bufinfo_shader();
    let source = compute_msl_slots(
        &cs,
        [0; 8],
        BUFINFO_SRVS.map(<[u32]>::len),
        BUFINFO_UAVS.map(<[u32]>::len),
        [2, 1, 1],
    )
    .unwrap();
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    assert_eq!(
        gpu.run_dxbc_compute_slots(
            &source,
            [&[]; 8],
            BUFINFO_SRVS,
            BUFINFO_UAVS,
            [1, 1, 1],
            [2, 1, 1]
        )
        .unwrap(),
        bufinfo_expected()
    );
}
