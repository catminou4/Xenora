// SPDX-License-Identifier: GPL-3.0-or-later

//! PE-bound checks for the `propsys.dll` surface: `PROPERTYKEY` text, the
//! `propvarutil.h` helpers, the serialized property storage and the in-memory
//! property store with its four interfaces.
//!
//! Every expected value is worked out by hand from the public documents (the
//! `propsys.h` and `propidl.h` layouts, `[MS-PROPSTORE]`, the Learn pages) and
//! written here as literals; none is produced by the code under test. The
//! results say nothing about Windows or Xbox hardware: where the public pages
//! name no error code, these tests pin the choice Xenora documents in
//! `docs/runtime/propsys.md`.

mod support;

use support::{Guest, SCRATCH, routine};
use xenora_loader::cpu::ExitReason;

const PROPSYS: &str = "propsys.dll";
const COMBASE: &str = "combase.dll";
const OLEAUT: &str = "oleaut32.dll";
const SHLWAPI: &str = "shlwapi.dll";

const IMPORTS: &[(&str, &str)] = &[
    (PROPSYS, "PSPropertyKeyFromString"),
    (PROPSYS, "PSStringFromPropertyKey"),
    (PROPSYS, "PSCreateMemoryPropertyStore"),
    (PROPSYS, "PSGetPropertyFromPropertyStorage"),
    (PROPSYS, "PropVariantCompareEx"),
    (PROPSYS, "PropVariantChangeType"),
    (PROPSYS, "PropVariantToInt32"),
    (PROPSYS, "PropVariantToUInt32"),
    (PROPSYS, "PropVariantToInt64"),
    (PROPSYS, "PropVariantToDouble"),
    (PROPSYS, "PropVariantToBoolean"),
    (PROPSYS, "PropVariantToStringAlloc"),
    (PROPSYS, "InitPropVariantFromInt32Vector"),
    (PROPSYS, "InitPropVariantFromStringAsVector"),
    (PROPSYS, "VariantToPropVariant"),
    (PROPSYS, "PropVariantToVariant"),
    (COMBASE, "PropVariantCopy"),
    (COMBASE, "PropVariantClear"),
    (COMBASE, "CoTaskMemAlloc"),
    (COMBASE, "CoTaskMemFree"),
    (OLEAUT, "SysAllocString"),
    (OLEAUT, "SysFreeString"),
    (OLEAUT, "SysStringLen"),
    (OLEAUT, "VariantClear"),
    (OLEAUT, "SafeArrayCreateVector"),
    (OLEAUT, "SafeArrayPutElement"),
    (OLEAUT, "SafeArrayGetElement"),
    (OLEAUT, "SafeArrayGetDim"),
    (OLEAUT, "SafeArrayGetUBound"),
    (OLEAUT, "SafeArrayDestroy"),
    (SHLWAPI, "SHStrDupW"),
];

// HRESULTs, zero-extended as the adapters return them.
const S_OK: u64 = 0;
const S_FALSE: u64 = 1;
const E_NOTIMPL: u64 = 0x8000_4001;
const E_NOINTERFACE: u64 = 0x8000_4002;
const E_POINTER: u64 = 0x8000_4003;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_NOT_SUFFICIENT_BUFFER: u64 = 0x8007_007a;
const E_OUTOFMEMORY: u64 = 0x8007_000e;
const STG_E_ACCESSDENIED: u64 = 0x8003_0005;
const STG_E_INVALIDHEADER: u64 = 0x8003_00fb;
const DISP_E_TYPEMISMATCH: u64 = 0x8002_0005;
const DISP_E_BADVARTYPE: u64 = 0x8002_0008;
const DISP_E_OVERFLOW: u64 = 0x8002_000a;

// VARTYPEs from `wtypes.h`.
const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I4: u16 = 3;
const VT_R8: u16 = 5;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_UNKNOWN: u16 = 13;
const VT_BOOL: u16 = 11;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_FILETIME: u16 = 64;
const VT_BLOB: u16 = 65;
const VT_CLSID: u16 = 72;
const VT_VECTOR: u16 = 0x1000;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;

// Scratch layout. The first 0x40 bytes carry the vtable routine's arguments.
const OBJECT: u64 = SCRATCH;
const ARG1: u64 = SCRATCH + 8;
const ARG2: u64 = SCRATCH + 0x10;
const ARG3: u64 = SCRATCH + 0x18;
const OUT: u64 = SCRATCH + 0x40;
const OUT2: u64 = SCRATCH + 0x48;
const IID: u64 = SCRATCH + 0x50;
const KEY: u64 = SCRATCH + 0x80;
const KEY2: u64 = SCRATCH + 0xa0;
const PV: u64 = SCRATCH + 0x100;
const PV2: u64 = SCRATCH + 0x120;
const PV_OUT: u64 = SCRATCH + 0x140;
const TEXT: u64 = SCRATCH + 0x200;
const BUFFER: u64 = SCRATCH + 0x400;

/// A GUID in memory order: three little-endian fields, then eight bytes.
fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    let mut out = [0; 16];
    out[..4].copy_from_slice(&d1.to_le_bytes());
    out[4..6].copy_from_slice(&d2.to_le_bytes());
    out[6..8].copy_from_slice(&d3.to_le_bytes());
    out[8..].copy_from_slice(&d4);
    out
}

// IIDs transcribed from the public `propsys.h`.
fn iid_unknown() -> [u8; 16] {
    guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46])
}
fn iid_stream() -> [u8; 16] {
    guid(0x0c, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46])
}
fn iid_store() -> [u8; 16] {
    guid(
        0x886d_8eeb,
        0x8cf2,
        0x4446,
        [0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99],
    )
}
fn iid_capabilities() -> [u8; 16] {
    guid(
        0xc8e2_d566,
        0x186e,
        0x4d49,
        [0xbf, 0x41, 0x69, 0x09, 0xea, 0xd5, 0x6a, 0xcc],
    )
}
fn iid_named() -> [u8; 16] {
    guid(
        0x7160_4b0f,
        0x97b0,
        0x4764,
        [0x85, 0x77, 0x2f, 0x13, 0xe9, 0x8a, 0x14, 0x22],
    )
}
fn iid_persist() -> [u8; 16] {
    guid(
        0xe318_ad57,
        0x0aa0,
        0x450f,
        [0xac, 0xa5, 0x6f, 0xab, 0x71, 0x03, 0xd9, 0x17],
    )
}

/// `PKEY_Title`'s Format ID, `{F29F85E0-4FF9-1068-AB91-08002B27B3D9}`.
fn fmtid_summary() -> [u8; 16] {
    guid(
        0xf29f_85e0,
        0x4ff9,
        0x1068,
        [0xab, 0x91, 0x08, 0x00, 0x2b, 0x27, 0xb3, 0xd9],
    )
}
const FMTID_SUMMARY_TEXT: &str = "{F29F85E0-4FF9-1068-AB91-08002B27B3D9}";

/// `[MS-PROPSTORE]`'s Format ID of string-named storages,
/// `{D5CDD505-2E9C-101B-9397-08002B2CF9AE}`.
fn fmtid_named() -> [u8; 16] {
    guid(
        0xd5cd_d505,
        0x2e9c,
        0x101b,
        [0x93, 0x97, 0x08, 0x00, 0x2b, 0x2c, 0xf9, 0xae],
    )
}

fn load_args() -> Vec<u8> {
    let mut code = Vec::new();
    for (reg, slot) in [(0x0cu8, 0u64), (0x14, 8), (0x04, 0x10), (0x0c, 0x18)] {
        if slot >= 0x10 {
            code.extend_from_slice(&[0x4c, 0x8b, reg, 0x25])
        } else {
            code.extend_from_slice(&[0x48, 0x8b, reg, 0x25])
        }
        code.extend_from_slice(&(SCRATCH + slot).to_le_bytes()[..4]);
    }
    code.extend_from_slice(&[0x48, 0x8b, 0x01]); // mov rax,[rcx] (vtable)
    code
}
fn vtable_routine(offset: u8) -> Vec<u8> {
    let mut code = load_args();
    if offset == 0 {
        code.extend_from_slice(&[0xff, 0x10])
    } else {
        code.extend_from_slice(&[0xff, 0x50, offset])
    }
    code.push(0xf4);
    code
}
fn routines() -> Vec<Vec<u8>> {
    (0..8).map(|slot| vtable_routine(slot * 8)).collect()
}

// Vtable slots, `IUnknown` first.
const QI: usize = 0;
const ADDREF: usize = 1;
const RELEASE: usize = 2;
const GET_COUNT: usize = 3;
const GET_AT: usize = 4;
const GET_VALUE: usize = 5;
const SET_VALUE: usize = 6;
const COMMIT: usize = 7;
const IS_WRITABLE: usize = 3;
const GET_NAMED: usize = 3;
const SET_NAMED: usize = 4;
const NAME_COUNT: usize = 5;
const NAME_AT: usize = 6;
const SET_FLAGS: usize = 3;
const SET_STORAGE: usize = 4;
const GET_STORAGE: usize = 5;

/// Call vtable slot `slot` of `object`, expecting the call to return.
fn invoke(guest: &mut Guest, slot: usize, object: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    for (address, value) in [(OBJECT, object), (ARG1, a1), (ARG2, a2), (ARG3, a3)] {
        guest.memory.write_u64(address, value).unwrap();
    }
    let (cpu, exit) = guest.execute(routine(slot), 1000);
    assert_eq!(
        exit,
        ExitReason::Halt,
        "vtable slot {slot} stopped the guest"
    );
    cpu.get(xenora_loader::cpu::Register::Rax)
}

/// Call a vtable slot that must stop the guest.
fn invoke_stops(guest: &mut Guest, slot: usize, object: u64, a1: u64, a2: u64, a3: u64) {
    for (address, value) in [(OBJECT, object), (ARG1, a1), (ARG2, a2), (ARG3, a3)] {
        guest.memory.write_u64(address, value).unwrap();
    }
    let (_, exit) = guest.execute(routine(slot), 1000);
    assert_ne!(
        exit,
        ExitReason::Halt,
        "vtable slot {slot} should stop the guest"
    );
}

