# OLE Automation safe arrays

`oleaut32.dll` now owns the `SAFEARRAY` family, and `VariantClear`,
`VariantCopy` and `VariantCopyInd` handle array variants. Descriptors and
element storage live on the same private OLE Automation heap as `BSTR`
payloads, and every pointer Xenora hands out is recorded in that heap's
ownership table.

This is a synthetic-guest ABI surface: no commercial title, Windows host or
Xbox console was used to derive or check it. Independent acceptance is
pending.

## Descriptor layout

A guest compiled against `<oleauto.h>` and `<oaidl.h>` reads the descriptor
directly, so the Win64 layout is part of the contract. Xenora writes
`24 + 8 * cDims` bytes:

| Offset | Field | Type |
| --- | --- | --- |
| `0x00` | `cDims` | `u16` |
| `0x02` | `fFeatures` | `u16` |
| `0x04` | `cbElements` | `u32` |
| `0x08` | `cLocks` | `u32` |
| `0x0C` | pointer alignment | four bytes, always zero |
| `0x10` | `pvData` | `u64` |
| `0x18` | `rgsabound[0..cDims]` | `SAFEARRAYBOUND` records |

Each `SAFEARRAYBOUND` is eight bytes: `cElements` (`u32`) at `+0x00` and
`lLbound` (`i32`) at `+0x04`.

`fFeatures` always carries `FADF_HAVEVARTYPE` (`0x0080`), plus `FADF_BSTR`
(`0x0100`) for a `VT_BSTR` array or `FADF_VARIANT` (`0x0800`) for a
`VT_VARIANT` array. `cbElements` is the element width: 1, 2, 4 or 8 bytes for
the supported scalar types, 8 for `VT_BSTR` and 24 for `VT_VARIANT`.
`FADF_FIXEDSIZE` is not set by creation, because a created array can be
redimensioned.

## Dimension order

Microsoft documents two orders that have to be combined exactly:

- `rgsabound[0]` is the **left-most** dimension and `rgsabound[cDims - 1]` the
  right-most. The published `[2][5]` example stores two elements in
  `rgsabound[0]` and five in `rgsabound[1]`.
- `SafeArrayGetElement` and `SafeArrayPtrOfIndex` take `rgIndices[0]` as the
  **right-most** dimension and `rgIndices[cDims - 1]` as the left-most.
- `SafeArrayRedim` changes the right-most (least significant) bound.

The right-most dimension is therefore contiguous in `pvData` and
`rgIndices[0]` has stride one:

```text
stride[0] = 1
stride[k] = stride[k - 1] * rgsabound[cDims - k].cElements
offset    = sum over k of (rgIndices[k] - lower(k)) * stride[k]
lower(k)  = rgsabound[cDims - 1 - k].lLbound
```

A `[2][5]` array stores row `i`, column `j` at element `i * 5 + j`, and a guest
passes `{j, i}` as `rgIndices`. `SafeArrayGetLBound` and `SafeArrayGetUBound`
take a one-based `nDim`, so `nDim == 1` names `rgsabound[0]`.

This ordering is implemented from the quoted reference pages. Xenora has no
Windows observation confirming that the running `oleaut32.dll` agrees with its
own documentation, and the guest witness is written from the same published
rule, so the two are not independent evidence about Windows behaviour.

## Supported element types

| `VARTYPE` | `cbElements` | Ownership |
| --- | --- | --- |
| `VT_I1`, `VT_UI1` | 1 | value |
| `VT_I2`, `VT_UI2`, `VT_BOOL` | 2 | value |
| `VT_I4`, `VT_UI4`, `VT_INT`, `VT_UINT`, `VT_ERROR`, `VT_R4` | 4 | value |
| `VT_R8`, `VT_CY`, `VT_DATE`, `VT_I8`, `VT_UI8` | 8 | value |
| `VT_BSTR` | 8 | deep: stored values are duplicated |
| `VT_VARIANT` | 24 | deep: stored variants are copied and cleared |

`VT_RECORD`, `VT_UNKNOWN`, `VT_DISPATCH`, `VT_DECIMAL`, `VT_EMPTY` and
`VT_NULL` elements are refused. Interface-valued arrays would need a reference
count Xenora cannot prove for a foreign object, and a record array would need
the caller's `IRecordInfo`.

`SafeArrayPutElement` on a `VT_BSTR` array takes the `BSTR` value itself as
`pv`, duplicates it, and releases the cell's previous string.
`SafeArrayGetElement` writes a freshly allocated `BSTR` through `pv`. On a
`VT_VARIANT` array `pv` is a complete `VARIANT`: both directions deep-copy, and
the replaced cell is cleared first.

## Bounds, limits and refusals

