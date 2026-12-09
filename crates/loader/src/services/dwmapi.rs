// SPDX-License-Identifier: GPL-3.0-or-later

//! `dwmapi.dll` without a compositor.
//!
//! Microsoft documents that [`DwmIsCompositionEnabled`](https://learn.microsoft.com/en-us/windows/win32/api/dwmapi/nf-dwmapi-dwmiscompositionenabled)
//! reports whether desktop composition is on, and that
//! [`DwmSetWindowAttribute`](https://learn.microsoft.com/en-us/windows/win32/api/dwmapi/nf-dwmapi-dwmsetwindowattribute)
//! returns `DWM_E_COMPOSITIONDISABLED` (`0x80263001`) when it is not.
//! Xenora composites nothing: it has no host window, so the honest answer is
//! "disabled" and every window-attribute call reports that reason instead of
//! pretending to change a frame.

use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus};
use crate::services::{ERROR_NOACCESS, ServicesState};
use std::sync::Arc;

const MODULE: &str = "dwmapi.dll";
const S_OK: u64 = 0;
const E_NOTIMPL: u64 = 0x8000_4001;
const DWM_E_COMPOSITIONDISABLED: u64 = 0x8026_3001;
const BOOL_SIZE: usize = 4;

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let enabled_state = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "DwmIsCompositionEnabled",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let teb = cpu.gs_base;
            if args.rcx == 0 || !memory.can_write(args.rcx, BOOL_SIZE) {
                return enabled_state.fail(teb, ERROR_NOACCESS, 0);
            }
            memory
                .write_u32(args.rcx, 0)
                .map_err(ExitReason::MemoryFault)?;
            Ok(S_OK)
        },
    );

    // Composition cannot be switched on either; both calls succeed without
    // changing the answer of `DwmIsCompositionEnabled`, as on Windows 8+.
    for symbol in ["DwmEnableComposition", "DwmFlush"] {
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, |_, _, _| {
            Ok(S_OK)
        });
    }

    for symbol in [
        "DwmSetWindowAttribute",
        "DwmGetWindowAttribute",
        "DwmExtendFrameIntoClientArea",
    ] {
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, |_, _, _| {
            Ok(DWM_E_COMPOSITIONDISABLED)
        });
    }

    registry.register_with_status(
        MODULE,
        "DwmGetColorizationColor",
        ServiceStatus::Partial,
        |_, _, _| Ok(E_NOTIMPL),
    );

    registry.register_with_status(
        MODULE,
        "DwmSetPresentParameters",
        ServiceStatus::Partial,
        |_, _, _| Ok(E_NOTIMPL),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuState;
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::{GuestMemory, MemoryPermissions};
    use crate::services::MockClock;

    fn call(
        registry: &ImportRegistry,
        memory: &mut GuestMemory,
        symbol: &str,
        args: [u64; 4],
    ) -> u64 {
        let descriptor = registry
            .resolve(MODULE, &ImportName::Name(symbol.into()))
            .unwrap();
        let mut cpu = CpuState::default();
        cpu.set(crate::cpu::Register::Rcx, args[0]);
        cpu.set(crate::cpu::Register::Rdx, args[1]);
        cpu.set(crate::cpu::Register::R8, args[2]);
        cpu.set(crate::cpu::Register::R9, args[3]);
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
    }

    #[test]
    fn composition_is_off_and_attributes_say_why() {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut registry = ImportRegistry::new();
        register(&mut registry, &state);
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "DwmIsCompositionEnabled",
                [0x1000, 0, 0, 0]
            ),
            S_OK
        );
        assert_eq!(memory.read_u32(0x1000).unwrap(), 0);
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "DwmSetWindowAttribute",
                [0x1234, 2, 0x1004, 4]
            ),
            DWM_E_COMPOSITIONDISABLED
        );
        assert_eq!(
            call(
                &registry,
                &mut memory,
                "DwmIsCompositionEnabled",
                [0, 0, 0, 0]
            ),
            0
        );
        assert_eq!(state.last_error(0), ERROR_NOACCESS);
    }
}
