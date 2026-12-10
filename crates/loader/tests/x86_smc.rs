// SPDX-License-Identifier: GPL-3.0-or-later

//! Same-thread intra-block self-modifying code: x86 requires a write to be
//! observed by subsequent instruction fetches even inside one straight-line
//! run of code, with no synchronization. The DBT terminates any block before
//! it reaches writable code bytes, so the dispatcher re-verifies the mutated
//! source instead of executing a stale translation. Regression coverage for
//! the cpu_engines fuzz finding where `add [rip+0], al` rewrote its own
//! successor inside one block and the engines diverged.

use xenora_loader::cpu::{CpuState, ExitReason, Interpreter};
use xenora_loader::dbt::DbtEngine;
use xenora_loader::memory::{GuestMemory, MemoryPermissions};

const CODE: u64 = 0x40_0000;
const DATA: u64 = 0x50_0000;
const PAGE: usize = 0x1000;
const STACK: u64 = DATA + PAGE as u64 - 0x100;

fn memory_with(code: &[u8], permissions: MemoryPermissions) -> GuestMemory {
    let mut bytes = code.to_vec();
    bytes.push(0xf4); // hlt
    let mut memory = GuestMemory::new();
    memory
        .map_region_with_data(CODE, bytes.len(), permissions, &bytes)
        .unwrap();
    let data: Vec<u8> = (0..PAGE)
        .map(|i| (i as u8).wrapping_mul(37) ^ 0x5a)
        .collect();
    memory
        .map_region_with_data(DATA, PAGE, MemoryPermissions::READ_WRITE, &data)
        .unwrap();
    memory
}

fn cpu() -> CpuState {
    let mut cpu = CpuState::new(CODE, STACK);
    cpu.gpr[0] = DATA + 0x40; // rax: data target for the byte adds
    cpu
}

fn compare(code: &[u8], permissions: MemoryPermissions, budget: usize) {
    let mut mem_i = memory_with(code, permissions);
    let interpreter = Interpreter::new(cpu(), &mut mem_i, budget).run();
    for (label, slice) in [("cold", budget), ("split", 3)] {
        let mut mem_d = memory_with(code, permissions);
        let mut cpu_d = cpu();
        let mut engine = DbtEngine::new(1 << 20).unwrap();
        let (result, extra) = if label == "split" {
            let first = engine.run(&mut cpu_d, &mut mem_d, slice);
            assert_eq!(first.exit_reason, ExitReason::StepLimitExceeded, "{label}");
            (
                engine.run(&mut cpu_d, &mut mem_d, budget - slice),
                first.instructions_executed,
            )
        } else {
            (engine.run(&mut cpu_d, &mut mem_d, slice), 0)
        };
        assert_eq!(result.exit_reason, interpreter.exit_reason, "{label} exit");
        assert_eq!(
            result.instructions_executed + extra,
            interpreter.instructions_executed,
            "{label} retired"
        );
        assert_eq!(result.final_state, interpreter.final_state, "{label} state");
    }
}

#[test]
fn rip_relative_write_redecodes_the_next_instruction() {
    // Three byte adds; then `add [rip+0], al` rewriting the first byte of
    // its own successor from 0x00 to 0x40 — a REX prefix that widens the
    // next decode from two bytes to three; then byte adds, mov, halt.
    // al is 0x40 because rax = DATA + 0x40 and DATA is page-aligned.
    let code: &[u8] = &[
        0x00, 0x00, // add [rax], al
        0x00, 0x00, // add [rax], al
        0x00, 0x00, // add [rax], al
        0x00, 0x05, 0x00, 0x00, 0x00, 0x00, // add [rip+0], al — writes the next byte
        0x00, 0x00, // becomes REX add [rax], al after the write
        0x00, 0x28, // add [rax], ch
        0xbb, 0x00, 0x00, 0x81, 0xbf, // mov ebx, 0xbf810000
    ];
    compare(code, MemoryPermissions::READ_WRITE_EXECUTE, 256);
}

