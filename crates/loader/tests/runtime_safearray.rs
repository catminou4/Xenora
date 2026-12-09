// SPDX-License-Identifier: GPL-3.0-or-later

//! Registry-level checks for the `oleaut32.dll` SAFEARRAY surface.
//!
//! Every expected value comes from the public Microsoft references quoted in
//! `crates/loader/src/services/oleauto/safearray.rs`: the Win64 `SAFEARRAY`
//! layout from `oaidl.h`, the one-based `nDim` of `SafeArrayGetLBound` and
//! `SafeArrayGetUBound`, the documented split between `SafeArrayDestroy`,
//! `SafeArrayDestroyDescriptor` and `SafeArrayDestroyData`, and the ordering
//! rule that makes `rgsabound[0]` the left-most dimension while `rgIndices[0]`
//! is the right-most.
//!
//! The descriptor is read straight out of guest memory here, exactly as a guest
//! compiled with `<oleauto.h>` would read it, so the layout is checked against
//! offsets and not through the service that produced it.

mod support;
use support::{Guest, SCRATCH};

const IMPORTS: &[(&str, &str)] = &[
    ("oleaut32.dll", "SafeArrayCreate"),
    ("oleaut32.dll", "SafeArrayCreateEx"),
    ("oleaut32.dll", "SafeArrayCreateVector"),
    ("oleaut32.dll", "SafeArrayCreateVectorEx"),
    ("oleaut32.dll", "SafeArrayAllocDescriptor"),
    ("oleaut32.dll", "SafeArrayAllocDescriptorEx"),
    ("oleaut32.dll", "SafeArrayAllocData"),
    ("oleaut32.dll", "SafeArrayDestroy"),
    ("oleaut32.dll", "SafeArrayDestroyDescriptor"),
    ("oleaut32.dll", "SafeArrayDestroyData"),
    ("oleaut32.dll", "SafeArrayLock"),
    ("oleaut32.dll", "SafeArrayUnlock"),
    ("oleaut32.dll", "SafeArrayAccessData"),
    ("oleaut32.dll", "SafeArrayUnaccessData"),
    ("oleaut32.dll", "SafeArrayGetDim"),
    ("oleaut32.dll", "SafeArrayGetElemsize"),
    ("oleaut32.dll", "SafeArrayGetVartype"),
    ("oleaut32.dll", "SafeArrayGetLBound"),
    ("oleaut32.dll", "SafeArrayGetUBound"),
    ("oleaut32.dll", "SafeArrayPtrOfIndex"),
    ("oleaut32.dll", "SafeArrayGetElement"),
    ("oleaut32.dll", "SafeArrayPutElement"),
    ("oleaut32.dll", "SafeArrayCopy"),
    ("oleaut32.dll", "SafeArrayCopyData"),
    ("oleaut32.dll", "SafeArrayRedim"),
    ("oleaut32.dll", "SysAllocString"),
    ("oleaut32.dll", "SysFreeString"),
    ("oleaut32.dll", "SysStringLen"),
    ("oleaut32.dll", "VariantInit"),
    ("oleaut32.dll", "VariantClear"),
    ("oleaut32.dll", "VariantCopy"),
    ("oleaut32.dll", "VariantCopyInd"),
];

const S_OK: u64 = 0;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_POINTER: u64 = 0x8000_4003;
const E_UNEXPECTED: u64 = 0x8000_ffff;
const DISP_E_BADVARTYPE: u64 = 0x8002_0008;
const DISP_E_BADINDEX: u64 = 0x8002_000b;
const DISP_E_ARRAYISLOCKED: u64 = 0x8002_000d;

const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R8: u16 = 5;
const VT_BSTR: u16 = 8;
const VT_VARIANT: u16 = 12;
const VT_ARRAY: u16 = 0x2000;
const FADF_HAVEVARTYPE: u16 = 0x0080;
const FADF_BSTR: u16 = 0x0100;
const FADF_VARIANT: u16 = 0x0800;

const BOUNDS: u64 = SCRATCH;
const INDICES: u64 = SCRATCH + 0x40;
const VALUE: u64 = SCRATCH + 0x60;
const NEW_BOUND: u64 = SCRATCH + 0x80;
const VARIANT_A: u64 = SCRATCH + 0xa0;
const VARIANT_B: u64 = SCRATCH + 0xc0;
const VARIANT_C: u64 = SCRATCH + 0xe0;
const OUT: u64 = SCRATCH + 0x100;
const OUT2: u64 = SCRATCH + 0x108;
const TEXT: u64 = SCRATCH + 0x200;
const TEXT2: u64 = SCRATCH + 0x300;
const TEXT3: u64 = SCRATCH + 0x400;

fn wide(g: &mut Guest, address: u64, text: &str) {
    for (index, unit) in text.encode_utf16().chain([0]).enumerate() {
        g.memory
            .write_u16(address + 2 * index as u64, unit)
            .unwrap();
    }
}

/// Write `rgsabound` exactly as `oaidl.h` lays it out: `cElements`, then
/// `lLbound`, in the caller's dimension order.
fn write_bounds(g: &mut Guest, address: u64, bounds: &[(u32, i32)]) {
    for (index, (elements, lower)) in bounds.iter().enumerate() {
        let at = address + 8 * index as u64;
        g.memory.write_u32(at, *elements).unwrap();
        g.memory.write_u32(at + 4, *lower as u32).unwrap();
    }
}

fn write_indices(g: &mut Guest, values: &[i32]) {
    for (index, value) in values.iter().enumerate() {
        g.memory
            .write_u32(INDICES + 4 * index as u64, *value as u32)
            .unwrap();
    }
}

fn write_variant_i4(g: &mut Guest, address: u64, value: i32) {
    g.memory.write_bytes(address, &[0; 24]).unwrap();
    g.memory.write_u16(address, VT_I4).unwrap();
    g.memory.write_u32(address + 8, value as u32).unwrap();
}

fn write_variant_r8(g: &mut Guest, address: u64, value: f64) {
    g.memory.write_bytes(address, &[0; 24]).unwrap();
    g.memory.write_u16(address, VT_R8).unwrap();
    g.memory.write_u64(address + 8, value.to_bits()).unwrap();
}

fn write_variant_bstr(g: &mut Guest, address: u64, text: u64) {
    g.memory.write_bytes(address, &[0; 24]).unwrap();
    g.memory.write_u16(address, VT_BSTR).unwrap();
    g.memory.write_u64(address + 8, text).unwrap();
}

fn write_variant_array(g: &mut Guest, address: u64, vt: u16, array: u64) {
    g.memory.write_bytes(address, &[0; 24]).unwrap();
    g.memory.write_u16(address, VT_ARRAY | vt).unwrap();
    g.memory.write_u64(address + 8, array).unwrap();
}

