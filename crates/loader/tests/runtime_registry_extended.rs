// SPDX-License-Identifier: GPL-3.0-or-later

//! PE-bound checks for the multi-type registry services. Expectations follow
//! the public winreg.h contracts: typed values with their documented widths,
//! UTF-16 storage with the guest's synthetic UTF-8 narrow encoding, the
//! RRF_RT filters and expansion rules of RegGetValue, and the documented
//! short-buffer, missing-key and read-only-hive results.

mod support;

use support::{Guest, SCRATCH};
use xenora_loader::ExitReason;
use xenora_loader::memory::MemoryPermissions;

const ADVAPI32: &str = "advapi32.dll";
const KERNEL32: &str = "kernel32.dll";
const HKCU: u64 = 0x8000_0001;
const HKLM: u64 = 0xffff_ffff_8000_0002;
const KEY_READ: u64 = 0x0002_0019;
const KEY_SET_VALUE: u64 = 2;
const KEY_CREATE_SUB_KEY: u64 = 4;
const KEY_ENUMERATE_SUB_KEYS: u64 = 8;
const KEY_QUERY_VALUE: u64 = 1;
const DELETE: u64 = 0x0001_0000;
const CURRENT_USER: u64 = 0xffff_ffff_8000_0001;

const REG_NONE: u64 = 0;
const REG_SZ: u64 = 1;
const REG_EXPAND_SZ: u64 = 2;
const REG_BINARY: u64 = 3;
const REG_DWORD: u64 = 4;
const REG_MULTI_SZ: u64 = 7;
const REG_QWORD: u64 = 11;

const RRF_RT_REG_SZ: u64 = 0x0000_0002;
const RRF_RT_REG_EXPAND_SZ: u64 = 0x0000_0004;
const RRF_NOEXPAND: u64 = 0x1000_0000;
const RRF_ZEROONFAILURE: u64 = 0x2000_0000;

const ERROR_FILE_NOT_FOUND: u64 = 2;
const ERROR_ACCESS_DENIED: u64 = 5;
const ERROR_INVALID_HANDLE: u64 = 6;
const ERROR_INVALID_PARAMETER: u64 = 87;
const ERROR_MORE_DATA: u64 = 234;
const ERROR_NO_MORE_ITEMS: u64 = 259;
const ERROR_UNSUPPORTED_TYPE: u64 = 1630;

const NAME: u64 = SCRATCH + 0x100;
const NAME2: u64 = SCRATCH + 0x600;
const OUTPUT: u64 = SCRATCH + 0x8;
const DISPOSITION: u64 = SCRATCH + 0x10;
const SIZE: u64 = SCRATCH + 0x300;
const TYPE: u64 = SCRATCH + 0x308;
const DATA: u64 = SCRATCH + 0x400;
const TMP: u64 = SCRATCH + 0x880;

fn wide(guest: &mut Guest, address: u64, text: &str) {
    for (index, unit) in text.encode_utf16().chain([0]).enumerate() {
        guest
            .memory
            .write_u16(address + index as u64 * 2, unit)
            .unwrap();
    }
}

fn narrow(guest: &mut Guest, address: u64, bytes: &[u8]) {
    guest.memory.write_bytes(address, bytes).unwrap();
}

