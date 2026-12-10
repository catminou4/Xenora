// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `userenv.dll` profile paths and environment blocks.
//!
//! The synthetic machine has one local profile. Paths come from the guest
//! environment when it defines `USERPROFILE`, `ALLUSERSPROFILE` or `USERNAME`;
//! otherwise they use the documented local layout below `C:\Users`. The
//! environment block is the process environment, copied as a double-null
//! UTF-16 block that only `DestroyEnvironmentBlock` releases. No host profile
//! or registry hive is read or written.

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError, PROCESS_HEAP};
use std::collections::BTreeMap;

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const MAX_PATH_UNITS: usize = 32_768;

#[derive(Default)]
pub(crate) struct UserEnv {
    blocks: BTreeMap<u64, usize>,
    profiles: BTreeMap<u64, String>,
    next_profile: u64,
}

fn state_of(state: &ServicesState) -> std::sync::MutexGuard<'_, UserEnv> {
    state.userenv.lock().expect("userenv state")
}

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

fn profile_directory(state: &ServicesState) -> String {
    state
        .environment_variable_value("USERPROFILE")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            let user = state
                .environment_variable_value("USERNAME")
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "Guest".into());
            format!("C:\\Users\\{user}")
        })
}

fn all_users_directory(state: &ServicesState) -> String {
    state
        .environment_variable_value("ALLUSERSPROFILE")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "C:\\ProgramData".into())
}

fn default_user_directory(state: &ServicesState) -> String {
    let profiles = profiles_directory(state);
    format!("{profiles}\\Default")
}

fn profiles_directory(state: &ServicesState) -> String {
    state
        .environment_variable_value("PROFILESDIRECTORY")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "C:\\Users".into())
}

fn read_wide(memory: &GuestMemory, address: u64, limit: usize) -> Result<Vec<u16>, u32> {
    if address == 0 {
        return Ok(Vec::new());
    }
    let mut units = Vec::new();
    for index in 0..=limit {
        let unit = memory
            .read_u16(address + 2 * index as u64)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
        if unit == 0 {
            return Ok(units);
        }
        if index == limit {
            return Err(ERROR_INVALID_PARAMETER);
        }
        units.push(unit);
    }
    Err(ERROR_INVALID_PARAMETER)
}

fn read_narrow(memory: &GuestMemory, address: u64, limit: usize) -> Result<Vec<u8>, u32> {
    if address == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = Vec::new();
    for index in 0..=limit {
        let byte = memory
            .read_u8(address + index as u64)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
        if byte == 0 {
            return Ok(bytes);
        }
        if index == limit {
            return Err(ERROR_INVALID_PARAMETER);
        }
        bytes.push(byte);
    }
    Err(ERROR_INVALID_PARAMETER)
}

/// The documented wide path getter: on success the count includes the
/// terminator; a small buffer fails with ERROR_INSUFFICIENT_BUFFER and stores
/// the required count in the in/out size.
fn get_directory_wide(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    path: &str,
    directory: u64,
    size: u64,
) -> Result<u64, ExitReason> {
    if size == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let units: Vec<u16> = path.encode_utf16().collect();
    let needed = units.len() as u32 + 1;
    let capacity = memory.read_u32(size).map_err(fault)?;
    if directory == 0 || capacity < needed {
        memory.write_u32(size, needed).map_err(fault)?;
        let code = if directory == 0 {
            ERROR_INVALID_PARAMETER
        } else {
            ERROR_INSUFFICIENT_BUFFER
        };
        return state.fail(teb, code, 0);
    }
    let mut bytes = Vec::with_capacity(needed as usize * 2);
    for unit in units.iter().chain([0].iter()) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    memory.write_bytes(directory, &bytes).map_err(fault)?;
    memory.write_u32(size, needed).map_err(fault)?;
    Ok(1)
}

fn get_directory_narrow(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    path: &str,
    directory: u64,
    size: u64,
) -> Result<u64, ExitReason> {
    if size == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let bytes = path.as_bytes();
    let needed = bytes.len() as u32 + 1;
    let capacity = memory.read_u32(size).map_err(fault)?;
    if directory == 0 || capacity < needed {
        memory.write_u32(size, needed).map_err(fault)?;
        let code = if directory == 0 {
            ERROR_INVALID_PARAMETER
        } else {
            ERROR_INSUFFICIENT_BUFFER
        };
        return state.fail(teb, code, 0);
    }
    let mut terminated = bytes.to_vec();
    terminated.push(0);
    memory.write_bytes(directory, &terminated).map_err(fault)?;
    memory.write_u32(size, needed).map_err(fault)?;
    Ok(1)
}