#[test]
fn read_execute_code_keeps_multi_instruction_blocks() {
    // The same byte sequence in read-execute memory: writes to it fault, so
    // no self-modification is possible and blocks must not truncate. The
    // engines agree because both fault identically on the RIP-relative write.
    let code: &[u8] = &[
        0x00, 0x05, 0x00, 0x00, 0x00,
        0x00, // add [rip+0], al — faults: page is not writable
        0x90, // nop
    ];
    let mut mem_i = memory_with(code, MemoryPermissions::READ_EXECUTE);
    let interpreter = Interpreter::new(cpu(), &mut mem_i, 16).run();
    assert!(
        !matches!(interpreter.exit_reason, ExitReason::Halt),
        "the write must fault in read-execute memory: {:?}",
        interpreter.exit_reason
    );
    let mut mem_d = memory_with(code, MemoryPermissions::READ_EXECUTE);
    let mut cpu_d = cpu();
    let mut engine = DbtEngine::new(1 << 20).unwrap();
    let result = engine.run(&mut cpu_d, &mut mem_d, 16);
    assert_eq!(result.exit_reason, interpreter.exit_reason);
    assert_eq!(
        result.instructions_executed,
        interpreter.instructions_executed
    );
    assert_eq!(result.final_state, interpreter.final_state);
}

#[test]
fn backwards_write_inside_one_block_is_observed() {
    // A write that reaches bytes of a later instruction through a register
    // rather than RIP-relative addressing: rcx points at the `mov` immediate
    // and the byte store rewrites it before execution reaches it.
    let code: &[u8] = &[
        0x48, 0xc7, 0xc1, 0x0b, 0x00, 0x40, 0x00, // mov rcx, CODE+11
        0xc6, 0x01, 0x42, // mov byte [rcx], 0x42 — rewrites the add immediate below
        0x04, 0x00, // add al, 0 — immediate becomes 0x42
        0x90, // nop
    ];
    compare(code, MemoryPermissions::READ_WRITE_EXECUTE, 256);
}

#[test]
fn loop_rewrite_flips_the_backedge_into_an_exit() {
    // Byte layout, all in one writable page:
    //   0-1   xor edx, edx
    //   2-8   mov rcx, CODE+18      ; the jb displacement byte
    //   9-10  inc edx
    //   11-13 mov byte [rcx], 0     ; rewrite jb displacement: -10 becomes 0
    //   14-16 cmp edx, 5
    //   17-18 jb 9                  ; rip after is 19, so displacement 0
    //                               ; targets the halt at 19 instead of 9
    // The store executes before the first jb, so the loop never repeats:
    // exactly one iteration, then halt. Both engines must agree on the exit,
    // the retirement count and all state.
    let code: &[u8] = &[
        0x31, 0xd2, // xor edx, edx
        0x48, 0xc7, 0xc1, 0x12, 0x00, 0x40, 0x00, // mov rcx, CODE+18
        0xff, 0xc2, // inc edx
        0xc6, 0x01, 0x00, // mov byte [rcx], 0
        0x83, 0xfa, 0x05, // cmp edx, 5
        0x71, 0xf6, // jb -10 (rewritten to +0 before it first executes)
    ];
    compare(code, MemoryPermissions::READ_WRITE_EXECUTE, 64);
}

#[test]
fn hot_loop_under_constant_rewrite_pressure() {
    // Same skeleton, but the store rewrites the jb displacement byte with
    // its ORIGINAL value every iteration: memory contents never change yet
    // every iteration bumps the mutation epoch, so the chain guards of the
    // single-instruction blocks break constantly and the dispatcher
    // revalidates the loop under maximal invalidation pressure. The loop
    // runs exactly five iterations and must retire identically.
    let code: &[u8] = &[
        0x31, 0xd2, // xor edx, edx
        0x48, 0xc7, 0xc1, 0x12, 0x00, 0x40, 0x00, // mov rcx, CODE+18
        0xff, 0xc2, // inc edx
        0xc6, 0x01, 0xf6, // mov byte [rcx], 0xf6 — the value already there
        0x83, 0xfa, 0x05, // cmp edx, 5
        0x71, 0xf6, // jb -10
    ];
    compare(code, MemoryPermissions::READ_WRITE_EXECUTE, 256);
}