fn write(guest: &mut Guest, address: u64, bytes: &[u8]) {
    guest.memory.write_bytes(address, bytes).unwrap();
}
fn read(guest: &Guest, address: u64, length: usize) -> Vec<u8> {
    let mut bytes = vec![0; length];
    guest.memory.read_bytes(address, &mut bytes).unwrap();
    bytes
}
fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}
fn read_wide(guest: &Guest, address: u64) -> String {
    let mut units = Vec::new();
    for index in 0.. {
        let unit = guest.u16_at(address + 2 * index);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16(&units).unwrap()
}
fn read_narrow(guest: &Guest, address: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    for index in 0.. {
        let byte = guest.memory.read_u8(address + index).unwrap();
        if byte == 0 {
            break;
        }
        bytes.push(byte);
    }
    bytes
}
fn alloc(guest: &mut Guest, size: u64) -> u64 {
    let pointer = guest.call("CoTaskMemAlloc", &[size]);
    assert_ne!(pointer, 0);
    pointer
}
fn alloc_bytes(guest: &mut Guest, bytes: &[u8]) -> u64 {
    let pointer = alloc(guest, bytes.len() as u64);
    write(guest, pointer, bytes);
    pointer
}
fn alloc_wide(guest: &mut Guest, text: &str) -> u64 {
    alloc_bytes(guest, &wide(text))
}
fn bstr(guest: &mut Guest, text: &str) -> u64 {
    write(guest, TEXT, &wide(text));
    let pointer = guest.call("SysAllocString", &[TEXT]);
    assert_ne!(pointer, 0);
    pointer
}
fn read_bstr(guest: &mut Guest, text: u64) -> String {
    let units = guest.call("SysStringLen", &[text]);
    String::from_utf16(
        &(0..units)
            .map(|index| guest.u16_at(text + 2 * index))
            .collect::<Vec<_>>(),
    )
    .unwrap()
}
/// The BSTR a `PROPVARIANT` or `VARIANT` at `variant` points to.
fn read_bstr_in(guest: &mut Guest, variant: u64) -> String {
    let text = guest.u64_at(variant + 8);
    read_bstr(guest, text)
}

/// A 24-byte `PROPVARIANT` or `VARIANT`: the type word, six reserved bytes and
/// the 16-byte union.
fn variant(vt: u16, union: [u8; 16]) -> [u8; 24] {
    let mut raw = [0u8; 24];
    raw[..2].copy_from_slice(&vt.to_le_bytes());
    raw[8..].copy_from_slice(&union);
    raw
}
fn scalar(vt: u16, bytes: &[u8]) -> [u8; 24] {
    let mut union = [0u8; 16];
    union[..bytes.len()].copy_from_slice(bytes);
    variant(vt, union)
}
fn pointer_value(vt: u16, pointer: u64) -> [u8; 24] {
    scalar(vt, &pointer.to_le_bytes())
}
/// The `CA*` and `BLOB` shape: a `DWORD` count at `+8`, a pointer at `+16`.
fn counted(vt: u16, count: u32, pointer: u64) -> [u8; 24] {
    let mut union = [0u8; 16];
    union[..4].copy_from_slice(&count.to_le_bytes());
    union[8..].copy_from_slice(&pointer.to_le_bytes());
    variant(vt, union)
}
fn put(guest: &mut Guest, address: u64, value: [u8; 24]) {
    write(guest, address, &value);
}
fn vt_at(guest: &Guest, address: u64) -> u16 {
    guest.u16_at(address)
}
fn word_at(guest: &Guest, address: u64) -> u64 {
    guest.u64_at(address + 8)
}
fn count_at(guest: &Guest, address: u64) -> u32 {
    guest.u32_at(address + 8)
}
fn elements_at(guest: &Guest, address: u64) -> u64 {
    guest.u64_at(address + 16)
}
fn signed(rax: u64) -> i32 {
    rax as u32 as i32
}

fn put_key(guest: &mut Guest, address: u64, fmtid: [u8; 16], pid: u32) {
    write(guest, address, &fmtid);
    write(guest, address + 16, &pid.to_le_bytes());
}

fn create_store(guest: &mut Guest, iid: [u8; 16]) -> u64 {
    write(guest, IID, &iid);
    assert_eq!(guest.call("PSCreateMemoryPropertyStore", &[IID, OUT]), S_OK);
    let store = guest.u64_at(OUT);
    assert_ne!(store, 0);
    store
}
fn query(guest: &mut Guest, object: u64, iid: [u8; 16]) -> (u64, u64) {
    write(guest, IID, &iid);
    let hr = invoke(guest, QI, object, IID, OUT, 0);
    (hr, guest.u64_at(OUT))
}
fn query_ok(guest: &mut Guest, object: u64, iid: [u8; 16]) -> u64 {
    let (hr, pointer) = query(guest, object, iid);
    assert_eq!(hr, S_OK);
    assert_ne!(pointer, 0);
    pointer
}

fn set_value(guest: &mut Guest, store: u64, pid: u32, value: [u8; 24]) -> u64 {
    put_key(guest, KEY, fmtid_summary(), pid);
    put(guest, PV, value);
    invoke(guest, SET_VALUE, store, KEY, PV, 0)
}
fn get_value(guest: &mut Guest, store: u64, pid: u32) -> u64 {
    put_key(guest, KEY, fmtid_summary(), pid);
    put(guest, PV_OUT, [0xAA; 24]);
    invoke(guest, GET_VALUE, store, KEY, PV_OUT, 0)
}

// ---------------------------------------------------------------------------
// PROPERTYKEY text
// ---------------------------------------------------------------------------

#[test]
fn property_key_text_parses_and_formats() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let text = format!("{FMTID_SUMMARY_TEXT} 2");
    write(&mut guest, TEXT, &wide(&text));
    assert_eq!(guest.call("PSPropertyKeyFromString", &[TEXT, KEY]), S_OK);
    // Hand-derived: Data1 F29F85E0 little-endian, Data2 4FF9, Data3 1068, the
    // eight trailing bytes as written, then the pid.
    let expected: [u8; 20] = [
        0xe0, 0x85, 0x9f, 0xf2, 0xf9, 0x4f, 0x68, 0x10, 0xab, 0x91, 0x08, 0x00, 0x2b, 0x27, 0xb3,
        0xd9, 0x02, 0x00, 0x00, 0x00,
    ];
    assert_eq!(read(&guest, KEY, 20), expected);

    // Lower-case hex parses; the largest pid is 4294967295.
    write(
        &mut guest,
        TEXT,
        &wide("{f29f85e0-4ff9-1068-ab91-08002b27b3d9} 4294967295"),
    );
    assert_eq!(guest.call("PSPropertyKeyFromString", &[TEXT, KEY2]), S_OK);
    assert_eq!(read(&guest, KEY2, 16), expected[..16]);
    assert_eq!(guest.u32_at(KEY2 + 16), u32::MAX);

    // Formatting: 38 characters of GUID, a space and one digit, plus the
    // terminator, is 41 units.
    write(&mut guest, BUFFER, &[0x55; 128]);
    assert_eq!(
        guest.call("PSStringFromPropertyKey", &[KEY, BUFFER, 41]),
        S_OK
    );
    assert_eq!(read_wide(&guest, BUFFER), text);
    // One unit short: the documented insufficient-buffer error, buffer intact.
    write(&mut guest, BUFFER, &[0x55; 128]);
    assert_eq!(
        guest.call("PSStringFromPropertyKey", &[KEY, BUFFER, 40]),
        E_NOT_SUFFICIENT_BUFFER
    );
    assert_eq!(read(&guest, BUFFER, 128), vec![0x55; 128]);
    assert_eq!(
        guest.call("PSStringFromPropertyKey", &[KEY, BUFFER, 0]),
        E_NOT_SUFFICIENT_BUFFER
    );
    // pid 4294967295 needs ten digits: 38 + 1 + 10 + 1 = 50 units.
    assert_eq!(
        guest.call("PSStringFromPropertyKey", &[KEY2, BUFFER, 50]),
        S_OK
    );
    assert_eq!(
        read_wide(&guest, BUFFER),
        format!("{FMTID_SUMMARY_TEXT} 4294967295")
    );
    assert_eq!(
        guest.call("PSStringFromPropertyKey", &[KEY2, BUFFER, 49]),
        E_NOT_SUFFICIENT_BUFFER
    );

    // Malformed text is refused and the key is zeroed.
    for bad in [
        "",
        FMTID_SUMMARY_TEXT,
        "{F29F85E0-4FF9-1068-AB91-08002B27B3D9}2",
        "{F29F85E0-4FF9-1068-AB91-08002B27B3D9} ",
        "{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 2x",
        "{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 4294967296",
        "{F29F85E0-4FF9-1068-AB91-08002B27B3D9} -1",
        "F29F85E0-4FF9-1068-AB91-08002B27B3D9 2",
        "{G29F85E0-4FF9-1068-AB91-08002B27B3D9} 2",
        "{F29F85E0-4FF9-1068-AB91-08002B27B3D} 2",
    ] {
        write(&mut guest, KEY, &[0xEE; 20]);
        write(&mut guest, TEXT, &wide(bad));
        assert_eq!(
            guest.call("PSPropertyKeyFromString", &[TEXT, KEY]),
            E_INVALIDARG,
            "{bad:?}"
        );
        assert_eq!(read(&guest, KEY, 20), vec![0; 20], "{bad:?}");
    }
    assert_eq!(
        guest.call("PSPropertyKeyFromString", &[0, KEY]),
        E_INVALIDARG
    );
    assert_eq!(
        guest.call("PSPropertyKeyFromString", &[TEXT, 0]),
        E_INVALIDARG
    );
    assert_eq!(
        guest.call("PSStringFromPropertyKey", &[0, BUFFER, 64]),
        E_INVALIDARG
    );
    assert_eq!(
        guest.call("PSStringFromPropertyKey", &[KEY, 0, 64]),
        E_INVALIDARG
    );
}

// ---------------------------------------------------------------------------
// The memory property store: interfaces and lifetime
// ---------------------------------------------------------------------------

#[test]
fn memory_property_store_interfaces_and_lifetime() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let store = create_store(&mut guest, iid_store());
    let vtable = guest.u64_at(store);
    assert_ne!(vtable, 0);
    // IPropertyStore has eight slots: IUnknown and five methods.
    for slot in 0..8 {
        assert_ne!(guest.u64_at(vtable + 8 * slot), 0, "slot {slot}");
    }
    assert_eq!(invoke(&mut guest, GET_COUNT, store, OUT2, 0, 0), S_OK);
    assert_eq!(guest.u32_at(OUT2), 0);

    // IUnknown identifies the store with the IPropertyStore pointer; the
    // other interfaces are separate views with their own vtables.
    let unknown = query_ok(&mut guest, store, iid_unknown());
    assert_eq!(unknown, store);
    let same = query_ok(&mut guest, store, iid_store());
    assert_eq!(same, store);
    let capabilities = query_ok(&mut guest, store, iid_capabilities());
    let named = query_ok(&mut guest, store, iid_named());
    let persist = query_ok(&mut guest, store, iid_persist());
    let mut views = vec![store, capabilities, named, persist];
    views.sort_unstable();
    views.dedup();
    assert_eq!(views.len(), 4, "four distinct views");
    for (view, slots) in [(capabilities, 4), (named, 7), (persist, 6)] {
        let table = guest.u64_at(view);
        for slot in 0..slots {
            assert_ne!(guest.u64_at(table + 8 * slot), 0, "{view:#x} slot {slot}");
        }
    }
    // Asking again returns the same view.
    assert_eq!(query_ok(&mut guest, store, iid_named()), named);
    assert_eq!(query_ok(&mut guest, named, iid_store()), store);

    // A foreign interface and a null output are refused; the output is nulled.
    guest.memory.write_u64(OUT, 0x1234).unwrap();
    let (hr, pointer) = query(&mut guest, store, iid_stream());
    assert_eq!((hr, pointer), (E_NOINTERFACE, 0));
    write(&mut guest, IID, &iid_store());
    assert_eq!(invoke(&mut guest, QI, store, IID, 0, 0), E_POINTER);

    // One reference from creation plus seven successful QueryInterface calls
    // above (unknown, store, three views, the repeated named, the store from
    // named) is eight; the refused and null-output queries add none, and
    // AddRef reports nine.
    assert_eq!(invoke(&mut guest, ADDREF, persist, 0, 0, 0), 9);
    // References are shared by every view: release through different views.
    assert_eq!(invoke(&mut guest, RELEASE, capabilities, 0, 0, 0), 8);
    assert_eq!(invoke(&mut guest, RELEASE, named, 0, 0, 0), 7);
    assert_eq!(invoke(&mut guest, RELEASE, persist, 0, 0, 0), 6);
    for expected in [5, 4, 3, 2, 1] {
        assert_eq!(invoke(&mut guest, RELEASE, store, 0, 0, 0), expected);
    }
    // The store is still alive with one reference.
    assert_eq!(invoke(&mut guest, GET_COUNT, store, OUT2, 0, 0), S_OK);
    // The last release destroys the store; every view is now rejected.
    assert_eq!(invoke(&mut guest, RELEASE, store, 0, 0, 0), 0);
    invoke_stops(&mut guest, GET_COUNT, store, OUT2, 0, 0);
    invoke_stops(&mut guest, RELEASE, store, 0, 0, 0);
    invoke_stops(&mut guest, IS_WRITABLE, capabilities, KEY, 0, 0);
}

#[test]
fn creating_a_store_returns_the_requested_interface() {
    let mut guest = Guest::new(IMPORTS, &routines());
    // The creation reference belongs to whichever interface was requested.
    let named = create_store(&mut guest, iid_named());
    let store = query_ok(&mut guest, named, iid_store());
    assert_ne!(store, named);
    assert_eq!(invoke(&mut guest, RELEASE, named, 0, 0, 0), 1);
    assert_eq!(invoke(&mut guest, GET_COUNT, store, OUT2, 0, 0), S_OK);
    assert_eq!(invoke(&mut guest, RELEASE, store, 0, 0, 0), 0);
    invoke_stops(&mut guest, GET_COUNT, store, OUT2, 0, 0);

    let persist = create_store(&mut guest, iid_persist());
    assert_eq!(invoke(&mut guest, RELEASE, persist, 0, 0, 0), 0);

    // Refusals leave the output null.
    write(&mut guest, IID, &iid_stream());
    guest.memory.write_u64(OUT, 0x77).unwrap();
    assert_eq!(
        guest.call("PSCreateMemoryPropertyStore", &[IID, OUT]),
        E_NOINTERFACE
    );
    assert_eq!(guest.u64_at(OUT), 0);
    assert_eq!(
        guest.call("PSCreateMemoryPropertyStore", &[IID, 0]),
        E_POINTER
    );
    guest.memory.write_u64(OUT, 0x77).unwrap();
    assert_eq!(
        guest.call("PSCreateMemoryPropertyStore", &[0, OUT]),
        E_INVALIDARG
    );
    assert_eq!(guest.u64_at(OUT), 0);
}

// ---------------------------------------------------------------------------
// The memory property store: methods
// ---------------------------------------------------------------------------

