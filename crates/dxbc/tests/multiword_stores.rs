// SPDX-License-Identifier: GPL-3.0-or-later
//! Known-answer SM5 contiguous store masks over raw and structured buffers.
use xenora_dxbc::{
    decode::{ComponentSelection, Shader},
    interp::execute_compute_slots,
    msl::compute_msl_slots,
};

fn multiword_shader(width: u32) -> Shader {
    let mut tokens = vec![0x0005_0050, 0];
    let mut emit = |opcode, operands: &[u32]| {
        tokens.push(opcode | (((operands.len() + 1) as u32) << 24));
        tokens.extend_from_slice(operands);
    };
    let mask = ((1 << width) - 1) << 4;
    let temp = 0x0010_0002 | mask;
    let uav = 0x0011_e002 | mask;
    let shared = 0x0011_f002 | mask;
    emit(157, &[0x0011_e0f2, 3]); // raw u3
    emit(158, &[0x0011_e0f2, 7, 20]); // structured u7, five DWORDs
    emit(159, &[0x0011_f0f2, 0, width * 8]); // raw g0, two lanes
    emit(160, &[0x0011_f0f2, 1, 20, 2]); // structured g1, two records
    emit(95, &[0x0002_0072]); // vThreadID.xyz
    emit(155, &[2, 1, 1]);
    emit(104, &[5]);
    // The raw lane window comprises width contiguous DWORDs.
    emit(54, &[0x0010_0012, 4, 0x0000_4001, 0]);
    emit(
        35,
        &[
            0x0010_0012,
            0,
            0x0002_000a,
            0x0000_4001,
            width * 4,
            0x0010_000a,
            4,
        ],
    );
    emit(
        30,
        &[0x0010_0022, 0, 0x0010_000a, 0, 0x0000_4001, (width - 1) * 4],
    );
    // r1 = [11,22,33,44] + tid.x, so any transposed lane/component is visible.
    emit(
        30,
        &[0x0010_00f2, 1, 0x0000_4e46, 11, 22, 33, 44, 0x0002_000a],
    );
    // Reverse the raw source swizzle; structured uses its original order.
    emit(166, &[shared, 0, 0x0010_000a, 0, 0x0010_01b6, 1]);
    emit(
        168,
        &[shared, 1, 0x0002_000a, 0x0000_4001, 4, 0x0010_0e46, 1],
    );
    emit(190 | 0x1800, &[]);
    emit(165, &[temp, 2, 0x0010_000a, 0, 0x0011_fe46, 0]);
    emit(167, &[temp, 3, 0x0002_000a, 0x0000_4001, 4, 0x0011_fe46, 1]);
    // Copy shared values into the two independent UAVs, preserving the
    // structured first word and the trailing words that the mask omits.
    emit(166, &[uav, 3, 0x0010_000a, 0, 0x0010_0e46, 2]);
    emit(168, &[uav, 7, 0x0002_000a, 0x0000_4001, 4, 0x0010_0e46, 3]);
    // Read through the UAV itself, then atomically add the first word to
    // its last selected word in the same lane's window or record.
    emit(165, &[temp, 2, 0x0010_000a, 0, 0x0011_ee46, 3]);
    emit(167, &[temp, 3, 0x0002_000a, 0x0000_4001, 4, 0x0011_ee46, 7]);
    emit(173, &[0x0011_e012, 3, 0x0010_001a, 0, 0x0010_000a, 2]);
    emit(54, &[0x0010_0012, 4, 0x0002_000a]);
    emit(54, &[0x0010_0022, 4, 0x0000_4001, width * 4]);
    emit(173, &[0x0011_e012, 7, 0x0010_0e46, 4, 0x0010_000a, 3]);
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

fn data(width: usize) -> ([Vec<u32>; 8], [Vec<u32>; 8]) {
    let mut initial: [Vec<u32>; 8] = std::array::from_fn(|_| Vec::new());
    initial[3] = vec![777; 2 * width + 1];
    initial[7] = vec![999; 15];
    let mut expected = initial.clone();
    for lane in 0..2 {
        let value = lane as u32;
        let raw = [44 + value, 33 + value, 22 + value, 11 + value];
        let structured = [11 + value, 22 + value, 33 + value, 44 + value];
        expected[3][lane * width..(lane + 1) * width].copy_from_slice(&raw[..width]);
        expected[7][lane * 5 + 1..lane * 5 + 1 + width].copy_from_slice(&structured[..width]);
        expected[3][(lane + 1) * width - 1] += raw[0];
        expected[7][lane * 5 + width] += structured[0];
    }
    (initial, expected)
}

#[test]
fn all_contiguous_masks_preserve_lane_windows_and_record_offsets() {
    for width in 1..=4 {
        let shader = multiword_shader(width);
        let (initial, expected) = data(width as usize);
        let bindings = initial.each_ref().map(Vec::as_slice);
        assert_eq!(
            execute_compute_slots(&shader, [&[]; 8], [&[]; 8], bindings, [1, 1, 1]).unwrap(),
            expected
        );
        assert!(
            compute_msl_slots(
                &shader,
                [0; 8],
                [0; 8],
                initial.each_ref().map(Vec::len),
                [1, 1, 1]
            )
            .is_ok()
        );
    }
}

#[test]
fn multiword_stores_refuse_gapped_mask_and_short_aperture() {
    let mut shader = multiword_shader(4);
    let (initial, _) = data(4);
    let bindings = initial.each_ref().map(Vec::as_slice);
    let mut short = bindings;
    short[3] = &short[3][..7];
    assert!(execute_compute_slots(&shader, [&[]; 8], [&[]; 8], short, [1, 1, 1]).is_err());
    assert!(
        compute_msl_slots(&shader, [0; 8], [0; 8], short.map(<[u32]>::len), [1, 1, 1]).is_err()
    );
    for opcode in [166, 168] {
        let mut invalid = shader.clone();
        invalid
            .instructions
            .iter_mut()
            .find(|instruction| instruction.opcode == opcode)
            .unwrap()
            .operands[0]
            .components = ComponentSelection::Mask(0b0101);
        assert!(execute_compute_slots(&invalid, [&[]; 8], [&[]; 8], bindings, [1, 1, 1]).is_err());
        assert!(
            compute_msl_slots(
                &invalid,
                [0; 8],
                [0; 8],
                bindings.map(<[u32]>::len),
                [1, 1, 1]
            )
            .is_err()
        );
    }
    // The final raw UAV store straddles lane windows when moved by one DWORD.
    let store = shader
        .instructions
        .iter_mut()
        .find(|instruction| instruction.opcode == 166 && instruction.operands[0].kind == 30)
        .unwrap();
    store.operands[1].components = ComponentSelection::Select(1);
    assert!(execute_compute_slots(&shader, [&[]; 8], [&[]; 8], bindings, [1, 1, 1]).is_err());
}

#[cfg(feature = "gpu-tests")]
#[test]
fn native_all_contiguous_masks_preserve_lane_windows_and_record_offsets() {
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    for width in 1..=4 {
        let shader = multiword_shader(width);
        let (initial, expected) = data(width as usize);
        let bindings = initial.each_ref().map(Vec::as_slice);
        let source = compute_msl_slots(
            &shader,
            [0; 8],
            [0; 8],
            bindings.map(<[u32]>::len),
            [1, 1, 1],
        )
        .unwrap();
        assert_eq!(
            gpu.run_dxbc_compute_slots(&source, [&[]; 8], [&[]; 8], bindings, [2, 1, 1], [1, 1, 1])
                .unwrap(),
            expected,
            "width {width}"
        );
    }
}
