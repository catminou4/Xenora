// SPDX-License-Identifier: GPL-3.0-or-later

//! The `propsys.dll` surface driven by a guest PE, under the interpreter and
//! under the ARM64 translator.
//!
//! The program is `fixtures/pe/propsys/entry.c`, an original freestanding
//! x86-64 image. It parses and formats `PROPERTYKEY` text, fills an in-memory
//! property store through `IPropertyStore`, reaches the other three
//! interfaces through `QueryInterface`, exports the store with
//! `IPersistSerializedPropStorage::GetPropertyStorage`, loads the buffer into
//! a second store, damages the buffer to check the refusals, and exercises the
//! `PROPVARIANT` and `VARIANT` helpers. Its exit code is the line of the first
//! check that failed, or zero.
//!
//! This shows that the same guest bytes get the same answers from both
//! engines and from the services. Every expected value in the program is a
//! literal worked out from public headers and `[MS-PROPSTORE]`; none is
//! compared with a Windows installation or with Xbox hardware.

use std::sync::Arc;
use xenora_loader::cpu::{CpuState, ExitReason, Interpreter};
use xenora_loader::imports::{ENTRY_RETURN, ImportRegistry, RETURN_SENTINEL_PAGE};
use xenora_loader::memory::MemoryPermissions;
use xenora_loader::pe::ParsedPe;
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup, run_synthetic_startup_scheduled,
};

const PE: &[u8] = include_bytes!("../../../fixtures/pe/propsys/propsys.exe");

fn services() -> (Arc<ServicesState>, ImportRegistry) {
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));
    (state, registry)
}

fn layout() -> StartupLayout {
    StartupLayout {
        image_base: 0x2_5000_0000,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    }
}

fn finish(reason: ExitReason) {
    let ExitReason::ProcessExit(line) = reason else {
        panic!("the propsys witness did not exit: {reason:?}");
    };
    assert_eq!(line, 0, "the check at entry.c line {line} failed");
}

fn run_translated() {
    probe_pe_bytes(PE, &ProbeConfig::default()).expect("the witness PE probes");
    let (_state, registry) = services();
    let run = run_synthetic_startup(PE, layout(), registry, 20_000_000).unwrap();
    assert!(
        run.dbt_metrics.instructions_executed > 0,
        "the translator must have run guest instructions"
    );
    finish(run.execution.exit_reason);
}

/// The scheduled DBT path with the given timeslice quantum.
fn run_translated_scheduled(quantum: usize) {
    probe_pe_bytes(PE, &ProbeConfig::default()).expect("the witness PE probes");
    let (state, registry) = services();
    let run = run_synthetic_startup_scheduled(
        PE,
        layout(),
        registry,
        Arc::clone(&state),
        20_000_000,
        quantum,
        |_| {},
    )
    .unwrap();
    assert!(
        run.dbt_metrics.instructions_executed > 0,
        "the translator must have run guest instructions"
    );
    finish(run.execution.exit_reason);
}

fn run_interpreted() {
    const STACK_TOP: u64 = 0x2_0001_0000;
    const STACK_SIZE: u64 = 0x1_0000;
    const TEB: u64 = 0x3_0001_0000;
    let (_state, mut registry) = services();
    let pe = ParsedPe::parse(PE).unwrap();
    let mut image = pe.load_into_memory(PE).unwrap();
    let entry = image.entry_point;
    let memory = &mut image.memory;
    memory
        .map_region(
            STACK_TOP - STACK_SIZE,
            STACK_SIZE as usize,
            MemoryPermissions::READ_WRITE,
        )
        .unwrap();
    memory
        .map_region(TEB, 0x2000, MemoryPermissions::READ_WRITE)
        .unwrap();
    memory.write_u64(TEB + 0x08, STACK_TOP).unwrap();
    memory
        .write_u64(TEB + 0x10, STACK_TOP - STACK_SIZE)
        .unwrap();
    memory.write_u64(TEB + 0x30, TEB).unwrap();
    registry
        .bind_imports(&pe, PE, pe.image_base, memory)
        .unwrap();
    memory
        .map_region(RETURN_SENTINEL_PAGE, 0x1000, MemoryPermissions::NO_ACCESS)
        .unwrap();
    memory.write_u64(STACK_TOP - 40, ENTRY_RETURN).unwrap();
    let mut cpu = CpuState::new(entry, STACK_TOP - 40);
    cpu.gs_base = TEB;
    let mut interpreter = Interpreter::new(cpu, memory, usize::MAX);
    let mut steps = 0u64;
    let reason = loop {
        steps += 1;
        assert!(steps < 20_000_000, "the guest did not exit");
        let rip = interpreter.cpu.rip;
        if registry.is_service_trampoline(rip) {
            if let Err(reason) = registry.dispatch(rip, &mut interpreter.cpu, interpreter.memory) {
                break reason;
            }
        } else {
            match interpreter.step() {
                Ok(None) => {}
                Ok(Some(reason)) | Err(reason) => break reason,
            }
        }
    };
    finish(reason);
}

#[test]
fn guest_propsys_interpreter() {
    run_interpreted();
}

#[test]
fn guest_propsys_arm64_dbt() {
    run_translated();
}

#[test]
fn guest_propsys_arm64_dbt_quantum1() {
    run_translated_scheduled(1);
}

#[test]
fn guest_propsys_arm64_dbt_quantum64() {
    run_translated_scheduled(64);
}
