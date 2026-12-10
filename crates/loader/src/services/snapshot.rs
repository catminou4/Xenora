// SPDX-License-Identifier: GPL-3.0-or-later

//! Toolhelp32 snapshots of the synthetic guest process.
//!
//! Documented (Microsoft Learn, `tlhelp32.h`): `CreateToolhelp32Snapshot`
//! captures the requested lists at the instant of the call and answers a
//! handle that `CloseHandle` releases; the `Process32`, `Thread32`,
//! `Module32` and `Heap32List` enumerations walk the captured lists one entry
//! per call, and `ERROR_NO_MORE_FILES` ends them. `Heap32First`/`Heap32Next`
//! and `Toolhelp32ReadProcessMemory` are standalone calls that read live
//! state, not the snapshot.
//!
//! The machine has one guest process plus its synthetic children. A child
//! shares the machine's filesystem but not an address space, so its threads,
//! modules, heaps and memory are not modeled; a heap or module snapshot naming
//! a child id is refused rather than invented, while a process or thread list
//! ignores the process id as documented and includes every process.
//!
//! This module also owns the enumeration structures' exact x64 layouts:
//! `PROCESSENTRY32(W)` is 304/568 bytes, `THREADENTRY32` is 28,
//! `MODULEENTRY32(W)` is 568/1080, `HEAPLIST32` is 32 and `HEAPENTRY32` is
//! 56. Every `dwSize` field must equal the structure size exactly, as the
//! documented contract requires, and every name is truncated inside its
//! fixed character array with a terminating NUL.

use super::{
    ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOACCESS, GuestObject, image_name,
};
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::runtime::ServiceContext;
use crate::services::ServicesState;
use crate::services::modules::ModuleServiceContext;
use std::sync::{Arc, Mutex};

type Outcome<T> = Result<T, ExitReason>;

/// `ERROR_BAD_LENGTH`: a structure's `dwSize` is not its size.
const ERROR_BAD_LENGTH: u32 = 24;
/// `ERROR_NO_MORE_FILES`: the enumeration has no further entry.
const ERROR_NO_MORE_FILES: u32 = 18;
/// `ERROR_PARTIAL_COPY`: the readable prefix of a memory range was copied.
const ERROR_PARTIAL_COPY: u32 = 299;
/// `ERROR_NOT_ENOUGH_MEMORY`: the handle table is full.
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;

/// `INVALID_HANDLE_VALUE`, the documented failure answer of
/// `CreateToolhelp32Snapshot`.
pub(super) const INVALID_SNAPSHOT: u64 = u64::MAX;

/// Snapshot flags (`tlhelp32.h`).
const TH32CS_SNAPHEAPLIST: u32 = 0x0000_0001;
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
const TH32CS_SNAPMODULE: u32 = 0x0000_0008;
const TH32CS_SNAPMODULE32: u32 = 0x0000_0010;
const TH32CS_SNAPALL: u32 =
    TH32CS_SNAPHEAPLIST | TH32CS_SNAPPROCESS | TH32CS_SNAPTHREAD | TH32CS_SNAPMODULE;
const TH32CS_INHERIT: u32 = 0x8000_0000;
const KNOWN_FLAGS: u32 = TH32CS_SNAPALL | TH32CS_SNAPMODULE32 | TH32CS_INHERIT;

/// `HF32_DEFAULT` marks the process heap in a `HEAPLIST32`.
const HF32_DEFAULT: u32 = 1;

/// Exact x64 structure sizes and field offsets.
const PROCESS_ENTRY_A_SIZE: usize = 304;
const PROCESS_ENTRY_W_SIZE: usize = 568;
const PROCESS_ENTRY_PID: usize = 8;
const PROCESS_ENTRY_THREADS: usize = 28;
const PROCESS_ENTRY_PARENT: usize = 32;
const PROCESS_ENTRY_BASE_PRI: usize = 36;
const PROCESS_ENTRY_FLAGS: usize = 40;
const PROCESS_ENTRY_NAME: usize = 44;

