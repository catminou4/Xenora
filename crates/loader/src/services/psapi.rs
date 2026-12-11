// SPDX-License-Identifier: GPL-3.0-or-later

//! Process status services of `psapi.dll` and their `K32` mirrors.
//!
//! Documented (Microsoft Learn, `psapi.h`): `EnumProcesses` and the module
//! enumerations answer the calling process, the module queries describe the
//! loaded images by their base address, and the memory queries report the
//! synthetic address space Xenora actually maintains. Nothing here reads a
//! host process: the machine has one guest process plus synthetic children,
//! and only the calling process has an address space.
//!
//! The counters are derived from `GuestMemory`, not from host resident set
//! size. `WorkingSetSize` is every committed byte of the guest address space,
//! `PrivateUsage` is the bytes outside file-backed images, and the peak is the
//! highest value this process has observed. No page faults are modeled, so
//! `PageFaultCount` is honestly zero; the working-set watch lists are empty
//! for the same reason.
//!
//! `EnumDeviceDrivers` and the driver-name queries answer an empty list: the
//! synthetic machine has no kernel-mode drivers. `EnumPageFiles` answers an
//! empty list too, because the synthetic paging file is a capacity policy,
//! not a file object.

use super::modules::ModuleServiceContext;
use super::names::{
    file_name_of, insufficient_buffer_error, mapped_file_error, nt_device_path, write_c_string,
};
use super::{
    ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ServicesState, image_name,
    process_handle_ok,
};
use crate::cpu::ExitReason;
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;

type Outcome<T> = Result<T, ExitReason>;

/// `ERROR_BAD_LENGTH`: a structure size or watch buffer is wrong.
const ERROR_BAD_LENGTH: u32 = 24;
/// `ERROR_INSUFFICIENT_BUFFER`: the caller's buffer cannot describe the data.
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

/// `LIST_MODULES_*` filter values.
const LIST_MODULES_DEFAULT: u32 = 0x0;
const LIST_MODULES_32BIT: u32 = 0x01;
const LIST_MODULES_64BIT: u32 = 0x02;
const LIST_MODULES_ALL: u32 = LIST_MODULES_32BIT | LIST_MODULES_64BIT;

/// Exact x64 sizes of the PSAPI structures.
const PROCESS_MEMORY_COUNTERS_SIZE: u32 = 72;
const PROCESS_MEMORY_COUNTERS_EX_SIZE: u32 = 80;
const PROCESS_MEMORY_COUNTERS_EX2_SIZE: u32 = 96;
const PERFORMANCE_INFORMATION_SIZE: u32 = 104;
const WORKING_SET_INFORMATION_HEADER: u32 = 8;
const WORKING_SET_EX_INFORMATION_SIZE: u32 = 16;
const WS_WATCH_INFORMATION_SIZE: u32 = 16;
const WS_WATCH_INFORMATION_EX_SIZE: u32 = 24;

/// Byte counts are reported in pages, like `PERFORMANCE_INFORMATION`.
const PAGE_SIZE: u64 = 4096;
/// The synthetic commit limit is the same two-`DYNAMIC_BUDGET` total
/// `GlobalMemoryStatusEx` reports.
const TOTAL_COMMIT: u64 = 2 * crate::memory::DYNAMIC_BUDGET;
/// `MEM_COMMIT`, `MEM_MAPPED` and `MEM_IMAGE` from the documented
/// `VirtualQuery` states, the ones the counters distinguish.
const MEM_COMMIT: u32 = 0x1000;
const MEM_MAPPED: u32 = 0x0004_0000;
const MEM_IMAGE: u32 = 0x0100_0000;

/// Images and section views are shared commit; private memory is not.
fn shared_kind(kind: u32) -> bool {
    matches!(kind, MEM_IMAGE | MEM_MAPPED)
}

