// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `powrprof.dll` power information services.
//!
//! Xenora has no battery, firmware power policy or host sleep control. The
//! model is a deterministic mains-powered synthetic machine: AC online, no
//! battery, suspend/hibernate/shutdown permitted, one active scheme and an
//! in-memory policy store. `CallNtPowerInformation` validates the documented
//! output length and writes the public structures. Nothing reaches the host
//! power manager, so a claim of real power management is never made.

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError, PROCESS_HEAP};
use std::collections::{BTreeMap, BTreeSet};

const STATUS_SUCCESS: u32 = 0;
const STATUS_BUFFER_TOO_SMALL: u32 = 0xC000_0023;
const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;
const STATUS_ACCESS_VIOLATION: u32 = 0xC000_0005;
const ERROR_SUCCESS: u32 = 0;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;

/// Public `POWER_INFORMATION_LEVEL` values used by the requested subset.
const SYSTEM_POWER_CAPABILITIES: u32 = 4;
const SYSTEM_BATTERY_STATE: u32 = 5;
const SYSTEM_POWER_INFORMATION: u32 = 6;
const PROCESSOR_INFORMATION: u32 = 11;
const SYSTEM_EXECUTION_STATE: u32 = 16;

const BATTERY_STATE_LEN: usize = 32;
const POWER_INFORMATION_LEN: usize = 16;
const PROCESSOR_INFORMATION_LEN: usize = 24;
const CAPABILITIES_LEN: usize = 76;
const GUID_LEN: usize = 16;

const EXECUTION_STATE_SYSTEM_REQUIRED_MASK: u32 = 0x0000_0007;
const REGISTER_NOTIFY_DEVICE: u32 = 0;
const REGISTER_NOTIFY_APPLICATION: u32 = 1;
const DEVICE_NOTIFY_CALLBACK: u32 = 2;

type SchemeKey = ([u8; 16], [u8; 16], [u8; 16]);

#[derive(Default)]
pub(crate) struct PowerState {
    active_scheme: u32,
    execution_state: u32,
    values: BTreeMap<SchemeKey, u32>,
    registrations: BTreeSet<u64>,
    next_registration: u64,
}

fn power(state: &ServicesState) -> std::sync::MutexGuard<'_, PowerState> {
    state.power.lock().expect("power state")
}

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

fn status_code(code: u32) -> i32 {
    code as i32
}

fn write_bytes(memory: &mut GuestMemory, address: u64, bytes: &[u8]) -> Result<(), u32> {
    memory
        .write_bytes(address, bytes)
        .map_err(|_| STATUS_ACCESS_VIOLATION)
}

fn read_guid(memory: &GuestMemory, address: u64) -> Result<[u8; 16], u32> {
    if address == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut guid = [0u8; 16];
    memory
        .read_bytes(address, &mut guid)
        .map_err(|_| STATUS_INVALID_PARAMETER)?;
    Ok(guid)
}

/// `SYSTEM_BATTERY_STATE` on the synthetic mains machine. `AcOnLine` is set,
/// every battery field is zero and the spare bytes stay zero.
fn battery_state() -> Vec<u8> {
    let mut bytes = vec![0u8; BATTERY_STATE_LEN];
    bytes[0] = 1; // AcOnLine
    bytes
}

/// `SYSTEM_POWER_CAPABILITIES` with the capability flags this synthetic
/// machine documents: no power/sleep button, no lid, no battery, no UPS,
/// thermal control off, processor throttling off. Everything else is zero.
fn capabilities() -> Vec<u8> {
    let mut bytes = vec![0u8; CAPABILITIES_LEN];
    // PowerButtonPresent, SleepButtonPresent and LidPresent stay false.
    // VideoDimPresent at 10, ApmPresent at 11 and ThermalControl at 13.
    bytes[10] = 1;
    bytes[11] = 1;
    bytes[13] = 1;
    bytes
}