const THREAD_ENTRY_SIZE: usize = 28;
const THREAD_ENTRY_ID: usize = 8;
const THREAD_ENTRY_OWNER: usize = 12;
const THREAD_ENTRY_BASE_PRI: usize = 16;

const MODULE_ENTRY_A_SIZE: usize = 568;
const MODULE_ENTRY_W_SIZE: usize = 1080;
const MODULE_ENTRY_ID: usize = 4;
const MODULE_ENTRY_PID: usize = 8;
const MODULE_ENTRY_GLOBAL_USAGE: usize = 12;
const MODULE_ENTRY_PROCESS_USAGE: usize = 16;
const MODULE_ENTRY_BASE: usize = 24;
const MODULE_ENTRY_SIZE: usize = 32;
const MODULE_ENTRY_HANDLE: usize = 40;
const MODULE_ENTRY_NAME: usize = 48;
const MODULE_ENTRY_PATH_A: usize = 304;
const MODULE_ENTRY_PATH_W: usize = 560;

const HEAP_LIST_SIZE: usize = 32;
const HEAP_LIST_PID: usize = 8;
const HEAP_LIST_ID: usize = 16;
const HEAP_LIST_FLAGS: usize = 24;

const HEAP_ENTRY_SIZE: usize = 56;
const HEAP_ENTRY_HANDLE: usize = 8;
const HEAP_ENTRY_ADDRESS: usize = 16;
const HEAP_ENTRY_BLOCK_SIZE: usize = 24;
const HEAP_ENTRY_FLAGS: usize = 32;
const HEAP_ENTRY_LOCK_COUNT: usize = 36;
const HEAP_ENTRY_RESERVED: usize = 40;
const HEAP_ENTRY_PID: usize = 44;
const HEAP_ENTRY_HEAP_ID: usize = 48;

/// `LF32_FIXED`: the synthetic heap has fixed blocks only.
const LF32_FIXED: u32 = 1;

/// Upper bounds keep every snapshot allocation and every page walk finite,
/// whatever the guest asks for. The values are Xenora policy, not limits the
/// documented API states.
const MAX_THREADS: usize = 1024;
const MAX_MODULES: usize = 256;
const MAX_HEAPS: usize = 256;

/// The process list captured by one snapshot.
#[derive(Clone)]
struct ProcessEntry {
    pid: u32,
    parent: u32,
    threads: u32,
    base_priority: i32,
    name: String,
}

/// The thread list captured by one snapshot.
#[derive(Clone)]
struct ThreadEntry {
    id: u32,
    owner: u32,
    base_priority: i32,
}

/// The module list captured by one snapshot.
#[derive(Clone)]
struct ModuleEntry {
    name: String,
    path: String,
    base: u64,
    size: u32,
}

/// One heap from the captured heap list.
#[derive(Clone, Copy)]
struct HeapEntry {
    id: u64,
    default: bool,
}

#[derive(Default)]
struct Cursors {
    processes: usize,
    threads: usize,
    modules: usize,
    heaps: usize,
}

/// A captured Toolhelp32 snapshot. The lists are frozen at creation; the
/// cursors only advance the enumerations of that captured data.
pub(crate) struct Snapshot {
    process_id: u32,
    processes: Vec<ProcessEntry>,
    threads: Vec<ThreadEntry>,
    modules: Vec<ModuleEntry>,
    heaps: Vec<HeapEntry>,
    cursors: Cursors,
}

fn flag(flags: u32, wanted: u32) -> bool {
    flags & wanted != 0
}

/// Base priority of a thread: the documented normal class base (8) plus the
/// process priority the guest set with `SetThreadPriority`, kept inside the
/// documented 0..31 range. Xenora models one process-wide priority.
fn base_priority(state: &ServicesState) -> i32 {
    let priority = state
        .main_thread_priority
        .load(std::sync::atomic::Ordering::Relaxed);
    (8 + priority).clamp(0, 31)
}

