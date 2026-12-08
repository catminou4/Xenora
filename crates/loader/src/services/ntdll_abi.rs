// SPDX-License-Identifier: GPL-3.0-or-later

//! Native guest-only process, thread, system and virtual memory information.
//! Wire layouts follow the public Win64 winternl.h and ntddk.h declarations.

pub(crate) mod rtl;

use super::{
    CURRENT_PROCESS, CURRENT_THREAD, GuestObject, MEM_COMMIT, MEM_COMMIT_RESERVE, MEM_DECOMMIT,
    MEM_RELEASE, MEM_RESERVE, PAGE_GUARD, PAGE_SIZE, ServicesState, THREAD_QUERY_RIGHTS,
    events::Waitable,
    handlers::{decode_virtual_protect, protect_value},
};
use crate::cpu::ExitReason;
use crate::memory::{
    ALLOCATION_GRANULARITY, DYNAMIC_BUDGET, GuestMemory, ProtectionError, USER_MAX_END,
    USER_MIN_ADDRESS, VirtualError,
};
use crate::runtime::ServiceContext;
use std::sync::{Weak, atomic::Ordering};

type Outcome = Result<u32, ExitReason>;
const SUCCESS: u32 = 0;
const INVALID_INFO_CLASS: u32 = 0xc000_0003;
const INFO_LENGTH_MISMATCH: u32 = 0xc000_0004;
const ACCESS_VIOLATION: u32 = 0xc000_0005;
const INVALID_HANDLE: u32 = 0xc000_0008;
const INVALID_PARAMETER: u32 = 0xc000_000d;
const NO_MEMORY: u32 = 0xc000_0017;
const CONFLICTING_ADDRESSES: u32 = 0xc000_0018;
const ACCESS_DENIED: u32 = 0xc000_0022;
const INVALID_PAGE_PROTECTION: u32 = 0xc000_0045;
const MEMORY_NOT_ALLOCATED: u32 = 0xc000_00a0;
const NOT_SUPPORTED: u32 = 0xc000_00bb;
const PENDING: u32 = 0x103;

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
fn affinity(state: &ServicesState) -> u64 {
    u64::MAX >> (64 - state.guest_profile.processors.clamp(1, 64))
}

/// Probe both spans before writing either, including the optional byte count.
/// A short buffer receives the required count without touching its contents.
fn reply(
    memory: &mut GuestMemory,
    output: u64,
    capacity: u64,
    returned: u64,
    wide_count: bool,
    bytes: &[u8],
    exact: bool,
) -> Outcome {
    let needed = bytes.len() as u64;
    let too_short = capacity < needed || (exact && capacity != needed);
    let count = needed.to_le_bytes();
    let count = &count[..if wide_count { 8 } else { 4 }];
    if returned != 0 && !memory.can_write(returned, count.len()) {
        return Ok(ACCESS_VIOLATION);
    }
    if !too_short && (output == 0 || !memory.can_write(output, bytes.len())) {
        return Ok(ACCESS_VIOLATION);
    }
    if !too_short && memory.write_bytes(output, bytes).is_err() {
        return Ok(ACCESS_VIOLATION);
    }
    if returned != 0 && memory.write_bytes(returned, count).is_err() {
        return Ok(ACCESS_VIOLATION);
    }
    Ok(if too_short {
        INFO_LENGTH_MISMATCH
    } else {
        SUCCESS
    })
}

fn current_process(state: &ServicesState, process: u64) -> Result<(), u32> {
    if process == CURRENT_PROCESS {
        return Ok(());
    }
    let objects = state.objects.lock().expect("guest object state");
    match objects.owned_handle(process, state.process_id) {
        Some(GuestObject::Process) if state.parent_process_id == 0 => Ok(()),
        Some(GuestObject::ChildProcess(child)) if child.id == state.process_id => Ok(()),
        Some(GuestObject::Process | GuestObject::ChildProcess(_)) => Err(NOT_SUPPORTED),
        _ => Err(INVALID_HANDLE),
    }
}

fn image_path(state: &ServicesState) -> String {
    let image = state.spawn_image_name();
    if image.is_empty() {
        "program.exe".to_owned()
    } else {
        image
    }
}

