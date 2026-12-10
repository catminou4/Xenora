// SPDX-License-Identifier: GPL-3.0-or-later
//! Known-answer structured-buffer record addressing in bounded SM5 compute.
use xenora_dxbc::{
    decode::Shader,
    interp::{execute_compute_bound, execute_compute_slots},
    msl::{compute_msl_bound, compute_msl_slots},
};

fn shader(srv: u32, uav: u32, stride: u32) -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    let mut emit = |opcode, operands: &[u32]| {
        tokens.push(opcode | (((operands.len() + 1) as u32) << 24));
        tokens.extend_from_slice(operands);
    };
    emit(162, &[0x0010_70f2, srv, stride]);
    emit(158, &[0x0011_e0f2, uav, stride]);
    emit(95, &[0x0002_0072]);
    emit(155, &[2, 1, 1]);
    emit(104, &[2]);
    // Load the last word of the SRV record, then add it to the last word of
    // the invocation's UAV record using imm_atomic_iadd. Store the returned
    // original UAV value at byte offset zero, preserving other words.
    emit(
        167,
        &[
            0x0010_0012,
            0,
            0x0002_000a,
            0x0000_4001,
            stride.saturating_sub(4),
            0x0010_700a,
            srv,
        ],
    );
    emit(54, &[0x0010_0012, 1, 0x0002_000a]);
    emit(54, &[0x0010_0022, 1, 0x0000_4001, stride.saturating_sub(4)]);
    emit(
        180,
        &[
            0x0010_0012,
            0,
            0x0011_e012,
            uav,
            0x0010_0e46,
            1,
            0x0010_000a,
            0,
        ],
    );
    emit(
        168,
        &[
            0x0011_e012,
            uav,
            0x0002_000a,
            0x0000_4001,
            0,
            0x0010_000a,
            0,
        ],
    );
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

fn data(stride: usize) -> (Vec<u32>, Vec<u32>, Vec<u32>) {
    // Three records, two lanes. Record two and every unused word remain
    // untouched. Distinct SRV and UAV values make incorrect scaling visible.
    let words = stride / 4;
    let mut input = vec![999; 3 * words];
    input[words - 1] = 10;
    input[2 * words - 1] = 20;
    let mut initial = vec![777; 3 * words];
    initial[words - 1] = 100;
    initial[2 * words - 1] = 200;
    let mut expected = initial.clone();
    expected[0] = 100;
    expected[words - 1] = 110;
    expected[words] = 200;
    expected[2 * words - 1] = 220;
    (input, initial, expected)
}

#[test]
fn structured_records_and_lane_local_atomics() {
    for stride in [8, 12, 2048] {
        let cs = shader(0, 0, stride);
        let (input, initial, expected) = data(stride as usize);
        assert_eq!(
            execute_compute_bound(&cs, &[], &input, &initial, [1, 1, 1]).unwrap(),
            expected
        );
        assert!(compute_msl_bound(&cs, 0, input.len(), initial.len(), [1, 1, 1]).is_ok());
        let sparse = shader(3, 7, stride);
        let mut srvs: [&[u32]; 8] = [&[]; 8];
        let mut uavs: [&[u32]; 8] = [&[]; 8];
        srvs[3] = &input;
        uavs[7] = &initial;
        assert_eq!(
            execute_compute_slots(&sparse, [&[]; 8], srvs, uavs, [1, 1, 1]).unwrap()[7],
            expected
        );
        assert!(
            compute_msl_slots(
                &sparse,
                [0; 8],
                srvs.map(<[u32]>::len),
                uavs.map(<[u32]>::len),
                [1, 1, 1]
            )
            .is_ok()
        );
    }
}

