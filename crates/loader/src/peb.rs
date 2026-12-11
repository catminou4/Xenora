// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest process metadata for the hosted Win64 ABI. The layout follows
//! Microsoft's public winternl declarations and Windows 10 22H2 public debug
//! symbols (as indexed by the Vergilius Project). Only the fields maintained
//! by Xenora are populated.

use std::collections::BTreeMap;

use crate::memory::{GuestMemory, MemoryError, PROCESS_HEAP};
use crate::services::ServicesState;

const PEB_SIZE: usize = 0x7c8;
const LDR_OFFSET: u64 = 0x800;
const PARAMETERS_OFFSET: u64 = 0x900;
const PARAMETERS_SIZE: u32 = 0x440;
const HEAPS_OFFSET: u64 = 0x1000;
const MAX_PUBLIC_HEAPS: usize = 257;
const IMAGE_OFFSET: u64 = 0x2000;
const COMMAND_OFFSET: u64 = 0x12000;
const DIRECTORY_OFFSET: u64 = 0x22000;
const ENVIRONMENT_OFFSET: u64 = 0x32000;
const STRING_CAPACITY: usize = 0x10000;
const ENVIRONMENT_CAPACITY: usize = 0x100000;
const ENTRIES_OFFSET: u64 = ENVIRONMENT_OFFSET + ENVIRONMENT_CAPACITY as u64;
const ENTRY_STRIDE: u64 = 0x600;
const MAX_ENTRIES: usize = 2 * crate::module_graph::MAX_PACKAGE_MODULES;
const ARENA_SIZE: usize = ENTRIES_OFFSET as usize + MAX_ENTRIES * ENTRY_STRIDE as usize;
const TEB_PROCESS_ID: u64 = 0x40;
const TEB_THREAD_ID: u64 = 0x48;
const TEB_PEB: u64 = 0x60;

#[derive(Clone)]
pub(crate) struct ProcessEnvironment {
    base: u64,
    image_path: String,
    public_heaps: Vec<u64>,
    static_modules: Vec<LoaderModule>,
    entries: BTreeMap<u64, u64>,
}

#[derive(Clone)]
pub(crate) struct LoaderModule {
    pub name: String,
    pub base: u64,
    pub size: u32,
    pub entry: u64,
    pub dll: bool,
    pub references: u32,
    pub initialized: Option<usize>,
    pub disable_threads: bool,
    pub static_tls: bool,
}

pub(crate) struct ProcessParameters {
    pub image_path: String,
    pub command_line: String,
    pub directory: String,
    pub environment: Vec<(String, String)>,
    pub standard_handles: [u64; 3],
}

pub(crate) fn address(memory: &GuestMemory) -> u64 {
    memory
        .process_environment
        .as_ref()
        .map_or(0, |peb| peb.base)
}

pub(crate) fn image_path(memory: &GuestMemory) -> Option<&str> {
    memory
        .process_environment
        .as_ref()
        .map(|peb| peb.image_path.as_str())
}

pub(crate) fn has_static_tls(memory: &GuestMemory, base: u64) -> bool {
    memory.process_environment.as_ref().is_some_and(|peb| {
        peb.static_modules
            .iter()
            .any(|m| m.base == base && m.static_tls)
    })
}

pub(crate) fn main_handle_by_name(memory: &GuestMemory, normalized: &str) -> Option<u64> {
    let path = image_path(memory)?;
    let name = path.rsplit(['\\', '/']).next()?;
    memory
        .main_image
        .filter(|_| name.eq_ignore_ascii_case(normalized))
        .map(|image| image.base)
}

pub(crate) fn disable_static_threads(memory: &mut GuestMemory, base: u64) {
    if let Some(peb) = &mut memory.process_environment
        && let Some(module) = peb.static_modules.iter_mut().find(|m| m.base == base)
    {
        module.disable_threads = true;
    }
}

