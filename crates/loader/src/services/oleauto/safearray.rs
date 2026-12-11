// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `SAFEARRAY` descriptors owned by the OLE Automation private heap.
//!
//! Public ABI references:
//! - <https://learn.microsoft.com/en-us/windows/win32/api/oaidl/ns-oaidl-safearray>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/oaidl/ns-oaidl-safearraybound>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraycreate>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraycreatevector>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearrayredim>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraygetelement>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearrayptrofindex>
//!
//! # Layout
//!
//! `SAFEARRAY` is `24 + 8 * cDims` bytes on Win64, so a guest that includes
//! `<oaidl.h>` unchanged reads it directly: `cDims` at `0x00`, `fFeatures` at
//! `0x02`, `cbElements` at `0x04`, `cLocks` at `0x08`, four bytes of pointer
//! alignment, `pvData` at `0x10` and `rgsabound` at `0x18`. Each
//! `SAFEARRAYBOUND` is eight bytes: `cElements` at `+0x00`, `lLbound` at
//! `+0x04`.
//!
//! # Dimension order
//!
//! Microsoft documents two different orders that have to be combined exactly.
//! `rgsabound[0]` is the left-most dimension and `rgsabound[cDims - 1]` the
//! right-most: the published `[2][5]` example stores two elements in
//! `rgsabound[0]` and five in `rgsabound[1]`. `SafeArrayGetElement` and
//! `SafeArrayPtrOfIndex` take `rgIndices[0]` as the right-most dimension and
//! `rgIndices[cDims - 1]` as the left-most. The right-most dimension is
//! therefore contiguous in `pvData` and `rgIndices[0]` has stride one:
//!
//! ```text
//! stride[0] = 1
//! stride[k] = stride[k - 1] * rgsabound[cDims - k].cElements
//! offset    = sum over k of (rgIndices[k] - lower(k)) * stride[k]
//! lower(k)  = rgsabound[cDims - 1 - k].lLbound
//! ```
//!
//! A `[2][5]` array stores row `i`, column `j` at element `i * 5 + j`, and a
//! caller passes `{j, i}` as `rgIndices`. This ordering is implemented from the
//! quoted reference pages; Xenora has no Windows observation confirming that
//! the running `oleaut32.dll` agrees with its own documentation.
//!
//! `SafeArrayRedim` changes the right-most (least significant) bound, which is
//! the contiguous dimension, so a resize copies a prefix of each contiguous run
//! and releases the truncated tail.
//!
//! Locks are honoured where Microsoft documents them: `SafeArrayDestroy`,
//! `SafeArrayDestroyData`, `SafeArrayDestroyDescriptor` and `SafeArrayRedim`
//! answer `DISP_E_ARRAYISLOCKED`, while element access and copying work on a
//! locked array exactly as the reference remarks describe.
//!
//! # Ownership
//!
//! Descriptors and element storage live on the same private `OleAuto` heap as
//! `BSTR` payloads and are recorded in `OleAuto::arrays` by descriptor address.
//! Every entry point refuses a descriptor this runtime did not create
//! (`E_INVALIDARG`, or `DISP_E_BADVARTYPE` through `VariantClear`) because
//! foreign `SAFEARRAY` memory cannot be interpreted or released safely. `BSTR`
//! and `VARIANT` element storage is deep-owned: storing duplicates the caller's
//! payload, reading hands back a fresh `BSTR` or a copied `VARIANT`, and
//! destruction releases every cell before the buffer.
//!
//! Limits: 4096 live descriptors, 16 dimensions and 16 MiB of element storage
//! per array. `VT_RECORD`, `VT_UNKNOWN`, `VT_DISPATCH`, `VT_DECIMAL`,
//! `VT_EMPTY` and `VT_NULL` elements are refused rather than guessed.

use super::{alloc_bstr_bytes, bstr_len, free_bstr, ole, variant_clear};
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError};
use crate::runtime::{OutPtr, ServiceContext};
use crate::services::ServicesState;

const S_OK: i32 = 0;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000eu32 as i32;
const E_UNEXPECTED: i32 = 0x8000_ffffu32 as i32;
const DISP_E_BADVARTYPE: i32 = 0x8002_0008u32 as i32;
const DISP_E_BADINDEX: i32 = 0x8002_000bu32 as i32;
pub(super) const DISP_E_ARRAYISLOCKED: i32 = 0x8002_000du32 as i32;

/// `VT_ARRAY`, the variant flag that marks an array payload.
pub(crate) const VT_ARRAY: u16 = 0x2000;

const FADF_HAVEVARTYPE: u16 = 0x0080;
const FADF_BSTR: u16 = 0x0100;
const FADF_VARIANT: u16 = 0x0800;

const DESCRIPTOR_HEADER: u64 = 24;
const MAX_ARRAYS: usize = 4096;
const MAX_DIMS: usize = 16;
const MAX_ARRAY_BYTES: u64 = 16 * 1024 * 1024;

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

type Outcome<T> = Result<T, ExitReason>;
/// A guest-visible failure that is not a memory fault.
type Hr<T> = Result<T, i32>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ElementKind {
    Scalar,
    Bstr,
    Variant,
}

#[derive(Clone, Debug)]
pub(crate) struct SafeArrayRecord {
    vt: u16,
    features: u16,
    element_size: u32,
    kind: ElementKind,
    /// `(cElements, lLbound)` in descriptor order: index zero is left-most.
    bounds: Vec<(u32, i32)>,
    data: u64,
    locks: u32,
}