fn expand_wide(state: &ServicesState, source: &[u16], narrow: bool) -> Vec<u8> {
    let mut output: Vec<u16> = Vec::new();
    let mut index = 0;
    while index < source.len() {
        if source[index] == u16::from(b'%')
            && let Some(close) = source[index + 1..]
                .iter()
                .position(|unit| *unit == u16::from(b'%'))
        {
            let close = index + 1 + close;
            let name_units = &source[index + 1..close];
            let name = if narrow {
                String::from_utf8(name_units.iter().map(|unit| *unit as u8).collect()).ok()
            } else {
                String::from_utf16(name_units).ok()
            };
            if let Some(name) = name.filter(|name| !name.is_empty())
                && let Some(value) = state.environment_variable_value(&name)
            {
                if narrow {
                    output.extend(value.bytes().map(u16::from));
                } else {
                    output.extend(value.encode_utf16());
                }
                index = close + 1;
                continue;
            }
        }
        output.push(source[index]);
        index += 1;
    }
    let mut bytes = Vec::new();
    for unit in output {
        if narrow {
            bytes.push(unit as u8);
        } else {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }
    bytes
}

/// Implementations behind the generated adapters. The profile table and the
/// environment blocks stay with the module; the adapters only read the
/// documented Win64 arguments and place the typed result.
pub(crate) mod handlers {
    use super::*;
    use crate::runtime::ServiceContext;

    fn profile_path(
        context: &mut ServiceContext<'_>,
        path: fn(&ServicesState) -> String,
        token: u64,
        directory: u64,
        size: u64,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        if token == 0 {
            return context.state.fail(context.teb, ERROR_INVALID_HANDLE, false);
        }
        let path = path(context.state);
        let teb = context.teb;
        let memory = &mut *context.memory;
        let state = context.state;
        let value = if wide {
            get_directory_wide(state, teb, memory, &path, directory, size)?
        } else {
            get_directory_narrow(state, teb, memory, &path, directory, size)?
        };
        Ok(value != 0)
    }

    pub(crate) fn get_user_profile_directory_w(
        context: &mut ServiceContext<'_>,
        token: u64,
        directory: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        profile_path(context, profile_directory, token, directory, size, true)
    }

    pub(crate) fn get_user_profile_directory_a(
        context: &mut ServiceContext<'_>,
        token: u64,
        directory: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        profile_path(context, profile_directory, token, directory, size, false)
    }

    pub(crate) fn get_all_users_profile_directory_w(
        context: &mut ServiceContext<'_>,
        token: u64,
        directory: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        profile_path(context, all_users_directory, token, directory, size, true)
    }

    pub(crate) fn get_all_users_profile_directory_a(
        context: &mut ServiceContext<'_>,
        token: u64,
        directory: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        profile_path(context, all_users_directory, token, directory, size, false)
    }

    pub(crate) fn get_default_user_profile_directory_w(
        context: &mut ServiceContext<'_>,
        token: u64,
        directory: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        profile_path(
            context,
            default_user_directory,
            token,
            directory,
            size,
            true,
        )
    }

    pub(crate) fn get_default_user_profile_directory_a(
        context: &mut ServiceContext<'_>,
        token: u64,
        directory: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        profile_path(
            context,
            default_user_directory,
            token,
            directory,
            size,
            false,
        )
    }

    /// `GetProfilesDirectory` takes no token: the directory and size are the
    /// first two arguments.
    pub(crate) fn get_profiles_directory_w(
        context: &mut ServiceContext<'_>,
        directory: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        let path = profiles_directory(context.state);
        let teb = context.teb;
        let state = context.state;
        let memory = &mut *context.memory;
        get_directory_wide(state, teb, memory, &path, directory, size).map(|value| value != 0)
    }

    pub(crate) fn get_profiles_directory_a(
        context: &mut ServiceContext<'_>,
        directory: u64,
        size: u64,
    ) -> Result<bool, ExitReason> {
        let path = profiles_directory(context.state);
        let teb = context.teb;
        let state = context.state;
        let memory = &mut *context.memory;
        get_directory_narrow(state, teb, memory, &path, directory, size).map(|value| value != 0)
    }

    pub(crate) fn create_environment_block(
        context: &mut ServiceContext<'_>,
        environment: u64,
        _token: u64,
        _inherit: bool,
    ) -> Result<bool, ExitReason> {
        if environment == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        let entries = context.state.environment_block_entries();
        let mut units: Vec<u16> = Vec::new();
        for (name, value) in &entries {
            units.extend(name.encode_utf16());
            units.push(u16::from(b'='));
            units.extend(value.encode_utf16());
            units.push(0);
        }
        units.push(0);
        if entries.is_empty() {
            units.push(0);
        }
        let mut bytes = Vec::with_capacity(units.len() * 2);
        for unit in &units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let memory = &mut *context.memory;
        let Some(base) = memory.map_heap_allocation(PROCESS_HEAP, bytes.len()).ok() else {
            return context
                .state
                .fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, false);
        };
        if memory.write_bytes(base, &bytes).is_err() {
            memory.release_heap_allocation(PROCESS_HEAP, base);
            return context
                .state
                .fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, false);
        }
        state_of(context.state).blocks.insert(base, bytes.len());
        memory.write_u64(environment, base).map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn destroy_environment_block(
        context: &mut ServiceContext<'_>,
        block: u64,
    ) -> Result<bool, ExitReason> {
        if block == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        let tracked = state_of(context.state).blocks.remove(&block);
        let Some(_size) = tracked else {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        };
        if !context.memory.release_heap_allocation(PROCESS_HEAP, block) {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        Ok(true)
    }

    fn expand_for_user(
        context: &mut ServiceContext<'_>,
        token: u64,
        source: u64,
        destination: u64,
        size: u32,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        // Token, source, destination, capacity.
        if token == 0 || source == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        let source = if wide {
            match read_wide(context.memory, source, MAX_PATH_UNITS) {
                Ok(units) => units,
                Err(_) => {
                    return context
                        .state
                        .fail(context.teb, ERROR_INVALID_PARAMETER, false);
                }
            }
        } else {
            match read_narrow(context.memory, source, MAX_PATH_UNITS) {
                Ok(bytes) => bytes.iter().map(|byte| u16::from(*byte)).collect(),
                Err(_) => {
                    return context
                        .state
                        .fail(context.teb, ERROR_INVALID_PARAMETER, false);
                }
            }
        };
        let expanded = expand_wide(context.state, &source, !wide);
        let needed = if wide {
            expanded.len() / 2 + 1
        } else {
            expanded.len() + 1
        };
        let capacity = size as usize;
        if destination == 0 || capacity < needed {
            return context
                .state
                .fail(context.teb, ERROR_INSUFFICIENT_BUFFER, false);
        }
        let mut bytes = expanded;
        if wide {
            bytes.extend_from_slice(&[0, 0]);
        } else {
            bytes.push(0);
        }
        context
            .memory
            .write_bytes(destination, &bytes)
            .map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn expand_environment_strings_for_user_w(
        context: &mut ServiceContext<'_>,
        token: u64,
        source: u64,
        destination: u64,
        size: u32,
    ) -> Result<bool, ExitReason> {
        expand_for_user(context, token, source, destination, size, true)
    }

    pub(crate) fn expand_environment_strings_for_user_a(
        context: &mut ServiceContext<'_>,
        token: u64,
        source: u64,
        destination: u64,
        size: u32,
    ) -> Result<bool, ExitReason> {
        expand_for_user(context, token, source, destination, size, false)
    }

    pub(crate) fn get_profile_type(
        context: &mut ServiceContext<'_>,
        profile_type: u64,
    ) -> Result<bool, ExitReason> {
        if profile_type == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        // PROFILE_LOCAL: a local profile.
        context.memory.write_u32(profile_type, 0).map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn load_user_profile_w(
        context: &mut ServiceContext<'_>,
        token: u64,
        profile_info: u64,
    ) -> Result<bool, ExitReason> {
        if token == 0 || profile_info == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        let memory = &mut *context.memory;
        let size = memory.read_u32(profile_info).map_err(fault)?;
        if size < 56 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        let name_ptr = memory.read_u64(profile_info + 8).map_err(fault)?;
        let name = match read_wide(memory, name_ptr, 256) {
            Ok(units) => String::from_utf16_lossy(&units),
            Err(_) => {
                return context
                    .state
                    .fail(context.teb, ERROR_INVALID_PARAMETER, false);
            }
        };
        let mut env = state_of(context.state);
        let Some(id) = env.next_profile.checked_add(1) else {
            return context
                .state
                .fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, false);
        };
        env.next_profile = id;
        let handle = 0x5550_0000_0000 + id;
        env.profiles.insert(handle, name);
        drop(env);
        memory.write_u64(profile_info + 48, handle).map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn unload_user_profile(
        context: &mut ServiceContext<'_>,
        token: u64,
        profile: u64,
    ) -> Result<bool, ExitReason> {
        if token == 0 || profile == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        if state_of(context.state).profiles.remove(&profile).is_none() {
            return context.state.fail(context.teb, ERROR_INVALID_HANDLE, false);
        }
        Ok(true)
    }
}
