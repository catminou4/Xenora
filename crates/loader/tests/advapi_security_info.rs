// SPDX-License-Identifier: GPL-3.0-or-later

//! Security metadata round-trips through actual synthetic objects.

mod support;

use support::{Guest, SCRATCH};

const ADVAPI: &str = "advapi32.dll";
const KERNEL: &str = "kernel32.dll";
const IMPORTS: &[(&str, &str)] = &[
    (ADVAPI, "GetSecurityInfo"),
    (ADVAPI, "SetSecurityInfo"),
    (ADVAPI, "GetNamedSecurityInfoA"),
    (ADVAPI, "GetNamedSecurityInfoW"),
    (ADVAPI, "SetNamedSecurityInfoA"),
    (ADVAPI, "SetNamedSecurityInfoW"),
    (ADVAPI, "RegCreateKeyExW"),
    (ADVAPI, "RegCloseKey"),
    (KERNEL, "CreateFileW"),
    (KERNEL, "CloseHandle"),
    (KERNEL, "LocalFree"),
];

const NAME: u64 = SCRATCH + 0x100;
const KEY: u64 = SCRATCH + 0x200;
const SID: u64 = SCRATCH + 0x220;
const ACL: u64 = SCRATCH + 0x240;
const OWNER_OUT: u64 = SCRATCH + 0x280;
const ACL_OUT: u64 = SCRATCH + 0x288;
const SD_OUT: u64 = SCRATCH + 0x290;
const OWNER_AND_DACL: u64 = 5;
const OWNER_BYTES: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 42, 0, 0, 0];
// ACL revision 2, length 8, zero ACEs.
const ACL_BYTES: [u8; 8] = [2, 0, 8, 0, 0, 0, 0, 0];

fn wide(guest: &mut Guest, text: &str) {
    for (index, unit) in text.encode_utf16().chain([0]).enumerate() {
        guest
            .memory
            .write_u16(NAME + index as u64 * 2, unit)
            .unwrap();
    }
}

fn narrow(guest: &mut Guest, text: &str) {
    guest.memory.write_bytes(NAME, text.as_bytes()).unwrap();
    guest.memory.write_u8(NAME + text.len() as u64, 0).unwrap();
}

fn check_descriptor(guest: &mut Guest) {
    let descriptor = guest.u64_at(SD_OUT);
    let owner = guest.u64_at(OWNER_OUT);
    let acl = guest.u64_at(ACL_OUT);
    assert_ne!(descriptor, 0);
    assert_eq!(guest.memory.read_u8(descriptor).unwrap(), 1);
    assert_eq!(
        guest.memory.read_u16(descriptor + 2).unwrap() & 0x8004,
        0x8004
    );
    assert_eq!(
        owner,
        descriptor + u64::from(guest.memory.read_u32(descriptor + 4).unwrap())
    );
    assert_eq!(
        acl,
        descriptor + u64::from(guest.memory.read_u32(descriptor + 16).unwrap())
    );
    assert!(owner >= descriptor + 20);
    assert!(acl >= descriptor + 20);
    let mut sid = [0; 12];
    guest.memory.read_bytes(owner, &mut sid).unwrap();
    assert_eq!(sid, OWNER_BYTES);
    let mut acl_bytes = [0; 8];
    guest.memory.read_bytes(acl, &mut acl_bytes).unwrap();
    assert_eq!(acl_bytes, ACL_BYTES);
    assert_eq!(guest.call("LocalFree", &[descriptor]), 0);
}

