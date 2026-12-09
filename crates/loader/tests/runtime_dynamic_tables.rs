// SPDX-License-Identifier: GPL-3.0-or-later

//! Typed runtime-service coverage for dynamic x64 unwind tables.

mod support;

use support::*;
use xenora_loader::cpu::{ExitReason, Register};

const KERNEL32: &str = "kernel32.dll";
const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "RtlAddGrowableFunctionTable"),
    (KERNEL32, "RtlGrowFunctionTable"),
    (KERNEL32, "RtlDeleteGrowableFunctionTable"),
    (KERNEL32, "RtlLookupFunctionEntry"),
    (KERNEL32, "RtlRestoreContext"),
    (KERNEL32, "RaiseFailFastException"),
];

const OUT: u64 = SCRATCH + 0x80;
const BASE: u64 = SCRATCH + 0x100;
const TABLE: u64 = SCRATCH + 0x800;
const BASE_OUT: u64 = SCRATCH + 0x88;
const STATUS_INVALID_PARAMETER: u64 = 0xC000_000D;

fn write_entry(guest: &mut Guest, index: u64, begin: u32, end: u32) {
    let entry = TABLE + index * 12;
    guest.memory.write_u32(entry, begin).unwrap();
    guest.memory.write_u32(entry + 4, end).unwrap();
    guest.memory.write_u32(entry + 8, 0x10).unwrap();
}

fn lookup(guest: &mut Guest, pc: u64) -> u64 {
    guest.memory.write_u64(BASE_OUT, 0).unwrap();
    guest.call("RtlLookupFunctionEntry", &[pc, BASE_OUT])
}

#[test]
fn growable_table_services_validate_growth_and_deletion() {
    let mut guest = Guest::new(IMPORTS, &[]);
    write_entry(&mut guest, 0, 0x20, 0x40);
    write_entry(&mut guest, 1, 0x60, 0x70);

    assert_eq!(
        guest.call(
            "RtlAddGrowableFunctionTable",
            &[OUT, TABLE, 1, 2, BASE, BASE + 0x100],
        ),
        0
    );
    let handle = guest.u64_at(OUT);
    assert_ne!(handle, 0);
    assert_eq!(lookup(&mut guest, BASE + 0x65), 0);

    guest.call("RtlGrowFunctionTable", &[handle, 2]);
    assert_eq!(lookup(&mut guest, BASE + 0x65), TABLE + 12);
    assert_eq!(guest.u64_at(BASE_OUT), BASE);

    guest.call("RtlDeleteGrowableFunctionTable", &[handle]);
    assert_eq!(lookup(&mut guest, BASE + 0x65), 0);
    assert_eq!(
        guest.call(
            "RtlAddGrowableFunctionTable",
            &[OUT, TABLE, 3, 2, BASE, BASE + 0x100],
        ),
        STATUS_INVALID_PARAMETER
    );
}

#[test]
fn restore_context_service_replaces_the_live_cpu_context() {
    const CONTEXT: u64 = SCRATCH + 0x100;
    const MARK: u64 = SCRATCH + 0x20;
    let mut code = vec![0x48, 0xB8];
    code.extend_from_slice(&MARK.to_le_bytes());
    code.extend_from_slice(&[0xC6, 0x00, 0x5A, 0xF4]);
    let mut guest = Guest::new(IMPORTS, &[code]);
    guest.memory.write_bytes(CONTEXT, &[0; 0x4D0]).unwrap();
    guest.memory.write_u32(CONTEXT + 0x30, 0x0010_000B).unwrap();
    guest.memory.write_u32(CONTEXT + 0x44, 2).unwrap();
    let nonvolatile = [
        Register::Rbx as usize,
        Register::Rbp as usize,
        Register::Rdi as usize,
        Register::Rsi as usize,
        Register::R12 as usize,
        Register::R13 as usize,
        Register::R14 as usize,
        Register::R15 as usize,
    ];
    for (index, register) in nonvolatile.into_iter().enumerate() {
        guest
            .memory
            .write_u64(
                CONTEXT + 0x78 + 8 * register as u64,
                0x5EED_0000 + index as u64,
            )
            .unwrap();
    }
    guest.memory.write_u64(CONTEXT + 0x98, STACK_TOP).unwrap();
    guest.memory.write_u64(CONTEXT + 0xF8, routine(0)).unwrap();

    let (_, exit) = guest.run("RtlRestoreContext", &[CONTEXT, 0]);

    assert_eq!(exit, ExitReason::Halt);
    assert_eq!(guest.memory.read_u8(MARK), Ok(0x5A));
}

