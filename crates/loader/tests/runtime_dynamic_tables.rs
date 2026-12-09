// SPDX-License-Identifier: GPL-3.0-or-later

//! Typed runtime-service coverage for dynamic x64 unwind tables.

mod support;

use support::*;

const KERNEL32: &str = "kernel32.dll";
const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "RtlAddGrowableFunctionTable"),
    (KERNEL32, "RtlGrowFunctionTable"),
    (KERNEL32, "RtlDeleteGrowableFunctionTable"),
    (KERNEL32, "RtlLookupFunctionEntry"),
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
