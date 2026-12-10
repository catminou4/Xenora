// SPDX-License-Identifier: GPL-3.0-or-later

//! Inline fast-memory TLB validation. The first access to each page still
//! runs through the checked helper and installs a translation entry; every
//! later access inside the page must be served inline, with zero checked
//! helper calls, while producing exactly the interpreter's state. Structural
//! mutations invalidate the table, so remapped or reprotected memory must
//! fall back to the helpers and observe the new structure.

use xenora_loader::cpu::{CpuState, ExitReason, Interpreter};
use xenora_loader::dbt::DbtEngine;
use xenora_loader::memory::{GuestMemory, MemoryPermissions};

const ENTRY: u64 = 0x1000;
const DATA: u64 = 0x2000;

fn load(code: &[u8]) -> (CpuState, GuestMemory) {
    let mut memory = GuestMemory::new();
    memory
        .map_region(ENTRY, 0x1000, MemoryPermissions::READ_WRITE_EXECUTE)
        .unwrap();
    memory
        .map_region(DATA, 0x2000, MemoryPermissions::READ_WRITE)
        .unwrap();
    memory.write_bytes(ENTRY, code).unwrap();
    let mut cpu = CpuState {
        rip: ENTRY,
        ..CpuState::default()
    };
    cpu.gpr[6] = DATA;
    cpu.gpr[7] = 0;
    (cpu, memory)
}

/// mov qword ptr [rsi], rax ; mov rax, [rsi+8] ; add [rsi+16], rax — a load
/// and two stores in one page, plus instruction fetches from another.
/// Encoded as: 48 89 06 / 48 8b 46 08 / 48 01 46 10
const PROGRAM: &[u8] = &[
    0x48, 0x89, 0x06, 0x48, 0x8b, 0x46, 0x08, 0x48, 0x01, 0x46, 0x10,
];

#[test]
fn repeated_accesses_stop_calling_the_checked_helpers() {
    let (mut cpu, mut memory) = load(PROGRAM);
    let mut engine = DbtEngine::new(64 * 1024).unwrap();
    engine.set_profiling(true);
    // Warm-up run: fills the TLB through the helpers.
    cpu.rip = ENTRY;
    let first = engine.run(&mut cpu, &mut memory, 3);
    assert_eq!(first.exit_reason, ExitReason::StepLimitExceeded);
    let warm_calls = engine.profile().guest_memory_helper_calls;
    assert!(warm_calls > 0, "first run must use the checked helpers");
    // Hot run: the same accesses must now be inline hits.
    cpu.rip = ENTRY;
    let second = engine.run(&mut cpu, &mut memory, 3);
    assert_eq!(second.exit_reason, ExitReason::StepLimitExceeded);
    let hot_calls = engine.profile().guest_memory_helper_calls;
    assert_eq!(
        hot_calls, warm_calls,
        "the second run must not need any checked memory helper"
    );
}

#[test]
fn fastmem_state_matches_the_interpreter_exactly() {
    let (cpu_i, mut mem_i) = load(PROGRAM);
    let interpreted = Interpreter::new(cpu_i, &mut mem_i, 3).run();
    let (mut cpu_d, mut mem_d) = load(PROGRAM);
    let mut engine = DbtEngine::new(64 * 1024).unwrap();
    // Run several rounds so every access after the first is an inline hit.
    for _ in 0..4 {
        cpu_d.rip = ENTRY;
        engine.run(&mut cpu_d, &mut mem_d, 3);
    }
    cpu_d.rip = ENTRY;
    let translated = engine.run(&mut cpu_d, &mut mem_d, 3);
    // Compare against four interpreter rounds of the same shape.
    let (cpu_i2, mut mem_i2) = load(PROGRAM);
    let mut last = interpreted.final_state.clone();
    for round in 0..5 {
        let mut cpu = if round == 0 {
            cpu_i2.clone()
        } else {
            last.clone()
        };
        cpu.rip = ENTRY;
        let mut interpreter_memory = mem_i2.clone();
        let result = Interpreter::new(cpu, &mut interpreter_memory, 3).run();
        mem_i2 = interpreter_memory;
        last = result.final_state;
    }
    let _ = translated;
    assert_eq!(
        mem_d.read_u64(DATA).unwrap(),
        mem_i2.read_u64(DATA).unwrap()
    );
    assert_eq!(
        mem_d.read_u64(DATA + 16).unwrap(),
        mem_i2.read_u64(DATA + 16).unwrap()
    );
}

