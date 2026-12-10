// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded Win64 counted strings and native loader/runtime ABI.

use std::cmp::Ordering;

use crate::cpu::ExitReason;
use crate::import_table::ImportName;
use crate::memory::{GuestMemory, MemoryError, PROCESS_HEAP};
use crate::runtime::ServiceContext;
use crate::services::modules::ModuleServiceContext;

use crate::services::sysinfo::{
    GUEST_OS_BUILD as OS_BUILD, GUEST_OS_MAJOR as OS_MAJOR, GUEST_OS_MINOR as OS_MINOR,
    GUEST_OS_PLATFORM as OS_PLATFORM,
};

const SUCCESS: u32 = 0;
const ACCESS_VIOLATION: u32 = 0xc000_0005;
const INVALID_HANDLE: u32 = 0xc000_0008;
const INVALID_PARAMETER: u32 = 0xc000_000d;
const NO_MEMORY: u32 = 0xc000_0017;
const BUFFER_OVERFLOW: u32 = 0x8000_0005;
const DLL_NOT_FOUND: u32 = 0xc000_0135;
const PROCEDURE_NOT_FOUND: u32 = 0xc000_007a;
const NOT_SUPPORTED: u32 = 0xc000_00bb;
const REVISION_MISMATCH: u32 = 0xc000_0059;

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

fn read_version(memory: &GuestMemory, pointer: u64, size: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0; size];
    memory.read_bytes(pointer, &mut bytes).ok()?;
    Some(bytes)
}

pub fn rtl_get_version(context: &mut ServiceContext<'_>, pointer: u64) -> Result<u32, ExitReason> {
    let Ok(size) = context.memory.read_u32(pointer) else {
        return Ok(ACCESS_VIOLATION);
    };
    if size != 276 && size != 284 {
        return Ok(INVALID_PARAMETER);
    }
    let mut bytes = vec![0; size as usize];
    for (index, field) in [size, OS_MAJOR, OS_MINOR, OS_BUILD, OS_PLATFORM]
        .into_iter()
        .enumerate()
    {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&field.to_le_bytes());
    }
    if size == 284 {
        bytes[282] = 1; // VER_NT_WORKSTATION.
    }
    Ok(if context.memory.write_bytes(pointer, &bytes).is_ok() {
        SUCCESS
    } else {
        ACCESS_VIOLATION
    })
}

fn version_comparison(actual: u32, requested: u32, condition: u64) -> bool {
    match condition {
        1 => actual == requested,
        2 => actual > requested,
        3 => actual >= requested,
        4 => actual < requested,
        5 => actual <= requested,
        _ => false,
    }
}

/// Version components are ordered lexicographically. The first ordering
/// condition takes precedence over lower conflicting conditions. Leading
/// equality-only fields still permit an ordering condition on a lower field.
fn version_hierarchy(fields: impl IntoIterator<Item = (u32, u32, u64)>) -> Result<bool, u32> {
    let mut ordering = None;
    let mut decision = None;
    for (actual, requested, condition) in fields {
        if !(1..=5).contains(&condition) {
            return Err(INVALID_PARAMETER);
        }
        if decision.is_some() {
            continue;
        }
        if condition != 1 && ordering.is_none() {
            ordering = Some(condition);
        }
        let effective = ordering.unwrap_or(condition);
        if actual != requested {
            decision = Some(version_comparison(actual, requested, effective));
        }
    }
    Ok(decision.unwrap_or(!matches!(ordering, Some(2 | 4))))
}

