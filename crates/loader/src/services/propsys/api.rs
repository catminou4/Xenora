// SPDX-License-Identifier: GPL-3.0-or-later

//! The exported functions of `propsys.dll`, `PropVariantCopy` and the
//! `PropVariantClear` extension.
//!
//! Error contract. Learn documents `S_OK` and "an error value" for most of
//! these functions without naming codes, so null pointers answer
//! `E_INVALIDARG` (`E_POINTER` for a COM out pointer), refused conversions
//! answer the `DISP_E_*` codes of [`value`], and a malformed serialized buffer
//! answers `STG_E_INVALIDHEADER`. Those codes are Xenora's choice, listed in
//! `docs/runtime/propsys.md`; none has been compared with Windows. A function
//! whose result cannot carry an `HRESULT` (`PropVariantCompareEx`) stops the
//! guest for an input it cannot order, as `PropVariantClear` does for forms it
//! does not model.

use super::guest;
use super::serialization::{self, MAX_BYTES, MAX_VECTOR_ELEMENTS};
use super::store;
use super::value::{
    self, CompareError, PropValue, VT_BOOL, VT_I4, VT_I8, VT_R8, VT_UI4, format_property_key,
    parse_property_key,
};
use super::{
    E_INVALIDARG, E_NOT_SUFFICIENT_BUFFER, E_OUTOFMEMORY, E_POINTER, NOT_MODELLED, Outcome, S_OK,
    fault,
};
use crate::runtime::ServiceContext;
use crate::services::com;

/// `PSPropertyKeyFromString`: parse `{fmtid} pid` into a `PROPERTYKEY`.
pub(crate) fn ps_property_key_from_string(
    context: &mut ServiceContext<'_>,
    text: u64,
    key: u64,
) -> Outcome<i32> {
    if text == 0 || key == 0 {
        return Ok(E_INVALIDARG);
    }
    let units = guest::read_wide(context.memory, text)?;
    let mut raw = [0u8; 20];
    let code = match parse_property_key(&units) {
        Some((fmtid, pid)) => {
            raw[..16].copy_from_slice(&fmtid);
            raw[16..].copy_from_slice(&pid.to_le_bytes());
            S_OK
        }
        // The key is zeroed on failure so a caller that ignores the result
        // does not read stale data.
        None => E_INVALIDARG,
    };
    context.memory.write_bytes(key, &raw).map_err(fault)?;
    Ok(code)
}

/// `PSStringFromPropertyKey`: the canonical `{FMTID} pid` text.
pub(crate) fn ps_string_from_property_key(
    context: &mut ServiceContext<'_>,
    key: u64,
    buffer: u64,
    units: u32,
) -> Outcome<i32> {
    if key == 0 || buffer == 0 {
        return Ok(E_INVALIDARG);
    }
    let mut raw = [0u8; 20];
    context.memory.read_bytes(key, &mut raw).map_err(fault)?;
    let mut fmtid = [0u8; 16];
    fmtid.copy_from_slice(&raw[..16]);
    let pid = u32::from_le_bytes(raw[16..].try_into().expect("4 bytes"));
    let text: Vec<u16> = format_property_key(&fmtid, pid).encode_utf16().collect();
    if (units as usize) < text.len() + 1 {
        return Ok(E_NOT_SUFFICIENT_BUFFER);
    }
    context
        .memory
        .write_bytes(buffer, &guest::wide_bytes(&text))
        .map_err(fault)?;
    Ok(S_OK)
}

/// `PSCreateMemoryPropertyStore`: a new empty in-memory property store.
pub(crate) fn ps_create_memory_property_store(
    context: &mut ServiceContext<'_>,
    iid: u64,
    store_out: u64,
) -> Outcome<i32> {
    if store_out == 0 {
        return Ok(E_POINTER);
    }
    context.memory.write_u64(store_out, 0).map_err(fault)?;
    if iid == 0 {
        return Ok(E_INVALIDARG);
    }
    let mut requested = [0u8; 16];
    context
        .memory
        .read_bytes(iid, &mut requested)
        .map_err(fault)?;
    match store::create_memory_store(context.state, context.memory, &requested)? {
        Ok(pointer) => {
            context
                .memory
                .write_u64(store_out, pointer)
                .map_err(fault)?;
            Ok(S_OK)
        }
        Err(code) => Ok(code),
    }
}