/// The live synthetic children of this process, with the image name each was
/// launched as. A child without a recorded name inherits the parent's.
fn child_processes(state: &ServicesState) -> Vec<(u32, String, u32)> {
    let objects = state.objects.lock().expect("guest object state");
    let mut children: Vec<(u32, String, u32)> = objects
        .child_processes
        .iter()
        .filter_map(|(&pid, process)| {
            let process = process.upgrade()?;
            let name = process.image_name.clone();
            Some((pid, name, process.parent_id))
        })
        .collect();
    children.sort_by_key(|(pid, _, _)| *pid);
    children
}

fn capture(
    state: &ServicesState,
    memory: &GuestMemory,
    registry: &ModuleServiceContext,
    flags: u32,
) -> Snapshot {
    let process_id = state.process_id;
    let priority = base_priority(state);
    let name = image_name(state);

    let processes = if flag(flags, TH32CS_SNAPPROCESS) {
        let threads = live_thread_ids(state).len() as u32;
        let mut processes = vec![ProcessEntry {
            pid: process_id,
            parent: state.parent_process_id,
            threads,
            base_priority: priority,
            name: name.clone(),
        }];
        for (pid, child_name, parent) in child_processes(state) {
            processes.push(ProcessEntry {
                pid,
                parent,
                threads: 1,
                base_priority: priority,
                name: if child_name.is_empty() {
                    name.clone()
                } else {
                    child_name
                },
            });
        }
        processes
    } else {
        Vec::new()
    };

    let threads = if flag(flags, TH32CS_SNAPTHREAD) {
        live_thread_ids(state)
            .into_iter()
            .take(MAX_THREADS)
            .map(|id| ThreadEntry {
                id,
                owner: process_id,
                base_priority: priority,
            })
            .collect()
    } else {
        Vec::new()
    };

    // SNAPMODULE32 alone asks for 32-bit modules; the machine has none, so
    // the list stays empty rather than reporting 64-bit images as 32-bit.
    let modules = if flag(flags, TH32CS_SNAPMODULE) {
        registry
            .image_modules(memory, &name)
            .into_iter()
            .take(MAX_MODULES)
            .map(|module| ModuleEntry {
                name: module.name,
                path: module.path,
                base: module.base,
                size: module.size,
            })
            .collect()
    } else {
        Vec::new()
    };

    let heaps = if flag(flags, TH32CS_SNAPHEAPLIST) {
        memory
            .heap_handles()
            .into_iter()
            .filter(|&heap| super::heap::is_public_heap(state, memory, heap))
            .take(MAX_HEAPS)
            .map(|id| HeapEntry {
                id,
                default: id == PROCESS_HEAP,
            })
            .collect()
    } else {
        Vec::new()
    };

    Snapshot {
        process_id,
        processes,
        threads,
        modules,
        heaps,
        cursors: Cursors::default(),
    }
}

fn live_thread_ids(state: &ServicesState) -> Vec<u32> {
    let table = state.threads.lock().expect("guest thread table");
    table
        .threads
        .iter()
        .filter(|(_, thread)| thread.exit.is_none())
        .map(|(&id, _)| id)
        .collect()
}

fn snapshot_handle(state: &ServicesState, handle: u64) -> Option<Arc<Mutex<Snapshot>>> {
    let objects = state.objects.lock().expect("guest object state");
    match objects.handles.get(&handle) {
        Some(GuestObject::Snapshot(snapshot)) => Some(Arc::clone(snapshot)),
        _ => None,
    }
}