pub fn rtl_verify_version_info(
    context: &mut ServiceContext<'_>,
    pointer: u64,
    types: u32,
    conditions: u64,
) -> Result<u32, ExitReason> {
    let Ok(size) = context.memory.read_u32(pointer) else {
        return Ok(ACCESS_VIOLATION);
    };
    if size != 284 || types == 0 || types & !0xff != 0 {
        return Ok(INVALID_PARAMETER);
    }
    let Some(bytes) = read_version(context.memory, pointer, 284) else {
        return Ok(ACCESS_VIOLATION);
    };
    let dword = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let word = |at| u32::from(u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()));
    let condition = |index: u32| (conditions >> (index * 3)) & 7;
    // Microsoft Learn VerifyVersionInfoW, Remarks: higher ordering
    // comparisons supersede conflicting lower version conditions.
    let version = [
        (1, OS_MAJOR, dword(4)),
        (0, OS_MINOR, dword(8)),
        (5, 0, word(276)),
        (4, 0, word(278)),
    ]
    .into_iter()
    .filter(|(index, _, _)| types & (1 << index) != 0)
    .map(|(index, actual, requested)| (actual, requested, condition(index)));
    match version_hierarchy(version) {
        Ok(true) => {}
        Ok(false) => return Ok(REVISION_MISMATCH),
        Err(status) => return Ok(status),
    }
    for (index, actual, requested) in [
        (2, OS_BUILD, dword(12)),
        (3, OS_PLATFORM, dword(16)),
        (7, 1, u32::from(bytes[282])),
    ] {
        if types & (1 << index) != 0 {
            let op = condition(index);
            if !(1..=5).contains(&op) {
                return Ok(INVALID_PARAMETER);
            }
            if !version_comparison(actual, requested, op) {
                return Ok(REVISION_MISMATCH);
            }
        }
    }
    if types & 0x40 != 0 {
        let matches = match condition(6) {
            6 => word(280) == 0,
            7 => false, // No suite bits are set in this profile.
            _ => return Ok(INVALID_PARAMETER),
        };
        if !matches {
            return Ok(REVISION_MISMATCH);
        }
    }
    Ok(SUCCESS)
}

pub fn rtl_nt_status_to_dos_error(
    _context: &mut ServiceContext<'_>,
    status: u32,
) -> Result<u32, ExitReason> {
    // Values from the Microsoft [MS-ERREF] NTSTATUS and Win32 error
    // tables. These are bounded semantic mappings for the guest service
    // surface, not a copy of Windows' private conversion table.
    // See https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-erref/
    // and https://learn.microsoft.com/en-us/windows/win32/debug/system-error-codes.
    // FACILITY_NT_BIT marks HRESULTs containing an NTSTATUS and
    // FACILITY_WIN32 carries the underlying Win32 code directly.
    let status = status & !0x1000_0000;
    Ok(match status {
        0 => 0,
        0x103 => 997, // STATUS_PENDING
        0x102 => 1460,
        0x8000_0005 => 234,
        0x8000_0006 => 18,
        0xc000_0001 => 31,
        0xc000_0002 => 1,
        0xc000_0003 => 87,
        0xc000_0004 => 24,
        0xc000_0005 => 998,
        0xc000_0008 => 6,
        0xc000_000d => 87,
        0xc000_000f => 2,
        0xc000_0011 => 38,
        0xc000_0017 => 8,
        0xc000_0018 => 487,
        0xc000_0019 => 487,
        0xc000_0022 => 5,
        0xc000_0023 => 122,
        0xc000_0033 => 123,
        0xc000_0034 => 2,
        0xc000_0035 => 183,
        0xc000_003a => 3,
        0xc000_003e => 23,
        0xc000_0043 => 32,
        0xc000_0044 => 1816,
        0xc000_0045 => 87,
        0xc000_0054 => 33,
        0xc000_0059 => 1306,
        0xc000_0061 => 1314,
        0xc000_007a => 127,
        0xc000_007b => 193,
        0xc000_009a => 1450,
        0xc000_00a0 => 487,
        0xc000_00a2 => 19,
        0xc000_00ba => 5,
        0xc000_00bb => 50,
        0xc000_0101 => 145,
        0xc000_010a => 5,
        0xc000_0120 => 995,
        0xc000_0135 => 126,
        0xc000_0139 => 127,
        0xc000_0142 => 1114,
        0xc000_0206 => 1784,
        0xc000_0225 => 1168,
        value if value >> 16 == 0x8007 || value >> 16 == 0xc007 => value & 0xffff,
        value if value & 0x2000_0000 != 0 => value, // Customer-defined status.
        _ => 317,                                   // ERROR_MR_MID_NOT_FOUND
    })
}

#[derive(Clone, Copy)]
struct CountedString {
    length: u16,
    capacity: u16,
    buffer: u64,
}

impl CountedString {
    fn read(memory: &GuestMemory, address: u64, width: usize) -> Result<Self, u32> {
        let mut bytes = [0; 16];
        memory
            .read_bytes(address, &mut bytes)
            .map_err(|_| ACCESS_VIOLATION)?;
        let result = Self {
            length: u16::from_le_bytes(bytes[..2].try_into().unwrap()),
            capacity: u16::from_le_bytes(bytes[2..4].try_into().unwrap()),
            buffer: u64::from_le_bytes(bytes[8..].try_into().unwrap()),
        };
        if result.length > result.capacity
            || !(result.length as usize).is_multiple_of(width)
            || !(result.capacity as usize).is_multiple_of(width)
            || (result.length != 0 && result.buffer == 0)
        {
            return Err(INVALID_PARAMETER);
        }
        Ok(result)
    }