fn read_wide(guest: &Guest, address: u64) -> String {
    let mut units = Vec::new();
    for index in 0..256 {
        let unit = guest.memory.read_u16(address + index * 2).unwrap();
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16(&units).unwrap()
}

fn create_w(guest: &mut Guest, root: u64, path: &str, access: u64) -> u64 {
    wide(guest, NAME, path);
    assert_eq!(
        guest.call(
            "RegCreateKeyExW",
            &[
                root,
                NAME,
                0,
                0,
                0,
                access | KEY_CREATE_SUB_KEY,
                0,
                OUTPUT,
                DISPOSITION,
            ]
        ),
        0,
        "create {path}"
    );
    guest.u64_at(OUTPUT)
}

fn open_w(guest: &mut Guest, root: u64, path: &str, access: u64) -> u64 {
    wide(guest, NAME, path);
    assert_eq!(
        guest.call("RegOpenKeyExW", &[root, NAME, 0, access, OUTPUT]),
        0,
        "open {path}"
    );
    guest.u64_at(OUTPUT)
}

fn set_w(guest: &mut Guest, key: u64, name: &str, kind: u64, bytes: &[u8]) {
    wide(guest, NAME, name);
    narrow(guest, DATA, bytes);
    assert_eq!(
        guest.call(
            "RegSetValueExW",
            &[key, NAME, 0, kind, DATA, bytes.len() as u64]
        ),
        0,
        "set {name}"
    );
}

fn query_w(guest: &mut Guest, key: u64, name: &str, capacity: u64) -> u64 {
    wide(guest, NAME, name);
    guest.memory.write_u32(SIZE, capacity as u32).unwrap();
    guest.call("RegQueryValueExW", &[key, NAME, 0, TYPE, DATA, SIZE])
}

const TYPES_IMPORTS: &[(&str, &str)] = &[
    (ADVAPI32, "RegCreateKeyExW"),
    (ADVAPI32, "RegOpenKeyExW"),
    (ADVAPI32, "RegSetValueExW"),
    (ADVAPI32, "RegQueryValueExW"),
    (ADVAPI32, "RegQueryValueExA"),
    (ADVAPI32, "RegCloseKey"),
    (KERNEL32, "GetLastError"),
];

#[test]
fn registry_value_types_round_trip_wide_and_narrow() {
    let mut guest = Guest::new(TYPES_IMPORTS, &[]);
    let key = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Types",
        KEY_READ | KEY_SET_VALUE,
    );

    // REG_NONE carries no data or opaque bytes.
    set_w(&mut guest, key, "None", REG_NONE, &[]);
    assert_eq!(query_w(&mut guest, key, "NONE", 16), 0);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_NONE);
    assert_eq!(guest.u32_at(SIZE), 0);
    set_w(&mut guest, key, "None3", REG_NONE, &[0xaa, 0xbb, 0xcc]);
    assert_eq!(query_w(&mut guest, key, "NONE3", 16), 0);
    assert_eq!(guest.u32_at(SIZE), 3);
    assert_eq!(guest.memory.read_u8(DATA).unwrap(), 0xaa);

    // A wide REG_SZ is stored as UTF-16 with its terminator and read back
    // through both widths.
    set_w(&mut guest, key, "Wide", REG_SZ, b"w\0i\0d\0e\0\0\0");
    assert_eq!(query_w(&mut guest, key, "wide", 32), 0);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_SZ);
    assert_eq!(guest.u32_at(SIZE), 10);
    assert_eq!(read_wide(&guest, DATA), "wide");
    narrow(&mut guest, NAME, b"WIDE\0");
    guest.memory.write_u32(SIZE, 32).unwrap();
    assert_eq!(
        guest.call("RegQueryValueExA", &[key, NAME, 0, TYPE, DATA, SIZE]),
        0
    );
    assert_eq!(guest.u32_at(SIZE), 5);
    let mut narrow_bytes = [0u8; 5];
    guest.memory.read_bytes(DATA, &mut narrow_bytes).unwrap();
    assert_eq!(&narrow_bytes, b"wide\0");

    // A non-ASCII string widens exactly; its narrow size differs.
    set_w(
        &mut guest,
        key,
        "Accent",
        REG_SZ,
        &[b'c', 0, b'a', 0, b'f', 0, 0xe9, 0, 0, 0],
    );
    assert_eq!(query_w(&mut guest, key, "ACCENT", 32), 0);
    assert_eq!(guest.u32_at(SIZE), 10);
    narrow(&mut guest, NAME, b"ACCENT\0");
    guest.memory.write_u32(SIZE, 32).unwrap();
    assert_eq!(
        guest.call("RegQueryValueExA", &[key, NAME, 0, TYPE, DATA, SIZE]),
        0
    );
    assert_eq!(guest.u32_at(SIZE), 6);
    let mut accent = [0u8; 6];
    guest.memory.read_bytes(DATA, &mut accent).unwrap();
    assert_eq!(&accent, b"caf\xc3\xa9\0");

    // REG_EXPAND_SZ keeps its raw spelling through RegQueryValueEx.
    let expand = "%XENORA_REG_TEST%\\tail";
    let mut expand_units: Vec<u8> = Vec::new();
    for unit in expand.encode_utf16().chain([0]) {
        expand_units.extend_from_slice(&unit.to_le_bytes());
    }
    set_w(&mut guest, key, "Expand", REG_EXPAND_SZ, &expand_units);
    assert_eq!(query_w(&mut guest, key, "Expand", 64), 0);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_EXPAND_SZ);
    assert_eq!(read_wide(&guest, DATA), "%XENORA_REG_TEST%\\tail");

    // REG_MULTI_SZ keeps every embedded terminator.
    set_w(
        &mut guest,
        key,
        "Multi",
        REG_MULTI_SZ,
        b"o\0n\0e\0\0\0t\0w\0o\0\0\0\0\0",
    );
    assert_eq!(query_w(&mut guest, key, "MULTI", 64), 0);
    assert_eq!(guest.u32_at(SIZE), 18);
    let mut multi = [0u8; 18];
    guest.memory.read_bytes(DATA, &mut multi).unwrap();
    assert_eq!(&multi, b"o\0n\0e\0\0\0t\0w\0o\0\0\0\0\0");
    narrow(&mut guest, NAME, b"MULTI\0");
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call("RegQueryValueExA", &[key, NAME, 0, TYPE, DATA, SIZE]),
        0
    );
    assert_eq!(guest.u32_at(SIZE), 9);
    let mut narrow_multi = [0u8; 9];
    guest.memory.read_bytes(DATA, &mut narrow_multi).unwrap();
    assert_eq!(&narrow_multi, b"one\0two\0\0");

    // REG_BINARY, REG_DWORD and REG_QWORD keep their exact widths.
    let binary = [0x00u8, 0x01, 0x7f, 0x80, 0xfe, 0xff];
    set_w(&mut guest, key, "Binary", REG_BINARY, &binary);
    assert_eq!(query_w(&mut guest, key, "BINARY", 16), 0);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_BINARY);
    assert_eq!(guest.u32_at(SIZE), 6);
    let mut readback = [0u8; 6];
    guest.memory.read_bytes(DATA, &mut readback).unwrap();
    assert_eq!(readback, binary);

    set_w(
        &mut guest,
        key,
        "Dword",
        REG_DWORD,
        &0x1122_3344u32.to_le_bytes(),
    );
    assert_eq!(query_w(&mut guest, key, "DWORD", 8), 0);
    assert_eq!(guest.u32_at(SIZE), 4);
    assert_eq!(guest.memory.read_u32(DATA).unwrap(), 0x1122_3344);

    set_w(
        &mut guest,
        key,
        "Qword",
        REG_QWORD,
        &0x0123_4567_89ab_cdefu64.to_le_bytes(),
    );
    assert_eq!(query_w(&mut guest, key, "QWORD", 16), 0);
    assert_eq!(guest.u32_at(SIZE), 8);
    assert_eq!(guest.memory.read_u64(DATA).unwrap(), 0x0123_4567_89ab_cdef);

    // Per-type width and terminator checks reject malformed writes.
    wide(&mut guest, NAME, "Bad");
    narrow(&mut guest, DATA, &[1, 2, 3]);
    assert_eq!(
        guest.call("RegSetValueExW", &[key, NAME, 0, REG_DWORD, DATA, 3]),
        ERROR_INVALID_PARAMETER
    );
    narrow(&mut guest, DATA, &[1, 2, 3, 4]);
    assert_eq!(
        guest.call("RegSetValueExW", &[key, NAME, 0, REG_QWORD, DATA, 4]),
        ERROR_INVALID_PARAMETER
    );
    narrow(&mut guest, DATA, b"unterminated");
    assert_eq!(
        guest.call("RegSetValueExW", &[key, NAME, 0, REG_SZ, DATA, 12]),
        ERROR_INVALID_PARAMETER
    );
    assert_eq!(
        guest.call("RegSetValueExW", &[key, NAME, 0, 5, DATA, 4]),
        50,
        "an unmodeled type reports ERROR_NOT_SUPPORTED"
    );

    assert_eq!(guest.call("RegCloseKey", &[key]), 0);
}

#[test]
fn reg_open_key_a_matches_the_wide_legacy_open() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegOpenKeyA"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let created = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry",
        KEY_READ,
    );
    assert_eq!(guest.call("RegCloseKey", &[created]), 0);

    narrow(&mut guest, NAME, b"Software\\XenoraRegistry\0");
    guest.memory.write_u64(OUTPUT, 0).unwrap();
    assert_eq!(guest.call("RegOpenKeyA", &[CURRENT_USER, NAME, OUTPUT]), 0);
    let opened = guest.u64_at(OUTPUT);
    assert_ne!(opened, 0);
    assert_ne!(opened, CURRENT_USER);
    assert_eq!(guest.call("RegCloseKey", &[opened]), 0);

    // A null subkey opens the handle itself, as the legacy form documents.
    guest.memory.write_u64(OUTPUT, 0).unwrap();
    assert_eq!(guest.call("RegOpenKeyA", &[CURRENT_USER, 0, OUTPUT]), 0);
    assert_eq!(guest.u64_at(OUTPUT), CURRENT_USER);

    assert_eq!(
        guest.call("RegOpenKeyA", &[CURRENT_USER, NAME, 0]),
        ERROR_INVALID_PARAMETER
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    narrow(&mut guest, NAME, b"Software\\Missing\0");
    assert_eq!(
        guest.call("RegOpenKeyA", &[CURRENT_USER, NAME, OUTPUT]),
        ERROR_FILE_NOT_FOUND
    );
}

