// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `wtsapi32.dll` session, user and process information.
//!
//! The synthetic machine has one active console session, numbered zero. No
//! terminal server, remote client or user token exists. Every returned buffer
//! comes from a private guest heap and is released only by `WTSFreeMemory`.

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError};
use std::collections::{BTreeMap, BTreeSet};

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_PRIVILEGE_NOT_HELD: u32 = 1314;
const ERROR_ACCESS_DENIED: u32 = 5;
const MAX_BUFFER: usize = 1024 * 1024;
const SESSION_ID: u32 = 0;
const WTS_ACTIVE: u32 = 0;

const WTS_INITIAL_PROGRAM: u32 = 0;
const WTS_SESSION_ID: u32 = 4;
const WTS_USER_NAME: u32 = 5;
const WTS_DOMAIN_NAME: u32 = 7;
const WTS_CONNECT_STATE: u32 = 8;
const WTS_CLIENT_NAME: u32 = 10;
const WTS_CLIENT_PROTOCOL_TYPE: u32 = 16;
const WTS_APPLICATION_NAME: u32 = 1;
const WTS_WORKING_DIRECTORY: u32 = 2;
const WTS_OEM_ID: u32 = 3;
const WTS_WIN_STATION_NAME: u32 = 6;
const WTS_CLIENT_DIRECTORY: u32 = 11;
const NOTIFY_FOR_ALL_SESSIONS: u32 = 1;

#[derive(Default)]
pub(crate) struct WtsApi32 {
    heap: Option<u64>,
    allocations: BTreeMap<u64, usize>,
    total: usize,
    notifications: BTreeSet<u64>,
}

fn wts(state: &ServicesState) -> std::sync::MutexGuard<'_, WtsApi32> {
    state.wtsapi32.lock().expect("WTS state")
}

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

fn allocate(state: &ServicesState, memory: &mut GuestMemory, bytes: usize) -> Option<u64> {
    if bytes == 0 || bytes > MAX_BUFFER {
        return None;
    }
    let mut api = wts(state);
    if api.total.saturating_add(bytes) > MAX_BUFFER {
        return None;
    }
    let heap = match api.heap.filter(|heap| memory.has_heap(*heap)) {
        Some(heap) => heap,
        None => {
            let heap = memory.create_private_heap(0)?;
            api.heap = Some(heap);
            heap
        }
    };
    let base = memory.map_heap_allocation(heap, bytes).ok()?;
    api.allocations.insert(base, bytes);
    api.total = api.total.saturating_add(bytes);
    Some(base)
}

fn free(state: &ServicesState, memory: &mut GuestMemory, base: u64) -> bool {
    let mut api = wts(state);
    let Some(size) = api.allocations.remove(&base) else {
        return false;
    };
    api.total = api.total.saturating_sub(size);
    if let Some(heap) = api.heap.filter(|heap| memory.has_heap(*heap)) {
        memory.release_heap_allocation(heap, base);
    }
    true
}

fn wide_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

fn narrow_bytes(text: &str) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

fn user_name(state: &ServicesState) -> String {
    state
        .environment_variable_value("USERNAME")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Guest".into())
}

fn domain_name(state: &ServicesState) -> String {
    state
        .environment_variable_value("USERDOMAIN")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "WORKGROUP".into())
}

fn write_result(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    output: u64,
    length: u64,
    data: &[u8],
) -> Result<u64, ExitReason> {
    if output == 0 || length == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(base) = allocate(state, memory, data.len()) else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    if memory.write_bytes(base, data).is_err() {
        let _ = free(state, memory, base);
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    }
    memory.write_u64(output, base).map_err(fault)?;
    memory.write_u32(length, data.len() as u32).map_err(fault)?;
    Ok(1)
}

fn session_blob(wide: bool) -> Vec<u8> {
    let name = if wide {
        wide_bytes("Console")
    } else {
        narrow_bytes("Console")
    };
    let mut bytes = vec![0u8; 24];
    bytes[0..4].copy_from_slice(&SESSION_ID.to_le_bytes());
    let name_offset = bytes.len();
    bytes.extend_from_slice(&name);
    bytes[8..16].copy_from_slice(&(0x1000_0000u64 + name_offset as u64).to_le_bytes());
    bytes[16..20].copy_from_slice(&WTS_ACTIVE.to_le_bytes());
    bytes
}

