//! Integration checks for guest token handles, membership and access decisions.
//!
//! ABI references: Microsoft Learn securitybaseapi.h, AccessCheck,
//! MapGenericMask, DuplicateToken, GetTokenInformation and CheckTokenMembership.

use std::sync::Arc;

use xenora_loader::cpu::CpuState;
use xenora_loader::imports::{ImportRegistry, Win64Args};
use xenora_loader::memory::{GuestMemory, MemoryPermissions};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};

const MODULE: &str = "advapi32.dll";
const TOKEN_QUERY: u64 = 8;
const TOKEN_DUPLICATE: u64 = 2;
const TOKEN_ADJUST_DEFAULT: u64 = 128;
const MACHINE_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 0xE8, 0x03, 0, 0];
const ERROR_INVALID_HANDLE: u64 = 6;
const ERROR_INVALID_PARAMETER: u64 = 87;
const ERROR_ACCESS_DENIED: u64 = 5;
const OUT: u64 = 0x2100;
const SID_A: u64 = 0x2200;
const MAPPING: u64 = 0x2300;
const PRIV_LEN: u64 = 0x2400;
const GRANTED: u64 = 0x2500;
const STATUS_OUT: u64 = 0x2600;
const DESCRIPTOR: u64 = 0x2700;
const DESIRED: u64 = 0x2800;
const PRIV_SET: u64 = 0x2900;

struct Harness {
    registry: ImportRegistry,
    cpu: CpuState,
    memory: GuestMemory,
}

fn harness() -> Harness {
    let mut registry = ImportRegistry::new();
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    register_standard_services(&mut registry, state);
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 0x8000, MemoryPermissions::READ_WRITE)
        .unwrap();
    memory.write_bytes(SID_A, &MACHINE_SID).unwrap();
    // A generic mapping: read 1, write 2, execute 4, all 7.
    for (index, value) in [1u32, 2, 4, 7].iter().enumerate() {
        memory
            .write_u32(MAPPING + (index as u64) * 4, *value)
            .unwrap();
    }
    memory.write_u32(PRIV_LEN, 16).unwrap();
    // MS-DTYP self-relative descriptor: owner SY, group BU, DACL with
    // deny bit 0x10 and allow bits 0x0f, both for Everyone.
    let descriptor = [
        1, 0, 4, 128, 20, 0, 0, 0, 32, 0, 0, 0, 0, 0, 0, 0, 48, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 5,
        18, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 2, 0, 0, 2, 0, 48, 0, 2, 0, 0, 0,
        1, 0, 20, 0, 0x10, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 20, 0, 0x0f, 0, 0, 0,
        1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0,
    ];
    memory.write_bytes(DESCRIPTOR, &descriptor).unwrap();
    Harness {
        registry,
        cpu: CpuState::new(0x1000, 0x8000),
        memory,
    }
}

fn invoke(harness: &mut Harness, symbol: &str, args: [u64; 4], stack: [u64; 4]) -> u64 {
    let desc = harness
        .registry
        .binding(MODULE, symbol)
        .unwrap_or_else(|| panic!("{symbol} not registered"));
    let win64 = Win64Args {
        rcx: args[0],
        rdx: args[1],
        r8: args[2],
        r9: args[3],
        rsp: 0x8000,
    };
    for (index, value) in stack.iter().enumerate() {
        harness
            .memory
            .write_u64(0x8000 + 0x28 + (index as u64) * 8, *value)
            .unwrap();
    }
    (desc.handler)(&win64, &mut harness.cpu, &mut harness.memory)
        .unwrap_or_else(|reason| panic!("{symbol} failed: {reason:?}"))
}

fn open_primary(harness: &mut Harness, rights: u64) -> u64 {
    assert_eq!(
        invoke(
            harness,
            "OpenProcessToken",
            [u64::MAX, rights, OUT, 0],
            [0; 4]
        ),
        1
    );
    let token = harness.memory.read_u64(OUT).unwrap();
    assert_ne!(token, 0);
    token
}