/// A block whose first instructions lie in a read-execute page but whose
/// terminator lands in the following writable page: the mixed-permission
/// shape real images produce at page boundaries. The terminator must be
/// excluded from the block even though the terminator rule would otherwise
/// close it — otherwise the mid-block store executes stale jump bytes.
#[test]
fn terminator_in_writable_memory_is_not_closed_over() {
    const RX_PAGE: u64 = 0x40_0000;
    const RWX_PAGE: u64 = RX_PAGE + 0x1000;
    // RX page, ending exactly at the boundary:
    //   mov rcx, RWX_PAGE+1   (7 bytes)
    //   mov byte [rcx], 0     (3 bytes — rewrites the jmp displacement)
    // then padding up to the boundary.
    // RWX page: eb fe (jmp -2, a spin) ; f4 (hlt) at +2.
    let mut rx_code: Vec<u8> = std::iter::repeat(0x90).take(0x1000 - 10).collect();
    rx_code.extend_from_slice(&[
        0x48, 0xc7, 0xc1, 0x01, 0x10, 0x40, 0x00, // mov rcx, RWX_PAGE+1
        0xc6, 0x01, 0x00, // mov byte [rcx], 0
    ]);
    let entry = RX_PAGE + 0x1000 - 10;
    let mut memory = GuestMemory::new();
    memory
        .map_region_with_data(RX_PAGE, 0x1000, MemoryPermissions::READ_EXECUTE, &rx_code)
        .unwrap();
    memory
        .map_region_with_data(
            RWX_PAGE,
            0x1000,
            MemoryPermissions::READ_WRITE_EXECUTE,
            &[0xeb, 0xfe, 0xf4],
        )
        .unwrap();
    let data: Vec<u8> = (0..PAGE)
        .map(|i| (i as u8).wrapping_mul(37) ^ 0x5a)
        .collect();
    memory
        .map_region_with_data(DATA, PAGE, MemoryPermissions::READ_WRITE, &data)
        .unwrap();
    let build_cpu = || {
        let mut cpu = CpuState::new(entry, STACK);
        cpu.gpr[0] = DATA + 0x40;
        cpu
    };
    // Interpreter: the store rewrites the spin into jmp +0, which falls into
    // the halt — four instructions total and a clean exit.
    let mut mem_i = GuestMemory::new();
    mem_i
        .map_region_with_data(RX_PAGE, 0x1000, MemoryPermissions::READ_EXECUTE, &rx_code)
        .unwrap();
    mem_i
        .map_region_with_data(
            RWX_PAGE,
            0x1000,
            MemoryPermissions::READ_WRITE_EXECUTE,
            &[0xeb, 0xfe, 0xf4],
        )
        .unwrap();
    mem_i
        .map_region_with_data(DATA, PAGE, MemoryPermissions::READ_WRITE, &data)
        .unwrap();
    let interpreter = Interpreter::new(build_cpu(), &mut mem_i, 64).run();
    assert_eq!(
        interpreter.exit_reason,
        ExitReason::Halt,
        "interpreter must observe the rewrite"
    );

    let mut engine = DbtEngine::new(1 << 20).unwrap();
    let mut cpu_d = build_cpu();
    let result = engine.run(&mut cpu_d, &mut memory, 64);
    assert_eq!(result.exit_reason, interpreter.exit_reason, "exit");
    assert_eq!(
        result.instructions_executed, interpreter.instructions_executed,
        "retired"
    );
    assert_eq!(result.final_state, interpreter.final_state, "state");
}