#[test]
fn reg_create_key_ex_a_creates_the_narrow_path() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExA"),
        (ADVAPI32, "RegOpenKeyExW"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    narrow(&mut guest, NAME, b"Software\\XenoraRegistry\\Narrow\0");
    assert_eq!(
        guest.call(
            "RegCreateKeyExA",
            &[
                CURRENT_USER,
                NAME,
                0,
                0,
                0,
                KEY_READ | KEY_SET_VALUE,
                0,
                OUTPUT,
                DISPOSITION
            ]
        ),
        0
    );
    let first = guest.u64_at(OUTPUT);
    assert_eq!(guest.u32_at(DISPOSITION), 1);
    assert_eq!(guest.call("RegCloseKey", &[first]), 0);

    narrow(&mut guest, NAME, b"software\\xenoraregistry\\narrow\0");
    assert_eq!(
        guest.call(
            "RegCreateKeyExA",
            &[
                CURRENT_USER,
                NAME,
                0,
                0,
                0,
                KEY_READ,
                0,
                OUTPUT,
                DISPOSITION
            ]
        ),
        0
    );
    assert_eq!(guest.u32_at(DISPOSITION), 2);
    assert_eq!(guest.call("RegCloseKey", &[guest.u64_at(OUTPUT)]), 0);

    // The wide form sees the same key through the canonical spelling.
    let reopened = open_w(
        &mut guest,
        CURRENT_USER,
        "SOFTWARE\\XENORAREGISTRY\\NARROW",
        KEY_READ,
    );
    assert_eq!(guest.call("RegCloseKey", &[reopened]), 0);

    narrow(&mut guest, NAME, b"Software\\Xenora\0");
    assert_eq!(
        guest.call(
            "RegCreateKeyExA",
            &[HKLM, NAME, 0, 0, 0, KEY_READ, 0, OUTPUT, DISPOSITION]
        ),
        ERROR_ACCESS_DENIED
    );

    // Creating a subkey requires KEY_CREATE_SUB_KEY on the parent handle.
    let read_only = open_w(
        &mut guest,
        CURRENT_USER,
        "SOFTWARE\\XENORAREGISTRY\\NARROW",
        KEY_READ,
    );
    narrow(&mut guest, NAME, b"Denied\0");
    assert_eq!(
        guest.call(
            "RegCreateKeyExA",
            &[read_only, NAME, 0, 0, 0, KEY_READ, 0, OUTPUT, DISPOSITION]
        ),
        ERROR_ACCESS_DENIED
    );
    assert_eq!(guest.call("RegCloseKey", &[read_only]), 0);
}

#[test]
fn reg_set_value_ex_a_round_trips_narrow_values() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegSetValueExA"),
        (ADVAPI32, "RegQueryValueExW"),
        (ADVAPI32, "RegQueryValueExA"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let key = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Narrow",
        KEY_READ | KEY_SET_VALUE,
    );
    narrow(&mut guest, NAME, b"Word\0");
    narrow(&mut guest, DATA, b"value\0");
    assert_eq!(
        guest.call("RegSetValueExA", &[key, NAME, 0, REG_SZ, DATA, 6]),
        0
    );
    assert_eq!(query_w(&mut guest, key, "WORD", 32), 0);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_SZ);
    assert_eq!(guest.u32_at(SIZE), 12);
    assert_eq!(read_wide(&guest, DATA), "value");

    // The narrow spelling is the guest's synthetic UTF-8 encoding.
    narrow(&mut guest, NAME, b"Accent\0");
    narrow(&mut guest, DATA, b"caf\xc3\xa9\0");
    assert_eq!(
        guest.call("RegSetValueExA", &[key, NAME, 0, REG_SZ, DATA, 6]),
        0
    );
    assert_eq!(query_w(&mut guest, key, "ACCENT", 32), 0);
    assert_eq!(guest.u32_at(SIZE), 10);
    assert_eq!(read_wide(&guest, DATA), "caf\u{e9}");

    // Every remaining type is written and read through the narrow API too.
    for (name, kind, bytes) in [
        ("None", REG_NONE, &b""[..]),
        ("Binary", REG_BINARY, &[0x00u8, 0x7f, 0xff][..]),
        ("Dword", REG_DWORD, &0x0a0b_0c0du32.to_le_bytes()[..]),
        (
            "Qword",
            REG_QWORD,
            &0xfedc_ba98_7654_3210u64.to_le_bytes()[..],
        ),
        ("Multi", REG_MULTI_SZ, &b"one\0two\0\0"[..]),
        ("Expand", REG_EXPAND_SZ, &b"%XENORA_REG_TEST%\\tail\0"[..]),
    ] {
        let encoded = format!("{name}\0");
        narrow(&mut guest, NAME, encoded.as_bytes());
        narrow(&mut guest, DATA, bytes);
        assert_eq!(
            guest.call(
                "RegSetValueExA",
                &[key, NAME, 0, kind, DATA, bytes.len() as u64]
            ),
            0,
            "set {name}"
        );
        narrow(&mut guest, NAME, encoded.as_bytes());
        guest.memory.write_u32(SIZE, 64).unwrap();
        assert_eq!(
            guest.call("RegQueryValueExA", &[key, NAME, 0, TYPE, DATA, SIZE]),
            0,
            "query {name}"
        );
        assert_eq!(guest.u32_at(TYPE) as u64, kind, "type {name}");
        assert_eq!(guest.u32_at(SIZE) as usize, bytes.len(), "size {name}");
        let mut readback = vec![0xaau8; bytes.len().max(1)];
        guest
            .memory
            .read_bytes(DATA, &mut readback[..bytes.len()])
            .unwrap();
        assert_eq!(&readback[..bytes.len()], bytes, "data {name}");
    }

    // Invalid UTF-8 and a missing terminator are rejected.
    narrow(&mut guest, NAME, b"Bad\0");
    narrow(&mut guest, DATA, &[0xff, 0x00]);
    assert_eq!(
        guest.call("RegSetValueExA", &[key, NAME, 0, REG_SZ, DATA, 2]),
        ERROR_INVALID_PARAMETER
    );
    narrow(&mut guest, DATA, b"abc");
    assert_eq!(
        guest.call("RegSetValueExA", &[key, NAME, 0, REG_SZ, DATA, 3]),
        ERROR_INVALID_PARAMETER
    );
    assert_eq!(guest.call("RegCloseKey", &[key]), 0);
}

#[test]
fn reg_set_key_value_writes_existing_subkeys() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegOpenKeyExW"),
        (ADVAPI32, "RegSetKeyValueW"),
        (ADVAPI32, "RegSetKeyValueA"),
        (ADVAPI32, "RegQueryValueExW"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let parent = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Shorthand",
        KEY_READ | KEY_SET_VALUE,
    );
    let dword = 0x0bad_f00du32;
    wide(&mut guest, NAME, "Number");
    narrow(&mut guest, DATA, &dword.to_le_bytes());
    assert_eq!(
        guest.call("RegSetKeyValueW", &[parent, 0, NAME, REG_DWORD, DATA, 4]),
        0
    );
    assert_eq!(query_w(&mut guest, parent, "NUMBER", 8), 0);
    assert_eq!(guest.memory.read_u32(DATA).unwrap(), dword);

    narrow(&mut guest, NAME, b"Word\0");
    narrow(&mut guest, NAME2, b"ok\0");
    assert_eq!(
        guest.call("RegSetKeyValueA", &[parent, 0, NAME, REG_SZ, NAME2, 3]),
        0
    );
    assert_eq!(query_w(&mut guest, parent, "WORD", 16), 0);
    assert_eq!(read_wide(&guest, DATA), "ok");

    wide(&mut guest, NAME, "Missing");
    wide(&mut guest, NAME2, "X");
    narrow(&mut guest, DATA, &dword.to_le_bytes());
    assert_eq!(
        guest.call(
            "RegSetKeyValueW",
            &[parent, NAME, NAME2, REG_DWORD, DATA, 4]
        ),
        ERROR_FILE_NOT_FOUND
    );
    assert_eq!(
        guest.call("RegSetKeyValueW", &[HKLM, 0, NAME2, REG_DWORD, DATA, 4]),
        ERROR_ACCESS_DENIED
    );
    assert_eq!(guest.call("RegCloseKey", &[parent]), 0);
}