fn handle_count(state: &ServicesState) -> u32 {
    let objects = state.objects.lock().expect("guest object state");
    objects
        .handles
        .keys()
        .filter(|handle| objects.owned_handle(**handle, state.process_id).is_some())
        .count() as u32
}

/// UNICODE_STRING with its UTF-16 bytes stored directly after the descriptor.
fn unicode_reply(path: &str, output: u64) -> Result<Vec<u8>, u32> {
    let utf16: Vec<u16> = path.encode_utf16().collect();
    let length = u16::try_from(utf16.len().saturating_mul(2)).map_err(|_| INVALID_PARAMETER)?;
    let maximum = length.checked_add(2).ok_or(INVALID_PARAMETER)?;
    let mut bytes = vec![0; 16 + usize::from(maximum)];
    bytes[..2].copy_from_slice(&length.to_le_bytes());
    bytes[2..4].copy_from_slice(&maximum.to_le_bytes());
    put64(
        &mut bytes,
        8,
        output.checked_add(16).ok_or(ACCESS_VIOLATION)?,
    );
    for (index, unit) in utf16.iter().enumerate() {
        bytes[16 + index * 2..18 + index * 2].copy_from_slice(&unit.to_le_bytes());
    }
    Ok(bytes)
}

pub(crate) fn nt_query_information_process(
    context: &mut ServiceContext<'_>,
    process: u64,
    class: u32,
    output: u64,
    length: u32,
    returned: u64,
) -> Outcome {
    let state = context.state;
    if let Err(status) = current_process(state, process) {
        return Ok(status);
    }
    let bytes = match class {
        0 => {
            let mut bytes = vec![0; 48];
            put32(&mut bytes, 0, PENDING);
            put64(&mut bytes, 8, crate::peb::address(context.memory));
            put64(&mut bytes, 16, affinity(state));
            put32(&mut bytes, 24, 8);
            put64(&mut bytes, 32, u64::from(state.process_id));
            put64(&mut bytes, 40, u64::from(state.parent_process_id));
            bytes
        }
        7 | 26 => vec![0; 8],
        20 => handle_count(state).to_le_bytes().to_vec(),
        27 => {
            let fallback = image_path(state);
            let path = crate::peb::image_path(context.memory).unwrap_or(&fallback);
            match unicode_reply(path, output) {
                Ok(bytes) => bytes,
                Err(status) => return Ok(status),
            }
        }
        29 => u32::from(state.break_on_termination.load(Ordering::Relaxed))
            .to_le_bytes()
            .to_vec(),
        // Stable per-process synthetic cookie; never an address or host secret.
        36 => state
            .process_id
            .wrapping_mul(0x9e37_79b9)
            .to_le_bytes()
            .to_vec(),
        _ => return Ok(INVALID_INFO_CLASS),
    };
    reply(
        context.memory,
        output,
        u64::from(length),
        returned,
        false,
        &bytes,
        class != 27,
    )
}

pub(crate) fn nt_set_information_process(
    context: &mut ServiceContext<'_>,
    process: u64,
    class: u32,
    input: u64,
    length: u32,
) -> Outcome {
    if let Err(status) = current_process(context.state, process) {
        return Ok(status);
    }
    if class != 29 {
        return Ok(INVALID_INFO_CLASS);
    }
    if length != 4 {
        return Ok(INFO_LENGTH_MISMATCH);
    }
    let Ok(value) = context.memory.read_u32(input) else {
        return Ok(ACCESS_VIOLATION);
    };
    context
        .state
        .break_on_termination
        .store(value != 0, Ordering::Relaxed);
    Ok(SUCCESS)
}

// The Win32 priority constants are relative to the synthetic normal process
// priority, except IDLE and TIME_CRITICAL which map to absolute priorities.
fn native_thread_priority(win32: i32) -> i32 {
    match win32 {
        -15 => 1,
        15 => 15,
        relative => 8 + relative,
    }
}

