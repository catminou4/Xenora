// SPDX-License-Identifier: GPL-3.0-or-later
//! Original SM5 order-preserving structured UAV counter witnesses.
use xenora_dxbc::{
    decode::Shader,
    interp::{compute_counter_mask, execute_compute_counter_slots, execute_compute_slots},
    msl::{compute_msl_counter_slots, compute_msl_slots},
};

fn shader(first: u32, second: u32) -> Shader {
    let mut words = vec![0x0005_0050, 0];
    let mut emit = |opcode, operands: &[u32]| {
        words.push(opcode | (((operands.len() + 1) as u32) << 24));
        words.extend_from_slice(operands);
    };
    // dcl_uav_structured_opc u1, stride 8, and one invocation.
    emit(158 | 0x0080_0000, &[0x0011_e0f2, 1, 8]);
    emit(155, &[1, 1, 1]);
    emit(104, &[1]);
    // Copy both returned values into the two DWORDs of record zero.
    emit(first, &[0x0010_0012, 0, 0x0011_e0f2, 1]);
    emit(
        168,
        &[
            0x0011_e012,
            1,
            0x0000_4001,
            0,
            0x0000_4001,
            0,
            0x0010_000a,
            0,
        ],
    );
    emit(second, &[0x0010_0012, 0, 0x0011_e0f2, 1]);
    emit(
        168,
        &[
            0x0011_e012,
            1,
            0x0000_4001,
            0,
            0x0000_4001,
            4,
            0x0010_000a,
            0,
        ],
    );
    emit(62, &[]);
    words[1] = words.len() as u32;
    Shader::decode(
        &words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

const CASES: [(u32, u32, [u32; 5]); 4] = [
    (178, 0, [0, 1, 87, 94, 2]),
    (179, 3, [2, 1, 87, 94, 1]),
    (178, u32::MAX, [u32::MAX, 0, 87, 94, 1]),
    (179, 0, [u32::MAX, u32::MAX - 1, 87, 94, u32::MAX - 1]),
];

#[test]
fn counter_returns_and_unsigned_wrap() {
    for (op, initial, expected) in CASES {
        let cs = shader(op, op);
        let input = [11, 12, 87, 94, initial];
        let mut uavs: [&[u32]; 8] = [&[]; 8];
        uavs[1] = &input;
        assert_eq!(compute_counter_mask(&cs).unwrap(), 2);
        assert_eq!(
            execute_compute_counter_slots(&cs, [&[]; 8], [&[]; 8], uavs, [1, 1, 1]).unwrap()[1],
            expected
        );
        assert!(execute_compute_slots(&cs, [&[]; 8], [&[]; 8], uavs, [1, 1, 1]).is_err());
        assert!(compute_msl_slots(&cs, [0; 8], [0; 8], uavs.map(<[u32]>::len), [1, 1, 1]).is_err());
        assert!(
            compute_msl_counter_slots(&cs, [0; 8], [0; 8], uavs.map(<[u32]>::len), [1, 1, 1])
                .is_ok()
        );
    }
}

#[test]
fn rejects_missing_metadata_mixed_operations_and_nondeterministic_dispatch() {
    let mut cs = shader(178, 178);
    let mut uavs: [&[u32]; 8] = [&[]; 8];
    uavs[1] = &[11, 12, 87, 94, 0];
    assert!(execute_compute_counter_slots(&cs, [&[]; 8], [&[]; 8], uavs, [2, 1, 1]).is_err());
    assert!(
        compute_msl_counter_slots(&cs, [0; 8], [0; 8], uavs.map(<[u32]>::len), [2, 1, 1]).is_err()
    );
    assert!(compute_counter_mask(&shader(178, 179)).is_err());
    cs.instructions[0].controls = 0;
    assert!(compute_counter_mask(&cs).is_err());
    let cs = shader(178, 178);
    let mut uavs: [&[u32]; 8] = [&[]; 8];
    uavs[1] = &[11, 12, 87, 94];
    assert!(execute_compute_counter_slots(&cs, [&[]; 8], [&[]; 8], uavs, [1, 1, 1]).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_counter_returns_and_unsigned_wrap() {
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    for (op, initial, expected) in CASES {
        let cs = shader(op, op);
        let input = [11, 12, 87, 94, initial];
        let mut uavs: [&[u32]; 8] = [&[]; 8];
        uavs[1] = &input;
        let source =
            compute_msl_counter_slots(&cs, [0; 8], [0; 8], uavs.map(<[u32]>::len), [1, 1, 1])
                .unwrap();
        assert_eq!(
            gpu.run_dxbc_compute_slots(&source, [&[]; 8], [&[]; 8], uavs, [1, 1, 1], [1, 1, 1])
                .unwrap()[1],
            expected
        );
    }
}
