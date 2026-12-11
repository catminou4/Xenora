# SAFEARRAY and VT_ARRAY ownership witness

One original freestanding C++20 program for Win64 x86-64 that drives the
`oleaut32.dll` safe-array surface through declarations written from the public
Microsoft documentation, not from the Rust implementation. It declares
`SAFEARRAY`, `SAFEARRAYBOUND` and `VARIANT` itself and reads the descriptor
fields directly, so the guest-visible memory layout is part of what it proves:

- `SAFEARRAY` is `24 + 8 * cDims` bytes;
- `cDims` at `0x00`, `fFeatures` at `0x02`, `cbElements` at `0x04`, `cLocks` at
  `0x08`, four bytes of pointer alignment, `pvData` at `0x10`, `rgsabound` at
  `0x18`;
- `SAFEARRAYBOUND` is eight bytes: `cElements` at `+0x00`, `lLbound` at `+0x04`;
- `VARIANT` is 24 bytes with `vt` at `0x00` and the payload union at `0x08`.

Build it from the repository root with native ARM64 clang and lld (or
`rust-lld`):

```sh
sh fixtures/pe/oleauto-safearray/build.sh            # refresh the committed image
sh fixtures/pe/oleauto-safearray/build.sh --check    # rebuild and compare bytes
cargo test --locked -p xenora-loader --test guest_oleaut32_safearray
```

The builder verifies both host tools with `file`, `lipo` and `otool` and refuses
to run on a non-ARM64 host. The emitted `oleauto-safearray.exe` is a guest
input: it has no linked CRT or SDK and never executes on the host. `--check`
rebuilds into a scratch directory and compares the bytes with the committed
image, so the checked-in file is reproducible.

The loader test creates fresh runtime state for each run, registers the
standard services, resolves every imported `oleaut32.dll` symbol, and then runs
the same image three ways: the ARM64 dynamic binary translator at scheduler
quanta 1 and 64, and the x86-64 interpreter. A non-zero guest exit status is
the number of the check that failed.

## What the witness checks

1. **Two-dimensional layout and index order.** A `VT_I4` array with
   `rgsabound[0] = {3, -2}` (left-most) and `rgsabound[1] = {3, 10}`
   (right-most). Every cell is written and read through
   `SafeArrayPutElement`/`SafeArrayGetElement` using
   `rgIndices = {right, left}`, then verified again through
   `SafeArrayAccessData` with the documented linear cell
   `(left - lower_left) * 3 + (right - lower_right)`. The checks also cover
   `SafeArrayGetDim`, `SafeArrayGetElemsize`, `SafeArrayGetVartype`,
   `SafeArrayGetLBound`/`SafeArrayGetUBound` (one-based, `DISP_E_BADINDEX` for
   dimension 0 and `cDims + 1`), `SafeArrayPtrOfIndex` including out-of-range
   indices, and the `cLocks` mirror in guest memory.
2. **Creation refusals.** Zero and seventeen dimensions, a null bound vector,
   `VT_RECORD`, `VT_UNKNOWN`, a zero element count, a 32-bit element count that
   overflows the address space, and sixteen dimensions beyond the 16 MiB limit
   all return a null descriptor.
3. **Owned strings.** A `VT_BSTR` vector built with `SafeArrayCreateVector`:
   storing duplicates the caller's `BSTR`, reading returns a distinct
   allocation with equal contents, `SafeArrayPutElement` releases the cell it
   replaces, `SafeArrayRedim` grows and shrinks while preserving the surviving
   cells, `SafeArrayCopy` produces an independent deep copy, and
   `SafeArrayCopyData` copies into a same-sized target. The array is then
   wrapped in a `VARIANT` with `vt = VT_ARRAY | VT_BSTR` and `parray` at
   `VARIANT + 0x08`; `VariantCopy` deep-copies it, and `VariantClear` releases
   each descriptor exactly once. Mismatched `SafeArrayCopyData` sizes return
   `E_INVALIDARG`.
4. **VARIANT elements.** A `VT_VARIANT` vector storing `VT_I4`, `VT_R8` (as an
   exact IEEE-754 bit pattern) and `VT_BSTR` payloads, read back through
   `SafeArrayGetElement` and released by `VariantClear`.

`E_INVALIDARG` (`0x80070057`), `E_POINTER` (`0x80004003`), `E_UNEXPECTED`
(`0x8000ffff`), `DISP_E_BADINDEX` (`0x8002000b`) and `DISP_E_ARRAYISLOCKED`
(`0x8002000d`) are checked exactly. `SafeArrayDestroy` and `SafeArrayRedim`
answer `DISP_E_ARRAYISLOCKED` while the array is locked.

## Dimension order

Microsoft documents `rgsabound[0]` as the left-most dimension and
`rgsabound[cDims - 1]` as the right-most, while `SafeArrayGetElement` and
`SafeArrayPtrOfIndex` take `rgIndices[0]` as the right-most dimension and
`rgIndices[cDims - 1]` as the left-most. The witness therefore passes
`{right, left}` and expects the right-most dimension to be contiguous. This is
the documented ordering; no Windows comparison of the running `oleaut32.dll`
was performed.

## Evidence class

Local synthetic evidence only. The guest runs against Xenora's service
implementation on the x86-64 interpreter and the ARM64 dynamic binary
translator of one Apple Silicon host. There is no Windows comparison, no Xbox
execution and no independent acceptance.

## References

- [SAFEARRAY structure](https://learn.microsoft.com/en-us/windows/win32/api/oaidl/ns-oaidl-safearray)
- [SAFEARRAYBOUND structure](https://learn.microsoft.com/en-us/windows/win32/api/oaidl/ns-oaidl-safearraybound)
- [SafeArrayCreate](https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraycreate)
- [SafeArrayCreateVector](https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraycreatevector)
- [SafeArrayRedim](https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearrayredim)
- [SafeArrayGetElement](https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraygetelement)
- [SafeArrayPtrOfIndex](https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearrayptrofindex)
