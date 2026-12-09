// SPDX-License-Identifier: GPL-3.0-or-later

//! `imm32.dll` with no input method installed.
//!
//! The Input Method Manager reference describes the contract used here:
//! [`ImmGetContext`](https://learn.microsoft.com/en-us/windows/win32/api/imm/nf-imm-immgetcontext)
//! returns `NULL` when a window has no input context,
//! [`ImmGetOpenStatus`](https://learn.microsoft.com/en-us/windows/win32/api/imm/nf-imm-immgetopenstatus)
//! and [`ImmGetConversionStatus`](https://learn.microsoft.com/en-us/windows/win32/api/imm/nf-imm-immgetconversionstatus)
//! report failure with zero, and
//! [`ImmGetCompositionString`](https://learn.microsoft.com/en-us/windows/win32/api/imm/nf-imm-immgetcompositionstringw)
//! returns `IMM_ERROR_NODATA` (`-1`) when there is no composition.
//!
//! Xenora maps no keyboard to an IME, so every window answers as a Windows
//! system with no IME: no context, nothing open, no composition string.

use crate::imports::{ImportRegistry, ServiceStatus};
use crate::services::ServicesState;
use std::sync::Arc;

const MODULE: &str = "imm32.dll";
const IMM_ERROR_NODATA: u64 = u64::MAX;
const S_OK: u64 = 0;

pub(super) fn register(registry: &mut ImportRegistry, _state: &Arc<ServicesState>) {
    for symbol in [
        "ImmGetContext",
        "ImmAssociateContext",
        "ImmGetDefaultIMEWnd",
        "ImmGetCandidateWindow",
        "ImmGetCompositionWindow",
        "ImmGetStatusWindowPos",
        "ImmGetGuideLineW",
        "ImmGetGuideLineA",
        "ImmNotifyIME",
    ] {
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, |_, _, _| Ok(0));
    }

    for symbol in [
        "ImmGetOpenStatus",
        "ImmSetOpenStatus",
        "ImmGetConversionStatus",
        "ImmSetConversionStatus",
        "ImmSetCompositionWindow",
        "ImmSetCandidateWindow",
        "ImmSetStatusWindowPos",
        "ImmReleaseContext",
        "ImmAssociateContextEx",
        "ImmIsIME",
        "ImmConfigureIMEW",
        "ImmConfigureIMEA",
        "ImmRegisterWordW",
        "ImmRegisterWordA",
        "ImmUnregisterWordW",
        "ImmUnregisterWordA",
        "ImmSetCompositionFontW",
        "ImmSetCompositionFontA",
    ] {
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, |_, _, _| Ok(0));
    }

    registry.register_with_status(
        MODULE,
        "ImmGetCompositionStringW",
        ServiceStatus::Partial,
        |_, _, _| Ok(IMM_ERROR_NODATA),
    );
    registry.register_with_status(
        MODULE,
        "ImmGetCompositionStringA",
        ServiceStatus::Partial,
        |_, _, _| Ok(IMM_ERROR_NODATA),
    );

    registry.register_with_status(
        MODULE,
        "ImmGetDescriptionW",
        ServiceStatus::Partial,
        |_, _, _| Ok(0),
    );
    registry.register_with_status(
        MODULE,
        "ImmGetDescriptionA",
        ServiceStatus::Partial,
        |_, _, _| Ok(0),
    );

    registry.register_with_status(
        MODULE,
        "ImmGetIMEFileNameW",
        ServiceStatus::Partial,
        |_, _, _| Ok(0),
    );
    registry.register_with_status(
        MODULE,
        "ImmGetIMEFileNameA",
        ServiceStatus::Partial,
        |_, _, _| Ok(0),
    );

    registry.register_with_status(MODULE, "ImmEscapeW", ServiceStatus::Partial, |_, _, _| {
        Ok(S_OK)
    });

    // A window handle needs no context to be released, and Windows accepts
    // `ImmDestroyContext` for a context that never existed with FALSE.
    registry.register_with_status(
        MODULE,
        "ImmDestroyContext",
        ServiceStatus::Partial,
        |_, _, _| Ok(0),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuState;
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::GuestMemory;
    use crate::services::MockClock;

    fn call(registry: &ImportRegistry, symbol: &str) -> u64 {
        let descriptor = registry
            .resolve(MODULE, &ImportName::Name(symbol.into()))
            .unwrap();
        let mut cpu = CpuState::default();
        let mut memory = GuestMemory::new();
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, &mut memory).unwrap()
    }

    #[test]
    fn there_is_no_input_context_and_no_composition() {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut registry = ImportRegistry::new();
        register(&mut registry, &state);
        assert_eq!(call(&registry, "ImmGetContext"), 0);
        assert_eq!(call(&registry, "ImmGetOpenStatus"), 0);
        assert_eq!(
            call(&registry, "ImmGetCompositionStringW"),
            IMM_ERROR_NODATA
        );
        assert_eq!(
            call(&registry, "ImmGetCompositionStringA"),
            IMM_ERROR_NODATA
        );
        assert_eq!(call(&registry, "ImmGetDescriptionW"), 0);
    }
}
