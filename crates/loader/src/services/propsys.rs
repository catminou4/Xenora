// SPDX-License-Identifier: GPL-3.0-or-later

//! A bounded `propsys.dll` surface: `PROPERTYKEY` text, the `PROPVARIANT`
//! helpers of `propvarutil.h`, the `[MS-PROPSTORE]` serialized property
//! storage and the in-memory property store.
//!
//! Public references:
//! - <https://learn.microsoft.com/en-us/windows/win32/api/propsys/nf-propsys-pscreatememorypropertystore>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/propsys/nn-propsys-ipropertystore>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/propvarutil/>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/propidl/ns-propidl-propvariant>
//! - <https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-propstore/>
//!
//! # Layers
//!
//! - [`value`]: a host-side model of a `PROPVARIANT`, its coercions, its
//!   ordering and `PROPERTYKEY` text. No guest memory is touched.
//! - [`serialization`]: the `[MS-PROPSTORE]` encoder and decoder over bytes.
//! - [`guest`]: reading and writing `PROPVARIANT` and `VARIANT` structures in
//!   guest memory, including task-allocator and `BSTR` ownership.
//! - [`store`]: the property store COM objects and their hidden vtable
//!   methods.
//! - [`api`]: the exported functions.
//!
//! # Evidence scope
//!
//! Every behavior here is derived from the public pages above and from
//! Xenora's own tests, whose expected values are worked out by hand from the
//! specification. Nothing has been compared with a Windows installation or
//! with Xbox hardware. Where the public pages are silent (error codes for
//! refused conversions, the layout of the opaque `SERIALIZEDPROPSTORAGE`
//! buffer, rounding, text forms of booleans) the choice is Xenora's own and
//! `docs/runtime/propsys.md` lists it.
//!
//! Forms the public documentation defines but this runtime does not model
//! (by-reference and array `PROPVARIANT`s, interface-valued types, streams,
//! storages, the `VT_BLOB` to `IStream` conversion, `PSGetNameFromPropertyKey`
//! and the property schema) stop the guest with the same marker
//! `PropVariantClear` already uses, instead of returning a guessed value.

mod api;
mod guest;
mod serialization;
mod store;
mod value;

pub(crate) use api::{
    init_prop_variant_from_int32_vector, init_prop_variant_from_string_as_vector,
    prop_variant_change_type, prop_variant_clear, prop_variant_compare_ex, prop_variant_copy,
    prop_variant_to_boolean, prop_variant_to_double, prop_variant_to_int32, prop_variant_to_int64,
    prop_variant_to_string_alloc, prop_variant_to_uint32, prop_variant_to_variant,
    ps_create_memory_property_store, ps_get_property_from_property_storage,
    ps_property_key_from_string, ps_string_from_property_key, sh_str_dup_w,
    variant_to_prop_variant,
};
pub(crate) use store::{PropSys, register_object_methods};

use crate::cpu::ExitReason;
use crate::memory::MemoryError;

type Outcome<T> = Result<T, ExitReason>;
/// A guest-visible failure that is not a memory fault.
type Hr<T> = Result<T, i32>;

/// The marker `PropVariantClear` uses for a form this runtime does not model.
const NOT_MODELLED: ExitReason = ExitReason::IllegalInstruction(0xFE);

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

const S_OK: i32 = 0;
const S_FALSE: i32 = 1;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000eu32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER)`.
const E_NOT_SUFFICIENT_BUFFER: i32 = 0x8007_007au32 as i32;
const STG_E_ACCESSDENIED: i32 = 0x8003_0005u32 as i32;
const STG_E_INVALIDHEADER: i32 = 0x8003_00fbu32 as i32;