#[test]
fn property_store_methods_cover_values_names_and_flags() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let store = create_store(&mut guest, iid_store());
    let capabilities = query_ok(&mut guest, store, iid_capabilities());
    let named = query_ok(&mut guest, store, iid_named());
    let persist = query_ok(&mut guest, store, iid_persist());

    // UI4, LPWSTR, BOOL, VECTOR|I4 and BLOB values.
    assert_eq!(
        set_value(&mut guest, store, 2, scalar(VT_UI4, &42u32.to_le_bytes())),
        S_OK
    );
    let title = alloc_wide(&mut guest, "Hello");
    assert_eq!(
        set_value(&mut guest, store, 3, pointer_value(VT_LPWSTR, title)),
        S_OK
    );
    assert_eq!(
        set_value(&mut guest, store, 4, scalar(VT_BOOL, &[0xff, 0xff])),
        S_OK
    );
    let numbers = alloc_bytes(
        &mut guest,
        &[10i32, -20, 30]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        set_value(&mut guest, store, 5, counted(VT_VECTOR | VT_I4, 3, numbers)),
        S_OK
    );
    let blob = alloc_bytes(&mut guest, &[1, 2, 3, 4, 5]);
    assert_eq!(
        set_value(&mut guest, store, 6, counted(VT_BLOB, 5, blob)),
        S_OK
    );

    // Storage is a deep copy: scribbling over the sources changes nothing.
    write(&mut guest, title, &wide("XXXXX"));
    write(&mut guest, numbers, &[0xEE; 12]);
    write(&mut guest, blob, &[0xEE; 5]);

    assert_eq!(invoke(&mut guest, GET_COUNT, store, OUT, 0, 0), S_OK);
    assert_eq!(guest.u32_at(OUT), 5);
    // Enumeration reaches every key exactly once.
    let mut pids = Vec::new();
    for index in 0..5u64 {
        write(&mut guest, KEY2, &[0xCC; 20]);
        assert_eq!(invoke(&mut guest, GET_AT, store, index, KEY2, 0), S_OK);
        assert_eq!(read(&guest, KEY2, 16), fmtid_summary());
        pids.push(guest.u32_at(KEY2 + 16));
    }
    pids.sort_unstable();
    assert_eq!(pids, vec![2, 3, 4, 5, 6]);
    // Out of range: E_INVALIDARG and the key is zeroed.
    write(&mut guest, KEY2, &[0xCC; 20]);
    assert_eq!(invoke(&mut guest, GET_AT, store, 5, KEY2, 0), E_INVALIDARG);
    assert_eq!(read(&guest, KEY2, 20), vec![0; 20]);
    assert_eq!(invoke(&mut guest, GET_AT, store, 0, 0, 0), E_POINTER);

    assert_eq!(get_value(&mut guest, store, 2), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_UI4);
    assert_eq!(guest.u32_at(PV_OUT + 8), 42);
    assert_eq!(get_value(&mut guest, store, 3), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_LPWSTR);
    assert_ne!(
        word_at(&guest, PV_OUT),
        title,
        "the caller gets its own copy"
    );
    assert_eq!(read_wide(&guest, word_at(&guest, PV_OUT)), "Hello");
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_EMPTY);
    assert_eq!(get_value(&mut guest, store, 4), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_BOOL);
    assert_eq!(guest.u16_at(PV_OUT + 8), 0xffff);
    assert_eq!(get_value(&mut guest, store, 5), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_VECTOR | VT_I4);
    assert_eq!(count_at(&guest, PV_OUT), 3);
    let elements = elements_at(&guest, PV_OUT);
    assert_ne!(elements, numbers);
    assert_eq!(
        read(&guest, elements, 12),
        [10i32, -20, 30]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    );
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    assert_eq!(get_value(&mut guest, store, 6), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_BLOB);
    assert_eq!(count_at(&guest, PV_OUT), 5);
    assert_eq!(
        read(&guest, elements_at(&guest, PV_OUT), 5),
        [1, 2, 3, 4, 5]
    );
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);

    // A property the store lacks reads as VT_EMPTY.
    assert_eq!(get_value(&mut guest, store, 99), S_OK);
    assert_eq!(read(&guest, PV_OUT, 24), vec![0; 24]);

    // Replacing keeps the count; VT_EMPTY removes, and removing again is fine.
    assert_eq!(
        set_value(&mut guest, store, 2, scalar(VT_UI4, &43u32.to_le_bytes())),
        S_OK
    );
    assert_eq!(invoke(&mut guest, GET_COUNT, store, OUT, 0, 0), S_OK);
    assert_eq!(guest.u32_at(OUT), 5);
    assert_eq!(get_value(&mut guest, store, 2), S_OK);
    assert_eq!(guest.u32_at(PV_OUT + 8), 43);
    assert_eq!(set_value(&mut guest, store, 2, scalar(VT_EMPTY, &[])), S_OK);
    assert_eq!(set_value(&mut guest, store, 2, scalar(VT_EMPTY, &[])), S_OK);
    assert_eq!(invoke(&mut guest, GET_COUNT, store, OUT, 0, 0), S_OK);
    assert_eq!(guest.u32_at(OUT), 4);
    assert_eq!(get_value(&mut guest, store, 2), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_EMPTY);

    // Commit has nothing to write for an in-memory store.
    assert_eq!(invoke(&mut guest, COMMIT, store, 0, 0, 0), S_OK);

    // Argument checks.
    assert_eq!(invoke(&mut guest, SET_VALUE, store, 0, PV, 0), E_POINTER);
    assert_eq!(invoke(&mut guest, SET_VALUE, store, KEY, 0, 0), E_POINTER);
    assert_eq!(invoke(&mut guest, GET_VALUE, store, KEY, 0, 0), E_POINTER);
    put_key(&mut guest, KEY, fmtid_summary(), 7);
    put(&mut guest, PV, pointer_value(VT_LPWSTR, 0)); // a null string
    assert_eq!(
        invoke(&mut guest, SET_VALUE, store, KEY, PV, 0),
        E_INVALIDARG
    );
    put(&mut guest, PV, scalar(VT_UNKNOWN, &[]));
    invoke_stops(&mut guest, SET_VALUE, store, KEY, PV, 0);
    // The string-name Format ID is reserved by [MS-PROPSTORE].
    put_key(&mut guest, KEY, fmtid_named(), 1);
    put(&mut guest, PV, scalar(VT_UI4, &1u32.to_le_bytes()));
    assert_eq!(
        invoke(&mut guest, SET_VALUE, store, KEY, PV, 0),
        E_INVALIDARG
    );

    // IPropertyStoreCapabilities and the read-only flag.
    put_key(&mut guest, KEY, fmtid_summary(), 3);
    assert_eq!(
        invoke(&mut guest, IS_WRITABLE, capabilities, KEY, 0, 0),
        S_OK
    );
    assert_eq!(
        invoke(&mut guest, IS_WRITABLE, capabilities, 0, 0, 0),
        E_POINTER
    );
    assert_eq!(invoke(&mut guest, SET_FLAGS, persist, 1, 0, 0), S_OK); // FPSPS_READONLY
    assert_eq!(
        invoke(&mut guest, IS_WRITABLE, capabilities, KEY, 0, 0),
        S_FALSE
    );
    assert_eq!(
        set_value(&mut guest, store, 3, scalar(VT_UI4, &1u32.to_le_bytes())),
        STG_E_ACCESSDENIED
    );
    assert_eq!(
        invoke(&mut guest, COMMIT, store, 0, 0, 0),
        STG_E_ACCESSDENIED
    );
    // Reading still works, and the refused write changed nothing.
    assert_eq!(get_value(&mut guest, store, 3), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_LPWSTR);
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    assert_eq!(invoke(&mut guest, SET_FLAGS, persist, 0, 0, 0), S_OK);
    assert_eq!(invoke(&mut guest, SET_FLAGS, persist, 2, 0, 0), S_OK); // dirty-tracking bit
    assert_eq!(
        invoke(&mut guest, SET_FLAGS, persist, 4, 0, 0),
        E_INVALIDARG
    );
    assert_eq!(invoke(&mut guest, SET_FLAGS, persist, 0, 0, 0), S_OK);
    assert_eq!(
        invoke(&mut guest, IS_WRITABLE, capabilities, KEY, 0, 0),
        S_OK
    );

    // INamedPropertyStore is a separate namespace.
    assert_eq!(invoke(&mut guest, NAME_COUNT, named, OUT, 0, 0), S_OK);
    assert_eq!(guest.u32_at(OUT), 0);
    write(&mut guest, TEXT, &wide("Alpha"));
    put(&mut guest, PV, scalar(VT_UI4, &5u32.to_le_bytes()));
    assert_eq!(invoke(&mut guest, SET_NAMED, named, TEXT, PV, 0), S_OK);
    write(&mut guest, TEXT, &wide("Beta"));
    let beta = alloc_wide(&mut guest, "second");
    put(&mut guest, PV, pointer_value(VT_LPWSTR, beta));
    assert_eq!(invoke(&mut guest, SET_NAMED, named, TEXT, PV, 0), S_OK);
    assert_eq!(invoke(&mut guest, NAME_COUNT, named, OUT, 0, 0), S_OK);
    assert_eq!(guest.u32_at(OUT), 2);
    // GetCount still counts only the keyed properties.
    assert_eq!(invoke(&mut guest, GET_COUNT, store, OUT, 0, 0), S_OK);
    assert_eq!(guest.u32_at(OUT), 4);
    let mut names = Vec::new();
    for index in 0..2u64 {
        assert_eq!(invoke(&mut guest, NAME_AT, named, index, OUT, 0), S_OK);
        let name = guest.u64_at(OUT);
        names.push(read_bstr(&mut guest, name));
        guest.call("SysFreeString", &[name]);
    }
    names.sort();
    assert_eq!(names, ["Alpha", "Beta"]);
    guest.memory.write_u64(OUT, 0x99).unwrap();
    assert_eq!(invoke(&mut guest, NAME_AT, named, 2, OUT, 0), E_INVALIDARG);
    assert_eq!(guest.u64_at(OUT), 0);
    write(&mut guest, TEXT, &wide("Alpha"));
    put(&mut guest, PV_OUT, [0xAA; 24]);
    assert_eq!(invoke(&mut guest, GET_NAMED, named, TEXT, PV_OUT, 0), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_UI4);
    assert_eq!(guest.u32_at(PV_OUT + 8), 5);
    write(&mut guest, TEXT, &wide("Beta"));
    assert_eq!(invoke(&mut guest, GET_NAMED, named, TEXT, PV_OUT, 0), S_OK);
    assert_eq!(read_wide(&guest, word_at(&guest, PV_OUT)), "second");
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    // Names are compared exactly, so a different case is a different name.
    write(&mut guest, TEXT, &wide("alpha"));
    assert_eq!(invoke(&mut guest, GET_NAMED, named, TEXT, PV_OUT, 0), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_EMPTY);
    // An empty name and a null pointer are refused; VT_EMPTY removes.
    write(&mut guest, TEXT, &wide(""));
    assert_eq!(
        invoke(&mut guest, SET_NAMED, named, TEXT, PV, 0),
        E_INVALIDARG
    );
    assert_eq!(
        invoke(&mut guest, GET_NAMED, named, TEXT, PV_OUT, 0),
        E_INVALIDARG
    );
    assert_eq!(invoke(&mut guest, SET_NAMED, named, 0, PV, 0), E_POINTER);
    write(&mut guest, TEXT, &wide("Alpha"));
    put(&mut guest, PV, scalar(VT_EMPTY, &[]));
    assert_eq!(invoke(&mut guest, SET_NAMED, named, TEXT, PV, 0), S_OK);
    assert_eq!(invoke(&mut guest, NAME_COUNT, named, OUT, 0, 0), S_OK);
    assert_eq!(guest.u32_at(OUT), 1);

    // Release every reference (creation plus three QueryInterface calls).
    for view in [capabilities, named, persist, store] {
        invoke(&mut guest, RELEASE, view, 0, 0, 0);
    }
    invoke_stops(&mut guest, GET_COUNT, store, OUT, 0, 0);
}

// ---------------------------------------------------------------------------
// Serialized property storage
// ---------------------------------------------------------------------------

