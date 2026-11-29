// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::Arc;
use xenora_loader::cpu::ExitReason;
use xenora_loader::import_table::ImportName;
use xenora_loader::imports::{ImportRegistry, ServiceStatus};
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::services::{Clock, MockClock, ServicesState, register_standard_services};
use xenora_loader::startup::{StartupLayout, run_synthetic_startup_scheduled};

const PE: &[u8] = include_bytes!("../../../fixtures/pe/media-foundation/media-foundation.exe");
const MFPLAT: &str = "MFPlat.dll";
const INITIAL_COUNTER: u64 = 0x1_0000_1234;
const COUNTER_AFTER_SLEEP: u64 = 0x1_0000_d584;

#[test]
fn original_guest_checks_exact_media_foundation_clock_and_attributes() {
    let report = probe_pe_bytes(PE, &ProbeConfig::default()).unwrap();
    assert_eq!(report.import_error, None);
    let symbols = ["MFGetSystemTime", "MFCreateAttributes"];
    for symbol in symbols {
        let name = ImportName::Name(symbol.into());
        let modules: Vec<_> = report
            .imports
            .iter()
            .filter(|entry| entry.import_name == name)
            .map(|entry| entry.dll.as_str())
            .collect();
        assert_eq!(modules, [MFPLAT], "{symbol}");
    }

    for quantum in [16, 64] {
        let layout = StartupLayout {
            image_base: report.parsed.image_base,
            stack_top: 0x2_0001_0000,
            tls_base: 0x3_0000_0000,
        };
        let clock = Arc::new(MockClock::new(0));
        let state = Arc::new(ServicesState::new(clock.clone()));
        clock.advance(INITIAL_COUNTER);
        let mut registry = ImportRegistry::new();
        register_standard_services(&mut registry, Arc::clone(&state));
        for symbol in symbols {
            let descriptor = registry
                .resolve(MFPLAT, &ImportName::Name(symbol.into()))
                .unwrap_or_else(|| panic!("missing {MFPLAT}!{symbol}"));
            assert_eq!(descriptor.status, ServiceStatus::Partial, "{symbol}");
        }

        let result = run_synthetic_startup_scheduled(
            PE,
            layout,
            registry,
            Arc::clone(&state),
            100_000,
            quantum,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            result.execution.exit_reason,
            ExitReason::ProcessExit(0),
            "quantum {quantum}: nonzero guest exit identifies the fixture source line"
        );
        assert_eq!(state.exit_status(), Some(0), "quantum {quantum}");
        assert_eq!(
            clock.performance_count(),
            COUNTER_AFTER_SLEEP,
            "quantum {quantum}"
        );
    }
}
