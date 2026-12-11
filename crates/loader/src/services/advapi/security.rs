// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest SID serialization and textual conversion. The data belongs entirely
//! to the synthetic guest; this module never consults host identity.

use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::services::ServicesState;
use xenora_security::{SddlContext, Sid};

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_SID: u32 = 1337;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

pub(crate) fn read_sid(memory: &GuestMemory, address: u64) -> Option<Sid> {
    if address == 0 || !address.is_multiple_of(4) {
        return None;
    }
    let mut header = [0; 8];
    memory.read_bytes(address, &mut header).ok()?;
    if header[0] != 1 || header[1] > 15 {
        return None;
    }
    let mut bytes = vec![0; 8 + 4 * usize::from(header[1])];
    memory.read_bytes(address, &mut bytes).ok()?;
    Sid::from_bytes(&bytes).ok()
}

pub(crate) fn is_valid_sid_typed(memory: &GuestMemory, sid: u64) -> Result<u64, ExitReason> {
    Ok(u64::from(read_sid(memory, sid).is_some()))
}

pub(crate) fn get_length_sid_typed(memory: &GuestMemory, sid: u64) -> Result<u64, ExitReason> {
    Ok(read_sid(memory, sid).map_or(0, |sid| 8 + 4 * sid.subauthorities.len() as u64))
}

pub(crate) fn get_sid_length_required_typed(count: u64) -> Result<u64, ExitReason> {
    Ok(8 + 4 * u64::from(count as u8))
}

pub(crate) fn get_sid_sub_authority_typed(
    memory: &GuestMemory,
    sid: u64,
    index: u64,
) -> Result<u64, ExitReason> {
    let Some(value) = read_sid(memory, sid) else {
        return Ok(0);
    };
    if (index as u32 as usize) >= value.subauthorities.len() {
        return Ok(0);
    }
    Ok(sid
        .checked_add(8 + 4 * u64::from(index as u32))
        .unwrap_or(0))
}

pub(crate) fn get_sid_sub_authority_count_typed(
    memory: &GuestMemory,
    sid: u64,
) -> Result<u64, ExitReason> {
    Ok(read_sid(memory, sid)
        .and_then(|_| sid.checked_add(1))
        .unwrap_or(0))
}

pub(crate) fn get_sid_identifier_authority_typed(
    memory: &GuestMemory,
    sid: u64,
) -> Result<u64, ExitReason> {
    Ok(read_sid(memory, sid)
        .and_then(|_| sid.checked_add(2))
        .unwrap_or(0))
}

pub(crate) fn equal_sid_typed(
    memory: &GuestMemory,
    left: u64,
    right: u64,
) -> Result<u64, ExitReason> {
    let (Some(left), Some(right)) = (read_sid(memory, left), read_sid(memory, right)) else {
        return Ok(0);
    };
    Ok(u64::from(
        left.authority == right.authority && left.subauthorities == right.subauthorities,
    ))
}

pub(crate) fn equal_prefix_sid_typed(
    memory: &GuestMemory,
    left: u64,
    right: u64,
) -> Result<u64, ExitReason> {
    let (Some(left), Some(right)) = (read_sid(memory, left), read_sid(memory, right)) else {
        return Ok(0);
    };
    let size = left.subauthorities.len();
    Ok(u64::from(
        left.authority == right.authority
            && size == right.subauthorities.len()
            && left.subauthorities[..size.saturating_sub(1)]
                == right.subauthorities[..size.saturating_sub(1)],
    ))
}

pub(crate) fn copy_sid_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    length: u64,
    destination: u64,
    source: u64,
) -> Result<u64, ExitReason> {
    let Some(bytes) = read_sid(memory, source).and_then(|sid| sid.to_bytes().ok()) else {
        return state.fail(teb, ERROR_INVALID_SID, 0);
    };
    if (length as u32 as usize) < bytes.len() {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    memory
        .write_bytes(destination, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

fn read_string(memory: &GuestMemory, pointer: u64, wide: bool, limit: u64) -> Option<String> {
    if pointer == 0 {
        return None;
    }
    let mut units = Vec::new();
    for offset in 0..limit {
        let address = pointer.checked_add(offset * if wide { 2 } else { 1 })?;
        let unit = if wide {
            memory.read_u16(address).ok()?
        } else {
            u16::from(memory.read_u8(address).ok()?)
        };
        if unit == 0 {
            return String::from_utf16(&units).ok();
        }
        if unit > 127 {
            return None;
        }
        units.push(unit);
    }
    None
}

// Fixed LocalAlloc blocks use PROCESS_HEAP directly (heap/local.rs). The
// returned pointer is accepted by LocalFree. Preflight the output pointer and
// roll back if allocation publication cannot be completed.
fn publish_local(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    bytes: &[u8],
    output: u64,
) -> Result<u64, ExitReason> {
    if output == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    memory
        .check_write(output, 8)
        .map_err(ExitReason::MemoryFault)?;
    let Ok(base) = memory.map_heap_allocation(PROCESS_HEAP, bytes.len()) else {
        return state.fail(teb, ERROR_NOT_ENOUGH_MEMORY, 0);
    };
    let result = memory
        .write_bytes(base, bytes)
        .and_then(|_| memory.write_u64(output, base));
    if let Err(error) = result {
        memory.release_heap_allocation(PROCESS_HEAP, base);
        return Err(ExitReason::MemoryFault(error));
    }
    Ok(1)
}

fn string_to_sid(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    output: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let Some(bytes) = read_string(memory, input, wide, 256)
        .and_then(|value| value.parse::<Sid>().ok())
        .and_then(|sid| sid.to_bytes().ok())
    else {
        return state.fail(teb, ERROR_INVALID_SID, 0);
    };
    publish_local(state, memory, teb, &bytes, output)
}

fn sid_to_string(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    output: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let Some(sid) = read_sid(memory, input) else {
        return state.fail(teb, ERROR_INVALID_SID, 0);
    };
    let text = sid.to_string();
    let bytes: Vec<u8> = if wide {
        text.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        text.bytes().chain([0]).collect()
    };
    publish_local(state, memory, teb, &bytes, output)
}

pub(crate) fn convert_string_sid_to_sid_a_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    string_to_sid(state, memory, teb, input, output, false)
}

pub(crate) fn convert_string_sid_to_sid_w_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    string_to_sid(state, memory, teb, input, output, true)
}

pub(crate) fn convert_sid_to_string_sid_a_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    sid_to_string(state, memory, teb, input, output, false)
}