/// Read the guest `SAFEARRAY` header the way a compiled guest would.
fn header(g: &Guest, array: u64) -> (u16, u16, u32, u32, u64) {
    (
        g.u16_at(array),
        g.u16_at(array + 2),
        g.u32_at(array + 4),
        g.u32_at(array + 8),
        g.u64_at(array + 16),
    )
}

fn bound_at(g: &Guest, array: u64, dimension: u64) -> (u32, i32) {
    let at = array + 0x18 + 8 * dimension;
    (g.u32_at(at), g.u32_at(at + 4) as i32)
}

#[test]
fn safearray_scalar_creation_bounds_and_element_access() {
    let mut g = Guest::new(IMPORTS, &[]);

    // rgsabound[0] is the left-most dimension: three elements from -2.
    // rgsabound[1] is the right-most dimension: three elements from 10.
    write_bounds(&mut g, BOUNDS, &[(3, -2), (3, 10)]);
    let array = g.call("SafeArrayCreate", &[u64::from(VT_I4), 2, BOUNDS]);
    assert_ne!(array, 0);

    let (dims, features, element_size, locks, data) = header(&g, array);
    assert_eq!(dims, 2);
    assert_eq!(features, FADF_HAVEVARTYPE);
    assert_eq!(element_size, 4);
    assert_eq!(locks, 0);
    assert_ne!(data, 0);
    assert_eq!(bound_at(&g, array, 0), (3, -2));
    assert_eq!(bound_at(&g, array, 1), (3, 10));

    assert_eq!(g.call("SafeArrayGetDim", &[array]), 2);
    assert_eq!(g.call("SafeArrayGetElemsize", &[array]), 4);
    assert_eq!(g.call("SafeArrayGetVartype", &[array, OUT]), S_OK);
    assert_eq!(g.u16_at(OUT), VT_I4);

    // nDim is one-based and names rgsabound[nDim - 1].
    assert_eq!(g.call("SafeArrayGetLBound", &[array, 1, OUT]), S_OK);
    assert_eq!(g.u32_at(OUT) as i32, -2);
    assert_eq!(g.call("SafeArrayGetLBound", &[array, 2, OUT]), S_OK);
    assert_eq!(g.u32_at(OUT) as i32, 10);
    assert_eq!(g.call("SafeArrayGetUBound", &[array, 1, OUT]), S_OK);
    assert_eq!(g.u32_at(OUT) as i32, 0);
    assert_eq!(g.call("SafeArrayGetUBound", &[array, 2, OUT]), S_OK);
    assert_eq!(g.u32_at(OUT) as i32, 12);
    assert_eq!(
        g.call("SafeArrayGetLBound", &[array, 0, OUT]),
        DISP_E_BADINDEX
    );
    assert_eq!(
        g.call("SafeArrayGetLBound", &[array, 3, OUT]),
        DISP_E_BADINDEX
    );
    assert_eq!(
        g.call("SafeArrayGetUBound", &[array, 3, OUT]),
        DISP_E_BADINDEX
    );

    // Fresh allocation is zero-filled.
    for cell in 0..9u64 {
        assert_eq!(g.u32_at(data + 4 * cell), 0);
    }

    // rgIndices[0] is the right-most dimension and rgIndices[1] the left-most,
    // so the element at (left = i, right = j) is addressed as {j, i}.
    for left in -2..=0i32 {
        for right in 10..=12i32 {
            write_indices(&mut g, &[right, left]);
            g.memory
                .write_u32(VALUE, (100 * (left + 2) + (right - 10)) as u32)
                .unwrap();
            assert_eq!(
                g.call("SafeArrayPutElement", &[array, INDICES, VALUE]),
                S_OK
            );
        }
    }
    for left in -2..=0i32 {
        for right in 10..=12i32 {
            write_indices(&mut g, &[right, left]);
            g.memory.write_u32(VALUE, 0).unwrap();
            assert_eq!(
                g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
                S_OK
            );
            assert_eq!(g.u32_at(VALUE), (100 * (left + 2) + (right - 10)) as u32);
        }
    }

    // The same rule fixes the byte offset: right = 11, left = -2 is cell 1.
    write_indices(&mut g, &[11, -2]);
    assert_eq!(g.call("SafeArrayPtrOfIndex", &[array, INDICES, OUT]), S_OK);
    assert_eq!(g.u64_at(OUT), data + 4);
    assert_eq!(g.u32_at(g.u64_at(OUT)), 1);
    // right = 11, left = 0 is cell (0 + 2) * 3 + 1 = 7.
    write_indices(&mut g, &[11, 0]);
    assert_eq!(g.call("SafeArrayPtrOfIndex", &[array, INDICES, OUT]), S_OK);
    assert_eq!(g.u64_at(OUT), data + 4 * 7);
    assert_eq!(g.u32_at(g.u64_at(OUT)), 201);

    for outside in [[13, -2], [10, 1], [10, -3]] {
        write_indices(&mut g, &outside);
        assert_eq!(
            g.call("SafeArrayPtrOfIndex", &[array, INDICES, OUT]),
            DISP_E_BADINDEX,
            "{outside:?}"
        );
        assert_eq!(
            g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
            DISP_E_BADINDEX,
            "{outside:?}"
        );
        assert_eq!(
            g.call("SafeArrayPutElement", &[array, INDICES, VALUE]),
            DISP_E_BADINDEX,
            "{outside:?}"
        );
    }

    // Locking is mirrored into the guest descriptor and stacks.
    assert_eq!(g.call("SafeArrayAccessData", &[array, OUT2]), S_OK);
    assert_eq!(g.u64_at(OUT2), data);
    assert_eq!(g.u32_at(array + 8), 1);
    assert_eq!(g.call("SafeArrayUnaccessData", &[array]), S_OK);
    assert_eq!(g.u32_at(array + 8), 0);
    assert_eq!(g.call("SafeArrayLock", &[array]), S_OK);
    assert_eq!(g.u32_at(array + 8), 2);
    assert_eq!(g.call("SafeArrayUnlock", &[array]), S_OK);
    assert_eq!(g.u32_at(array + 8), 1);
    assert_eq!(g.call("SafeArrayUnlock", &[array]), S_OK);
    assert_eq!(g.u32_at(array + 8), 0);
    assert_eq!(g.call("SafeArrayUnlock", &[array]), E_UNEXPECTED);
    assert_eq!(g.call("SafeArrayAccessData", &[array, 0]), E_POINTER);

    // A direct write through pvData is visible to SafeArrayGetElement.
    g.memory.write_u32(data, 0xabcd).unwrap();
    write_indices(&mut g, &[10, -2]);
    g.memory.write_u32(VALUE, 0).unwrap();
    assert_eq!(
        g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
        S_OK
    );
    assert_eq!(g.u32_at(VALUE), 0xabcd);

    // Every documented scalar element width, plus the Ex constructors.
    for (vt, size) in [
        (2u64, 2u64),
        (3, 4),
        (4, 4),
        (5, 8),
        (6, 8),
        (7, 8),
        (10, 4),
        (11, 2),
        (16, 1),
        (17, 1),
        (18, 2),
        (19, 4),
        (20, 8),
        (21, 8),
        (22, 4),
        (23, 4),
    ] {
        let vector = g.call("SafeArrayCreateVector", &[vt, 0, 2]);
        assert_ne!(vector, 0, "VT {vt}");
        assert_eq!(g.call("SafeArrayGetElemsize", &[vector]), size, "VT {vt}");
        assert_eq!(g.call("SafeArrayGetDim", &[vector]), 1);
        assert_eq!(g.call("SafeArrayGetVartype", &[vector, OUT]), S_OK);
        assert_eq!(u64::from(g.u16_at(OUT)), vt);
        assert_eq!(g.call("SafeArrayDestroy", &[vector]), S_OK);

        let extended = g.call("SafeArrayCreateEx", &[vt, 1, BOUNDS, 0]);
        assert_ne!(extended, 0, "VT {vt}");
        assert_eq!(g.call("SafeArrayGetElemsize", &[extended]), size);
        assert_eq!(g.call("SafeArrayDestroy", &[extended]), S_OK);

        let vector_ex = g.call("SafeArrayCreateVectorEx", &[vt, -1i32 as u64, 2, 0]);
        assert_ne!(vector_ex, 0, "VT {vt}");
        assert_eq!(g.call("SafeArrayGetLBound", &[vector_ex, 1, OUT]), S_OK);
        assert_eq!(g.u32_at(OUT) as i32, -1);
        assert_eq!(g.call("SafeArrayDestroy", &[vector_ex]), S_OK);
    }

    assert_eq!(g.call("SafeArrayDestroy", &[array]), S_OK);
    assert_eq!(g.call("SafeArrayGetDim", &[array]), 0);
    assert_eq!(g.call("SafeArrayDestroy", &[array]), E_INVALIDARG);
}