#[test]
fn reg_delete_value_w_a_removes_named_and_default_values() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegOpenKeyExW"),
        (ADVAPI32, "RegSetValueExW"),
        (ADVAPI32, "RegDeleteValueW"),
        (ADVAPI32, "RegDeleteValueA"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let key = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\DeleteValue",
        KEY_READ | KEY_SET_VALUE,
    );
    set_w(&mut guest, key, "Named", REG_DWORD, &7u32.to_le_bytes());
    set_w(&mut guest, key, "", REG_SZ, b"d\0e\0f\0\0\0");

    wide(&mut guest, NAME, "named");
    assert_eq!(guest.call("RegDeleteValueW", &[key, NAME]), 0);
    assert_eq!(
        guest.call("RegDeleteValueW", &[key, NAME]),
        ERROR_FILE_NOT_FOUND
    );
    assert_eq!(guest.error(), ERROR_FILE_NOT_FOUND);

    narrow(&mut guest, NAME, b"\0");
    assert_eq!(guest.call("RegDeleteValueA", &[key, NAME]), 0);
    assert_eq!(
        guest.call("RegDeleteValueA", &[key, NAME]),
        ERROR_FILE_NOT_FOUND
    );

    let reader = open_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\DeleteValue",
        KEY_READ,
    );
    set_w(&mut guest, key, "Kept", REG_DWORD, &7u32.to_le_bytes());
    wide(&mut guest, NAME, "Kept");
    assert_eq!(
        guest.call("RegDeleteValueW", &[reader, NAME]),
        ERROR_ACCESS_DENIED
    );
    assert_eq!(guest.call("RegCloseKey", &[reader]), 0);
    assert_eq!(guest.call("RegCloseKey", &[key]), 0);
}

#[test]
fn reg_delete_key_w_a_requires_a_leaf_key() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegOpenKeyExW"),
        (ADVAPI32, "RegDeleteKeyW"),
        (ADVAPI32, "RegDeleteKeyA"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let parent = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry",
        KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY,
    );
    for path in [
        "Software\\XenoraRegistry\\Child",
        "Software\\XenoraRegistry\\Child\\Leaf",
    ] {
        let handle = create_w(&mut guest, CURRENT_USER, path, KEY_READ | KEY_SET_VALUE);
        assert_eq!(guest.call("RegCloseKey", &[handle]), 0);
    }
    wide(&mut guest, NAME, "Child");
    assert_eq!(
        guest.call("RegDeleteKeyW", &[parent, NAME]),
        ERROR_ACCESS_DENIED
    );
    wide(&mut guest, NAME, "Child\\Leaf");
    assert_eq!(guest.call("RegDeleteKeyW", &[parent, NAME]), 0);
    assert_eq!(
        guest.call("RegDeleteKeyW", &[parent, NAME]),
        ERROR_FILE_NOT_FOUND
    );
    wide(&mut guest, NAME, "Child");
    assert_eq!(guest.call("RegDeleteKeyW", &[parent, NAME]), 0);
    assert_eq!(
        guest.call("RegDeleteKeyW", &[parent, 0]),
        ERROR_INVALID_PARAMETER
    );
    assert_eq!(
        guest.call("RegDeleteKeyW", &[0xdead, NAME]),
        ERROR_INVALID_HANDLE
    );

    let narrow_leaf = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\NarrowLeaf",
        KEY_READ | KEY_SET_VALUE,
    );
    assert_eq!(guest.call("RegCloseKey", &[narrow_leaf]), 0);
    narrow(&mut guest, NAME, b"NarrowLeaf\0");
    assert_eq!(guest.call("RegDeleteKeyA", &[parent, NAME]), 0);

    // The documentation states that the parent handle's access rights do not
    // affect deletion, so a read-only handle still deletes a leaf.
    let reader = open_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry",
        KEY_READ,
    );
    let gone = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Gone",
        KEY_READ | KEY_SET_VALUE,
    );
    assert_eq!(guest.call("RegCloseKey", &[gone]), 0);
    wide(&mut guest, NAME, "Gone");
    assert_eq!(guest.call("RegDeleteKeyW", &[reader, NAME]), 0);
    assert_eq!(
        guest.call("RegDeleteKeyW", &[reader, NAME]),
        ERROR_FILE_NOT_FOUND
    );
    assert_eq!(guest.call("RegCloseKey", &[reader]), 0);

    wide(&mut guest, NAME, "SOFTWARE");
    assert_eq!(
        guest.call("RegDeleteKeyW", &[HKLM, NAME]),
        ERROR_ACCESS_DENIED
    );

    assert_eq!(guest.call("RegCloseKey", &[parent]), 0);
}

#[test]
fn reg_delete_key_ex_w_a_validates_the_view() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegDeleteKeyExW"),
        (ADVAPI32, "RegDeleteKeyExA"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let parent = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry",
        KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY,
    );
    let leaf = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\LeafA",
        KEY_READ | KEY_SET_VALUE,
    );
    assert_eq!(guest.call("RegCloseKey", &[leaf]), 0);
    wide(&mut guest, NAME, "LeafA");
    assert_eq!(guest.call("RegDeleteKeyExW", &[parent, NAME, 0x0100, 0]), 0);

    let leaf = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\LeafB",
        KEY_READ | KEY_SET_VALUE,
    );
    assert_eq!(guest.call("RegCloseKey", &[leaf]), 0);
    wide(&mut guest, NAME, "LeafB");
    assert_eq!(
        guest.call("RegDeleteKeyExW", &[parent, NAME, 0x0300, 0]),
        ERROR_INVALID_PARAMETER
    );
    assert_eq!(
        guest.call("RegDeleteKeyExW", &[parent, NAME, 0, 1]),
        ERROR_INVALID_PARAMETER
    );
    assert_eq!(guest.call("RegDeleteKeyExW", &[parent, NAME, 0, 0]), 0);

    let leaf = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\LeafC",
        KEY_READ | KEY_SET_VALUE,
    );
    assert_eq!(guest.call("RegCloseKey", &[leaf]), 0);
    narrow(&mut guest, NAME, b"LeafC\0");
    assert_eq!(guest.call("RegDeleteKeyExA", &[parent, NAME, 0x0200, 0]), 0);

    let leaf = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\LeafD",
        KEY_READ | KEY_SET_VALUE,
    );
    assert_eq!(guest.call("RegCloseKey", &[leaf]), 0);
    wide(&mut guest, NAME, "LeafD");
    // Bits outside the two view selectors do not pick a view and are ignored.
    assert_eq!(guest.call("RegDeleteKeyExW", &[parent, NAME, 0x0004, 0]), 0);
    assert_eq!(guest.call("RegCloseKey", &[parent]), 0);
}

