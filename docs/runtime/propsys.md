# Guest property store and PROPVARIANT helpers (`propsys.dll`)

`propsys.dll` is the Windows library that models "properties": typed values
such as a title, a size or a date, each named by a **property key**
(`PROPERTYKEY`, a GUID plus a number). Xenora now exports a bounded part of it:

- the text form of a property key;
- the in-memory property store, with its four COM interfaces;
- a serialized property storage buffer;
- the `PROPVARIANT` helpers declared in `propvarutil.h`, and the `VARIANT`
  bridge between `PROPVARIANT` and OLE Automation.

A `PROPVARIANT` is the 24-byte tagged value used by property APIs. It extends
the OLE Automation `VARIANT` with types such as `VT_LPWSTR`, `VT_BLOB`,
`VT_CLSID` and counted vectors (`VT_VECTOR | …`, the `CA*` structures of
`propidl.h`).

This is a synthetic-guest runtime surface. No commercial title, Windows
installation or Xbox console was used to derive or check it, and independent
acceptance is pending. Where the public documentation is silent the choice is
Xenora's own and is listed under [Xenora policy choices](#xenora-policy-choices).

## Exported surface

| Export | DLL (aliases) | Notes |
| --- | --- | --- |
| `PSPropertyKeyFromString`, `PSStringFromPropertyKey` | `propsys.dll` | Strict `{GUID} pid` text; see [Property key text](#property-key-text). |
| `PSCreateMemoryPropertyStore` | `propsys.dll` | Returns `IUnknown`, `IPropertyStore`, `IPropertyStoreCapabilities`, `INamedPropertyStore` or `IPersistSerializedPropStorage`. |
| `PSGetPropertyFromPropertyStorage` | `propsys.dll` | Reads one property out of a serialized buffer without creating a store. |
| `PropVariantCompareEx`, `PropVariantChangeType` | `propsys.dll` | Documented ordering flags and conversion table, with the limits below. |
| `PropVariantToInt32`, `…UInt32`, `…Int64`, `…Double`, `…Boolean`, `…StringAlloc` | `propsys.dll` | Coercions built on `PropVariantChangeType`. |
| `InitPropVariantFromInt32Vector`, `InitPropVariantFromStringAsVector` | `propsys.dll` | Build owned vectors. |
| `VariantToPropVariant`, `PropVariantToVariant` | `propsys.dll` | `BSTR` and one-dimensional `SAFEARRAY` bridge. |
| `PropVariantCopy` | `combase.dll` (alias `ole32.dll`) | New deep copy of owned types. |
| `PropVariantClear` | `combase.dll` (existing; aliases unchanged) | Now also releases `BSTR` and vector payloads. |
| `SHStrDupW` | `shlwapi.dll` | Needed because the SDK's inline `InitPropVariantFromString` calls it. |

`InitPropVariantFromString` is deliberately not exported from `propsys.dll`: it
is an inline function in `propvarutil.h` that calls `SHStrDupW`, so a guest
never imports it. `crates/loader/runtime/services.txt` records the failure
behavior of every entry; `docs/runtime/services.md` is generated from it.

## PROPVARIANT and VARIANT layout and ownership

Both structures are 24 bytes on Win64: a `vt` word at `0x00`, three reserved
words and a 16-byte union at `0x08`. The scalar members share their offsets in
the two structures. A `VT_BLOB` is a `DWORD` byte count at `0x08` and a pointer
at `0x10`. Every counted vector keeps a `ULONG` element count at `0x08` and the
element pointer at `0x10`. `VT_CLSID`, `VT_LPSTR`, `VT_LPWSTR` and `VT_BSTR`
keep a pointer at `0x08`.

Ownership follows the documented rules:

- strings, GUIDs, blobs and vector element arrays come from the COM task
  allocator (`CoTaskMemAlloc`) and are released by `CoTaskMemFree` or
  `PropVariantClear`;
- a `BSTR`, standalone or inside a vector, comes from the OLE Automation
  allocator and is released by `SysFreeString` or `PropVariantClear`.

Values Xenora writes are all-or-nothing: if any allocation fails, everything
allocated so far is released. `PropVariantClear` checks that every `BSTR`,
string and block it is about to free is owned by the matching allocator before
freeing any of them, so a vector with one foreign element frees nothing.

Vector element types are the `CA*` set of `propidl.h`: `VT_I1`, `VT_UI1`,
`VT_I2`, `VT_UI2`, `VT_I4`, `VT_UI4`, `VT_I8`, `VT_UI8`, `VT_R4`, `VT_R8`,
`VT_CY`, `VT_DATE`, `VT_ERROR`, `VT_BOOL`, `VT_FILETIME`, `VT_CLSID`,
`VT_LPSTR`, `VT_LPWSTR` and `VT_BSTR`.

## Property key text

`PSPropertyKeyFromString` accepts exactly a braced GUID, one space and a
decimal property identifier up to `4294967295`: `{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 2`.
Hexadecimal digits may be either case. Anything else (a missing space, a sign,
a trailing character, an identifier above `u32::MAX`, a missing brace) returns
`E_INVALIDARG` and zeroes the key.

`PSStringFromPropertyKey` writes the text with upper-case hexadecimal digits
and a terminator. If the buffer cannot hold the text and its terminator it
returns `HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER)` (`0x8007007A`) and
leaves the buffer unchanged.

`PSGetNameFromPropertyKey` and the property schema (`PSGetPropertyDescription`
and friends) are not implemented: they depend on property-description data
that Xenora does not have.

## The in-memory property store

`PSCreateMemoryPropertyStore` creates one reference-counted object with up to
four guest-visible views, one per interface. The IIDs and method order come from
the public `propsys.h` header.

| Interface | Methods after `IUnknown` |
| --- | --- |
| `IPropertyStore` | `GetCount`, `GetAt`, `GetValue`, `SetValue`, `Commit` |
| `IPropertyStoreCapabilities` | `IsPropertyWritable` |
| `INamedPropertyStore` | `GetNamedValue`, `SetNamedValue`, `GetNameCount`, `GetNameAt` |
| `IPersistSerializedPropStorage` | `SetFlags`, `SetPropertyStorage`, `GetPropertyStorage` |

What the tests establish:

- All views share one reference count, and a successful `QueryInterface` adds a
  reference. `IUnknown` and `IPropertyStore` are the same pointer. When the
  count reaches zero every stored value and every view is destroyed; calling
  through a destroyed view stops the guest instead of touching freed state.
- Values are held on the host. The guest only ever sees copies it owns, so
  overwriting the pointer it passed to `SetValue` changes nothing, and
  `GetValue` hands out a new copy each time.
- `SetValue` is visible to `GetValue`, `GetCount` and `GetAt` at once. Setting
  `VT_EMPTY` removes a property, and removing an absent one returns `S_OK`
  (both documented on the `SetValue` page). `GetValue` for an absent key
  returns `S_OK` with `VT_EMPTY`.
- `GetAt` with an index at or past the count returns `E_INVALIDARG` and zeroes
  the key. Enumeration order is not specified; the tests only require that each
  key appears exactly once.
- An in-memory store has nothing to write, so `Commit` returns `S_OK` unless the
  store is read-only.
- `SetFlags` accepts bits `0x1` (`FPSPS_READONLY`) and `0x2`
  (`FPSPS_TREAT_NEW_VALUES_AS_DIRTY`); other bits return `E_INVALIDARG`.
  While read-only, `SetValue`, `SetNamedValue`, `SetPropertyStorage` and
  `Commit` return `STG_E_ACCESSDENIED`, and `IsPropertyWritable` returns
  `S_FALSE` (`S_OK` otherwise). The public pages list `STG_E_ACCESSDENIED` for
  `SetValue` and `Commit` and `S_OK`/`S_FALSE` for `IsPropertyWritable`; applying
  the same code to `SetNamedValue` and `SetPropertyStorage` is Xenora's choice.
- Named properties (`INamedPropertyStore`) are a separate namespace from keyed
  ones. `GetCount` counts only the keyed properties and `GetNameCount` only the
  named ones. Names compare exactly, so `Alpha` and `alpha` differ.
- Limits: 4096 properties (keyed and named together) and 16 MiB of stored
  payload per store.

## Serialized property storage

`IPersistSerializedPropStorage::GetPropertyStorage` returns a task-allocator
block and its size, and `SetPropertyStorage` replaces the store's contents from
one. Microsoft documents the buffer as opaque, so its exact layout is Xenora's
own: a leading **Store Size** (`u32`, the number of bytes that follow) and then
the `[MS-PROPSTORE]` Serialized Property Storage structures, one per Format ID,
ended by a zero Storage Size. The decoder accepts the same bytes with or without
the leading Store Size.

For example, one `VT_UI4` property of value 7 under the Format ID
`{F29F85E0-4FF9-1068-AB91-08002B27B3D9}` with identifier 2 is 53 bytes. The
bytes were worked out by hand from `[MS-PROPSTORE]` 2.1 to 2.3.2 and
`[MS-OLEPS]` 2.15, and `crates/loader/tests/runtime_propsys.rs` asserts them as
literals against what a guest receives from `GetPropertyStorage`. (The codec's
own unit test asserts the same layout for a single `VT_I4`, without the leading
Store Size.)

| Bytes | Field |
| --- | --- |
| `31 00 00 00` | Store Size 49 |
| `2D 00 00 00` | Storage Size 45 |
| `31 53 50 53` | Version `1SPS` |
| 16 bytes | Format ID |
| `11 00 00 00` | Value Size 17 |
| `02 00 00 00`, `00` | Property identifier 2, reserved byte |
| `13 00 00 00`, `07 00 00 00` | `VT_UI4` with padding, then the value |
| `00 00 00 00` | terminating Value Size |
| `00 00 00 00` | terminating Storage Size |

Strings are UTF-16 with a terminator and padded to a `DWORD`; padding must be
zero. The decoder is strict and never allocates from a size field it has not
checked against the bytes remaining:

| Situation | Result |
| --- | --- |
| null pointer or size 0 | `E_INVALIDARG` |
| truncated, inconsistent, overflowing, duplicated or non-zero-padded buffer | `STG_E_INVALIDHEADER` |
| well-formed buffer holding a type Xenora does not model | `E_NOTIMPL` |
| buffer over 16 MiB, or a vector over 1048576 elements | `E_OUTOFMEMORY` |

A refused buffer leaves the store as it was. The string-name Format ID
`{D5CDD505-2E9C-101B-9397-08002B2CF9AE}` is reserved by `[MS-PROPSTORE]` for
named properties, so a keyed property with that Format ID is refused.

`PSGetPropertyFromPropertyStorage` decodes the same buffers and returns one
property, or `VT_EMPTY` when the key is absent.
`PSCreatePropertyStoreFromPropertySetStorage` is not implemented.

## Conversions and comparison

`PropVariantChangeType` implements the documented table for these target types:
`VT_I2`, `VT_I4`, `VT_I8`, `VT_UI2`, `VT_UI4`, `VT_UI8`, `VT_R8`, `VT_BOOL`,
`VT_LPWSTR`, `VT_BSTR`, `VT_FILETIME`, `VT_DATE` and `VT_CLSID`. Numeric
conversions are range checked. A one-element vector reads as its element, and
`VT_EMPTY` reads as the zero value of the target. Any `flags` other than
`PVCHF_DEFAULT` stops the guest.

`PropVariantCompareEx` orders numbers by exact value across types (so `-1`
compares below `4294967295`), strings, and times truncated to the requested
unit. `VT_EMPTY`, `VT_NULL` and zero-element vectors order first, or last under
`PVCF_TREATEMPTYASGREATERTHAN`. Operands of different kinds convert the second
to the first's type, as the page documents.

## VARIANT bridge

- `VariantToPropVariant` copies scalars unchanged. A `VT_BSTR` stays a
  `VT_BSTR` with a copy of the text; the page states no conversion. A
  one-dimensional `SAFEARRAY` created by Xenora's `oleaut32.dll` becomes the
  matching `VT_VECTOR` (a `SAFEARRAY` of `BSTR` becomes a vector of copied
  `BSTR`s).
- `PropVariantToVariant` turns `VT_LPSTR`, `VT_LPWSTR` and `VT_CLSID` into a
  `VT_BSTR`, `VT_FILETIME` into `VT_DATE`, and a vector into a one-dimensional
  `SAFEARRAY`, using the `SAFEARRAY` implementation described in
  [OLE Automation safe arrays](oleaut32-safearray.md).

A `SAFEARRAY` that Xenora did not create is refused with `E_INVALIDARG` rather
than interpreted.

## Xenora policy choices

The public pages do not state these, so they are Xenora's own and have not been
compared with Windows:

- the `DISP_E_*` code for each refused conversion (`DISP_E_TYPEMISMATCH`,
  `DISP_E_OVERFLOW`, `DISP_E_BADVARTYPE`), and zeroing the result of the
  `PropVariantTo*` helpers on failure;
- rounding of real numbers to integers (nearest, ties to even);
- the text of booleans (`True`, `False`) and of real numbers, and the canonical
  date string `yyyy/mm/dd:hh:mm:ss.fff`;
- string comparison: the default compares runs of digits by value and other
  characters after lower-casing; the `PVCF_USESTRCMP*` flags map to ordinal
  comparison, with simple case folding for the `I` variants. Locale collation
  and `PVCF_DIGITSASNUMBERS` are not reproduced;
- the layout of the serialized buffer, described above, and the exact error code
  for each kind of damage;
- that an out-of-range `GetAt` zeroes the key, and that named properties use
  exact comparison.

## Stops the guest

These forms are valid in the public documentation but not modelled, so the
runtime stops the guest with the same marker `PropVariantClear` already used
instead of returning a guessed value: `VT_ARRAY` and `VT_BYREF` `PROPVARIANT`s,
interface-valued types (`VT_UNKNOWN`, `VT_DISPATCH`, `VT_STREAM`,
`VT_STORAGE`), `VT_VARIANT` vectors, `VT_BLOB` to `IStream` conversion in
`PropVariantToVariant`, an empty vector in `PropVariantToVariant`
(`SafeArrayCreate` refuses zero elements), strings above 1048576 units,
`PropVariantChangeType` flags other than the default, comparison of GUIDs,
blobs and non-empty vectors, and unknown comparison flags or units.

## Verification

- `crates/loader/src/services/propsys/{value,serialization}.rs` — 16 unit
  tests for the codec, conversions and comparison, including the hand-derived
  53-byte buffer, every proper prefix of a valid buffer, and single-byte
  corruption.
- `crates/loader/tests/runtime_propsys.rs` — 15 PE-bound tests: key text,
  interface identity and reference counts, every store method, serialization
  with truncation, bit flips and a 400-round seeded mutation campaign, deep
  copies, `BSTR` and vector clearing, coercions, comparison, change type, the
  vector initializers, `SHStrDupW`, the `VARIANT` bridge, and a seeded
  arbitrary-input run over the `PROPVARIANT` services. To check the tests can
  fail, a planted off-by-one in the buffer-size check and a planted "never
  destroy on last release" were each caught (one-off local checks on a scratch
  copy; they are not part of the suite).