/// The 53 bytes `GetPropertyStorage` must write for one `VT_UI4` property of
/// value 7 under `PKEY_Title`'s Format ID with pid 2, worked out from
/// `[MS-PROPSTORE]` sections 2.1 to 2.3.2 and `[MS-OLEPS]` 2.15:
///
/// - Store Size 49: the bytes that follow it.
/// - Serialized Property Storage, 45 bytes: Storage Size 45, Version `1SPS`,
///   Format ID, one integer-named value (Value Size 17 = 4 + 4 + 1 + the
///   eight-byte TypedPropertyValue; Id 2; Reserved 0; type 0x0013, padding 0;
///   value 7), the terminating Value Size 0.
/// - The terminating Storage Size 0.
fn expected_store_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&49u32.to_le_bytes());
    bytes.extend_from_slice(&45u32.to_le_bytes());
    bytes.extend_from_slice(b"1SPS");
    bytes.extend_from_slice(&fmtid_summary());
    bytes.extend_from_slice(&17u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.push(0);
    bytes.extend_from_slice(&[0x13, 0x00, 0x00, 0x00]);
    bytes.extend_from_slice(&7u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(bytes.len(), 53);
    bytes
}

fn export_storage(guest: &mut Guest, persist: u64) -> (u64, u32) {
    assert_eq!(invoke(guest, GET_STORAGE, persist, OUT, OUT2, 0), S_OK);
    (guest.u64_at(OUT), guest.u32_at(OUT2))
}

#[test]
fn serialized_storage_round_trips_and_refuses_damage() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let store = create_store(&mut guest, iid_store());
    let persist = query_ok(&mut guest, store, iid_persist());
    let named = query_ok(&mut guest, store, iid_named());

    // An empty store exports the four bytes of its terminator behind a size.
    let (empty, empty_size) = export_storage(&mut guest, persist);
    assert_eq!(
        read(&guest, empty, empty_size as usize),
        [4, 0, 0, 0, 0, 0, 0, 0]
    );
    guest.call("CoTaskMemFree", &[empty]);

    assert_eq!(
        set_value(&mut guest, store, 2, scalar(VT_UI4, &7u32.to_le_bytes())),
        S_OK
    );
    let (buffer, size) = export_storage(&mut guest, persist);
    assert_eq!(size, 53);
    let expected = expected_store_bytes();
    assert_eq!(read(&guest, buffer, 53), expected);

    // PSGetPropertyFromPropertyStorage reads one property of the buffer.
    put_key(&mut guest, KEY, fmtid_summary(), 2);
    put(&mut guest, PV_OUT, [0xAA; 24]);
    assert_eq!(
        guest.call(
            "PSGetPropertyFromPropertyStorage",
            &[buffer, 53, KEY, PV_OUT]
        ),
        S_OK
    );
    assert_eq!(vt_at(&guest, PV_OUT), VT_UI4);
    assert_eq!(guest.u32_at(PV_OUT + 8), 7);
    put_key(&mut guest, KEY, fmtid_summary(), 3);
    assert_eq!(
        guest.call(
            "PSGetPropertyFromPropertyStorage",
            &[buffer, 53, KEY, PV_OUT]
        ),
        S_OK
    );
    assert_eq!(
        read(&guest, PV_OUT, 24),
        vec![0; 24],
        "a missing property is VT_EMPTY"
    );

    // A second store initialized from the buffer reads the same value, and
    // the initialization replaces whatever it held.
    let other = create_store(&mut guest, iid_store());
    let other_persist = query_ok(&mut guest, other, iid_persist());
    assert_eq!(
        set_value(&mut guest, other, 9, scalar(VT_UI4, &1u32.to_le_bytes())),
        S_OK
    );
    assert_eq!(
        invoke(&mut guest, SET_STORAGE, other_persist, buffer, 53, 0),
        S_OK
    );
    assert_eq!(get_value(&mut guest, other, 2), S_OK);
    assert_eq!(guest.u32_at(PV_OUT + 8), 7);
    assert_eq!(get_value(&mut guest, other, 9), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_EMPTY);
    assert_eq!(invoke(&mut guest, GET_COUNT, other, OUT, 0, 0), S_OK);
    assert_eq!(guest.u32_at(OUT), 1);

    // The buffer is a task-allocator block the caller frees.
    guest.call("CoTaskMemFree", &[buffer]);
    invoke_stops_free(&mut guest, buffer);

    // Strings, named properties and the other typed values survive a round
    // trip through the codec.
    let text = alloc_wide(&mut guest, "héllo wörld");
    assert_eq!(
        set_value(&mut guest, store, 3, pointer_value(VT_LPWSTR, text)),
        S_OK
    );
    let numbers = alloc_bytes(
        &mut guest,
        &[1u32, 2, 3]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        set_value(
            &mut guest,
            store,
            4,
            counted(VT_VECTOR | VT_UI4, 3, numbers)
        ),
        S_OK
    );
    write(&mut guest, TEXT, &wide("Alpha"));
    put(&mut guest, PV, scalar(VT_I8, &(-9i64).to_le_bytes()));
    assert_eq!(invoke(&mut guest, SET_NAMED, named, TEXT, PV, 0), S_OK);
    let (buffer, size) = export_storage(&mut guest, persist);
    let third = create_store(&mut guest, iid_store());
    let third_persist = query_ok(&mut guest, third, iid_persist());
    let third_named = query_ok(&mut guest, third, iid_named());
    assert_eq!(
        invoke(
            &mut guest,
            SET_STORAGE,
            third_persist,
            buffer,
            u64::from(size),
            0
        ),
        S_OK
    );
    assert_eq!(get_value(&mut guest, third, 3), S_OK);
    assert_eq!(read_wide(&guest, word_at(&guest, PV_OUT)), "héllo wörld");
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    assert_eq!(get_value(&mut guest, third, 4), S_OK);
    assert_eq!(count_at(&guest, PV_OUT), 3);
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    write(&mut guest, TEXT, &wide("Alpha"));
    assert_eq!(
        invoke(&mut guest, GET_NAMED, third_named, TEXT, PV_OUT, 0),
        S_OK
    );
    assert_eq!(vt_at(&guest, PV_OUT), VT_I8);
    assert_eq!(guest.u64_at(PV_OUT + 8) as i64, -9);

    // Every proper prefix of the 53-byte buffer is refused, and so is a cb of
    // zero or a null pointer.
    let valid = alloc_bytes(&mut guest, &expected);
    for length in 1..53u64 {
        assert_eq!(
            invoke(&mut guest, SET_STORAGE, other_persist, valid, length, 0),
            STG_E_INVALIDHEADER,
            "prefix of {length} bytes"
        );
        assert_eq!(
            guest.call(
                "PSGetPropertyFromPropertyStorage",
                &[valid, length, KEY, PV_OUT]
            ),
            STG_E_INVALIDHEADER,
            "prefix of {length} bytes"
        );
    }
    assert_eq!(
        invoke(&mut guest, SET_STORAGE, other_persist, valid, 0, 0),
        E_INVALIDARG
    );
    assert_eq!(
        invoke(&mut guest, SET_STORAGE, other_persist, 0, 53, 0),
        E_INVALIDARG
    );
    assert_eq!(
        guest.call("PSGetPropertyFromPropertyStorage", &[valid, 0, KEY, PV_OUT]),
        E_INVALIDARG
    );
    assert_eq!(
        guest.call("PSGetPropertyFromPropertyStorage", &[0, 53, KEY, PV_OUT]),
        E_INVALIDARG
    );
    // A refused buffer leaves the store as it was.
    assert_eq!(get_value(&mut guest, other, 2), S_OK);
    assert_eq!(guest.u32_at(PV_OUT + 8), 7);

    // Flipping any single byte never stops the guest: the result is a typed
    // refusal or a successful decode of a different, valid buffer.
    for index in 0..53u64 {
        let original = guest.memory.read_u8(valid + index).unwrap();
        for flip in [0x01, 0x80, 0xFF] {
            guest
                .memory
                .write_u8(valid + index, original ^ flip)
                .unwrap();
            let hr = invoke(&mut guest, SET_STORAGE, other_persist, valid, 53, 0);
            assert!(
                [S_OK, STG_E_INVALIDHEADER, E_NOTIMPL, E_OUTOFMEMORY].contains(&hr),
                "byte {index} ^ {flip:#x}: {hr:#x}"
            );
        }
        guest.memory.write_u8(valid + index, original).unwrap();
    }

    // Sizes that overflow what the buffer holds are refused without
    // allocating: a Storage Size of 0xFFFFFFFF, and a VT_VECTOR|VT_I4 whose
    // count claims four billion elements.
    let mut overflow = expected.clone();
    overflow[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    write(&mut guest, valid, &overflow);
    assert_eq!(
        invoke(&mut guest, SET_STORAGE, other_persist, valid, 53, 0),
        STG_E_INVALIDHEADER
    );
    let mut huge = Vec::new();
    huge.extend_from_slice(&49u32.to_le_bytes()); // Storage Size
    huge.extend_from_slice(b"1SPS");
    huge.extend_from_slice(&fmtid_summary());
    huge.extend_from_slice(&21u32.to_le_bytes()); // Value Size: 9 + 4 + 4 + 4
    huge.extend_from_slice(&2u32.to_le_bytes());
    huge.push(0);
    huge.extend_from_slice(&[0x03, 0x10, 0x00, 0x00]); // VT_VECTOR | VT_I4
    huge.extend_from_slice(&u32::MAX.to_le_bytes()); // count
    huge.extend_from_slice(&0u32.to_le_bytes()); // terminal Value Size
    huge.extend_from_slice(&0u32.to_le_bytes()); // terminal Storage Size
    let huge_pointer = alloc_bytes(&mut guest, &huge);
    let hr = invoke(
        &mut guest,
        SET_STORAGE,
        other_persist,
        huge_pointer,
        huge.len() as u64,
        0,
    );
    assert!(
        [STG_E_INVALIDHEADER, E_OUTOFMEMORY].contains(&hr),
        "{hr:#x}"
    );

    // A deterministic mutation campaign over valid buffers: random flips and
    // random lengths must always return, never stop the guest.
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..400 {
        let mut bytes = expected.clone();
        for _ in 0..1 + next() % 4 {
            let at = (next() % 53) as usize;
            bytes[at] = next() as u8;
        }
        let length = if round % 5 == 0 {
            (next() % 60) as usize
        } else {
            53
        };
        let length = length.max(1);
        bytes.resize(length.max(bytes.len()), 0);
        write(&mut guest, valid, &bytes);
        let hr = invoke(
            &mut guest,
            SET_STORAGE,
            other_persist,
            valid,
            length as u64,
            0,
        );
        assert!(
            [S_OK, STG_E_INVALIDHEADER, E_NOTIMPL, E_OUTOFMEMORY].contains(&hr),
            "round {round}: {hr:#x}"
        );
        let hr = guest.call(
            "PSGetPropertyFromPropertyStorage",
            &[valid, length as u64, KEY, PV_OUT],
        );
        assert!(
            [S_OK, STG_E_INVALIDHEADER, E_NOTIMPL, E_OUTOFMEMORY].contains(&hr),
            "round {round}: {hr:#x}"
        );
        if hr == S_OK {
            guest.call("PropVariantClear", &[PV_OUT]);
        }
    }

    // A read-only store refuses a new storage.
    write(&mut guest, valid, &expected);
    assert_eq!(invoke(&mut guest, SET_FLAGS, other_persist, 1, 0, 0), S_OK);
    assert_eq!(
        invoke(&mut guest, SET_STORAGE, other_persist, valid, 53, 0),
        STG_E_ACCESSDENIED
    );
    // Null arguments of GetPropertyStorage.
    assert_eq!(
        invoke(&mut guest, GET_STORAGE, persist, 0, OUT2, 0),
        E_POINTER
    );
    assert_eq!(
        invoke(&mut guest, GET_STORAGE, persist, OUT, 0, 0),
        E_POINTER
    );
}

/// `CoTaskMemFree` of a block already freed stops the guest.
fn invoke_stops_free(guest: &mut Guest, pointer: u64) {
    guest.fails("CoTaskMemFree", &[pointer]);
}

// ---------------------------------------------------------------------------
// PropVariantCopy and PropVariantClear
// ---------------------------------------------------------------------------

#[test]
fn prop_variant_copy_is_deep_for_owned_types() {
    let mut guest = Guest::new(IMPORTS, &routines());

    // Scalars copy bit for bit, reserved words included as zero.
    for (vt, bytes) in [
        (VT_EMPTY, vec![]),
        (VT_NULL, vec![]),
        (VT_I4, (-5i32).to_le_bytes().to_vec()),
        (VT_UI8, u64::MAX.to_le_bytes().to_vec()),
        (VT_R8, 2.5f64.to_bits().to_le_bytes().to_vec()),
        (VT_BOOL, vec![0xff, 0xff]),
        (
            VT_FILETIME,
            128_146_320_000_000_000u64.to_le_bytes().to_vec(),
        ),
    ] {
        put(&mut guest, PV, scalar(vt, &bytes));
        put(&mut guest, PV_OUT, [0xAA; 24]);
        assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
        assert_eq!(read(&guest, PV_OUT, 24), read(&guest, PV, 24), "vt {vt}");
    }

    // LPWSTR: the copy has its own memory.
    let source = alloc_wide(&mut guest, "Hello");
    put(&mut guest, PV, pointer_value(VT_LPWSTR, source));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    let copy = word_at(&guest, PV_OUT);
    assert_eq!(vt_at(&guest, PV_OUT), VT_LPWSTR);
    assert_ne!(copy, source);
    write(&mut guest, source, &wide("XXXXX"));
    assert_eq!(read_wide(&guest, copy), "Hello");
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    guest.fails("CoTaskMemFree", &[copy]); // already released by the clear

    // LPSTR, CLSID, BLOB.
    let narrow = alloc_bytes(&mut guest, b"ansi\0");
    put(&mut guest, PV, pointer_value(VT_LPSTR, narrow));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    assert_ne!(word_at(&guest, PV_OUT), narrow);
    assert_eq!(read_narrow(&guest, word_at(&guest, PV_OUT)), b"ansi");
    guest.call("PropVariantClear", &[PV_OUT]);
    let class = alloc_bytes(&mut guest, &fmtid_summary());
    put(&mut guest, PV, pointer_value(VT_CLSID, class));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    assert_ne!(word_at(&guest, PV_OUT), class);
    assert_eq!(read(&guest, word_at(&guest, PV_OUT), 16), fmtid_summary());
    guest.call("PropVariantClear", &[PV_OUT]);
    let blob = alloc_bytes(&mut guest, &[9, 8, 7]);
    put(&mut guest, PV, counted(VT_BLOB, 3, blob));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    assert_eq!(count_at(&guest, PV_OUT), 3);
    assert_ne!(elements_at(&guest, PV_OUT), blob);
    assert_eq!(read(&guest, elements_at(&guest, PV_OUT), 3), [9, 8, 7]);
    guest.call("PropVariantClear", &[PV_OUT]);
    // An empty blob copies without allocating.
    put(&mut guest, PV, counted(VT_BLOB, 0, 0));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    assert_eq!(elements_at(&guest, PV_OUT), 0);

    // BSTR comes from the Automation allocator and is copied.
    let text = bstr(&mut guest, "bstr");
    put(&mut guest, PV, pointer_value(VT_BSTR, text));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    let text_copy = word_at(&guest, PV_OUT);
    assert_ne!(text_copy, text);
    assert_eq!(read_bstr(&mut guest, text_copy), "bstr");
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    assert_eq!(guest.call("SysStringLen", &[text_copy]), 0, "released");
    assert_eq!(
        guest.call("SysStringLen", &[text]),
        4,
        "the source is untouched"
    );
    // A null BSTR is the empty string and copies to an allocated one.
    put(&mut guest, PV, pointer_value(VT_BSTR, 0));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    assert_ne!(word_at(&guest, PV_OUT), 0);
    assert_eq!(read_bstr_in(&mut guest, PV_OUT), "");
    guest.call("PropVariantClear", &[PV_OUT]);

    // Vectors: numbers, strings and BSTRs are all deep.
    let numbers = alloc_bytes(
        &mut guest,
        &[7u32, 8, 9]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    put(&mut guest, PV, counted(VT_VECTOR | VT_UI4, 3, numbers));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    let copied = elements_at(&guest, PV_OUT);
    assert_ne!(copied, numbers);
    assert_eq!(
        read(&guest, copied, 12),
        [7u32, 8, 9]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    );
    guest.call("PropVariantClear", &[PV_OUT]);
    guest.fails("CoTaskMemFree", &[copied]);

    let first = alloc_wide(&mut guest, "one");
    let second = alloc_wide(&mut guest, "two");
    let block = alloc_bytes(
        &mut guest,
        &[first, second]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    put(&mut guest, PV, counted(VT_VECTOR | VT_LPWSTR, 2, block));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    let copy_block = elements_at(&guest, PV_OUT);
    assert_ne!(copy_block, block);
    let (copy_first, copy_second) = (guest.u64_at(copy_block), guest.u64_at(copy_block + 8));
    assert!(copy_first != first && copy_second != second);
    write(&mut guest, first, &wide("XXX"));
    assert_eq!(read_wide(&guest, copy_first), "one");
    assert_eq!(read_wide(&guest, copy_second), "two");
    guest.call("PropVariantClear", &[PV_OUT]);
    for freed in [copy_block, copy_first, copy_second] {
        guest.fails("CoTaskMemFree", &[freed]);
    }
    // The source vector still owns its strings.
    assert_eq!(read_wide(&guest, second), "two");

    let (b1, b2) = (bstr(&mut guest, "alpha"), bstr(&mut guest, "beta"));
    let block = alloc_bytes(
        &mut guest,
        &[b1, b2]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    put(&mut guest, PV, counted(VT_VECTOR | VT_BSTR, 2, block));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    let copy_block = elements_at(&guest, PV_OUT);
    let (c1, c2) = (guest.u64_at(copy_block), guest.u64_at(copy_block + 8));
    assert!(c1 != b1 && c2 != b2);
    assert_eq!(read_bstr(&mut guest, c1), "alpha");
    assert_eq!(read_bstr(&mut guest, c2), "beta");
    guest.call("PropVariantClear", &[PV_OUT]);
    assert_eq!(guest.call("SysStringLen", &[c1]), 0);
    assert_eq!(guest.call("SysStringLen", &[b1]), 5);

    // An empty vector has no element block.
    put(&mut guest, PV, counted(VT_VECTOR | VT_I4, 0, 0));
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_VECTOR | VT_I4);
    assert_eq!(count_at(&guest, PV_OUT), 0);
    assert_eq!(elements_at(&guest, PV_OUT), 0);
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);

    // Malformed values answer E_INVALIDARG and leave VT_EMPTY behind.
    for bad in [
        pointer_value(VT_LPWSTR, 0),
        pointer_value(VT_LPSTR, 0),
        pointer_value(VT_CLSID, 0),
        counted(VT_BLOB, 4, 0),
        counted(VT_VECTOR | VT_I4, 2, 0),
    ] {
        put(&mut guest, PV, bad);
        put(&mut guest, PV_OUT, [0xAA; 24]);
        assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, PV]), E_INVALIDARG);
        assert_eq!(read(&guest, PV_OUT, 24), vec![0; 24]);
    }
    assert_eq!(guest.call("PropVariantCopy", &[0, PV]), E_INVALIDARG);
    assert_eq!(guest.call("PropVariantCopy", &[PV_OUT, 0]), E_INVALIDARG);

    // Forms outside the model stop the guest instead of being guessed at.
    for unmodelled in [
        scalar(VT_UNKNOWN, &[]),
        scalar(VT_ARRAY | VT_I4, &[]),
        scalar(VT_BYREF | VT_I4, &[]),
        counted(VT_VECTOR | 12, 1, 0), // VT_VECTOR | VT_VARIANT
        counted(VT_VECTOR | VT_I4, (1 << 20) + 1, 0),
        counted(VT_BLOB, 17 * 1024 * 1024, 0),
    ] {
        put(&mut guest, PV, unmodelled);
        guest.fails("PropVariantCopy", &[PV_OUT, PV]);
    }
}