/// Map a `VARTYPE` to its element width, ownership class and descriptor flags.
/// The documented scalar value types plus `VT_BSTR` and `VT_VARIANT` are the
/// whole supported set; interface, record, decimal and empty element types have
/// no safe copy or release rule here and are refused.
fn element_layout(vt: u16) -> Option<(u32, ElementKind, u16)> {
    let (size, kind, extra) = match vt {
        0x10 | 0x11 => (1, ElementKind::Scalar, 0), // VT_I1, VT_UI1
        0x02 | 0x12 | 0x0b => (2, ElementKind::Scalar, 0), // VT_I2, VT_UI2, VT_BOOL
        // VT_I4, VT_UI4, VT_INT, VT_UINT, VT_ERROR
        0x03 | 0x13 | 0x16 | 0x17 | 0x0a => (4, ElementKind::Scalar, 0),
        0x04 => (4, ElementKind::Scalar, 0), // VT_R4
        // VT_R8, VT_CY, VT_DATE, VT_I8, VT_UI8
        0x05 | 0x06 | 0x07 | 0x14 | 0x15 => (8, ElementKind::Scalar, 0),
        0x08 => (8, ElementKind::Bstr, FADF_BSTR),
        0x0c => (24, ElementKind::Variant, FADF_VARIANT),
        _ => return None,
    };
    Some((size, kind, FADF_HAVEVARTYPE | extra))
}

fn element_bytes(bounds: &[(u32, i32)], element_size: u32) -> Option<u64> {
    let bytes = element_cells(bounds)?.checked_mul(u64::from(element_size))?;
    (bytes <= MAX_ARRAY_BYTES).then_some(bytes)
}

fn element_cells(bounds: &[(u32, i32)]) -> Option<u64> {
    let mut cells: u64 = 1;
    for (elements, _) in bounds {
        cells = cells.checked_mul(u64::from(*elements))?;
    }
    Some(cells)
}

fn load(state: &ServicesState, descriptor: u64) -> Option<SafeArrayRecord> {
    ole(state).arrays.get(&descriptor).cloned()
}

fn store(state: &ServicesState, descriptor: u64, record: SafeArrayRecord) {
    ole(state).arrays.insert(descriptor, record);
}

fn take(state: &ServicesState, descriptor: u64) -> Option<SafeArrayRecord> {
    ole(state).arrays.remove(&descriptor)
}

/// True when `descriptor` names a descriptor this runtime created and owns.
pub(crate) fn owns(state: &ServicesState, descriptor: u64) -> bool {
    ole(state).arrays.contains_key(&descriptor)
}

fn heap(state: &ServicesState, memory: &mut GuestMemory) -> Option<u64> {
    let mut ole = ole(state);
    match ole.heap.filter(|heap| memory.has_heap(*heap)) {
        Some(heap) => Some(heap),
        None => {
            let heap = memory.create_private_heap(0)?;
            ole.heap = Some(heap);
            Some(heap)
        }
    }
}

fn write_descriptor(memory: &mut GuestMemory, base: u64, record: &SafeArrayRecord) -> Outcome<()> {
    let mut image = Vec::with_capacity(DESCRIPTOR_HEADER as usize + record.bounds.len() * 8);
    image.extend_from_slice(&(record.bounds.len() as u16).to_le_bytes());
    image.extend_from_slice(&record.features.to_le_bytes());
    image.extend_from_slice(&record.element_size.to_le_bytes());
    image.extend_from_slice(&record.locks.to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&record.data.to_le_bytes());
    for (elements, lower) in &record.bounds {
        image.extend_from_slice(&elements.to_le_bytes());
        image.extend_from_slice(&lower.to_le_bytes());
    }
    memory.write_bytes(base, &image).map_err(fault)
}

/// Read `dims` `SAFEARRAYBOUND` records starting at `base`. `SafeArrayCreate`
/// passes the caller's bare vector; `SafeArrayAllocData` passes
/// `descriptor + DESCRIPTOR_HEADER`.
fn read_bounds(memory: &GuestMemory, base: u64, dims: usize) -> Outcome<Vec<(u32, i32)>> {
    let mut bounds = Vec::with_capacity(dims);
    for index in 0..dims {
        let address = base + 8 * index as u64;
        let elements = memory.read_u32(address).map_err(fault)?;
        let lower = memory.read_u32(address + 4).map_err(fault)? as i32;
        bounds.push((elements, lower));
    }
    Ok(bounds)
}

/// The element description a descriptor is created from.
#[derive(Clone, Copy)]
struct Layout {
    element_size: u32,
    kind: ElementKind,
    features: u16,
}

/// Allocate a descriptor and, optionally, its zeroed element storage.
/// `Ok(None)` reports a refused creation, which callers translate into a null
/// descriptor, `E_OUTOFMEMORY` or `E_INVALIDARG`.
fn allocate(
    state: &ServicesState,
    memory: &mut GuestMemory,
    vt: u16,
    bounds: &[(u32, i32)],
    layout: Layout,
    with_data: bool,
) -> Outcome<Option<u64>> {
    let Layout {
        element_size,
        kind,
        features,
    } = layout;
    if bounds.is_empty() || bounds.len() > MAX_DIMS || ole(state).arrays.len() >= MAX_ARRAYS {
        return Ok(None);
    }
    let Some(heap) = heap(state, memory) else {
        return Ok(None);
    };
    let descriptor_bytes = DESCRIPTOR_HEADER + 8 * bounds.len() as u64;
    let Ok(base) = memory.map_heap_allocation(heap, descriptor_bytes as usize) else {
        return Ok(None);
    };
    let mut record = SafeArrayRecord {
        vt,
        features,
        element_size,
        kind,
        bounds: bounds.to_vec(),
        data: 0,
        locks: 0,
    };
    if with_data {
        let Some(bytes) = element_bytes(bounds, element_size) else {
            memory.release_heap_allocation(heap, base);
            return Ok(None);
        };
        // Heap commits are page granular, so even a zero-element array receives
        // a valid data pointer while its bounds still refuse every cell.
        let allocation = bytes.max(1);
        let Ok(data) = memory.map_heap_allocation(heap, allocation as usize) else {
            memory.release_heap_allocation(heap, base);
            return Ok(None);
        };
        if let Err(error) = memory.write_bytes(data, &vec![0u8; allocation as usize]) {
            memory.release_heap_allocation(heap, data);
            memory.release_heap_allocation(heap, base);
            return Err(fault(error));
        }
        record.data = data;
    }
    if let Err(error) = write_descriptor(memory, base, &record) {
        if record.data != 0 {
            memory.release_heap_allocation(heap, record.data);
        }
        memory.release_heap_allocation(heap, base);
        return Err(error);
    }
    store(state, base, record);
    Ok(Some(base))
}