#[test]
fn reg_delete_tree_w_a_removes_subtrees() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegCreateKeyExA"),
        (ADVAPI32, "RegOpenKeyExW"),
        (ADVAPI32, "RegSetValueExW"),
        (ADVAPI32, "RegDeleteTreeW"),
        (ADVAPI32, "RegDeleteTreeA"),
        (ADVAPI32, "RegQueryInfoKeyW"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let parent = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry",
        KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY | DELETE,
    );
    let tree = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Tree",
        KEY_READ | KEY_SET_VALUE | DELETE,
    );
    set_w(
        &mut guest,
        tree,
        "RootValue",
        REG_DWORD,
        &9u32.to_le_bytes(),
    );
    let inner = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Tree\\One\\Two",
        KEY_READ | KEY_SET_VALUE,
    );
    assert_eq!(guest.call("RegCloseKey", &[inner]), 0);

    // A null subkey clears the children and values but keeps the key.
    assert_eq!(guest.call("RegDeleteTreeW", &[tree, 0]), 0);
    wide(&mut guest, NAME, "One");
    assert_eq!(
        guest.call("RegOpenKeyExW", &[tree, NAME, 0, KEY_READ, OUTPUT]),
        ERROR_FILE_NOT_FOUND
    );
    guest.memory.write_u32(TMP, 99).unwrap();
    assert_eq!(
        guest.call(
            "RegQueryInfoKeyW",
            &[tree, 0, 0, 0, 0, 0, 0, TMP, 0, 0, 0, 0]
        ),
        0
    );
    assert_eq!(guest.u32_at(TMP), 0);
    let again = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Tree\\One\\Two",
        KEY_READ,
    );
    assert_eq!(guest.call("RegCloseKey", &[again]), 0);
    assert_eq!(guest.call("RegCloseKey", &[tree]), 0);

    wide(&mut guest, NAME, "Tree");
    assert_eq!(guest.call("RegDeleteTreeW", &[parent, NAME]), 0);
    assert_eq!(
        guest.call("RegOpenKeyExW", &[parent, NAME, 0, KEY_READ, OUTPUT]),
        ERROR_FILE_NOT_FOUND
    );

    // The narrow form removes a whole narrow subtree.
    narrow(&mut guest, NAME, b"ATree\\Child\0");
    assert_eq!(
        guest.call(
            "RegCreateKeyExA",
            &[parent, NAME, 0, 0, 0, KEY_READ, 0, OUTPUT, DISPOSITION]
        ),
        0
    );
    assert_eq!(guest.call("RegCloseKey", &[guest.u64_at(OUTPUT)]), 0);
    narrow(&mut guest, NAME, b"ATree\0");
    assert_eq!(guest.call("RegDeleteTreeA", &[parent, NAME]), 0);
    wide(&mut guest, NAME, "ATree");
    assert_eq!(
        guest.call("RegOpenKeyExW", &[parent, NAME, 0, KEY_READ, OUTPUT]),
        ERROR_FILE_NOT_FOUND
    );

    wide(&mut guest, NAME, "SOFTWARE");
    assert_eq!(
        guest.call("RegDeleteTreeW", &[HKLM, NAME]),
        ERROR_ACCESS_DENIED
    );

    // RegDeleteTree requires DELETE, KEY_ENUMERATE_SUB_KEYS and
    // KEY_QUERY_VALUE, and KEY_SET_VALUE when the subtree holds values.
    let no_delete = open_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry",
        KEY_READ | KEY_SET_VALUE,
    );
    assert_eq!(
        guest.call("RegDeleteTreeW", &[no_delete, 0]),
        ERROR_ACCESS_DENIED
    );
    assert_eq!(guest.call("RegCloseKey", &[no_delete]), 0);

    let valued = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Valued",
        KEY_READ | KEY_SET_VALUE,
    );
    set_w(&mut guest, valued, "V", REG_DWORD, &1u32.to_le_bytes());
    assert_eq!(guest.call("RegCloseKey", &[valued]), 0);
    let no_set = open_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry",
        DELETE | KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE,
    );
    let with_set = open_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry",
        DELETE | KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE | KEY_SET_VALUE,
    );
    wide(&mut guest, NAME, "Valued");
    assert_eq!(
        guest.call("RegDeleteTreeW", &[no_set, NAME]),
        ERROR_ACCESS_DENIED
    );
    assert_eq!(guest.call("RegCloseKey", &[no_set]), 0);
    assert_eq!(guest.call("RegDeleteTreeW", &[with_set, NAME]), 0);
    assert_eq!(guest.call("RegCloseKey", &[with_set]), 0);

    // A value below the named subkey belongs to the child, so it does not add
    // a KEY_SET_VALUE requirement on this handle.
    let child = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Nested\\Child",
        KEY_READ | KEY_SET_VALUE,
    );
    set_w(&mut guest, child, "Inner", REG_DWORD, &2u32.to_le_bytes());
    assert_eq!(guest.call("RegCloseKey", &[child]), 0);
    let nested_handle = open_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry",
        DELETE | KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE,
    );
    wide(&mut guest, NAME, "Nested");
    assert_eq!(guest.call("RegDeleteTreeW", &[nested_handle, NAME]), 0);
    assert_eq!(guest.call("RegCloseKey", &[nested_handle]), 0);
    assert_eq!(guest.call("RegCloseKey", &[parent]), 0);
}

#[test]
fn reg_enum_value_w_a_enumerates_values() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegSetValueExW"),
        (ADVAPI32, "RegEnumValueW"),
        (ADVAPI32, "RegEnumValueA"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let key = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Enum",
        KEY_READ | KEY_SET_VALUE,
    );
    set_w(&mut guest, key, "Zulu", REG_DWORD, &5u32.to_le_bytes());
    set_w(&mut guest, key, "Alpha", REG_SZ, b"a\0\0\0");
    set_w(&mut guest, key, "Mike", REG_NONE, &[]);

    for (index, name, kind, size) in [
        (0u32, "ALPHA", REG_SZ, 4u32),
        (1, "MIKE", REG_NONE, 0),
        (2, "ZULU", REG_DWORD, 4),
    ] {
        guest.memory.write_u32(SIZE, 64).unwrap();
        guest.memory.write_u32(TMP, 64).unwrap();
        guest.memory.write_u32(TYPE, 0xffff).unwrap();
        assert_eq!(
            guest.call(
                "RegEnumValueW",
                &[key, u64::from(index), NAME, TMP, 0, TYPE, DATA, SIZE]
            ),
            0,
            "value {index}"
        );
        assert_eq!(guest.u32_at(TMP), name.len() as u32);
        assert_eq!(read_wide(&guest, NAME), name);
        assert_eq!(guest.u32_at(TYPE) as u64, kind);
        assert_eq!(guest.u32_at(SIZE), size);
    }

    // A short name buffer reports ERROR_MORE_DATA and does not change the
    // name-size variable, as the documentation states.
    guest.memory.write_u32(TMP, 1).unwrap();
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call("RegEnumValueW", &[key, 0, NAME, TMP, 0, TYPE, DATA, SIZE]),
        ERROR_MORE_DATA
    );
    assert_eq!(guest.u32_at(TMP), 1);

    // A short data buffer reports the required size and type without copying.
    guest.memory.write_u32(TMP, 64).unwrap();
    guest.memory.write_u32(SIZE, 2).unwrap();
    narrow(&mut guest, DATA, &[0xaa; 8]);
    assert_eq!(
        guest.call("RegEnumValueW", &[key, 0, NAME, TMP, 0, TYPE, DATA, SIZE]),
        ERROR_MORE_DATA
    );
    assert_eq!(guest.u32_at(SIZE), 4);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_SZ);
    assert_eq!(guest.memory.read_u8(DATA).unwrap(), 0xaa);

    // A null data buffer still answers the required data size.
    guest.memory.write_u32(TMP, 64).unwrap();
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call("RegEnumValueW", &[key, 0, NAME, TMP, 0, TYPE, 0, SIZE]),
        0
    );
    assert_eq!(guest.u32_at(SIZE), 4);

    guest.memory.write_u32(TMP, 64).unwrap();
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call("RegEnumValueW", &[key, 3, NAME, TMP, 0, TYPE, DATA, SIZE]),
        ERROR_NO_MORE_ITEMS
    );
    assert_eq!(guest.error(), ERROR_NO_MORE_ITEMS);
    assert_eq!(
        guest.call("RegEnumValueW", &[key, 0, NAME, TMP, 1, TYPE, DATA, SIZE]),
        ERROR_INVALID_PARAMETER
    );

    // The narrow enumeration carries the same canonical ASCII names.
    for (index, name) in [(0u32, "ALPHA"), (1, "MIKE"), (2, "ZULU")] {
        guest.memory.write_u32(TMP, 64).unwrap();
        guest.memory.write_u32(SIZE, 64).unwrap();
        assert_eq!(
            guest.call(
                "RegEnumValueA",
                &[key, u64::from(index), NAME, TMP, 0, TYPE, DATA, SIZE]
            ),
            0
        );
        let mut bytes = [0u8; 32];
        guest.memory.read_bytes(NAME, &mut bytes).unwrap();
        let text = std::str::from_utf8(&bytes[..name.len()]).unwrap();
        assert_eq!(text, name);
        assert_eq!(bytes[name.len()], 0);
    }
    assert_eq!(guest.call("RegCloseKey", &[key]), 0);
}