- `fixtures/pe/propsys/` — an original freestanding PE32+ x86-64 witness
  declaring the structures and interface identifiers itself, with every
  expected value written as a literal. `build.sh --check` rebuilds it with the
  native ARM64 Clang and `lld-link` and compares it byte for byte.
- `crates/loader/tests/guest_propsys.rs` runs that image on the x86-64
  interpreter, on the ARM64 dynamic binary translator, and on the scheduled
  translator at quanta 1 and 64. The exit code is the source line of the first
  failed check; a planted bug was reported at its line on all four.

Local Apple Silicon results only. There is no Windows comparison, no Xbox
execution and no commercial-title compatibility, and independent acceptance is
pending.

## Public references

- [PSCreateMemoryPropertyStore](https://learn.microsoft.com/en-us/windows/win32/api/propsys/nf-propsys-pscreatememorypropertystore)
- [IPropertyStore](https://learn.microsoft.com/en-us/windows/win32/api/propsys/nn-propsys-ipropertystore) and [IPropertyStore::SetValue](https://learn.microsoft.com/en-us/windows/win32/api/propsys/nf-propsys-ipropertystore-setvalue)
- [IPropertyStoreCapabilities::IsPropertyWritable](https://learn.microsoft.com/en-us/windows/win32/api/propsys/nf-propsys-ipropertystorecapabilities-ispropertywritable)
- [PROPVARIANT](https://learn.microsoft.com/en-us/windows/win32/api/propidl/ns-propidl-propvariant)
- [propvarutil.h](https://learn.microsoft.com/en-us/windows/win32/api/propvarutil/)
- [`[MS-PROPSTORE]`](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-propstore/) and `[MS-OLEPS]`
- IIDs and method order: the public `propsys.h` header, as shipped in the mingw-w64 headers