/// `PSGetPropertyFromPropertyStorage`: one property of a serialized buffer.
/// A property the buffer does not hold reads as `VT_EMPTY`, as
/// `IPropertyStore::GetValue` does.
pub(crate) fn ps_get_property_from_property_storage(
    context: &mut ServiceContext<'_>,
    storage: u64,
    size: u32,
    key: u64,
    value_out: u64,
) -> Outcome<i32> {
    if storage == 0 || key == 0 || value_out == 0 || size == 0 {
        return Ok(E_INVALIDARG);
    }
    if size as usize > MAX_BYTES {
        return Ok(E_OUTOFMEMORY);
    }
    let mut raw = [0u8; 20];
    context.memory.read_bytes(key, &mut raw).map_err(fault)?;
    let mut buffer = vec![0u8; size as usize];
    context
        .memory
        .read_bytes(storage, &mut buffer)
        .map_err(fault)?;
    let contents = match serialization::decode(&buffer) {
        Ok(contents) => contents,
        Err(error) => return Ok(store::decode_failure(&error)),
    };
    let found = contents
        .keyed
        .iter()
        .find(|(have, _)| have.fmtid[..] == raw[..16] && have.pid.to_le_bytes() == raw[16..]);
    match found {
        None => guest::write_empty(context.memory, value_out)?,
        Some((_, value)) => {
            if let Err(code) = guest::write_value(context.state, context.memory, value_out, value)?
            {
                guest::write_empty(context.memory, value_out)?;
                return Ok(code);
            }
        }
    }
    Ok(S_OK)
}

/// `PropVariantCopy`: a deep copy. The destination is overwritten without
/// being cleared, so a destination that already owns memory leaks it, as the
/// documented function would.
pub(crate) fn prop_variant_copy(
    context: &mut ServiceContext<'_>,
    destination: u64,
    source: u64,
) -> Outcome<i32> {
    if destination == 0 || source == 0 {
        return Ok(E_INVALIDARG);
    }
    let result = match guest::read_value(context.memory, source)? {
        Ok(value) => guest::write_value(context.state, context.memory, destination, &value)?,
        Err(code) => Err(code),
    };
    match result {
        Ok(()) => Ok(S_OK),
        Err(code) => {
            if destination != source {
                guest::write_empty(context.memory, destination)?;
            }
            Ok(code)
        }
    }
}

/// `PropVariantClear`: the COM base implementation, extended for `VT_BSTR` and
/// the vectors this runtime models.
pub(crate) fn prop_variant_clear(context: &mut ServiceContext<'_>, variant: u64) -> Outcome<i32> {
    if variant != 0
        && let Some(code) = guest::clear_owned(context.state, context.memory, variant)?
    {
        return Ok(code);
    }
    com::prop_variant_clear(context, variant)
}

/// `PropVariantCompareEx`: -1, 0 or 1.
pub(crate) fn prop_variant_compare_ex(
    context: &mut ServiceContext<'_>,
    left: u64,
    right: u64,
    unit: u32,
    flags: u32,
) -> Outcome<i32> {
    let Ok(left) = guest::read_value(context.memory, left)? else {
        return Err(NOT_MODELLED);
    };
    let Ok(right) = guest::read_value(context.memory, right)? else {
        return Err(NOT_MODELLED);
    };
    match value::compare(&left, &right, unit, flags) {
        Ok(order) => Ok(order),
        Err(CompareError::Unsupported) => Err(NOT_MODELLED),
    }
}

/// `PropVariantChangeType`: convert `source` to `vt`. Only
/// `PVCHF_DEFAULT` is modelled; another flag stops the guest.
pub(crate) fn prop_variant_change_type(
    context: &mut ServiceContext<'_>,
    destination: u64,
    source: u64,
    flags: u32,
    vt: u32,
) -> Outcome<i32> {
    if destination == 0 || source == 0 {
        return Ok(E_INVALIDARG);
    }
    if flags != 0 {
        return Err(NOT_MODELLED);
    }
    let target = (vt & 0xffff) as u16;
    let converted = match guest::read_value(context.memory, source)? {
        Ok(value) => value::change_type(&value, target),
        Err(code) => Err(code),
    };
    match converted {
        Ok(converted) => {
            if destination == source {
                // An in-place conversion releases what the source owned.
                let cleared = prop_variant_clear(context, source)?;
                if cleared != S_OK {
                    return Ok(cleared);
                }
            }
            match guest::write_value(context.state, context.memory, destination, &converted)? {
                Ok(()) => Ok(S_OK),
                Err(code) => {
                    guest::write_empty(context.memory, destination)?;
                    Ok(code)
                }
            }
        }
        Err(code) => {
            if destination != source {
                guest::write_empty(context.memory, destination)?;
            }
            Ok(code)
        }
    }
}