| Limit | Value |
| --- | --- |
| Live descriptors | 4096 |
| Dimensions | 16 |
| Element storage per array | 16 MiB |

Creation returns a null descriptor for a zero or greater-than-16 dimension
count, a zero element count in any dimension, an unsupported element type, an
element-storage size above 16 MiB, a null bounds vector or an allocation
failure. `SafeArrayAllocData` reports those as `E_INVALIDARG` or
`E_OUTOFMEMORY`.

The registry record is authoritative for every entry point except
`SafeArrayAllocData`. That call is the documented way to give storage to a
descriptor the caller filled by hand, so it re-reads `cbElements`, `fFeatures`
and `rgsabound` from guest memory and adopts them. A guest that edits those
fields after creation without calling it changes guest memory only: the record,
and therefore every later access, keeps the values Xenora created the array
with.

The public documentation does not define a zero-element safe array, so Xenora
refuses to create one rather than inventing whether storage is allocated. A
`SafeArrayRedim` down to zero elements is accepted and leaves a valid, empty
descriptor.

Locks are honoured where Microsoft documents them:
`SafeArrayDestroy`, `SafeArrayDestroyData`, `SafeArrayDestroyDescriptor` and
`SafeArrayRedim` answer `DISP_E_ARRAYISLOCKED` while `cLocks` is nonzero.
Element access, copying and locking itself work on a locked array. `cLocks` is
mirrored into guest memory on every change, and `SafeArrayUnlock` on a zero
count is `E_UNEXPECTED`.

## Redimensioning

`SafeArrayRedim` allocates new element storage, copies the cells that exist in
both arrays, releases every cell of the old buffer and publishes the new
`pvData`. Because the right-most dimension is contiguous, each block keeps a
prefix; a shrink releases the truncated `BSTR` or `VARIANT` cells. The new
`pvData` differs from the old one, so a guest must re-read `psa->pvData` after
a successful redimension. The copy stage is atomic: if an element cannot be
duplicated, the operation aborts and the original array is unchanged. Releasing
the old storage happens after the new one is published, so a foreign `BSTR` in
a truncated tail is reported as `E_INVALIDARG` once the resize has already taken
effect, and the caller must still re-read `pvData`.

## Variant integration

`VariantClear` on `VT_ARRAY | <type>` destroys the owned array and propagates
`DISP_E_ARRAYISLOCKED`. `VariantCopy` clones the array deeply, and
`VariantCopyInd` dereferences `VT_BYREF | VT_ARRAY` once — the by-reference
payload points at the `SAFEARRAY` pointer — then copies the array by value.

An array descriptor Xenora did not create returns `DISP_E_BADVARTYPE` from the
variant calls instead of being interpreted or released. The same applies to
every `SafeArray*` entry point, which answers `E_INVALIDARG`. Destroying a
`VT_BSTR` array never traps on a foreign cell: a string the guest overwrote with
a pointer Xenora does not own is reported as `E_INVALIDARG` and left untouched,
and the descriptor and its buffer are still released. A foreign string inside a
`VT_VARIANT` cell is a hard fault instead, exactly as `VariantClear` outside an
array already behaves.

## Verification

- `crates/loader/tests/runtime_safearray.rs` — six registry-level tests:
  scalar creation, bounds and element access; deep `BSTR` and `VARIANT`
  ownership and copies; locks, lifetime, redimension and error codes;
  descriptor/data round trip; creation limits; and a cleared variant that never
  keeps a released descriptor.
- `fixtures/pe/oleauto-safearray/` — an original freestanding PE32+ x86-64
  witness that declares the structures itself, reads the descriptor fields
  directly and runs 118 numbered checks. It is built with native ARM64
  Clang/LLD and rebuilt byte-identically by `build.sh --check`.
- `crates/loader/tests/guest_oleaut32_safearray.rs` runs that image once on
  the x86-64 interpreter (at scheduler quantum 64) and twice on the ARM64
  dynamic binary translator, at scheduler quanta 1 and 64.

Local Apple Silicon results only. No Windows comparison, no Xbox execution and
no commercial-title compatibility is claimed.

## Public references

- [SAFEARRAY structure](https://learn.microsoft.com/en-us/windows/win32/api/oaidl/ns-oaidl-safearray)
- [SAFEARRAYBOUND structure](https://learn.microsoft.com/en-us/windows/win32/api/oaidl/ns-oaidl-safearraybound)
- [SafeArrayCreate](https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraycreate)
- [SafeArrayRedim](https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearrayredim)
- [SafeArrayGetElement](https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraygetelement)
- [SafeArrayPtrOfIndex](https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearrayptrofindex)
- [SAFEARRAY dimension storage order](https://learn.microsoft.com/en-ca/previous-versions/windows/embedded/ms893344(v=msdn.10))