#[test]
fn safearray_strings_variants_and_deep_copies() {
    let mut g = Guest::new(IMPORTS, &[]);

    let array = g.call("SafeArrayCreateVector", &[u64::from(VT_BSTR), 0, 3]);
    assert_ne!(array, 0);
    let (_, features, element_size, _, data) = header(&g, array);
    assert_eq!(features, FADF_HAVEVARTYPE | FADF_BSTR);
    // `cbElements` is the pointer size: it does not include the pointed-to data.
    assert_eq!(element_size, 8);

    wide(&mut g, TEXT, "alpha");
    let alpha = g.call("SysAllocString", &[TEXT]);
    assert_ne!(alpha, 0);
    write_indices(&mut g, &[1]);
    assert_eq!(
        g.call("SafeArrayPutElement", &[array, INDICES, alpha]),
        S_OK
    );
    // PutElement duplicates: the cell holds a different, owned BSTR.
    let stored = g.u64_at(data + 8);
    assert_ne!(stored, 0);
    assert_ne!(stored, alpha);
    assert_eq!(g.call("SysStringLen", &[stored]), 5);

    // GetElement hands back a second duplicate.
    g.memory.write_u64(VALUE, 0).unwrap();
    assert_eq!(
        g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
        S_OK
    );
    let read = g.u64_at(VALUE);
    assert_ne!(read, 0);
    assert_ne!(read, stored);
    assert_ne!(read, alpha);
    assert_eq!(g.call("SysStringLen", &[read]), 5);
    assert_eq!(u64::from(g.u16_at(read)), u64::from('a' as u16));
    g.call("SysFreeString", &[read]);

    // Replacing a cell releases the previous string.
    wide(&mut g, TEXT2, "beta");
    let beta = g.call("SysAllocString", &[TEXT2]);
    assert_eq!(g.call("SafeArrayPutElement", &[array, INDICES, beta]), S_OK);
    let replaced = g.u64_at(data + 8);
    assert_ne!(replaced, stored);
    assert!(
        g.memory.read_u64(stored - 4).is_err(),
        "PutElement releases the replaced BSTR"
    );
    assert_eq!(g.call("SysStringLen", &[replaced]), 4);

    // Growing the contiguous dimension keeps the prefix and zero-fills the tail.
    g.memory.write_u32(NEW_BOUND, 5).unwrap();
    g.memory.write_u32(NEW_BOUND + 4, 0).unwrap();
    assert_eq!(g.call("SafeArrayRedim", &[array, NEW_BOUND]), S_OK);
    assert_eq!(g.call("SafeArrayGetUBound", &[array, 1, OUT]), S_OK);
    assert_eq!(g.u32_at(OUT), 4);
    write_indices(&mut g, &[1]);
    g.memory.write_u64(VALUE, 0).unwrap();
    assert_eq!(
        g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
        S_OK
    );
    assert_eq!(g.call("SysStringLen", &[g.u64_at(VALUE)]), 4);
    assert_eq!(u64::from(g.u16_at(g.u64_at(VALUE))), u64::from('b' as u16));
    g.call("SysFreeString", &[g.u64_at(VALUE)]);
    write_indices(&mut g, &[4]);
    g.memory.write_u64(VALUE, 0xffff_ffff).unwrap();
    assert_eq!(
        g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
        S_OK
    );
    assert_eq!(g.u64_at(VALUE), 0, "grown cells are zero-filled");

    // Shrinking releases the truncated strings.
    wide(&mut g, TEXT3, "gamma");
    let gamma = g.call("SysAllocString", &[TEXT3]);
    write_indices(&mut g, &[4]);
    assert_eq!(
        g.call("SafeArrayPutElement", &[array, INDICES, gamma]),
        S_OK
    );
    // Redim reallocates pvData, so a guest must re-read the descriptor.
    let grown = g.u64_at(array + 16);
    let last = g.u64_at(grown + 8 * 4);
    assert_eq!(g.call("SysStringLen", &[last]), 5);
    g.memory.write_u32(NEW_BOUND, 2).unwrap();
    assert_eq!(g.call("SafeArrayRedim", &[array, NEW_BOUND]), S_OK);
    assert!(
        g.memory.read_u64(last - 4).is_err(),
        "Redim releases the truncated BSTR"
    );
    write_indices(&mut g, &[4]);
    assert_eq!(
        g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
        DISP_E_BADINDEX
    );

    // SafeArrayCopy is a deep copy that survives destroying the source.
    assert_eq!(g.call("SafeArrayCopy", &[array, OUT]), S_OK);
    let copy = g.u64_at(OUT);
    assert_ne!(copy, 0);
    assert_ne!(copy, array);
    assert_eq!(g.call("SafeArrayGetDim", &[copy]), 1);
    write_indices(&mut g, &[1]);
    g.memory.write_u64(VALUE, 0).unwrap();
    assert_eq!(g.call("SafeArrayGetElement", &[copy, INDICES, VALUE]), S_OK);
    let copied = g.u64_at(VALUE);
    assert_ne!(copied, 0);
    assert_ne!(copied, replaced);
    assert_eq!(g.call("SysStringLen", &[copied]), 4);

    // A VARIANT owns the array; VariantCopy clones it and VariantClear releases it.
    write_variant_array(&mut g, VARIANT_A, VT_BSTR, array);
    g.call("VariantInit", &[VARIANT_B]);
    assert_eq!(g.call("VariantCopy", &[VARIANT_B, VARIANT_A]), S_OK);
    let cloned = g.u64_at(VARIANT_B + 8);
    assert_ne!(cloned, 0);
    assert_ne!(cloned, array);
    assert_eq!(g.call("SafeArrayGetDim", &[cloned]), 1);
    // Capture the clone's live cell strings so the release check cannot be
    // satisfied by a recycled guest address.
    let cloned_data = g.u64_at(cloned + 16);
    let cloned_cell = g.u64_at(cloned_data + 8);
    assert_ne!(cloned_cell, 0);
    assert_eq!(g.call("SysStringLen", &[cloned_cell]), 4);
    assert_eq!(g.call("VariantClear", &[VARIANT_B]), S_OK);
    assert_eq!(
        g.call("SafeArrayGetDim", &[cloned]),
        0,
        "VariantClear destroyed the cloned array"
    );
    assert!(
        g.memory.read_u64(cloned_cell - 4).is_err(),
        "the cloned array owned its own element string"
    );
    assert_eq!(
        g.call("SafeArrayGetDim", &[array]),
        1,
        "the source array survived the clone being cleared"
    );

    // VariantCopyInd removes VT_BYREF | VT_ARRAY indirection by value: the
    // by-reference variant points at the SAFEARRAY pointer itself.
    g.memory.write_u64(VALUE, array).unwrap();
    g.memory.write_bytes(VARIANT_C, &[0; 24]).unwrap();
    g.memory
        .write_u16(VARIANT_C, 0x4000 | VT_ARRAY | VT_BSTR)
        .unwrap();
    g.memory.write_u64(VARIANT_C + 8, VALUE).unwrap();
    g.call("VariantInit", &[VARIANT_B]);
    assert_eq!(g.call("VariantCopyInd", &[VARIANT_B, VARIANT_C]), S_OK);
    assert_eq!(g.u16_at(VARIANT_B), VT_ARRAY | VT_BSTR);
    let indirect = g.u64_at(VARIANT_B + 8);
    assert_ne!(indirect, 0);
    assert_ne!(indirect, array);
    assert_eq!(g.call("SafeArrayGetDim", &[indirect]), 1);
    assert_eq!(g.call("VariantClear", &[VARIANT_B]), S_OK);

    // Clearing the owning variant destroys the array and every element string.
    let own_data = g.u64_at(array + 16);
    let own_cell1 = g.u64_at(own_data + 8);
    assert_ne!(own_cell1, 0);
    assert_eq!(g.call("SysStringLen", &[own_cell1]), 4);
    assert_ne!(own_cell1, cloned_cell);
    assert_eq!(g.call("VariantClear", &[VARIANT_A]), S_OK);
    assert_eq!(g.call("SafeArrayGetDim", &[array]), 0);
    assert!(
        g.memory.read_u64(own_cell1 - 4).is_err(),
        "VariantClear released the surviving element BSTR"
    );
    g.call("SysFreeString", &[alpha]);
    g.call("SysFreeString", &[beta]);
    g.call("SysFreeString", &[gamma]);

    // A VARIANT array deep-copies integers, doubles and owned strings.
    let variants = g.call("SafeArrayCreateVector", &[u64::from(VT_VARIANT), 0, 3]);
    assert_ne!(variants, 0);
    let (_, features, element_size, _, _) = header(&g, variants);
    assert_eq!(features, FADF_HAVEVARTYPE | FADF_VARIANT);
    assert_eq!(element_size, 24);

    write_variant_i4(&mut g, VARIANT_A, 42);
    write_variant_r8(&mut g, VARIANT_B, 2.5);
    wide(&mut g, TEXT, "owned");
    let text = g.call("SysAllocString", &[TEXT]);
    write_variant_bstr(&mut g, VARIANT_C, text);

    for (index, variant) in [(0u64, VARIANT_A), (1, VARIANT_B), (2, VARIANT_C)] {
        write_indices(&mut g, &[index as i32]);
        assert_eq!(
            g.call("SafeArrayPutElement", &[variants, INDICES, variant]),
            S_OK
        );
    }
    write_indices(&mut g, &[0]);
    g.memory.write_bytes(VALUE, &[0; 24]).unwrap();
    assert_eq!(
        g.call("SafeArrayGetElement", &[variants, INDICES, VALUE]),
        S_OK
    );
    assert_eq!(g.u16_at(VALUE), VT_I4);
    assert_eq!(g.u32_at(VALUE + 8) as i32, 42);
    write_indices(&mut g, &[1]);
    g.memory.write_bytes(VALUE, &[0; 24]).unwrap();
    assert_eq!(
        g.call("SafeArrayGetElement", &[variants, INDICES, VALUE]),
        S_OK
    );
    assert_eq!(g.u16_at(VALUE), VT_R8);
    assert_eq!(f64::from_bits(g.u64_at(VALUE + 8)), 2.5);
    write_indices(&mut g, &[2]);
    g.memory.write_bytes(VALUE, &[0; 24]).unwrap();
    assert_eq!(
        g.call("SafeArrayGetElement", &[variants, INDICES, VALUE]),
        S_OK
    );
    assert_eq!(g.u16_at(VALUE), VT_BSTR);
    let copied_text = g.u64_at(VALUE + 8);
    assert_ne!(copied_text, 0);
    assert_ne!(copied_text, text);
    assert_eq!(g.call("SysStringLen", &[copied_text]), 5);

    // Wrapping a VT_VARIANT array in a variant and clearing it releases the
    // nested VARIANTs. The array owns a duplicate of the string: the original
    // and the GetElement copy stay caller-owned until SysFreeString.
    let variants_data = g.u64_at(variants + 16);
    let nested_text = g.u64_at(variants_data + 24 * 2 + 8);
    assert_ne!(nested_text, 0);
    assert_ne!(nested_text, text);
    assert_ne!(nested_text, copied_text);
    write_variant_array(&mut g, VARIANT_A, VT_VARIANT, variants);
    assert_eq!(g.call("VariantClear", &[VARIANT_A]), S_OK);
    assert!(
        g.memory.read_u64(nested_text - 4).is_err(),
        "the array released the nested VARIANT string it owned"
    );
    g.call("SysFreeString", &[text]);
    g.call("SysFreeString", &[copied_text]);
    assert!(
        g.memory.read_u64(text - 4).is_err(),
        "the caller-owned original string is released by SysFreeString"
    );
    assert!(
        g.memory.read_u64(copied_text - 4).is_err(),
        "the GetElement copy is released by SysFreeString"
    );

    // SafeArrayCopyData requires a compatible target and replaces its cells.
    let source = g.call("SafeArrayCreateVector", &[u64::from(VT_I4), 0, 2]);
    let target = g.call("SafeArrayCreateVector", &[u64::from(VT_I4), 0, 2]);
    for index in 0..2u64 {
        write_indices(&mut g, &[index as i32]);
        g.memory.write_u32(VALUE, index as u32 + 7).unwrap();
        assert_eq!(
            g.call("SafeArrayPutElement", &[source, INDICES, VALUE]),
            S_OK
        );
    }
    assert_eq!(g.call("SafeArrayCopyData", &[source, target]), S_OK);
    for index in 0..2u64 {
        write_indices(&mut g, &[index as i32]);
        g.memory.write_u32(VALUE, 0).unwrap();
        assert_eq!(
            g.call("SafeArrayGetElement", &[target, INDICES, VALUE]),
            S_OK
        );
        assert_eq!(g.u64_at(VALUE) & 0xffff_ffff, index + 7);
    }
    let shorter = g.call("SafeArrayCreateVector", &[u64::from(VT_I4), 0, 3]);
    assert_eq!(
        g.call("SafeArrayCopyData", &[source, shorter]),
        E_INVALIDARG
    );
    let wider = g.call("SafeArrayCreateVector", &[u64::from(VT_I2), 0, 2]);
    assert_eq!(g.call("SafeArrayCopyData", &[source, wider]), E_INVALIDARG);

    assert_eq!(g.call("SafeArrayDestroy", &[source]), S_OK);
    assert_eq!(g.call("SafeArrayDestroy", &[target]), S_OK);
    assert_eq!(g.call("SafeArrayDestroy", &[shorter]), S_OK);
    assert_eq!(g.call("SafeArrayDestroy", &[wider]), S_OK);
    // A copy refuses with the real reason when a source cell holds a pointer
    // Xenora did not allocate, and leaves the output pointer untouched.
    write_bounds(&mut g, BOUNDS, &[(1, 0)]);
    let corrupt = g.call("SafeArrayCreate", &[u64::from(VT_BSTR), 1, BOUNDS]);
    assert_ne!(corrupt, 0);
    let corrupt_data = g.u64_at(corrupt + 16);
    assert_ne!(corrupt_data, 0);
    g.memory.write_u64(corrupt_data, TEXT + 0x140).unwrap();
    g.memory.write_u64(OUT2, 0xdead_beef).unwrap();
    assert_eq!(g.call("SafeArrayCopy", &[corrupt, OUT2]), E_INVALIDARG);
    assert_eq!(
        g.u64_at(OUT2),
        0xdead_beef,
        "a refused copy leaves the output pointer untouched"
    );
    assert_eq!(g.call("SafeArrayDestroy", &[corrupt]), E_INVALIDARG);
}

