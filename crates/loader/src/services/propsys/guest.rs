// SPDX-License-Identifier: GPL-3.0-or-later

//! `PROPVARIANT` and `VARIANT` structures in guest memory.
//!
//! # Layout (Win64)
//!
//! Both structures are 24 bytes: a `vt` word at `0x00`, three reserved words
//! and a 16-byte union at `0x08`. The scalar members share their offsets in
//! the two structures, which is why one reader serves both. A `BLOB` is a
//! `DWORD` count at `0x08` and a pointer at `0x10`; every `CA*` vector is a
//! `ULONG` count at `0x08` and an element pointer at `0x10`; `VT_CLSID`,
//! `VT_LPSTR`, `VT_LPWSTR` and `VT_BSTR` keep a pointer at `0x08`.
//!
//! # Ownership
//!
//! Strings, `GUID`s, blobs and vector element arrays come from the COM task
//! allocator, so the guest releases them with `CoTaskMemFree` or
//! `PropVariantClear`. A `BSTR`, standalone or inside a vector, comes from the
//! OLE Automation allocator and is released with `SysFreeString`. A value is
//! written all-or-nothing: if any allocation fails everything allocated so far
//! is released and the destination is left for the caller to clear.

use super::serialization::{MAX_BYTES, MAX_VECTOR_ELEMENTS};
use super::value::{
    self, PropValue, VT_BLOB, VT_BOOL, VT_BSTR, VT_CLSID, VT_CY, VT_DATE, VT_EMPTY, VT_ERROR,
    VT_FILETIME, VT_I1, VT_I2, VT_I4, VT_I8, VT_INT, VT_LPSTR, VT_LPWSTR, VT_NULL, VT_R4, VT_R8,
    VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT, VT_VECTOR,
};
use super::{E_INVALIDARG, E_OUTOFMEMORY, Hr, NOT_MODELLED, Outcome, S_OK, fault};
use crate::memory::{GuestMemory, MemoryError};
use crate::runtime::ServiceContext;
use crate::services::ServicesState;
use crate::services::com;
use crate::services::oleauto::{self, safearray};

/// `sizeof(PROPVARIANT)` and `sizeof(VARIANT)` on x64.
pub(super) const VARIANT_BYTES: usize = 24;

const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;
const VT_UNKNOWN: u16 = 13;
/// Longest string, in units, this runtime reads from guest memory.
const MAX_STRING_UNITS: usize = 1 << 20;
/// `SAFEARRAY` descriptor: `pvData` and the first bound.
const SAFEARRAY_DATA: u64 = 0x10;
const SAFEARRAY_BOUNDS: u64 = 0x18;

// ---------------------------------------------------------------------------
// Element layout
// ---------------------------------------------------------------------------

/// Bytes one element of a `CA*` vector occupies in guest memory.
fn element_width(vt: u16) -> usize {
    match vt {
        VT_I1 | VT_UI1 => 1,
        VT_I2 | VT_UI2 | VT_BOOL => 2,
        VT_I4 | VT_UI4 | VT_INT | VT_UINT | VT_R4 | VT_ERROR => 4,
        VT_CLSID => 16,
        // Eight-byte numbers and every pointer-valued element.
        _ => 8,
    }
}