#[test]
fn reg_query_info_key_w_a_reports_counts_and_maxima() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegSetValueExW"),
        (ADVAPI32, "RegQueryInfoKeyW"),
        (ADVAPI32, "RegQueryInfoKeyA"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let info = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Info",
        KEY_READ | KEY_SET_VALUE,
    );
    for path in [
        "Software\\XenoraRegistry\\Info\\Alpha",
        "Software\\XenoraRegistry\\Info\\Beta",
        "Software\\XenoraRegistry\\Info\\Beta\\Longer",
    ] {
        let handle = create_w(&mut guest, CURRENT_USER, path, KEY_READ);
        assert_eq!(guest.call("RegCloseKey", &[handle]), 0);
    }
    set_w(&mut guest, info, "A", REG_SZ, b"x\0\0\0");
    set_w(
        &mut guest,
        info,
        "LongValue",
        REG_DWORD,
        &1u32.to_le_bytes(),
    );

    for address in [TMP, TMP + 4, TMP + 8, TMP + 12, TMP + 16, TMP + 20] {
        guest.memory.write_u32(address, 0xffff_ffff).unwrap();
    }
    guest.memory.write_u32(SIZE, 8).unwrap();
    guest.memory.write_u32(TMP + 24, 0xffff_ffff).unwrap();
    assert_eq!(
        guest.call(
            "RegQueryInfoKeyW",
            &[
                info,
                DATA,
                SIZE,
                0,
                TMP,
                TMP + 4,
                TMP + 8,
                TMP + 12,
                TMP + 16,
                TMP + 20,
                TMP + 24,
                NAME2
            ]
        ),
        0
    );
    assert_eq!(guest.u32_at(TMP), 2, "subkeys");
    assert_eq!(guest.u32_at(TMP + 4), 5, "longest subkey in characters");
    assert_eq!(guest.u32_at(TMP + 8), 0, "no class");
    assert_eq!(guest.u32_at(TMP + 12), 2, "values");
    assert_eq!(guest.u32_at(TMP + 16), 9, "longest value name");
    assert_eq!(guest.u32_at(TMP + 20), 4, "longest value data in bytes");
    assert_eq!(guest.u32_at(TMP + 24), 0, "no security descriptor");
    assert_eq!(guest.memory.read_u64(NAME2).unwrap(), 0, "epoch timestamp");
    assert_eq!(guest.u32_at(SIZE), 0);
    assert_eq!(guest.memory.read_u8(DATA).unwrap(), 0);

    // A zero-length class buffer reports ERROR_MORE_DATA.
    guest.memory.write_u32(SIZE, 0).unwrap();
    assert_eq!(
        guest.call(
            "RegQueryInfoKeyW",
            &[info, DATA, SIZE, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        ),
        ERROR_MORE_DATA
    );
    assert_eq!(guest.u32_at(SIZE), 0);

    guest.memory.write_u32(TMP + 12, 0).unwrap();
    guest.memory.write_u32(TMP + 16, 0).unwrap();
    guest.memory.write_u32(TMP + 20, 0).unwrap();
    guest.memory.write_u32(SIZE, 8).unwrap();
    assert_eq!(
        guest.call(
            "RegQueryInfoKeyA",
            &[
                info,
                DATA,
                SIZE,
                0,
                0,
                0,
                0,
                TMP + 12,
                TMP + 16,
                TMP + 20,
                0,
                0
            ]
        ),
        0
    );
    assert_eq!(guest.u32_at(TMP + 12), 2);
    assert_eq!(guest.u32_at(TMP + 16), 9);
    assert_eq!(guest.u32_at(TMP + 20), 4);
    assert_eq!(guest.u32_at(SIZE), 0);

    assert_eq!(
        guest.call("RegQueryInfoKeyW", &[info, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]),
        ERROR_INVALID_PARAMETER
    );
    assert_eq!(guest.call("RegCloseKey", &[info]), 0);
}