#[test]
fn safearray_lifetime_locks_redim_and_error_codes() {
    let mut g = Guest::new(IMPORTS, &[]);

    let array = g.call("SafeArrayCreateVector", &[u64::from(VT_I2), 0, 4]);
    assert_ne!(array, 0);
    assert_eq!(g.call("SafeArrayGetElemsize", &[array]), 2);

    // Every destruction and resize path honours the lock.
    assert_eq!(g.call("SafeArrayLock", &[array]), S_OK);
    assert_eq!(g.u32_at(array + 8), 1);
    assert_eq!(g.call("SafeArrayDestroy", &[array]), DISP_E_ARRAYISLOCKED);
    assert_eq!(
        g.call("SafeArrayDestroyData", &[array]),
        DISP_E_ARRAYISLOCKED
    );
    assert_eq!(
        g.call("SafeArrayDestroyDescriptor", &[array]),
        DISP_E_ARRAYISLOCKED
    );
    g.memory.write_u32(NEW_BOUND, 8).unwrap();
    g.memory.write_u32(NEW_BOUND + 4, 0).unwrap();
    assert_eq!(
        g.call("SafeArrayRedim", &[array, NEW_BOUND]),
        DISP_E_ARRAYISLOCKED
    );
    assert_eq!(g.call("SafeArrayGetDim", &[array]), 1, "the array survived");
    assert_eq!(g.call("SafeArrayUnlock", &[array]), S_OK);
    assert_eq!(g.u32_at(array + 8), 0);
    assert_eq!(g.call("SafeArrayUnlock", &[array]), E_UNEXPECTED);

    // Growing preserves the prefix and zero-fills the new cells.
    for index in 0..4i32 {
        write_indices(&mut g, &[index]);
        g.memory.write_u16(VALUE, (index + 1) as u16).unwrap();
        assert_eq!(
            g.call("SafeArrayPutElement", &[array, INDICES, VALUE]),
            S_OK
        );
    }
    assert_eq!(g.call("SafeArrayRedim", &[array, NEW_BOUND]), S_OK);
    assert_eq!(g.call("SafeArrayGetUBound", &[array, 1, OUT]), S_OK);
    assert_eq!(g.u32_at(OUT), 7);
    for index in 0..8i32 {
        write_indices(&mut g, &[index]);
        g.memory.write_u16(VALUE, 0).unwrap();
        assert_eq!(
            g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
            S_OK
        );
        let expected = if index < 4 { (index + 1) as u16 } else { 0 };
        assert_eq!(g.u16_at(VALUE), expected, "cell {index}");
    }

    // Shrinking keeps the surviving cells and refuses the truncated ones.
    g.memory.write_u32(NEW_BOUND, 2).unwrap();
    g.memory.write_u32(NEW_BOUND + 4, 0).unwrap();
    assert_eq!(g.call("SafeArrayRedim", &[array, NEW_BOUND]), S_OK);
    write_indices(&mut g, &[2]);
    assert_eq!(
        g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
        DISP_E_BADINDEX
    );
    write_indices(&mut g, &[1]);
    g.memory.write_u16(VALUE, 0).unwrap();
    assert_eq!(
        g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
        S_OK
    );
    assert_eq!(g.u16_at(VALUE), 2);
    assert_eq!(g.call("SafeArrayRedim", &[array, 0]), E_INVALIDARG);

    // DestroyData clears pvData and leaves a live descriptor.
    assert_eq!(g.call("SafeArrayDestroyData", &[array]), S_OK);
    assert_eq!(g.u64_at(array + 16), 0);
    assert_eq!(g.call("SafeArrayDestroyData", &[array]), E_UNEXPECTED);
    write_indices(&mut g, &[0]);
    assert_eq!(
        g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
        E_UNEXPECTED
    );
    assert_eq!(g.call("SafeArrayLock", &[array]), E_UNEXPECTED);
    assert_eq!(g.call("SafeArrayDestroyDescriptor", &[array]), S_OK);
    assert_eq!(g.call("SafeArrayDestroyDescriptor", &[array]), E_INVALIDARG);

    // Documented null and foreign-pointer answers.
    assert_eq!(g.call("SafeArrayDestroy", &[0]), S_OK);
    assert_eq!(g.call("SafeArrayDestroy", &[0xdead_0000]), E_INVALIDARG);
    assert_eq!(g.call("SafeArrayDestroyDescriptor", &[0]), E_INVALIDARG);
    assert_eq!(g.call("SafeArrayDestroyData", &[0]), E_INVALIDARG);
    assert_eq!(g.call("SafeArrayDestroyData", &[0xdead_0000]), E_INVALIDARG);
    assert_eq!(g.call("SafeArrayGetDim", &[0xdead_0000]), 0);
    assert_eq!(g.call("SafeArrayGetElemsize", &[0xdead_0000]), 0);
    assert_eq!(
        g.call("SafeArrayGetLBound", &[0xdead_0000, 1, OUT]),
        E_INVALIDARG
    );
    assert_eq!(
        g.call("SafeArrayGetVartype", &[0xdead_0000, OUT]),
        E_INVALIDARG
    );
    assert_eq!(
        g.call("SafeArrayAccessData", &[0xdead_0000, OUT2]),
        E_INVALIDARG
    );
    assert_eq!(g.call("SafeArrayCopy", &[0xdead_0000, OUT]), E_INVALIDARG);
    assert_eq!(
        g.call("SafeArrayRedim", &[0xdead_0000, NEW_BOUND]),
        E_INVALIDARG
    );

    // Null value and output pointers are refused before any access.
    let live = g.call("SafeArrayCreateVector", &[u64::from(VT_I4), 0, 1]);
    write_indices(&mut g, &[0]);
    assert_eq!(
        g.call("SafeArrayGetElement", &[live, INDICES, 0]),
        E_POINTER
    );
    assert_eq!(
        g.call("SafeArrayPutElement", &[live, INDICES, 0]),
        E_POINTER
    );
    assert_eq!(
        g.call("SafeArrayGetElement", &[live, 0, VALUE]),
        E_INVALIDARG
    );
    assert_eq!(
        g.call("SafeArrayPutElement", &[live, 0, VALUE]),
        E_INVALIDARG
    );
    assert_eq!(g.call("SafeArrayGetVartype", &[live, 0]), E_POINTER);
    assert_eq!(g.call("SafeArrayGetLBound", &[live, 1, 0]), E_POINTER);
    assert_eq!(
        g.call("SafeArrayPtrOfIndex", &[live, INDICES, 0]),
        E_POINTER
    );
    assert_eq!(g.call("SafeArrayCopy", &[live, 0]), E_POINTER);
    assert_eq!(g.call("SafeArrayDestroy", &[live]), S_OK);
    // A foreign string in the truncated tail is reported after publication:
    // shrinking three cells to one publishes new storage, then refuses the
    // cell it cannot release.
    write_bounds(&mut g, BOUNDS, &[(3, 0)]);
    let shrinking = g.call("SafeArrayCreate", &[u64::from(VT_BSTR), 1, BOUNDS]);
    assert_ne!(shrinking, 0);
    let before = g.u64_at(shrinking + 16);
    assert_ne!(before, 0);
    wide(&mut g, TEXT, "tail");
    let tail = g.call("SysAllocString", &[TEXT]);
    assert_ne!(tail, 0);
    write_indices(&mut g, &[0]);
    assert_eq!(
        g.call("SafeArrayPutElement", &[shrinking, INDICES, tail]),
        S_OK
    );
    assert_eq!(g.call("SysFreeString", &[tail]), S_OK);
    // Cell 2 is eight bytes after cell 0 in a one-dimensional BSTR array.
    g.memory.write_u64(before + 16, TEXT + 0xc0).unwrap();
    g.memory.write_u32(NEW_BOUND, 1).unwrap();
    g.memory.write_u32(NEW_BOUND + 4, 0).unwrap();
    assert_eq!(
        g.call("SafeArrayRedim", &[shrinking, NEW_BOUND]),
        E_INVALIDARG
    );
    assert_ne!(
        g.u64_at(shrinking + 16),
        before,
        "the resize was published before the refusal"
    );
    assert_eq!(g.call("SafeArrayGetUBound", &[shrinking, 1, OUT]), S_OK);
    assert_eq!(g.u32_at(OUT), 0);
    assert_eq!(
        g.call("SafeArrayDestroy", &[shrinking]),
        S_OK,
        "the published array kept only the owned cell"
    );
}

