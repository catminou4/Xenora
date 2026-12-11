// SPDX-License-Identifier: GPL-3.0-or-later

//! Original guest witness of asymmetric CNG, protected profile storage and PFX.

use std::sync::{Arc, Mutex};
use xenora_loader::ExitReason;
use xenora_loader::imports::{ImportRegistry, ServiceStatus};
use xenora_loader::services::{
    MockClock, NcryptProfile, ServicesState, register_standard_services,
};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};

const IMAGE: &[u8] = include_bytes!("../../../fixtures/pe/cng-ncrypt-pfx/cng_ncrypt_pfx.exe");
const BUDGET: usize = 8_000_000;
// 2026-01-01 UTC, inside the original fixture certificate validity interval.
const FILETIME: u64 = 134_116_992_000_000_000;

#[derive(Default)]
struct Witness {
    signature: Vec<u8>,
    old_handle: u64,
}

fn instance(
    stage: u64,
    profile: NcryptProfile,
    witness: Arc<Mutex<Witness>>,
) -> (Arc<ServicesState>, ImportRegistry) {
    let state = Arc::new(
        ServicesState::new(Arc::new(MockClock::new(FILETIME))).with_ncrypt_profile(profile),
    );
    let mut registry = ImportRegistry::new();
    register_standard_services(&mut registry, Arc::clone(&state));

    registry.register_with_status(
        "xenora_cng_fixture.dll",
        "FixtureStage",
        ServiceStatus::Partial,
        move |_, _, _| Ok(stage),
    );
    let save = Arc::clone(&witness);
    registry.register_with_status(
        "xenora_cng_fixture.dll",
        "FixtureSaveSignature",
        ServiceStatus::Partial,
        move |args, _, memory| {
            if args.rdx != 64 {
                return Ok(1);
            }
            let mut signature = vec![0; 64];
            memory
                .read_bytes(args.rcx, &mut signature)
                .map_err(ExitReason::MemoryFault)?;
            let mut save = save.lock().unwrap();
            save.signature = signature;
            save.old_handle = args.r8;
            Ok(0)
        },
    );
    let load = Arc::clone(&witness);
    registry.register_with_status(
        "xenora_cng_fixture.dll",
        "FixtureLoadSignature",
        ServiceStatus::Partial,
        move |args, _, memory| {
            let load = load.lock().unwrap();
            if load.signature.len() != 64 || args.rdx < 64 {
                return Ok(0);
            }
            memory
                .write_bytes(args.rcx, &load.signature)
                .map_err(ExitReason::MemoryFault)?;
            Ok(64)
        },
    );
    registry.register_with_status(
        "xenora_cng_fixture.dll",
        "FixtureOldHandle",
        ServiceStatus::Partial,
        move |_, _, _| Ok(witness.lock().unwrap().old_handle),
    );
    (state, registry)
}

fn layout() -> StartupLayout {
    StartupLayout {
        image_base: 0x2_6000_0000,
        stack_top: 0x2_1001_0000,
        tls_base: 0x3_1000_0000,
    }
}

fn run_both_startups(quantum: usize, interpreted: bool) {
    let profile = NcryptProfile::default();
    let witness = Arc::new(Mutex::new(Witness::default()));
    for stage in [1, 2] {
        let (state, registry) = instance(stage, profile.clone(), Arc::clone(&witness));
        let result = if interpreted {
            run_synthetic_startup_interpreted_scheduled(
                IMAGE,
                layout(),
                registry,
                state,
                BUDGET,
                quantum,
                |_| {},
            )
        } else {
            run_synthetic_startup_scheduled(
                IMAGE,
                layout(),
                registry,
                state,
                BUDGET,
                quantum,
                |_| {},
            )
        }
        .unwrap();
        assert_eq!(
            result.execution.exit_reason,
            ExitReason::ProcessExit(0),
            "guest stage {stage}, quantum {quantum}, interpreted {interpreted}"
        );
    }
}

#[test]
fn guest_cng_ncrypt_pfx_dbt_quantum_one() {
    run_both_startups(1, false);
}

#[test]
fn guest_cng_ncrypt_pfx_dbt_quantum_sixty_four() {
    run_both_startups(64, false);
}

#[test]
fn guest_cng_ncrypt_pfx_interpreter() {
    run_both_startups(64, true);
}