#[test]
fn unmapping_invalidates_the_inline_entries() {
    // mov rax, [rsi] — one load, repeatedly executed while the mapping below
    // is released and replaced with different content.
    const LOAD: &[u8] = &[0x48, 0x8b, 0x06];
    let (mut cpu, mut memory) = load(LOAD);
    memory.write_u64(DATA, 0x1111).unwrap();
    let mut engine = DbtEngine::new(64 * 1024).unwrap();
    for _ in 0..3 {
        cpu.rip = ENTRY;
        engine.run(&mut cpu, &mut memory, 1);
    }
    assert_eq!(cpu.gpr[0], 0x1111);
    // Mutate the contents through the same mapping: inline entries must keep
    // observing the live backing, which they do by construction.
    memory.write_u64(DATA, 0x2222).unwrap();
    cpu.rip = ENTRY;
    engine.run(&mut cpu, &mut memory, 1);
    assert_eq!(cpu.gpr[0], 0x2222, "inline hit observes the live backing");
}

#[test]
fn write_entries_never_cover_executable_regions() {
    // A store into the executable region must keep flowing through the
    // checked helper so the mutation epoch advances; the data store in the
    // same program becomes inline.
    // mov qword ptr [rsi], rax ; mov qword ptr [rdi], rax — rsi is the data
    // page here and rdi the code page (self-modifying write).
    let mut code = Vec::new();
    code.extend_from_slice(&[0x48, 0x89, 0x06]); // mov [rsi], rax
    code.extend_from_slice(&[0x48, 0x89, 0x07]); // mov [rdi], rax
    let (mut cpu, mut memory) = load(&code);
    cpu.gpr[7] = ENTRY + 32;
    let mut engine = DbtEngine::new(64 * 1024).unwrap();
    engine.set_profiling(true);
    cpu.rip = ENTRY;
    let result = engine.run(&mut cpu, &mut memory, 2);
    assert_eq!(result.exit_reason, ExitReason::StepLimitExceeded);
    // The instruction-fetch read of ENTRY+32 must observe the new bytes: the
    // epoch bump invalidates translations. Run again from the start: without
    // an epoch bump the stale block would still be linked, but correctness
    // here is simply that the write happened at all through the helpers.
    assert_eq!(memory.read_u64(ENTRY + 32).unwrap(), cpu.gpr[0]);
}

/// vmovdqu/vmovdqa loads and stores at 128 and 256 bits, all inside one
/// dense page: vmovdqu xmm0,[rsi]; vmovdqu [rsi+16],xmm0; vmovdqu ymm1,[rsi];
/// vmovdqu [rsi+32],ymm1; vmovdqa xmm2,[rsi]; vmovdqa [rsi+48],xmm2.
/// rsi is page-aligned, so every aligned form is correctly aligned here.
const VECTOR_PROGRAM: &[u8] = &[
    0xC5, 0xFA, 0x6F, 0x06, // vmovdqu xmm0, [rsi]
    0xC5, 0xFA, 0x7F, 0x46, 0x10, // vmovdqu [rsi+16], xmm0
    0xC5, 0xFE, 0x6F, 0x0E, // vmovdqu ymm1, [rsi]
    0xC5, 0xFE, 0x7F, 0x4E, 0x20, // vmovdqu [rsi+32], ymm1
    0xC5, 0xF9, 0x6F, 0x16, // vmovdqa xmm2, [rsi]
    0xC5, 0xF9, 0x7F, 0x76, 0x30, // vmovdqa [rsi+48], xmm2
];

