// SPDX-License-Identifier: GPL-3.0-or-later

//! Original Win64 witness of the Schannel TLS 1.3 guest services: a mutually
//! authenticated in-memory loopback with Ed25519 certificates, X25519,
//! ChaCha20-Poly1305, ALPN, session tickets, KeyUpdate and downgrade refusal.

use std::sync::Arc;
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled, run_synthetic_startup_scheduled,
};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};

const WITNESS: &[u8] = include_bytes!("../../../fixtures/pe/tls13-schannel/witness.exe");
/// 2026-12-05, inside the synthetic certificates' validity period.
const FILETIME: u64 = 116_444_736_000_000_000 + 1_796_428_800 * 10_000_000;
const BUDGET: usize = 4_000_000;

#[test]
fn schannel_tls13_on_both_engines() {
    let probe = probe_pe_bytes(WITNESS, &ProbeConfig::default()).unwrap();
    assert_eq!(probe.import_error, None);
    for module in ["crypt32.dll", "secur32.dll", "xenora_fixture.dll"] {
        assert!(
            probe.imports.iter().any(|entry| entry.dll == module),
            "missing {module}"
        );
    }

    for (interpreted, quantum) in [(true, 1), (true, 64), (false, 1), (false, 64)] {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(FILETIME))));
        let mut registry = ImportRegistry::new();
        register_standard_services(&mut registry, Arc::clone(&state));
        let layout = StartupLayout {
            image_base: 0x1_4000_0000,
            stack_top: 0x2_0001_0000,
            tls_base: 0x3_0000_0000,
        };
        let run = if interpreted {
            run_synthetic_startup_interpreted_scheduled
        } else {
            run_synthetic_startup_scheduled
        };
        let result = run(
            WITNESS,
            layout,
            registry,
            Arc::clone(&state),
            BUDGET,
            quantum,
            |_| {},
        )
        .unwrap_or_else(|error| panic!("interpreted={interpreted} quantum={quantum}: {error:#}"));
        assert_eq!(
            (result.execution.exit_reason, state.exit_status()),
            (ExitReason::ProcessExit(0), Some(0)),
            "interpreted={interpreted} quantum={quantum}, see the witness source for check codes"
        );
        assert_eq!(result.dbt_metrics.native_bytes_emitted == 0, interpreted);
    }
}