#[test]
fn reg_get_value_w_a_filters_types_and_expands() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegSetValueExW"),
        (ADVAPI32, "RegQueryValueExW"),
        (ADVAPI32, "RegGetValueW"),
        (ADVAPI32, "RegGetValueA"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "SetEnvironmentVariableW"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    wide(&mut guest, NAME, "XENORA_REG_TEST");
    wide(&mut guest, NAME2, "expanded-value");
    assert_ne!(guest.call("SetEnvironmentVariableW", &[NAME, NAME2]), 0);

    let key = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Get",
        KEY_READ | KEY_SET_VALUE,
    );
    let expand = "%XENORA_REG_TEST%\\tail";
    let mut expand_units: Vec<u8> = Vec::new();
    for unit in expand.encode_utf16().chain([0]) {
        expand_units.extend_from_slice(&unit.to_le_bytes());
    }
    set_w(&mut guest, key, "Expand", REG_EXPAND_SZ, &expand_units);
    set_w(&mut guest, key, "Number", REG_DWORD, &11u32.to_le_bytes());

    wide(&mut guest, NAME, "Expand");
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call("RegGetValueW", &[key, 0, NAME, 0, TYPE, DATA, SIZE]),
        0
    );
    assert_eq!(read_wide(&guest, DATA), "expanded-value\\tail");
    assert_eq!(guest.u32_at(TYPE) as u64, REG_SZ);

    // RRF_RT_REG_SZ accepts an expandable string, expands it and reports REG_SZ.
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[key, 0, NAME, RRF_RT_REG_SZ, TYPE, DATA, SIZE]
        ),
        0
    );
    assert_eq!(guest.u32_at(TYPE) as u64, REG_SZ);
    assert_eq!(read_wide(&guest, DATA), "expanded-value\\tail");

    // An explicit EXPAND_SZ filter requires RRF_NOEXPAND.
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[key, 0, NAME, RRF_RT_REG_EXPAND_SZ, TYPE, DATA, SIZE]
        ),
        ERROR_INVALID_PARAMETER
    );
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[
                key,
                0,
                NAME,
                RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                TYPE,
                DATA,
                SIZE
            ]
        ),
        0
    );
    assert_eq!(guest.u32_at(TYPE) as u64, REG_EXPAND_SZ);
    assert_eq!(read_wide(&guest, DATA), expand);

    // Combining the EXPAND_SZ bit with REG_SZ uses the SZ coercion.
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[
                key,
                0,
                NAME,
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                TYPE,
                DATA,
                SIZE
            ]
        ),
        0
    );
    assert_eq!(guest.u32_at(TYPE) as u64, REG_SZ);
    assert_eq!(read_wide(&guest, DATA), "expanded-value\\tail");

    // RRF_NOEXPAND returns the stored spelling.
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[key, 0, NAME, RRF_NOEXPAND, TYPE, DATA, SIZE]
        ),
        0
    );
    assert_eq!(read_wide(&guest, DATA), expand);

    // A size-only request answers the exact byte count.
    guest.memory.write_u32(SIZE, 0).unwrap();
    assert_eq!(
        guest.call("RegGetValueW", &[key, 0, NAME, 0, TYPE, 0, SIZE]),
        0
    );
    assert_eq!(
        guest.u32_at(SIZE) as usize,
        ("expanded-value\\tail".len() + 1) * 2
    );

    // A type outside the RRF_RT filter fails with ERROR_UNSUPPORTED_TYPE.
    wide(&mut guest, NAME2, "Number");
    guest.memory.write_u32(SIZE, 8).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[key, 0, NAME2, RRF_RT_REG_SZ, TYPE, DATA, SIZE]
        ),
        ERROR_UNSUPPORTED_TYPE
    );
    assert_eq!(guest.error(), ERROR_UNSUPPORTED_TYPE);
    assert_eq!(guest.u32_at(SIZE), 4);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_DWORD);

    // A failed filter writes the size and type even without a data buffer.
    guest.memory.write_u32(SIZE, 8).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[key, 0, NAME2, RRF_RT_REG_SZ, TYPE, 0, SIZE]
        ),
        ERROR_UNSUPPORTED_TYPE
    );
    assert_eq!(guest.u32_at(SIZE), 4);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_DWORD);

    // A failed filter zeroes the declared buffer, across a chunk boundary.
    const ZERO_REGION: u64 = 0x6_0000;
    guest
        .memory
        .map_region(ZERO_REGION, 4097, MemoryPermissions::READ_WRITE)
        .unwrap();
    guest
        .memory
        .write_bytes(ZERO_REGION, &vec![0xaau8; 4097])
        .unwrap();
    guest.memory.write_u32(SIZE, 4097).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[
                key,
                0,
                NAME2,
                RRF_RT_REG_SZ | RRF_ZEROONFAILURE,
                TYPE,
                ZERO_REGION,
                SIZE
            ]
        ),
        ERROR_UNSUPPORTED_TYPE
    );
    assert_eq!(guest.u32_at(SIZE), 4);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_DWORD);
    assert_eq!(guest.memory.read_u8(ZERO_REGION + 4096).unwrap(), 0);

    // RRF_ZEROONFAILURE zeroes a short buffer and reports the required size.
    set_w(
        &mut guest,
        key,
        "Zero",
        REG_SZ,
        b"z\0e\0r\0o\0w\0i\0t\0h\0\0\0",
    );
    wide(&mut guest, NAME2, "Zero");
    narrow(&mut guest, DATA, &[0xaa; 8]);
    guest.memory.write_u32(SIZE, 8).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[key, 0, NAME2, RRF_ZEROONFAILURE, TYPE, DATA, SIZE]
        ),
        ERROR_MORE_DATA
    );
    let mut zeroed = [0xaau8; 8];
    guest.memory.read_bytes(DATA, &mut zeroed).unwrap();
    assert_eq!(zeroed, [0u8; 8]);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_SZ);

    // The subkey form resolves relative to the handle; a missing key fails.
    wide(&mut guest, NAME, "Expand");
    wide(&mut guest, NAME2, "Software\\XenoraRegistry\\Get");
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[CURRENT_USER, NAME2, NAME, 0, TYPE, DATA, SIZE]
        ),
        0
    );
    assert_eq!(read_wide(&guest, DATA), "expanded-value\\tail");
    wide(&mut guest, NAME2, "Software\\XenoraRegistry\\Missing");
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[CURRENT_USER, NAME2, NAME, 0, TYPE, DATA, SIZE]
        ),
        ERROR_FILE_NOT_FOUND
    );

    // The narrow form and an unknown flag.
    narrow(&mut guest, NAME, b"Expand\0");
    guest.memory.write_u32(SIZE, 64).unwrap();
    assert_eq!(
        guest.call("RegGetValueA", &[key, 0, NAME, 0, TYPE, DATA, SIZE]),
        0
    );
    let mut expanded = [0u8; 21];
    guest.memory.read_bytes(DATA, &mut expanded).unwrap();
    assert_eq!(&expanded[..20], b"expanded-value\\tail\0");
    assert_eq!(guest.u32_at(TYPE) as u64, REG_SZ);
    narrow(&mut guest, DATA, &[0xaau8; 8]);
    guest.memory.write_u32(SIZE, 8).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[
                key,
                0,
                NAME,
                0x4000_0000 | RRF_ZEROONFAILURE,
                TYPE,
                DATA,
                SIZE
            ]
        ),
        ERROR_INVALID_PARAMETER
    );
    let mut failed = [0xaau8; 8];
    guest.memory.read_bytes(DATA, &mut failed).unwrap();
    assert_eq!(failed, [0u8; 8]);

    // The same zeroing applies when the handle lacks query access.
    let limited = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\GetLimited",
        KEY_SET_VALUE,
    );
    narrow(&mut guest, DATA, &[0xaau8; 8]);
    guest.memory.write_u32(SIZE, 8).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[limited, 0, NAME, RRF_ZEROONFAILURE, TYPE, DATA, SIZE]
        ),
        ERROR_ACCESS_DENIED
    );
    let mut denied_buffer = [0xaau8; 8];
    guest.memory.read_bytes(DATA, &mut denied_buffer).unwrap();
    assert_eq!(denied_buffer, [0u8; 8]);
    assert_eq!(guest.call("RegCloseKey", &[limited]), 0);

    // Invalid path and name inputs also zero the failed buffer.
    wide(&mut guest, NAME2, "Bad\\");
    narrow(&mut guest, DATA, &[0xaau8; 8]);
    guest.memory.write_u32(SIZE, 8).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[key, NAME2, NAME, RRF_ZEROONFAILURE, TYPE, DATA, SIZE]
        ),
        ERROR_INVALID_PARAMETER
    );
    let mut bad_path = [0xaau8; 8];
    guest.memory.read_bytes(DATA, &mut bad_path).unwrap();
    assert_eq!(bad_path, [0u8; 8]);

    // A lone surrogate is an invalid UTF-16 value name.
    wide(&mut guest, NAME2, "X");
    guest.memory.write_u16(NAME2, 0xd800).unwrap();
    narrow(&mut guest, DATA, &[0xaau8; 8]);
    guest.memory.write_u32(SIZE, 8).unwrap();
    assert_eq!(
        guest.call(
            "RegGetValueW",
            &[key, 0, NAME2, RRF_ZEROONFAILURE, TYPE, DATA, SIZE]
        ),
        ERROR_INVALID_PARAMETER
    );
    let mut bad_name = [0xaau8; 8];
    guest.memory.read_bytes(DATA, &mut bad_name).unwrap();
    assert_eq!(bad_name, [0u8; 8]);

    // A guest-declared 4 GiB capacity faults before any host allocation.
    guest.memory.write_u32(SIZE, u32::MAX).unwrap();
    let (_, exit) = guest.run(
        "RegGetValueW",
        &[
            key,
            0,
            NAME,
            0x4000_0000 | RRF_ZEROONFAILURE,
            TYPE,
            DATA,
            SIZE,
        ],
    );
    assert!(matches!(exit, ExitReason::MemoryFault(_)), "{exit:?}");

    // RegQueryValueEx does not expand the stored string.
    assert_eq!(query_w(&mut guest, key, "Expand", 64), 0);
    assert_eq!(read_wide(&guest, DATA), expand);
    assert_eq!(guest.call("RegCloseKey", &[key]), 0);
}

