// SPDX-License-Identifier: GPL-3.0-or-later

//! `uxtheme.dll` with visual styles inactive.
//!
//! Xenora has no control theme engine, so it answers what a Windows system
//! with themes turned off answers: `IsThemeActive` is zero, `OpenThemeData`
//! returns no handle, and drawing calls report `E_NOTIMPL`. The reference is
//! Microsoft's [visual styles](https://learn.microsoft.com/en-us/windows/win32/controls/themes-overview)
//! and [`IsThemeActive`](https://learn.microsoft.com/en-us/windows/win32/api/uxtheme/nf-uxtheme-isthemeactive)
//! documentation. A program that only asks whether themes are on gets the
//! honest answer; a program that needs themed pixels does not run.

use crate::imports::{ImportRegistry, ServiceStatus};
use crate::services::ServicesState;
use std::sync::Arc;

const MODULE: &str = "uxtheme.dll";
const S_OK: u64 = 0;
const E_NOTIMPL: u64 = 0x8000_4001;
const CLR_INVALID: u64 = 0xffff_ffff;

pub(super) fn register(registry: &mut ImportRegistry, _state: &Arc<ServicesState>) {
    for symbol in [
        "IsThemeActive",
        "IsAppThemed",
        "IsCompositionActive",
        "IsThemeDialogTextureEnabled",
        "GetThemeAppProperties",
    ] {
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, |_, _, _| Ok(0));
    }

    for symbol in [
        "OpenThemeData",
        "OpenThemeDataForDpi",
        "GetWindowTheme",
        "GetCurrentThemeName",
    ] {
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, |_, _, _| Ok(0));
    }

    for symbol in ["CloseThemeData", "SetWindowTheme"] {
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, |_, _, _| {
            Ok(S_OK)
        });
    }

    for symbol in [
        "EnableThemeDialogTexture",
        "DrawThemeBackground",
        "DrawThemeText",
        "DrawThemeTextEx",
        "DrawThemeEdge",
        "DrawThemeIcon",
        "GetThemeColor",
        "BufferedPaintInit",
    ] {
        registry.register_with_status(MODULE, symbol, ServiceStatus::Partial, |_, _, _| {
            Ok(E_NOTIMPL)
        });
    }

    registry.register_with_status(
        MODULE,
        "GetThemeSysColor",
        ServiceStatus::Partial,
        |_, _, _| Ok(CLR_INVALID),
    );

    registry.register_with_status(
        MODULE,
        "SetThemeAppProperties",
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

    fn call(symbol: &str) -> u64 {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut registry = ImportRegistry::new();
        register(&mut registry, &state);
        let descriptor = registry
            .resolve(MODULE, &ImportName::Name(symbol.into()))
            .unwrap();
        let mut cpu = CpuState::default();
        let mut memory = GuestMemory::new();
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, &mut memory).unwrap()
    }

    #[test]
    fn themes_are_off_and_drawing_says_so() {
        assert_eq!(call("IsThemeActive"), 0);
        assert_eq!(call("IsAppThemed"), 0);
        assert_eq!(call("OpenThemeData"), 0);
        assert_eq!(call("CloseThemeData"), S_OK);
        assert_eq!(call("DrawThemeBackground"), E_NOTIMPL);
        assert_eq!(call("GetThemeSysColor"), CLR_INVALID);
    }
}