    fn write(self, memory: &mut GuestMemory, address: u64) -> Result<(), MemoryError> {
        let mut bytes = [0; 16];
        bytes[..2].copy_from_slice(&self.length.to_le_bytes());
        bytes[2..4].copy_from_slice(&self.capacity.to_le_bytes());
        bytes[8..].copy_from_slice(&self.buffer.to_le_bytes());
        memory.write_bytes(address, &bytes)
    }

    fn contents(self, memory: &GuestMemory) -> Result<Vec<u8>, u32> {
        let mut bytes = vec![0; self.length as usize];
        if !bytes.is_empty() {
            memory
                .read_bytes(self.buffer, &mut bytes)
                .map_err(|_| ACCESS_VIOLATION)?;
        }
        Ok(bytes)
    }
}

fn nul_length(
    memory: &GuestMemory,
    source: u64,
    width: usize,
) -> Result<CountedString, MemoryError> {
    if source == 0 {
        return Ok(CountedString {
            length: 0,
            capacity: 0,
            buffer: 0,
        });
    }
    // Length and MaximumLength are USHORTs measured in bytes. Saturate
    // to the representable range when the source is longer than that.
    let max = (u16::MAX as usize / width - 1) * width;
    for offset in (0..max).step_by(width) {
        let at = source
            .checked_add(offset as u64)
            .ok_or(MemoryError::Overflow)?;
        let zero = if width == 2 {
            memory.read_u16(at)? == 0
        } else {
            memory.read_u8(at)? == 0
        };
        if zero {
            return Ok(CountedString {
                length: offset as u16,
                capacity: (offset + width) as u16,
                buffer: source,
            });
        }
    }
    Ok(CountedString {
        length: max as u16,
        capacity: (max + width) as u16,
        buffer: source,
    })
}

fn init_string(
    context: &mut ServiceContext<'_>,
    destination: u64,
    source: u64,
    width: usize,
) -> Result<(), ExitReason> {
    nul_length(context.memory, source, width)
        .and_then(|string| string.write(context.memory, destination))
        .map_err(fault)
}

pub fn rtl_init_unicode_string(
    context: &mut ServiceContext<'_>,
    destination: u64,
    source: u64,
) -> Result<(), ExitReason> {
    init_string(context, destination, source, 2)
}

pub fn rtl_init_ansi_string(
    context: &mut ServiceContext<'_>,
    destination: u64,
    source: u64,
) -> Result<(), ExitReason> {
    init_string(context, destination, source, 1)
}

fn allocate_string(
    memory: &mut GuestMemory,
    destination: u64,
    mut bytes: Vec<u8>,
    width: usize,
) -> Result<(), u32> {
    let length = u16::try_from(bytes.len()).map_err(|_| INVALID_PARAMETER)?;
    bytes.resize(bytes.len() + width, 0);
    let capacity = u16::try_from(bytes.len()).map_err(|_| INVALID_PARAMETER)?;
    memory
        .check_write(destination, 16)
        .map_err(|_| ACCESS_VIOLATION)?;
    let buffer = memory
        .map_heap_allocation(PROCESS_HEAP, bytes.len())
        .map_err(|_| NO_MEMORY)?;
    let result = memory.write_bytes(buffer, &bytes).and_then(|()| {
        CountedString {
            length,
            capacity,
            buffer,
        }
        .write(memory, destination)
    });
    if result.is_err() {
        memory.release_heap_allocation(PROCESS_HEAP, buffer);
        return Err(ACCESS_VIOLATION);
    }
    Ok(())
}

pub fn rtl_create_unicode_string(
    context: &mut ServiceContext<'_>,
    destination: u64,
    source: u64,
) -> Result<bool, ExitReason> {
    if source == 0 {
        return Ok(false);
    }
    let string = nul_length(context.memory, source, 2).map_err(fault)?;
    let terminator = source
        .checked_add(u64::from(string.length))
        .ok_or_else(|| fault(MemoryError::Overflow))?;
    if context.memory.read_u16(terminator).map_err(fault)? != 0 {
        return Ok(false);
    }
    let Ok(bytes) = string.contents(context.memory) else {
        return Ok(false);
    };
    Ok(allocate_string(context.memory, destination, bytes, 2).is_ok())
}