fn is_pointer_element(vt: u16) -> bool {
    matches!(vt, VT_LPSTR | VT_LPWSTR | VT_BSTR)
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

fn checked_offset(base: u64, offset: u64) -> Outcome<u64> {
    base.checked_add(offset)
        .ok_or_else(|| fault(MemoryError::Overflow))
}

/// A NUL-terminated UTF-16 string, bounded by the documented limit.
pub(super) fn read_wide(memory: &GuestMemory, address: u64) -> Outcome<Vec<u16>> {
    let mut units = Vec::new();
    for index in 0..=MAX_STRING_UNITS as u64 {
        let unit = memory
            .read_u16(checked_offset(address, 2 * index)?)
            .map_err(fault)?;
        if unit == 0 {
            return Ok(units);
        }
        units.push(unit);
    }
    Err(NOT_MODELLED)
}

fn read_narrow(memory: &GuestMemory, address: u64) -> Outcome<Vec<u8>> {
    let mut bytes = Vec::new();
    for index in 0..=MAX_STRING_UNITS as u64 {
        let byte = memory
            .read_u8(checked_offset(address, index)?)
            .map_err(fault)?;
        if byte == 0 {
            return Ok(bytes);
        }
        bytes.push(byte);
    }
    Err(NOT_MODELLED)
}

/// A `BSTR` carries its byte length in the four bytes before the pointer. A
/// null `BSTR` is the empty string, as the Automation convention defines.
fn read_bstr(memory: &GuestMemory, pointer: u64) -> Outcome<Hr<Vec<u16>>> {
    if pointer == 0 {
        return Ok(Ok(Vec::new()));
    }
    let prefix = pointer
        .checked_sub(4)
        .ok_or_else(|| fault(MemoryError::UnmappedAddress(pointer)))?;
    let bytes = memory.read_u32(prefix).map_err(fault)? as usize;
    if !bytes.is_multiple_of(2) {
        return Ok(Err(E_INVALIDARG));
    }
    if bytes / 2 > MAX_STRING_UNITS {
        return Err(NOT_MODELLED);
    }
    let mut raw = vec![0u8; bytes];
    memory.read_bytes(pointer, &mut raw).map_err(fault)?;
    Ok(Ok(raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect()))
}

fn read_guid(memory: &GuestMemory, address: u64) -> Outcome<[u8; 16]> {
    let mut guid = [0u8; 16];
    memory.read_bytes(address, &mut guid).map_err(fault)?;
    Ok(guid)
}

/// One non-pointer scalar from `bytes`, which holds at least its width.
fn scalar_from_bytes(vt: u16, bytes: &[u8]) -> Option<PropValue> {
    let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"));
    Some(match vt {
        VT_I1 => PropValue::I1(bytes[0] as i8),
        VT_UI1 => PropValue::Ui1(bytes[0]),
        VT_I2 => PropValue::I2(u16_at(0) as i16),
        VT_UI2 => PropValue::Ui2(u16_at(0)),
        // `VARIANT_BOOL` is `VARIANT_TRUE` (-1) or `VARIANT_FALSE` (0); any
        // other nonzero word reads as true, and the model keeps -1.
        VT_BOOL => PropValue::Bool(if u16_at(0) != 0 { -1 } else { 0 }),
        VT_I4 => PropValue::I4(u32_at(0) as i32),
        VT_UI4 => PropValue::Ui4(u32_at(0)),
        VT_INT => PropValue::Int(u32_at(0) as i32),
        VT_UINT => PropValue::Uint(u32_at(0)),
        VT_ERROR => PropValue::Error(u32_at(0) as i32),
        VT_R4 => PropValue::R4(f32::from_bits(u32_at(0))),
        VT_I8 => PropValue::I8(u64_at(0) as i64),
        VT_UI8 => PropValue::Ui8(u64_at(0)),
        VT_R8 => PropValue::R8(f64::from_bits(u64_at(0))),
        VT_CY => PropValue::Cy(u64_at(0) as i64),
        VT_DATE => PropValue::Date(f64::from_bits(u64_at(0))),
        VT_FILETIME => PropValue::Filetime(u64_at(0)),
        _ => return None,
    })
}

/// The value a pointer-valued member names.
fn read_pointed(memory: &GuestMemory, vt: u16, pointer: u64) -> Outcome<Hr<PropValue>> {
    if vt == VT_BSTR {
        return Ok(read_bstr(memory, pointer)?.map(PropValue::Bstr));
    }
    if pointer == 0 {
        return Ok(Err(E_INVALIDARG));
    }
    Ok(Ok(match vt {
        VT_LPSTR => PropValue::Lpstr(read_narrow(memory, pointer)?),
        VT_LPWSTR => PropValue::Lpwstr(read_wide(memory, pointer)?),
        _ => PropValue::Clsid(read_guid(memory, pointer)?),
    }))
}

/// One element of a vector or `SAFEARRAY` at `cell`.
fn read_cell(memory: &GuestMemory, vt: u16, cell: u64) -> Outcome<Hr<PropValue>> {
    if vt == VT_CLSID {
        return Ok(Ok(PropValue::Clsid(read_guid(memory, cell)?)));
    }
    if is_pointer_element(vt) {
        let pointer = memory.read_u64(cell).map_err(fault)?;
        return read_pointed(memory, vt, pointer);
    }
    let mut bytes = [0u8; 8];
    memory
        .read_bytes(cell, &mut bytes[..element_width(vt)])
        .map_err(fault)?;
    Ok(scalar_from_bytes(vt, &bytes).ok_or(E_INVALIDARG))
}

fn read_cells(
    memory: &GuestMemory,
    element: u16,
    base: u64,
    count: usize,
) -> Outcome<Hr<Vec<PropValue>>> {
    let width = element_width(element) as u64;
    let mut items = Vec::with_capacity(count.min(4096));
    for index in 0..count as u64 {
        let cell = checked_offset(base, index * width)?;
        match read_cell(memory, element, cell)? {
            Ok(item) => items.push(item),
            Err(error) => return Ok(Err(error)),
        }
    }
    Ok(Ok(items))
}

fn decode(memory: &GuestMemory, raw: &[u8; VARIANT_BYTES]) -> Outcome<Hr<PropValue>> {
    let vt = u16::from_le_bytes([raw[0], raw[1]]);
    // Array and by-reference forms are not modelled.
    if vt & (VT_ARRAY | VT_BYREF | 0x8000) != 0 {
        return Err(NOT_MODELLED);
    }
    let union = &raw[8..16];
    if vt & VT_VECTOR != 0 {
        let element = vt & !VT_VECTOR;
        if !value::vector_element_supported(element) {
            return Err(NOT_MODELLED);
        }
        let count = u32::from_le_bytes(raw[8..12].try_into().expect("4 bytes")) as usize;
        let pointer = u64::from_le_bytes(raw[16..24].try_into().expect("8 bytes"));
        if count > MAX_VECTOR_ELEMENTS {
            return Err(NOT_MODELLED);
        }
        if count == 0 {
            return Ok(Ok(PropValue::Vector {
                element,
                items: Vec::new(),
            }));
        }
        if pointer == 0 {
            return Ok(Err(E_INVALIDARG));
        }
        return Ok(read_cells(memory, element, pointer, count)?
            .map(|items| PropValue::Vector { element, items }));
    }
    match vt {
        VT_EMPTY => Ok(Ok(PropValue::Empty)),
        VT_NULL => Ok(Ok(PropValue::Null)),
        VT_LPSTR | VT_LPWSTR | VT_BSTR | VT_CLSID => read_pointed(
            memory,
            vt,
            u64::from_le_bytes(union.try_into().expect("8 bytes")),
        ),
        VT_BLOB => {
            let size = u32::from_le_bytes(raw[8..12].try_into().expect("4 bytes")) as usize;
            let pointer = u64::from_le_bytes(raw[16..24].try_into().expect("8 bytes"));
            if size > MAX_BYTES {
                return Err(NOT_MODELLED);
            }
            if size == 0 {
                return Ok(Ok(PropValue::Blob(Vec::new())));
            }
            if pointer == 0 {
                return Ok(Err(E_INVALIDARG));
            }
            let mut bytes = vec![0u8; size];
            memory.read_bytes(pointer, &mut bytes).map_err(fault)?;
            Ok(Ok(PropValue::Blob(bytes)))
        }
        _ => scalar_from_bytes(vt, union).map(Ok).ok_or(NOT_MODELLED),
    }
}

/// Read the `PROPVARIANT` at `address`.
///
/// The outer error stops the guest (unreadable memory, a form this runtime
/// does not model, a string longer than the documented limit); the inner error
/// is an `HRESULT` for a malformed value such as a null string pointer.
pub(super) fn read_value(memory: &GuestMemory, address: u64) -> Outcome<Hr<PropValue>> {
    let mut raw = [0u8; VARIANT_BYTES];
    memory.read_bytes(address, &mut raw).map_err(fault)?;
    decode(memory, &raw)
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// Allocations made for a value that is not yet reachable from guest memory.
#[derive(Default)]
struct Owned {
    task: Vec<u64>,
    bstr: Vec<u64>,
}

impl Owned {
    fn release(self, state: &ServicesState, memory: &mut GuestMemory) -> Outcome<()> {
        if let Some(heap) = com::task_heap(state, memory) {
            for address in self.task {
                memory.release_heap_allocation(heap, address);
            }
        }
        for text in self.bstr {
            oleauto::free_bstr(state, memory, text)?;
        }
        Ok(())
    }
}

fn alloc_task(
    state: &ServicesState,
    memory: &mut GuestMemory,
    bytes: &[u8],
    owned: &mut Owned,
) -> Outcome<Option<u64>> {
    let Some(heap) = com::task_heap(state, memory) else {
        return Ok(None);
    };
    let Ok(address) = memory.map_heap_allocation(heap, bytes.len().max(1)) else {
        return Ok(None);
    };
    if let Err(error) = memory.write_bytes(address, bytes) {
        memory.release_heap_allocation(heap, address);
        return Err(fault(error));
    }
    owned.task.push(address);
    Ok(Some(address))
}

/// Copy `bytes` into a new task-allocator block the guest frees with
/// `CoTaskMemFree`. `None` means the allocator could not map it.
pub(super) fn alloc_task_block(
    state: &ServicesState,
    memory: &mut GuestMemory,
    bytes: &[u8],
) -> Outcome<Option<u64>> {
    alloc_task(state, memory, bytes, &mut Owned::default())
}

fn alloc_bstr(
    state: &ServicesState,
    memory: &mut GuestMemory,
    units: &[u16],
    owned: &mut Owned,
) -> Outcome<Option<u64>> {
    let text = oleauto::alloc_bstr_units(state, memory, units)?;
    if text == 0 {
        return Ok(None);
    }
    owned.bstr.push(text);
    Ok(Some(text))
}

/// The bytes of `units` followed by the UTF-16 terminator.
pub(super) fn wide_bytes(units: &[u16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(units.len() * 2 + 2);
    for unit in units {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

/// Encode one element or one scalar member into `cell`, which is exactly the
/// element width, allocating whatever the value points at.
fn encode_cell(
    state: &ServicesState,
    memory: &mut GuestMemory,
    item: &PropValue,
    cell: &mut [u8],
    owned: &mut Owned,
) -> Outcome<Hr<()>> {
    macro_rules! put {
        ($bytes:expr) => {{
            let bytes = $bytes;
            cell[..bytes.len()].copy_from_slice(&bytes);
        }};
    }
    match item {
        PropValue::I1(v) => put!(v.to_le_bytes()),
        PropValue::Ui1(v) => put!(v.to_le_bytes()),
        PropValue::I2(v) | PropValue::Bool(v) => put!(v.to_le_bytes()),
        PropValue::Ui2(v) => put!(v.to_le_bytes()),
        PropValue::I4(v) | PropValue::Int(v) | PropValue::Error(v) => put!(v.to_le_bytes()),
        PropValue::Ui4(v) | PropValue::Uint(v) => put!(v.to_le_bytes()),
        PropValue::R4(v) => put!(v.to_bits().to_le_bytes()),
        PropValue::I8(v) | PropValue::Cy(v) => put!(v.to_le_bytes()),
        PropValue::Ui8(v) | PropValue::Filetime(v) => put!(v.to_le_bytes()),
        PropValue::R8(v) | PropValue::Date(v) => put!(v.to_bits().to_le_bytes()),
        PropValue::Clsid(guid) if cell.len() == 16 => cell.copy_from_slice(guid),
        PropValue::Clsid(guid) => {
            let Some(pointer) = alloc_task(state, memory, guid, owned)? else {
                return Ok(Err(E_OUTOFMEMORY));
            };
            put!(pointer.to_le_bytes());
        }
        PropValue::Lpstr(bytes) => {
            let mut text = bytes.clone();
            text.push(0);
            let Some(pointer) = alloc_task(state, memory, &text, owned)? else {
                return Ok(Err(E_OUTOFMEMORY));
            };
            put!(pointer.to_le_bytes());
        }
        PropValue::Lpwstr(units) => {
            let Some(pointer) = alloc_task(state, memory, &wide_bytes(units), owned)? else {
                return Ok(Err(E_OUTOFMEMORY));
            };
            put!(pointer.to_le_bytes());
        }
        PropValue::Bstr(units) => {
            let Some(pointer) = alloc_bstr(state, memory, units, owned)? else {
                return Ok(Err(E_OUTOFMEMORY));
            };
            put!(pointer.to_le_bytes());
        }
        PropValue::Empty | PropValue::Null | PropValue::Blob(_) | PropValue::Vector { .. } => {
            return Ok(Err(E_INVALIDARG));
        }
    }
    Ok(Ok(()))
}

fn encode(
    state: &ServicesState,
    memory: &mut GuestMemory,
    item: &PropValue,
    owned: &mut Owned,
) -> Outcome<Hr<[u8; VARIANT_BYTES]>> {
    let mut raw = [0u8; VARIANT_BYTES];
    raw[..2].copy_from_slice(&item.vt().to_le_bytes());
    match item {
        PropValue::Empty | PropValue::Null => {}
        PropValue::Blob(bytes) => {
            raw[8..12].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
            if !bytes.is_empty() {
                let Some(pointer) = alloc_task(state, memory, bytes, owned)? else {
                    return Ok(Err(E_OUTOFMEMORY));
                };
                raw[16..24].copy_from_slice(&pointer.to_le_bytes());
            }
        }
        PropValue::Vector { element, items } => {
            raw[8..12].copy_from_slice(&(items.len() as u32).to_le_bytes());
            if !items.is_empty() {
                let width = element_width(*element);
                let mut block = vec![0u8; width * items.len()];
                for (index, entry) in items.iter().enumerate() {
                    if entry.vt() != *element {
                        return Ok(Err(E_INVALIDARG));
                    }
                    let cell = &mut block[index * width..(index + 1) * width];
                    if let Err(error) = encode_cell(state, memory, entry, cell, owned)? {
                        return Ok(Err(error));
                    }
                }
                let Some(pointer) = alloc_task(state, memory, &block, owned)? else {
                    return Ok(Err(E_OUTOFMEMORY));
                };
                raw[16..24].copy_from_slice(&pointer.to_le_bytes());
            }
        }
        scalar => {
            let mut union = [0u8; 8];
            if let Err(error) = encode_cell(state, memory, scalar, &mut union, owned)? {
                return Ok(Err(error));
            }
            raw[8..16].copy_from_slice(&union);
        }
    }
    Ok(Ok(raw))
}

/// Write `item` to the 24-byte structure at `address`, allocating everything it
/// owns. On an `HRESULT` failure nothing is left allocated and the destination
/// is unchanged.
pub(super) fn write_value(
    state: &ServicesState,
    memory: &mut GuestMemory,
    address: u64,
    item: &PropValue,
) -> Outcome<Hr<()>> {
    memory.check_write(address, VARIANT_BYTES).map_err(fault)?;
    let mut owned = Owned::default();
    match encode(state, memory, item, &mut owned)? {
        Ok(raw) => {
            if let Err(error) = memory.write_bytes(address, &raw) {
                owned.release(state, memory)?;
                return Err(fault(error));
            }
            Ok(Ok(()))
        }
        Err(error) => {
            owned.release(state, memory)?;
            Ok(Err(error))
        }
    }
}

/// Set the structure at `address` to `VT_EMPTY`.
pub(super) fn write_empty(memory: &mut GuestMemory, address: u64) -> Outcome<()> {
    memory
        .write_bytes(address, &[0u8; VARIANT_BYTES])
        .map_err(fault)
}

// ---------------------------------------------------------------------------
// Clearing
// ---------------------------------------------------------------------------

fn task_owns(state: &ServicesState, memory: &mut GuestMemory, address: u64) -> bool {
    com::task_heap(state, memory)
        .and_then(|heap| memory.heap_allocation_size(heap, address))
        .is_some()
}

/// `PropVariantClear` for the forms that need the Automation allocator or an
/// element walk: `VT_BSTR` and the vectors of modelled element types. Every
/// other form belongs to the COM base implementation.
///
/// Returns `None` for a form this function does not handle.
pub(super) fn clear_owned(
    state: &ServicesState,
    memory: &mut GuestMemory,
    address: u64,
) -> Outcome<Option<i32>> {
    let mut raw = [0u8; VARIANT_BYTES];
    memory.read_bytes(address, &mut raw).map_err(fault)?;
    let vt = u16::from_le_bytes([raw[0], raw[1]]);
    if vt & (VT_ARRAY | VT_BYREF | 0x8000) != 0 {
        return Ok(None);
    }
    memory.check_write(address, VARIANT_BYTES).map_err(fault)?;
    if vt == VT_BSTR {
        let text = u64::from_le_bytes(raw[8..16].try_into().expect("8 bytes"));
        if text != 0 && !oleauto::free_bstr(state, memory, text)? {
            return Err(fault(MemoryError::UnmappedAddress(text)));
        }
        write_empty(memory, address)?;
        return Ok(Some(S_OK));
    }
    if vt & VT_VECTOR == 0 || !value::vector_element_supported(vt & !VT_VECTOR) {
        return Ok(None);
    }
    let element = vt & !VT_VECTOR;
    let count = u32::from_le_bytes(raw[8..12].try_into().expect("4 bytes")) as usize;
    let block = u64::from_le_bytes(raw[16..24].try_into().expect("8 bytes"));
    if count > MAX_VECTOR_ELEMENTS {
        return Err(NOT_MODELLED);
    }
    let mut pointers = Vec::new();
    if block != 0 {
        if !task_owns(state, memory, block) {
            return Err(fault(MemoryError::UnmappedAddress(block)));
        }
        if is_pointer_element(element) {
            for index in 0..count as u64 {
                let cell = checked_offset(block, index * 8)?;
                let pointer = memory.read_u64(cell).map_err(fault)?;
                let owned = if element == VT_BSTR {
                    pointer == 0 || oleauto::bstr_len(state, pointer).is_some()
                } else {
                    pointer == 0 || task_owns(state, memory, pointer)
                };
                if !owned {
                    return Err(fault(MemoryError::UnmappedAddress(pointer)));
                }
                if pointer != 0 {
                    pointers.push(pointer);
                }
            }
        }
        // A descriptor stored inside its own element block would be unmapped
        // before the cleared result could be written back.
        let size = com::task_heap(state, memory)
            .and_then(|heap| memory.heap_allocation_size(heap, block))
            .unwrap_or(0) as u64;
        if address < block.saturating_add(size) && block < address + VARIANT_BYTES as u64 {
            return Ok(Some(E_INVALIDARG));
        }
    }
    for pointer in pointers {
        if element == VT_BSTR {
            oleauto::free_bstr(state, memory, pointer)?;
        } else if let Some(heap) = com::task_heap(state, memory) {
            memory.release_heap_allocation(heap, pointer);
        }
    }
    if block != 0
        && let Some(heap) = com::task_heap(state, memory)
    {
        memory.release_heap_allocation(heap, block);
    }
    write_empty(memory, address)?;
    Ok(Some(S_OK))
}

// ---------------------------------------------------------------------------
// VARIANT bridge
// ---------------------------------------------------------------------------

/// The `PROPVARIANT` vector element a `SAFEARRAY` element type reads as.
fn array_element(vt: u16) -> Option<u16> {
    match vt {
        VT_INT => Some(VT_I4),
        VT_UINT => Some(VT_UI4),
        VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_BOOL | VT_I4 | VT_UI4 | VT_ERROR | VT_R4 | VT_I8
        | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_BSTR => Some(vt),
        _ => None,
    }
}

/// Read the `VARIANT` at `address` as a property value.
///
/// A scalar `VARIANT` has the `PROPVARIANT` layout, so it is read as one. A
/// one-dimensional `SAFEARRAY` this runtime created becomes a vector.
pub(super) fn read_variant(
    state: &ServicesState,
    memory: &GuestMemory,
    address: u64,
) -> Outcome<Hr<PropValue>> {
    let mut raw = [0u8; VARIANT_BYTES];
    memory.read_bytes(address, &mut raw).map_err(fault)?;
    let vt = u16::from_le_bytes([raw[0], raw[1]]);
    if vt & VT_BYREF != 0 {
        // Learn lists these three by-reference forms as unsupported; the rest
        // are valid `VARIANT`s that this runtime does not model.
        return match vt & 0x0fff {
            VT_DATE | VT_BSTR | VT_UNKNOWN => Ok(Err(value::BAD_VARTYPE)),
            _ => Err(NOT_MODELLED),
        };
    }
    if vt & VT_ARRAY != 0 && vt & (VT_VECTOR | 0x8000) == 0 {
        return read_array(state, memory, vt, &raw);
    }
    match vt {
        VT_EMPTY | VT_NULL | VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_BSTR
        | VT_ERROR | VT_BOOL | VT_I1 | VT_UI1 | VT_UI2 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT
        | VT_UINT => decode(memory, &raw),
        // Valid `PROPVARIANT` types that a `VARIANT` cannot hold.
        VT_LPSTR | VT_LPWSTR | VT_FILETIME | VT_BLOB | VT_CLSID => Ok(Err(value::BAD_VARTYPE)),
        _ => Err(NOT_MODELLED),
    }
}

fn read_array(
    state: &ServicesState,
    memory: &GuestMemory,
    vt: u16,
    raw: &[u8; VARIANT_BYTES],
) -> Outcome<Hr<PropValue>> {
    let declared = vt & 0x0fff;
    let Some(element) = array_element(declared) else {
        return Err(NOT_MODELLED);
    };
    let descriptor = u64::from_le_bytes(raw[8..16].try_into().expect("8 bytes"));
    if descriptor == 0 || !safearray::owns(state, descriptor) {
        return Ok(Err(E_INVALIDARG));
    }
    let dims = memory.read_u16(descriptor).map_err(fault)?;
    let width = memory
        .read_u32(checked_offset(descriptor, 4)?)
        .map_err(fault)?;
    let data = memory
        .read_u64(checked_offset(descriptor, SAFEARRAY_DATA)?)
        .map_err(fault)?;
    let count = memory
        .read_u32(checked_offset(descriptor, SAFEARRAY_BOUNDS)?)
        .map_err(fault)? as usize;
    if dims != 1 || width as usize != element_width(declared) {
        return Ok(Err(E_INVALIDARG));
    }
    if count > MAX_VECTOR_ELEMENTS {
        return Err(NOT_MODELLED);
    }
    if count == 0 {
        return Ok(Ok(PropValue::Vector {
            element,
            items: Vec::new(),
        }));
    }
    if data == 0 {
        return Ok(Err(E_INVALIDARG));
    }
    Ok(read_cells(memory, declared, data, count)?.map(|items| {
        let items = items
            .into_iter()
            .map(|item| match item {
                PropValue::Int(v) => PropValue::I4(v),
                PropValue::Uint(v) => PropValue::Ui4(v),
                other => other,
            })
            .collect();
        PropValue::Vector { element, items }
    }))
}

/// Write `item` as a `VARIANT`, using the conversions Learn lists for
/// `PropVariantToVariant`: strings and GUIDs become `VT_BSTR`, a `FILETIME`
/// becomes `VT_DATE` and a vector becomes a one-dimensional `SAFEARRAY`.
pub(super) fn write_variant(
    context: &mut ServiceContext<'_>,
    address: u64,
    item: &PropValue,
) -> Outcome<Hr<()>> {
    match item {
        // A blob would become a `VT_UNKNOWN` `IStream`; that bridge is not
        // modelled.
        PropValue::Blob(_) => Err(NOT_MODELLED),
        PropValue::Lpstr(_) | PropValue::Lpwstr(_) | PropValue::Clsid(_) => {
            match value::change_type(item, VT_BSTR) {
                Ok(text) => write_value(context.state, context.memory, address, &text),
                Err(error) => Ok(Err(error)),
            }
        }
        PropValue::Filetime(_) => match value::change_type(item, VT_DATE) {
            Ok(date) => write_value(context.state, context.memory, address, &date),
            Err(error) => Ok(Err(error)),
        },
        PropValue::Vector { element, items } => write_array(context, address, *element, items),
        scalar => write_value(context.state, context.memory, address, scalar),
    }
}

fn write_array(
    context: &mut ServiceContext<'_>,
    address: u64,
    element: u16,
    items: &[PropValue],
) -> Outcome<Hr<()>> {
    context
        .memory
        .check_write(address, VARIANT_BYTES)
        .map_err(fault)?;
    let target = match element {
        VT_FILETIME => VT_DATE,
        VT_CLSID | VT_LPSTR | VT_LPWSTR => VT_BSTR,
        other => other,
    };
    // `SafeArrayCreate` refuses an array without elements, so an empty vector
    // has no `SAFEARRAY` form here.
    if items.is_empty() || array_element(target).is_none() {
        return Err(NOT_MODELLED);
    }
    let mut converted = Vec::with_capacity(items.len());
    for entry in items {
        match value::change_type(entry, target) {
            Ok(entry) => converted.push(entry),
            Err(error) => return Ok(Err(error)),
        }
    }
    let width = element_width(target);
    let mut block = vec![0u8; width * converted.len()];
    let mut owned = Owned::default();
    for (index, entry) in converted.iter().enumerate() {
        let cell = &mut block[index * width..(index + 1) * width];
        match encode_cell(context.state, context.memory, entry, cell, &mut owned)? {
            Ok(()) => {}
            Err(error) => {
                owned.release(context.state, context.memory)?;
                return Ok(Err(error));
            }
        }
    }
    let descriptor =
        safearray::safe_array_create_vector(context, u32::from(target), 0, converted.len() as u32)?;
    if descriptor == 0 {
        owned.release(context.state, context.memory)?;
        return Ok(Err(E_OUTOFMEMORY));
    }
    let data = context
        .memory
        .read_u64(descriptor + SAFEARRAY_DATA)
        .map_err(fault)?;
    let mut raw = [0u8; VARIANT_BYTES];
    raw[..2].copy_from_slice(&(VT_ARRAY | target).to_le_bytes());
    raw[8..16].copy_from_slice(&descriptor.to_le_bytes());
    // Element cells own their `BSTR`s once stored, so a failure after the
    // block is stored destroys the array instead of releasing the strings one
    // by one; a failure before it leaves the strings with this function.
    if let Err(error) = context.memory.write_bytes(data, &block) {
        owned.release(context.state, context.memory)?;
        safearray::destroy_owned(context, descriptor)?;
        return Err(fault(error));
    }
    if let Err(error) = context.memory.write_bytes(address, &raw) {
        safearray::destroy_owned(context, descriptor)?;
        return Err(fault(error));
    }
    Ok(Ok(()))
}