pub(crate) fn convert_sid_to_string_sid_w_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    sid_to_string(state, memory, teb, input, output, true)
}

fn read_authority(memory: &GuestMemory, address: u64) -> Option<u64> {
    let mut bytes = [0; 8];
    memory.read_bytes(address, &mut bytes[2..]).ok()?;
    Some(u64::from_be_bytes(bytes))
}

pub(crate) fn initialize_sid_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    output: u64,
    authority: u64,
    count: u64,
) -> Result<u64, ExitReason> {
    let count = count as u8;
    if output == 0 || !output.is_multiple_of(4) || authority == 0 || count > 15 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(authority) = read_authority(memory, authority) else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    };
    let Some(bytes) = Sid::new(authority, vec![0; usize::from(count)])
        .and_then(|sid| sid.to_bytes())
        .ok()
    else {
        return state.fail(teb, ERROR_INVALID_SID, 0);
    };
    memory
        .write_bytes(output, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn allocate_and_initialize_sid_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    authority: u64,
    count: u64,
    sub0: u64,
    sub1: u64,
    sub2: u64,
    sub3: u64,
    sub4: u64,
    sub5: u64,
    sub6: u64,
    sub7: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    let count = usize::from(count as u8);
    if authority == 0 || count > 8 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(authority) = read_authority(memory, authority) else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    };
    let subauthorities = [sub0, sub1, sub2, sub3, sub4, sub5, sub6, sub7][..count]
        .iter()
        .map(|&value| value as u32)
        .collect();
    let Some(bytes) = Sid::new(authority, subauthorities)
        .and_then(|sid| sid.to_bytes())
        .ok()
    else {
        return state.fail(teb, ERROR_INVALID_SID, 0);
    };
    publish_local(state, memory, teb, &bytes, output)
}

pub(crate) fn free_sid_typed(memory: &mut GuestMemory, sid: u64) -> Result<u64, ExitReason> {
    if sid == 0 || memory.release_heap_allocation(PROCESS_HEAP, sid) {
        Ok(0)
    } else {
        Ok(sid)
    }
}

use xenora_security::{Ace, AceKind, Acl, SE_SELF_RELATIVE, SecurityDescriptor};

const ERROR_INVALID_ACL: u32 = 1336;
const ERROR_INVALID_SECURITY_DESCR: u32 = 1338;
const ERROR_ALLOTTED_SPACE_EXCEEDED: u32 = 1344;

fn read_acl_with_capacity(memory: &GuestMemory, address: u64) -> Option<(Acl, usize)> {
    if address == 0 || !address.is_multiple_of(4) {
        return None;
    }
    let mut header = [0u8; 8];
    memory.read_bytes(address, &mut header).ok()?;
    let size = usize::from(u16::from_le_bytes([header[2], header[3]]));
    if size < 8 || !size.is_multiple_of(4) {
        return None;
    }
    let mut bytes = vec![0; size];
    memory.read_bytes(address, &mut bytes).ok()?;
    Some((Acl::from_bytes(&bytes).ok()?, size))
}

pub(crate) fn read_acl(memory: &GuestMemory, address: u64) -> Option<Acl> {
    read_acl_with_capacity(memory, address).map(|(acl, _)| acl)
}

