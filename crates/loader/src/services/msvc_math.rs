// SPDX-License-Identifier: GPL-3.0-or-later

//! Microsoft x64 MSVCP140_2 math exports. The three-argument norm follows
//! the released C++17 `hypot` contract through Xenora's typed floating-point
//! ABI: arguments arrive in XMM0 through XMM2 and the result leaves in XMM0.

use super::ServicesState;
use crate::imports::ImportRegistry;
use std::sync::Arc;

const MODULE: &str = "msvcp140_2.dll";

pub(super) fn register(_registry: &mut ImportRegistry, _state: &Arc<ServicesState>) {
    // Every service in this module lives in the typed runtime-service
    // catalog: the special-math-function hypotenuse pair.
}
