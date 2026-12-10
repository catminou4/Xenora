// SPDX-License-Identifier: GPL-3.0-or-later
//! Process-local Media Foundation startup accounting and clock.
use crate::cpu::ExitReason;
use crate::runtime::ServiceContext;

const MF_VERSION: u32 = 0x0002_0070;
const MF_E_BAD_STARTUP_VERSION: u32 = 0xc00d_36e3;
const E_INVALIDARG: u32 = 0x8007_0057;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
const MF_E_PLATFORM_NOT_INITIALIZED: u32 = 0xc00d_36b0;

pub(crate) fn mf_startup(
    context: &mut ServiceContext<'_>,
    version: u32,
    flags: u32,
) -> Result<u32, ExitReason> {
    if version != MF_VERSION {
        return Ok(MF_E_BAD_STARTUP_VERSION);
    }
    if flags > 1 {
        return Ok(E_INVALIDARG);
    }
    let mut count = context
        .state
        .mf_startup_count
        .lock()
        .expect("MF startup count");
    let Some(next) = count.checked_add(1) else {
        return Ok(E_OUTOFMEMORY);
    };
    *count = next;
    Ok(0)
}

pub(crate) fn mf_shutdown(context: &mut ServiceContext<'_>) -> Result<u32, ExitReason> {
    let mut count = context
        .state
        .mf_startup_count
        .lock()
        .expect("MF startup count");
    let Some(next) = count.checked_sub(1) else {
        return Ok(MF_E_PLATFORM_NOT_INITIALIZED);
    };
    *count = next;
    Ok(0)
}

pub(crate) fn mf_get_system_time(context: &mut ServiceContext<'_>) -> Result<u64, ExitReason> {
    Ok(context.state.clock.performance_count().min(i64::MAX as u64))
}