/// Cell ordinal for `rgIndices`, applying the documented reversed mapping
/// between `rgIndices` and `rgsabound`.
fn cell_of(memory: &GuestMemory, record: &SafeArrayRecord, indices: u64) -> Outcome<Hr<u64>> {
    if indices == 0 {
        return Ok(Err(E_INVALIDARG));
    }
    let dims = record.bounds.len();
    let mut cell = 0u64;
    let mut stride = 1u64;
    for position in 0..dims {
        let (elements, lower) = record.bounds[dims - 1 - position];
        let index = memory
            .read_u32(indices + 4 * position as u64)
            .map_err(fault)? as i32;
        let offset = i64::from(index) - i64::from(lower);
        if offset < 0 || offset >= i64::from(elements) {
            return Ok(Err(DISP_E_BADINDEX));
        }
        let Some(delta) = (offset as u64).checked_mul(stride) else {
            return Ok(Err(DISP_E_BADINDEX));
        };
        let Some(next) = cell.checked_add(delta) else {
            return Ok(Err(DISP_E_BADINDEX));
        };
        cell = next;
        stride = match stride.checked_mul(u64::from(elements)) {
            Some(stride) => stride,
            None => return Ok(Err(DISP_E_BADINDEX)),
        };
    }
    Ok(Ok(cell))
}

fn cell_address(memory: &GuestMemory, record: &SafeArrayRecord, indices: u64) -> Outcome<Hr<u64>> {
    if record.data == 0 {
        return Ok(Err(E_UNEXPECTED));
    }
    let cell = match cell_of(memory, record, indices)? {
        Ok(cell) => cell,
        Err(error) => return Ok(Err(error)),
    };
    let Some(address) = cell
        .checked_mul(u64::from(record.element_size))
        .and_then(|offset| record.data.checked_add(offset))
    else {
        return Ok(Err(DISP_E_BADINDEX));
    };
    Ok(Ok(address))
}

fn cell_pointer(record: &SafeArrayRecord, cell: u64) -> Option<u64> {
    cell.checked_mul(u64::from(record.element_size))
        .and_then(|offset| record.data.checked_add(offset))
}

/// Duplicate one guest `BSTR` through the OLE Automation allocator.
fn duplicate_bstr(context: &mut ServiceContext<'_>, text: u64) -> Outcome<Hr<u64>> {
    if text == 0 {
        return Ok(Ok(0));
    }
    let Some(byte_len) = bstr_len(context.state, text) else {
        return Ok(Err(E_INVALIDARG));
    };
    let mut raw = vec![0u8; byte_len as usize];
    context.memory.read_bytes(text, &mut raw).map_err(fault)?;
    let duplicate = alloc_bstr_bytes(context.state, context.memory, Some(&raw), byte_len as usize)?;
    if duplicate == 0 && byte_len != 0 {
        return Ok(Err(E_OUTOFMEMORY));
    }
    Ok(Ok(duplicate))
}

/// Release the deep-owned payload of one element, leaving scalar bytes alone.
fn release_element(
    context: &mut ServiceContext<'_>,
    record: &SafeArrayRecord,
    address: u64,
) -> Outcome<i32> {
    match record.kind {
        ElementKind::Scalar => Ok(S_OK),
        ElementKind::Bstr => {
            let text = context.memory.read_u64(address).map_err(fault)?;
            if text == 0 {
                return Ok(S_OK);
            }
            // A string the guest overwrote with foreign memory is reported, not
            // interpreted: Xenora cannot release an allocation it does not own.
            Ok(if free_bstr(context.state, context.memory, text)? {
                S_OK
            } else {
                E_INVALIDARG
            })
        }
        ElementKind::Variant => variant_clear(context, address),
    }
}

/// Release the payloads of cells `[first, end)` and report the first failure.
fn release_cells(
    context: &mut ServiceContext<'_>,
    record: &SafeArrayRecord,
    first: u64,
    end: u64,
) -> Outcome<i32> {
    let mut status = S_OK;
    for cell in first..end {
        let Some(address) = cell_pointer(record, cell) else {
            return Ok(E_INVALIDARG);
        };
        let result = release_element(context, record, address)?;
        if result != S_OK && status == S_OK {
            status = result;
        }
    }
    Ok(status)
}