fn duplicate(harness: &mut Harness, primary: u64) -> u64 {
    assert_eq!(
        invoke(harness, "DuplicateToken", [primary, 2, OUT, 0], [0; 4]),
        1
    );
    let token = harness.memory.read_u64(OUT).unwrap();
    assert_ne!(token, 0);
    assert_ne!(token, primary);
    token
}

fn close(harness: &mut Harness, token: u64) -> u64 {
    let desc = harness
        .registry
        .binding("kernel32.dll", "CloseHandle")
        .unwrap();
    let args = Win64Args {
        rcx: token,
        rdx: 0,
        r8: 0,
        r9: 0,
        rsp: 0x8000,
    };
    (desc.handler)(&args, &mut harness.cpu, &mut harness.memory).unwrap()
}

fn mapped_mask(harness: &mut Harness, mask: u32) -> u64 {
    harness.memory.write_u32(DESIRED, mask).unwrap();
    let _ = invoke(harness, "MapGenericMask", [DESIRED, MAPPING, 0, 0], [0; 4]);
    u64::from(harness.memory.read_u32(DESIRED).unwrap())
}

fn last_error(harness: &mut Harness) -> u64 {
    let desc = harness
        .registry
        .binding("kernel32.dll", "GetLastError")
        .unwrap();
    let win64 = Win64Args {
        rcx: 0,
        rdx: 0,
        r8: 0,
        r9: 0,
        rsp: 0x8000,
    };
    (desc.handler)(&win64, &mut harness.cpu, &mut harness.memory).unwrap()
}

#[test]
fn duplicate_and_membership_use_distinct_live_handles() {
    let mut harness = harness();

    // Duplicating a foreign token is an invalid handle.
    assert_eq!(
        invoke(&mut harness, "DuplicateToken", [0xDEAD, 0, OUT, 0], [0; 4]),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_HANDLE);

    let primary = open_primary(&mut harness, TOKEN_QUERY | TOKEN_DUPLICATE);
    let token = duplicate(&mut harness, primary);
    assert_eq!(close(&mut harness, primary), 1);

    // The machine user's own SID is a member of the machine token.
    assert_eq!(
        invoke(
            &mut harness,
            "CheckTokenMembership",
            [token, SID_A, OUT, 0],
            [0; 4]
        ),
        1
    );
    assert_eq!(harness.memory.read_u32(OUT).unwrap(), 1);

    // A null token means the thread's token, which is the same one.
    assert_eq!(
        invoke(
            &mut harness,
            "CheckTokenMembership",
            [0, SID_A, OUT, 0],
            [0; 4]
        ),
        1
    );
    assert_eq!(harness.memory.read_u32(OUT).unwrap(), 1);

    // A foreign token is an invalid handle; a null SID a parameter failure.
    assert_eq!(
        invoke(
            &mut harness,
            "CheckTokenMembership",
            [0xDEAD, SID_A, OUT, 0],
            [0; 4]
        ),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_HANDLE);
    assert_eq!(
        invoke(&mut harness, "CheckTokenMembership", [0, 0, OUT, 0], [0; 4]),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_PARAMETER);
    assert_eq!(close(&mut harness, token), 1);
    assert_eq!(close(&mut harness, token), 0);
    assert_eq!(last_error(&mut harness), ERROR_INVALID_HANDLE);
}

#[test]
fn equal_sid_compares_byte_for_byte() {
    let mut harness = harness();

    // The machine SID equals itself.
    assert_eq!(
        invoke(&mut harness, "EqualSid", [SID_A, SID_A, 0, 0], [0; 4]),
        1
    );

    // A differing valid SID does not. A null SID is also rejected.
    let sid_b = SID_A + 16;
    harness.memory.write_bytes(sid_b, &MACHINE_SID).unwrap();
    harness.memory.write_u8(sid_b + 8, 0xE9).unwrap();
    assert_eq!(
        invoke(&mut harness, "EqualSid", [SID_A, sid_b, 0, 0], [0; 4]),
        0
    );
    assert_eq!(
        invoke(&mut harness, "EqualSid", [SID_A, 0, 0, 0], [0; 4]),
        0
    );
}

