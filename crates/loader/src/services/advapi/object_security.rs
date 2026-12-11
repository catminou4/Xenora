// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic object security metadata. No host permissions or identity are consulted.

use super::security::{read_acl, read_sid};
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, PROCESS_HEAP, SparsePageStorage};
use crate::runtime::ServiceContext;
use crate::services::{GuestObject, ObjectState, events};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use xenora_security::{SE_DACL_PRESENT, SE_SACL_PRESENT, SecurityDescriptor, Sid};

const INVALID_PARAMETER: u32 = 87;
const INVALID_HANDLE: u32 = 6;
const FILE_NOT_FOUND: u32 = 2;
const NOT_SUPPORTED: u32 = 50;
const NO_MEMORY: u32 = 8;
const OWNER: u32 = 1;
const GROUP: u32 = 2;
const DACL: u32 = 4;
const SACL: u32 = 8;
const BASIC: u32 = OWNER | GROUP | DACL | SACL;

type FileBacking = Mutex<SparsePageStorage>;
type WaitableBacking = Mutex<events::Waitable>;
type Metadata<T> = BTreeMap<usize, (Weak<T>, SecurityDescriptor)>;
const MAX_DESCRIPTORS: usize = 4096;

#[derive(Default)]
pub(crate) struct ObjectSecurity {
    files: Metadata<FileBacking>,
    waitables: Metadata<WaitableBacking>,
}

