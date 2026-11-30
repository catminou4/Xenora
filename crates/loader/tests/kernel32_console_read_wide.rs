//! Integration conformance for the wide console-input read.
//!
//! Reading console input would block forever on a machine with no keyboard,
//! and blocking the only executor deadlocks it: the wide read, exactly like
//! the narrow one the compiled guests cover, is honestly unsupported rather
//! than a silent hang. The test invokes the registered service handler
//! directly exactly as the generated integration harness does.

use std::sync::Arc;

use xenora_loader::cpu::CpuState;
use xenora_loader::imports::{ImportRegistry, Win64Args};
use xenora_loader::memory::{GuestMemory, MemoryPermissions};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};

const KERNEL32: &str = "kernel32.dll";
const ERROR_NOT_SUPPORTED: u64 = 50;

#[test]
fn the_wide_console_input_read_is_honestly_unsupported() {
    let mut registry = ImportRegistry::new();
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    register_standard_services(&mut registry, state);
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 0x8000, MemoryPermissions::READ_WRITE)
        .unwrap();
    let mut cpu = CpuState::new(0x1000, 0x8000);

    let read = registry
        .binding(KERNEL32, "ReadConsoleInputW")
        .expect("ReadConsoleInputW not registered");
    let args = Win64Args {
        rcx: 0x101,
        rdx: 0x2000,
        r8: 8,
        r9: 0x2100,
        rsp: 0x8000,
    };
    let answer = (read.handler)(&args, &mut cpu, &mut memory)
        .unwrap_or_else(|reason| panic!("ReadConsoleInputW failed: {reason:?}"));
    assert_eq!(answer, 0);

    let last_error = registry
        .binding(KERNEL32, "GetLastError")
        .expect("GetLastError not registered");
    let answer = (last_error.handler)(&args, &mut cpu, &mut memory)
        .unwrap_or_else(|reason| panic!("GetLastError failed: {reason:?}"));
    assert_eq!(answer, ERROR_NOT_SUPPORTED);
}