#[test]
fn safearray_alloc_descriptor_and_data_round_trip() {
    let mut g = Guest::new(IMPORTS, &[]);

    // The documented split: a descriptor first, guest-written bounds, then data.
    assert_eq!(g.call("SafeArrayAllocDescriptor", &[2, OUT]), S_OK);
    let array = g.u64_at(OUT);
    assert_ne!(array, 0);
    assert_eq!(g.call("SafeArrayGetDim", &[array]), 2);
    assert_eq!(g.call("SafeArrayGetElemsize", &[array]), 0);
    assert_eq!(
        g.call("SafeArrayGetVartype", &[array, OUT2]),
        DISP_E_BADVARTYPE,
        "FADF_HAVEVARTYPE is not set by SafeArrayAllocDescriptor"
    );
    assert_eq!(g.u64_at(array + 16), 0);
    assert_eq!(g.call("SafeArrayLock", &[array]), E_UNEXPECTED);
    assert_eq!(g.call("SafeArrayDestroyData", &[array]), E_UNEXPECTED);

    write_bounds(&mut g, array + 0x18, &[(2, 0), (3, 0)]);
    g.memory.write_u32(array + 4, 4).unwrap();
    assert_eq!(g.call("SafeArrayAllocData", &[array]), S_OK);
    let data = g.u64_at(array + 16);
    assert_ne!(data, 0);
    assert_eq!(g.call("SafeArrayAllocData", &[array]), E_UNEXPECTED);
    assert_eq!(g.call("SafeArrayLock", &[array]), S_OK);
    assert_eq!(g.call("SafeArrayUnlock", &[array]), S_OK);

    for left in 0..2i32 {
        for right in 0..3i32 {
            write_indices(&mut g, &[right, left]);
            g.memory
                .write_u32(VALUE, (10 * left + right) as u32)
                .unwrap();
            assert_eq!(
                g.call("SafeArrayPutElement", &[array, INDICES, VALUE]),
                S_OK
            );
            g.memory.write_u32(VALUE, 0).unwrap();
            assert_eq!(
                g.call("SafeArrayGetElement", &[array, INDICES, VALUE]),
                S_OK
            );
            assert_eq!(g.u32_at(VALUE), (10 * left + right) as u32);
        }
    }
    write_indices(&mut g, &[2, 1]);
    assert_eq!(g.call("SafeArrayPtrOfIndex", &[array, INDICES, OUT2]), S_OK);
    assert_eq!(g.u64_at(OUT2), data + 4 * 5);

    // DestroyData releases the storage but keeps the descriptor usable.
    assert_eq!(g.call("SafeArrayDestroyData", &[array]), S_OK);
    assert_eq!(g.u64_at(array + 16), 0);
    assert_eq!(g.call("SafeArrayAllocData", &[array]), S_OK);
    assert_ne!(g.u64_at(array + 16), 0);
    assert_eq!(g.call("SafeArrayDestroyDescriptor", &[array]), S_OK);
    assert_eq!(g.call("SafeArrayGetDim", &[array]), 0);

    // AllocDescriptorEx carries the element type and its flags.
    assert_eq!(
        g.call("SafeArrayAllocDescriptorEx", &[u64::from(VT_R8), 1, OUT]),
        S_OK
    );
    let typed = g.u64_at(OUT);
    assert_ne!(typed, 0);
    let (dims, features, element_size, _, _) = header(&g, typed);
    assert_eq!(dims, 1);
    assert_eq!(features, FADF_HAVEVARTYPE);
    assert_eq!(element_size, 8);
    assert_eq!(g.call("SafeArrayGetVartype", &[typed, OUT2]), S_OK);
    assert_eq!(g.u16_at(OUT2), VT_R8);
    assert_eq!(g.call("SafeArrayDestroyDescriptor", &[typed]), S_OK);

    // Refusals.
    assert_eq!(g.call("SafeArrayAllocDescriptor", &[0, OUT]), E_INVALIDARG);
    assert_eq!(g.call("SafeArrayAllocDescriptor", &[17, OUT]), E_INVALIDARG);
    assert_eq!(g.call("SafeArrayAllocDescriptor", &[2, 0]), E_POINTER);
    assert_eq!(
        g.call("SafeArrayAllocDescriptorEx", &[36, 1, OUT]),
        E_INVALIDARG
    );
    assert_eq!(
        g.call("SafeArrayAllocDescriptorEx", &[u64::from(VT_I4), 17, OUT]),
        E_INVALIDARG
    );
    assert_eq!(
        g.call("SafeArrayAllocDescriptorEx", &[u64::from(VT_I4), 1, 0]),
        E_POINTER
    );
}