#[test]
fn prop_variant_clear_releases_bstr_and_vectors() {
    let mut guest = Guest::new(IMPORTS, &routines());

    let text = bstr(&mut guest, "x");
    assert_eq!(guest.call("SysStringLen", &[text]), 1);
    put(&mut guest, PV, pointer_value(VT_BSTR, text));
    assert_eq!(guest.call("PropVariantClear", &[PV]), S_OK);
    assert_eq!(read(&guest, PV, 24), vec![0; 24]);
    assert_eq!(guest.call("SysStringLen", &[text]), 0, "the BSTR was freed");
    // A null BSTR clears without freeing anything.
    put(&mut guest, PV, pointer_value(VT_BSTR, 0));
    assert_eq!(guest.call("PropVariantClear", &[PV]), S_OK);
    // A BSTR the Automation allocator does not own stops the guest.
    write(&mut guest, BUFFER, &[2, 0, 0, 0, b'h', 0, 0, 0]);
    put(&mut guest, PV, pointer_value(VT_BSTR, BUFFER + 4));
    guest.fails("PropVariantClear", &[PV]);
    assert_eq!(vt_at(&guest, PV), VT_BSTR, "the variant is left alone");

    // A numeric vector: the element block is released.
    let numbers = alloc_bytes(&mut guest, &[1, 0, 0, 0, 2, 0, 0, 0]);
    put(&mut guest, PV, counted(VT_VECTOR | VT_I4, 2, numbers));
    assert_eq!(guest.call("PropVariantClear", &[PV]), S_OK);
    assert_eq!(read(&guest, PV, 24), vec![0; 24]);
    guest.fails("CoTaskMemFree", &[numbers]);
    // An empty vector clears too.
    put(&mut guest, PV, counted(VT_VECTOR | VT_I4, 0, 0));
    assert_eq!(guest.call("PropVariantClear", &[PV]), S_OK);

    // A string vector: every element and the block.
    let (first, second) = (alloc_wide(&mut guest, "a"), alloc_bytes(&mut guest, b"b\0"));
    let block = alloc_bytes(
        &mut guest,
        &[first, second]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    put(&mut guest, PV, counted(VT_VECTOR | VT_LPSTR, 2, block));
    assert_eq!(guest.call("PropVariantClear", &[PV]), S_OK);
    for freed in [first, second, block] {
        guest.fails("CoTaskMemFree", &[freed]);
    }

    // A BSTR vector frees each BSTR.
    let (b1, b2) = (bstr(&mut guest, "p"), bstr(&mut guest, "qq"));
    let block = alloc_bytes(
        &mut guest,
        &[b1, b2]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    put(&mut guest, PV, counted(VT_VECTOR | VT_BSTR, 2, block));
    assert_eq!(guest.call("PropVariantClear", &[PV]), S_OK);
    assert_eq!(guest.call("SysStringLen", &[b1]), 0);
    assert_eq!(guest.call("SysStringLen", &[b2]), 0);
    guest.fails("CoTaskMemFree", &[block]);

    // All or nothing: a vector with one element the allocator does not own
    // frees none of them.
    let good = alloc_wide(&mut guest, "kept");
    let foreign = BUFFER + 0x100;
    write(&mut guest, foreign, &wide("not owned"));
    let block = alloc_bytes(
        &mut guest,
        &[good, foreign]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    put(&mut guest, PV, counted(VT_VECTOR | VT_LPWSTR, 2, block));
    guest.fails("PropVariantClear", &[PV]);
    assert_eq!(read_wide(&guest, good), "kept");
    guest.call("CoTaskMemFree", &[good]);
    guest.call("CoTaskMemFree", &[block]);

    // A descriptor stored inside its own element block cannot be cleared
    // safely; it is refused and left as it was.
    let block = alloc(&mut guest, 64);
    write(&mut guest, block, &[0u8; 64]);
    put(&mut guest, block, counted(VT_VECTOR | VT_I4, 2, block));
    assert_eq!(guest.call("PropVariantClear", &[block]), E_INVALIDARG);
    assert_eq!(vt_at(&guest, block), VT_VECTOR | VT_I4);
    guest.call("CoTaskMemFree", &[block]);

    // The forms the COM base owns are unchanged, and null still stops.
    let narrow = alloc_bytes(&mut guest, b"z\0");
    put(&mut guest, PV, pointer_value(VT_LPSTR, narrow));
    assert_eq!(guest.call("PropVariantClear", &[PV]), S_OK);
    guest.fails("CoTaskMemFree", &[narrow]);
    guest.fails("PropVariantClear", &[0]);
    put(&mut guest, PV, scalar(VT_UNKNOWN, &[]));
    guest.fails("PropVariantClear", &[PV]);
    put(&mut guest, PV, counted(VT_VECTOR | 12, 0, 0));
    guest.fails("PropVariantClear", &[PV]);
}

// ---------------------------------------------------------------------------
// PropVariantCompareEx
// ---------------------------------------------------------------------------

fn compare(guest: &mut Guest, left: [u8; 24], right: [u8; 24], unit: u64, flags: u64) -> i32 {
    put(guest, PV, left);
    put(guest, PV2, right);
    signed(guest.call("PropVariantCompareEx", &[PV, PV2, unit, flags]))
}
fn compare_stops(guest: &mut Guest, left: [u8; 24], right: [u8; 24], unit: u64, flags: u64) {
    put(guest, PV, left);
    put(guest, PV2, right);
    guest.fails("PropVariantCompareEx", &[PV, PV2, unit, flags]);
}

#[test]
fn prop_variant_compare_orders_documented_cases() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let i4 = |v: i32| scalar(VT_I4, &v.to_le_bytes());
    let u4 = |v: u32| scalar(VT_UI4, &v.to_le_bytes());

    assert_eq!(compare(&mut guest, i4(1), i4(2), 0, 0), -1);
    assert_eq!(compare(&mut guest, i4(2), i4(1), 0, 0), 1);
    assert_eq!(compare(&mut guest, i4(-3), i4(-3), 0, 0), 0);
    // Different numeric types compare by exact value: -1 is less than
    // 4294967295, which a wrapped comparison would call equal.
    assert_eq!(compare(&mut guest, i4(-1), u4(u32::MAX), 0, 0), -1);
    assert_eq!(
        compare(&mut guest, u4(5), scalar(VT_I8, &5i64.to_le_bytes()), 0, 0),
        0
    );
    assert_eq!(
        compare(
            &mut guest,
            scalar(VT_R8, &2.5f64.to_bits().to_le_bytes()),
            i4(2),
            0,
            0
        ),
        1
    );

    // Strings: the default compares numeric runs by value, the ordinal flag by
    // code unit. "file2" before "file10" logically; after it ordinally ('2' is
    // 0x32, '1' is 0x31).
    let a = alloc_wide(&mut guest, "file2");
    let b = alloc_wide(&mut guest, "file10");
    let (sa, sb) = (pointer_value(VT_LPWSTR, a), pointer_value(VT_LPWSTR, b));
    assert_eq!(compare(&mut guest, sa, sb, 0, 0), -1);
    assert_eq!(compare(&mut guest, sa, sb, 0, 0x2), 1); // PVCF_USESTRCMP
    let lower = alloc_wide(&mut guest, "a");
    let upper = alloc_wide(&mut guest, "A");
    let (sl, su) = (
        pointer_value(VT_LPWSTR, lower),
        pointer_value(VT_LPWSTR, upper),
    );
    assert_eq!(compare(&mut guest, sl, su, 0, 0x2), 1); // 0x61 > 0x41
    assert_eq!(compare(&mut guest, sl, su, 0, 0x8), 0); // PVCF_USESTRCMPI
    assert_eq!(compare(&mut guest, sl, sl, 0, 0), 0);

    // VT_EMPTY sorts first unless PVCF_TREATEMPTYASGREATERTHAN is set.
    assert_eq!(compare(&mut guest, scalar(VT_EMPTY, &[]), i4(0), 0, 0), -1);
    assert_eq!(compare(&mut guest, i4(0), scalar(VT_EMPTY, &[]), 0, 0), 1);
    assert_eq!(compare(&mut guest, scalar(VT_EMPTY, &[]), i4(0), 0, 1), 1);
    assert_eq!(compare(&mut guest, i4(0), scalar(VT_EMPTY, &[]), 0, 1), -1);
    assert_eq!(
        compare(
            &mut guest,
            scalar(VT_EMPTY, &[]),
            scalar(VT_EMPTY, &[]),
            0,
            0
        ),
        0
    );

    // Times compare after truncating to the requested unit. The base is
    // 2007/01/30 12:00:00, 128146320000000000 ticks; five seconds later is
    // 50000000 ticks on.
    let base = 128_146_320_000_000_000u64;
    let t0 = scalar(VT_FILETIME, &base.to_le_bytes());
    let t5 = scalar(VT_FILETIME, &(base + 50_000_000).to_le_bytes());
    assert_eq!(compare(&mut guest, t0, t5, 0, 0), -1); // PVCU_DEFAULT
    assert_eq!(compare(&mut guest, t0, t5, 1, 0), -1); // PVCU_SECOND
    assert_eq!(compare(&mut guest, t0, t5, 2, 0), 0); // PVCU_MINUTE
    assert_eq!(compare(&mut guest, t0, t5, 6, 0), 0); // PVCU_YEAR

    // What Learn does not define stops the guest: unknown flags and units,
    // GUIDs and blobs.
    compare_stops(&mut guest, i4(1), i4(1), 0, 0x100);
    compare_stops(&mut guest, i4(1), i4(1), 99, 0);
    compare_stops(&mut guest, i4(1), i4(1), 0, 0x2 | 0x8);
    let class = alloc_bytes(&mut guest, &fmtid_summary());
    compare_stops(
        &mut guest,
        pointer_value(VT_CLSID, class),
        pointer_value(VT_CLSID, class),
        0,
        0,
    );
    let blob = alloc_bytes(&mut guest, &[1]);
    compare_stops(
        &mut guest,
        counted(VT_BLOB, 1, blob),
        counted(VT_BLOB, 1, blob),
        0,
        0,
    );
}

// ---------------------------------------------------------------------------
// PropVariantChangeType and the PropVariantTo* helpers
// ---------------------------------------------------------------------------

fn change(guest: &mut Guest, source: [u8; 24], vt: u16) -> u64 {
    put(guest, PV, source);
    put(guest, PV_OUT, [0xAA; 24]);
    guest.call("PropVariantChangeType", &[PV_OUT, PV, 0, u64::from(vt)])
}

#[test]
fn prop_variant_change_type_converts_and_range_checks() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let i4 = |v: i32| scalar(VT_I4, &v.to_le_bytes());
    let r8 = |v: f64| scalar(VT_R8, &v.to_bits().to_le_bytes());

    // In range, and the destination carries the new type.
    assert_eq!(change(&mut guest, i4(300), VT_UI2), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_UI2);
    assert_eq!(guest.u16_at(PV_OUT + 8), 300);
    // Out of range answers an overflow and leaves VT_EMPTY.
    for (source, vt) in [
        (i4(70_000), VT_UI2),
        (i4(-1), VT_UI4),
        (r8(1e20), VT_I8),
        (r8(f64::NAN), VT_I4),
    ] {
        assert_eq!(change(&mut guest, source, vt), DISP_E_OVERFLOW);
        assert_eq!(read(&guest, PV_OUT, 24), vec![0; 24]);
    }
    // Reals round to the nearest integer, ties to even.
    for (value, expected) in [(2.5, 2), (3.5, 4), (-2.5, -2), (2.4, 2), (2.6, 3)] {
        assert_eq!(change(&mut guest, r8(value), VT_I4), S_OK);
        assert_eq!(guest.u32_at(PV_OUT + 8) as i32, expected, "{value}");
    }
    // Strings parse as numbers; other text is a mismatch.
    let digits = alloc_wide(&mut guest, "123");
    assert_eq!(
        change(&mut guest, pointer_value(VT_LPWSTR, digits), VT_I4),
        S_OK
    );
    assert_eq!(guest.u32_at(PV_OUT + 8), 123);
    let words = alloc_wide(&mut guest, "abc");
    assert_eq!(
        change(&mut guest, pointer_value(VT_LPWSTR, words), VT_I4),
        DISP_E_TYPEMISMATCH
    );
    // Numbers format as text the caller owns.
    assert_eq!(change(&mut guest, i4(-17), VT_LPWSTR), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_LPWSTR);
    assert_eq!(read_wide(&guest, word_at(&guest, PV_OUT)), "-17");
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    assert_eq!(
        change(&mut guest, scalar(VT_BOOL, &[0xff, 0xff]), VT_LPWSTR),
        S_OK
    );
    assert_eq!(read_wide(&guest, word_at(&guest, PV_OUT)), "True");
    guest.call("PropVariantClear", &[PV_OUT]);
    let truth = alloc_wide(&mut guest, "true");
    assert_eq!(
        change(&mut guest, pointer_value(VT_LPWSTR, truth), VT_BOOL),
        S_OK
    );
    assert_eq!(guest.u16_at(PV_OUT + 8), 0xffff);
    assert_eq!(change(&mut guest, i4(0), VT_BOOL), S_OK);
    assert_eq!(guest.u16_at(PV_OUT + 8), 0);

    // FILETIME and its canonical text, 2007/01/30:12:00:00.000.
    let base = 128_146_320_000_000_000u64;
    assert_eq!(
        change(
            &mut guest,
            scalar(VT_FILETIME, &base.to_le_bytes()),
            VT_LPWSTR
        ),
        S_OK
    );
    assert_eq!(
        read_wide(&guest, word_at(&guest, PV_OUT)),
        "2007/01/30:12:00:00.000"
    );
    let text = word_at(&guest, PV_OUT);
    assert_eq!(
        change(&mut guest, pointer_value(VT_LPWSTR, text), VT_FILETIME),
        S_OK
    );
    assert_eq!(guest.u64_at(PV_OUT + 8), base);
    // FILETIME to DATE: 39112.5 days after 1899-12-30.
    assert_eq!(
        change(
            &mut guest,
            scalar(VT_FILETIME, &base.to_le_bytes()),
            VT_DATE
        ),
        S_OK
    );
    assert_eq!(f64::from_bits(guest.u64_at(PV_OUT + 8)), 39_112.5);
    // A single-element vector reads as its element; a longer one does not.
    let one = alloc_bytes(&mut guest, &9i32.to_le_bytes());
    assert_eq!(
        change(&mut guest, counted(VT_VECTOR | VT_I4, 1, one), VT_I4),
        S_OK
    );
    assert_eq!(guest.u32_at(PV_OUT + 8), 9);
    let two = alloc_bytes(&mut guest, &[1, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(
        change(&mut guest, counted(VT_VECTOR | VT_I4, 2, two), VT_I4),
        DISP_E_TYPEMISMATCH
    );
    // VT_EMPTY reads as the zero of the destination type.
    assert_eq!(change(&mut guest, scalar(VT_EMPTY, &[]), VT_I4), S_OK);
    assert_eq!(guest.u32_at(PV_OUT + 8), 0);

    // A same-type conversion is a deep copy.
    assert_eq!(
        change(&mut guest, pointer_value(VT_LPWSTR, words), VT_LPWSTR),
        S_OK
    );
    assert_ne!(word_at(&guest, PV_OUT), words);
    assert_eq!(read_wide(&guest, word_at(&guest, PV_OUT)), "abc");
    guest.call("PropVariantClear", &[PV_OUT]);

    // Unknown target types, in place conversion and refusals.
    assert_eq!(change(&mut guest, i4(1), 0x7fff), DISP_E_BADVARTYPE);
    assert_eq!(
        change(&mut guest, i4(1), VT_VECTOR | VT_I4),
        DISP_E_BADVARTYPE
    );
    assert_eq!(change(&mut guest, i4(1), VT_CLSID), DISP_E_TYPEMISMATCH);
    let inplace = alloc_wide(&mut guest, "77");
    put(&mut guest, PV, pointer_value(VT_LPWSTR, inplace));
    assert_eq!(
        guest.call("PropVariantChangeType", &[PV, PV, 0, u64::from(VT_I4)]),
        S_OK
    );
    assert_eq!(vt_at(&guest, PV), VT_I4);
    assert_eq!(guest.u32_at(PV + 8), 77);
    guest.fails("CoTaskMemFree", &[inplace]); // released by the in-place conversion
    assert_eq!(
        guest.call("PropVariantChangeType", &[0, PV, 0, 3]),
        E_INVALIDARG
    );
    assert_eq!(
        guest.call("PropVariantChangeType", &[PV_OUT, 0, 0, 3]),
        E_INVALIDARG
    );
    // Flags other than PVCHF_DEFAULT are not modelled.
    put(&mut guest, PV, i4(1));
    guest.fails("PropVariantChangeType", &[PV_OUT, PV, 1, u64::from(VT_I4)]);
}

#[test]
fn prop_variant_to_scalars_coerce_and_zero_on_failure() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let i4 = |v: i32| scalar(VT_I4, &v.to_le_bytes());
    let r8 = |v: f64| scalar(VT_R8, &v.to_bits().to_le_bytes());

    // PropVariantToInt32.
    put(&mut guest, PV, i4(-5));
    guest.memory.write_u32(OUT, 0xAAAA_AAAA).unwrap();
    assert_eq!(guest.call("PropVariantToInt32", &[PV, OUT]), S_OK);
    assert_eq!(guest.u32_at(OUT) as i32, -5);
    let digits = alloc_wide(&mut guest, "42");
    put(&mut guest, PV, pointer_value(VT_LPWSTR, digits));
    assert_eq!(guest.call("PropVariantToInt32", &[PV, OUT]), S_OK);
    assert_eq!(guest.u32_at(OUT), 42);
    put(&mut guest, PV, r8(-2.5));
    assert_eq!(guest.call("PropVariantToInt32", &[PV, OUT]), S_OK);
    assert_eq!(guest.u32_at(OUT) as i32, -2);
    // A value that does not fit zeroes the output and reports the overflow.
    put(
        &mut guest,
        PV,
        scalar(VT_UI4, &3_000_000_000u32.to_le_bytes()),
    );
    guest.memory.write_u32(OUT, 0xAAAA_AAAA).unwrap();
    assert_eq!(
        guest.call("PropVariantToInt32", &[PV, OUT]),
        DISP_E_OVERFLOW
    );
    assert_eq!(guest.u32_at(OUT), 0);
    // Only four bytes of the output are written.
    guest.memory.write_u64(OUT, u64::MAX).unwrap();
    put(&mut guest, PV, i4(1));
    assert_eq!(guest.call("PropVariantToInt32", &[PV, OUT]), S_OK);
    assert_eq!(guest.u64_at(OUT), 0xFFFF_FFFF_0000_0001);

    // PropVariantToUInt32.
    put(&mut guest, PV, scalar(VT_I8, &(-1i64).to_le_bytes()));
    assert_eq!(
        guest.call("PropVariantToUInt32", &[PV, OUT]),
        DISP_E_OVERFLOW
    );
    put(
        &mut guest,
        PV,
        scalar(VT_UI8, &u64::from(u32::MAX).to_le_bytes()),
    );
    assert_eq!(guest.call("PropVariantToUInt32", &[PV, OUT]), S_OK);
    assert_eq!(guest.u32_at(OUT), u32::MAX);

    // PropVariantToInt64.
    put(&mut guest, PV, scalar(VT_UI8, &(1u64 << 63).to_le_bytes()));
    assert_eq!(
        guest.call("PropVariantToInt64", &[PV, OUT]),
        DISP_E_OVERFLOW
    );
    assert_eq!(guest.u64_at(OUT), 0);
    put(&mut guest, PV, i4(-1));
    assert_eq!(guest.call("PropVariantToInt64", &[PV, OUT]), S_OK);
    assert_eq!(guest.u64_at(OUT) as i64, -1);

    // PropVariantToDouble.
    put(&mut guest, PV, i4(7));
    assert_eq!(guest.call("PropVariantToDouble", &[PV, OUT]), S_OK);
    assert_eq!(f64::from_bits(guest.u64_at(OUT)), 7.0);
    let fraction = alloc_wide(&mut guest, "1.5");
    put(&mut guest, PV, pointer_value(VT_LPWSTR, fraction));
    assert_eq!(guest.call("PropVariantToDouble", &[PV, OUT]), S_OK);
    assert_eq!(f64::from_bits(guest.u64_at(OUT)), 1.5);
    let junk = alloc_wide(&mut guest, "x");
    put(&mut guest, PV, pointer_value(VT_LPWSTR, junk));
    assert_eq!(
        guest.call("PropVariantToDouble", &[PV, OUT]),
        DISP_E_TYPEMISMATCH
    );
    assert_eq!(guest.u64_at(OUT), 0);

    // PropVariantToBoolean writes a four-byte BOOL, TRUE being 1.
    for (value, expected) in [
        (i4(5), 1u32),
        (i4(0), 0),
        (scalar(VT_BOOL, &[0xff, 0xff]), 1),
        (scalar(VT_BOOL, &[0, 0]), 0),
        (r8(0.0), 0),
        (r8(0.25), 1),
        (scalar(VT_EMPTY, &[]), 0),
    ] {
        put(&mut guest, PV, value);
        guest.memory.write_u64(OUT, u64::MAX).unwrap();
        assert_eq!(guest.call("PropVariantToBoolean", &[PV, OUT]), S_OK);
        assert_eq!(
            guest.u64_at(OUT),
            0xFFFF_FFFF_0000_0000 | u64::from(expected)
        );
    }
    let falsy = alloc_wide(&mut guest, "false");
    put(&mut guest, PV, pointer_value(VT_LPWSTR, falsy));
    assert_eq!(guest.call("PropVariantToBoolean", &[PV, OUT]), S_OK);
    assert_eq!(guest.u32_at(OUT), 0);
    let blob = alloc_bytes(&mut guest, &[1]);
    put(&mut guest, PV, counted(VT_BLOB, 1, blob));
    assert_eq!(
        guest.call("PropVariantToBoolean", &[PV, OUT]),
        DISP_E_TYPEMISMATCH
    );

    // Null pointers.
    for symbol in [
        "PropVariantToInt32",
        "PropVariantToUInt32",
        "PropVariantToInt64",
        "PropVariantToDouble",
        "PropVariantToBoolean",
    ] {
        assert_eq!(guest.call(symbol, &[0, OUT]), E_INVALIDARG, "{symbol}");
        assert_eq!(guest.call(symbol, &[PV, 0]), E_INVALIDARG, "{symbol}");
    }
}

#[test]
fn prop_variant_to_string_alloc_formats_values() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let text_of = |guest: &mut Guest, value: [u8; 24]| -> (u64, Option<String>) {
        put(guest, PV, value);
        guest.memory.write_u64(OUT, 0x77).unwrap();
        let hr = guest.call("PropVariantToStringAlloc", &[PV, OUT]);
        let pointer = guest.u64_at(OUT);
        if hr == S_OK {
            let text = read_wide(guest, pointer);
            guest.call("CoTaskMemFree", &[pointer]);
            (hr, Some(text))
        } else {
            assert_eq!(pointer, 0, "the output is nulled on failure");
            (hr, None)
        }
    };
    let i4 = |v: i32| scalar(VT_I4, &v.to_le_bytes());

    assert_eq!(text_of(&mut guest, i4(-17)), (S_OK, Some("-17".into())));
    assert_eq!(
        text_of(&mut guest, scalar(VT_BOOL, &[0xff, 0xff])),
        (S_OK, Some("True".into()))
    );
    assert_eq!(
        text_of(&mut guest, scalar(VT_R8, &2.5f64.to_bits().to_le_bytes())),
        (S_OK, Some("2.5".into()))
    );
    assert_eq!(
        text_of(&mut guest, scalar(VT_EMPTY, &[])),
        (S_OK, Some(String::new()))
    );
    let base = 128_146_320_000_000_000u64;
    assert_eq!(
        text_of(&mut guest, scalar(VT_FILETIME, &base.to_le_bytes())),
        (S_OK, Some("2007/01/30:12:00:00.000".into()))
    );
    let word = alloc_wide(&mut guest, "abc");
    assert_eq!(
        text_of(&mut guest, pointer_value(VT_LPWSTR, word)),
        (S_OK, Some("abc".into()))
    );
    // A vector joins its elements with "; ".
    let (a, b) = (alloc_wide(&mut guest, "a"), alloc_wide(&mut guest, "b"));
    let block = alloc_bytes(
        &mut guest,
        &[a, b]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        text_of(&mut guest, counted(VT_VECTOR | VT_LPWSTR, 2, block)),
        (S_OK, Some("a; b".into()))
    );
    let numbers = alloc_bytes(
        &mut guest,
        &[1i32, 2, 3]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        text_of(&mut guest, counted(VT_VECTOR | VT_I4, 3, numbers)),
        (S_OK, Some("1; 2; 3".into()))
    );
    // Blobs and nulls have no text form.
    let blob = alloc_bytes(&mut guest, &[1]);
    assert_eq!(
        text_of(&mut guest, counted(VT_BLOB, 1, blob)),
        (DISP_E_TYPEMISMATCH, None)
    );
    assert_eq!(
        text_of(&mut guest, scalar(VT_NULL, &[])),
        (DISP_E_TYPEMISMATCH, None)
    );
    assert_eq!(
        guest.call("PropVariantToStringAlloc", &[0, OUT]),
        E_INVALIDARG
    );
    assert_eq!(
        guest.call("PropVariantToStringAlloc", &[PV, 0]),
        E_INVALIDARG
    );
}

// ---------------------------------------------------------------------------
// Initializers and SHStrDupW
// ---------------------------------------------------------------------------

#[test]
fn vector_initializers_build_owned_vectors() {
    let mut guest = Guest::new(IMPORTS, &routines());

    let source = alloc_bytes(
        &mut guest,
        &[10i32, -20, 30]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        guest.call("InitPropVariantFromInt32Vector", &[source, 3, PV_OUT]),
        S_OK
    );
    assert_eq!(vt_at(&guest, PV_OUT), VT_VECTOR | VT_I4);
    assert_eq!(count_at(&guest, PV_OUT), 3);
    let copy = elements_at(&guest, PV_OUT);
    assert_ne!(copy, source);
    write(&mut guest, source, &[0xEE; 12]);
    assert_eq!(
        read(&guest, copy, 12),
        [10i32, -20, 30]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    );
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    guest.fails("CoTaskMemFree", &[copy]);
    // Zero elements need no array.
    assert_eq!(
        guest.call("InitPropVariantFromInt32Vector", &[0, 0, PV_OUT]),
        S_OK
    );
    assert_eq!(vt_at(&guest, PV_OUT), VT_VECTOR | VT_I4);
    assert_eq!(count_at(&guest, PV_OUT), 0);
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    assert_eq!(
        guest.call("InitPropVariantFromInt32Vector", &[0, 1, PV_OUT]),
        E_INVALIDARG
    );
    assert_eq!(
        guest.call("InitPropVariantFromInt32Vector", &[source, 1, 0]),
        E_INVALIDARG
    );
    assert_eq!(
        guest.call(
            "InitPropVariantFromInt32Vector",
            &[source, (1 << 20) + 1, PV_OUT]
        ),
        E_INVALIDARG
    );

    // A semicolon list: whitespace is trimmed and empty items are dropped.
    let list = alloc_wide(&mut guest, "a; b ;;c");
    assert_eq!(
        guest.call("InitPropVariantFromStringAsVector", &[list, PV_OUT]),
        S_OK
    );
    assert_eq!(vt_at(&guest, PV_OUT), VT_VECTOR | VT_LPWSTR);
    assert_eq!(count_at(&guest, PV_OUT), 3);
    let block = elements_at(&guest, PV_OUT);
    let items: Vec<String> = (0..3)
        .map(|index| read_wide(&guest, guest.u64_at(block + 8 * index)))
        .collect();
    assert_eq!(items, ["a", "b", "c"]);
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    // Null, empty and all-empty lists give VT_EMPTY, as Learn documents.
    for text in [
        0,
        alloc_wide(&mut guest, ""),
        alloc_wide(&mut guest, " ;; ; "),
    ] {
        put(&mut guest, PV_OUT, [0xAA; 24]);
        assert_eq!(
            guest.call("InitPropVariantFromStringAsVector", &[text, PV_OUT]),
            S_OK
        );
        assert_eq!(read(&guest, PV_OUT, 24), vec![0; 24]);
    }
    assert_eq!(
        guest.call("InitPropVariantFromStringAsVector", &[list, 0]),
        E_INVALIDARG
    );
}

#[test]
fn sh_str_dup_w_allocates_from_the_task_heap() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let source = alloc_wide(&mut guest, "héllo");
    guest.memory.write_u64(OUT, 0x55).unwrap();
    assert_eq!(guest.call("SHStrDupW", &[source, OUT]), S_OK);
    let copy = guest.u64_at(OUT);
    assert_ne!(copy, source);
    write(&mut guest, source, &wide("XXXXX"));
    assert_eq!(read_wide(&guest, copy), "héllo");
    // The SDK's inline InitPropVariantFromString stores that pointer as an
    // LPWSTR, and PropVariantClear releases it.
    put(&mut guest, PV, pointer_value(VT_LPWSTR, copy));
    assert_eq!(guest.call("PropVariantClear", &[PV]), S_OK);
    guest.fails("CoTaskMemFree", &[copy]);
    // The empty string is a one-unit allocation.
    let empty = alloc_wide(&mut guest, "");
    assert_eq!(guest.call("SHStrDupW", &[empty, OUT]), S_OK);
    assert_eq!(read_wide(&guest, guest.u64_at(OUT)), "");
    // Refusals null the output.
    guest.memory.write_u64(OUT, 0x55).unwrap();
    assert_eq!(guest.call("SHStrDupW", &[0, OUT]), E_INVALIDARG);
    assert_eq!(guest.u64_at(OUT), 0);
    assert_eq!(guest.call("SHStrDupW", &[source, 0]), E_INVALIDARG);
}

