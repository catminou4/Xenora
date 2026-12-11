// SPDX-License-Identifier: GPL-3.0-or-later
//! Original SM5 witness for distinct buffer apertures and stride-four UAVs.
use xenora_dxbc::{
    decode::Shader,
    interp::{execute_compute, execute_compute_bound},
    msl::{compute_msl, compute_msl_bound},
};

fn structured_shader() -> Shader {
    // Each lane reads a structured t0 word and its prior u0 word, adds
    // b0[0].x to that sum, and writes the resulting word to u0.
    // Explicit tokens independently encoded from the public SM5 assembly
    // operand types and dword counts, with a two-thread group declaration.
    let tokens: Vec<u32> = vec![
        0x0005_0050,
        0, // cs_5_0, length filled below
        0x0400_0059,
        0x0020_80f2,
        0,
        1, // dcl_constant_buffer cb0[1]
        0x0400_00a2,
        0x0010_70f2,
        0,
        4, // dcl_resource_structured t0, stride 4
        0x0400_009e,
        0x0011_e0f2,
        0,
        4, // dcl_uav_structured u0, stride 4
        0x0200_005f,
        0x0002_0072, // dcl_input vThreadID.xyz
        0x0400_009b,
        2,
        1,
        1, // dcl_thread_group
        0x0200_0068,
        2, // dcl_temps
        0x0800_00a7,
        0x0010_0012,
        0,
        0x0002_000a,
        0x0000_4001,
        0,
        0x0010_700a,
        0,
        // ld_structured r0.x, vThreadID.x, l(0), t0.x
        0x0800_001e,
        0x0010_0012,
        0,
        0x0010_000a,
        0,
        0x0020_800a,
        0,
        0,
        // iadd r0.x, r0.x, cb0[0].x
        0x0800_00a7,
        0x0010_0012,
        1,
        0x0002_000a,
        0x0000_4001,
        0,
        0x0011_e00a,
        0,
        // ld_structured r1.x, vThreadID.x, l(0), u0.x
        0x0700_001e,
        0x0010_0012,
        0,
        0x0010_000a,
        0,
        0x0010_000a,
        1,
        // iadd r0.x, r0.x, r1.x
        0x0800_00a8,
        0x0011_e012,
        0,
        0x0002_000a,
        0x0000_4001,
        0,
        0x0010_000a,
        0,
        // store_structured u0.x, vThreadID.x, l(0), r0.x
        0x0100_003e, // ret
    ];
    let mut tokens = tokens;
    tokens[1] = tokens.len() as u32;
    let bytes: Vec<_> = tokens.into_iter().flat_map(u32::to_le_bytes).collect();
    Shader::decode(&bytes).unwrap()
}

const CONSTANTS: [u32; 4] = [5, 83, 97, 101];
const SRV: [u32; 4] = [1, 2, 3, 4];
const INITIAL: [u32; 5] = [10, 20, 30, 40, 99];

#[test]
fn independent_apertures_and_structured_uav_updates() {
    let shader = structured_shader();
    // Sum the independent operands lane by lane: 1+5+10=16, etc.
    // Word four is outside the grid and preserves its previous value.
    assert_eq!(
        execute_compute_bound(&shader, &CONSTANTS, &SRV, &INITIAL, [2, 1, 1]).unwrap(),
        [16, 27, 38, 49, 99],
    );
    let source = compute_msl_bound(&shader, 4, 4, 5, [2, 1, 1]).unwrap();
    assert!(source.contains("cb [[buffer(0)]]"));
    assert!(source.contains("input [[buffer(1)]]"));
    assert!(source.contains("output [[buffer(2)]]"));
    assert!(source.contains("uint3(4u, 1u, 1u)"));
    assert!(!source.contains("cb = input"));
    // Keep legacy aperture and admission behavior.
    assert!(execute_compute(&shader, &SRV).is_err());
    assert!(compute_msl(&shader, SRV.len()).is_err());
}

#[test]
fn refuses_incomplete_apertures_and_bad_dispatch() {
    let shader = structured_shader();
    for (constants, srv, uav, groups) in [
        (&CONSTANTS[..3], &SRV[..], &INITIAL[..], [2, 1, 1]),
        (&CONSTANTS[..], &SRV[..3], &INITIAL[..], [2, 1, 1]),
        (&CONSTANTS[..], &SRV[..], &INITIAL[..3], [2, 1, 1]),
        (&CONSTANTS[..], &SRV[..], &INITIAL[..], [2, 2, 1]),
        (&CONSTANTS[..], &SRV[..], &INITIAL[..], [0, 1, 1]),
        (&CONSTANTS[..], &SRV[..], &INITIAL[..], [u32::MAX, 1, 1]),
    ] {
        assert!(execute_compute_bound(&shader, constants, srv, uav, groups).is_err());
    }
    assert!(compute_msl_bound(&shader, 3, 4, 5, [2, 1, 1]).is_err());
    assert!(compute_msl_bound(&shader, 4, 4, 3, [2, 1, 1]).is_err());

    let mut shader = shader;
    shader
        .instructions
        .iter_mut()
        .find(|ins| ins.opcode == 158)
        .unwrap()
        .data[0] = 8;
    assert!(execute_compute_bound(&shader, &CONSTANTS, &SRV, &INITIAL, [2, 1, 1]).is_err());
    assert!(compute_msl_bound(&shader, 4, 4, 5, [2, 1, 1]).is_err());
}

#[test]
fn refuses_nonlocal_and_out_of_record_uav_access() {
    let mut shader = structured_shader();
    let store = shader
        .instructions
        .iter_mut()
        .find(|ins| ins.opcode == 168)
        .unwrap();
    let zero = store.operands[2].clone();
    store.operands[1] = zero;
    assert!(execute_compute_bound(&shader, &CONSTANTS, &SRV, &INITIAL, [2, 1, 1]).is_err());

    let mut shader = structured_shader();
    let store = shader
        .instructions
        .iter_mut()
        .find(|ins| ins.opcode == 168)
        .unwrap();
    store.operands[2].immediate[0] = 4;
    assert!(execute_compute_bound(&shader, &CONSTANTS, &SRV, &INITIAL, [2, 1, 1]).is_err());
}