#[test]
fn reg_flush_key_checks_its_handle() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegFlushKey"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    let key = create_w(
        &mut guest,
        CURRENT_USER,
        "Software\\XenoraRegistry\\Flush",
        KEY_READ,
    );
    assert_eq!(guest.call("RegCloseKey", &[0xdead]), ERROR_INVALID_HANDLE);
    assert_eq!(guest.call("RegFlushKey", &[key]), 0);
    assert_eq!(guest.call("RegFlushKey", &[CURRENT_USER]), 0);
    assert_eq!(guest.call("RegCloseKey", &[key]), 0);
    assert_eq!(guest.call("RegFlushKey", &[key]), ERROR_INVALID_HANDLE);
    assert_eq!(guest.call("RegFlushKey", &[0xdead]), ERROR_INVALID_HANDLE);
}

#[test]
fn local_machine_hive_is_read_only_and_coherent() {
    let imports: &[(&str, &str)] = &[
        (ADVAPI32, "RegOpenKeyExW"),
        (ADVAPI32, "RegQueryValueExW"),
        (ADVAPI32, "RegQueryInfoKeyW"),
        (ADVAPI32, "RegEnumKeyExW"),
        (ADVAPI32, "RegSetValueExW"),
        (ADVAPI32, "RegCreateKeyExW"),
        (ADVAPI32, "RegDeleteValueW"),
        (ADVAPI32, "RegDeleteKeyW"),
        (ADVAPI32, "RegDeleteTreeW"),
        (ADVAPI32, "RegCloseKey"),
        (KERNEL32, "GetLastError"),
    ];
    let mut guest = Guest::new(imports, &[]);
    // A write-capable handle must still be refused by the machine hive.
    let version = open_w(
        &mut guest,
        HKLM,
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
        KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY | DELETE,
    );
    assert_eq!(query_w(&mut guest, version, "ProductName", 128), 0);
    assert_eq!(guest.u32_at(TYPE) as u64, REG_SZ);
    assert_eq!(read_wide(&guest, DATA), "Xenora Synthetic Windows");
    assert_eq!(query_w(&mut guest, version, "CurrentBuild", 64), 0);
    assert_eq!(read_wide(&guest, DATA), "19045");
    assert_eq!(
        query_w(&mut guest, version, "CurrentMajorVersionNumber", 8),
        0
    );
    assert_eq!(guest.memory.read_u32(DATA).unwrap(), 10);
    guest.memory.write_u32(TMP, 0).unwrap();
    assert_eq!(
        guest.call(
            "RegQueryInfoKeyW",
            &[version, 0, 0, 0, 0, 0, 0, TMP, 0, 0, 0, 0]
        ),
        0
    );
    assert_eq!(guest.u32_at(TMP), 11);

    // The machine hive is read-only through every write path.
    wide(&mut guest, NAME, "Witness");
    narrow(&mut guest, DATA, &1u32.to_le_bytes());
    assert_eq!(
        guest.call("RegSetValueExW", &[version, NAME, 0, REG_DWORD, DATA, 4]),
        ERROR_ACCESS_DENIED
    );
    let denied = guest.call(
        "RegCreateKeyExW",
        &[HKLM, NAME, 0, 0, 0, KEY_READ, 0, OUTPUT, DISPOSITION],
    );
    assert_eq!(denied, ERROR_ACCESS_DENIED);
    wide(&mut guest, NAME, "ProductName");
    assert_eq!(
        guest.call("RegDeleteValueW", &[version, NAME]),
        ERROR_ACCESS_DENIED
    );
    wide(&mut guest, NAME, "SOFTWARE");
    assert_eq!(
        guest.call("RegDeleteKeyW", &[HKLM, NAME]),
        ERROR_ACCESS_DENIED
    );
    assert_eq!(
        guest.call("RegDeleteTreeW", &[HKLM, NAME]),
        ERROR_ACCESS_DENIED
    );
    assert_eq!(guest.call("RegCloseKey", &[version]), 0);

    // Both seeded surfaces enumerate deterministically.
    let hardware = open_w(&mut guest, HKLM, "HARDWARE\\DESCRIPTION", KEY_READ | 8);
    guest.memory.write_u32(TMP, 64).unwrap();
    assert_eq!(
        guest.call("RegEnumKeyExW", &[hardware, 0, NAME, TMP, 0, 0, 0, 0]),
        0
    );
    assert_eq!(read_wide(&guest, NAME), "SYSTEM");
    assert_eq!(guest.u32_at(TMP), 6);
    assert_eq!(guest.call("RegCloseKey", &[hardware]), 0);

    let software = open_w(&mut guest, HKLM, "SOFTWARE", KEY_READ);
    guest.memory.write_u32(TMP, 0).unwrap();
    guest.memory.write_u32(TMP + 4, 0).unwrap();
    assert_eq!(
        guest.call(
            "RegQueryInfoKeyW",
            &[software, 0, 0, 0, TMP, TMP + 4, 0, 0, 0, 0, 0, 0]
        ),
        0
    );
    assert_eq!(guest.u32_at(TMP), 1);
    assert_eq!(guest.u32_at(TMP + 4), 9);
    assert_eq!(guest.call("RegCloseKey", &[software]), 0);

    let processor = open_w(
        &mut guest,
        HKLM,
        "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
        KEY_READ,
    );
    assert_eq!(query_w(&mut guest, processor, "ProcessorNameString", 64), 0);
    assert_eq!(read_wide(&guest, DATA), "Xenora Synthetic Processor");
    assert_eq!(guest.call("RegCloseKey", &[processor]), 0);

    // The machine root itself enumerates its two top-level keys.
    guest.memory.write_u32(TMP, 0).unwrap();
    guest.memory.write_u32(TMP + 4, 0).unwrap();
    assert_eq!(
        guest.call(
            "RegQueryInfoKeyW",
            &[HKLM, 0, 0, 0, TMP, TMP + 4, 0, 0, 0, 0, 0, 0]
        ),
        0
    );
    assert_eq!(guest.u32_at(TMP), 2);
    assert_eq!(guest.u32_at(TMP + 4), 8);
    guest.memory.write_u32(TMP, 64).unwrap();
    assert_eq!(
        guest.call("RegEnumKeyExW", &[HKLM, 0, NAME, TMP, 0, 0, 0, 0]),
        0
    );
    assert_eq!(read_wide(&guest, NAME), "HARDWARE");
    guest.memory.write_u32(TMP, 64).unwrap();
    assert_eq!(
        guest.call("RegEnumKeyExW", &[HKLM, 1, NAME, TMP, 0, 0, 0, 0]),
        0
    );
    assert_eq!(read_wide(&guest, NAME), "SOFTWARE");

    wide(&mut guest, NAME, "SOFTWARE");
    assert_eq!(
        guest.call("RegDeleteKeyW", &[HKLM, NAME]),
        ERROR_ACCESS_DENIED
    );
    assert_eq!(guest.call("RegCloseKey", &[HKLM]), 0);
    assert_eq!(HKCU, 0x8000_0001);
}