#[test]
fn safearray_creation_limits_and_refusals() {
    let mut g = Guest::new(IMPORTS, &[]);
    write_bounds(&mut g, BOUNDS, &[(1, 0)]);

    // Refused element types: record, interface, dispatch, decimal, empty, null.
    for vt in [0u64, 1, 9, 13, 14, 36, 0x0f, 0x18, 0x1a, 0x25] {
        assert_eq!(
            g.call("SafeArrayCreateVector", &[vt, 0, 1]),
            0,
            "VT {vt} must be refused"
        );
        assert_eq!(
            g.call("SafeArrayCreate", &[vt, 1, BOUNDS]),
            0,
            "VT {vt} must be refused"
        );
    }
    // VT_ARRAY and VT_BYREF are not base types.
    assert_eq!(g.call("SafeArrayCreateVector", &[0x2003, 0, 1]), 0);
    assert_eq!(g.call("SafeArrayCreateVector", &[0x4003, 0, 1]), 0);

    // Refused dimension counts and null bound vectors.
    assert_eq!(g.call("SafeArrayCreate", &[u64::from(VT_I4), 0, BOUNDS]), 0);
    assert_eq!(
        g.call("SafeArrayCreate", &[u64::from(VT_I4), 17, BOUNDS]),
        0
    );
    assert_eq!(g.call("SafeArrayCreate", &[u64::from(VT_I4), 1, 0]), 0);
    // A zero element count in any dimension is refused.
    write_bounds(&mut g, BOUNDS, &[(0, 0)]);
    assert_eq!(g.call("SafeArrayCreate", &[u64::from(VT_I4), 1, BOUNDS]), 0);
    write_bounds(&mut g, BOUNDS, &[(2, 0), (0, 0)]);
    assert_eq!(g.call("SafeArrayCreate", &[u64::from(VT_I4), 2, BOUNDS]), 0);
    assert_eq!(
        g.call("SafeArrayCreateVector", &[u64::from(VT_I4), 0, 0]),
        0
    );
    assert_eq!(
        g.call("SafeArrayCreateVector", &[u64::from(VT_BSTR), 0, 0]),
        0
    );

    // More than 16 MiB of element storage is refused: 65536 * 65536 VT_I4.
    write_bounds(&mut g, BOUNDS, &[(0x1_0000, 0), (0x1_0000, 0)]);
    assert_eq!(g.call("SafeArrayCreate", &[u64::from(VT_I4), 2, BOUNDS]), 0);
    // Exactly at the bound is accepted for one byte elements: 16 MiB.
    write_bounds(&mut g, BOUNDS, &[(16 * 1024 * 1024, 0)]);
    let largest = g.call("SafeArrayCreate", &[u64::from(VT_UI1), 1, BOUNDS]);
    assert_ne!(largest, 0);
    assert_eq!(g.call("SafeArrayGetElemsize", &[largest]), 1);
    assert_eq!(g.call("SafeArrayDestroy", &[largest]), S_OK);
    // One element beyond the bound is refused.
    write_bounds(&mut g, BOUNDS, &[(16 * 1024 * 1024 + 1, 0)]);
    assert_eq!(
        g.call("SafeArrayCreate", &[u64::from(VT_UI1), 1, BOUNDS]),
        0
    );

    // Sixteen dimensions are accepted and the sixteenth is addressable.
    let mut bounds = Vec::new();
    for _ in 0..16 {
        bounds.push((2u32, 0i32));
    }
    write_bounds(&mut g, BOUNDS, &bounds);
    let deep = g.call("SafeArrayCreate", &[u64::from(VT_I1), 16, BOUNDS]);
    assert_ne!(deep, 0);
    assert_eq!(g.call("SafeArrayGetDim", &[deep]), 16);
    assert_eq!(g.call("SafeArrayGetLBound", &[deep, 16, OUT]), S_OK);
    assert_eq!(g.u32_at(OUT) as i32, 0);
    assert_eq!(g.call("SafeArrayGetUBound", &[deep, 16, OUT]), S_OK);
    assert_eq!(g.u32_at(OUT) as i32, 1);
    assert_eq!(
        g.call("SafeArrayGetLBound", &[deep, 17, OUT]),
        DISP_E_BADINDEX
    );
    // The right-most dimension has stride one, so {1,0..0} is cell 1.
    let mut indices = vec![0i32; 16];
    indices[0] = 1;
    write_indices(&mut g, &indices);
    assert_eq!(g.call("SafeArrayPutElement", &[deep, INDICES, VALUE]), S_OK);
    assert_eq!(g.call("SafeArrayPtrOfIndex", &[deep, INDICES, OUT2]), S_OK);
    assert_eq!(g.u64_at(OUT2), g.u64_at(deep + 16) + 1);
    assert_eq!(g.call("SafeArrayDestroy", &[deep]), S_OK);
}

