// SPDX-License-Identifier: GPL-3.0-or-later

//! Process-local client identities and server context tokens. Context handle
//! attributes and UUID are the twenty-byte NDR presentation, independent of
//! the opaque native pointer that a server routine uses for its own state.

use super::binding::binding_is_live;
use crate::cpu::ExitReason;
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
use crate::services::ServicesState;
use std::collections::BTreeMap;

const INVALID_BINDING: u32 = 1702;
const INVALID_ARG: u32 = 87;
const OUT_OF_RESOURCES: u32 = 1721;
const DAMAGED: u32 = 1777;
const MISMATCH: u32 = 1778;
const MAX_CONTEXTS: usize = 1024;
type Wire = [u8; 20];

#[derive(Clone, Copy)]
struct Client {
    binding: u64,
    wire: Wire,
}

#[derive(Default)]
pub(crate) struct ContextState {
    next: u64,
    clients: BTreeMap<u64, Client>,
    servers: BTreeMap<(u64, Wire), u64>,
}

impl ContextState {
    fn next_id(&mut self) -> Result<u64, u32> {
        self.next = self.next.checked_add(1).ok_or(OUT_OF_RESOURCES)?;
        if self.next >= 0x1000_0000 {
            return Err(OUT_OF_RESOURCES);
        }
        Ok(self.next)
    }

    fn install_client(&mut self, binding: u64, old: u64, wire: Wire) -> Result<u64, u32> {
        if old != 0 {
            let previous = self.clients.get(&old).ok_or(DAMAGED)?;
            if previous.binding != binding {
                return Err(MISMATCH);
            }
            if previous.wire == wire {
                return Ok(old);
            }
        }
        if wire == [0; 20] {
            if let Some(previous) = self.clients.remove(&old) {
                self.servers.remove(&(binding, previous.wire));
            }
            return Ok(0);
        }
        validate_wire(&wire)?;
        if self.clients.len() >= MAX_CONTEXTS && old == 0 {
            return Err(OUT_OF_RESOURCES);
        }
        let handle = 0x5250_4300_0000_0000 | self.next_id()?;
        if let Some(previous) = self.clients.remove(&old)
            && !self
                .clients
                .values()
                .any(|client| client.binding == binding && client.wire == previous.wire)
        {
            self.servers.remove(&(binding, previous.wire));
        }
        self.clients.insert(handle, Client { binding, wire });
        Ok(handle)
    }

    fn server_wire(&mut self, binding: u64, server_value: u64) -> Result<Wire, u32> {
        if server_value == 0 {
            return Ok([0; 20]);
        }
        if let Some((&(_, wire), _)) = self
            .servers
            .iter()
            .find(|((owner, _), value)| *owner == binding && **value == server_value)
        {
            return Ok(wire);
        }
        if self.servers.len() >= MAX_CONTEXTS {
            return Err(OUT_OF_RESOURCES);
        }
        let serial = self.next_id()?;
        let mut wire = [0; 20];
        // An original deterministic, process-local version-4-shaped identifier.
        // The unique counter is sufficient for this bounded synthetic registry.
        wire[4..12].copy_from_slice(&serial.to_le_bytes());
        wire[11] = 0x40;
        wire[12] = 0x80;
        wire[16..20].copy_from_slice(&(serial as u32).to_be_bytes());
        self.servers.insert((binding, wire), server_value);
        Ok(wire)
    }
}

fn validate_wire(wire: &Wire) -> Result<(), u32> {
    if wire[..4] != [0; 4] || (wire[4..] == [0; 16] && *wire != [0; 20]) {
        return Err(DAMAGED);
    }
    Ok(())
}

pub(super) fn client_binding(state: &ServicesState, handle: u64) -> Result<u64, u32> {
    let binding = state
        .rpc_context
        .lock()
        .expect("RPC contexts")
        .clients
        .get(&handle)
        .ok_or(DAMAGED)?
        .binding;
    if !binding_is_live(state, binding) {
        return Err(INVALID_BINDING);
    }
    Ok(binding)
}

pub(super) fn client_wire(state: &ServicesState, binding: u64, handle: u64) -> Result<Wire, u32> {
    if handle == 0 {
        return Ok([0; 20]);
    }
    if client_binding(state, handle)? != binding {
        return Err(MISMATCH);
    }
    let guard = state.rpc_context.lock().expect("RPC contexts");
    Ok(guard.clients.get(&handle).ok_or(DAMAGED)?.wire)
}

pub(super) fn server_value(state: &ServicesState, binding: u64, wire: Wire) -> Result<u64, u32> {
    if wire == [0; 20] {
        return Ok(0);
    }
    let guard = state.rpc_context.lock().expect("RPC contexts");
    guard.servers.get(&(binding, wire)).copied().ok_or(DAMAGED)
}

pub(super) fn server_wire(state: &ServicesState, binding: u64, value: u64) -> Result<Wire, u32> {
    state
        .rpc_context
        .lock()
        .expect("RPC contexts")
        .server_wire(binding, value)
}

pub(super) fn install_client(
    state: &ServicesState,
    binding: u64,
    old: u64,
    wire: Wire,
) -> Result<u64, u32> {
    if !binding_is_live(state, binding) {
        return Err(INVALID_BINDING);
    }
    state
        .rpc_context
        .lock()
        .expect("RPC contexts")
        .install_client(binding, old, wire)
}

fn fault(status: u32) -> ExitReason {
    ExitReason::ServiceRaised(status)
}

fn memory_error(_: crate::memory::MemoryError) -> ExitReason {
    fault(INVALID_ARG)
}