#[test]
fn object_security_round_trips_through_named_and_handle_queries() {
    let mut guest = Guest::new(IMPORTS, &[]);
    guest.memory.write_bytes(SID, &OWNER_BYTES).unwrap();
    guest.memory.write_bytes(ACL, &ACL_BYTES).unwrap();

    wide(&mut guest, "C:\\security.txt");
    let file = guest.call("CreateFileW", &[NAME, 0xc000_0000, 3, 0, 2, 0, 0]);
    assert_ne!(file, u64::MAX);
    assert_ne!(file, 0);
    assert_eq!(
        guest.call(
            "SetNamedSecurityInfoW",
            &[NAME, 1, OWNER_AND_DACL, SID, 0, ACL, 0]
        ),
        0
    );
    assert_eq!(
        guest.call(
            "GetSecurityInfo",
            &[file, 1, OWNER_AND_DACL, OWNER_OUT, 0, ACL_OUT, 0, SD_OUT]
        ),
        0
    );
    check_descriptor(&mut guest);
    narrow(&mut guest, "C:\\security.txt");
    assert_eq!(
        guest.call(
            "GetNamedSecurityInfoA",
            &[NAME, 1, OWNER_AND_DACL, OWNER_OUT, 0, ACL_OUT, 0, SD_OUT]
        ),
        0
    );
    check_descriptor(&mut guest);

    // Validation errors are returned as status codes, before writing output.
    guest.memory.write_u64(SD_OUT, 0x1234).unwrap();
    for (handle, object_type, requested, output, status) in [
        (0, 1, 1, SD_OUT, 6),
        (file, 1, 0x10, SD_OUT, 50),
        (file, 1, 1, 0, 87),
        (file, 1, 1, u64::MAX, 87),
        (file, 0, 1, SD_OUT, 50),
    ] {
        assert_eq!(
            guest.call(
                "GetSecurityInfo",
                &[handle, object_type, requested, OWNER_OUT, 0, 0, 0, output]
            ),
            status
        );
        assert_eq!(guest.u64_at(SD_OUT), 0x1234);
    }
    assert_eq!(
        guest.call(
            "SetSecurityInfo",
            &[file, 1, OWNER_AND_DACL, SID, 0, u64::MAX, 0]
        ),
        87
    );
    assert_eq!(guest.call("CloseHandle", &[file]), 1);
    assert_eq!(
        guest.call("GetSecurityInfo", &[file, 1, 1, OWNER_OUT, 0, 0, 0, SD_OUT]),
        6
    );

    // Registry metadata survives querying through a different spelling and a
    // real opened key handle. The machine hive remains immutable.
    wide(&mut guest, "SecurityTest");
    assert_eq!(
        guest.call(
            "RegCreateKeyExW",
            &[0x8000_0001, NAME, 0, 0, 0, 0x000f_003f, 0, KEY, 0]
        ),
        0
    );
    let key = guest.u64_at(KEY);
    narrow(&mut guest, "CURRENT_USER\\SecurityTest");
    assert_eq!(
        guest.call(
            "SetNamedSecurityInfoA",
            &[NAME, 4, OWNER_AND_DACL, SID, 0, ACL, 0]
        ),
        0
    );
    assert_eq!(
        guest.call(
            "GetSecurityInfo",
            &[key, 4, OWNER_AND_DACL, OWNER_OUT, 0, ACL_OUT, 0, SD_OUT]
        ),
        0
    );
    check_descriptor(&mut guest);
    wide(&mut guest, "HKEY_CURRENT_USER\\securitytest");
    assert_eq!(
        guest.call(
            "GetNamedSecurityInfoW",
            &[NAME, 4, OWNER_AND_DACL, OWNER_OUT, 0, ACL_OUT, 0, SD_OUT]
        ),
        0
    );
    check_descriptor(&mut guest);
    wide(&mut guest, "HKEY_LOCAL_MACHINE");
    assert_eq!(
        guest.call("SetNamedSecurityInfoW", &[NAME, 4, 1, SID, 0, 0, 0]),
        5
    );
    assert_eq!(
        guest.call("SetSecurityInfo", &[0x8000_0002, 4, 1, SID, 0, 0, 0]),
        5
    );
    assert_eq!(guest.call("RegCloseKey", &[key]), 0);
}