fn write_acl(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    acl: &Acl,
    capacity: usize,
) -> Result<u64, ExitReason> {
    let Ok(mut bytes) = acl.to_bytes() else {
        return state.fail(teb, ERROR_INVALID_ACL, 0);
    };
    if bytes.len() > capacity {
        return state.fail(teb, ERROR_ALLOTTED_SPACE_EXCEEDED, 0);
    }
    bytes[2..4].copy_from_slice(&(capacity as u16).to_le_bytes());
    bytes.resize(capacity, 0);
    memory
        .write_bytes(address, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(crate) fn initialize_acl_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    length: u64,
    revision: u64,
) -> Result<u64, ExitReason> {
    let length = length as u32 as usize;
    if !(8..=65532).contains(&length)
        || !length.is_multiple_of(4)
        || address == 0
        || !address.is_multiple_of(4)
        || !matches!(revision as u32, 2 | 4)
    {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Ok(acl) = Acl::new(revision as u8) else {
        return state.fail(teb, ERROR_INVALID_ACL, 0);
    };
    write_acl(state, memory, teb, address, &acl, length)
}

pub(crate) fn is_valid_acl_typed(memory: &GuestMemory, address: u64) -> Result<u64, ExitReason> {
    Ok(u64::from(read_acl_with_capacity(memory, address).is_some()))
}

pub(crate) fn get_acl_information_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    output: u64,
    size: u64,
    class: u64,
) -> Result<u64, ExitReason> {
    let Some((acl, capacity)) = read_acl_with_capacity(memory, address) else {
        return state.fail(teb, ERROR_INVALID_ACL, 0);
    };
    let fields = match class as u32 {
        1 => vec![u32::from(acl.revision)],
        2 => {
            let Ok(bytes) = acl.to_bytes() else {
                return state.fail(teb, ERROR_INVALID_ACL, 0);
            };
            vec![
                acl.aces.len() as u32,
                bytes.len() as u32,
                (capacity - bytes.len()) as u32,
            ]
        }
        _ => return state.fail(teb, ERROR_INVALID_PARAMETER, 0),
    };
    if (size as u32 as usize) < fields.len() * 4 {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    let bytes: Vec<u8> = fields.into_iter().flat_map(u32::to_le_bytes).collect();
    memory
        .write_bytes(output, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(crate) fn set_acl_information_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    input: u64,
    size: u64,
    class: u64,
) -> Result<u64, ExitReason> {
    if (size as u32) < 4 || class as u32 != 1 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some((mut acl, capacity)) = read_acl_with_capacity(memory, address) else {
        return state.fail(teb, ERROR_INVALID_ACL, 0);
    };
    let revision = memory.read_u32(input).map_err(ExitReason::MemoryFault)?;
    if !matches!(revision, 2 | 4) || revision < u32::from(acl.revision) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    acl.revision = revision as u8;
    write_acl(state, memory, teb, address, &acl, capacity)
}

pub(crate) fn get_ace_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    index: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    let Some((acl, _)) = read_acl_with_capacity(memory, address) else {
        return state.fail(teb, ERROR_INVALID_ACL, 0);
    };
    let index = index as u32 as usize;
    if index >= acl.aces.len() {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let mut offset = 8u64;
    for ace in &acl.aces[..index] {
        let Ok(bytes) = ace.to_bytes() else {
            return state.fail(teb, ERROR_INVALID_ACL, 0);
        };
        offset += bytes.len() as u64;
    }
    let Some(pointer) = address.checked_add(offset) else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    };
    memory
        .write_u64(output, pointer)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(crate) fn delete_ace_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    index: u64,
) -> Result<u64, ExitReason> {
    let Some((mut acl, capacity)) = read_acl_with_capacity(memory, address) else {
        return state.fail(teb, ERROR_INVALID_ACL, 0);
    };
    if acl.remove(index as u32 as usize).is_err() {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    write_acl(state, memory, teb, address, &acl, capacity)
}

#[allow(clippy::too_many_arguments)]
fn append_ace(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    revision: u64,
    flags: u64,
    mask: u64,
    sid: u64,
    kind: AceKind,
) -> Result<u64, ExitReason> {
    let Some((mut acl, capacity)) = read_acl_with_capacity(memory, address) else {
        return state.fail(teb, ERROR_INVALID_ACL, 0);
    };
    if !matches!(revision as u32, 2 | 4) || flags as u32 > 255 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(sid) = read_sid(memory, sid) else {
        return state.fail(teb, ERROR_INVALID_SID, 0);
    };
    acl.revision = acl.revision.max(revision as u8);
    if acl
        .append(Ace {
            kind,
            flags: flags as u8,
            mask: mask as u32,
            sid,
            object_type: None,
            inherited_object_type: None,
        })
        .is_err()
    {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    write_acl(state, memory, teb, address, &acl, capacity)
}

pub(crate) fn add_access_allowed_ace_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    revision: u64,
    mask: u64,
    sid: u64,
) -> Result<u64, ExitReason> {
    append_ace(
        state,
        memory,
        teb,
        address,
        revision,
        0,
        mask,
        sid,
        AceKind::Allow,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn add_access_allowed_ace_ex_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    revision: u64,
    flags: u64,
    mask: u64,
    sid: u64,
) -> Result<u64, ExitReason> {
    append_ace(
        state,
        memory,
        teb,
        address,
        revision,
        flags,
        mask,
        sid,
        AceKind::Allow,
    )
}

pub(crate) fn add_access_denied_ace_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    revision: u64,
    mask: u64,
    sid: u64,
) -> Result<u64, ExitReason> {
    append_ace(
        state,
        memory,
        teb,
        address,
        revision,
        0,
        mask,
        sid,
        AceKind::Deny,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn add_access_denied_ace_ex_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    revision: u64,
    flags: u64,
    mask: u64,
    sid: u64,
) -> Result<u64, ExitReason> {
    append_ace(
        state,
        memory,
        teb,
        address,
        revision,
        flags,
        mask,
        sid,
        AceKind::Deny,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn add_mandatory_ace_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    revision: u64,
    flags: u64,
    mask: u64,
    sid: u64,
) -> Result<u64, ExitReason> {
    append_ace(
        state,
        memory,
        teb,
        address,
        revision,
        flags,
        mask,
        sid,
        AceKind::MandatoryLabel,
    )
}

use xenora_security::{
    SE_DACL_DEFAULTED, SE_DACL_PRESENT, SE_GROUP_DEFAULTED, SE_OWNER_DEFAULTED, SE_SACL_DEFAULTED,
    SE_SACL_PRESENT,
};

struct DescriptorRecord {
    value: SecurityDescriptor,
    pointers: [u64; 4],
    length: usize,
}

fn descriptor_record(memory: &GuestMemory, address: u64) -> Option<DescriptorRecord> {
    if address == 0 || !address.is_multiple_of(4) {
        return None;
    }
    let mut head = [0; 4];
    memory.read_bytes(address, &mut head).ok()?;
    if head[0] != 1 || head[1] != 0 {
        return None;
    }
    let control = u16::from_le_bytes([head[2], head[3]]);
    let relative = control & SE_SELF_RELATIVE != 0;
    let mut pointers = [0; 4];
    let mut length = if relative { 20 } else { 40 };
    if relative {
        let mut header = [0; 20];
        memory.read_bytes(address, &mut header).ok()?;
        for (index, pointer) in pointers.iter_mut().enumerate() {
            let start = 4 + index * 4;
            let offset = u32::from_le_bytes(header[start..start + 4].try_into().ok()?);
            if offset != 0 {
                if !(20..=131_220).contains(&offset) || !offset.is_multiple_of(4) {
                    return None;
                }
                *pointer = address.checked_add(u64::from(offset))?;
            }
        }
    } else {
        let mut header = [0; 40];
        memory.read_bytes(address, &mut header).ok()?;
        for (index, pointer) in pointers.iter_mut().enumerate() {
            let start = 8 + index * 8;
            *pointer = u64::from_le_bytes(header[start..start + 8].try_into().ok()?);
        }
    }
    let mut ranges = Vec::new();
    let mut extent = |pointer: u64, size: usize| -> Option<()> {
        if relative {
            let offset = usize::try_from(pointer.checked_sub(address)?).ok()?;
            let end = offset.checked_add(size)?;
            if end > 131_220 {
                return None;
            }
            ranges.push(offset..end);
            length = length.max(end);
        } else {
            length += size;
        }
        Some(())
    };
    let mut sid = |index| {
        let pointer = pointers[index];
        if pointer == 0 {
            return Some(None);
        }
        let value = read_sid(memory, pointer)?;
        extent(pointer, 8 + value.subauthorities.len() * 4)?;
        Some(Some(value))
    };
    let owner = sid(0)?;
    let group = sid(1)?;
    let mut acl = |index, present| {
        let pointer = pointers[index];
        if pointer == 0 {
            return Some(None);
        }
        if control & present == 0 {
            return None;
        }
        let (value, size) = read_acl_with_capacity(memory, pointer)?;
        extent(pointer, size)?;
        Some(Some(value))
    };
    let sacl = acl(2, SE_SACL_PRESENT)?;
    let dacl = acl(3, SE_DACL_PRESENT)?;
    ranges.sort_unstable_by_key(|range| range.start);
    if ranges.windows(2).any(|pair| pair[0].end > pair[1].start) {
        return None;
    }
    Some(DescriptorRecord {
        value: SecurityDescriptor {
            control,
            owner,
            group,
            sacl,
            dacl,
        },
        pointers,
        length,
    })
}

pub(crate) fn read_descriptor(memory: &GuestMemory, address: u64) -> Option<SecurityDescriptor> {
    descriptor_record(memory, address).map(|record| record.value)
}

pub(crate) fn initialize_security_descriptor_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    revision: u64,
) -> Result<u64, ExitReason> {
    if address == 0 || !address.is_multiple_of(8) || revision as u32 != 1 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let mut bytes = [0; 40];
    bytes[0] = 1;
    memory
        .write_bytes(address, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(crate) fn is_valid_security_descriptor_typed(
    memory: &GuestMemory,
    address: u64,
) -> Result<u64, ExitReason> {
    Ok(u64::from(descriptor_record(memory, address).is_some()))
}

pub(crate) fn get_security_descriptor_length_typed(
    memory: &GuestMemory,
    address: u64,
) -> Result<u64, ExitReason> {
    Ok(descriptor_record(memory, address).map_or(0, |record| record.length as u64))
}

pub(crate) fn get_security_descriptor_control_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    control: u64,
    revision: u64,
) -> Result<u64, ExitReason> {
    let Some(record) = descriptor_record(memory, address) else {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    };
    memory
        .check_write(control, 2)
        .map_err(ExitReason::MemoryFault)?;
    memory
        .check_write(revision, 4)
        .map_err(ExitReason::MemoryFault)?;
    memory
        .write_u16(control, record.value.control)
        .map_err(ExitReason::MemoryFault)?;
    memory
        .write_u32(revision, 1)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(crate) fn set_security_descriptor_control_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    interest: u64,
    set: u64,
) -> Result<u64, ExitReason> {
    let Some(record) = descriptor_record(memory, address) else {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    };
    const MUTABLE_FLAGS: u16 = 0x3f00;
    let interest = interest as u16;
    let set = set as u16;
    if interest & !MUTABLE_FLAGS != 0 || set & !interest != 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let updated = (record.value.control & !interest) | set;
    memory
        .write_u16(address + 2, updated)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

#[allow(clippy::too_many_arguments)]
fn get_descriptor_part(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    pointer: u64,
    defaulted: u64,
    present: Option<u64>,
    index: usize,
) -> Result<u64, ExitReason> {
    let Some(record) = descriptor_record(memory, address) else {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    };
    let default_bit = [
        SE_OWNER_DEFAULTED,
        SE_GROUP_DEFAULTED,
        SE_SACL_DEFAULTED,
        SE_DACL_DEFAULTED,
    ][index];
    memory
        .check_write(pointer, 8)
        .map_err(ExitReason::MemoryFault)?;
    memory
        .check_write(defaulted, 4)
        .map_err(ExitReason::MemoryFault)?;
    if let Some(output) = present {
        memory
            .check_write(output, 4)
            .map_err(ExitReason::MemoryFault)?;
    }
    memory
        .write_u64(pointer, record.pointers[index])
        .map_err(ExitReason::MemoryFault)?;
    memory
        .write_u32(
            defaulted,
            u32::from(record.value.control & default_bit != 0),
        )
        .map_err(ExitReason::MemoryFault)?;
    if let Some(output) = present {
        let present_bit = if index == 2 {
            SE_SACL_PRESENT
        } else {
            SE_DACL_PRESENT
        };
        memory
            .write_u32(output, u32::from(record.value.control & present_bit != 0))
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(1)
}

#[allow(clippy::too_many_arguments)]
fn set_descriptor_part(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    pointer: u64,
    defaulted: u64,
    present: Option<u64>,
    index: usize,
) -> Result<u64, ExitReason> {
    let Some(record) = descriptor_record(memory, address) else {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    };
    if record.value.control & SE_SELF_RELATIVE != 0 {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    }
    let pointer = if present == Some(0) { 0 } else { pointer };
    if pointer != 0 {
        if index < 2 && read_sid(memory, pointer).is_none() {
            return state.fail(teb, ERROR_INVALID_SID, 0);
        }
        if index >= 2 && read_acl(memory, pointer).is_none() {
            return state.fail(teb, ERROR_INVALID_ACL, 0);
        }
    }
    let mut control = record.value.control;
    let default_bit = [
        SE_OWNER_DEFAULTED,
        SE_GROUP_DEFAULTED,
        SE_SACL_DEFAULTED,
        SE_DACL_DEFAULTED,
    ][index];
    control &= !default_bit;
    if defaulted as u32 != 0 && present != Some(0) {
        control |= default_bit;
    }
    if let Some(present) = present {
        let present_bit = if index == 2 {
            SE_SACL_PRESENT
        } else {
            SE_DACL_PRESENT
        };
        control &= !present_bit;
        if present as u32 != 0 {
            control |= present_bit;
        }
    }
    let mut header = [0; 40];
    memory
        .read_bytes(address, &mut header)
        .map_err(ExitReason::MemoryFault)?;
    header[2..4].copy_from_slice(&control.to_le_bytes());
    let offset = 8 + index * 8;
    header[offset..offset + 8].copy_from_slice(&pointer.to_le_bytes());
    memory
        .write_bytes(address, &header)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(crate) fn get_security_descriptor_owner_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    pointer: u64,
    defaulted: u64,
) -> Result<u64, ExitReason> {
    get_descriptor_part(state, memory, teb, address, pointer, defaulted, None, 0)
}

pub(crate) fn set_security_descriptor_owner_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    pointer: u64,
    defaulted: u64,
) -> Result<u64, ExitReason> {
    set_descriptor_part(state, memory, teb, address, pointer, defaulted, None, 0)
}

pub(crate) fn get_security_descriptor_group_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    pointer: u64,
    defaulted: u64,
) -> Result<u64, ExitReason> {
    get_descriptor_part(state, memory, teb, address, pointer, defaulted, None, 1)
}

pub(crate) fn set_security_descriptor_group_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    pointer: u64,
    defaulted: u64,
) -> Result<u64, ExitReason> {
    set_descriptor_part(state, memory, teb, address, pointer, defaulted, None, 1)
}

pub(crate) fn get_security_descriptor_sacl_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    present: u64,
    pointer: u64,
    defaulted: u64,
) -> Result<u64, ExitReason> {
    get_descriptor_part(
        state,
        memory,
        teb,
        address,
        pointer,
        defaulted,
        Some(present),
        2,
    )
}

pub(crate) fn set_security_descriptor_sacl_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    present: u64,
    pointer: u64,
    defaulted: u64,
) -> Result<u64, ExitReason> {
    set_descriptor_part(
        state,
        memory,
        teb,
        address,
        pointer,
        defaulted,
        Some(present),
        2,
    )
}

pub(crate) fn get_security_descriptor_dacl_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    present: u64,
    pointer: u64,
    defaulted: u64,
) -> Result<u64, ExitReason> {
    get_descriptor_part(
        state,
        memory,
        teb,
        address,
        pointer,
        defaulted,
        Some(present),
        3,
    )
}

pub(crate) fn set_security_descriptor_dacl_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    present: u64,
    pointer: u64,
    defaulted: u64,
) -> Result<u64, ExitReason> {
    set_descriptor_part(
        state,
        memory,
        teb,
        address,
        pointer,
        defaulted,
        Some(present),
        3,
    )
}