fn thread_identity(
    state: &ServicesState,
    teb: u64,
    handle: u64,
) -> Result<(u32, u32, i32, Option<u64>), u32> {
    if handle == CURRENT_THREAD {
        let id = state.thread_id_of(teb);
        let priority = if id == state.thread_id {
            native_thread_priority(state.main_thread_priority.load(Ordering::Relaxed))
        } else {
            8
        };
        return Ok((id, PENDING, priority, None));
    }
    let objects = state.objects.lock().expect("guest object state");
    match objects.owned_handle(handle, state.process_id) {
        Some(GuestObject::Thread(access)) => {
            if access & THREAD_QUERY_RIGHTS == 0 {
                return Err(ACCESS_DENIED);
            }
            Ok((
                state.thread_id,
                PENDING,
                native_thread_priority(state.main_thread_priority.load(Ordering::Relaxed)),
                None,
            ))
        }
        Some(GuestObject::Waitable {
            state: object,
            access,
        }) => {
            let object = object.lock().expect("guest waitable state");
            let Waitable::Thread {
                id,
                exit_code,
                start_address,
            } = &*object
            else {
                return Err(INVALID_HANDLE);
            };
            if access & THREAD_QUERY_RIGHTS == 0 {
                return Err(ACCESS_DENIED);
            }
            Ok((*id, exit_code.unwrap_or(PENDING), 8, Some(*start_address)))
        }
        _ => Err(INVALID_HANDLE),
    }
}

pub(crate) fn nt_query_information_thread(
    context: &mut ServiceContext<'_>,
    handle: u64,
    class: u32,
    output: u64,
    length: u32,
    returned: u64,
) -> Outcome {
    let state = context.state;
    let (id, exit, priority, retained_start) = match thread_identity(state, context.teb, handle) {
        Ok(value) => value,
        Err(status) => return Ok(status),
    };
    let table = state.threads.lock().expect("guest thread table");
    let thread = table.threads.get(&id);
    let teb = thread.map_or(
        if handle == CURRENT_THREAD {
            context.teb
        } else {
            0
        },
        |thread| thread.teb,
    );
    let start_address = retained_start.unwrap_or_else(|| {
        thread.map_or_else(
            || {
                if id == state.thread_id {
                    context
                        .memory
                        .main_image
                        .map_or(0, |image| image.entry_point)
                } else {
                    0
                }
            },
            |thread| thread.start_address,
        )
    });
    let bytes = match class {
        0 => {
            let mut bytes = vec![0; 48];
            put32(&mut bytes, 0, exit);
            put64(&mut bytes, 8, teb);
            put64(&mut bytes, 16, u64::from(state.process_id));
            put64(&mut bytes, 24, u64::from(id));
            put64(&mut bytes, 32, affinity(state));
            put32(&mut bytes, 40, priority as u32);
            put32(&mut bytes, 44, priority as u32);
            bytes
        }
        9 => start_address.to_le_bytes().to_vec(),
        _ => return Ok(INVALID_INFO_CLASS),
    };
    reply(
        context.memory,
        output,
        u64::from(length),
        returned,
        false,
        &bytes,
        true,
    )
}

/// SYSTEM_PROCESS_INFORMATION has a 256-byte x64 header followed by a
/// sequence of 80-byte SYSTEM_THREAD_INFORMATION records and image name.
fn process_record(state: &ServicesState, output: u64) -> Result<Vec<u8>, u32> {
    let table = state.threads.lock().expect("guest thread table");
    let main_priority = native_thread_priority(state.main_thread_priority.load(Ordering::Relaxed));
    let mut threads: Vec<_> = table
        .threads
        .iter()
        .map(|(id, thread)| {
            (
                *id,
                thread.start_address,
                if *id == state.thread_id {
                    main_priority
                } else {
                    8
                },
            )
        })
        .collect();
    drop(table);
    if threads.is_empty() && state.main_thread_alive() {
        threads.push((state.thread_id, 0, main_priority));
    }
    process_record_bytes(
        state.process_id,
        state.parent_process_id,
        &image_path(state),
        &threads,
        handle_count(state),
        output,
    )
}