#[test]
fn variant_clear_never_keeps_a_released_array() {
    let mut g = Guest::new(IMPORTS, &[]);

    // Two `VT_BSTR` cells: the first holds an owned string, the second is
    // scribbled over with a pointer Xenora never allocated.
    write_bounds(&mut g, BOUNDS, &[(2, 0)]);
    let array = g.call("SafeArrayCreate", &[u64::from(VT_BSTR), 1, BOUNDS]);
    assert_ne!(array, 0);
    wide(&mut g, TEXT, "kept");
    let text = g.call("SysAllocString", &[TEXT]);
    assert_ne!(text, 0);
    write_indices(&mut g, &[0]);
    assert_eq!(g.call("SafeArrayPutElement", &[array, INDICES, text]), S_OK);
    assert_eq!(g.call("SysFreeString", &[text]), S_OK);
    let data = g.u64_at(array + 16);
    assert_ne!(data, 0);
    let owned = g.u64_at(data);
    assert_ne!(owned, 0);
    assert_eq!(g.call("SysStringLen", &[owned]), 4);
    g.memory.write_u64(data + 8, TEXT + 0x80).unwrap();

    // Destroying the array reports the foreign cell and still releases the
    // descriptor, so the owning variant must not keep `parray`.
    write_variant_array(&mut g, VARIANT_A, VT_BSTR, array);
    assert_eq!(g.call("VariantClear", &[VARIANT_A]), E_INVALIDARG);
    assert_eq!(g.u16_at(VARIANT_A), 0, "the variant was cleared");
    assert_eq!(g.u64_at(VARIANT_A + 8), 0, "no dangling parray survives");
    assert_eq!(
        g.call("SafeArrayGetDim", &[array]),
        0,
        "the descriptor was released"
    );
    assert!(
        g.memory.read_u64(owned - 4).is_err(),
        "the owned cell was released before the refusal"
    );

    // A locked array is refused and keeps its owner: no partial release may
    // happen, so the variant still names a live descriptor.
    write_bounds(&mut g, BOUNDS, &[(1, 0)]);
    let locked = g.call("SafeArrayCreate", &[u64::from(VT_I4), 1, BOUNDS]);
    assert_ne!(locked, 0);
    assert_eq!(g.call("SafeArrayLock", &[locked]), S_OK);
    write_variant_array(&mut g, VARIANT_B, VT_I4, locked);
    assert_eq!(g.call("VariantClear", &[VARIANT_B]), DISP_E_ARRAYISLOCKED);
    assert_eq!(g.u16_at(VARIANT_B), VT_ARRAY | VT_I4);
    assert_eq!(g.u64_at(VARIANT_B + 8), locked);
    assert_eq!(g.call("SafeArrayGetDim", &[locked]), 1);
    assert_eq!(g.call("SafeArrayUnlock", &[locked]), S_OK);
    assert_eq!(g.call("VariantClear", &[VARIANT_B]), S_OK);
    assert_eq!(g.u16_at(VARIANT_B), 0);
    assert_eq!(g.call("SafeArrayGetDim", &[locked]), 0);
    ("oleaut32.dll", "SafeArrayCreateVector"),
    ("oleaut32.dll", "SafeArrayGetLBound"),
    ("oleaut32.dll", "SafeArrayGetUBound"),
    ("oleaut32.dll", "SafeArrayPutElement"),
    ("oleaut32.dll", "SafeArrayGetElement"),
    ("oleaut32.dll", "SafeArrayDestroy"),
];