#[test]
fn malformed_structured_records_are_refused() {
    let (input, initial, _) = data(12);
    for stride in [0, 6, 2052] {
        let cs = shader(0, 0, stride);
        assert!(execute_compute_bound(&cs, &[], &input, &initial, [1, 1, 1]).is_err());
        assert!(compute_msl_bound(&cs, 0, input.len(), initial.len(), [1, 1, 1]).is_err());
    }
    let mut cs = shader(0, 0, 12);
    for (srv, uav) in [
        (&input[..8], &initial[..]),
        (&input[..], &initial[..8]),
        (&input[..], &initial[..3]),
    ] {
        assert!(execute_compute_bound(&cs, &[], srv, uav, [1, 1, 1]).is_err());
        assert!(compute_msl_bound(&cs, 0, srv.len(), uav.len(), [1, 1, 1]).is_err());
    }
    let store = cs
        .instructions
        .iter_mut()
        .find(|ins| ins.opcode == 168)
        .unwrap();
    store.operands[1] = store.operands[2].clone(); // both lanes would write record 0
    assert!(execute_compute_bound(&cs, &[], &input, &initial, [1, 1, 1]).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_structured_records_and_lane_local_atomics() {
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    for stride in [8, 12, 2048] {
        let cs = shader(0, 0, stride);
        let (input, initial, expected) = data(stride as usize);
        let source = compute_msl_bound(&cs, 0, input.len(), initial.len(), [1, 1, 1]).unwrap();
        assert_eq!(
            gpu.run_dxbc_compute(&source, &[], &input, &initial, 2, 1)
                .unwrap(),
            expected
        );
        let sparse = shader(3, 7, stride);
        let mut srvs: [&[u32]; 8] = [&[]; 8];
        let mut uavs: [&[u32]; 8] = [&[]; 8];
        srvs[3] = &input;
        uavs[7] = &initial;
        let source = compute_msl_slots(
            &sparse,
            [0; 8],
            srvs.map(<[u32]>::len),
            uavs.map(<[u32]>::len),
            [1, 1, 1],
        )
        .unwrap();
        assert_eq!(
            gpu.run_dxbc_compute_slots(&source, [&[]; 8], srvs, uavs, [2, 1, 1], [1, 1, 1])
                .unwrap()[7],
            expected
        );
    }
}

fn vector_read_shader() -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    let mut emit = |opcode, operands: &[u32]| {
        tokens.push(opcode | (((operands.len() + 1) as u32) << 24));
        tokens.extend_from_slice(operands);
    };
    emit(162, &[0x0010_70f2, 0, 12]);
    emit(158, &[0x0011_e0f2, 0, 16]);
    emit(95, &[0x0002_0072]);
    emit(155, &[2, 1, 1]);
    emit(104, &[2]);
    // Read two components starting at byte offset four.
    emit(
        167,
        &[0x0010_0032, 0, 0x0002_000a, 0x0000_4001, 4, 0x0010_7e46, 0],
    );
    emit(
        167,
        &[0x0010_0012, 1, 0x0002_000a, 0x0000_4001, 12, 0x0011_e00a, 0],
    );
    emit(30, &[0x0010_0012, 0, 0x0010_000a, 0, 0x0010_000a, 1]);
    emit(
        168,
        &[0x0011_e012, 0, 0x0002_000a, 0x0000_4001, 0, 0x0010_000a, 0],
    );
    emit(
        168,
        &[0x0011_e012, 0, 0x0002_000a, 0x0000_4001, 4, 0x0010_001a, 0],
    );
    // bufinfo reports the number of complete records, even with differing
    // SRV and UAV byte strides and lengths.
    emit(121, &[0x0010_0012, 0, 0x0010_70f2, 0]);
    emit(121, &[0x0010_0012, 1, 0x0011_e0f2, 0]);
    emit(
        168,
        &[0x0011_e012, 0, 0x0002_000a, 0x0000_4001, 8, 0x0010_000a, 0],
    );
    emit(
        168,
        &[0x0011_e012, 0, 0x0002_000a, 0x0000_4001, 12, 0x0010_000a, 1],
    );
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

const VECTOR_INPUT: [u32; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 9];
const VECTOR_INITIAL: [u32; 8] = [100, 200, 300, 400, 500, 600, 700, 800];
const VECTOR_EXPECTED: [u32; 8] = [402, 3, 3, 2, 805, 6, 3, 2];

#[test]
fn vector_component_reads_and_bufinfo_record_counts() {
    let cs = vector_read_shader();
    assert_eq!(
        execute_compute_bound(&cs, &[], &VECTOR_INPUT, &VECTOR_INITIAL, [1, 1, 1]).unwrap(),
        VECTOR_EXPECTED
    );
    assert!(compute_msl_bound(&cs, 0, VECTOR_INPUT.len(), VECTOR_INITIAL.len(), [1, 1, 1]).is_ok());
    let mut cs = cs;
    cs.instructions
        .iter_mut()
        .find(|ins| ins.opcode == 167)
        .unwrap()
        .operands[2]
        .immediate[0] = 8;
    assert!(execute_compute_bound(&cs, &[], &VECTOR_INPUT, &VECTOR_INITIAL, [1, 1, 1]).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_vector_component_reads_and_bufinfo_record_counts() {
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    let source = compute_msl_bound(
        &vector_read_shader(),
        0,
        VECTOR_INPUT.len(),
        VECTOR_INITIAL.len(),
        [1, 1, 1],
    )
    .unwrap();
    assert_eq!(
        gpu.run_dxbc_compute(&source, &[], &VECTOR_INPUT, &VECTOR_INITIAL, 2, 1)
            .unwrap(),
        VECTOR_EXPECTED
    );
}