fn child_process_ids(state: &ServicesState) -> Vec<u32> {
    let objects = state.objects.lock().expect("guest object state");
    let mut ids: Vec<u32> = objects
        .child_processes
        .iter()
        .filter_map(|(&pid, process)| process.upgrade().map(|_| pid))
        .collect();
    ids.sort_unstable();
    ids
}

fn live_thread_count(state: &ServicesState) -> u32 {
    let table = state.threads.lock().expect("guest thread table");
    table
        .threads
        .values()
        .filter(|thread| thread.exit.is_none())
        .count() as u32
}

/// `EnumProcesses`: every live process id of the machine. The function always
/// answers TRUE and reports the bytes actually written, filling as many ids as
/// the buffer holds; the documented enumeration gives no error when its buffer
/// is short, so the caller compares the reported count with `cb`.
pub(crate) fn enum_processes(
    context: &mut ServiceContext<'_>,
    list: u64,
    cb: u32,
    needed: u64,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if needed == 0 || !context.memory.can_write(needed, 4) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let mut pids = vec![state.process_id];
    pids.extend(child_process_ids(state));
    // `lpcbNeeded` is the number of bytes returned in the caller's array, not
    // the size of the whole process list: the documented Remarks say there is
    // no indication when the buffer is too small, and the caller compares the
    // reported count with `cb` to decide whether to retry larger.
    let count = if list == 0 || cb == 0 {
        0
    } else {
        (cb / 4).min(pids.len() as u32)
    };
    let written = count * 4;
    context
        .memory
        .write_u32(needed, written)
        .map_err(ExitReason::MemoryFault)?;
    if count == 0 {
        return Ok(true);
    }
    if !context.memory.can_write(list, written as usize) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    for (index, pid) in pids.iter().take(count as usize).enumerate() {
        context
            .memory
            .write_u32(list + index as u64 * 4, *pid)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(true)
}

fn filter_modules(filter: u32) -> Option<bool> {
    match filter {
        LIST_MODULES_DEFAULT | LIST_MODULES_64BIT | LIST_MODULES_ALL => Some(true),
        LIST_MODULES_32BIT => Some(false),
        _ => None,
    }
}

/// `EnumProcessModulesEx`: the base address of every loaded image, filtered
/// by the documented `LIST_MODULES_*` value. Every synthetic image is 64-bit,
/// so the 32-bit filter is an honest empty list.
pub(crate) fn enum_process_modules_ex(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    modules: u64,
    cb: u32,
    needed: u64,
    filter: u32,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if !process_handle_ok(state, process) {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    let Some(list_64) = filter_modules(filter) else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    };
    if needed == 0 || !context.memory.can_write(needed, 4) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let images = registry.image_modules(context.memory, &image_name(state));
    let bases: Vec<u64> = if list_64 {
        images.iter().map(|image| image.base).collect()
    } else {
        Vec::new()
    };
    let required = (bases.len() * 8) as u32;
    context
        .memory
        .write_u32(needed, required)
        .map_err(ExitReason::MemoryFault)?;
    // The documented contract: `lpcbNeeded` is the byte count of the whole
    // module list, and the caller compares it with `cb`. A short buffer is
    // filled with the entries that fit, not an error.
    if cb == 0 {
        return Ok(true);
    }
    if modules == 0 {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let count = (cb as usize / 8).min(bases.len());
    if !context.memory.can_write(modules, count * 8) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    for (index, base) in bases.iter().take(count).enumerate() {
        context
            .memory
            .write_u64(modules + index as u64 * 8, *base)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(true)
}

/// `EnumProcessModules`: `EnumProcessModulesEx` with the default filter.
pub(crate) fn enum_process_modules(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    modules: u64,
    cb: u32,
    needed: u64,
) -> Outcome<bool> {
    enum_process_modules_ex(
        context,
        registry,
        process,
        modules,
        cb,
        needed,
        LIST_MODULES_DEFAULT,
    )
}

/// Shared body of the module name queries. `full` selects the whole image
/// path; otherwise only the file name is written. The return value is the
/// number of characters copied without the terminator.
#[allow(clippy::too_many_arguments)]
fn module_name(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    module: u64,
    buffer: u64,
    size: u32,
    wide: bool,
    full: bool,
) -> Outcome<u32> {
    let state = context.state;
    let teb = context.teb;
    if !process_handle_ok(state, process) {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    if size == 0 || buffer == 0 {
        return state.fail(teb, insufficient_buffer_error(), 0);
    }
    let width = if wide { 2usize } else { 1 };
    if !context.memory.can_write(buffer, size as usize * width) {
        return state.fail(teb, ERROR_NOACCESS, 0);
    }
    let images = registry.image_modules(context.memory, &image_name(state));
    // A null module handle names the image that created the calling process,
    // which is the main image: the documented behaviour of both queries.
    let selected = if module == 0 {
        images.first()
    } else {
        images.iter().find(|image| image.base == module)
    };
    let Some(image) = selected else {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    };
    let name = if full {
        image.path.as_str()
    } else {
        file_name_of(&image.path)
    };
    match write_c_string(context.memory, buffer, size, name, wide) {
        Some(written) => Ok(written),
        None => state.fail(teb, ERROR_NOACCESS, 0),
    }
}

pub(crate) fn get_module_base_name_a(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    module: u64,
    buffer: u64,
    size: u32,
) -> Outcome<u32> {
    module_name(
        context, registry, process, module, buffer, size, false, false,
    )
}

pub(crate) fn get_module_base_name_w(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    module: u64,
    buffer: u64,
    size: u32,
) -> Outcome<u32> {
    module_name(
        context, registry, process, module, buffer, size, true, false,
    )
}

pub(crate) fn get_module_file_name_ex_a(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    module: u64,
    buffer: u64,
    size: u32,
) -> Outcome<u32> {
    module_name(
        context, registry, process, module, buffer, size, false, true,
    )
}

pub(crate) fn get_module_file_name_ex_w(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    module: u64,
    buffer: u64,
    size: u32,
) -> Outcome<u32> {
    module_name(context, registry, process, module, buffer, size, true, true)
}

fn process_image_file_name(
    context: &mut ServiceContext<'_>,
    process: u64,
    buffer: u64,
    size: u32,
    wide: bool,
) -> Outcome<u32> {
    let state = context.state;
    let teb = context.teb;
    if !process_handle_ok(state, process) {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    if size == 0 || buffer == 0 {
        return state.fail(teb, insufficient_buffer_error(), 0);
    }
    let width = if wide { 2usize } else { 1 };
    if !context.memory.can_write(buffer, size as usize * width) {
        return state.fail(teb, ERROR_NOACCESS, 0);
    }
    let path = nt_device_path(&format!("C:\\{}", image_name(state)));
    // Unlike GetMappedFileName, this query has no truncation answer: a buffer
    // that cannot hold the name and its terminator fails with zero and
    // ERROR_INSUFFICIENT_BUFFER.
    let encoded = if wide {
        path.encode_utf16().count()
    } else {
        path.len()
    };
    if encoded + 1 > size as usize {
        state.set_last_error(teb, ERROR_INSUFFICIENT_BUFFER);
        return Ok(0);
    }
    match write_c_string(context.memory, buffer, size, &path, wide) {
        Some(written) => Ok(written),
        None => state.fail(teb, ERROR_NOACCESS, 0),
    }
}

pub(crate) fn get_process_image_file_name_a(
    context: &mut ServiceContext<'_>,
    process: u64,
    buffer: u64,
    size: u32,
) -> Outcome<u32> {
    process_image_file_name(context, process, buffer, size, false)
}

pub(crate) fn get_process_image_file_name_w(
    context: &mut ServiceContext<'_>,
    process: u64,
    buffer: u64,
    size: u32,
) -> Outcome<u32> {
    process_image_file_name(context, process, buffer, size, true)
}

/// The NT device path of the mapped view or image that contains an address.
fn mapped_name_for(
    state: &ServicesState,
    memory: &GuestMemory,
    registry: &ModuleServiceContext,
    address: u64,
) -> Option<String> {
    {
        let views = state.mapping_views.lock().expect("process mapping views");
        if let Some((&base, view)) = views.range(..=address).next_back()
            && address - base < view.length
            && let Some(path) = view.path.as_deref()
            && memory
                .query_memory(address)
                .is_some_and(|region| region.allocation_base == base && region.kind == MEM_MAPPED)
        {
            return Some(nt_device_path(path));
        }
    }
    let images = registry.image_modules(memory, &image_name(state));
    images
        .iter()
        .find(|image| {
            address
                .checked_sub(image.base)
                .is_some_and(|offset| offset < u64::from(image.size))
        })
        .map(|image| nt_device_path(&image.path))
}

fn mapped_file_name(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    address: u64,
    buffer: u64,
    size: u32,
    wide: bool,
) -> Outcome<u32> {
    let state = context.state;
    let teb = context.teb;
    if !process_handle_ok(state, process) {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    if size == 0 || buffer == 0 {
        return state.fail(teb, insufficient_buffer_error(), 0);
    }
    let width = if wide { 2usize } else { 1 };
    if !context.memory.can_write(buffer, size as usize * width) {
        return state.fail(teb, ERROR_NOACCESS, 0);
    }
    let Some(name) = mapped_name_for(state, context.memory, registry, address) else {
        return state.fail(teb, mapped_file_error(), 0);
    };
    let encoded = if wide {
        name.encode_utf16().count()
    } else {
        name.len()
    };
    if encoded >= size as usize {
        // The documented answer to a short buffer: the name is truncated to
        // `nSize` characters including the terminator, the call returns
        // `nSize`, and the last error is ERROR_INSUFFICIENT_BUFFER.
        write_c_string(context.memory, buffer, size, &name, wide);
        state.set_last_error(teb, ERROR_INSUFFICIENT_BUFFER);
        return Ok(size);
    }
    match write_c_string(context.memory, buffer, size, &name, wide) {
        Some(written) => Ok(written),
        None => state.fail(teb, ERROR_NOACCESS, 0),
    }
}

pub(crate) fn get_mapped_file_name_a(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    address: u64,
    buffer: u64,
    size: u32,
) -> Outcome<u32> {
    mapped_file_name(context, registry, process, address, buffer, size, false)
}

pub(crate) fn get_mapped_file_name_w(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    process: u64,
    address: u64,
    buffer: u64,
    size: u32,
) -> Outcome<u32> {
    mapped_file_name(context, registry, process, address, buffer, size, true)
}

/// `GetProcessMemoryInfo`: one of the three documented counter structures,
/// selected by the exact `cb` the caller stored. A different size is refused
/// with `ERROR_INSUFFICIENT_BUFFER`; Xenora does not guess which prefix the
/// caller meant.
pub(crate) fn get_process_memory_info(
    context: &mut ServiceContext<'_>,
    process: u64,
    counters: u64,
    cb: u32,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if !process_handle_ok(state, process) {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    if !matches!(
        cb,
        PROCESS_MEMORY_COUNTERS_SIZE
            | PROCESS_MEMORY_COUNTERS_EX_SIZE
            | PROCESS_MEMORY_COUNTERS_EX2_SIZE
    ) {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, false);
    }
    if counters == 0 || !context.memory.can_write(counters, cb as usize) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let (working_set, private) = context.memory.commitment();
    // The `_EX2` extension splits the working set into private bytes and
    // shared commit, which is everything backed by an image or a section.
    let shared = working_set.saturating_sub(private);
    let peak_working_set = state.record_working_set(working_set);
    let peak_private = state.record_private_usage(private);
    let mut info = vec![0u8; cb as usize];
    let words: [(usize, u64); 11] = [
        (8, peak_working_set),
        (16, working_set),
        (24, 0),
        (32, 0),
        (40, 0),
        (48, 0),
        (56, private),
        (64, peak_private),
        (72, private),
        (80, private),
        (88, shared),
    ];
    for (offset, value) in words {
        if offset + 8 <= info.len() {
            info[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
    }
    info[0..4].copy_from_slice(&cb.to_le_bytes());
    info[4..8].copy_from_slice(&0u32.to_le_bytes());
    context
        .memory
        .write_bytes(counters, &info)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

/// `GetPerformanceInfo`: the system totals `GlobalMemoryStatusEx` reports,
/// plus the live handle, process and thread counts.
pub(crate) fn get_performance_info(
    context: &mut ServiceContext<'_>,
    information: u64,
    cb: u32,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if cb != PERFORMANCE_INFORMATION_SIZE {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, false);
    }
    if information == 0 || !context.memory.can_write(information, cb as usize) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    // `CommitTotal` is every committed page, counted the same way
    // `QueryWorkingSet` counts its entries: each committed region rounds up.
    // The peak is derived from the byte peak, which tracks the same total.
    let (committed, _private) = context.memory.commitment();
    let committed = committed.min(TOTAL_COMMIT);
    let committed_pages = committed_pages(context.memory).len() as u64;
    let peak = state
        .record_working_set(committed)
        .div_ceil(PAGE_SIZE)
        .max(committed_pages);
    let pages = |bytes: u64| bytes.div_ceil(PAGE_SIZE);
    let mut info = [0u8; PERFORMANCE_INFORMATION_SIZE as usize];
    info[0..4].copy_from_slice(&PERFORMANCE_INFORMATION_SIZE.to_le_bytes());
    let words: [(usize, u64); 10] = [
        (8, committed_pages),
        (16, pages(TOTAL_COMMIT)),
        (24, peak),
        (32, pages(TOTAL_COMMIT)),
        (40, pages(TOTAL_COMMIT.saturating_sub(committed))),
        (48, 0),
        (56, 0),
        (64, 0),
        (72, 0),
        (80, PAGE_SIZE),
    ];
    for (offset, value) in words {
        info[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
    let handles = state.open_handle_count() as u32;
    info[88..92].copy_from_slice(&handles.to_le_bytes());
    info[92..96].copy_from_slice(&(1 + child_process_ids(state).len() as u32).to_le_bytes());
    info[96..100].copy_from_slice(&live_thread_count(state).to_le_bytes());
    context
        .memory
        .write_bytes(information, &info)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

/// Every committed guest page, in address order. Each record is the page
/// address, its `PAGE_*` protection and whether it is a mapped section. The
/// address space is capped at 64 MiB, so a complete list stays small and the
/// caller's required count is always exact.
fn committed_pages(memory: &GuestMemory) -> Vec<(u64, u32, bool)> {
    let mut pages = Vec::new();
    let mut search = 0u64;
    while let Some((base, end)) = memory.first_region_overlap(search, u64::MAX) {
        let mut address = base;
        while address < end {
            let Some(region) = memory.query_memory(address) else {
                break;
            };
            if region.state & MEM_COMMIT != 0 && region.region_size > 0 {
                // One record per committed page, as the structure documents.
                let stop = end.min(address.saturating_add(region.region_size));
                let shared = shared_kind(region.kind);
                let mut page = address;
                while page < stop {
                    pages.push((page, region.protect, shared));
                    let Some(next_page) = page.checked_add(PAGE_SIZE) else {
                        break;
                    };
                    if next_page <= page {
                        break;
                    }
                    page = next_page;
                }
            }
            let step = region.region_size.max(1);
            let Some(next) = address.checked_add(step) else {
                break;
            };
            if next <= address {
                break;
            }
            address = next;
        }
        let Some(next) = end.checked_add(1).or_else(|| base.checked_add(1)) else {
            break;
        };
        if next <= search {
            break;
        }
        search = next;
    }
    pages
}

/// `QueryWorkingSet`: the documented working-set blocks. When the buffer is
/// too small the function stores the required entry count and fails with
/// `ERROR_BAD_LENGTH`, exactly the contract the header documents.
pub(crate) fn query_working_set(
    context: &mut ServiceContext<'_>,
    process: u64,
    buffer: u64,
    cb: u32,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if !process_handle_ok(state, process) {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    if buffer == 0
        || !context
            .memory
            .can_write(buffer, WORKING_SET_INFORMATION_HEADER as usize)
    {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let pages = committed_pages(context.memory);
    let required = (WORKING_SET_INFORMATION_HEADER as usize + 8 * pages.len()) as u32;
    context
        .memory
        .write_u64(buffer, pages.len() as u64)
        .map_err(ExitReason::MemoryFault)?;
    if cb < required {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    if !context.memory.can_write(buffer, required as usize) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    for (index, (address, protect, shared)) in pages.iter().enumerate() {
        // PSAPI_WORKING_SET_BLOCK: Protection bits 0-4, ShareCount bits 5-7,
        // Shared bit 8, VirtualPage bits 12-63.
        let protection = u64::from(protect & 0x1F);
        let shared = u64::from(*shared) << 8;
        let block = protection | (1u64 << 5) | shared | ((address >> 12) << 12);
        context
            .memory
            .write_u64(
                buffer + WORKING_SET_INFORMATION_HEADER as u64 + index as u64 * 8,
                block,
            )
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(true)
}

/// `QueryWorkingSetEx`: per-address validity and protection. An uncommitted
/// page answers `Valid = 0` with the documented `Bad` bit; a committed page
/// reports the `VirtualQuery` protection in `Win32Protection`.
pub(crate) fn query_working_set_ex(
    context: &mut ServiceContext<'_>,
    process: u64,
    buffer: u64,
    cb: u32,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if !process_handle_ok(state, process) {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    if !cb.is_multiple_of(WORKING_SET_EX_INFORMATION_SIZE) {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    if buffer == 0 || !context.memory.can_write(buffer, cb as usize) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let count = cb / WORKING_SET_EX_INFORMATION_SIZE;
    for index in 0..count {
        let at = buffer + u64::from(index) * u64::from(WORKING_SET_EX_INFORMATION_SIZE);
        let address = context
            .memory
            .read_u64(at)
            .map_err(ExitReason::MemoryFault)?;
        let region = context.memory.query_memory(address);
        // PSAPI_WORKING_SET_EX_BLOCK: Valid is bit 0, ShareCount bits 1-3,
        // Win32Protection bits 4-14, Shared bit 15. An image or a section view
        // is shared by construction; private memory is not.
        let flags = match region {
            Some(region) if region.state & MEM_COMMIT != 0 => {
                let shared = if shared_kind(region.kind) {
                    1u64 << 15
                } else {
                    0
                };
                1u64 | (1u64 << 1) | (u64::from(region.protect & 0x7FF) << 4) | shared
            }
            _ => 1u64 << 31,
        };
        context
            .memory
            .write_u64(at + 8, flags)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(true)
}

/// `EmptyWorkingSet`: the synthetic working set has no trimable host pages,
/// so the call succeeds and changes nothing.
pub(crate) fn empty_working_set(context: &mut ServiceContext<'_>, process: u64) -> Outcome<bool> {
    let state = context.state;
    if !process_handle_ok(state, process) {
        return state.fail(context.teb, ERROR_INVALID_HANDLE, false);
    }
    Ok(true)
}

/// `InitializeProcessForWsWatch`: starts an empty watch window. No page
/// faults are modeled, so the window never records an entry.
pub(crate) fn initialize_process_for_ws_watch(
    context: &mut ServiceContext<'_>,
    process: u64,
) -> Outcome<bool> {
    let state = context.state;
    if !process_handle_ok(state, process) {
        return state.fail(context.teb, ERROR_INVALID_HANDLE, false);
    }
    Ok(true)
}

fn ws_watch(context: &mut ServiceContext<'_>, process: u64, buffer: u64, cb: u32) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if !process_handle_ok(state, process) {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    if cb < WS_WATCH_INFORMATION_SIZE {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    if buffer == 0
        || !context
            .memory
            .can_write(buffer, WS_WATCH_INFORMATION_SIZE as usize)
    {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let empty = [0u8; WS_WATCH_INFORMATION_SIZE as usize];
    context
        .memory
        .write_bytes(buffer, &empty)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

pub(crate) fn get_ws_changes(
    context: &mut ServiceContext<'_>,
    process: u64,
    buffer: u64,
    cb: u32,
) -> Outcome<bool> {
    ws_watch(context, process, buffer, cb)
}

/// `GetWsChangesEx`: the extended watch record, with the input/output `cb`
/// the header documents. The empty record is 24 bytes.
pub(crate) fn get_ws_changes_ex(
    context: &mut ServiceContext<'_>,
    process: u64,
    buffer: u64,
    cb: u64,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if !process_handle_ok(state, process) {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    }
    if cb == 0 || !context.memory.can_write(cb, 4) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let size = context
        .memory
        .read_u32(cb)
        .map_err(ExitReason::MemoryFault)?;
    if size < WS_WATCH_INFORMATION_EX_SIZE {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    if buffer == 0
        || !context
            .memory
            .can_write(buffer, WS_WATCH_INFORMATION_EX_SIZE as usize)
    {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let empty = [0u8; WS_WATCH_INFORMATION_EX_SIZE as usize];
    context
        .memory
        .write_bytes(buffer, &empty)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_u32(cb, WS_WATCH_INFORMATION_EX_SIZE)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

/// `EnumDeviceDrivers`: the synthetic machine has no kernel-mode drivers, so
/// the required byte count is zero and the call succeeds.
pub(crate) fn enum_device_drivers(
    context: &mut ServiceContext<'_>,
    _list: u64,
    _cb: u32,
    needed: u64,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if needed == 0 || !context.memory.can_write(needed, 4) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    context
        .memory
        .write_u32(needed, 0)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

/// A driver-name query for an image base the empty driver list never
/// returned. `size` is validated first, as the documented order requires.
fn device_driver_name(context: &mut ServiceContext<'_>, size: u32) -> Outcome<u32> {
    let state = context.state;
    let teb = context.teb;
    if size == 0 {
        return state.fail(teb, insufficient_buffer_error(), 0);
    }
    state.fail(teb, ERROR_INVALID_PARAMETER, 0)
}

pub(crate) fn get_device_driver_base_name_a(
    context: &mut ServiceContext<'_>,
    _image: u64,
    _buffer: u64,
    size: u32,
) -> Outcome<u32> {
    device_driver_name(context, size)
}

pub(crate) fn get_device_driver_base_name_w(
    context: &mut ServiceContext<'_>,
    _image: u64,
    _buffer: u64,
    size: u32,
) -> Outcome<u32> {
    device_driver_name(context, size)
}

pub(crate) fn get_device_driver_file_name_a(
    context: &mut ServiceContext<'_>,
    _image: u64,
    _buffer: u64,
    size: u32,
) -> Outcome<u32> {
    device_driver_name(context, size)
}

pub(crate) fn get_device_driver_file_name_w(
    context: &mut ServiceContext<'_>,
    _image: u64,
    _buffer: u64,
    size: u32,
) -> Outcome<u32> {
    device_driver_name(context, size)
}

/// `EnumPageFilesA/W`: the synthetic paging file is a capacity policy, not a
/// file object, so the enumeration is valid and empty and the callback never
/// runs.
pub(crate) fn enum_page_files(
    _context: &mut ServiceContext<'_>,
    _callback: u64,
    _parameter: u64,
) -> Outcome<bool> {
    Ok(true)
}