/// Deep-copy every cell of `source` into the zeroed `target`.
fn copy_cells(
    context: &mut ServiceContext<'_>,
    source: &SafeArrayRecord,
    target: &SafeArrayRecord,
    cells: u64,
) -> Outcome<i32> {
    for cell in 0..cells {
        let Some(from) = cell_pointer(source, cell) else {
            return Ok(E_INVALIDARG);
        };
        let Some(to) = cell_pointer(target, cell) else {
            return Ok(E_INVALIDARG);
        };
        match source.kind {
            ElementKind::Scalar => {
                let mut element = vec![0u8; source.element_size as usize];
                context
                    .memory
                    .read_bytes(from, &mut element)
                    .map_err(fault)?;
                context.memory.write_bytes(to, &element).map_err(fault)?;
            }
            ElementKind::Bstr => {
                let text = context.memory.read_u64(from).map_err(fault)?;
                let duplicate = match duplicate_bstr(context, text)? {
                    Ok(duplicate) => duplicate,
                    Err(error) => return Ok(error),
                };
                context.memory.write_u64(to, duplicate).map_err(fault)?;
            }
            ElementKind::Variant => {
                let mut bytes = [0u8; 24];
                context.memory.read_bytes(from, &mut bytes).map_err(fault)?;
                // The target cell is zeroed, so this never clears guest data.
                let result = super::copy_variant_bytes_impl(context, to, &mut bytes, false)?;
                if result != S_OK {
                    return Ok(result);
                }
            }
        }
    }
    Ok(S_OK)
}

fn clone_descriptor(
    context: &mut ServiceContext<'_>,
    source: &SafeArrayRecord,
) -> Outcome<Hr<u64>> {
    let Some(base) = allocate(
        context.state,
        context.memory,
        source.vt,
        &source.bounds,
        Layout {
            element_size: source.element_size,
            kind: source.kind,
            features: source.features,
        },
        true,
    )?
    else {
        return Ok(Err(E_OUTOFMEMORY));
    };
    let Some(target) = load(context.state, base) else {
        return Ok(Err(E_OUTOFMEMORY));
    };
    let cells = element_cells(&source.bounds).unwrap_or(0);
    // Preserve the reason a copy was refused: a foreign cell is E_INVALIDARG,
    // not the allocation failure the partial descriptor release would suggest.
    let status = copy_cells(context, source, &target, cells)?;
    if status != S_OK {
        let _ = destroy_owned(context, base)?;
        return Ok(Err(status));
    }
    Ok(Ok(base))
}

/// Deep copy an owned descriptor for `VariantCopy` and `SafeArrayCopy`.
pub(crate) fn clone_owned(context: &mut ServiceContext<'_>, source: u64) -> Outcome<Hr<u64>> {
    match load(context.state, source) {
        Some(record) => clone_descriptor(context, &record),
        None => Ok(Err(E_INVALIDARG)),
    }
}

/// Destroy an owned descriptor and all of its storage.
/// Release a redimension staging buffer that will not be published.
///
/// The staging record never enters the registry, so both its copied cells and
/// its buffer are released here; a fault while clearing a cell is ignored so
/// the caller's original error survives.
fn abandon_staging(
    context: &mut ServiceContext<'_>,
    staging: &SafeArrayRecord,
    heap: u64,
    data: u64,
) {
    let cells = element_cells(&staging.bounds).unwrap_or(0);
    let _ = release_cells(context, staging, 0, cells);
    context.memory.release_heap_allocation(heap, data);
}

/// Copy the cell at `block`/`offset` from a redimension source into staging.
///
/// `E_INVALIDARG` means the pair could not be addressed, a guest error means a
/// `VT_VARIANT` cell was refused, and a fault aborts the whole operation.
fn copy_preserved_cell(
    context: &mut ServiceContext<'_>,
    record: &SafeArrayRecord,
    staging: &SafeArrayRecord,
    block: u64,
    offset: u64,
    old_elements: u32,
    elements: u32,
) -> Outcome<i32> {
    let Some(from) = block
        .checked_mul(u64::from(old_elements))
        .and_then(|cell| cell.checked_add(offset))
        .and_then(|cell| cell_pointer(record, cell))
    else {
        return Ok(E_INVALIDARG);
    };
    let Some(to) = block
        .checked_mul(u64::from(elements))
        .and_then(|cell| cell.checked_add(offset))
        .and_then(|cell| cell_pointer(staging, cell))
    else {
        return Ok(E_INVALIDARG);
    };
    match record.kind {
        ElementKind::Scalar => {
            let mut element = vec![0u8; record.element_size as usize];
            context
                .memory
                .read_bytes(from, &mut element)
                .map_err(fault)?;
            context.memory.write_bytes(to, &element).map_err(fault)?;
        }
        ElementKind::Bstr => {
            let text = context.memory.read_u64(from).map_err(fault)?;
            let duplicate = match duplicate_bstr(context, text)? {
                Ok(duplicate) => duplicate,
                Err(status) => return Ok(status),
            };
            context.memory.write_u64(to, duplicate).map_err(fault)?;
        }
        ElementKind::Variant => {
            let mut bytes = [0u8; 24];
            context.memory.read_bytes(from, &mut bytes).map_err(fault)?;
            let status = super::copy_variant_bytes_impl(context, to, &mut bytes, false)?;
            if status != S_OK {
                return Ok(status);
            }
        }
    }
    Ok(S_OK)
}