pub(crate) fn make_self_relative_sd_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    output: u64,
    size: u64,
) -> Result<u64, ExitReason> {
    let Some(record) = descriptor_record(memory, address) else {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    };
    let Ok(bytes) = record.value.to_bytes() else {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    };
    let capacity = memory.read_u32(size).map_err(ExitReason::MemoryFault)? as usize;
    memory
        .check_write(size, 4)
        .map_err(ExitReason::MemoryFault)?;
    if capacity < bytes.len() || output == 0 {
        memory
            .write_u32(size, bytes.len() as u32)
            .map_err(ExitReason::MemoryFault)?;
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    memory
        .check_write(output, bytes.len())
        .map_err(ExitReason::MemoryFault)?;
    memory
        .write_bytes(output, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    memory
        .write_u32(size, bytes.len() as u32)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_absolute_sd_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    output: u64,
    output_size: u64,
    dacl: u64,
    dacl_size: u64,
    sacl: u64,
    sacl_size: u64,
    owner: u64,
    owner_size: u64,
    group: u64,
    group_size: u64,
) -> Result<u64, ExitReason> {
    let Some(record) = descriptor_record(memory, address) else {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    };
    if record.value.control & SE_SELF_RELATIVE == 0 {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    }
    let mut header = vec![0; 40];
    header[0] = 1;
    header[2..4].copy_from_slice(&(record.value.control & !SE_SELF_RELATIVE).to_le_bytes());
    let buffers = [owner, group, sacl, dacl];
    let optional = [
        record.value.owner.as_ref().map(Sid::to_bytes).transpose(),
        record.value.group.as_ref().map(Sid::to_bytes).transpose(),
        record.value.sacl.as_ref().map(Acl::to_bytes).transpose(),
        record.value.dacl.as_ref().map(Acl::to_bytes).transpose(),
    ];
    let mut parts = Vec::new();
    for (index, part) in optional.into_iter().enumerate() {
        let Ok(part) = part else {
            return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
        };
        if let Some(part) = part {
            let start = 8 + index * 8;
            header[start..start + 8].copy_from_slice(&buffers[index].to_le_bytes());
            parts.push(part);
        } else {
            parts.push(Vec::new());
        }
    }
    let mut writes = vec![(output, output_size, header)];
    writes.extend(
        buffers
            .into_iter()
            .zip([owner_size, group_size, sacl_size, dacl_size])
            .zip(parts)
            .map(|((pointer, size), bytes)| (pointer, size, bytes)),
    );
    let mut short = false;
    for (pointer, size, bytes) in &writes {
        let capacity = memory.read_u32(*size).map_err(ExitReason::MemoryFault)? as usize;
        memory
            .check_write(*size, 4)
            .map_err(ExitReason::MemoryFault)?;
        short |= capacity < bytes.len() || (*pointer == 0 && !bytes.is_empty());
    }
    if !short {
        for (pointer, _, bytes) in &writes {
            if !bytes.is_empty() {
                memory
                    .check_write(*pointer, bytes.len())
                    .map_err(ExitReason::MemoryFault)?;
            }
        }
    }
    for (_, size, bytes) in &writes {
        memory
            .write_u32(*size, bytes.len() as u32)
            .map_err(ExitReason::MemoryFault)?;
    }
    if short {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    for (pointer, _, bytes) in writes {
        if !bytes.is_empty() {
            memory
                .write_bytes(pointer, &bytes)
                .map_err(ExitReason::MemoryFault)?;
        }
    }
    Ok(1)
}

fn local_domain() -> Sid {
    Sid {
        authority: 5,
        subauthorities: vec![21, 0, 0, 1],
    }
}

#[allow(clippy::too_many_arguments)]
fn descriptor_from_string(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    revision: u64,
    output: u64,
    size: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    if revision as u32 != 1 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let local = local_domain();
    let context = SddlContext {
        local_domain: Some(&local),
        ..SddlContext::default()
    };
    let Some(bytes) = read_string(memory, input, wide, 65_536)
        .and_then(|text| SecurityDescriptor::from_sddl_with_context(&text, &context).ok())
        .and_then(|descriptor| descriptor.to_bytes().ok())
    else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    };
    if size != 0 {
        memory
            .check_write(size, 4)
            .map_err(ExitReason::MemoryFault)?;
    }
    let result = publish_local(state, memory, teb, &bytes, output)?;
    if result != 0 && size != 0 {
        memory
            .write_u32(size, bytes.len() as u32)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn descriptor_to_string(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    revision: u64,
    information: u64,
    output: u64,
    length: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    if revision as u32 != 1 || information as u32 & !15 != 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(mut value) = read_descriptor(memory, input) else {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    };
    if information as u32 & 1 == 0 {
        value.owner = None;
    }
    if information as u32 & 2 == 0 {
        value.group = None;
    }
    if information as u32 & 4 == 0 {
        value.dacl = None;
        value.control &= !SE_DACL_PRESENT;
    }
    if information as u32 & 8 == 0 {
        value.sacl = None;
        value.control &= !SE_SACL_PRESENT;
    }
    let local = local_domain();
    let context = SddlContext {
        local_domain: Some(&local),
        ..SddlContext::default()
    };
    let Ok(text) = value.to_sddl_with_context(&context) else {
        return state.fail(teb, ERROR_INVALID_SECURITY_DESCR, 0);
    };
    let bytes: Vec<u8> = if wide {
        text.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        text.bytes().chain([0]).collect()
    };
    if length != 0 {
        memory
            .check_write(length, 4)
            .map_err(ExitReason::MemoryFault)?;
    }
    let result = publish_local(state, memory, teb, &bytes, output)?;
    if result != 0 && length != 0 {
        let units = bytes.len() / if wide { 2 } else { 1 };
        memory
            .write_u32(length, units as u32)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(result)
}

pub(crate) fn convert_string_security_descriptor_to_security_descriptor_a_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    revision: u64,
    output: u64,
    size: u64,
) -> Result<u64, ExitReason> {
    descriptor_from_string(state, memory, teb, input, revision, output, size, false)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn convert_security_descriptor_to_string_security_descriptor_a_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    revision: u64,
    information: u64,
    output: u64,
    length: u64,
) -> Result<u64, ExitReason> {
    descriptor_to_string(
        state,
        memory,
        teb,
        input,
        revision,
        information,
        output,
        length,
        false,
    )
}

pub(crate) fn convert_string_security_descriptor_to_security_descriptor_w_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    revision: u64,
    output: u64,
    size: u64,
) -> Result<u64, ExitReason> {
    descriptor_from_string(state, memory, teb, input, revision, output, size, true)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn convert_security_descriptor_to_string_security_descriptor_w_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    input: u64,
    revision: u64,
    information: u64,
    output: u64,
    length: u64,
) -> Result<u64, ExitReason> {
    descriptor_to_string(
        state,
        memory,
        teb,
        input,
        revision,
        information,
        output,
        length,
        true,
    )
}

pub(crate) fn create_well_known_sid_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    kind: u64,
    domain: u64,
    output: u64,
    size: u64,
) -> Result<u64, ExitReason> {
    let domain = if domain == 0 {
        Some(local_domain())
    } else if let Some(sid) = read_sid(memory, domain) {
        Some(sid)
    } else {
        return state.fail(teb, ERROR_INVALID_SID, 0);
    };
    let Ok(bytes) = Sid::well_known(kind as u32, domain.as_ref()).and_then(|sid| sid.to_bytes())
    else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    };
    let capacity = memory.read_u32(size).map_err(ExitReason::MemoryFault)? as usize;
    memory
        .check_write(size, 4)
        .map_err(ExitReason::MemoryFault)?;
    if output == 0 || capacity < bytes.len() {
        memory
            .write_u32(size, bytes.len() as u32)
            .map_err(ExitReason::MemoryFault)?;
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    memory
        .check_write(output, bytes.len())
        .map_err(ExitReason::MemoryFault)?;
    memory
        .write_bytes(output, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    memory
        .write_u32(size, bytes.len() as u32)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(crate) fn is_well_known_sid_typed(
    memory: &GuestMemory,
    address: u64,
    kind: u64,
) -> Result<u64, ExitReason> {
    let Some(sid) = read_sid(memory, address) else {
        return Ok(0);
    };
    let mut domain = None;
    if matches!(kind as u32, 38..=50 | 75 | 100 | 107 | 113 | 114)
        && sid.authority == 5
        && sid.subauthorities.len() == 5
        && sid.subauthorities[0] == 21
    {
        let mut prefix = sid.clone();
        prefix.subauthorities.pop();
        domain = Some(prefix);
    }
    let matches =
        Sid::well_known(kind as u32, domain.as_ref()).is_ok_and(|expected| expected == sid);
    Ok(u64::from(matches))
}

// ServiceContext adapters keep the checked binary marshalling local.
pub(crate) mod handlers {
    use crate::{cpu::ExitReason, runtime::ServiceContext};
    type Outcome<T> = Result<T, ExitReason>;
    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn is_valid_sid(context: &mut ServiceContext<'_>, sid: u64) -> Outcome<u64> {
        super::is_valid_sid_typed(context.memory, sid)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_length_sid(context: &mut ServiceContext<'_>, sid: u64) -> Outcome<u64> {
        super::get_length_sid_typed(context.memory, sid)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_sid_length_required(
        _context: &mut ServiceContext<'_>,
        count: u64,
    ) -> Outcome<u64> {
        super::get_sid_length_required_typed(count)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_sid_sub_authority(
        context: &mut ServiceContext<'_>,
        sid: u64,
        index: u64,
    ) -> Outcome<u64> {
        super::get_sid_sub_authority_typed(context.memory, sid, index)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_sid_sub_authority_count(
        context: &mut ServiceContext<'_>,
        sid: u64,
    ) -> Outcome<u64> {
        super::get_sid_sub_authority_count_typed(context.memory, sid)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_sid_identifier_authority(
        context: &mut ServiceContext<'_>,
        sid: u64,
    ) -> Outcome<u64> {
        super::get_sid_identifier_authority_typed(context.memory, sid)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn equal_sid(
        context: &mut ServiceContext<'_>,
        left: u64,
        right: u64,
    ) -> Outcome<u64> {
        super::equal_sid_typed(context.memory, left, right)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn equal_prefix_sid(
        context: &mut ServiceContext<'_>,
        left: u64,
        right: u64,
    ) -> Outcome<u64> {
        super::equal_prefix_sid_typed(context.memory, left, right)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn copy_sid(
        context: &mut ServiceContext<'_>,
        length: u64,
        destination: u64,
        source: u64,
    ) -> Outcome<u64> {
        super::copy_sid_typed(
            context.state,
            context.memory,
            context.teb,
            length,
            destination,
            source,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn convert_string_sid_to_sid_a(
        context: &mut ServiceContext<'_>,
        input: u64,
        output: u64,
    ) -> Outcome<u64> {
        super::convert_string_sid_to_sid_a_typed(
            context.state,
            context.memory,
            context.teb,
            input,
            output,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn convert_string_sid_to_sid_w(
        context: &mut ServiceContext<'_>,
        input: u64,
        output: u64,
    ) -> Outcome<u64> {
        super::convert_string_sid_to_sid_w_typed(
            context.state,
            context.memory,
            context.teb,
            input,
            output,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn convert_sid_to_string_sid_a(
        context: &mut ServiceContext<'_>,
        input: u64,
        output: u64,
    ) -> Outcome<u64> {
        super::convert_sid_to_string_sid_a_typed(
            context.state,
            context.memory,
            context.teb,
            input,
            output,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn convert_sid_to_string_sid_w(
        context: &mut ServiceContext<'_>,
        input: u64,
        output: u64,
    ) -> Outcome<u64> {
        super::convert_sid_to_string_sid_w_typed(
            context.state,
            context.memory,
            context.teb,
            input,
            output,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn initialize_sid(
        context: &mut ServiceContext<'_>,
        output: u64,
        authority: u64,
        count: u64,
    ) -> Outcome<u64> {
        super::initialize_sid_typed(
            context.state,
            context.memory,
            context.teb,
            output,
            authority,
            count,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn allocate_and_initialize_sid(
        context: &mut ServiceContext<'_>,
        authority: u64,
        count: u64,
        sub0: u64,
        sub1: u64,
        sub2: u64,
        sub3: u64,
        sub4: u64,
        sub5: u64,
        sub6: u64,
        sub7: u64,
        output: u64,
    ) -> Outcome<u64> {
        super::allocate_and_initialize_sid_typed(
            context.state,
            context.memory,
            context.teb,
            authority,
            count,
            sub0,
            sub1,
            sub2,
            sub3,
            sub4,
            sub5,
            sub6,
            sub7,
            output,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn free_sid(context: &mut ServiceContext<'_>, sid: u64) -> Outcome<u64> {
        super::free_sid_typed(context.memory, sid)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn initialize_acl(
        context: &mut ServiceContext<'_>,
        address: u64,
        length: u64,
        revision: u64,
    ) -> Outcome<u64> {
        super::initialize_acl_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            length,
            revision,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn is_valid_acl(context: &mut ServiceContext<'_>, address: u64) -> Outcome<u64> {
        super::is_valid_acl_typed(context.memory, address)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_acl_information(
        context: &mut ServiceContext<'_>,
        address: u64,
        output: u64,
        size: u64,
        class: u64,
    ) -> Outcome<u64> {
        super::get_acl_information_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            output,
            size,
            class,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn set_acl_information(
        context: &mut ServiceContext<'_>,
        address: u64,
        input: u64,
        size: u64,
        class: u64,
    ) -> Outcome<u64> {
        super::set_acl_information_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            input,
            size,
            class,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_ace(
        context: &mut ServiceContext<'_>,
        address: u64,
        index: u64,
        output: u64,
    ) -> Outcome<u64> {
        super::get_ace_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            index,
            output,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn delete_ace(
        context: &mut ServiceContext<'_>,
        address: u64,
        index: u64,
    ) -> Outcome<u64> {
        super::delete_ace_typed(context.state, context.memory, context.teb, address, index)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn add_access_allowed_ace(
        context: &mut ServiceContext<'_>,
        address: u64,
        revision: u64,
        mask: u64,
        sid: u64,
    ) -> Outcome<u64> {
        super::add_access_allowed_ace_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            revision,
            mask,
            sid,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn add_access_allowed_ace_ex(
        context: &mut ServiceContext<'_>,
        address: u64,
        revision: u64,
        flags: u64,
        mask: u64,
        sid: u64,
    ) -> Outcome<u64> {
        super::add_access_allowed_ace_ex_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            revision,
            flags,
            mask,
            sid,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn add_access_denied_ace(
        context: &mut ServiceContext<'_>,
        address: u64,
        revision: u64,
        mask: u64,
        sid: u64,
    ) -> Outcome<u64> {
        super::add_access_denied_ace_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            revision,
            mask,
            sid,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn add_access_denied_ace_ex(
        context: &mut ServiceContext<'_>,
        address: u64,
        revision: u64,
        flags: u64,
        mask: u64,
        sid: u64,
    ) -> Outcome<u64> {
        super::add_access_denied_ace_ex_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            revision,
            flags,
            mask,
            sid,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn add_mandatory_ace(
        context: &mut ServiceContext<'_>,
        address: u64,
        revision: u64,
        flags: u64,
        mask: u64,
        sid: u64,
    ) -> Outcome<u64> {
        super::add_mandatory_ace_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            revision,
            flags,
            mask,
            sid,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn initialize_security_descriptor(
        context: &mut ServiceContext<'_>,
        address: u64,
        revision: u64,
    ) -> Outcome<u64> {
        super::initialize_security_descriptor_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            revision,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn is_valid_security_descriptor(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Outcome<u64> {
        super::is_valid_security_descriptor_typed(context.memory, address)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_security_descriptor_length(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Outcome<u64> {
        super::get_security_descriptor_length_typed(context.memory, address)
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_security_descriptor_control(
        context: &mut ServiceContext<'_>,
        address: u64,
        control: u64,
        revision: u64,
    ) -> Outcome<u64> {
        super::get_security_descriptor_control_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            control,
            revision,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn set_security_descriptor_control(
        context: &mut ServiceContext<'_>,
        address: u64,
        interest: u64,
        set: u64,
    ) -> Outcome<u64> {
        super::set_security_descriptor_control_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            interest,
            set,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_security_descriptor_owner(
        context: &mut ServiceContext<'_>,
        address: u64,
        pointer: u64,
        defaulted: u64,
    ) -> Outcome<u64> {
        super::get_security_descriptor_owner_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            pointer,
            defaulted,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn set_security_descriptor_owner(
        context: &mut ServiceContext<'_>,
        address: u64,
        pointer: u64,
        defaulted: u64,
    ) -> Outcome<u64> {
        super::set_security_descriptor_owner_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            pointer,
            defaulted,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_security_descriptor_group(
        context: &mut ServiceContext<'_>,
        address: u64,
        pointer: u64,
        defaulted: u64,
    ) -> Outcome<u64> {
        super::get_security_descriptor_group_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            pointer,
            defaulted,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn set_security_descriptor_group(
        context: &mut ServiceContext<'_>,
        address: u64,
        pointer: u64,
        defaulted: u64,
    ) -> Outcome<u64> {
        super::set_security_descriptor_group_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            pointer,
            defaulted,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_security_descriptor_sacl(
        context: &mut ServiceContext<'_>,
        address: u64,
        present: u64,
        pointer: u64,
        defaulted: u64,
    ) -> Outcome<u64> {
        super::get_security_descriptor_sacl_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            present,
            pointer,
            defaulted,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn set_security_descriptor_sacl(
        context: &mut ServiceContext<'_>,
        address: u64,
        present: u64,
        pointer: u64,
        defaulted: u64,
    ) -> Outcome<u64> {
        super::set_security_descriptor_sacl_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            present,
            pointer,
            defaulted,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn get_security_descriptor_dacl(
        context: &mut ServiceContext<'_>,
        address: u64,
        present: u64,
        pointer: u64,
        defaulted: u64,
    ) -> Outcome<u64> {
        super::get_security_descriptor_dacl_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            present,
            pointer,
            defaulted,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn set_security_descriptor_dacl(
        context: &mut ServiceContext<'_>,
        address: u64,
        present: u64,
        pointer: u64,
        defaulted: u64,
    ) -> Outcome<u64> {
        super::set_security_descriptor_dacl_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            present,
            pointer,
            defaulted,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn make_self_relative_sd(
        context: &mut ServiceContext<'_>,
        address: u64,
        output: u64,
        size: u64,
    ) -> Outcome<u64> {
        super::make_self_relative_sd_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            output,
            size,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn make_absolute_sd(
        context: &mut ServiceContext<'_>,
        address: u64,
        output: u64,
        output_size: u64,
        dacl: u64,
        dacl_size: u64,
        sacl: u64,
        sacl_size: u64,
        owner: u64,
        owner_size: u64,
        group: u64,
        group_size: u64,
    ) -> Outcome<u64> {
        super::make_absolute_sd_typed(
            context.state,
            context.memory,
            context.teb,
            address,
            output,
            output_size,
            dacl,
            dacl_size,
            sacl,
            sacl_size,
            owner,
            owner_size,
            group,
            group_size,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn convert_string_security_descriptor_to_security_descriptor_a(
        context: &mut ServiceContext<'_>,
        input: u64,
        revision: u64,
        output: u64,
        size: u64,
    ) -> Outcome<u64> {
        super::convert_string_security_descriptor_to_security_descriptor_a_typed(
            context.state,
            context.memory,
            context.teb,
            input,
            revision,
            output,
            size,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn convert_security_descriptor_to_string_security_descriptor_a(
        context: &mut ServiceContext<'_>,
        input: u64,
        revision: u64,
        information: u64,
        output: u64,
        length: u64,
    ) -> Outcome<u64> {
        super::convert_security_descriptor_to_string_security_descriptor_a_typed(
            context.state,
            context.memory,
            context.teb,
            input,
            revision,
            information,
            output,
            length,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn convert_string_security_descriptor_to_security_descriptor_w(
        context: &mut ServiceContext<'_>,
        input: u64,
        revision: u64,
        output: u64,
        size: u64,
    ) -> Outcome<u64> {
        super::convert_string_security_descriptor_to_security_descriptor_w_typed(
            context.state,
            context.memory,
            context.teb,
            input,
            revision,
            output,
            size,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn convert_security_descriptor_to_string_security_descriptor_w(
        context: &mut ServiceContext<'_>,
        input: u64,
        revision: u64,
        information: u64,
        output: u64,
        length: u64,
    ) -> Outcome<u64> {
        super::convert_security_descriptor_to_string_security_descriptor_w_typed(
            context.state,
            context.memory,
            context.teb,
            input,
            revision,
            information,
            output,
            length,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn create_well_known_sid(
        context: &mut ServiceContext<'_>,
        kind: u64,
        domain: u64,
        output: u64,
        size: u64,
    ) -> Outcome<u64> {
        super::create_well_known_sid_typed(
            context.state,
            context.memory,
            context.teb,
            kind,
            domain,
            output,
            size,
        )
    }

    #[allow(clippy::too_many_arguments)] // Guest ABI.
    pub(crate) fn is_well_known_sid(
        context: &mut ServiceContext<'_>,
        address: u64,
        kind: u64,
    ) -> Outcome<u64> {
        super::is_well_known_sid_typed(context.memory, address, kind)
    }
}