fn process_record_bytes(
    pid: u32,
    parent: u32,
    name: &str,
    threads: &[(u32, u64, i32)],
    handles: u32,
    output: u64,
) -> Result<Vec<u8>, u32> {
    let base_name = name.rsplit(['\\', '/']).next().unwrap_or_default();
    let utf16: Vec<_> = base_name.encode_utf16().collect();
    let len = u16::try_from(utf16.len().saturating_mul(2)).map_err(|_| INVALID_PARAMETER)?;
    let max = len.checked_add(2).ok_or(INVALID_PARAMETER)?;
    let offset = 256 + threads.len() * 80;
    let size = (offset + usize::from(max)).next_multiple_of(8);
    let mut bytes = vec![0; size];
    put32(&mut bytes, 4, threads.len() as u32);
    bytes[56..58].copy_from_slice(&len.to_le_bytes());
    bytes[58..60].copy_from_slice(&max.to_le_bytes());
    put64(
        &mut bytes,
        64,
        output.checked_add(offset as u64).ok_or(ACCESS_VIOLATION)?,
    );
    put32(&mut bytes, 72, 8);
    put64(&mut bytes, 80, u64::from(pid));
    put64(&mut bytes, 88, u64::from(parent));
    put32(&mut bytes, 96, handles);
    for (index, &(id, start, priority)) in threads.iter().enumerate() {
        let offset = 256 + index * 80;
        put64(&mut bytes, offset + 32, start);
        put64(&mut bytes, offset + 40, u64::from(pid));
        put64(&mut bytes, offset + 48, u64::from(id));
        put32(&mut bytes, offset + 56, priority as u32);
        put32(&mut bytes, offset + 60, priority as u32);
    }
    for (index, unit) in utf16.iter().enumerate() {
        bytes[offset + index * 2..offset + index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
    }
    Ok(bytes)
}

fn system_processes(state: &ServicesState, output: u64) -> Result<Vec<u8>, u32> {
    let mut children: Vec<_> = state
        .objects
        .lock()
        .expect("guest object state")
        .child_processes
        .values()
        .filter_map(Weak::upgrade)
        .filter(|child| child.parent_id == state.process_id && !child.ended.load(Ordering::Acquire))
        .collect();
    children.sort_by_key(|child| child.id);
    let mut records = vec![process_record(state, output)?];
    let mut offset = records[0].len() as u64;
    for child in children {
        let runtime = child
            .runtime
            .lock()
            .expect("child runtime")
            .as_ref()
            .and_then(Weak::upgrade);
        let address = output.checked_add(offset).ok_or(ACCESS_VIOLATION)?;
        let record = if let Some(runtime) = runtime {
            process_record(&runtime, address)?
        } else {
            let pending = state.pending_children.lock().expect("pending children");
            let name = pending
                .get(&child.id)
                .and_then(|child| child.argv.first())
                .map_or("program.exe", String::as_str);
            process_record_bytes(
                child.id,
                child.parent_id,
                name,
                &[(child.id + 4, 0, 8)],
                0,
                address,
            )?
        };
        offset += record.len() as u64;
        records.push(record);
    }
    let last = records.len() - 1;
    for (index, record) in records.iter_mut().enumerate() {
        if index != last {
            let length = record.len() as u32;
            put32(record, 0, length);
        }
    }
    Ok(records.concat())
}

pub(crate) fn nt_query_system_information(
    context: &mut ServiceContext<'_>,
    class: u32,
    output: u64,
    length: u32,
    returned: u64,
) -> Outcome {
    let state = context.state;
    let bytes = match class {
        0 => {
            let mut bytes = vec![0; 64];
            put32(&mut bytes, 4, 156250); // Guest timer increment, 100 ns units.
            put32(&mut bytes, 8, PAGE_SIZE as u32);
            put32(&mut bytes, 12, (2 * DYNAMIC_BUDGET / PAGE_SIZE) as u32);
            put32(&mut bytes, 20, (2 * DYNAMIC_BUDGET / PAGE_SIZE - 1) as u32);
            put32(&mut bytes, 24, ALLOCATION_GRANULARITY as u32);
            put64(&mut bytes, 32, USER_MIN_ADDRESS);
            put64(&mut bytes, 40, USER_MAX_END - 1);
            put64(&mut bytes, 48, affinity(state));
            bytes[56] = state.guest_profile.processors.clamp(1, 64) as u8;
            bytes
        }
        1 => {
            let mut bytes = vec![0; 12];
            bytes[..2].copy_from_slice(&9u16.to_le_bytes());
            bytes
        }
        2 => {
            let mut bytes = vec![0; 312];
            let elapsed = state.clock.performance_count();
            put64(&mut bytes, 0, elapsed);
            let (_, virtual_bytes, heap_bytes) = context.memory.usage();
            let used = (virtual_bytes + heap_bytes).min(2 * DYNAMIC_BUDGET);
            put32(
                &mut bytes,
                44,
                ((2 * DYNAMIC_BUDGET - used) / PAGE_SIZE) as u32,
            );
            put32(&mut bytes, 48, (used / PAGE_SIZE) as u32);
            put32(&mut bytes, 52, (2 * DYNAMIC_BUDGET / PAGE_SIZE) as u32);
            bytes
        }
        3 => {
            let mut bytes = vec![0; 48];
            let now = state.clock.now_filetime();
            let elapsed = state.clock.performance_count();
            put64(&mut bytes, 0, now.saturating_sub(elapsed));
            put64(&mut bytes, 8, now);
            bytes
        }
        5 => match system_processes(state, output) {
            Ok(bytes) => bytes,
            Err(status) => return Ok(status),
        },
        _ => return Ok(INVALID_INFO_CLASS),
    };
    reply(
        context.memory,
        output,
        u64::from(length),
        returned,
        false,
        &bytes,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn nt_query_virtual_memory(
    context: &mut ServiceContext<'_>,
    process: u64,
    address: u64,
    class: u32,
    output: u64,
    length: u64,
    returned: u64,
) -> Outcome {
    if let Err(status) = current_process(context.state, process) {
        return Ok(status);
    }
    let bytes = match class {
        0 => {
            let Some(region) = context.memory.query_memory(address) else {
                return Ok(INVALID_PARAMETER);
            };
            region.to_win64_bytes().to_vec()
        }
        2 => {
            let views = context
                .state
                .mapping_views
                .lock()
                .expect("process mapping views");
            let Some((base, view)) = views.range(..=address).next_back() else {
                return Ok(MEMORY_NOT_ALLOCATED);
            };
            // A view occupies whole pages; include its last page's padding,
            // while rejecting stale metadata or a different allocation.
            if context.memory.query_memory(address).is_none_or(|region| {
                region.allocation_base != *base || region.kind != 0x0004_0000 // MEM_MAPPED
            }) {
                return Ok(MEMORY_NOT_ALLOCATED);
            }
            let Some(path) = view.path.as_deref() else {
                return Ok(MEMORY_NOT_ALLOCATED);
            };
            match unicode_reply(path, output) {
                Ok(bytes) => bytes,
                Err(status) => return Ok(status),
            }
        }
        _ => return Ok(INVALID_INFO_CLASS),
    };
    reply(
        context.memory,
        output,
        length,
        returned,
        true,
        &bytes,
        false,
    )
}

fn read_range(memory: &GuestMemory, base: u64, size: u64) -> Result<(u64, u64), u32> {
    if base == 0 || size == 0 || !memory.can_write(base, 8) || !memory.can_write(size, 8) {
        return Err(ACCESS_VIOLATION);
    }
    let address = memory.read_u64(base).map_err(|_| ACCESS_VIOLATION)?;
    let length = memory.read_u64(size).map_err(|_| ACCESS_VIOLATION)?;
    Ok((address, length))
}
fn rounded_range(address: u64, length: u64, alignment: u64) -> Result<(u64, u64), u32> {
    if length == 0 {
        return Err(INVALID_PARAMETER);
    }
    let start = address & !(alignment - 1);
    let end = address
        .checked_add(length)
        .and_then(|end| end.checked_next_multiple_of(PAGE_SIZE))
        .ok_or(INVALID_PARAMETER)?;
    Ok((start, end - start))
}
fn virtual_status(error: VirtualError) -> u32 {
    match error {
        VirtualError::InvalidAddress => CONFLICTING_ADDRESSES,
        VirtualError::InvalidParameter => INVALID_PARAMETER,
        VirtualError::OutOfMemory => NO_MEMORY,
    }
}
fn write_range(
    memory: &mut GuestMemory,
    base: u64,
    size: u64,
    address: u64,
    length: u64,
) -> Outcome {
    if memory.write_u64(base, address).is_err() || memory.write_u64(size, length).is_err() {
        return Ok(ACCESS_VIOLATION);
    }
    Ok(SUCCESS)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn nt_allocate_virtual_memory(
    context: &mut ServiceContext<'_>,
    process: u64,
    base: u64,
    zero_bits: u64,
    size: u64,
    kind: u32,
    protect: u32,
) -> Outcome {
    if let Err(status) = current_process(context.state, process) {
        return Ok(status);
    }
    if zero_bits != 0 {
        return Ok(NOT_SUPPORTED);
    }
    let (address, length) = match read_range(context.memory, base, size) {
        Ok(range) => range,
        Err(status) => return Ok(status),
    };
    let (permissions, guard, write_copy) =
        match decode_virtual_protect(protect, INVALID_PAGE_PROTECTION) {
            Ok(decoded) => decoded,
            Err(_) => return Ok(INVALID_PAGE_PROTECTION),
        };
    let alignment = if kind & MEM_RESERVE != 0 {
        ALLOCATION_GRANULARITY
    } else {
        PAGE_SIZE
    };
    let (start, rounded) = match rounded_range(address, length, alignment) {
        Ok(range) => range,
        Err(status) => return Ok(status),
    };
    // Committing an existing reservation may change the current permissions.
    // Reject an output cell that would become inaccessible before mutating.
    if kind == MEM_COMMIT
        && (!permissions.write || guard)
        && (overlaps(base, 8, start, rounded) || overlaps(size, 8, start, rounded))
    {
        return Ok(ACCESS_VIOLATION);
    }
    let allocated = match kind {
        MEM_RESERVE => context
            .memory
            .virtual_reserve(address, length, protect, None),
        MEM_COMMIT => {
            context
                .memory
                .virtual_commit(address, length, permissions, guard, write_copy)
        }
        MEM_COMMIT_RESERVE => context.memory.virtual_reserve_and_commit(
            address,
            length,
            protect,
            permissions,
            guard,
            write_copy,
            None,
        ),
        _ => return Ok(INVALID_PARAMETER),
    };
    match allocated {
        Ok(address) => write_range(context.memory, base, size, address, rounded),
        Err(error) => Ok(virtual_status(error)),
    }
}

fn overlaps(pointer: u64, width: u64, start: u64, length: u64) -> bool {
    pointer < start.saturating_add(length) && start < pointer.saturating_add(width)
}

pub(crate) fn nt_free_virtual_memory(
    context: &mut ServiceContext<'_>,
    process: u64,
    base: u64,
    size: u64,
    kind: u32,
) -> Outcome {
    if let Err(status) = current_process(context.state, process) {
        return Ok(status);
    }
    let (address, length) = match read_range(context.memory, base, size) {
        Ok(range) => range,
        Err(status) => return Ok(status),
    };
    let (start, rounded) = if length == 0 {
        let Some(span) = context.memory.virtual_reservation_size(address) else {
            return Ok(MEMORY_NOT_ALLOCATED);
        };
        (address, span)
    } else {
        match rounded_range(address, length, PAGE_SIZE) {
            Ok(range) => range,
            Err(status) => return Ok(status),
        }
    };
    // An output cell cannot survive removal of the memory that contains it.
    if overlaps(base, 8, start, rounded) || overlaps(size, 8, start, rounded) {
        return Ok(ACCESS_VIOLATION);
    }
    let freed = match kind {
        MEM_RELEASE => context.memory.virtual_release(address, length),
        MEM_DECOMMIT => context.memory.virtual_decommit(address, length),
        _ => return Ok(INVALID_PARAMETER),
    };
    match freed {
        Ok(()) => write_range(context.memory, base, size, start, rounded),
        Err(VirtualError::InvalidAddress) => Ok(MEMORY_NOT_ALLOCATED),
        Err(error) => Ok(virtual_status(error)),
    }
}

pub(crate) fn nt_protect_virtual_memory(
    context: &mut ServiceContext<'_>,
    process: u64,
    base: u64,
    size: u64,
    protect: u32,
    old: u64,
) -> Outcome {
    if let Err(status) = current_process(context.state, process) {
        return Ok(status);
    }
    let (address, length) = match read_range(context.memory, base, size) {
        Ok(range) => range,
        Err(status) => return Ok(status),
    };
    let (start, rounded) = match rounded_range(address, length, PAGE_SIZE) {
        Ok(range) => range,
        Err(status) => return Ok(status),
    };
    if old == 0 || !context.memory.can_write(old, 4) {
        return Ok(ACCESS_VIOLATION);
    }
    let (permissions, guard, write_copy) =
        match decode_virtual_protect(protect, INVALID_PAGE_PROTECTION) {
            Ok(decoded) => decoded,
            Err(_) => return Ok(INVALID_PAGE_PROTECTION),
        };
    let (previous, previous_guard, previous_write_copy) = match context
        .memory
        .validate_committed_protection_range_with_guard(start, start + rounded)
    {
        Ok(value) => value,
        Err(ProtectionError::Unmapped(_)) => return Ok(MEMORY_NOT_ALLOCATED),
        Err(ProtectionError::UnsupportedAllocation) => return Ok(NOT_SUPPORTED),
        Err(_) => return Ok(INVALID_PARAMETER),
    };
    // The cells can lie in the pages whose protection is about to change.
    let status = write_range(context.memory, base, size, start, rounded)?;
    if status != SUCCESS
        || context
            .memory
            .write_u32(
                old,
                protect_value(previous, previous_write_copy)
                    | if previous_guard { PAGE_GUARD } else { 0 },
            )
            .is_err()
    {
        return Ok(ACCESS_VIOLATION);
    }
    match context.memory.protect_committed_range_with_guard(
        start,
        start + rounded,
        permissions,
        guard,
        write_copy,
    ) {
        Ok(_) => Ok(SUCCESS),
        Err(_) => Ok(INVALID_PARAMETER),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPermissions;
    use crate::services::{MockClock, file_mapping, files::OpenFile};
    use std::sync::Arc;

    #[test]
    fn section_name_survives_removal_of_the_directory_entry() {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut memory = GuestMemory::new();
        let file = {
            let mut objects = state.objects.lock().unwrap();
            assert!(objects.drive_create("section.txt"));
            let file = objects.next_handle().unwrap();
            objects.insert_handle(
                file,
                GuestObject::File(OpenFile::for_interop(
                    "section.txt".to_owned(),
                    0xc000_0000,
                    0,
                )),
            );
            file
        };
        let section =
            file_mapping::create_file_mapping_typed(&state, &memory, 0, file, 4, 0, 4096, 0, false)
                .unwrap();
        assert_ne!(section, 0);
        let view =
            file_mapping::map_view_of_file_typed(&state, 0, &mut memory, section, 4, 0, 0, 0, 0)
                .unwrap();
        assert_ne!(view, 0);
        {
            let mut objects = state.objects.lock().unwrap();
            let backing = objects.files.remove("section.txt").unwrap();
            objects.files.insert("renamed.txt".to_owned(), backing);
            objects.handles.remove(&file);
            objects.handles.remove(&section);
        }
        memory
            .map_region(0x10000, 4096, MemoryPermissions::READ_WRITE)
            .unwrap();
        let mut context = ServiceContext {
            state: &state,
            teb: 0,
            memory: &mut memory,
        };
        assert_eq!(
            nt_query_virtual_memory(
                &mut context,
                CURRENT_PROCESS,
                view,
                2,
                0x10000,
                256,
                0x10100
            )
            .unwrap(),
            SUCCESS
        );
        let units: Vec<_> = "c:\\section.txt".encode_utf16().collect();
        assert_eq!(
            context.memory.read_u16(0x10000).unwrap(),
            (units.len() * 2) as u16
        );
        assert_eq!(context.memory.read_u64(0x10008).unwrap(), 0x10010);
        for (index, unit) in units.iter().enumerate() {
            assert_eq!(
                context.memory.read_u16(0x10010 + index as u64 * 2).unwrap(),
                *unit
            );
        }
        assert_eq!(
            context.memory.read_u64(0x10100).unwrap(),
            16 + (units.len() as u64 + 1) * 2
        );
    }

    #[test]
    fn a_child_queries_its_own_memory_and_only_its_children() {
        let parent = ServicesState::new(Arc::new(MockClock::new(0)));
        parent.main_thread_priority.store(15, Ordering::Relaxed);
        let child = parent.child_for_spawn();
        assert_eq!(child.main_thread_priority.load(Ordering::Relaxed), 0);
        parent.activate_process();
        let sibling_pid = {
            let mut objects = parent.objects.lock().unwrap();
            let handle = objects.next_handle().unwrap();
            objects
                .insert_child_process(handle, PENDING, false, String::new())
                .id
        };
        child.activate_process();
        let (root_handle, grandchild_pid) = {
            let mut objects = child.objects.lock().unwrap();
            let root_handle = objects.next_handle().unwrap();
            objects.insert_handle(root_handle, GuestObject::Process);
            let handle = objects.next_handle().unwrap();
            let grandchild_pid = objects
                .insert_child_process(handle, PENDING, false, String::new())
                .id;
            (root_handle, grandchild_pid)
        };
        assert_eq!(current_process(&child, root_handle), Err(NOT_SUPPORTED));
        assert_eq!(current_process(&child, CURRENT_PROCESS), Ok(()));
        let list = system_processes(&child, 0).unwrap();
        let mut records = Vec::new();
        let mut cursor = 0;
        loop {
            records.push(
                u64::from_le_bytes(list[cursor + 80..cursor + 88].try_into().unwrap()) as u32,
            );
            let next = u32::from_le_bytes(list[cursor..cursor + 4].try_into().unwrap()) as usize;
            if next == 0 {
                break;
            }
            cursor += next;
        }
        assert_eq!(records, [child.process_id, grandchild_pid]);
        assert!(!records.contains(&sibling_pid));
    }

    #[test]
    fn terminated_thread_handle_retains_start_address_after_teb_retirement() {
        use std::sync::Mutex;
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let handle = {
            let mut objects = state.objects.lock().unwrap();
            let handle = objects.next_handle().unwrap();
            objects.insert_handle(
                handle,
                GuestObject::Waitable {
                    state: Arc::new(Mutex::new(Waitable::Thread {
                        id: 0x5000,
                        exit_code: Some(7),
                        start_address: 0x12345678,
                    })),
                    access: THREAD_QUERY_RIGHTS,
                },
            );
            handle
        };
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x10000, 4096, MemoryPermissions::READ_WRITE)
            .unwrap();
        let mut context = ServiceContext {
            state: &state,
            teb: 0,
            memory: &mut memory,
        };
        assert_eq!(
            nt_query_information_thread(&mut context, handle, 9, 0x10000, 8, 0).unwrap(),
            SUCCESS
        );
        assert_eq!(context.memory.read_u64(0x10000).unwrap(), 0x12345678);
        assert_eq!(
            nt_query_information_thread(&mut context, handle, 0, 0x10000, 48, 0).unwrap(),
            SUCCESS
        );
        assert_eq!(context.memory.read_u32(0x10000).unwrap(), 7);
        assert_eq!(context.memory.read_u64(0x10008).unwrap(), 0);
    }

    #[test]
    fn priority_constants_map_to_normal_process_base_priorities() {
        assert_eq!(native_thread_priority(-15), 1);
        assert_eq!(native_thread_priority(-2), 6);
        assert_eq!(native_thread_priority(0), 8);
        assert_eq!(native_thread_priority(2), 10);
        assert_eq!(native_thread_priority(15), 15);
    }
}
