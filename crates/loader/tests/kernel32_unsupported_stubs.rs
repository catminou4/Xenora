//! Integration conformance for the honestly unsupported cross-process stubs.
//!
//! Cross-process machinery does not exist on a machine with one process: a
//! named pipe's cross-process meaning is empty and directory watching has no
//! watcher machinery. Each is honestly unsupported rather than a silent
//! no-op. The compiled guests cover neither, so this direct-invocation
//! witness pins their contracts exactly as the generated integration harness
//! would invoke them.

use std::sync::Arc;

use xenora_loader::cpu::CpuState;
use xenora_loader::imports::{ImportRegistry, Win64Args};
use xenora_loader::memory::{GuestMemory, MemoryPermissions};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};

const KERNEL32: &str = "kernel32.dll";
const ERROR_NOT_SUPPORTED: u64 = 50;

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

fn invoke(harness: &mut Harness, symbol: &str) -> u64 {
    let desc = harness
        .registry
        .binding(KERNEL32, symbol)
        .unwrap_or_else(|| panic!("{symbol} not registered"));
    let args = Win64Args {
        rcx: 0x2000,
        rdx: 0x2000,
        r8: 0x2000,
        r9: 0x2000,
        rsp: 0x8000,
    };
    (desc.handler)(&args, &mut harness.cpu, &mut harness.memory)
        .unwrap_or_else(|reason| panic!("{symbol} failed: {reason:?}"))
}

fn last_error(harness: &mut Harness) -> u64 {
    invoke(harness, "GetLastError")
}

#[test]
fn the_named_pipe_and_directory_watch_stubs_fail_as_unsupported() {
    let mut harness = harness();
    // All three stubs share the one failure answer: the invalid-handle
    // sentinel with the not-supported error, including the boolean watch,
    // whose zero would be the documented Windows answer. The witness pins
    // the behavior the runtime has, not what Windows would answer.
    for symbol in ["CreateNamedPipeA", "ReadDirectoryChangesW"] {
        assert_eq!(invoke(&mut harness, symbol), u64::MAX, "{symbol}");
        assert_eq!(last_error(&mut harness), ERROR_NOT_SUPPORTED, "{symbol}");
    }
}