fn process_blob(state: &ServicesState, wide: bool) -> Vec<u8> {
    let mut bytes = vec![0u8; 24];
    bytes[0..4].copy_from_slice(&state.process_id.to_le_bytes());
    bytes[4..8].copy_from_slice(&SESSION_ID.to_le_bytes());
    let name = if wide {
        wide_bytes("xenora-guest.exe")
    } else {
        narrow_bytes("xenora-guest.exe")
    };
    let offset = bytes.len();
    bytes.extend_from_slice(&name);
    bytes[8..16].copy_from_slice(&(0x2000_0000u64 + offset as u64).to_le_bytes());
    bytes
}

/// Implementations behind the generated adapters. The private heap and the
/// notification set stay with the module; the adapters only read the
/// documented Win64 arguments and place the typed result.
pub(crate) mod handlers {
    use super::*;
    use crate::runtime::ServiceContext;

    fn enumerate_sessions(
        context: &mut ServiceContext<'_>,
        reserved: u32,
        version: u32,
        sessions: u64,
        count: u64,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        // Server, reserved, version, session-info array, count.
        if sessions == 0 || count == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        if reserved != 0 || version != 1 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        let Some(base) = allocate(context.state, context.memory, 256) else {
            return context
                .state
                .fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, false);
        };
        let mut blob = session_blob(wide);
        if blob.len() > 256 {
            let _ = free(context.state, context.memory, base);
            return context
                .state
                .fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, false);
        }
        let name_offset = 24u64;
        blob[8..16].copy_from_slice(&(base + name_offset).to_le_bytes());
        if context.memory.write_bytes(base, &blob).is_err() {
            let _ = free(context.state, context.memory, base);
            return context
                .state
                .fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, false);
        }
        context.memory.write_u64(sessions, base).map_err(fault)?;
        context.memory.write_u32(count, 1).map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn wts_enumerate_sessions_w(
        context: &mut ServiceContext<'_>,
        _server: u64,
        reserved: u32,
        version: u32,
        sessions: u64,
        count: u64,
    ) -> Result<bool, ExitReason> {
        enumerate_sessions(context, reserved, version, sessions, count, true)
    }

    pub(crate) fn wts_enumerate_sessions_a(
        context: &mut ServiceContext<'_>,
        _server: u64,
        reserved: u32,
        version: u32,
        sessions: u64,
        count: u64,
    ) -> Result<bool, ExitReason> {
        enumerate_sessions(context, reserved, version, sessions, count, false)
    }

    fn enumerate_processes(
        context: &mut ServiceContext<'_>,
        reserved: u32,
        version: u32,
        info: u64,
        count: u64,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        if info == 0 || count == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        if reserved != 0 || version != 1 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        let Some(base) = allocate(context.state, context.memory, 128) else {
            return context
                .state
                .fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, false);
        };
        let mut blob = process_blob(context.state, wide);
        if blob.len() > 128 {
            let _ = free(context.state, context.memory, base);
            return context
                .state
                .fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, false);
        }
        blob[8..16].copy_from_slice(&(base + 24).to_le_bytes());
        if context.memory.write_bytes(base, &blob).is_err() {
            let _ = free(context.state, context.memory, base);
            return context
                .state
                .fail(context.teb, ERROR_NOT_ENOUGH_MEMORY, false);
        }
        context.memory.write_u64(info, base).map_err(fault)?;
        context.memory.write_u32(count, 1).map_err(fault)?;
        Ok(true)
    }

    pub(crate) fn wts_enumerate_processes_w(
        context: &mut ServiceContext<'_>,
        _server: u64,
        reserved: u32,
        version: u32,
        info: u64,
        count: u64,
    ) -> Result<bool, ExitReason> {
        enumerate_processes(context, reserved, version, info, count, true)
    }

    pub(crate) fn wts_enumerate_processes_a(
        context: &mut ServiceContext<'_>,
        _server: u64,
        reserved: u32,
        version: u32,
        info: u64,
        count: u64,
    ) -> Result<bool, ExitReason> {
        enumerate_processes(context, reserved, version, info, count, false)
    }

    fn query_session_information(
        context: &mut ServiceContext<'_>,
        session: u32,
        info_class: u32,
        buffer: u64,
        bytes: u64,
        wide: bool,
    ) -> Result<bool, ExitReason> {
        if buffer == 0 || bytes == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        if session != SESSION_ID {
            context.memory.write_u64(buffer, 0).map_err(fault)?;
            context.memory.write_u32(bytes, 0).map_err(fault)?;
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        let data: Vec<u8> = match info_class {
            WTS_INITIAL_PROGRAM
            | WTS_APPLICATION_NAME
            | WTS_WORKING_DIRECTORY
            | WTS_OEM_ID
            | WTS_CLIENT_DIRECTORY => {
                if wide {
                    wide_bytes("")
                } else {
                    narrow_bytes("")
                }
            }
            WTS_WIN_STATION_NAME => {
                if wide {
                    wide_bytes("Console")
                } else {
                    narrow_bytes("Console")
                }
            }
            WTS_USER_NAME => {
                let name = user_name(context.state);
                if wide {
                    wide_bytes(&name)
                } else {
                    narrow_bytes(&name)
                }
            }
            WTS_DOMAIN_NAME => {
                let name = domain_name(context.state);
                if wide {
                    wide_bytes(&name)
                } else {
                    narrow_bytes(&name)
                }
            }
            WTS_CLIENT_NAME => {
                if wide {
                    wide_bytes("")
                } else {
                    narrow_bytes("")
                }
            }
            WTS_CONNECT_STATE => WTS_ACTIVE.to_le_bytes().to_vec(),
            WTS_SESSION_ID => SESSION_ID.to_le_bytes().to_vec(),
            WTS_CLIENT_PROTOCOL_TYPE => 0u16.to_le_bytes().to_vec(),
            _ => {
                context.memory.write_u64(buffer, 0).map_err(fault)?;
                context.memory.write_u32(bytes, 0).map_err(fault)?;
                return context
                    .state
                    .fail(context.teb, ERROR_INVALID_PARAMETER, false);
            }
        };
        let value = write_result(
            context.state,
            context.teb,
            context.memory,
            buffer,
            bytes,
            &data,
        )?;
        Ok(value != 0)
    }

    pub(crate) fn wts_query_session_information_w(
        context: &mut ServiceContext<'_>,
        _server: u64,
        session: u32,
        info_class: u32,
        buffer: u64,
        bytes: u64,
    ) -> Result<bool, ExitReason> {
        query_session_information(context, session, info_class, buffer, bytes, true)
    }

    pub(crate) fn wts_query_session_information_a(
        context: &mut ServiceContext<'_>,
        _server: u64,
        session: u32,
        info_class: u32,
        buffer: u64,
        bytes: u64,
    ) -> Result<bool, ExitReason> {
        query_session_information(context, session, info_class, buffer, bytes, false)
    }

    /// `WTSFreeMemory` returns no value; a block it never issued fails with
    /// ERROR_INVALID_PARAMETER.
    pub(crate) fn wts_free_memory(
        context: &mut ServiceContext<'_>,
        memory: u64,
    ) -> Result<(), ExitReason> {
        if memory == 0 {
            return Ok(());
        }
        if !free(context.state, context.memory, memory) {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, ());
        }
        Ok(())
    }

    pub(crate) fn wts_register_session_notification(
        context: &mut ServiceContext<'_>,
        window: u64,
        flags: u32,
    ) -> Result<bool, ExitReason> {
        if window == 0 || flags > NOTIFY_FOR_ALL_SESSIONS {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        if !wts(context.state).notifications.insert(window) {
            return context.state.fail(context.teb, ERROR_ACCESS_DENIED, false);
        }
        Ok(true)
    }

    pub(crate) fn wts_un_register_session_notification(
        context: &mut ServiceContext<'_>,
        window: u64,
    ) -> Result<bool, ExitReason> {
        if !wts(context.state).notifications.remove(&window) {
            return context.state.fail(context.teb, ERROR_INVALID_HANDLE, false);
        }
        Ok(true)
    }

    pub(crate) fn wts_get_active_console_session_id(
        _context: &mut ServiceContext<'_>,
    ) -> Result<u32, ExitReason> {
        Ok(SESSION_ID)
    }

    pub(crate) fn wts_query_user_token(
        context: &mut ServiceContext<'_>,
        session: u32,
        token: u64,
    ) -> Result<bool, ExitReason> {
        if token == 0 {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        if session != SESSION_ID {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        context.memory.write_u64(token, 0).map_err(fault)?;
        context
            .state
            .fail(context.teb, ERROR_PRIVILEGE_NOT_HELD, false)
    }
}
