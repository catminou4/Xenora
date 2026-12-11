//! Integration conformance for the SAFER level lifecycle.
//!
//! The level services have no compiled coverage; the internal unit test
//! validates them through the handwritten registry. This witness pins their
//! contracts exactly as the generated integration harness would invoke them:
//! the documented validation, the level lifecycle and a live guest token
//! handle returned by the synthetic SAFER model.

use std::sync::Arc;

use xenora_loader::cpu::CpuState;
use xenora_loader::imports::{ImportRegistry, Win64Args};
use xenora_loader::memory::{GuestMemory, MemoryPermissions};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};

const MODULE: &str = "advapi32.dll";
const ERROR_INVALID_HANDLE: u64 = 6;
const ERROR_INVALID_PARAMETER: u64 = 87;
const OUT: u64 = 0x2100;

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
    Harness {
        registry,
        cpu: CpuState::new(0x1000, 0x8000),
        memory,
    }
}

fn invoke(harness: &mut Harness, symbol: &str, args: [u64; 4], stack: u64) -> u64 {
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
    harness.memory.write_u64(0x8000 + 0x28, stack).unwrap();
    (desc.handler)(&win64, &mut harness.cpu, &mut harness.memory)
        .unwrap_or_else(|reason| panic!("{symbol} failed: {reason:?}"))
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
fn the_level_lifecycle_validates_and_computes_a_live_token() {
    let mut harness = harness();

    // Invalid scope, unknown level or a reserved parameter are invalid parameters.
    assert_eq!(
        invoke(&mut harness, "SaferCreateLevel", [3, 0x10000, 0, OUT], 0),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_PARAMETER);
    assert_eq!(
        invoke(&mut harness, "SaferCreateLevel", [2, 0x3000, 0, OUT], 0),
        0
    );
    assert_eq!(
        invoke(&mut harness, "SaferCreateLevel", [2, 0x10000, 0, OUT], 1),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_PARAMETER);

    // A valid creation answers one and writes a live level handle.
    assert_eq!(
        invoke(&mut harness, "SaferCreateLevel", [2, 0x10000, 0, OUT], 0),
        1
    );
    let level = harness.memory.read_u64(OUT).unwrap();
    assert_ne!(level, 0);

    // Computing from a foreign level handle is an invalid handle.
    assert_eq!(
        invoke(
            &mut harness,
            "SaferComputeTokenFromLevel",
            [level + 8, 0, OUT, 0],
            0
        ),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_HANDLE);

    // A valid level publishes a closable synthetic token.
    assert_eq!(
        invoke(
            &mut harness,
            "SaferComputeTokenFromLevel",
            [level, 0, OUT, 0],
            0
        ),
        1
    );
    let token = harness.memory.read_u64(OUT).unwrap();
    assert_ne!(token, 0);
    assert_eq!(
        invoke(
            &mut harness,
            "GetTokenInformation",
            [token, 1, 0x2200, 28],
            0x2300
        ),
        1
    );
    assert_eq!(harness.memory.read_u32(0x2300).unwrap(), 28);
    assert_eq!(harness.memory.read_u64(0x2200).unwrap(), 0x2210);
    let close = harness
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
    assert_eq!(
        (close.handler)(&args, &mut harness.cpu, &mut harness.memory).unwrap(),
        1
    );
    assert_eq!(
        (close.handler)(&args, &mut harness.cpu, &mut harness.memory).unwrap(),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_HANDLE);

    // Closing ends the handle: a second close is the documented invalid handle.
    assert_eq!(
        invoke(&mut harness, "SaferCloseLevel", [level, 0, 0, 0], 0),
        1
    );
    assert_eq!(
        invoke(&mut harness, "SaferCloseLevel", [level, 0, 0, 0], 0),
        0
    );
    assert_eq!(last_error(&mut harness), ERROR_INVALID_HANDLE);
}
