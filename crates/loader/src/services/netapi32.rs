// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `netapi32.dll` account, workstation and join information.
//!
//! The machine has one synthetic local user and one local group. There is no
//! domain controller, no network browser and no remote server: every NetAPI
//! buffer is allocated from a private guest heap, freed only by
//! `NetApiBufferFree`, and the enumeration calls report the single local
//! entry. The records use the public Microsoft x64 layouts and wide strings.

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError};
use std::collections::BTreeMap;

const NERR_SUCCESS: u32 = 0;
const NERR_BUF_TOO_SMALL: u32 = 2123;
const NERR_USER_NOT_FOUND: u32 = 2221;
const ERROR_INVALID_LEVEL: u32 = 124;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_NO_SUCH_DOMAIN: u32 = 1355;
const MAX_BUFFER: usize = 16 * 1024 * 1024;

const PLATFORM_ID_NT: u32 = 500;
const USER_PRIV_USER: u32 = 1;
const UF_SCRIPT: u32 = 0x0001;
const TIMEQ_FOREVER: u32 = 0xFFFF_FFFF;
const USER_MAXSTORAGE_UNLIMITED: u32 = 0xFFFF_FFFF;
const UNITS_PER_WEEK: u32 = 24 * 7;
const NETSETUP_WORKGROUP_NAME: u32 = 3;
const SV_TYPE_WORKSTATION: u32 = 0x0000_0001;
const SV_TYPE_SERVER: u32 = 0x0000_0002;
const DS_DIRECTORY_SERVICE_REQUIRED: u32 = 0x0000_0010;

#[derive(Default)]
pub(crate) struct NetApi32 {
    heap: Option<u64>,
    allocations: BTreeMap<u64, usize>,
    total: usize,
}

fn net(state: &ServicesState) -> std::sync::MutexGuard<'_, NetApi32> {
    state.netapi.lock().expect("NetAPI state")
}

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