fn free_string(
    context: &mut ServiceContext<'_>,
    destination: u64,
    width: usize,
) -> Result<(), ExitReason> {
    let memory = &mut *context.memory;
    let string = match CountedString::read(memory, destination, width) {
        Ok(string) => string,
        Err(ACCESS_VIOLATION) => return Err(fault(MemoryError::UnmappedAddress(destination))),
        Err(_) => return Err(fault(MemoryError::Overflow)),
    };
    memory.check_write(destination, 16).map_err(fault)?;
    if string.buffer == 0 || memory.release_heap_allocation(PROCESS_HEAP, string.buffer) {
        memory.write_bytes(destination, &[0; 16]).map_err(fault)?;
    }
    Ok(())
}

pub fn rtl_free_unicode_string(
    context: &mut ServiceContext<'_>,
    ptr: u64,
) -> Result<(), ExitReason> {
    free_string(context, ptr, 2)
}

pub fn rtl_free_ansi_string(context: &mut ServiceContext<'_>, ptr: u64) -> Result<(), ExitReason> {
    free_string(context, ptr, 1)
}

fn units(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect()
}

// Windows uses a one-code-unit upcase table. Rust's Unicode simple
// conversions cover common BMP cases; expanding or out-of-BMP mappings
// leave the input unit unchanged. Its Unicode version may differ.
fn fold(unit: u16) -> u16 {
    let Some(ch) = char::from_u32(u32::from(unit)) else {
        return unit;
    };
    let mut upper = ch.to_uppercase();
    let first = upper.next().unwrap();
    if upper.next().is_none() {
        u16::try_from(u32::from(first)).unwrap_or(unit)
    } else {
        unit
    }
}

pub fn rtl_compare_unicode_string(
    context: &mut ServiceContext<'_>,
    left: u64,
    right: u64,
    insensitive: u32,
) -> Result<i32, ExitReason> {
    let read = |address| -> Result<Vec<u16>, ExitReason> {
        let string = CountedString::read(context.memory, address, 2).map_err(|status| {
            fault(if status == ACCESS_VIOLATION {
                MemoryError::UnmappedAddress(address)
            } else {
                MemoryError::Overflow
            })
        })?;
        let mut bytes = vec![0; string.length as usize];
        if !bytes.is_empty() {
            context
                .memory
                .read_bytes(string.buffer, &mut bytes)
                .map_err(fault)?;
        }
        Ok(units(&bytes))
    };
    let mut left = read(left)?;
    let mut right = read(right)?;
    if insensitive as u8 != 0 {
        left.iter_mut()
            .chain(&mut right)
            .for_each(|unit| *unit = fold(*unit));
    }
    Ok(match left.cmp(&right) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    })
}

pub fn rtl_equal_unicode_string(
    context: &mut ServiceContext<'_>,
    left: u64,
    right: u64,
    insensitive: u32,
) -> Result<bool, ExitReason> {
    rtl_compare_unicode_string(context, left, right, insensitive).map(|value| value == 0)
}

pub fn rtl_unicode_string_to_ansi_string(
    context: &mut ServiceContext<'_>,
    destination: u64,
    source: u64,
    allocate: u32,
) -> Result<u32, ExitReason> {
    let memory = &mut *context.memory;
    let string =
        match CountedString::read(memory, source, 2).and_then(|string| string.contents(memory)) {
            Ok(bytes) => String::from_utf16_lossy(&units(&bytes)).into_bytes(),
            Err(status) => return Ok(status),
        };
    // CP_ACP is UTF-8 throughout Xenora, so native conversion follows
    // WideCharToMultiByte's replacement semantics and guest profile.
    if allocate as u8 != 0 {
        return Ok(allocate_string(memory, destination, string, 1)
            .err()
            .unwrap_or(SUCCESS));
    }
    let mut output = match CountedString::read(memory, destination, 1) {
        Ok(output) => output,
        Err(status) => return Ok(status),
    };
    if string.len() >= output.capacity as usize {
        return Ok(BUFFER_OVERFLOW);
    }
    if memory.check_write(destination, 16).is_err() {
        return Ok(ACCESS_VIOLATION);
    }
    output.length = string.len() as u16;
    let mut terminated = string;
    terminated.push(0);
    Ok(
        if memory
            .write_bytes(output.buffer, &terminated)
            .and_then(|()| output.write(memory, destination))
            .is_ok()
        {
            SUCCESS
        } else {
            ACCESS_VIOLATION
        },
    )
}