#[test]
fn scalar_array_lifecycle() {
    let mut g = Guest::new(IMPORTS, &[]);

    // VT_I4, lower bound -2, four elements.
    let array = g.call(
        "SafeArrayCreateVector",
        &[3, (-2i32) as u32 as u64, 4],
    );

    assert_ne!(array, 0);

    assert_eq!(
        g.call("SafeArrayGetLBound", &[array, 1, SCRATCH]),
        0
    );
    assert_eq!(
        g.memory.read_u32(SCRATCH).unwrap() as i32,
        -2
    );

    assert_eq!(
        g.call("SafeArrayGetUBound", &[array, 1, SCRATCH]),
        0
    );
    assert_eq!(g.memory.read_u32(SCRATCH).unwrap(), 1);

    g.memory.write_u32(SCRATCH, 0).unwrap();
    g.memory.write_u32(SCRATCH + 8, 12345).unwrap();

    assert_eq!(
        g.call(
            "SafeArrayPutElement",
            &[array, SCRATCH, SCRATCH + 8]
        ),
        0
    );

    assert_eq!(
        g.call(
            "SafeArrayGetElement",
            &[array, SCRATCH, SCRATCH + 16]
        ),
        0
    );

    assert_eq!(
        g.memory.read_u32(SCRATCH + 16).unwrap(),
        12345
    );

    g.memory.write_u32(SCRATCH, 99).unwrap();

    assert_eq!(
        g.call(
            "SafeArrayGetElement",
            &[array, SCRATCH, SCRATCH + 16]
        ) as u32,
        0x8002000b
    );

    assert_eq!(g.call("SafeArrayDestroy", &[array]), 0);
}