fn allocate(state: &ServicesState, memory: &mut GuestMemory, bytes: usize) -> Option<u64> {
    if bytes == 0 {
        return None;
    }
    let mut api = net(state);
    if bytes > MAX_BUFFER || api.total.saturating_add(bytes) > MAX_BUFFER {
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

fn free(state: &ServicesState, memory: &mut GuestMemory, base: u64) -> Result<(), u32> {
    let mut api = net(state);
    let Some(size) = api.allocations.remove(&base) else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    api.total = api.total.saturating_sub(size);
    if let Some(heap) = api.heap.filter(|heap| memory.has_heap(*heap)) {
        memory.release_heap_allocation(heap, base);
    }
    Ok(())
}

/// Build a record whose pointer fields are relative offsets until the loader
/// knows the guest base address.
struct NetBlock {
    data: Vec<u8>,
    pointers: Vec<(usize, usize)>,
}

impl NetBlock {
    fn new(struct_bytes: usize) -> Self {
        Self {
            data: vec![0u8; struct_bytes],
            pointers: Vec::new(),
        }
    }

    fn u32(&mut self, at: usize, value: u32) {
        self.data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, at: usize, value: u64) {
        self.data[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn wide(&mut self, text: &str) -> usize {
        let offset = self.data.len();
        for unit in text.encode_utf16() {
            self.data.extend_from_slice(&unit.to_le_bytes());
        }
        self.data.extend_from_slice(&0u16.to_le_bytes());
        offset
    }

    fn narrow(&mut self, text: &str) -> usize {
        let offset = self.data.len();
        self.data.extend_from_slice(text.as_bytes());
        self.data.push(0);
        offset
    }

    fn pointer(&mut self, field: usize, string: usize) {
        self.pointers.push((field, string));
    }

    fn finish(self, state: &ServicesState, memory: &mut GuestMemory, out: u64) -> Result<(), u32> {
        if self.data.len() > MAX_BUFFER {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let base = allocate(state, memory, self.data.len()).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let mut data = self.data;
        for (field, string) in &self.pointers {
            let address = base + *string as u64;
            data[*field..*field + 8].copy_from_slice(&address.to_le_bytes());
        }
        if memory.write_bytes(base, &data).is_err() {
            let _ = free(state, memory, base);
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        if memory.write_u64(out, base).is_err() {
            let _ = free(state, memory, base);
            return Err(ERROR_INVALID_PARAMETER);
        }
        Ok(())
    }
}

fn read_wide(memory: &GuestMemory, address: u64, limit: usize) -> Result<String, u32> {
    if address == 0 {
        return Ok(String::new());
    }
    let mut units = Vec::new();
    for index in 0..limit {
        let unit = memory
            .read_u16(address + 2 * index as u64)
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
        if unit == 0 {
            return String::from_utf16(&units).map_err(|_| ERROR_INVALID_PARAMETER);
        }
        units.push(unit);
    }
    Err(ERROR_INVALID_PARAMETER)
}

fn computer_name(state: &ServicesState) -> String {
    state
        .environment_variable_value("COMPUTERNAME")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "XENORA".into())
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

/// A user request reaches only the one synthetic local account.
fn select_user(state: &ServicesState, requested: &str) -> Option<String> {
    let name = user_name(state);
    (requested.is_empty() || requested.eq_ignore_ascii_case(&name)).then_some(name)
}

/// Implementations behind the generated adapters. Every result is a
/// NET_API_STATUS value, and the failure contract sets the same last error.
#[allow(clippy::too_many_arguments)]
pub(crate) mod handlers {
    use super::*;
    use crate::runtime::ServiceContext;

    /// Record a NET_API_STATUS failure and return it as the result.
    fn fail(context: &mut ServiceContext<'_>, error: u32) -> Result<u32, ExitReason> {
        context.state.fail(context.teb, error, error)
    }

    pub(crate) fn net_api_buffer_allocate(
        context: &mut ServiceContext<'_>,
        bytes: u32,
        buffer: u64,
    ) -> Result<u32, ExitReason> {
        let bytes = bytes as usize;
        if bytes == 0 || buffer == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        if bytes > MAX_BUFFER {
            return fail(context, ERROR_NOT_ENOUGH_MEMORY);
        }
        let Some(base) = allocate(context.state, context.memory, bytes) else {
            return fail(context, ERROR_NOT_ENOUGH_MEMORY);
        };
        if context.memory.write_u64(buffer, base).is_err() {
            let _ = free(context.state, context.memory, base);
            return Err(fault(MemoryError::UnmappedAddress(buffer)));
        }
        Ok(NERR_SUCCESS)
    }

    pub(crate) fn net_api_buffer_free(
        context: &mut ServiceContext<'_>,
        buffer: u64,
    ) -> Result<u32, ExitReason> {
        if buffer == 0 {
            return Ok(NERR_SUCCESS);
        }
        match free(context.state, context.memory, buffer) {
            Ok(()) => Ok(NERR_SUCCESS),
            Err(error) => fail(context, error),
        }
    }

    pub(crate) fn net_api_buffer_reallocate(
        context: &mut ServiceContext<'_>,
        old_buffer: u64,
        new_bytes: u32,
        new_buffer: u64,
    ) -> Result<u32, ExitReason> {
        if new_bytes == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        let new_size = new_bytes as usize;
        if new_size > MAX_BUFFER {
            return fail(context, ERROR_NOT_ENOUGH_MEMORY);
        }
        let old = old_buffer;
        if old == 0 {
            let Some(base) = allocate(context.state, context.memory, new_size) else {
                return fail(context, ERROR_NOT_ENOUGH_MEMORY);
            };
            if context.memory.write_u64(new_buffer, base).is_err() {
                let _ = free(context.state, context.memory, base);
                return Err(fault(MemoryError::UnmappedAddress(new_buffer)));
            }
            return Ok(NERR_SUCCESS);
        }
        let old_size = net(context.state).allocations.get(&old).copied();
        let Some(old_size) = old_size else {
            return fail(context, ERROR_INVALID_PARAMETER);
        };
        if new_size == 0 {
            let _ = free(context.state, context.memory, old);
            if context.memory.write_u64(new_buffer, 0).is_err() {
                return Err(fault(MemoryError::UnmappedAddress(new_buffer)));
            }
            return Ok(NERR_SUCCESS);
        }
        let Some(base) = allocate(context.state, context.memory, new_size) else {
            return fail(context, ERROR_NOT_ENOUGH_MEMORY);
        };
        let copy = old_size.min(new_size);
        let mut bytes = vec![0; copy];
        if context.memory.read_bytes(old, &mut bytes).is_err()
            || context.memory.write_bytes(base, &bytes).is_err()
        {
            let _ = free(context.state, context.memory, base);
            return fail(context, ERROR_NOT_ENOUGH_MEMORY);
        }
        let _ = free(context.state, context.memory, old);
        if context.memory.write_u64(new_buffer, base).is_err() {
            let _ = free(context.state, context.memory, base);
            return Err(fault(MemoryError::UnmappedAddress(new_buffer)));
        }
        Ok(NERR_SUCCESS)
    }

    pub(crate) fn net_api_buffer_size(
        context: &mut ServiceContext<'_>,
        buffer: u64,
        bytes: u64,
    ) -> Result<u32, ExitReason> {
        if bytes == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        let Some(size) = net(context.state).allocations.get(&buffer).copied() else {
            return fail(context, ERROR_INVALID_PARAMETER);
        };
        context
            .memory
            .write_u32(bytes, size as u32)
            .map_err(fault)?;
        Ok(NERR_SUCCESS)
    }

    pub(crate) fn net_wksta_get_info(
        context: &mut ServiceContext<'_>,
        _server: u64,
        level: u32,
        output: u64,
    ) -> Result<u32, ExitReason> {
        if level == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        let computer = computer_name(context.state);
        let user = user_name(context.state);
        let domain = domain_name(context.state);
        let mut block = match level {
            100 => NetBlock::new(24),
            101 => NetBlock::new(56),
            102 => NetBlock::new(64),
            _ => return fail(context, ERROR_INVALID_LEVEL),
        };
        block.u32(0, PLATFORM_ID_NT);
        block.u32(4, 10);
        block.u32(8, 0);
        if level >= 101 {
            let lan = block.wide("");
            block.pointer(16, lan);
            let name = block.wide(&computer);
            block.pointer(24, name);
            let user_at = block.wide(&user);
            block.pointer(32, user_at);
            let group = block.wide(&domain);
            block.pointer(40, group);
            block.u32(48, 10);
            block.u32(52, 0);
            if level == 102 {
                let domain_at = block.wide(&domain);
                block.pointer(56, domain_at);
            }
        } else {
            let lan = block.wide("");
            block.pointer(16, lan);
        }
        match block.finish(context.state, context.memory, output) {
            Ok(()) => Ok(NERR_SUCCESS),
            Err(error) => fail(context, error),
        }
    }

    pub(crate) fn net_server_get_info(
        context: &mut ServiceContext<'_>,
        _server: u64,
        level: u32,
        output: u64,
    ) -> Result<u32, ExitReason> {
        if level == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        let name = computer_name(context.state);
        let mut block = match level {
            100 => NetBlock::new(16),
            101 => NetBlock::new(40),
            _ => return fail(context, ERROR_INVALID_LEVEL),
        };
        block.u32(0, PLATFORM_ID_NT);
        let name_at = block.wide(&name);
        block.pointer(8, name_at);
        if level == 101 {
            block.u32(16, 10);
            block.u32(20, 0);
            block.u32(24, SV_TYPE_WORKSTATION | SV_TYPE_SERVER);
            let comment = block.wide("Xenora synthetic workstation");
            block.pointer(32, comment);
        }
        match block.finish(context.state, context.memory, output) {
            Ok(()) => Ok(NERR_SUCCESS),
            Err(error) => fail(context, error),
        }
    }

    pub(crate) fn net_user_get_info(
        context: &mut ServiceContext<'_>,
        _server: u64,
        requested: u64,
        level: u32,
        output: u64,
    ) -> Result<u32, ExitReason> {
        let requested = match read_wide(context.memory, requested, 256) {
            Ok(name) => name,
            Err(_) => return fail(context, ERROR_INVALID_PARAMETER),
        };
        let Some(user) = select_user(context.state, &requested) else {
            if output != 0 {
                context.memory.write_u64(output, 0).map_err(fault)?;
            }
            return fail(context, NERR_USER_NOT_FOUND);
        };
        if output == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        let mut block = match level {
            0 => NetBlock::new(8),
            1 => NetBlock::new(56),
            2 => NetBlock::new(160),
            10 => NetBlock::new(32),
            20 => NetBlock::new(32),
            _ => return fail(context, ERROR_INVALID_LEVEL),
        };
        match level {
            0 => {
                let name = block.wide(&user);
                block.pointer(0, name);
            }
            1 => {
                let name = block.wide(&user);
                block.pointer(0, name);
                let password = block.wide("");
                block.pointer(8, password);
                block.u32(16, 0);
                block.u32(20, USER_PRIV_USER);
                let home = block.wide("");
                block.pointer(24, home);
                let comment = block.wide("");
                block.pointer(32, comment);
                block.u32(40, UF_SCRIPT);
                let script = block.wide("");
                block.pointer(48, script);
            }
            2 => {
                let name = block.wide(&user);
                block.pointer(0, name);
                let password = block.wide("");
                block.pointer(8, password);
                block.u32(16, 0);
                block.u32(20, USER_PRIV_USER);
                let home = block.wide("");
                block.pointer(24, home);
                let comment = block.wide("");
                block.pointer(32, comment);
                block.u32(40, UF_SCRIPT);
                let script = block.wide("");
                block.pointer(48, script);
                block.u32(56, 0); // auth flags
                let full = block.wide(&user);
                block.pointer(64, full);
                let user_comment = block.wide("");
                block.pointer(72, user_comment);
                let parameters = block.wide("");
                block.pointer(80, parameters);
                let workstations = block.wide("");
                block.pointer(88, workstations);
                block.u64(96, 0);
                block.u64(104, 0);
                block.u32(112, TIMEQ_FOREVER);
                block.u32(116, USER_MAXSTORAGE_UNLIMITED);
                block.u32(120, UNITS_PER_WEEK);
                block.u64(128, 0); // logon_hours
                block.u32(136, 0);
                block.u32(140, 0);
                let server = block.wide("");
                block.pointer(144, server);
                block.u32(152, 0);
                block.u32(156, 65001);
            }
            10 => {
                let name = block.wide(&user);
                block.pointer(0, name);
                let comment = block.wide("");
                block.pointer(8, comment);
                let user_comment = block.wide("");
                block.pointer(16, user_comment);
                let full = block.wide(&user);
                block.pointer(24, full);
            }
            20 => {
                let name = block.wide(&user);
                block.pointer(0, name);
                let full = block.wide(&user);
                block.pointer(8, full);
                let comment = block.wide("");
                block.pointer(16, comment);
                block.u32(24, UF_SCRIPT);
                block.u32(28, 1000);
            }
            _ => unreachable!(),
        }
        match block.finish(context.state, context.memory, output) {
            Ok(()) => Ok(NERR_SUCCESS),
            Err(error) => fail(context, error),
        }
    }

    pub(crate) fn net_user_enum(
        context: &mut ServiceContext<'_>,
        _server: u64,
        level: u32,
        _filter: u32,
        output: u64,
        pref: u32,
        entries_read: u64,
        total_entries: u64,
        resume: u64,
    ) -> Result<u32, ExitReason> {
        if output == 0 || entries_read == 0 || total_entries == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        if level > 1 {
            return fail(context, ERROR_INVALID_LEVEL);
        }
        let user = user_name(context.state);
        let mut block = NetBlock::new(8);
        let mut fields = if level == 0 {
            NetBlock::new(8)
        } else {
            NetBlock::new(56)
        };
        let name = fields.wide(&user);
        if level == 0 {
            fields.pointer(0, name);
        } else {
            fields.pointer(0, name);
            let password = fields.wide("");
            fields.pointer(8, password);
            fields.u32(16, 0);
            fields.u32(20, USER_PRIV_USER);
            let home = fields.wide("");
            fields.pointer(24, home);
            let comment = fields.wide("");
            fields.pointer(32, comment);
            fields.u32(40, UF_SCRIPT);
            let script = fields.wide("");
            fields.pointer(48, script);
        }
        let struct_offset = block.data.len();
        block.data.extend_from_slice(&fields.data);
        block.pointer(0, struct_offset);
        // Resolve nested pointers relative to the outer block.
        for (field, string) in fields.pointers {
            block.pointer(struct_offset + field, struct_offset + string);
        }
        let needed = block.data.len();
        if pref != u32::MAX && needed > pref as usize {
            return fail(context, NERR_BUF_TOO_SMALL);
        }
        if let Err(error) = block.finish(context.state, context.memory, output) {
            return fail(context, error);
        }
        context.memory.write_u32(entries_read, 1).map_err(fault)?;
        context.memory.write_u32(total_entries, 1).map_err(fault)?;
        if resume != 0 {
            context.memory.write_u32(resume, 0).map_err(fault)?;
        }
        Ok(NERR_SUCCESS)
    }

    pub(crate) fn net_local_group_enum(
        context: &mut ServiceContext<'_>,
        _server: u64,
        level: u32,
        output: u64,
        pref: u32,
        entries_read: u64,
        total_entries: u64,
        resume: u64,
    ) -> Result<u32, ExitReason> {
        if output == 0 || entries_read == 0 || total_entries == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        if level > 1 {
            return fail(context, ERROR_INVALID_LEVEL);
        }
        let mut block = NetBlock::new(8);
        let mut fields = NetBlock::new(if level == 0 { 8 } else { 16 });
        let name = fields.wide("Users");
        fields.pointer(0, name);
        if level == 1 {
            let comment = fields.wide("Users are prevented from making system-wide changes.");
            fields.pointer(8, comment);
        }
        let offset = block.data.len();
        block.data.extend_from_slice(&fields.data);
        block.pointer(0, offset);
        for (field, string) in fields.pointers {
            block.pointer(offset + field, offset + string);
        }
        let needed = block.data.len();
        if pref != u32::MAX && needed > pref as usize {
            return fail(context, NERR_BUF_TOO_SMALL);
        }
        if let Err(error) = block.finish(context.state, context.memory, output) {
            return fail(context, error);
        }
        context.memory.write_u32(entries_read, 1).map_err(fault)?;
        context.memory.write_u32(total_entries, 1).map_err(fault)?;
        if resume != 0 {
            context.memory.write_u32(resume, 0).map_err(fault)?;
        }
        Ok(NERR_SUCCESS)
    }

    pub(crate) fn net_share_enum(
        context: &mut ServiceContext<'_>,
        _server: u64,
        _level: u32,
        output: u64,
        _pref: u32,
        entries_read: u64,
        total_entries: u64,
        resume: u64,
    ) -> Result<u32, ExitReason> {
        if output == 0 || entries_read == 0 || total_entries == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        // No share is published by the synthetic machine.
        context.memory.write_u64(output, 0).map_err(fault)?;
        context.memory.write_u32(entries_read, 0).map_err(fault)?;
        context.memory.write_u32(total_entries, 0).map_err(fault)?;
        if resume != 0 {
            context.memory.write_u32(resume, 0).map_err(fault)?;
        }
        Ok(NERR_SUCCESS)
    }

    pub(crate) fn net_get_join_information(
        context: &mut ServiceContext<'_>,
        _server: u64,
        name_buffer: u64,
        buffer_type: u64,
    ) -> Result<u32, ExitReason> {
        if name_buffer == 0 || buffer_type == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        let domain = domain_name(context.state);
        let mut block = NetBlock::new(0);
        block.wide(&domain);
        if let Err(error) = block.finish(context.state, context.memory, name_buffer) {
            return fail(context, error);
        }
        context
            .memory
            .write_u32(buffer_type, NETSETUP_WORKGROUP_NAME)
            .map_err(fault)?;
        Ok(NERR_SUCCESS)
    }

    pub(crate) fn net_statistics_get(
        context: &mut ServiceContext<'_>,
        server: u64,
        service: u64,
        level: u32,
        _options: u32,
        buffer: u64,
    ) -> Result<u32, ExitReason> {
        if server == 0 || level != 0 || buffer == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        let service = match read_wide(context.memory, service, 256) {
            Ok(name) => name,
            Err(_) => return fail(context, ERROR_INVALID_PARAMETER),
        };
        if !service.eq_ignore_ascii_case("LanmanWorkstation") {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        // The public STAT_WORKSTATION_0 record is 584 bytes on x64.
        let mut block = NetBlock::new(584);
        block.u64(0, 0);
        if let Err(error) = block.finish(context.state, context.memory, buffer) {
            return fail(context, error);
        }
        Ok(NERR_SUCCESS)
    }

    fn ds_get_dc_name(
        context: &mut ServiceContext<'_>,
        wide: bool,
        _computer: u64,
        domain: u64,
        _guid: u64,
        _site: u64,
        _flags: u32,
        output: u64,
    ) -> Result<u32, ExitReason> {
        if output == 0 {
            return fail(context, ERROR_INVALID_PARAMETER);
        }
        let requested = if wide {
            read_wide(context.memory, domain, 256)
        } else {
            let mut bytes = Vec::new();
            for index in 0..256 {
                let byte = context
                    .memory
                    .read_u8(domain + index as u64)
                    .map_err(fault)?;
                if byte == 0 {
                    break;
                }
                bytes.push(byte);
            }
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        };
        let requested = match requested {
            Ok(value) => value,
            Err(_) => return fail(context, ERROR_INVALID_PARAMETER),
        };
        let domain = if requested.is_empty() {
            domain_name(context.state)
        } else {
            requested
        };
        if domain.eq_ignore_ascii_case("WORKGROUP") {
            context.memory.write_u64(output, 0).map_err(fault)?;
            return fail(context, ERROR_NO_SUCH_DOMAIN);
        }
        let _ = DS_DIRECTORY_SERVICE_REQUIRED;
        let mut block = NetBlock::new(64);
        let account = format!("\\\\{}", domain.to_ascii_uppercase());
        let dc = if wide {
            block.wide(&account)
        } else {
            block.narrow(&account)
        };
        block.pointer(0, dc);
        let address = if wide {
            block.wide("\\\\10.0.0.1")
        } else {
            block.narrow("\\\\10.0.0.1")
        };
        block.pointer(8, address);
        block.u32(16, 1);
        let name = if wide {
            block.wide(&domain)
        } else {
            block.narrow(&domain)
        };
        block.pointer(24, name);
        let forest = if wide {
            block.wide(&domain)
        } else {
            block.narrow(&domain)
        };
        block.pointer(32, forest);
        let host = if wide {
            block.wide(&format!("{}.xenora.local", domain.to_ascii_lowercase()))
        } else {
            block.narrow(&format!("{}.xenora.local", domain.to_ascii_lowercase()))
        };
        block.pointer(56, host);
        match block.finish(context.state, context.memory, output) {
            Ok(()) => Ok(NERR_SUCCESS),
            Err(error) => fail(context, error),
        }
    }

    pub(crate) fn ds_get_dc_name_w(
        context: &mut ServiceContext<'_>,
        computer: u64,
        domain: u64,
        guid: u64,
        site: u64,
        flags: u32,
        output: u64,
    ) -> Result<u32, ExitReason> {
        ds_get_dc_name(context, true, computer, domain, guid, site, flags, output)
    }

    pub(crate) fn ds_get_dc_name_a(
        context: &mut ServiceContext<'_>,
        computer: u64,
        domain: u64,
        guid: u64,
        site: u64,
        flags: u32,
        output: u64,
    ) -> Result<u32, ExitReason> {
        ds_get_dc_name(context, false, computer, domain, guid, site, flags, output)
    }
}