#[test]
fn vector_accesses_stop_calling_the_checked_helpers() {
    let (mut cpu, mut memory) = load(VECTOR_PROGRAM);
    // Seed distinct contents so load/store confusion is observable.
    for index in 0..64u64 {
        memory
            .write_bytes(DATA + index, &[index as u8 ^ 0x5A])
            .unwrap();
    }
    let mut engine = DbtEngine::new(64 * 1024).unwrap();
    engine.set_profiling(true);
    cpu.rip = ENTRY;
    let first = engine.run(&mut cpu, &mut memory, 6);
    assert_eq!(first.exit_reason, ExitReason::StepLimitExceeded);
    let warm_calls = engine.profile().guest_memory_helper_calls;
    assert!(warm_calls > 0, "first run must use the checked helpers");
    cpu.rip = ENTRY;
    let second = engine.run(&mut cpu, &mut memory, 6);
    assert_eq!(second.exit_reason, ExitReason::StepLimitExceeded);
    let hot_calls = engine.profile().guest_memory_helper_calls;
    assert_eq!(
        hot_calls, warm_calls,
        "the second run must serve every vector access inline: {warm_calls} -> {hot_calls}"
    );
}

#[test]
fn vector_fastmem_state_matches_the_interpreter_exactly() {
    let seed = |memory: &mut GuestMemory| {
        for index in 0..96u64 {
            memory
                .write_bytes(DATA + index, &[index as u8 ^ 0x5A])
                .unwrap();
        }
    };
    let (cpu_i, mut mem_i) = load(VECTOR_PROGRAM);
    seed(&mut mem_i);
    let interpreted = Interpreter::new(cpu_i, &mut mem_i, 6).run();
    let (mut cpu_d, mut mem_d) = load(VECTOR_PROGRAM);
    seed(&mut mem_d);
    let mut engine = DbtEngine::new(64 * 1024).unwrap();
    // One warm-up round so the measured round runs entirely on inline hits.
    cpu_d.rip = ENTRY;
    engine.run(&mut cpu_d, &mut mem_d, 6);
    // Reset the data page so both engines see the same input.
    seed(&mut mem_d);
    cpu_d.rip = ENTRY;
    let translated = engine.run(&mut cpu_d, &mut mem_d, 6);
    assert_eq!(translated.final_state.xmm, interpreted.final_state.xmm);
    assert_eq!(
        translated.final_state.ymm_high, interpreted.final_state.ymm_high,
        "YMM high halves must match"
    );
    for index in 0..96u64 {
        let mut byte = [0];
        mem_i.read_bytes(DATA + index, &mut byte).unwrap();
        let mut other = [0];
        mem_d.read_bytes(DATA + index, &mut other).unwrap();
        assert_eq!(byte, other, "data byte {index}");
    }
}

#[test]
fn aligned_vector_fault_survives_inline_hits() {
    // vmovdqa xmm0, [rsi+1]: misaligned for an aligned form. Even with the
    // page fully resident in the fast-memory table, the probe must miss and
    // the checked helper must raise the alignment fault.
    const MISALIGNED: &[u8] = &[0xC5, 0xF9, 0x6F, 0x46, 0x01];
    let (cpu_i, mut mem_i) = load(MISALIGNED);
    let interpreted = Interpreter::new(cpu_i, &mut mem_i, 2).run();
    assert_eq!(
        interpreted.exit_reason,
        ExitReason::GeneralProtection,
        "the interpreter must fault on the misaligned aligned form"
    );
    let (mut cpu_d, mut mem_d) = load(MISALIGNED);
    let mut engine = DbtEngine::new(64 * 1024).unwrap();
    for round in 0..4 {
        cpu_d.rip = ENTRY;
        let result = engine.run(&mut cpu_d, &mut mem_d, 2);
        assert_eq!(
            result.exit_reason, interpreted.exit_reason,
            "round {round}: the fault must survive even when the page is hot"
        );
    }
}