/// Convert the value at `value` to `target` and store the scalar at `out`.
/// The output is zeroed when the conversion fails.
fn convert_to_scalar(
    context: &mut ServiceContext<'_>,
    value: u64,
    out: u64,
    target: u16,
    width: usize,
) -> Outcome<i32> {
    if value == 0 || out == 0 {
        return Ok(E_INVALIDARG);
    }
    let converted = match guest::read_value(context.memory, value)? {
        Ok(value) => value::change_type(&value, target),
        Err(code) => Err(code),
    };
    let mut raw = [0u8; 8];
    let code = match converted {
        Ok(PropValue::I4(v)) => {
            raw[..4].copy_from_slice(&v.to_le_bytes());
            S_OK
        }
        Ok(PropValue::Ui4(v)) => {
            raw[..4].copy_from_slice(&v.to_le_bytes());
            S_OK
        }
        Ok(PropValue::I8(v)) => {
            raw.copy_from_slice(&v.to_le_bytes());
            S_OK
        }
        Ok(PropValue::R8(v)) => {
            raw.copy_from_slice(&v.to_bits().to_le_bytes());
            S_OK
        }
        // `BOOL` is a four-byte `TRUE` (1) or `FALSE` (0).
        Ok(PropValue::Bool(v)) => {
            raw[..4].copy_from_slice(&u32::from(v != 0).to_le_bytes());
            S_OK
        }
        Ok(_) => E_INVALIDARG,
        Err(code) => code,
    };
    context
        .memory
        .write_bytes(out, &raw[..width])
        .map_err(fault)?;
    Ok(code)
}

/// `PropVariantToInt32`.
pub(crate) fn prop_variant_to_int32(
    context: &mut ServiceContext<'_>,
    value: u64,
    out: u64,
) -> Outcome<i32> {
    convert_to_scalar(context, value, out, VT_I4, 4)
}

/// `PropVariantToUInt32`.
pub(crate) fn prop_variant_to_uint32(
    context: &mut ServiceContext<'_>,
    value: u64,
    out: u64,
) -> Outcome<i32> {
    convert_to_scalar(context, value, out, VT_UI4, 4)
}

/// `PropVariantToInt64`.
pub(crate) fn prop_variant_to_int64(
    context: &mut ServiceContext<'_>,
    value: u64,
    out: u64,
) -> Outcome<i32> {
    convert_to_scalar(context, value, out, VT_I8, 8)
}

/// `PropVariantToDouble`.
pub(crate) fn prop_variant_to_double(
    context: &mut ServiceContext<'_>,
    value: u64,
    out: u64,
) -> Outcome<i32> {
    convert_to_scalar(context, value, out, VT_R8, 8)
}

/// `PropVariantToBoolean`.
pub(crate) fn prop_variant_to_boolean(
    context: &mut ServiceContext<'_>,
    value: u64,
    out: u64,
) -> Outcome<i32> {
    convert_to_scalar(context, value, out, VT_BOOL, 4)
}

/// `PropVariantToStringAlloc`: the text of a value in a task-allocated buffer
/// the caller frees with `CoTaskMemFree`.
pub(crate) fn prop_variant_to_string_alloc(
    context: &mut ServiceContext<'_>,
    value: u64,
    out: u64,
) -> Outcome<i32> {
    if value == 0 || out == 0 {
        return Ok(E_INVALIDARG);
    }
    context.memory.write_u64(out, 0).map_err(fault)?;
    let text = match guest::read_value(context.memory, value)? {
        Ok(value) => value::to_string_units(&value),
        Err(code) => Err(code),
    };
    let units = match text {
        Ok(units) => units,
        Err(code) => return Ok(code),
    };
    let Some(pointer) =
        guest::alloc_task_block(context.state, context.memory, &guest::wide_bytes(&units))?
    else {
        return Ok(E_OUTOFMEMORY);
    };
    context.memory.write_u64(out, pointer).map_err(fault)?;
    Ok(S_OK)
}

