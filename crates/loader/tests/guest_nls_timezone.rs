// SPDX-License-Identifier: GPL-3.0-or-later

//! The original NLS and timezone guest witness in the ARM64 DBT at quanta 1
//! and 64 and in the interpreter.
//!
//! `fixtures/pe/nls-timezone/build.sh` builds the freestanding guest with the
//! native ARM64 Clang and LLD. The guest checks the documented timezone,
//! formatting, collation, geolocation, code-page, callback and normalization
//! contracts from inside the guest, exiting with the failing line's number.

use std::sync::Arc;

use xenora_loader::ExitReason;
use xenora_loader::imports::ImportRegistry;
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};

const IMAGE: &[u8] = include_bytes!("../../../fixtures/pe/nls-timezone/nls-timezone.exe");
const BUDGET: usize = 8_000_000;

fn state() -> (Arc<ServicesState>, ImportRegistry) {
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

fn run_scheduled(quantum: usize) {
    let (state, registry) = state();
    let result = run_synthetic_startup_scheduled(
        IMAGE,
        layout(),
        registry,
        Arc::clone(&state),
        BUDGET,
        quantum,
        |_| {},
    )
    .unwrap_or_else(|error| panic!("nls-timezone quantum {quantum}: {error}"));
    assert_eq!(
        result.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "quantum {quantum}: {:?} {}",
        result.execution,
        String::from_utf8_lossy(&state.standard_error())
    );
}

#[test]
fn the_guest_imports_the_documented_nls_surface() {
    let report = probe_pe_bytes(IMAGE, &ProbeConfig::default()).expect("inspect the witness");
    assert_eq!(report.import_error, None);
    for (dll, symbol) in [
        ("kernel32.dll", "GetTimeZoneInformation"),
        ("kernel32.dll", "SetDynamicTimeZoneInformation"),
        ("kernel32.dll", "GetTimeZoneInformationForYear"),
        ("kernel32.dll", "SystemTimeToTzSpecificLocalTime"),
        ("kernel32.dll", "TzSpecificLocalTimeToSystemTime"),
        ("kernel32.dll", "FileTimeToLocalFileTime"),
        ("kernel32.dll", "GetDateFormatA"),
        ("kernel32.dll", "GetDateFormatW"),
        ("kernel32.dll", "GetDateFormatEx"),
        ("kernel32.dll", "GetTimeFormatEx"),
        ("kernel32.dll", "GetDurationFormatEx"),
        ("kernel32.dll", "GetNumberFormatW"),
        ("kernel32.dll", "GetCurrencyFormatW"),
        ("kernel32.dll", "GetLocaleInfoEx"),
        ("kernel32.dll", "GetCPInfoExW"),
        ("kernel32.dll", "GetGeoInfoW"),
        ("kernel32.dll", "EnumSystemLocalesEx"),
        ("kernel32.dll", "EnumDateFormatsExEx"),
        ("kernel32.dll", "CompareStringEx"),
        ("kernel32.dll", "FindNLSStringEx"),
        ("kernel32.dll", "LCMapStringEx"),
        ("kernel32.dll", "FoldStringW"),
        ("normaliz.dll", "NormalizeString"),
        ("normaliz.dll", "IdnToAscii"),
        ("normaliz.dll", "IdnToUnicode"),
    ] {
        assert!(
            report
                .imports
                .iter()
                .any(|entry| entry.dll == dll && entry.symbol == symbol),
            "missing import {dll}!{symbol}"
        );
    }
}

#[test]
fn nls_and_timezone_agree_in_the_dbt_quantum_one() {
    run_scheduled(1);
}

#[test]
fn nls_and_timezone_agree_in_the_dbt_quantum_sixty_four() {
    run_scheduled(64);
}

#[test]
fn nls_and_timezone_agree_in_the_interpreter() {
    let (state, registry) = state();
    let result = run_synthetic_startup_interpreted_scheduled(
        IMAGE,
        layout(),
        registry,
        Arc::clone(&state),
        BUDGET,
        64,
        |_| {},
    )
    .unwrap_or_else(|error| panic!("nls-timezone interpreter: {error}"));
    assert_eq!(
        result.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "{}",
        String::from_utf8_lossy(&state.standard_error())
    );
}