#[test]
fn restore_context_merges_the_longjmp_nonvolatile_state() {
    const CONTEXT: u64 = SCRATCH + 0x100;
    const EXCEPTION: u64 = SCRATCH + 0x700;
    const JUMP: u64 = SCRATCH + 0x780;
    const MARK: u64 = SCRATCH + 0x20;
    let mut code = vec![0x49, 0xBA];
    code.extend_from_slice(&MARK.to_le_bytes());
    // mov byte ptr [r10], al; hlt. RAX is not jump-buffer state: the context's
    // value is the longjmp return value and must survive the merge.
    code.extend_from_slice(&[0x41, 0x88, 0x02, 0xF4]);
    let mut guest = Guest::new(IMPORTS, &[code]);
    guest.memory.write_bytes(CONTEXT, &[0; 0x4D0]).unwrap();
    guest.memory.write_u32(CONTEXT + 0x30, 0x0010_000B).unwrap();
    guest.memory.write_u32(CONTEXT + 0x44, 2).unwrap();
    guest.memory.write_u64(CONTEXT + 0x78, 0x77).unwrap();
    guest.memory.write_u64(CONTEXT + 0x98, 0xDEAD).unwrap();
    guest.memory.write_u64(CONTEXT + 0xF8, 0xDEAD).unwrap();

    let seed = |index: u64| 0x5EED_0000 + index;
    for (offset, value) in [
        (0x08, seed(0)),   // RBX
        (0x10, STACK_TOP), // RSP
        (0x18, seed(1)),   // RBP
        (0x20, seed(3)),   // RSI
        (0x28, seed(2)),   // RDI
        (0x30, seed(4)),   // R12
        (0x38, seed(5)),   // R13
        (0x40, seed(6)),   // R14
        (0x48, seed(7)),   // R15
        (0x50, routine(0)),
    ] {
        guest.memory.write_u64(JUMP + offset, value).unwrap();
    }
    guest.memory.write_u32(EXCEPTION, 0x8000_0026).unwrap();
    guest.memory.write_u32(EXCEPTION + 0x18, 1).unwrap();
    guest.memory.write_u64(EXCEPTION + 0x20, JUMP).unwrap();

    let (_, exit) = guest.run("RtlRestoreContext", &[CONTEXT, EXCEPTION]);

    assert_eq!(exit, ExitReason::Halt);
    assert_eq!(guest.memory.read_u8(MARK), Ok(0x77));
}

#[test]
fn fail_fast_exception_exits_with_the_record_code() {
    const EXCEPTION: u64 = SCRATCH + 0x700;
    let mut guest = Guest::new(IMPORTS, &[]);
    guest.memory.write_bytes(EXCEPTION, &[0; 0x98]).unwrap();
    guest.memory.write_u32(EXCEPTION, 0xC000_1234).unwrap();
    let (_, exit) = guest.run("RaiseFailFastException", &[EXCEPTION, 0, 0]);
    assert_eq!(exit, ExitReason::ProcessExit(0xC000_1234));

    let mut guest = Guest::new(IMPORTS, &[]);
    let (_, exit) = guest.run("RaiseFailFastException", &[0, 0, 0]);
    assert_eq!(exit, ExitReason::ProcessExit(0xC000_0602));
}