pub(crate) fn destroy_owned(context: &mut ServiceContext<'_>, descriptor: u64) -> Outcome<i32> {
    let Some(record) = take(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    if record.locks > 0 {
        store(context.state, descriptor, record);
        return Ok(DISP_E_ARRAYISLOCKED);
    }
    let Some(heap) = heap(context.state, context.memory) else {
        // A record only exists while its heap does; put it back rather than
        // dropping it should that ever stop holding.
        store(context.state, descriptor, record);
        return Ok(E_OUTOFMEMORY);
    };
    let cells = element_cells(&record.bounds).unwrap_or(0);
    // Release the descriptor and its buffer even when a cell cannot be
    // cleared: the record is already out of the registry, so leaving either
    // allocation behind would leak it for the rest of the run.
    let released = release_cells(context, &record, 0, cells);
    if record.data != 0 {
        context.memory.release_heap_allocation(heap, record.data);
    }
    let _ = context.memory.release_heap_allocation(heap, descriptor);
    released
}

/// Destroy only element storage, leaving a live, empty descriptor.
fn destroy_data_owned(context: &mut ServiceContext<'_>, descriptor: u64) -> Outcome<i32> {
    let Some(mut record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    if record.locks > 0 {
        return Ok(DISP_E_ARRAYISLOCKED);
    }
    if record.data == 0 {
        return Ok(E_UNEXPECTED);
    }
    let cells = element_cells(&record.bounds).unwrap_or(0);
    let status = release_cells(context, &record, 0, cells)?;
    let Some(heap) = heap(context.state, context.memory) else {
        return Ok(E_OUTOFMEMORY);
    };
    context.memory.release_heap_allocation(heap, record.data);
    record.data = 0;
    context
        .memory
        .write_u64(descriptor + 16, 0)
        .map_err(fault)?;
    store(context.state, descriptor, record);
    Ok(status)
}

fn create_with_bounds(
    context: &mut ServiceContext<'_>,
    vt: u32,
    bounds: &[(u32, i32)],
) -> Outcome<u64> {
    let vt = (vt & 0xffff) as u16;
    let Some((size, kind, features)) = element_layout(vt) else {
        return Ok(0);
    };
    if bounds.iter().any(|(elements, _)| *elements == 0) {
        // The public documentation does not define a zero-element safe array;
        // Xenora refuses it rather than inventing whether data is allocated.
        return Ok(0);
    }
    Ok(allocate(
        context.state,
        context.memory,
        vt,
        bounds,
        Layout {
            element_size: size,
            kind,
            features,
        },
        true,
    )?
    .unwrap_or(0))
}

/// `SafeArrayCreate` answers a null descriptor for every refused form.
pub(crate) fn safe_array_create(
    context: &mut ServiceContext<'_>,
    vt: u32,
    c_dims: u32,
    bounds: u64,
) -> Outcome<u64> {
    if bounds == 0 || c_dims == 0 || c_dims as usize > MAX_DIMS {
        return Ok(0);
    }
    let dims = read_bounds(context.memory, bounds, c_dims as usize)?;
    create_with_bounds(context, vt, &dims)
}

/// `SafeArrayCreateEx` differs only for `VT_RECORD`, which Xenora refuses, so
/// the extra record-information pointer is never dereferenced.
pub(crate) fn safe_array_create_ex(
    context: &mut ServiceContext<'_>,
    vt: u32,
    c_dims: u32,
    bounds: u64,
    _extra: u64,
) -> Outcome<u64> {
    safe_array_create(context, vt, c_dims, bounds)
}

/// `SafeArrayCreateVector` allocates the documented one-dimensional vector.
pub(crate) fn safe_array_create_vector(
    context: &mut ServiceContext<'_>,
    vt: u32,
    lower: i32,
    elements: u32,
) -> Outcome<u64> {
    create_with_bounds(context, vt, &[(elements, lower)])
}

/// `SafeArrayCreateVectorEx` shares the `SafeArrayCreateEx` record boundary.
pub(crate) fn safe_array_create_vector_ex(
    context: &mut ServiceContext<'_>,
    vt: u32,
    lower: i32,
    elements: u32,
    _extra: u64,
) -> Outcome<u64> {
    safe_array_create_vector(context, vt, lower, elements)
}

/// `SafeArrayAllocDescriptor` creates a descriptor without element storage.
pub(crate) fn safe_array_alloc_descriptor(
    context: &mut ServiceContext<'_>,
    c_dims: u32,
    out: OutPtr<8>,
) -> Outcome<i32> {
    if out.0 == 0 {
        return Ok(E_POINTER);
    }
    if c_dims == 0 || c_dims as usize > MAX_DIMS {
        return Ok(E_INVALIDARG);
    }
    let bounds = vec![(0, 0); c_dims as usize];
    let Some(base) = allocate(
        context.state,
        context.memory,
        0,
        &bounds,
        Layout {
            element_size: 0,
            kind: ElementKind::Scalar,
            features: 0,
        },
        false,
    )?
    else {
        return Ok(E_OUTOFMEMORY);
    };
    context.memory.write_u64(out.0, base).map_err(fault)?;
    Ok(S_OK)
}

/// `SafeArrayAllocDescriptorEx` also records the element type and its flags.
pub(crate) fn safe_array_alloc_descriptor_ex(
    context: &mut ServiceContext<'_>,
    vt: u32,
    c_dims: u32,
    out: OutPtr<8>,
) -> Outcome<i32> {
    if out.0 == 0 {
        return Ok(E_POINTER);
    }
    let vt = (vt & 0xffff) as u16;
    let Some((size, kind, features)) = element_layout(vt) else {
        return Ok(E_INVALIDARG);
    };
    if c_dims == 0 || c_dims as usize > MAX_DIMS {
        return Ok(E_INVALIDARG);
    }
    let bounds = vec![(0, 0); c_dims as usize];
    let Some(base) = allocate(
        context.state,
        context.memory,
        vt,
        &bounds,
        Layout {
            element_size: size,
            kind,
            features,
        },
        false,
    )?
    else {
        return Ok(E_OUTOFMEMORY);
    };
    context.memory.write_u64(out.0, base).map_err(fault)?;
    Ok(S_OK)
}

/// `SafeArrayAllocData` allocates storage for the bounds currently written in
/// the guest descriptor, so the documented `AllocDescriptor`/`AllocData` pair
/// works with a guest that fills `rgsabound` and `cbElements` itself.
/// Allocate storage for a descriptor the caller filled by hand.
///
/// This is the only entry point that treats guest descriptor memory as
/// authoritative: its contract is to allocate storage for the descriptor
/// exactly as written, so `cbElements`, `fFeatures` and `rgsabound` are
/// re-read here and adopted by the record. Every other entry point trusts the
/// registry record.
pub(crate) fn safe_array_alloc_data(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
) -> Outcome<i32> {
    let Some(mut record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    if record.data != 0 {
        return Ok(E_UNEXPECTED);
    }
    let dims = record.bounds.len();
    let bounds = read_bounds(context.memory, descriptor + DESCRIPTOR_HEADER, dims)?;
    let element_size = context.memory.read_u32(descriptor + 4).map_err(fault)?;
    let features = context.memory.read_u16(descriptor + 2).map_err(fault)?;
    if element_size == 0 || bounds.iter().any(|(elements, _)| *elements == 0) {
        return Ok(E_INVALIDARG);
    }
    let kind = if features & FADF_BSTR != 0 {
        ElementKind::Bstr
    } else if features & FADF_VARIANT != 0 {
        ElementKind::Variant
    } else {
        ElementKind::Scalar
    };
    let Some(bytes) = element_bytes(&bounds, element_size) else {
        return Ok(E_OUTOFMEMORY);
    };
    let Some(heap) = heap(context.state, context.memory) else {
        return Ok(E_OUTOFMEMORY);
    };
    let allocation = bytes.max(1);
    let Ok(data) = context
        .memory
        .map_heap_allocation(heap, allocation as usize)
    else {
        return Ok(E_OUTOFMEMORY);
    };
    if let Err(error) = context
        .memory
        .write_bytes(data, &vec![0u8; allocation as usize])
    {
        context.memory.release_heap_allocation(heap, data);
        return Err(fault(error));
    }
    record.bounds = bounds;
    record.element_size = element_size;
    record.kind = kind;
    record.data = data;
    write_descriptor(context.memory, descriptor, &record)?;
    store(context.state, descriptor, record);
    Ok(S_OK)
}

/// `SafeArrayDestroy` releases the descriptor, its data and every owned cell.
pub(crate) fn safe_array_destroy(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
) -> Outcome<i32> {
    if descriptor == 0 {
        return Ok(S_OK);
    }
    destroy_owned(context, descriptor)
}

/// `SafeArrayDestroyData` releases element storage but keeps the descriptor.
pub(crate) fn safe_array_destroy_data(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
) -> Outcome<i32> {
    if descriptor == 0 {
        return Ok(E_INVALIDARG);
    }
    destroy_data_owned(context, descriptor)
}

/// `SafeArrayDestroyDescriptor` releases only the descriptor. Element storage
/// the caller never freed stays allocated, exactly as the documented split
/// between the two destruction calls requires.
pub(crate) fn safe_array_destroy_descriptor(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
) -> Outcome<i32> {
    if descriptor == 0 {
        return Ok(E_INVALIDARG);
    }
    let Some(record) = take(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    if record.locks > 0 {
        store(context.state, descriptor, record);
        return Ok(DISP_E_ARRAYISLOCKED);
    }
    let Some(heap) = heap(context.state, context.memory) else {
        return Ok(E_OUTOFMEMORY);
    };
    let _ = context.memory.release_heap_allocation(heap, descriptor);
    Ok(S_OK)
}

fn change_lock(context: &mut ServiceContext<'_>, descriptor: u64, lock: bool) -> Outcome<i32> {
    let Some(mut record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    if record.data == 0 {
        return Ok(E_UNEXPECTED);
    }
    let locks = if lock {
        match record.locks.checked_add(1) {
            Some(locks) => locks,
            None => return Ok(E_UNEXPECTED),
        }
    } else {
        match record.locks.checked_sub(1) {
            Some(locks) => locks,
            None => return Ok(E_UNEXPECTED),
        }
    };
    record.locks = locks;
    context
        .memory
        .write_u32(descriptor + 8, locks)
        .map_err(fault)?;
    store(context.state, descriptor, record);
    Ok(S_OK)
}

/// `SafeArrayLock` increments both the host count and the guest `cLocks` field.
pub(crate) fn safe_array_lock(context: &mut ServiceContext<'_>, descriptor: u64) -> Outcome<i32> {
    change_lock(context, descriptor, true)
}

/// `SafeArrayUnlock` refuses to decrement a zero lock count.
pub(crate) fn safe_array_unlock(context: &mut ServiceContext<'_>, descriptor: u64) -> Outcome<i32> {
    change_lock(context, descriptor, false)
}

/// `SafeArrayAccessData` locks the array and answers its data pointer.
pub(crate) fn safe_array_access_data(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    out: OutPtr<8>,
) -> Outcome<i32> {
    if out.0 == 0 {
        return Ok(E_POINTER);
    }
    let status = change_lock(context, descriptor, true)?;
    if status != S_OK {
        return Ok(status);
    }
    let Some(record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    context
        .memory
        .write_u64(out.0, record.data)
        .map_err(fault)?;
    Ok(S_OK)
}

/// `SafeArrayUnaccessData` releases one access lock.
pub(crate) fn safe_array_unaccess_data(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
) -> Outcome<i32> {
    change_lock(context, descriptor, false)
}

/// `SafeArrayGetDim` answers the dimension count, or zero for a foreign pointer.
pub(crate) fn safe_array_get_dim(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
) -> Outcome<u32> {
    Ok(load(context.state, descriptor).map_or(0, |record| record.bounds.len() as u32))
}

/// `SafeArrayGetElemsize` answers `cbElements`, or zero for a foreign pointer.
pub(crate) fn safe_array_get_elemsize(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
) -> Outcome<u32> {
    Ok(load(context.state, descriptor).map_or(0, |record| record.element_size))
}

/// `SafeArrayGetVartype` needs `FADF_HAVEVARTYPE` and refuses otherwise.
pub(crate) fn safe_array_get_vartype(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    out: OutPtr<2>,
) -> Outcome<i32> {
    if out.0 == 0 {
        return Ok(E_POINTER);
    }
    let Some(record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    if record.features & FADF_HAVEVARTYPE == 0 {
        return Ok(DISP_E_BADVARTYPE);
    }
    context.memory.write_u16(out.0, record.vt).map_err(fault)?;
    Ok(S_OK)
}

/// `nDim` is one-based, so `1` names `rgsabound[0]`, the left-most dimension.
fn bound(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    dim: u32,
    out: OutPtr<4>,
    upper: bool,
) -> Outcome<i32> {
    if out.0 == 0 {
        return Ok(E_POINTER);
    }
    let Some(record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    if dim == 0 || dim as usize > record.bounds.len() {
        return Ok(DISP_E_BADINDEX);
    }
    let (elements, lower) = record.bounds[dim as usize - 1];
    let value = if upper {
        let Some(limit) = i64::from(lower).checked_add(i64::from(elements) - 1) else {
            return Ok(DISP_E_BADINDEX);
        };
        limit as i32
    } else {
        lower
    };
    context
        .memory
        .write_u32(out.0, value as u32)
        .map_err(fault)?;
    Ok(S_OK)
}

/// `SafeArrayGetLBound` answers the lower bound of a one-based dimension.
pub(crate) fn safe_array_get_lbound(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    dim: u32,
    out: OutPtr<4>,
) -> Outcome<i32> {
    bound(context, descriptor, dim, out, false)
}

/// `SafeArrayGetUBound` answers `lLbound + cElements - 1`.
pub(crate) fn safe_array_get_ubound(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    dim: u32,
    out: OutPtr<4>,
) -> Outcome<i32> {
    bound(context, descriptor, dim, out, true)
}

/// `SafeArrayPtrOfIndex` answers the element address after a bounds check.
pub(crate) fn safe_array_ptr_of_index(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    indices: u64,
    out: OutPtr<8>,
) -> Outcome<i32> {
    if out.0 == 0 {
        return Ok(E_POINTER);
    }
    let Some(record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    let address = match cell_address(context.memory, &record, indices)? {
        Ok(address) => address,
        Err(error) => return Ok(error),
    };
    context.memory.write_u64(out.0, address).map_err(fault)?;
    Ok(S_OK)
}

/// `SafeArrayGetElement` deep-copies one cell into the caller's buffer.
pub(crate) fn safe_array_get_element(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    indices: u64,
    value: u64,
) -> Outcome<i32> {
    if value == 0 {
        return Ok(E_POINTER);
    }
    let Some(record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    let address = match cell_address(context.memory, &record, indices)? {
        Ok(address) => address,
        Err(error) => return Ok(error),
    };
    match record.kind {
        ElementKind::Scalar => {
            let mut element = vec![0u8; record.element_size as usize];
            context
                .memory
                .read_bytes(address, &mut element)
                .map_err(fault)?;
            context.memory.write_bytes(value, &element).map_err(fault)?;
        }
        ElementKind::Bstr => {
            let text = context.memory.read_u64(address).map_err(fault)?;
            let duplicate = match duplicate_bstr(context, text)? {
                Ok(duplicate) => duplicate,
                Err(error) => return Ok(error),
            };
            context.memory.write_u64(value, duplicate).map_err(fault)?;
        }
        ElementKind::Variant => {
            let mut bytes = [0u8; 24];
            context
                .memory
                .read_bytes(address, &mut bytes)
                .map_err(fault)?;
            // `pv` is documented as an uninitialized out parameter.
            let status = super::copy_variant_bytes_impl(context, value, &mut bytes, false)?;
            if status != S_OK {
                return Ok(status);
            }
        }
    }
    Ok(S_OK)
}

/// `SafeArrayPutElement` deep-copies the caller's value into one cell.
pub(crate) fn safe_array_put_element(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    indices: u64,
    value: u64,
) -> Outcome<i32> {
    if value == 0 {
        return Ok(E_POINTER);
    }
    let Some(record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    let address = match cell_address(context.memory, &record, indices)? {
        Ok(address) => address,
        Err(error) => return Ok(error),
    };
    match record.kind {
        ElementKind::Scalar => {
            let mut element = vec![0u8; record.element_size as usize];
            context
                .memory
                .read_bytes(value, &mut element)
                .map_err(fault)?;
            context
                .memory
                .write_bytes(address, &element)
                .map_err(fault)?;
        }
        ElementKind::Bstr => {
            // For a BSTR array `pv` is the BSTR value itself: the documented
            // pointer types carry no extra level of indirection.
            let text = value;
            let duplicate = match duplicate_bstr(context, text)? {
                Ok(duplicate) => duplicate,
                Err(error) => return Ok(error),
            };
            let old = context.memory.read_u64(address).map_err(fault)?;
            if old != 0 && old != duplicate {
                free_bstr(context.state, context.memory, old)?;
            }
            context
                .memory
                .write_u64(address, duplicate)
                .map_err(fault)?;
        }
        ElementKind::Variant => {
            let mut bytes = [0u8; 24];
            context
                .memory
                .read_bytes(value, &mut bytes)
                .map_err(fault)?;
            // `pv` is a complete VARIANT for a VARIANT array; the destination
            // cell is released before the copy is stored.
            let status = super::copy_variant_bytes_impl(context, address, &mut bytes, true)?;
            if status != S_OK {
                return Ok(status);
            }
        }
    }
    Ok(S_OK)
}

/// `SafeArrayCopy` answers an independent deep copy.
pub(crate) fn safe_array_copy(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    out: OutPtr<8>,
) -> Outcome<i32> {
    if out.0 == 0 {
        return Ok(E_POINTER);
    }
    let Some(record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    let copy = match clone_descriptor(context, &record)? {
        Ok(copy) => copy,
        Err(status) => return Ok(status),
    };
    context.memory.write_u64(out.0, copy).map_err(fault)?;
    Ok(S_OK)
}

/// `SafeArrayCopyData` overwrites a same-sized target with a deep copy.
pub(crate) fn safe_array_copy_data(
    context: &mut ServiceContext<'_>,
    source: u64,
    target: u64,
) -> Outcome<i32> {
    let Some(from) = load(context.state, source) else {
        return Ok(E_INVALIDARG);
    };
    let Some(to) = load(context.state, target) else {
        return Ok(E_INVALIDARG);
    };
    if from.data == 0 || to.data == 0 {
        return Ok(E_UNEXPECTED);
    }
    let compatible = from.kind == to.kind
        && from.element_size == to.element_size
        && from.bounds.len() == to.bounds.len()
        && from
            .bounds
            .iter()
            .zip(to.bounds.iter())
            .all(|(left, right)| left.0 == right.0);
    if !compatible {
        return Ok(E_INVALIDARG);
    }
    let cells = element_cells(&from.bounds).unwrap_or(0);
    // Stage the copy so a refused element leaves the target untouched.
    let Some(scratch) = allocate(
        context.state,
        context.memory,
        to.vt,
        &to.bounds,
        Layout {
            element_size: to.element_size,
            kind: to.kind,
            features: to.features,
        },
        true,
    )?
    else {
        return Ok(E_OUTOFMEMORY);
    };
    let Some(staging) = load(context.state, scratch) else {
        return Ok(E_OUTOFMEMORY);
    };
    let copied = copy_cells(context, &from, &staging, cells)?;
    if copied != S_OK {
        let _ = destroy_owned(context, scratch)?;
        return Ok(copied);
    }
    // Adopt the staging storage into the live target descriptor and release the
    // storage the target used to own.
    let Some(heap) = heap(context.state, context.memory) else {
        return Ok(E_OUTOFMEMORY);
    };
    let Some(staging) = take(context.state, scratch) else {
        return Ok(E_INVALIDARG);
    };
    let mut adopted = staging;
    adopted.locks = to.locks;
    if let Err(error) = write_descriptor(context.memory, target, &adopted) {
        // The staging record left the registry above, so its storage is
        // unreachable unless this path releases it.
        context.memory.release_heap_allocation(heap, adopted.data);
        let _ = context.memory.release_heap_allocation(heap, scratch);
        return Err(error);
    }
    store(context.state, target, adopted);
    let replaced = release_cells(context, &to, 0, cells)?;
    context.memory.release_heap_allocation(heap, to.data);
    let _ = context.memory.release_heap_allocation(heap, scratch);
    Ok(replaced)
}

/// `SafeArrayRedim` resizes the right-most (least significant) dimension.
pub(crate) fn safe_array_redim(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    new_bound: u64,
) -> Outcome<i32> {
    if new_bound == 0 {
        return Ok(E_INVALIDARG);
    }
    let elements = context.memory.read_u32(new_bound).map_err(fault)?;
    let lower = context.memory.read_u32(new_bound + 4).map_err(fault)? as i32;
    let Some(record) = load(context.state, descriptor) else {
        return Ok(E_INVALIDARG);
    };
    if record.locks > 0 {
        return Ok(DISP_E_ARRAYISLOCKED);
    }
    if record.data == 0 {
        return Ok(E_UNEXPECTED);
    }
    let dims = record.bounds.len();
    let (old_elements, old_lower) = record.bounds[dims - 1];
    if elements == old_elements && lower == old_lower {
        return Ok(S_OK);
    }
    let mut bounds = record.bounds.clone();
    bounds[dims - 1] = (elements, lower);
    let Some(bytes) = element_bytes(&bounds, record.element_size) else {
        return Ok(E_OUTOFMEMORY);
    };
    let Some(heap) = heap(context.state, context.memory) else {
        return Ok(E_OUTOFMEMORY);
    };
    let allocation = bytes.max(1);
    let Ok(data) = context
        .memory
        .map_heap_allocation(heap, allocation as usize)
    else {
        return Ok(E_OUTOFMEMORY);
    };
    if let Err(error) = context
        .memory
        .write_bytes(data, &vec![0u8; allocation as usize])
    {
        context.memory.release_heap_allocation(heap, data);
        return Err(fault(error));
    }
    let mut staging = record.clone();
    staging.bounds = bounds.clone();
    staging.data = data;
    // Preserve the cells that exist in both arrays. The right-most dimension is
    // contiguous, so every block keeps a prefix and the truncated tail is
    // released with the old storage.
    let blocks = if dims == 1 {
        1
    } else {
        element_cells(&bounds[..dims - 1]).unwrap_or(0)
    };
    let preserved = u64::from(old_elements.min(elements));
    for block in 0..blocks {
        for offset in 0..preserved {
            let outcome = copy_preserved_cell(
                context,
                &record,
                &staging,
                block,
                offset,
                old_elements,
                elements,
            );
            if outcome != Ok(S_OK) {
                abandon_staging(context, &staging, heap, data);
                return outcome;
            }
        }
    }
    // Release the old storage only after every preserved cell was duplicated.
    let old_cells = element_cells(&record.bounds).unwrap_or(0);
    let status = release_cells(context, &record, 0, old_cells)?;
    context.memory.release_heap_allocation(heap, record.data);
    let mut published = staging;
    published.locks = record.locks;
    // Publish the record first: a fault while writing guest memory must not
    // leave the registry pointing at storage that was already released.
    store(context.state, descriptor, published.clone());
    write_descriptor(context.memory, descriptor, &published)?;
    Ok(status)
}