pub(crate) fn write_thread_identity(
    memory: &mut GuestMemory,
    teb: u64,
    process_id: u32,
    thread_id: u32,
) -> Result<(), MemoryError> {
    memory.write_u64(teb + TEB_PROCESS_ID, u64::from(process_id))?;
    memory.write_u64(teb + TEB_THREAD_ID, u64::from(thread_id))?;
    memory.write_u64(teb + TEB_PEB, address(memory))
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn put_unicode(
    memory: &mut GuestMemory,
    descriptor: u64,
    buffer: u64,
    text: &str,
    capacity: usize,
) -> Result<(), MemoryError> {
    let bytes = utf16(text);
    let length = u16::try_from(bytes.len()).map_err(|_| MemoryError::AllocationFailed)?;
    if bytes.len() > capacity {
        return Err(MemoryError::AllocationFailed);
    }
    memory.write_bytes(buffer, &bytes)?;
    put_unicode_descriptor(memory, descriptor, buffer, length)
}

fn put_unicode_descriptor(
    memory: &mut GuestMemory,
    descriptor: u64,
    buffer: u64,
    length: u16,
) -> Result<(), MemoryError> {
    memory.write_u16(descriptor, length - 2)?;
    memory.write_u16(descriptor + 2, length)?;
    memory.write_u64(descriptor + 8, buffer)
}

fn put_environment(
    memory: &mut GuestMemory,
    base: u64,
    entries: &[(String, String)],
) -> Result<(), MemoryError> {
    let mut bytes = Vec::new();
    for (name, value) in entries {
        bytes.extend(utf16(&format!("{name}={value}")));
        if bytes.len() > ENVIRONMENT_CAPACITY - 2 {
            return Err(MemoryError::AllocationFailed);
        }
    }
    if bytes.is_empty() {
        bytes.extend([0, 0]);
    }
    bytes.extend([0, 0]);
    memory.write_bytes(base + ENVIRONMENT_OFFSET, &bytes)?;
    let params = base + PARAMETERS_OFFSET;
    memory.write_u64(params + 0x80, base + ENVIRONMENT_OFFSET)?;
    memory.write_u64(params + 0x3f0, bytes.len() as u64)
}

pub(crate) fn initialize(
    memory: &mut GuestMemory,
    state: Option<&ServicesState>,
    teb: u64,
    static_modules: Vec<LoaderModule>,
) -> Result<(), MemoryError> {
    let main = memory.main_image.ok_or(MemoryError::AllocationFailed)?;
    let name = static_modules
        .iter()
        .find(|m| m.base == main.base)
        .map_or("program.exe", |m| m.name.as_str());
    let parameters = state.map_or_else(
        || ProcessParameters {
            image_path: format!("c:\\{name}"),
            command_line: name.to_owned(),
            directory: "c:\\".to_owned(),
            environment: Vec::new(),
            standard_handles: [0x101, 0x102, 0x103],
        },
        |state| state.peb_process_parameters(name),
    );
    let base = memory.find_free_span(
        ARENA_SIZE as u64,
        0x0000_7000_0000_0000,
        0x0000_7ff0_0000_0000,
        4096,
    )?;
    memory.map_process_metadata(base, ARENA_SIZE)?;
    let params = base + PARAMETERS_OFFSET;
    let ldr = base + LDR_OFFSET;

    // The PEB has a fixed supported Windows version, one process heap and a
    // processor count consistent with the simulated system profile.
    debug_assert!(PEB_SIZE as u64 <= LDR_OFFSET);
    memory.write_u64(base + 0x10, main.base)?;
    memory.write_u64(base + 0x18, ldr)?;
    memory.write_u64(base + 0x20, params)?;
    memory.write_u64(base + 0x30, PROCESS_HEAP)?;
    memory.write_u32(
        base + 0xb8,
        state.map_or(1, |s| s.guest_profile.processors.clamp(1, 64)),
    )?;
    memory.write_u32(base + 0xe8, 1)?;
    memory.write_u32(base + 0xec, MAX_PUBLIC_HEAPS as u32)?;
    memory.write_u64(base + 0xf0, base + HEAPS_OFFSET)?;
    memory.write_u64(base + HEAPS_OFFSET, PROCESS_HEAP)?;
    use crate::services::sysinfo::{
        GUEST_OS_BUILD, GUEST_OS_MAJOR, GUEST_OS_MINOR, GUEST_OS_PLATFORM,
    };
    memory.write_u32(base + 0x118, GUEST_OS_MAJOR)?;
    memory.write_u32(base + 0x11c, GUEST_OS_MINOR)?;
    memory.write_u16(base + 0x120, GUEST_OS_BUILD as u16)?;
    memory.write_u32(base + 0x124, GUEST_OS_PLATFORM)?;
    memory.write_u32(ldr, 0x58)?;
    memory.write_u8(ldr + 4, 1)?;
    memory.write_u32(params, PARAMETERS_SIZE)?;
    memory.write_u32(params + 4, PARAMETERS_SIZE)?;
    memory.write_u32(params + 8, 1)?;
    for (index, handle) in parameters.standard_handles.into_iter().enumerate() {
        memory.write_u64(params + 0x20 + index as u64 * 8, handle)?;
    }
    put_unicode(
        memory,
        params + 0x60,
        base + IMAGE_OFFSET,
        &parameters.image_path,
        STRING_CAPACITY,
    )?;
    put_unicode(
        memory,
        params + 0x70,
        base + COMMAND_OFFSET,
        &parameters.command_line,
        STRING_CAPACITY,
    )?;
    put_unicode(
        memory,
        params + 0x38,
        base + DIRECTORY_OFFSET,
        &parameters.directory,
        STRING_CAPACITY,
    )?;
    put_environment(memory, base, &parameters.environment)?;
    memory.process_environment = Some(ProcessEnvironment {
        base,
        image_path: parameters.image_path,
        public_heaps: vec![PROCESS_HEAP],
        static_modules,
        entries: BTreeMap::new(),
    });
    sync_modules(memory, &[])?;
    write_thread_identity(
        memory,
        teb,
        state.map_or(0x4100, |s| s.process_id),
        state.map_or(0x4104, |s| s.thread_id),
    )
}

pub(crate) fn set_directory(memory: &mut GuestMemory, path: &str) -> Result<(), MemoryError> {
    let base = address(memory);
    if base == 0 {
        return Ok(());
    }
    put_unicode(
        memory,
        base + PARAMETERS_OFFSET + 0x38,
        base + DIRECTORY_OFFSET,
        path,
        STRING_CAPACITY,
    )
}

pub(crate) fn record_heap(
    memory: &mut GuestMemory,
    handle: u64,
    create: bool,
) -> Result<(), MemoryError> {
    let Some(peb) = &mut memory.process_environment else {
        return Ok(());
    };
    if create {
        if peb.public_heaps.len() >= MAX_PUBLIC_HEAPS {
            return Err(MemoryError::AllocationFailed);
        }
        peb.public_heaps.push(handle);
    } else {
        peb.public_heaps.retain(|&heap| heap != handle);
    }
    let base = peb.base;
    let heaps = peb.public_heaps.clone();
    memory.write_u32(base + 0xe8, heaps.len() as u32)?;
    let mut bytes = Vec::with_capacity(MAX_PUBLIC_HEAPS * 8);
    for handle in heaps {
        bytes.extend(handle.to_le_bytes());
    }
    bytes.resize(MAX_PUBLIC_HEAPS * 8, 0);
    memory.write_bytes(base + HEAPS_OFFSET, &bytes)
}

pub(crate) fn set_standard_handle(
    memory: &mut GuestMemory,
    kind: u32,
    handle: u64,
) -> Result<(), MemoryError> {
    let base = address(memory);
    if base == 0 {
        return Ok(());
    }
    if let Some(index) = 0xffff_fff6u32.checked_sub(kind).filter(|&i| i < 3) {
        memory.write_u64(
            base + PARAMETERS_OFFSET + 0x20 + u64::from(index) * 8,
            handle,
        )?;
    }
    Ok(())
}

pub(crate) fn refresh_environment(
    memory: &mut GuestMemory,
    state: &ServicesState,
) -> Result<(), MemoryError> {
    let base = address(memory);
    if base == 0 {
        return Ok(());
    }
    put_environment(memory, base, &state.environment_block_entries())
}

fn link_list(memory: &mut GuestMemory, head: u64, nodes: &[u64]) -> Result<(), MemoryError> {
    let mut previous = head;
    for &node in nodes {
        memory.write_u64(previous, node)?;
        memory.write_u64(node + 8, previous)?;
        previous = node;
    }
    memory.write_u64(previous, head)?;
    memory.write_u64(head + 8, previous)
}

/// Publish static and dynamic metadata in stable slots. Removed entries are
/// cleared and their slots can be reused only once they leave every list.
pub(crate) fn sync_modules(
    memory: &mut GuestMemory,
    dynamic: &[LoaderModule],
) -> Result<(), MemoryError> {
    let Some(mut peb) = memory.process_environment.take() else {
        return Ok(());
    };
    let result = (|| {
        let all: Vec<_> = peb.static_modules.iter().chain(dynamic).collect();
        if all.len() > MAX_ENTRIES {
            return Err(MemoryError::AllocationFailed);
        }
        let retained: std::collections::BTreeSet<_> = all.iter().map(|m| m.base).collect();
        let mut removed = Vec::new();
        peb.entries.retain(|base, slot| {
            let keep = retained.contains(base);
            if !keep {
                removed.push(*slot);
            }
            keep
        });
        for slot in removed {
            memory.write_bytes(slot, &[0; ENTRY_STRIDE as usize])?;
        }
        let mut claimed: std::collections::BTreeSet<_> = peb.entries.values().copied().collect();
        let mut slots = Vec::with_capacity(all.len());
        let mut initialization = Vec::new();
        for module in all {
            let slot = if let Some(&slot) = peb.entries.get(&module.base) {
                slot
            } else {
                let slot = (0..MAX_ENTRIES as u64)
                    .map(|i| peb.base + ENTRIES_OFFSET + i * ENTRY_STRIDE)
                    .find(|slot| !claimed.contains(slot))
                    .ok_or(MemoryError::AllocationFailed)?;
                claimed.insert(slot);
                peb.entries.insert(module.base, slot);
                slot
            };
            memory.write_u64(slot + 0x30, module.base)?;
            memory.write_u64(slot + 0x38, module.entry)?;
            memory.write_u32(slot + 0x40, module.size)?;
            let basename = module
                .name
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(&module.name);
            let full_name = if module.name.contains(['\\', '/']) {
                module.name.clone()
            } else {
                format!("c:\\{}", module.name)
            };
            if module.dll {
                put_unicode(memory, slot + 0x48, slot + 0x120, &full_name, 0x260)?;
                put_unicode(memory, slot + 0x58, slot + 0x380, basename, 0x280)?;
            } else {
                let path = &peb.image_path;
                let basename = path.rsplit(['\\', '/']).next().unwrap_or(path);
                let path_len =
                    u16::try_from(utf16(path).len()).map_err(|_| MemoryError::AllocationFailed)?;
                let name_len = u16::try_from(utf16(basename).len())
                    .map_err(|_| MemoryError::AllocationFailed)?;
                let buffer = peb.base + IMAGE_OFFSET;
                put_unicode_descriptor(memory, slot + 0x48, buffer, path_len)?;
                put_unicode_descriptor(
                    memory,
                    slot + 0x58,
                    buffer + u64::from(path_len - name_len),
                    name_len,
                )?;
            }
            let flags = 0x40
                | if module.dll { 4 } else { 0 }
                | if module.initialized.is_some() {
                    1 << 19
                } else {
                    0
                }
                | if module.disable_threads { 1 << 18 } else { 0 };
            memory.write_u32(slot + 0x68, flags)?;
            memory.write_u16(
                slot + 0x6c,
                module.references.min(u32::from(u16::MAX)) as u16,
            )?;
            memory.write_u32(slot + 0x114, module.references)?;
            slots.push((module.base, slot));
            if module.dll
                && let Some(order) = module.initialized
            {
                initialization.push((order, slot + 0x20));
            }
        }
        let ldr = peb.base + LDR_OFFSET;
        link_list(
            memory,
            ldr + 0x10,
            &slots.iter().map(|&(_, slot)| slot).collect::<Vec<_>>(),
        )?;
        slots.sort_unstable_by_key(|&(base, _)| base);
        link_list(
            memory,
            ldr + 0x20,
            &slots
                .iter()
                .map(|&(_, slot)| slot + 0x10)
                .collect::<Vec<_>>(),
        )?;
        initialization.sort_unstable();
        link_list(
            memory,
            ldr + 0x30,
            &initialization
                .iter()
                .map(|&(_, slot)| slot)
                .collect::<Vec<_>>(),
        )
    })();
    memory.process_environment = Some(peb);
    result
}

pub(crate) fn mark_static_initialized(memory: &mut GuestMemory, base: u64, order: usize) {
    if let Some(peb) = &mut memory.process_environment
        && let Some(module) = peb.static_modules.iter_mut().find(|m| m.base == base)
    {
        module.initialized = Some(order);
    }
}