#[test]
fn access_check_grants_through_the_generic_mapping() {
    let mut harness = harness();

    // A foreign token is an invalid handle.
    assert_eq!(
        invoke(
            &mut harness,
            "AccessCheck",
            [DESCRIPTOR, 0xDEAD, 1, MAPPING],
            [PRIV_SET, PRIV_LEN, GRANTED, STATUS_OUT]
        ),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_HANDLE);

    let primary = open_primary(&mut harness, TOKEN_QUERY | TOKEN_DUPLICATE);
    let token = duplicate(&mut harness, primary);
    // Map GENERIC_READ before AccessCheck; the Everyone ACE grants bit 1.
    let desired = mapped_mask(&mut harness, 0x8000_0001);
    assert_eq!(desired, 1);
    assert_eq!(
        invoke(
            &mut harness,
            "AccessCheck",
            [DESCRIPTOR, token, desired, MAPPING],
            [PRIV_SET, PRIV_LEN, GRANTED, STATUS_OUT]
        ),
        1
    );
    // granted = (desired & !0xF0000000) | generic_read = 1 | 1 = 1
    assert_eq!(harness.memory.read_u32(GRANTED).unwrap(), 1);
    assert_eq!(harness.memory.read_u32(STATUS_OUT).unwrap(), 1);

    // GENERIC_WRITE | GENERIC_EXECUTE maps to 2 | 4 = 6, plus specific bits.
    let desired = mapped_mask(&mut harness, 0x6000_0008);
    assert_eq!(desired, 14);
    assert_eq!(
        invoke(
            &mut harness,
            "AccessCheck",
            [DESCRIPTOR, token, desired, MAPPING],
            [PRIV_SET, PRIV_LEN, GRANTED, STATUS_OUT]
        ),
        1
    );
    assert_eq!(harness.memory.read_u32(GRANTED).unwrap(), 8 | 2 | 4);
    assert_eq!(harness.memory.read_u32(STATUS_OUT).unwrap(), 1);

    // Explicit deny overrides the otherwise granted specific mask.
    assert_eq!(
        invoke(
            &mut harness,
            "AccessCheck",
            [DESCRIPTOR, token, 0x11, MAPPING],
            [PRIV_SET, PRIV_LEN, GRANTED, STATUS_OUT]
        ),
        1
    );
    assert_eq!(harness.memory.read_u32(GRANTED).unwrap(), 0);
    assert_eq!(harness.memory.read_u32(STATUS_OUT).unwrap(), 0);
    assert_eq!(close(&mut harness, token), 1);
    assert_eq!(close(&mut harness, primary), 1);
}

#[test]
fn set_token_information_enforces_handle_rights_and_mutates_default_dacl() {
    let mut harness = harness();

    // A foreign token is an invalid handle even for the refusal.
    assert_eq!(
        invoke(
            &mut harness,
            "SetTokenInformation",
            [0xDEAD, 0, 0, 0],
            [0; 4]
        ),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_HANDLE);

    let read_only = open_primary(&mut harness, TOKEN_QUERY);
    harness.memory.write_u64(SID_A + 16, 0).unwrap();
    assert_eq!(
        invoke(
            &mut harness,
            "SetTokenInformation",
            [read_only, 6, SID_A + 16, 8],
            [0; 4]
        ),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_ACCESS_DENIED);

    let token = open_primary(&mut harness, TOKEN_QUERY | TOKEN_ADJUST_DEFAULT);
    // A TOKEN_DEFAULT_DACL containing a null pointer clears the default DACL.
    assert_eq!(
        invoke(
            &mut harness,
            "SetTokenInformation",
            [token, 6, SID_A + 16, 8],
            [0; 4]
        ),
        1
    );
    let result = 0x3000;
    assert_eq!(
        invoke(
            &mut harness,
            "GetTokenInformation",
            [token, 6, result, 8],
            [PRIV_LEN, 0, 0, 0]
        ),
        1
    );
    assert_eq!(harness.memory.read_u64(result).unwrap(), 0);
    assert_eq!(harness.memory.read_u32(PRIV_LEN).unwrap(), 8);
    assert_eq!(close(&mut harness, read_only), 1);
    assert_eq!(close(&mut harness, token), 1);
}