/// `SHStrDupW`: a copy of a string in a task-allocated buffer. The SDK's
/// inline `InitPropVariantFromString` calls it, because `propsys.dll` exports
/// no such function.
pub(crate) fn sh_str_dup_w(
    context: &mut ServiceContext<'_>,
    source: u64,
    copy: u64,
) -> Outcome<i32> {
    if copy == 0 {
        return Ok(E_INVALIDARG);
    }
    context.memory.write_u64(copy, 0).map_err(fault)?;
    if source == 0 {
        return Ok(E_INVALIDARG);
    }
    let units = guest::read_wide(context.memory, source)?;
    let Some(pointer) =
        guest::alloc_task_block(context.state, context.memory, &guest::wide_bytes(&units))?
    else {
        return Ok(E_OUTOFMEMORY);
    };
    context.memory.write_u64(copy, pointer).map_err(fault)?;
    Ok(S_OK)
}

/// `InitPropVariantFromInt32Vector`: a `VT_VECTOR | VT_I4` copy of an array.
pub(crate) fn init_prop_variant_from_int32_vector(
    context: &mut ServiceContext<'_>,
    values: u64,
    count: u32,
    out: u64,
) -> Outcome<i32> {
    if out == 0 || (count != 0 && values == 0) || count as usize > MAX_VECTOR_ELEMENTS {
        return Ok(E_INVALIDARG);
    }
    let mut raw = vec![0u8; count as usize * 4];
    if !raw.is_empty() {
        context.memory.read_bytes(values, &mut raw).map_err(fault)?;
    }
    let items = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| PropValue::I4(i32::from_le_bytes(*word)))
        .collect();
    let vector = PropValue::Vector {
        element: VT_I4,
        items,
    };
    match guest::write_value(context.state, context.memory, out, &vector)? {
        Ok(()) => Ok(S_OK),
        Err(code) => {
            guest::write_empty(context.memory, out)?;
            Ok(code)
        }
    }
}

/// `InitPropVariantFromStringAsVector`: split a semicolon list into a
/// `VT_VECTOR | VT_LPWSTR`, or `VT_EMPTY` for a null or empty list.
pub(crate) fn init_prop_variant_from_string_as_vector(
    context: &mut ServiceContext<'_>,
    text: u64,
    out: u64,
) -> Outcome<i32> {
    if out == 0 {
        return Ok(E_INVALIDARG);
    }
    let units = if text == 0 {
        Vec::new()
    } else {
        guest::read_wide(context.memory, text)?
    };
    match guest::write_value(
        context.state,
        context.memory,
        out,
        &value::string_as_vector(&units),
    )? {
        Ok(()) => Ok(S_OK),
        Err(code) => {
            guest::write_empty(context.memory, out)?;
            Ok(code)
        }
    }
}

/// `VariantToPropVariant`: copy a `VARIANT` into a `PROPVARIANT`.
pub(crate) fn variant_to_prop_variant(
    context: &mut ServiceContext<'_>,
    variant: u64,
    out: u64,
) -> Outcome<i32> {
    if variant == 0 || out == 0 {
        return Ok(E_INVALIDARG);
    }
    let converted = match guest::read_variant(context.state, context.memory, variant)? {
        Ok(value) => guest::write_value(context.state, context.memory, out, &value)?,
        Err(code) => Err(code),
    };
    match converted {
        Ok(()) => Ok(S_OK),
        Err(code) => {
            guest::write_empty(context.memory, out)?;
            Ok(code)
        }
    }
}

/// `PropVariantToVariant`: convert a `PROPVARIANT` to a `VARIANT`.
pub(crate) fn prop_variant_to_variant(
    context: &mut ServiceContext<'_>,
    value: u64,
    out: u64,
) -> Outcome<i32> {
    if value == 0 || out == 0 {
        return Ok(E_INVALIDARG);
    }
    let converted = match guest::read_value(context.memory, value)? {
        Ok(value) => guest::write_variant(context, out, &value)?,
        Err(code) => Err(code),
    };
    match converted {
        Ok(()) => Ok(S_OK),
        Err(code) => {
            guest::write_empty(context.memory, out)?;
            Ok(code)
        }
    }
}