/// `CreateToolhelp32Snapshot`: capture the requested lists and answer a
/// snapshot handle. A null process id means the calling process. Only flags
/// the documented header defines are accepted, and at least one list must be
/// requested.
pub(crate) fn create_toolhelp32_snapshot(
    context: &mut ServiceContext<'_>,
    registry: &ModuleServiceContext,
    flags: u32,
    pid: u32,
) -> Outcome<u64> {
    let state = context.state;
    let teb = context.teb;
    // `th32ProcessID` scopes only the heap and module lists; for a process or
    // thread list it is ignored and every process is included. The synthetic
    // machine has one real process, so a foreign id for a scoped list stays an
    // error, matching the module services.
    let pid_scoped = flags & (TH32CS_SNAPHEAPLIST | TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32) != 0;
    if flags & !KNOWN_FLAGS != 0
        || flags & (TH32CS_SNAPALL | TH32CS_SNAPMODULE32) == 0
        || pid_scoped && pid != 0 && pid != state.process_id
    {
        return state.fail(teb, ERROR_INVALID_PARAMETER, INVALID_SNAPSHOT);
    }
    let snapshot = capture(state, context.memory, registry, flags);
    let mut objects = state.objects.lock().expect("guest object state");
    let Some(handle) = objects.next_handle() else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, INVALID_SNAPSHOT);
    };
    objects.insert_handle(
        handle,
        GuestObject::Snapshot(Arc::new(Mutex::new(snapshot))),
    );
    Ok(handle)
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_i32(bytes: &mut [u8], offset: usize, value: i32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// Copy a name into a fixed character array, truncating to `capacity - 1`
/// characters and always terminating with NUL. Narrow output replaces a
/// non-ASCII byte with `?`, the documented ANSI behavior of the A forms in a
/// machine with no code page of its own.
fn put_name(bytes: &mut [u8], offset: usize, capacity: usize, name: &str, wide: bool) {
    let limit = capacity - 1;
    if wide {
        let mut written = 0usize;
        for (index, unit) in name.encode_utf16().take(limit).enumerate() {
            let at = offset + index * 2;
            bytes[at..at + 2].copy_from_slice(&unit.to_le_bytes());
            written = index + 1;
        }
        let at = offset + written * 2;
        bytes[at..at + 2].copy_from_slice(&0u16.to_le_bytes());
    } else {
        let mut written = 0usize;
        for (index, byte) in name.bytes().take(limit).enumerate() {
            bytes[offset + index] = if byte.is_ascii() { byte } else { b'?' };
            written = index + 1;
        }
        bytes[offset + written] = 0;
    }
}

fn read_size(memory: &GuestMemory, entry: u64) -> Outcome<u32> {
    memory.read_u32(entry).map_err(ExitReason::MemoryFault)
}

fn process32(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
    first: bool,
    wide: bool,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    let Some(snapshot) = snapshot_handle(state, handle) else {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    };
    let size = if wide {
        PROCESS_ENTRY_W_SIZE
    } else {
        PROCESS_ENTRY_A_SIZE
    };
    if entry == 0 || !context.memory.can_write(entry, 4) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    if read_size(context.memory, entry)? as usize != size {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    if !context.memory.can_write(entry, size) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let mut snapshot = snapshot.lock().expect("toolhelp snapshot");
    if first {
        snapshot.cursors.processes = 0;
    }
    let index = snapshot.cursors.processes;
    let Some(process) = snapshot.processes.get(index).cloned() else {
        return state.fail(teb, ERROR_NO_MORE_FILES, false);
    };
    snapshot.cursors.processes = index + 1;
    drop(snapshot);
    let mut bytes = vec![0u8; size];
    put_u32(&mut bytes, 0, size as u32);
    put_u32(&mut bytes, PROCESS_ENTRY_PID, process.pid);
    put_u32(&mut bytes, PROCESS_ENTRY_THREADS, process.threads);
    put_u32(&mut bytes, PROCESS_ENTRY_PARENT, process.parent);
    put_i32(&mut bytes, PROCESS_ENTRY_BASE_PRI, process.base_priority);
    put_u32(&mut bytes, PROCESS_ENTRY_FLAGS, 0);
    put_name(&mut bytes, PROCESS_ENTRY_NAME, 260, &process.name, wide);
    context
        .memory
        .write_bytes(entry, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

pub(crate) fn process32_first_w(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    process32(context, handle, entry, true, true)
}

pub(crate) fn process32_next_w(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    process32(context, handle, entry, false, true)
}

pub(crate) fn process32_first(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    process32(context, handle, entry, true, false)
}

pub(crate) fn process32_next(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    process32(context, handle, entry, false, false)
}

fn thread32(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
    first: bool,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    let Some(snapshot) = snapshot_handle(state, handle) else {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    };
    if entry == 0 || !context.memory.can_write(entry, 4) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    if read_size(context.memory, entry)? as usize != THREAD_ENTRY_SIZE {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    if !context.memory.can_write(entry, THREAD_ENTRY_SIZE) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let mut snapshot = snapshot.lock().expect("toolhelp snapshot");
    if first {
        snapshot.cursors.threads = 0;
    }
    let index = snapshot.cursors.threads;
    let Some(thread) = snapshot.threads.get(index).cloned() else {
        return state.fail(teb, ERROR_NO_MORE_FILES, false);
    };
    snapshot.cursors.threads = index + 1;
    drop(snapshot);
    let mut bytes = [0u8; THREAD_ENTRY_SIZE];
    put_u32(&mut bytes, 0, THREAD_ENTRY_SIZE as u32);
    put_u32(&mut bytes, THREAD_ENTRY_ID, thread.id);
    put_u32(&mut bytes, THREAD_ENTRY_OWNER, thread.owner);
    put_i32(&mut bytes, THREAD_ENTRY_BASE_PRI, thread.base_priority);
    put_i32(&mut bytes, THREAD_ENTRY_BASE_PRI + 4, 0);
    put_u32(&mut bytes, THREAD_ENTRY_BASE_PRI + 8, 0);
    context
        .memory
        .write_bytes(entry, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

pub(crate) fn thread32_first(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    thread32(context, handle, entry, true)
}

pub(crate) fn thread32_next(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    thread32(context, handle, entry, false)
}

fn module32(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
    first: bool,
    wide: bool,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    let Some(snapshot) = snapshot_handle(state, handle) else {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    };
    let size = if wide {
        MODULE_ENTRY_W_SIZE
    } else {
        MODULE_ENTRY_A_SIZE
    };
    if entry == 0 || !context.memory.can_write(entry, 4) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    if read_size(context.memory, entry)? as usize != size {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    if !context.memory.can_write(entry, size) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let mut snapshot = snapshot.lock().expect("toolhelp snapshot");
    if first {
        snapshot.cursors.modules = 0;
    }
    let index = snapshot.cursors.modules;
    let Some(module) = snapshot.modules.get(index).cloned() else {
        return state.fail(teb, ERROR_NO_MORE_FILES, false);
    };
    snapshot.cursors.modules = index + 1;
    drop(snapshot);
    let mut bytes = vec![0u8; size];
    put_u32(&mut bytes, 0, size as u32);
    put_u32(&mut bytes, MODULE_ENTRY_ID, 1);
    put_u32(&mut bytes, MODULE_ENTRY_PID, state.process_id);
    put_u32(&mut bytes, MODULE_ENTRY_GLOBAL_USAGE, 0xFFFF);
    put_u32(&mut bytes, MODULE_ENTRY_PROCESS_USAGE, 0xFFFF);
    put_u64(&mut bytes, MODULE_ENTRY_BASE, module.base);
    put_u32(&mut bytes, MODULE_ENTRY_SIZE, module.size);
    put_u64(&mut bytes, MODULE_ENTRY_HANDLE, module.base);
    put_name(&mut bytes, MODULE_ENTRY_NAME, 256, &module.name, wide);
    let path_offset = if wide {
        MODULE_ENTRY_PATH_W
    } else {
        MODULE_ENTRY_PATH_A
    };
    put_name(&mut bytes, path_offset, 260, &module.path, wide);
    context
        .memory
        .write_bytes(entry, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

pub(crate) fn module32_first_w(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    module32(context, handle, entry, true, true)
}

pub(crate) fn module32_next_w(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    module32(context, handle, entry, false, true)
}

pub(crate) fn module32_first(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    module32(context, handle, entry, true, false)
}

pub(crate) fn module32_next(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    module32(context, handle, entry, false, false)
}

fn heap32_list(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
    first: bool,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    let Some(snapshot) = snapshot_handle(state, handle) else {
        return state.fail(teb, ERROR_INVALID_HANDLE, false);
    };
    if entry == 0 || !context.memory.can_write(entry, HEAP_LIST_SIZE) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    // `HEAPLIST32::dwSize` is SIZE_T.
    let size = context
        .memory
        .read_u64(entry)
        .map_err(ExitReason::MemoryFault)?;
    if size as usize != HEAP_LIST_SIZE {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    let mut snapshot = snapshot.lock().expect("toolhelp snapshot");
    if first {
        snapshot.cursors.heaps = 0;
    }
    let index = snapshot.cursors.heaps;
    let Some(heap) = snapshot.heaps.get(index).copied() else {
        return state.fail(teb, ERROR_NO_MORE_FILES, false);
    };
    snapshot.cursors.heaps = index + 1;
    let process_id = snapshot.process_id;
    drop(snapshot);
    let mut bytes = [0u8; HEAP_LIST_SIZE];
    put_u64(&mut bytes, 0, HEAP_LIST_SIZE as u64);
    put_u32(&mut bytes, HEAP_LIST_PID, process_id);
    put_u64(&mut bytes, HEAP_LIST_ID, heap.id);
    put_u32(
        &mut bytes,
        HEAP_LIST_FLAGS,
        if heap.default { HF32_DEFAULT } else { 0 },
    );
    context
        .memory
        .write_bytes(entry, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

pub(crate) fn heap32_list_first(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    heap32_list(context, handle, entry, true)
}

pub(crate) fn heap32_list_next(
    context: &mut ServiceContext<'_>,
    handle: u64,
    entry: u64,
) -> Outcome<bool> {
    heap32_list(context, handle, entry, false)
}

fn write_heap_entry(
    memory: &mut GuestMemory,
    entry: u64,
    heap: u64,
    process: u32,
    block: (u64, usize),
) -> Outcome<bool> {
    let mut bytes = [0u8; HEAP_ENTRY_SIZE];
    put_u64(&mut bytes, 0, HEAP_ENTRY_SIZE as u64);
    put_u64(&mut bytes, HEAP_ENTRY_HANDLE, heap);
    put_u64(&mut bytes, HEAP_ENTRY_ADDRESS, block.0);
    put_u64(&mut bytes, HEAP_ENTRY_BLOCK_SIZE, block.1 as u64);
    put_u32(&mut bytes, HEAP_ENTRY_FLAGS, LF32_FIXED);
    put_u32(&mut bytes, HEAP_ENTRY_LOCK_COUNT, 0);
    put_u32(&mut bytes, HEAP_ENTRY_RESERVED, 0);
    put_u32(&mut bytes, HEAP_ENTRY_PID, process);
    put_u64(&mut bytes, HEAP_ENTRY_HEAP_ID, heap);
    memory
        .write_bytes(entry, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

/// `Heap32First` starts a fixed-block walk of one live heap. The heap must be
/// a public heap of this process; the hidden local-memory backing heap is an
/// implementation detail and is refused like the Win32 heap services refuse
/// it.
pub(crate) fn heap32_first(
    context: &mut ServiceContext<'_>,
    entry: u64,
    pid: u32,
    heap: u64,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if pid != 0 && pid != state.process_id {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    if entry == 0 || !context.memory.can_write(entry, HEAP_ENTRY_SIZE) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let size = context
        .memory
        .read_u64(entry)
        .map_err(ExitReason::MemoryFault)?;
    if size as usize != HEAP_ENTRY_SIZE {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    if !super::heap::is_public_heap(state, context.memory, heap) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    let Some(block) = super::heap::next_heap_block(context.memory, heap, 0) else {
        return state.fail(teb, ERROR_NO_MORE_FILES, false);
    };
    write_heap_entry(context.memory, entry, heap, state.process_id, block)
}

/// `Heap32Next` continues the walk from the block in the caller's entry.
pub(crate) fn heap32_next(context: &mut ServiceContext<'_>, entry: u64) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if entry == 0 || !context.memory.can_write(entry, HEAP_ENTRY_SIZE) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    let size = context
        .memory
        .read_u64(entry)
        .map_err(ExitReason::MemoryFault)?;
    if size as usize != HEAP_ENTRY_SIZE {
        return state.fail(teb, ERROR_BAD_LENGTH, false);
    }
    let heap = context
        .memory
        .read_u64(entry + HEAP_ENTRY_HEAP_ID as u64)
        .map_err(ExitReason::MemoryFault)?;
    let previous = context
        .memory
        .read_u64(entry + HEAP_ENTRY_ADDRESS as u64)
        .map_err(ExitReason::MemoryFault)?;
    if !super::heap::is_public_heap(state, context.memory, heap) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    let Some(block) = super::heap::next_heap_block(context.memory, heap, previous) else {
        return state.fail(teb, ERROR_NO_MORE_FILES, false);
    };
    write_heap_entry(context.memory, entry, heap, state.process_id, block)
}

/// `Toolhelp32ReadProcessMemory` copies a bounded range of the calling
/// process's memory. A range that stops being readable part-way copies the
/// readable prefix, reports it, and fails with `ERROR_PARTIAL_COPY`, as the
/// documented API reports a partial copy.
pub(crate) fn toolhelp32_read_process_memory(
    context: &mut ServiceContext<'_>,
    pid: u32,
    source: u64,
    destination: u64,
    size: u64,
    read_out: u64,
) -> Outcome<bool> {
    let state = context.state;
    let teb = context.teb;
    if pid != 0 && pid != state.process_id {
        return state.fail(teb, ERROR_INVALID_PARAMETER, false);
    }
    if read_out != 0 && !context.memory.can_write(read_out, 8) {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    if size == 0 {
        if read_out != 0 {
            context
                .memory
                .write_u64(read_out, 0)
                .map_err(ExitReason::MemoryFault)?;
        }
        return Ok(true);
    }
    if destination == 0 {
        return state.fail(teb, ERROR_NOACCESS, false);
    }
    const PAGE: u64 = 4096;
    let mut copied = 0u64;
    let mut failure = None;
    while copied < size {
        let at = source.checked_add(copied).ok_or(ERROR_PARTIAL_COPY);
        let Ok(at) = at else {
            failure = Some(ERROR_PARTIAL_COPY);
            break;
        };
        let within = at % PAGE;
        let chunk = (PAGE - within).min(size - copied);
        if !context.memory.can_read(at, chunk as usize) {
            failure = Some(ERROR_PARTIAL_COPY);
            break;
        }
        let mut bytes = vec![0u8; chunk as usize];
        if context.memory.read_bytes(at, &mut bytes).is_err() {
            failure = Some(ERROR_PARTIAL_COPY);
            break;
        }
        let target = destination.checked_add(copied);
        let Some(target) = target else {
            failure = Some(ERROR_PARTIAL_COPY);
            break;
        };
        if !context.memory.can_write(target, chunk as usize) {
            failure = Some(ERROR_NOACCESS);
            break;
        }
        if context.memory.write_bytes(target, &bytes).is_err() {
            failure = Some(ERROR_PARTIAL_COPY);
            break;
        }
        copied += chunk;
    }
    if read_out != 0 {
        context
            .memory
            .write_u64(read_out, copied)
            .map_err(ExitReason::MemoryFault)?;
    }
    if copied < size {
        let error = failure.unwrap_or(ERROR_PARTIAL_COPY);
        return state.fail(teb, error, false);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{PROCESS_ENTRY_W_SIZE, put_name};

    #[test]
    fn names_truncate_inside_their_fixed_array_with_a_terminator() {
        let mut bytes = vec![0xAAu8; PROCESS_ENTRY_W_SIZE];
        let long = "x".repeat(400);
        put_name(&mut bytes, 44, 260, &long, true);
        // 259 units fit and unit 259 is the terminator.
        let unit = |index: usize| {
            let at = 44 + index * 2;
            u16::from_le_bytes([bytes[at], bytes[at + 1]])
        };
        assert_eq!(unit(0), u16::from(b'x'));
        assert_eq!(unit(258), u16::from(b'x'));
        assert_eq!(unit(259), 0);
    }
}