pub(crate) fn counted_module_name(memory: &GuestMemory, address: u64) -> Result<String, u32> {
    let bytes = CountedString::read(memory, address, 2)?.contents(memory)?;
    let name = String::from_utf16(&units(&bytes)).map_err(|_| INVALID_PARAMETER)?;
    if name.is_empty()
        || name.len() >= 260
        || !name.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(INVALID_PARAMETER);
    }
    Ok(crate::module_graph::normalize_module_reference(&name))
}

pub fn ldr_get_dll_handle(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    search_path: u64,
    flags: u64,
    name: u64,
    output: u64,
) -> Result<u32, ExitReason> {
    if search_path != 0 {
        return Ok(NOT_SUPPORTED);
    }
    if flags != 0 {
        match context.memory.read_u32(flags) {
            Ok(0) => {}
            Ok(_) => return Ok(NOT_SUPPORTED),
            Err(_) => return Ok(ACCESS_VIOLATION),
        }
    }
    if context.memory.check_write(output, 8).is_err() {
        return Ok(ACCESS_VIOLATION);
    }
    let name = match counted_module_name(context.memory, name) {
        Ok(name) => name,
        Err(status) => return Ok(status),
    };
    let Some(handle) = registry.loaded_handle(context.memory, &name) else {
        return Ok(DLL_NOT_FOUND);
    };
    Ok(if context.memory.write_u64(output, handle).is_ok() {
        SUCCESS
    } else {
        ACCESS_VIOLATION
    })
}

pub fn ldr_get_procedure_address(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    module: u64,
    name: u64,
    ordinal: u32,
    output: u64,
) -> Result<u32, ExitReason> {
    if context.memory.check_write(output, 8).is_err() {
        return Ok(ACCESS_VIOLATION);
    }
    if !registry.is_loaded_handle(context.memory, module) {
        return Ok(INVALID_HANDLE);
    }
    let export = if name != 0 {
        let bytes = match CountedString::read(context.memory, name, 1)
            .and_then(|string| string.contents(context.memory))
        {
            Ok(bytes) => bytes,
            Err(status) => return Ok(status),
        };
        if bytes.is_empty() || !bytes.iter().all(|byte| (0x20..=0x7e).contains(byte)) {
            return Ok(INVALID_PARAMETER);
        }
        ImportName::Name(String::from_utf8(bytes).unwrap())
    } else {
        let Ok(ordinal) = u16::try_from(ordinal) else {
            return Ok(INVALID_PARAMETER);
        };
        ImportName::Ordinal(ordinal)
    };
    let Some(address) = registry.resolve_export(context.memory, module, &export) else {
        return Ok(PROCEDURE_NOT_FOUND);
    };
    Ok(if context.memory.write_u64(output, address).is_ok() {
        SUCCESS
    } else {
        ACCESS_VIOLATION
    })
}

pub fn ldr_add_ref_dll(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    flags: u32,
    module: u64,
) -> Result<u32, ExitReason> {
    registry.add_reference(context, flags, module)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Known answers follow the hierarchical examples in Microsoft Learn
    // VerifyVersionInfoW, translated to the synthetic 10.0 version.
    #[test]
    fn version_ordering_carries_across_equal_major_component() {
        // 10.0 is not > 10.0 even with a conflicting <= minor test.
        assert_eq!(version_hierarchy([(10, 10, 2), (0, 0, 5)]), Ok(false));
        // 10.0 is >= 10.0; lower strict condition does not supersede it.
        assert_eq!(version_hierarchy([(10, 10, 3), (0, 0, 2)]), Ok(true));
        // 10.0 is not >= 10.1 even with a conflicting <= minor test.
        assert_eq!(version_hierarchy([(10, 10, 3), (0, 1, 5)]), Ok(false));
        // 10.0 is > 9.9 irrespective of the lower comparison.
        assert_eq!(version_hierarchy([(10, 9, 2), (0, 9, 4)]), Ok(true));
        // Equality on the major version does not suppress a lower ordering.
        assert_eq!(version_hierarchy([(10, 10, 1), (0, 1, 4)]), Ok(true));
        // An unsupported selected condition is rejected even after a
        // higher component has already decided the ordering.
        assert_eq!(
            version_hierarchy([(10, 9, 2), (0, 0, 0)]),
            Err(INVALID_PARAMETER)
        );
    }
}