/// The typed handlers behind the generated adapters. `NTSTATUS` answers use
/// `i32` exactly as the header's `LONG` does; the `DWORD` answers use `u32` and
/// the `BOOLEAN` answers use `bool32`.
pub(crate) mod handlers {
    use super::*;
    use crate::runtime::ServiceContext;

    /// `CallNtPowerInformation` writes one of five public structures.
    pub(crate) fn call_nt_power_information(
        context: &mut ServiceContext<'_>,
        level: u32,
        input: u64,
        input_len: u32,
        output: u64,
        output_len: u32,
    ) -> Result<i32, ExitReason> {
        let s = context.state;
        let memory = &mut *context.memory;
        if input_len != 0 && input == 0 {
            return Ok(status_code(STATUS_INVALID_PARAMETER));
        }
        if output_len != 0 && output == 0 {
            return Ok(status_code(STATUS_INVALID_PARAMETER));
        }
        match level {
            SYSTEM_BATTERY_STATE => {
                if (output_len as usize) < BATTERY_STATE_LEN {
                    return Ok(status_code(STATUS_BUFFER_TOO_SMALL));
                }
                if output != 0 && write_bytes(memory, output, &battery_state()).is_err() {
                    return Ok(status_code(STATUS_ACCESS_VIOLATION));
                }
                Ok(status_code(STATUS_SUCCESS))
            }
            SYSTEM_POWER_CAPABILITIES => {
                if (output_len as usize) != CAPABILITIES_LEN {
                    return Ok(status_code(STATUS_BUFFER_TOO_SMALL));
                }
                if write_bytes(memory, output, &capabilities()).is_err() {
                    return Ok(status_code(STATUS_ACCESS_VIOLATION));
                }
                Ok(status_code(STATUS_SUCCESS))
            }
            SYSTEM_POWER_INFORMATION => {
                if output_len as usize != POWER_INFORMATION_LEN {
                    return Ok(status_code(STATUS_BUFFER_TOO_SMALL));
                }
                let info = power(s);
                let mut bytes = [0u8; POWER_INFORMATION_LEN];
                bytes[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
                bytes[4..8].copy_from_slice(&0u32.to_le_bytes());
                bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
                bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
                if write_bytes(memory, output, &bytes).is_err() {
                    return Ok(status_code(STATUS_ACCESS_VIOLATION));
                }
                drop(info);
                Ok(status_code(STATUS_SUCCESS))
            }
            PROCESSOR_INFORMATION => {
                if output_len as usize != PROCESSOR_INFORMATION_LEN {
                    return Ok(status_code(STATUS_BUFFER_TOO_SMALL));
                }
                let mut bytes = [0u8; PROCESSOR_INFORMATION_LEN];
                bytes[0..4].copy_from_slice(&0u32.to_le_bytes());
                bytes[4..8].copy_from_slice(&3_000u32.to_le_bytes());
                bytes[8..12].copy_from_slice(&3_000u32.to_le_bytes());
                bytes[12..16].copy_from_slice(&3_000u32.to_le_bytes());
                if write_bytes(memory, output, &bytes).is_err() {
                    return Ok(status_code(STATUS_ACCESS_VIOLATION));
                }
                Ok(status_code(STATUS_SUCCESS))
            }
            SYSTEM_EXECUTION_STATE => {
                if input_len != 4 {
                    return Ok(status_code(STATUS_INVALID_PARAMETER));
                }
                let Ok(requested) = memory.read_u32(input) else {
                    return Ok(status_code(STATUS_ACCESS_VIOLATION));
                };
                if requested & !EXECUTION_STATE_SYSTEM_REQUIRED_MASK != 0 {
                    return Ok(status_code(STATUS_INVALID_PARAMETER));
                }
                power(s).execution_state = requested;
                Ok(status_code(STATUS_SUCCESS))
            }
            _ => Ok(status_code(STATUS_INVALID_PARAMETER)),
        }
    }

    pub(crate) fn get_pwr_capabilities(
        context: &mut ServiceContext<'_>,
        output: u64,
    ) -> Result<bool, ExitReason> {
        if output == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        if context.memory.write_bytes(output, &capabilities()).is_err() {
            return Err(fault(MemoryError::UnmappedAddress(output)));
        }
        Ok(true)
    }

    pub(crate) fn get_active_pwr_scheme(
        context: &mut ServiceContext<'_>,
        output: u64,
    ) -> Result<bool, ExitReason> {
        if output == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        let scheme = power(context.state).active_scheme;
        context.memory.write_u32(output, scheme).map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn set_active_pwr_scheme(
        context: &mut ServiceContext<'_>,
        scheme: u32,
        _global_policy: u64,
        _power_policy: u64,
    ) -> Result<u32, ExitReason> {
        if scheme > 2 {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        power(context.state).active_scheme = scheme;
        Ok(1)
    }

    pub(crate) fn power_get_active_scheme(
        context: &mut ServiceContext<'_>,
        _root_power_key: u64,
        output: u64,
    ) -> Result<u32, ExitReason> {
        if output == 0 {
            return Ok(ERROR_INVALID_PARAMETER);
        }
        let scheme = power(context.state).active_scheme;
        let Ok(pointer) = context.memory.map_heap_allocation(PROCESS_HEAP, GUID_LEN) else {
            return Ok(ERROR_NOT_ENOUGH_MEMORY);
        };
        let mut guid = [0u8; GUID_LEN];
        guid[0..4].copy_from_slice(&(scheme + 1).to_le_bytes());
        guid[4..6].copy_from_slice(&0x4a75u16.to_le_bytes());
        if context.memory.write_bytes(pointer, &guid).is_err() {
            context
                .memory
                .release_heap_allocation(PROCESS_HEAP, pointer);
            return Ok(ERROR_NOT_ENOUGH_MEMORY);
        }
        if context.memory.write_u64(output, pointer).is_err() {
            context
                .memory
                .release_heap_allocation(PROCESS_HEAP, pointer);
            return Err(fault(MemoryError::UnmappedAddress(output)));
        }
        Ok(ERROR_SUCCESS)
    }

    pub(crate) fn power_set_active_scheme(
        context: &mut ServiceContext<'_>,
        _root_power_key: u64,
        scheme_guid: u64,
    ) -> Result<u32, ExitReason> {
        if scheme_guid == 0 {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        let Ok(guid) = read_guid(context.memory, scheme_guid) else {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        };
        // The synthetic scheme identifier is the first DWORD.
        let scheme = u32::from_le_bytes(guid[0..4].try_into().expect("four bytes"));
        if scheme > 2 {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        power(context.state).active_scheme = scheme;
        Ok(ERROR_SUCCESS)
    }

    fn value_index_call(
        context: &mut ServiceContext<'_>,
        write: bool,
        root_power_key: u64,
        scheme_guid: u64,
        subgroup_guid: u64,
        power_setting_guid: u64,
        value_index: u64,
    ) -> Result<u32, ExitReason> {
        let memory = &mut *context.memory;
        let s = context.state;
        // RootPowerKey, SchemeGuid, SubGroupGuid, PowerSettingGuid.
        let scheme = match read_guid(memory, scheme_guid) {
            Ok(guid) => guid,
            Err(_) => return s.fail(context.teb, ERROR_INVALID_PARAMETER, 0),
        };
        let subgroup = match read_guid(memory, subgroup_guid) {
            Ok(guid) => guid,
            Err(_) => return s.fail(context.teb, ERROR_INVALID_PARAMETER, 0),
        };
        let setting = match read_guid(memory, power_setting_guid) {
            Ok(guid) => guid,
            Err(_) => return s.fail(context.teb, ERROR_INVALID_PARAMETER, 0),
        };
        if root_power_key != 0 {
            // A user root key is outside this process-local model.
            return s.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        if write {
            let value = value_index as u32;
            power(s).values.insert((scheme, subgroup, setting), value);
            Ok(ERROR_SUCCESS)
        } else {
            if value_index == 0 {
                return s.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
            }
            let value = power(s)
                .values
                .get(&(scheme, subgroup, setting))
                .copied()
                .unwrap_or(0);
            memory.write_u32(value_index, value).map_err(fault)?;
            Ok(ERROR_SUCCESS)
        }
    }

    pub(crate) fn power_read_ac_value_index(
        context: &mut ServiceContext<'_>,
        root_power_key: u64,
        scheme_guid: u64,
        subgroup_guid: u64,
        power_setting_guid: u64,
        value_index: u64,
    ) -> Result<u32, ExitReason> {
        value_index_call(
            context,
            false,
            root_power_key,
            scheme_guid,
            subgroup_guid,
            power_setting_guid,
            value_index,
        )
    }

    pub(crate) fn power_read_dc_value_index(
        context: &mut ServiceContext<'_>,
        root_power_key: u64,
        scheme_guid: u64,
        subgroup_guid: u64,
        power_setting_guid: u64,
        value_index: u64,
    ) -> Result<u32, ExitReason> {
        value_index_call(
            context,
            false,
            root_power_key,
            scheme_guid,
            subgroup_guid,
            power_setting_guid,
            value_index,
        )
    }

    pub(crate) fn power_write_ac_value_index(
        context: &mut ServiceContext<'_>,
        root_power_key: u64,
        scheme_guid: u64,
        subgroup_guid: u64,
        power_setting_guid: u64,
        value_index: u64,
    ) -> Result<u32, ExitReason> {
        value_index_call(
            context,
            true,
            root_power_key,
            scheme_guid,
            subgroup_guid,
            power_setting_guid,
            value_index,
        )
    }

    pub(crate) fn power_write_dc_value_index(
        context: &mut ServiceContext<'_>,
        root_power_key: u64,
        scheme_guid: u64,
        subgroup_guid: u64,
        power_setting_guid: u64,
        value_index: u64,
    ) -> Result<u32, ExitReason> {
        value_index_call(
            context,
            true,
            root_power_key,
            scheme_guid,
            subgroup_guid,
            power_setting_guid,
            value_index,
        )
    }

    pub(crate) fn power_register_suspend_resume_notification(
        context: &mut ServiceContext<'_>,
        flags: u32,
        recipient: u64,
        registration: u64,
    ) -> Result<u32, ExitReason> {
        let s = context.state;
        if registration == 0 || recipient == 0 || flags > DEVICE_NOTIFY_CALLBACK {
            return s.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        let _ = (REGISTER_NOTIFY_DEVICE, REGISTER_NOTIFY_APPLICATION);
        let mut power = power(s);
        let Some(id) = power.next_registration.checked_add(1) else {
            return s.fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, 0);
        };
        power.next_registration = id;
        power.registrations.insert(id);
        drop(power);
        context.memory.write_u64(registration, id).map_err(fault)?;
        Ok(ERROR_SUCCESS)
    }

    pub(crate) fn power_unregister_suspend_resume_notification(
        context: &mut ServiceContext<'_>,
        handle: u64,
    ) -> Result<u32, ExitReason> {
        if !power(context.state).registrations.remove(&handle) {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        Ok(ERROR_SUCCESS)
    }

    pub(crate) fn is_pwr_suspend_allowed(
        _context: &mut ServiceContext<'_>,
    ) -> Result<bool, ExitReason> {
        Ok(true)
    }

    pub(crate) fn is_pwr_hibernate_allowed(
        _context: &mut ServiceContext<'_>,
    ) -> Result<bool, ExitReason> {
        Ok(true)
    }

    pub(crate) fn is_pwr_shutdown_allowed(
        _context: &mut ServiceContext<'_>,
    ) -> Result<bool, ExitReason> {
        Ok(true)
    }
}