// ---------------------------------------------------------------------------
// VARIANT bridge
// ---------------------------------------------------------------------------

/// A `SAFEARRAY` vector of `vt` with `count` elements, from the Automation
/// allocator, and the address of its element storage (`pvData` at `+0x10`).
fn safe_vector(guest: &mut Guest, vt: u16, count: u32) -> (u64, u64) {
    let array = guest.call(
        "SafeArrayCreateVector",
        &[u64::from(vt), 0, u64::from(count)],
    );
    assert_ne!(array, 0);
    (array, guest.u64_at(array + 0x10))
}

#[test]
fn variant_bridge_converts_strings_dates_and_arrays() {
    let mut guest = Guest::new(IMPORTS, &routines());

    // Scalars share their layout; a BSTR is copied, not shared.
    put(&mut guest, PV, scalar(VT_I4, &(-12i32).to_le_bytes()));
    put(&mut guest, PV_OUT, [0xAA; 24]);
    assert_eq!(guest.call("VariantToPropVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(read(&guest, PV_OUT, 24), read(&guest, PV, 24));
    let text = bstr(&mut guest, "bstr");
    put(&mut guest, PV, pointer_value(VT_BSTR, text));
    assert_eq!(guest.call("VariantToPropVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_BSTR);
    assert_ne!(word_at(&guest, PV_OUT), text);
    assert_eq!(read_bstr_in(&mut guest, PV_OUT), "bstr");
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    assert_eq!(guest.call("SysStringLen", &[text]), 4);
    put(
        &mut guest,
        PV,
        scalar(VT_DATE, &39_112.5f64.to_bits().to_le_bytes()),
    );
    assert_eq!(guest.call("VariantToPropVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(read(&guest, PV_OUT, 24), read(&guest, PV, 24));

    // Types a VARIANT cannot hold, and the by-reference forms Learn lists.
    put(&mut guest, PV, pointer_value(VT_LPWSTR, 0));
    assert_eq!(
        guest.call("VariantToPropVariant", &[PV, PV_OUT]),
        DISP_E_BADVARTYPE
    );
    assert_eq!(read(&guest, PV_OUT, 24), vec![0; 24]);
    for vt in [
        VT_BYREF | VT_BSTR,
        VT_BYREF | VT_DATE,
        VT_BYREF | VT_UNKNOWN,
    ] {
        put(&mut guest, PV, scalar(vt, &[]));
        assert_eq!(
            guest.call("VariantToPropVariant", &[PV, PV_OUT]),
            DISP_E_BADVARTYPE
        );
    }
    // Other by-reference and interface forms are not modelled.
    for vt in [VT_BYREF | VT_I4, VT_UNKNOWN, 9, 12, 14] {
        put(&mut guest, PV, scalar(vt, &[]));
        guest.fails("VariantToPropVariant", &[PV, PV_OUT]);
    }
    assert_eq!(
        guest.call("VariantToPropVariant", &[0, PV_OUT]),
        E_INVALIDARG
    );
    assert_eq!(guest.call("VariantToPropVariant", &[PV, 0]), E_INVALIDARG);

    // A SAFEARRAY of I4 becomes a vector of I4.
    let (array, data) = safe_vector(&mut guest, VT_I4, 3);
    write(
        &mut guest,
        data,
        &[100i32, 200, 300]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    put(&mut guest, PV, pointer_value(VT_ARRAY | VT_I4, array));
    assert_eq!(guest.call("VariantToPropVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_VECTOR | VT_I4);
    assert_eq!(count_at(&guest, PV_OUT), 3);
    assert_eq!(
        read(&guest, elements_at(&guest, PV_OUT), 12),
        [100i32, 200, 300]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    );
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    // A SAFEARRAY of BSTRs becomes a vector of copied BSTRs.
    let (strings, _) = safe_vector(&mut guest, VT_BSTR, 2);
    for (index, word) in ["one", "two"].into_iter().enumerate() {
        let element = bstr(&mut guest, word);
        guest.memory.write_u32(BUFFER, index as u32).unwrap();
        assert_eq!(
            guest.call("SafeArrayPutElement", &[strings, BUFFER, element]),
            S_OK
        );
    }
    put(&mut guest, PV, pointer_value(VT_ARRAY | VT_BSTR, strings));
    assert_eq!(guest.call("VariantToPropVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_VECTOR | VT_BSTR);
    let block = elements_at(&guest, PV_OUT);
    let copied: Vec<u64> = (0..2).map(|i| guest.u64_at(block + 8 * i)).collect();
    assert_eq!(read_bstr(&mut guest, copied[0]), "one");
    assert_eq!(read_bstr(&mut guest, copied[1]), "two");
    assert_eq!(guest.call("PropVariantClear", &[PV_OUT]), S_OK);
    assert_eq!(guest.call("SysStringLen", &[copied[0]]), 0);
    // A foreign descriptor and a mismatching element type are refused.
    write(&mut guest, BUFFER, &[0u8; 64]);
    put(&mut guest, PV, pointer_value(VT_ARRAY | VT_I4, BUFFER));
    assert_eq!(
        guest.call("VariantToPropVariant", &[PV, PV_OUT]),
        E_INVALIDARG
    );
    put(&mut guest, PV, pointer_value(VT_ARRAY | VT_I4, 0));
    assert_eq!(
        guest.call("VariantToPropVariant", &[PV, PV_OUT]),
        E_INVALIDARG
    );
    put(&mut guest, PV, pointer_value(VT_ARRAY | VT_R8, array));
    assert_eq!(
        guest.call("VariantToPropVariant", &[PV, PV_OUT]),
        E_INVALIDARG
    );
    put(&mut guest, PV, pointer_value(VT_ARRAY | 12, array)); // VT_VARIANT
    guest.fails("VariantToPropVariant", &[PV, PV_OUT]);
    assert_eq!(guest.call("SafeArrayDestroy", &[array]), S_OK);
    assert_eq!(guest.call("SafeArrayDestroy", &[strings]), S_OK);

    // PropVariantToVariant: scalars unchanged, strings become BSTRs.
    put(&mut guest, PV, scalar(VT_I4, &77i32.to_le_bytes()));
    assert_eq!(guest.call("PropVariantToVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(read(&guest, PV_OUT, 24), read(&guest, PV, 24));
    let word = alloc_wide(&mut guest, "text");
    put(&mut guest, PV, pointer_value(VT_LPWSTR, word));
    assert_eq!(guest.call("PropVariantToVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_BSTR);
    assert_eq!(read_bstr_in(&mut guest, PV_OUT), "text");
    assert_eq!(guest.call("VariantClear", &[PV_OUT]), S_OK);
    let narrow = alloc_bytes(&mut guest, b"ansi\0");
    put(&mut guest, PV, pointer_value(VT_LPSTR, narrow));
    assert_eq!(guest.call("PropVariantToVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_BSTR);
    assert_eq!(read_bstr_in(&mut guest, PV_OUT), "ansi");
    guest.call("VariantClear", &[PV_OUT]);
    // A CLSID becomes its braced text, a FILETIME a DATE.
    let class = alloc_bytes(&mut guest, &fmtid_summary());
    put(&mut guest, PV, pointer_value(VT_CLSID, class));
    assert_eq!(guest.call("PropVariantToVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_BSTR);
    assert_eq!(read_bstr_in(&mut guest, PV_OUT), FMTID_SUMMARY_TEXT);
    guest.call("VariantClear", &[PV_OUT]);
    let base = 128_146_320_000_000_000u64;
    put(&mut guest, PV, scalar(VT_FILETIME, &base.to_le_bytes()));
    assert_eq!(guest.call("PropVariantToVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_DATE);
    assert_eq!(f64::from_bits(word_at(&guest, PV_OUT)), 39_112.5);

    // Vectors become one-dimensional SAFEARRAYs of the converted type.
    let numbers = alloc_bytes(
        &mut guest,
        &[1i32, 2, 3]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    put(&mut guest, PV, counted(VT_VECTOR | VT_I4, 3, numbers));
    assert_eq!(guest.call("PropVariantToVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_ARRAY | VT_I4);
    let created = word_at(&guest, PV_OUT);
    assert_eq!(guest.call("SafeArrayGetDim", &[created]), 1);
    assert_eq!(guest.call("SafeArrayGetUBound", &[created, 1, OUT]), S_OK);
    assert_eq!(guest.u32_at(OUT), 2);
    for (index, expected) in [1u32, 2, 3].into_iter().enumerate() {
        guest.memory.write_u32(BUFFER, index as u32).unwrap();
        assert_eq!(
            guest.call("SafeArrayGetElement", &[created, BUFFER, OUT]),
            S_OK
        );
        assert_eq!(guest.u32_at(OUT), expected);
    }
    assert_eq!(guest.call("VariantClear", &[PV_OUT]), S_OK);
    let (first, second) = (alloc_wide(&mut guest, "a"), alloc_wide(&mut guest, "b"));
    let block = alloc_bytes(
        &mut guest,
        &[first, second]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    );
    put(&mut guest, PV, counted(VT_VECTOR | VT_LPWSTR, 2, block));
    assert_eq!(guest.call("PropVariantToVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_ARRAY | VT_BSTR);
    let created = word_at(&guest, PV_OUT);
    guest.memory.write_u32(BUFFER, 1).unwrap();
    assert_eq!(
        guest.call("SafeArrayGetElement", &[created, BUFFER, OUT]),
        S_OK
    );
    let element = guest.u64_at(OUT);
    assert_eq!(read_bstr(&mut guest, element), "b");
    guest.call("SysFreeString", &[element]);
    assert_eq!(guest.call("VariantClear", &[PV_OUT]), S_OK);
    // FILETIME elements become DATE elements.
    let stamps = alloc_bytes(&mut guest, &base.to_le_bytes());
    put(&mut guest, PV, counted(VT_VECTOR | VT_FILETIME, 1, stamps));
    assert_eq!(guest.call("PropVariantToVariant", &[PV, PV_OUT]), S_OK);
    assert_eq!(vt_at(&guest, PV_OUT), VT_ARRAY | VT_DATE);
    let created = word_at(&guest, PV_OUT);
    guest.memory.write_u32(BUFFER, 0).unwrap();
    assert_eq!(
        guest.call("SafeArrayGetElement", &[created, BUFFER, OUT]),
        S_OK
    );
    assert_eq!(f64::from_bits(guest.u64_at(OUT)), 39_112.5);
    guest.call("VariantClear", &[PV_OUT]);

    // A blob would need an IStream and an empty vector a zero-element
    // SAFEARRAY; neither is modelled, so the guest stops.
    let blob = alloc_bytes(&mut guest, &[1, 2]);
    put(&mut guest, PV, counted(VT_BLOB, 2, blob));
    guest.fails("PropVariantToVariant", &[PV, PV_OUT]);
    put(&mut guest, PV, counted(VT_VECTOR | VT_I4, 0, 0));
    guest.fails("PropVariantToVariant", &[PV, PV_OUT]);
    assert_eq!(
        guest.call("PropVariantToVariant", &[0, PV_OUT]),
        E_INVALIDARG
    );
    assert_eq!(guest.call("PropVariantToVariant", &[PV, 0]), E_INVALIDARG);
}

// ---------------------------------------------------------------------------
// Arbitrary input
// ---------------------------------------------------------------------------

#[test]
fn prop_variant_services_survive_arbitrary_input() {
    let mut guest = Guest::new(IMPORTS, &routines());
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    // Real allocations so some pointers are valid; others fault or are
    // refused. Whatever happens the host must neither panic nor hang.
    let text = alloc_wide(&mut guest, "12;34");
    let block = alloc_bytes(&mut guest, &[0x11; 64]);
    let pointers = [0, text, block, SCRATCH + 0x300, 0xdead_beef_0000];
    for round in 0..600 {
        let vt = match round % 4 {
            0 => (next() % 80) as u16,
            1 => VT_VECTOR | (next() % 80) as u16,
            2 => (next() % 0x10000) as u16,
            _ => [VT_LPWSTR, VT_BSTR, VT_BLOB, VT_CLSID, VT_LPSTR][(next() % 5) as usize],
        };
        let mut union = [0u8; 16];
        union[..8].copy_from_slice(&next().to_le_bytes());
        union[8..].copy_from_slice(&pointers[(next() % 5) as usize].to_le_bytes());
        if round % 3 == 0 {
            union[..4].copy_from_slice(&((next() % 4) as u32).to_le_bytes());
        }
        put(&mut guest, PV, variant(vt, union));
        put(&mut guest, PV2, variant(vt, union));
        let target = next() % 0x80;
        for (symbol, args) in [
            ("PropVariantCopy", vec![PV_OUT, PV]),
            ("PropVariantChangeType", vec![PV_OUT, PV, 0, target]),
            (
                "PropVariantCompareEx",
                vec![PV, PV2, next() % 8, next() % 40],
            ),
            ("PropVariantToInt32", vec![PV, OUT]),
            ("PropVariantToDouble", vec![PV, OUT]),
            ("PropVariantToStringAlloc", vec![PV, OUT]),
            ("VariantToPropVariant", vec![PV, PV_OUT]),
            ("PropVariantToVariant", vec![PV, PV_OUT]),
        ] {
            // The guest may be stopped or the call refused; only a host
            // panic or hang fails this test.
            guest.run(symbol, &args);
        }
    }
    // The state is still usable afterwards.
    let store = create_store(&mut guest, iid_store());
    assert_eq!(invoke(&mut guest, GET_COUNT, store, OUT, 0, 0), S_OK);
}