fn read_wire(memory: &GuestMemory, address: u64, drep: u32) -> Result<Wire, ExitReason> {
    let mut wire = [0; 20];
    memory
        .read_bytes(address, &mut wire)
        .map_err(memory_error)?;
    match drep {
        0x10 => {}
        0 => {
            wire[0..4].reverse();
            wire[4..8].reverse();
            wire[8..10].reverse();
            wire[10..12].reverse();
        }
        _ => return Err(fault(INVALID_ARG)),
    }
    validate_wire(&wire).map_err(fault)?;
    Ok(wire)
}

pub(crate) fn ndrc_context_binding(
    context: &mut ServiceContext<'_>,
    handle: u64,
) -> Result<u64, ExitReason> {
    client_binding(context.state, handle).map_err(fault)
}

pub(crate) fn ndrc_context_marshall(
    context: &mut ServiceContext<'_>,
    handle: u64,
    buffer: u64,
) -> Result<(), ExitReason> {
    let wire = if handle == 0 {
        [0; 20]
    } else {
        let binding = client_binding(context.state, handle).map_err(fault)?;
        client_wire(context.state, binding, handle).map_err(fault)?
    };
    context
        .memory
        .write_bytes(buffer, &wire)
        .map_err(memory_error)
}

pub(crate) fn ndrc_context_unmarshall(
    context: &mut ServiceContext<'_>,
    handle: u64,
    binding: u64,
    buffer: u64,
    drep: u32,
) -> Result<(), ExitReason> {
    context
        .memory
        .check_write(handle, 8)
        .map_err(memory_error)?;
    let old = context.memory.read_u64(handle).map_err(memory_error)?;
    let wire = read_wire(context.memory, buffer, drep)?;
    let new = install_client(context.state, binding, old, wire).map_err(fault)?;
    context.memory.write_u64(handle, new).map_err(memory_error)
}

pub(crate) fn rpc_ss_destroy_client_context(
    context: &mut ServiceContext<'_>,
    handle: u64,
) -> Result<(), ExitReason> {
    context
        .memory
        .check_write(handle, 8)
        .map_err(memory_error)?;
    let old = context.memory.read_u64(handle).map_err(memory_error)?;
    if old != 0
        && context
            .state
            .rpc_context
            .lock()
            .expect("RPC contexts")
            .clients
            .remove(&old)
            .is_none()
    {
        return Err(fault(DAMAGED));
    }
    context.memory.write_u64(handle, 0).map_err(memory_error)
}

/// The documented noncontinuable RPC exception crosses the runtime's normal
/// SEH search and callback-unwind boundary.
pub(crate) fn rpc_raise_exception(_: &mut ServiceContext<'_>, code: u32) -> Result<(), ExitReason> {
    Err(fault(code))
}

pub(crate) fn rpc_exception_filter(
    _: &mut ServiceContext<'_>,
    code: u32,
) -> Result<i32, ExitReason> {
    // Microsoft RpcExceptionFilter lists the fatal exception statuses for which
    // the filter continues the search. All other errors enter the handler.
    Ok(i32::from(!matches!(
        code,
        0xc000_0005
            | 0xc000_0194
            | 0xc000_00aa
            | 0x8000_0002
            | 0xc000_0096
            | 0xc000_001d
            | 0x8000_0003
            | 0xc000_00fd
            | 0xc000_0235
            | 0xc000_0006
            | 0xc000_0420
            | 0xc000_0409
            | 0x8000_0001
            | 0xc000_02c9
    )))
}

pub(crate) fn i_rpc_map_win32_status(
    _: &mut ServiceContext<'_>,
    code: u32,
) -> Result<i32, ExitReason> {
    // Public matching winerror.h/NTSTATUS names (MS-ERREF). The contiguous
    // ranges have the same order; holes and moved members are explicit.
    let status = match code {
        0 => 0,
        1700..=1728 | 1730 | 1732..=1737 | 1739..=1771 => 0xc002_0001 + (code - 1700),
        1729 => 0xc002_0064,
        1772..=1775 | 1777..=1783 => 0xc003_0001 + (code - 1772),
        1791 => 0xc002_0049,
        1806 => 0xc002_004a,
        1817..=1823 => 0xc002_004f + (code - 1817),
        1824 => 0x4002_0056,
        1825..=1826 => 0xc002_0057 + (code - 1825),
        1827..=1832 => 0xc003_0059 + (code - 1827),
        1898..=1900 => 0xc002_004b + (code - 1898),
        1913 => 0x4002_00af,
        1914..=1915 => 0xc002_0062 + (code - 1914),
        1916..=1918 => 0xc003_005f + (code - 1916),
        5 => 0xc000_0022,
        14 | 8 => 0xc000_0017,
        87 => 0xc000_000d,
        _ => 0xc000_0001,
    };
    Ok(status as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_context_reclaims_unreferenced_server_identity() {
        let mut state = ContextState::default();
        let binding = 1;
        let previous = state.server_wire(binding, 0x1000).unwrap();
        let handle = state.install_client(binding, 0, previous).unwrap();
        let alias = state.install_client(binding, 0, previous).unwrap();
        let replacement = state.server_wire(binding, 0x2000).unwrap();
        let updated = state.install_client(binding, handle, replacement).unwrap();
        assert_ne!(updated, handle);
        assert!(!state.clients.contains_key(&handle));
        assert_eq!(state.servers.get(&(binding, previous)), Some(&0x1000));
        assert_eq!(
            state.install_client(binding, updated, replacement),
            Ok(updated)
        );
        state.install_client(binding, alias, replacement).unwrap();
        assert!(!state.servers.contains_key(&(binding, previous)));
        assert_eq!(state.servers.get(&(binding, replacement)), Some(&0x2000));
    }
}