pub(crate) fn default_descriptor() -> SecurityDescriptor {
    let identity = Sid {
        authority: 5,
        subauthorities: vec![1000],
    };
    SecurityDescriptor {
        owner: Some(identity.clone()),
        group: Some(identity),
        ..SecurityDescriptor::default()
    }
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Handle(u64),
    Name(&'a str),
}

#[derive(Clone)]
struct Update {
    requested: u32,
    descriptor: SecurityDescriptor,
}

impl Update {
    fn apply(&self, descriptor: &mut SecurityDescriptor) {
        if self.requested & OWNER != 0 {
            descriptor.owner.clone_from(&self.descriptor.owner);
        }
        if self.requested & GROUP != 0 {
            descriptor.group.clone_from(&self.descriptor.group);
        }
        if self.requested & DACL != 0 {
            descriptor.control |= SE_DACL_PRESENT;
            descriptor.dacl.clone_from(&self.descriptor.dacl);
        }
        if self.requested & SACL != 0 {
            descriptor.control |= SE_SACL_PRESENT;
            descriptor.sacl.clone_from(&self.descriptor.sacl);
        }
    }
}

fn metadata<T>(
    map: &mut Metadata<T>,
    backing: Arc<T>,
    update: Option<&Update>,
) -> Result<SecurityDescriptor, u32> {
    map.retain(|_, (backing, _)| backing.strong_count() != 0);
    let key = Arc::as_ptr(&backing) as usize;
    if let Some(update) = update {
        if map.len() >= MAX_DESCRIPTORS && !map.contains_key(&key) {
            return Err(NO_MEMORY);
        }
        let (_, descriptor) = map
            .entry(key)
            .or_insert_with(|| (Arc::downgrade(&backing), default_descriptor()));
        update.apply(descriptor);
    }
    Ok(map
        .get(&key)
        .map_or_else(default_descriptor, |(_, descriptor)| descriptor.clone()))
}

fn file_backing(objects: &ObjectState, path: &str) -> Result<Arc<FileBacking>, u32> {
    let path = objects.drive_follow(path, true).ok_or(FILE_NOT_FOUND)?;
    let canonical = objects.hardlinks.get(&path).unwrap_or(&path);
    objects.files.get(canonical).cloned().ok_or(FILE_NOT_FOUND)
}

fn resolve(
    context: &ServiceContext<'_>,
    target: Target<'_>,
    object_type: u64,
    update: Option<&Update>,
) -> Result<SecurityDescriptor, u32> {
    let object_type = object_type as u32;
    if object_type == 4 {
        let mut registry = context
            .state
            .guest_registry()
            .lock()
            .expect("guest registry");
        return registry.object_security(
            match target {
                Target::Handle(handle) => Some(handle),
                Target::Name(_) => None,
            },
            match target {
                Target::Name(name) => Some(name),
                Target::Handle(_) => None,
            },
            &context.state.guest_profile,
            |descriptor| {
                if let Some(update) = update {
                    update.apply(descriptor);
                }
                descriptor.clone()
            },
            update.is_some(),
        );
    }
    let mut objects = context.state.objects.lock().expect("guest objects");
    match object_type {
        1 => {
            let backing = match target {
                Target::Handle(handle) => {
                    let Some(GuestObject::File(file)) =
                        objects.owned_handle(handle, context.state.process_id)
                    else {
                        return Err(INVALID_HANDLE);
                    };
                    if file.directory || file.reparse {
                        return Err(NOT_SUPPORTED);
                    }
                    file_backing(&objects, &file.path)?
                }
                Target::Name(name) => {
                    let path = ObjectState::drive_path(name.as_bytes()).ok_or(INVALID_PARAMETER)?;
                    file_backing(&objects, &path)?
                }
            };
            metadata(&mut objects.object_security.files, backing, update)
        }
        6 => {
            let Target::Handle(handle) = target else {
                return Err(NOT_SUPPORTED);
            };
            let backing = match objects.owned_handle(handle, context.state.process_id) {
                Some(GuestObject::Waitable { state, .. }) => state.clone(),
                Some(_) => return Err(NOT_SUPPORTED),
                None => return Err(INVALID_HANDLE),
            };
            metadata(&mut objects.object_security.waitables, backing, update)
        }
        _ => Err(NOT_SUPPORTED),
    }
}

fn read_name(memory: &GuestMemory, address: u64, wide: bool) -> Option<String> {
    if address == 0 {
        return None;
    }
    if wide {
        let mut units = Vec::new();
        for offset in 0..32768 {
            let unit = memory.read_u16(address.checked_add(offset * 2)?).ok()?;
            if unit == 0 {
                return String::from_utf16(&units).ok();
            }
            units.push(unit);
        }
    } else {
        let mut bytes = Vec::new();
        for offset in 0..32768 {
            let byte = memory.read_u8(address.checked_add(offset)?).ok()?;
            if byte == 0 {
                return String::from_utf8(bytes).ok();
            }
            bytes.push(byte);
        }
    }
    None
}

fn check_requested(requested: u64) -> Result<u32, u32> {
    let requested = requested as u32;
    if requested == 0 {
        return Err(INVALID_PARAMETER);
    }
    if requested & !BASIC != 0 {
        return Err(NOT_SUPPORTED);
    }
    Ok(requested)
}

fn get(
    context: &mut ServiceContext<'_>,
    target: Target<'_>,
    object_type: u64,
    requested: u64,
    outputs: [u64; 4],
    descriptor_out: u64,
) -> Result<(), u32> {
    let requested = check_requested(requested)?;
    if descriptor_out == 0
        || !context.memory.can_write(descriptor_out, 8)
        || outputs
            .iter()
            .any(|pointer| *pointer != 0 && !context.memory.can_write(*pointer, 8))
    {
        return Err(INVALID_PARAMETER);
    }
    let mut descriptor = resolve(context, target, object_type, None)?;
    if requested & OWNER == 0 {
        descriptor.owner = None;
    }
    if requested & GROUP == 0 {
        descriptor.group = None;
    }
    if requested & DACL == 0 {
        descriptor.dacl = None;
        descriptor.control &= !SE_DACL_PRESENT;
    }
    if requested & SACL == 0 {
        descriptor.sacl = None;
        descriptor.control &= !SE_SACL_PRESENT;
    }
    let bytes = descriptor.to_bytes().map_err(|_| INVALID_PARAMETER)?;
    let base = context
        .memory
        .map_heap_allocation(PROCESS_HEAP, bytes.len())
        .map_err(|_| NO_MEMORY)?;
    let result = (|| {
        context
            .memory
            .write_bytes(base, &bytes)
            .map_err(|_| INVALID_PARAMETER)?;
        for (index, (bit, pointer)) in [OWNER, GROUP, DACL, SACL]
            .into_iter()
            .zip(outputs)
            .enumerate()
        {
            if pointer == 0 {
                continue;
            }
            let offset_index = [4, 8, 16, 12][index];
            let offset = u32::from_le_bytes(
                bytes[offset_index..offset_index + 4]
                    .try_into()
                    .expect("descriptor header"),
            );
            let value = if requested & bit != 0 && offset != 0 {
                base + u64::from(offset)
            } else {
                0
            };
            context
                .memory
                .write_u64(pointer, value)
                .map_err(|_| INVALID_PARAMETER)?;
        }
        context
            .memory
            .write_u64(descriptor_out, base)
            .map_err(|_| INVALID_PARAMETER)
    })();
    if result.is_err() {
        context.memory.release_heap_allocation(PROCESS_HEAP, base);
    }
    result
}

fn set(
    context: &ServiceContext<'_>,
    target: Target<'_>,
    object_type: u64,
    requested: u64,
    parts: [u64; 4],
) -> Result<(), u32> {
    let requested = check_requested(requested)?;
    let mut descriptor = SecurityDescriptor::default();
    if requested & OWNER != 0 {
        descriptor.owner = Some(read_sid(context.memory, parts[0]).ok_or(INVALID_PARAMETER)?);
    }
    if requested & GROUP != 0 {
        descriptor.group = Some(read_sid(context.memory, parts[1]).ok_or(INVALID_PARAMETER)?);
    }
    if requested & DACL != 0 {
        descriptor.control |= SE_DACL_PRESENT;
        if parts[2] != 0 {
            descriptor.dacl = Some(read_acl(context.memory, parts[2]).ok_or(INVALID_PARAMETER)?);
        }
    }
    if requested & SACL != 0 {
        descriptor.control |= SE_SACL_PRESENT;
        if parts[3] != 0 {
            descriptor.sacl = Some(read_acl(context.memory, parts[3]).ok_or(INVALID_PARAMETER)?);
        }
    }
    resolve(
        context,
        target,
        object_type,
        Some(&Update {
            requested,
            descriptor,
        }),
    )?;
    Ok(())
}

fn status(result: Result<(), u32>) -> Result<u64, ExitReason> {
    Ok(u64::from(result.err().unwrap_or(0)))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn get_security_info(
    context: &mut ServiceContext<'_>,
    handle: u64,
    object_type: u64,
    requested: u64,
    owner: u64,
    group: u64,
    dacl: u64,
    sacl: u64,
    descriptor: u64,
) -> Result<u64, ExitReason> {
    status(get(
        context,
        Target::Handle(handle),
        object_type,
        requested,
        [owner, group, dacl, sacl],
        descriptor,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn set_security_info(
    context: &mut ServiceContext<'_>,
    handle: u64,
    object_type: u64,
    requested: u64,
    owner: u64,
    group: u64,
    dacl: u64,
    sacl: u64,
) -> Result<u64, ExitReason> {
    status(set(
        context,
        Target::Handle(handle),
        object_type,
        requested,
        [owner, group, dacl, sacl],
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn get_named(
    context: &mut ServiceContext<'_>,
    name: u64,
    object_type: u64,
    requested: u64,
    owner: u64,
    group: u64,
    dacl: u64,
    sacl: u64,
    descriptor: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let Some(name) = read_name(context.memory, name, wide) else {
        return Ok(u64::from(INVALID_PARAMETER));
    };
    status(get(
        context,
        Target::Name(&name),
        object_type,
        requested,
        [owner, group, dacl, sacl],
        descriptor,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn set_named(
    context: &mut ServiceContext<'_>,
    name: u64,
    object_type: u64,
    requested: u64,
    owner: u64,
    group: u64,
    dacl: u64,
    sacl: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let Some(name) = read_name(context.memory, name, wide) else {
        return Ok(u64::from(INVALID_PARAMETER));
    };
    status(set(
        context,
        Target::Name(&name),
        object_type,
        requested,
        [owner, group, dacl, sacl],
    ))
}