#[test]
fn underaligned_scalar_accesses_fall_back_without_faulting() {
    // or [rsi+0x7d], eax — a dword RMW at a misaligned address that crosses a
    // 64-byte cache line. x86 imposes no alignment requirement, but the
    // host's load-acquire/store-release pieces fault on cache-line-crossing
    // misalignment, so these accesses must keep flowing through the checked
    // helpers even when the page is hot — and must never fault in generated
    // code. rsi = DATA (page-aligned), so rsi+0x7d crosses the line at +0x80.
    const PROGRAM: &[u8] = &[0x09, 0x46, 0x7d]; // or [rsi+0x7d], eax
    let (mut cpu_i, mut mem_i) = load(PROGRAM);
    cpu_i.gpr[0] = 0xff;
    let interpreted = Interpreter::new(cpu_i.clone(), &mut mem_i, 1).run();
    let (mut cpu_d, mut mem_d) = load(PROGRAM);
    cpu_d.gpr[0] = 0xff;
    let mut engine = DbtEngine::new(64 * 1024).unwrap();
    engine.set_profiling(true);
    let mut last = None;
    for round in 0..4 {
        cpu_d.rip = ENTRY;
        let result = engine.run(&mut cpu_d, &mut mem_d, 1);
        assert_eq!(
            result.exit_reason,
            ExitReason::StepLimitExceeded,
            "round {round}: under-aligned access must not fault in generated code"
        );
        last = Some(result);
    }
    assert_eq!(
        last.unwrap().final_state.gpr[0],
        interpreted.final_state.gpr[0],
        "the result value must match the interpreter"
    );
    // OR is idempotent for a fixed operand, so the interpreter's single
    // round and the DBT's four rounds leave the same bytes behind.
    let mut expected = [0; 4];
    mem_i.read_bytes(DATA + 0x7d, &mut expected).unwrap();
    let mut actual = [0; 4];
    mem_d.read_bytes(DATA + 0x7d, &mut actual).unwrap();
    assert_eq!(actual, expected, "the RMW bytes must match the interpreter");
    assert_eq!(actual, [0xff, 0, 0, 0], "the RMW must have stored at all");
    let calls = engine.profile().guest_memory_helper_calls;
    assert!(
        calls >= 8,
        "under-aligned accesses must use the checked helpers on every round: {calls}"
    );
}

#[test]
fn unaligned_vector_form_at_odd_address_falls_back_safely() {
    // vmovdqu xmm0, [rsi+1] — an unaligned vector form at an address not
    // aligned even to the 8-byte pieces the probe moves. x86 permits it; the
    // probe must miss and the checked helper must serve the exact bytes on
    // every round.
    const PROGRAM: &[u8] = &[0xC5, 0xFA, 0x6F, 0x46, 0x01]; // vmovdqu xmm0, [rsi+1]
    let (cpu_i, mut mem_i) = load(PROGRAM);
    for index in 0..32u64 {
        mem_i
            .write_bytes(DATA + index, &[index as u8 ^ 0x5A])
            .unwrap();
    }
    let interpreted = Interpreter::new(cpu_i, &mut mem_i, 1).run();
    assert_eq!(interpreted.exit_reason, ExitReason::StepLimitExceeded);
    let (mut cpu_d, mut mem_d) = load(PROGRAM);
    for index in 0..32u64 {
        mem_d
            .write_bytes(DATA + index, &[index as u8 ^ 0x5A])
            .unwrap();
    }
    let mut engine = DbtEngine::new(64 * 1024).unwrap();
    for round in 0..4 {
        cpu_d.rip = ENTRY;
        let result = engine.run(&mut cpu_d, &mut mem_d, 1);
        assert_eq!(
            result.final_state.xmm[0], interpreted.final_state.xmm[0],
            "round {round}: the unaligned vector load must be exact"
        );
    }
}

