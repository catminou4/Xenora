// SPDX-License-Identifier: GPL-3.0-or-later
//! Negative semantic checks using decoded copies of the original compute witness.

use xenora_dxbc::container::Container;
use xenora_dxbc::decode::Shader;
use xenora_dxbc::interp::execute_compute;
use xenora_dxbc::msl::compute_msl;

const CS: &[u8] = include_bytes!("../../../fixtures/dxbc/compute.dxbc");
const INPUT: [u32; 8] = [3, 2, 5, 3, 9, 1, 7, 4];

fn shader() -> Shader {
    Container::parse(CS).unwrap().shader().unwrap()
}

#[test]
fn rejects_shared_memory_access_before_initialization() {
    let mut shader = shader();
    let init = shader
        .instructions
        .iter()
        .position(|ins| ins.opcode == 166 && ins.operands[0].kind == 31)
        .unwrap();
    shader.instructions.remove(init);
    let err = execute_compute(&shader, &INPUT).unwrap_err();
    assert_eq!(err.message, "TGSM access before initialization");
}

#[test]
fn rejects_temporary_component_read_before_initialization() {
    let mut shader = shader();
    let init = shader
        .instructions
        .iter()
        .position(|ins| ins.opcode == 54)
        .unwrap();
    shader.instructions.remove(init);
    let err = execute_compute(&shader, &INPUT).unwrap_err();
    assert_eq!(err.message, "register component read before initialization");
}

#[test]
fn rejects_loop_that_exhausts_execution_budget() {
    let mut shader = shader();
    let break_instruction = shader
        .instructions
        .iter()
        .position(|ins| ins.opcode == 3)
        .unwrap();
    shader.instructions.remove(break_instruction);
    let err = execute_compute(&shader, &INPUT).unwrap_err();
    assert_eq!(err.message, "loop budget exhausted");
}

#[test]
fn rejects_potentially_divergent_threadgroup_barrier() {
    let mut shader = shader();
    let barrier_index = shader
        .instructions
        .iter()
        .position(|ins| ins.opcode == 190)
        .unwrap();
    let barrier = shader.instructions.remove(barrier_index);
    let barrier_offset = barrier.offset;
    let endif = shader
        .instructions
        .iter()
        .position(|ins| ins.opcode == 21)
        .unwrap();
    // Move the synchronization into the branch taken only by lane zero.
    shader.instructions.insert(endif, barrier);
    let err = execute_compute(&shader, &INPUT).unwrap_err();
    assert_eq!(err.offset, barrier_offset);
    assert_eq!(
        err.message,
        "barriers must be group-wide top-level thread synchronizations"
    );
    assert_eq!(compute_msl(&shader, INPUT.len()).unwrap_err(), err);
}

#[test]
fn rejects_temporary_register_at_declared_count() {
    let mut shader = shader();
    let count = shader
        .instructions
        .iter()
        .find(|ins| ins.opcode == 104)
        .unwrap()
        .data[0];
    let instruction = shader
        .instructions
        .iter_mut()
        .find(|ins| ins.opcode == 32)
        .unwrap();
    instruction.operands[0].indices[0].immediate = Some(u64::from(count));
    let instruction_offset = instruction.offset;
    let err = execute_compute(&shader, &INPUT).unwrap_err();
    assert_eq!(err.offset, instruction_offset);
    assert_eq!(err.message, "unsupported or undeclared operand");
    assert_eq!(compute_msl(&shader, INPUT.len()).unwrap_err(), err);
}
