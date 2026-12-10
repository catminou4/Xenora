// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent known-answer checks for sparse SM5 group-shared memory registers.
use xenora_dxbc::{decode::Shader, interp::execute_compute_bound, msl::compute_msl_bound};

fn shader() -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    let mut emit = |opcode, operands: &[u32]| {
        tokens.push(opcode | (((operands.len() + 1) as u32) << 24));
        tokens.extend_from_slice(operands);
    };
    emit(157, &[0x0011_e0f2, 0]); // raw u0
    // Declare sparse registers in nonnumeric order to distinguish register
    // indices from physical word offsets.
    emit(160, &[0x0011_f0f2, 7, 8, 2]); // structured g7, two two-word records
    emit(159, &[0x0011_f0f2, 2, 4]); // raw g2, one DWORD
    emit(159, &[0x0011_f0f2, 0, 4]); // raw g0, one DWORD
    emit(95, &[0x0002_0072]); // thread ID
    emit(95, &[0x0002_2072]); // group-local ID
    emit(155, &[2, 1, 1]);
    emit(104, &[4]);
    // Initialize g0 and g2 from local lane zero before group-wide access.
    emit(32, &[0x0010_0012, 0, 0x0002_200a, 0x0000_4001, 0]);
    emit(31 | (1 << 18), &[0x0010_000a, 0]);
    emit(166, &[0x0011_f012, 0, 0x0000_4001, 0, 0x0000_4001, 100]);
    emit(166, &[0x0011_f012, 2, 0x0000_4001, 0, 0x0000_4001, 0]);
    emit(21, &[]);
    emit(190 | 0x1800, &[]);
    // Add local lane ID + 1 to g2, yielding 3 after synchronization.
    emit(30, &[0x0010_0012, 0, 0x0002_200a, 0x0000_4001, 1]);
    emit(173, &[0x0011_f012, 2, 0x0000_4001, 0, 0x0010_000a, 0]);
    // Each lane writes 10 + local ID into the second DWORD of its g7 record.
    emit(30, &[0x0010_0012, 1, 0x0002_200a, 0x0000_4001, 10]);
    emit(
        168,
        &[0x0011_f012, 7, 0x0002_200a, 0x0000_4001, 4, 0x0010_000a, 1],
    );
    emit(190 | 0x1800, &[]);
    // Returning atomic adds five to that same structured DWORD; the old
    // value is 10 + local ID and the updated value is 15 + local ID.
    emit(54, &[0x0010_0012, 1, 0x0002_200a]);
    emit(54, &[0x0010_0022, 1, 0x0000_4001, 4]);
    emit(
        180,
        &[
            0x0010_0012,
            2,
            0x0011_f012,
            7,
            0x0010_0e46,
            1,
            0x0000_4001,
            5,
        ],
    );
    emit(190 | 0x1800, &[]);
    emit(165, &[0x0010_0012, 0, 0x0000_4001, 0, 0x0011_f00a, 2]);
    emit(
        167,
        &[0x0010_0012, 1, 0x0002_200a, 0x0000_4001, 4, 0x0011_f00a, 7],
    );
    emit(165, &[0x0010_0012, 3, 0x0000_4001, 0, 0x0011_f00a, 0]);
    // Independent result: 3 + (15+local) + (10+local) + 100.
    for register in 1..=3 {
        emit(30, &[0x0010_0012, 0, 0x0010_000a, 0, 0x0010_000a, register]);
    }
    emit(41, &[0x0010_0012, 1, 0x0002_000a, 0x0000_4001, 2]);
    emit(166, &[0x0011_e012, 0, 0x0010_000a, 1, 0x0010_000a, 0]);
    emit(62, &[]);
    tokens[1] = tokens.len() as u32;
    Shader::decode(
        &tokens
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

const EXPECTED: [u32; 4] = [128, 130, 128, 130];

#[test]
fn sparse_raw_and_structured_tgsm_are_independent_and_group_local() {
    let cs = shader();
    assert_eq!(
        execute_compute_bound(&cs, &[], &[], &[0; 4], [2, 1, 1]).unwrap(),
        EXPECTED
    );
    assert!(compute_msl_bound(&cs, 0, 0, 4, [2, 1, 1]).is_ok());
}

#[test]
fn tgsm_slot_budget_and_per_register_bounds_are_enforced() {
    for (instruction, slot) in [(2, 7), (2, 8)] {
        let mut cs = shader();
        cs.instructions[instruction].operands[0].indices[0].immediate = Some(slot);
        assert!(compute_msl_bound(&cs, 0, 0, 4, [2, 1, 1]).is_err());
    }
    let mut cs = shader();
    cs.instructions[2].data[0] = 8192 * 4;
    assert!(compute_msl_bound(&cs, 0, 0, 4, [2, 1, 1]).is_err());
    let mut cs = shader();
    let read = cs
        .instructions
        .iter_mut()
        .find(|ins| ins.opcode == 165)
        .unwrap();
    read.operands[1].immediate[0] = 4; // beyond g2; not allowed to enter g0
    assert!(execute_compute_bound(&cs, &[], &[], &[0; 4], [2, 1, 1]).is_err());
    for slot in [3, 7] {
        let mut cs = shader();
        let read = cs
            .instructions
            .iter_mut()
            .find(|ins| ins.opcode == 165)
            .unwrap();
        read.operands[2].indices[0].immediate = Some(slot);
        assert!(compute_msl_bound(&cs, 0, 0, 4, [2, 1, 1]).is_err());
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_sparse_raw_and_structured_tgsm_are_independent_and_group_local() {
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    let source = compute_msl_bound(&shader(), 0, 0, 4, [2, 1, 1]).unwrap();
    assert_eq!(
        gpu.run_dxbc_compute(&source, &[], &[], &[0; 4], 2, 2)
            .unwrap(),
        EXPECTED
    );
}