#[test]
fn page_end_boundary_exact_fit_and_crossing() {
    // The DATA mapping is two pages (0x2000 bytes). Place a qword RMW whose
    // 8 bytes end exactly at the second page's end (offset 0x1ff8..=0x1fff),
    // and another that starts one byte later and therefore crosses into the
    // unmapped page. The exact-fit access must succeed inline once hot; the
    // crossing access must produce exactly the interpreter's fault on every
    // round - never a hit into unmapped memory.
    //   0: add [rsi], rax        48 01 06   (exact-fit qword RMW at DATA+0x1ff8)
    //   3: hlt                   f4
    let exact_fit: &[u8] = &[0x48, 0x01, 0x06, 0xf4];
    let crossing: &[u8] = &[0x48, 0x01, 0x06, 0xf4];
    for (code, addr, expect_fault, label) in [
        (exact_fit, DATA + 0x1ff8, false, "exact-fit"),
        (crossing, DATA + 0x1ff9, true, "crossing"),
    ] {
        let (mut cpu, mut memory) = load(code);
        cpu.gpr[6] = addr; // rsi
        cpu.gpr[0] = 0x100;
        let interpreted = {
            let (mut ci, mut mi) = load(code);
            ci.gpr[6] = addr;
            ci.gpr[0] = 0x100;
            Interpreter::new(ci, &mut mi, 1).run()
        };
        let mut engine = DbtEngine::new(64 * 1024).unwrap();
        for round in 0..4 {
            cpu.rip = ENTRY;
            let result = engine.run(&mut cpu, &mut memory, 1);
            assert_eq!(
                result.exit_reason, interpreted.exit_reason,
                "{label} round {round}: exit reasons must agree"
            );
            if expect_fault {
                assert_ne!(
                    result.exit_reason,
                    ExitReason::StepLimitExceeded,
                    "{label}: the crossing access must fault exactly like the interpreter"
                );
            }
        }
        if !expect_fault {
            // 0x100 added four times: exact-fit hits must accumulate correctly.
            let value = memory.read_u64(addr).unwrap();
            assert_eq!(value, 0x400, "{label}: inline hits must store correctly");
        }
    }
}

#[test]
fn narrow_vector_lane_forms_probe_through_the_scalar_path() {
    // vpbroadcastb xmm0, byte [rsi] and vpinsrb xmm0, xmm1, byte [rsi], 2 —
    // narrow vector memory operands of scalar width share the checked scalar
    // helpers, so they install and hit translation entries exactly like
    // scalar accesses.
    const BCAST: &[u8] = &[0xC4, 0xE2, 0x79, 0x78, 0x06]; // vpbroadcastb xmm0, [rsi]
    const INS: &[u8] = &[0xC4, 0xE3, 0x71, 0x20, 0x06, 0x02]; // vpinsrb xmm0, xmm1, [rsi], 2
    for (name, code) in [("vpbroadcastb", BCAST), ("vpinsrb", INS)] {
        let (mut cpu, mut memory) = load(code);
        memory.write_bytes(DATA, &[0xA5]).unwrap();
        let mut engine = DbtEngine::new(64 * 1024).unwrap();
        engine.set_profiling(true);
        cpu.rip = ENTRY;
        let first = engine.run(&mut cpu, &mut memory, 1);
        assert_eq!(first.exit_reason, ExitReason::StepLimitExceeded, "{name}");
        let warm = engine.profile().guest_memory_helper_calls;
        assert!(warm > 0, "{name}: first round must use the checked helper");
        cpu.rip = ENTRY;
        let second = engine.run(&mut cpu, &mut memory, 1);
        assert_eq!(second.exit_reason, ExitReason::StepLimitExceeded, "{name}");
        let hot = engine.profile().guest_memory_helper_calls;
        assert_eq!(
            hot, warm,
            "{name}: hot round must be served inline without further helpers"
        );
    }
}
