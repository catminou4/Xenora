// SPDX-License-Identifier: GPL-3.0-or-later
//! Checked Win64 security ABI on the synthetic guest namespace.

use std::sync::Arc;
use xenora_loader::cpu::CpuState;
use xenora_loader::imports::{ImportRegistry, Win64Args};
use xenora_loader::memory::{GuestMemory, MemoryPermissions};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};

struct Harness {
    imports: ImportRegistry,
    cpu: CpuState,
    memory: GuestMemory,
}

impl Harness {
    fn new() -> Self {
        let mut imports = ImportRegistry::new();
        register_standard_services(
            &mut imports,
            Arc::new(ServicesState::new(Arc::new(MockClock::new(0)))),
        );
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x9000, MemoryPermissions::READ_WRITE)
            .unwrap();
        Self {
            imports,
            cpu: CpuState::new(0x1000, 0x9000),
            memory,
        }
    }

    fn call(&mut self, module: &str, symbol: &str, args: &[u64]) -> u64 {
        let mut registers = [0; 4];
        for (i, value) in args.iter().copied().enumerate() {
            if i < 4 {
                registers[i] = value;
            } else {
                self.memory
                    .write_u64(0x9028 + (i - 4) as u64 * 8, value)
                    .unwrap();
            }
        }
        let call = Win64Args {
            rcx: registers[0],
            rdx: registers[1],
            r8: registers[2],
            r9: registers[3],
            rsp: 0x9000,
        };
        let binding = self
            .imports
            .binding(module, symbol)
            .unwrap_or_else(|| panic!("missing {module}!{symbol}"));
        (binding.handler)(&call, &mut self.cpu, &mut self.memory)
            .unwrap_or_else(|reason| panic!("{symbol}: {reason:?}"))
    }
    fn security(&mut self, symbol: &str, args: &[u64]) -> u64 {
        self.call("advapi32.dll", symbol, args)
    }
    fn last_error(&mut self) -> u64 {
        self.call("kernel32.dll", "GetLastError", &[])
    }
    fn u32(&self, address: u64) -> u32 {
        self.memory.read_u32(address).unwrap()
    }
    fn u64(&self, address: u64) -> u64 {
        self.memory.read_u64(address).unwrap()
    }
}

#[test]
fn guest_security_contract() {
    let mut h = Harness::new();
    // SID authority is big-endian, subauthorities little-endian.
    h.memory.write_bytes(0x1100, b"S-1-5-32-545\0").unwrap();
    assert_eq!(h.security("ConvertStringSidToSidA", &[0x1100, 0x1200]), 1);
    let sid = h.u64(0x1200);
    let mut bytes = [0; 16];
    h.memory.read_bytes(sid, &mut bytes).unwrap();
    assert_eq!(bytes, [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 2, 0, 0]);
    assert_eq!(h.security("IsValidSid", &[sid]), 1);
    assert_eq!(h.security("IsValidSid", &[0]), 0);
    assert_eq!(h.security("GetLengthSid", &[sid]), 16);
    assert_eq!(h.security("GetSidLengthRequired", &[2]), 16);
    assert_eq!(h.security("GetSidSubAuthority", &[sid, 1]), sid + 12);
    assert_eq!(h.security("GetSidIdentifierAuthority", &[sid]), sid + 2);
    assert_eq!(h.security("GetSidSubAuthorityCount", &[sid]), sid + 1);
    assert_eq!(h.security("IsWellKnownSid", &[sid, 27]), 1);
    assert_eq!(h.security("CopySid", &[16, 0x1300, sid]), 1);
    assert_eq!(h.security("EqualSid", &[sid, 0x1300]), 1);
    h.memory.write_u32(0x130c, 544).unwrap();
    assert_eq!(h.security("EqualSid", &[sid, 0x1300]), 0);
    assert_eq!(h.security("EqualPrefixSid", &[sid, 0x1300]), 1);
    assert_eq!(h.security("ConvertSidToStringSidA", &[sid, 0x1208]), 1);
    let text = h.u64(0x1208);
    let mut encoded = [0; 13];
    h.memory.read_bytes(text, &mut encoded).unwrap();
    assert_eq!(&encoded, b"S-1-5-32-545\0");
    assert_eq!(h.call("kernel32.dll", "LocalFree", &[text]), 0);
    // ACL capacity differs from actual used size. An ACE is 8+16 bytes.
    assert_eq!(h.security("InitializeAcl", &[0x1400, 128, 2]), 1);
    assert_eq!(h.security("AddAccessDeniedAce", &[0x1400, 2, 2, sid]), 1);
    assert_eq!(
        h.security("AddAccessAllowedAceEx", &[0x1400, 2, 3, 1, sid]),
        1
    );
    assert_eq!(h.security("IsValidAcl", &[0x1400]), 1);
    assert_eq!(h.security("GetAclInformation", &[0x1400, 0x1500, 12, 2]), 1);
    assert_eq!([h.u32(0x1500), h.u32(0x1504), h.u32(0x1508)], [2, 56, 72]);
    assert_eq!(h.security("GetAce", &[0x1400, 1, 0x1510]), 1);
    assert_eq!(h.u64(0x1510), 0x1420);
    assert_eq!(h.security("DeleteAce", &[0x1400, 0]), 1);
    assert_eq!(h.security("GetAclInformation", &[0x1400, 0x1500, 12, 2]), 1);
    assert_eq!(h.u32(0x1500), 1);
    assert_eq!(h.call("kernel32.dll", "LocalFree", &[sid]), 0);
    // SDDL produces one self-relative allocation. Owner/group offsets and
    // the discretionary and mandatory-label ACLs point into that allocation.
    h.memory
        .write_bytes(
            0x2000,
            b"O:SYG:BUD:(D;;0x2;;;WD)(A;;0x1;;;WD)S:(ML;;NW;;;HI)\0",
        )
        .unwrap();
    assert_eq!(
        h.security(
            "ConvertStringSecurityDescriptorToSecurityDescriptorA",
            &[0x2000, 1, 0x2100, 0x2108]
        ),
        1
    );
    let sd = h.u64(0x2100);
    let size = h.u32(0x2108);
    assert_eq!(
        h.security("GetSecurityDescriptorLength", &[sd]),
        u64::from(size)
    );
    assert_eq!(h.security("IsValidSecurityDescriptor", &[sd]), 1);
    assert_eq!(
        h.security("GetSecurityDescriptorOwner", &[sd, 0x2110, 0x2118]),
        1
    );
    let owner = h.u64(0x2110);
    assert!(owner >= sd + 20 && owner < sd + u64::from(size));
    assert_eq!(h.security("IsWellKnownSid", &[owner, 22]), 1);
    assert_eq!(
        h.security("GetSecurityDescriptorDacl", &[sd, 0x2120, 0x2128, 0x2130]),
        1
    );
    let dacl = h.u64(0x2128);
    assert_eq!(h.u32(0x2120), 1);
    assert_eq!(h.security("GetAce", &[dacl, 0, 0x2138]), 1);
    assert_eq!(h.memory.read_u8(h.u64(0x2138)).unwrap(), 1);
    assert_eq!(
        h.security(
            "ConvertSecurityDescriptorToStringSecurityDescriptorA",
            &[sd, 1, 15, 0x2140, 0x2148]
        ),
        1
    );
    let text = h.u64(0x2140);
    assert_eq!(
        h.security(
            "ConvertStringSecurityDescriptorToSecurityDescriptorA",
            &[text, 1, 0x2150, 0x2158]
        ),
        1
    );
    let canonical = h.u64(0x2150);
    assert_eq!(h.u32(0x2158), size);
    let mut first = vec![0; size as usize];
    let mut second = vec![0; size as usize];
    h.memory.read_bytes(sd, &mut first).unwrap();
    h.memory.read_bytes(canonical, &mut second).unwrap();
    assert_eq!(first, second);
    for address in [text, canonical, sd] {
        assert_eq!(h.call("kernel32.dll", "LocalFree", &[address]), 0);
    }
    h.memory
        .write_bytes(0x2000, b"D:(A;;0xWRONG;;;WD)\0")
        .unwrap();
    assert_eq!(
        h.security(
            "ConvertStringSecurityDescriptorToSecurityDescriptorA",
            &[0x2000, 1, 0x2100, 0x2108]
        ),
        0
    );
    assert_eq!(h.last_error(), 87);

    // Local privilege name lookup uses a stable guest LUID. The query
    // rights of one token handle do not grant adjustment rights.
    h.memory
        .write_bytes(0x3000, b"SeTakeOwnershipPrivilege\0")
        .unwrap();
    assert_eq!(h.security("LookupPrivilegeValueA", &[0, 0x3000, 0x3100]), 1);
    let luid = h.u64(0x3100);
    assert_eq!(luid, 9);
    h.memory.write_u32(0x3108, 0).unwrap();
    assert_eq!(
        h.security("LookupPrivilegeNameA", &[0, 0x3100, 0, 0x3108]),
        0
    );
    assert_eq!(h.last_error(), 122);
    h.memory.write_u32(0x3108, 64).unwrap();
    assert_eq!(
        h.security("LookupPrivilegeNameA", &[0, 0x3100, 0x3200, 0x3108]),
        1
    );
    assert_eq!(h.u32(0x3108), 24);
    assert_eq!(h.security("OpenProcessToken", &[u64::MAX, 8, 0x3300]), 1);
    let token = h.u64(0x3300);
    assert_eq!(
        h.security("GetTokenInformation", &[token, 2, 0, 0, 0x3308]),
        0
    );
    assert_eq!(h.last_error(), 122);
    let count = h.u32(0x3308);
    assert!(count > 8);
    assert_eq!(
        h.security(
            "GetTokenInformation",
            &[token, 2, 0x3400, u64::from(count), 0x3308]
        ),
        1
    );
    assert!(h.u32(0x3400) >= 4);
    assert_eq!(
        h.security("AdjustTokenPrivileges", &[token, 1, 0, 0, 0, 0]),
        0
    );
    assert_eq!(h.last_error(), 5);
    assert_eq!(
        h.security("OpenThreadToken", &[u64::MAX - 1, 8, 0, 0x3300]),
        0
    );
    assert_eq!(h.last_error(), 1008);
    assert_eq!(h.call("kernel32.dll", "CloseHandle", &[token]), 1);
    assert_eq!(h.call("kernel32.dll", "CloseHandle", &[token]), 0);
    assert_eq!(h.last_error(), 6);
}
fn write_wide(h: &mut Harness, address: u64, value: &str) {
    let bytes: Vec<u8> = value
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    h.memory.write_bytes(address, &bytes).unwrap();
}

fn read_ascii(h: &Harness, address: u64, width: usize) -> Vec<u8> {
    let mut bytes = vec![0; width];
    h.memory.read_bytes(address, &mut bytes).unwrap();
    bytes
}

#[test]
fn well_known_sid_and_local_lookup_encodings() {
    let mut h = Harness::new();
    // WinBuiltinUsersSid is 27. The S-1-5-32-545 wire encoding is
    // independent of the runtime's name table (MS-DTYP 2.4.2).
    let users = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 2, 0, 0];
    h.memory.write_u32(0x1100, 15).unwrap();
    h.memory.write_bytes(0x1200, &[0xcd; 20]).unwrap();
    assert_eq!(
        h.security("CreateWellKnownSid", &[27, 0, 0x1200, 0x1100]),
        0
    );
    assert_eq!(h.last_error(), 122);
    assert_eq!(h.u32(0x1100), 16);
    assert_eq!(read_ascii(&h, 0x1200, 20), [0xcd; 20]);
    assert_eq!(
        h.security("CreateWellKnownSid", &[27, 0, 0x1200, 0x1100]),
        1
    );
    assert_eq!(read_ascii(&h, 0x1200, 16), users);
    assert_eq!(h.u32(0x1210), 0xcdcd_cdcd);

    // LookupAccountSidW reports required sizes in WCHARs, including the
    // terminating WCHAR on insufficient-buffer failure. The local guest
    // exposes the English BUILTIN\\Users alias and SidTypeAlias (4).
    h.memory.write_u32(0x1300, 0).unwrap();
    h.memory.write_u32(0x1304, 0).unwrap();
    assert_eq!(
        h.security(
            "LookupAccountSidW",
            &[0, 0x1200, 0, 0x1300, 0, 0x1304, 0x1308]
        ),
        0
    );
    assert_eq!(h.last_error(), 122);
    assert_eq!([h.u32(0x1300), h.u32(0x1304)], [6, 8]);
    assert_eq!(
        h.security(
            "LookupAccountSidW",
            &[0, 0x1200, 0x1400, 0x1300, 0x1500, 0x1304, 0x1308]
        ),
        1
    );
    assert_eq!(read_ascii(&h, 0x1400, 12), b"U\0s\0e\0r\0s\0\0\0");
    assert_eq!(read_ascii(&h, 0x1500, 16), b"B\0U\0I\0L\0T\0I\0N\0\0\0");
    assert_eq!(h.u32(0x1308), 4);

    h.memory.write_u32(0x1300, 64).unwrap();
    h.memory.write_u32(0x1304, 64).unwrap();
    assert_eq!(
        h.security(
            "LookupAccountSidA",
            &[0, 0x1200, 0x1600, 0x1300, 0x1700, 0x1304, 0x1308]
        ),
        1
    );
    assert_eq!(read_ascii(&h, 0x1600, 6), b"Users\0");
    assert_eq!(read_ascii(&h, 0x1700, 8), b"BUILTIN\0");
    assert_eq!(h.u32(0x1308), 4);

    // The inverse API counts SID bytes and domain characters separately.
    h.memory.write_bytes(0x1800, b"BUILTIN\\Users\0").unwrap();
    write_wide(&mut h, 0x1900, "BUILTIN\\Users");
    h.memory.write_u32(0x1300, 0).unwrap();
    h.memory.write_u32(0x1304, 0).unwrap();
    assert_eq!(
        h.security(
            "LookupAccountNameA",
            &[0, 0x1800, 0, 0x1300, 0, 0x1304, 0x1308]
        ),
        0
    );
    assert_eq!(h.last_error(), 122);
    assert_eq!([h.u32(0x1300), h.u32(0x1304)], [16, 8]);
    assert_eq!(
        h.security(
            "LookupAccountNameA",
            &[0, 0x1800, 0x1a00, 0x1300, 0x1700, 0x1304, 0x1308]
        ),
        1
    );
    assert_eq!(read_ascii(&h, 0x1a00, 16), users);
    h.memory.write_u32(0x1300, 16).unwrap();
    h.memory.write_u32(0x1304, 8).unwrap();
    assert_eq!(
        h.security(
            "LookupAccountNameW",
            &[0, 0x1900, 0x1b00, 0x1300, 0x1500, 0x1304, 0x1308]
        ),
        1
    );
    assert_eq!(read_ascii(&h, 0x1b00, 16), users);
    assert_eq!(h.u32(0x1308), 4);
    write_wide(&mut h, 0x1900, "XenoraSyntheticMissingAccount");
    assert_eq!(
        h.security(
            "LookupAccountNameW",
            &[0, 0x1900, 0x1b00, 0x1300, 0x1500, 0x1304, 0x1308]
        ),
        0
    );
    assert_eq!(h.last_error(), 1332);
}

#[test]
fn descriptor_component_control_and_acl_revision() {
    let mut h = Harness::new();
    // Absolute Win64 SECURITY_DESCRIPTOR has four 64-bit pointers
    // beginning at offset 8, and an independent 16-bit control field.
    h.memory.write_u32(0x1100, 16).unwrap();
    assert_eq!(h.security("CreateWellKnownSid", &[1, 0, 0x1200, 0x1100]), 1);
    h.memory.write_u32(0x1100, 16).unwrap();
    assert_eq!(
        h.security("CreateWellKnownSid", &[27, 0, 0x1300, 0x1100]),
        1
    );
    assert_eq!(h.security("InitializeSecurityDescriptor", &[0x1400, 1]), 1);
    assert_eq!(
        h.security("SetSecurityDescriptorOwner", &[0x1400, 0x1200, 1]),
        1
    );
    assert_eq!(
        h.security("SetSecurityDescriptorGroup", &[0x1400, 0x1300, 0]),
        1
    );
    assert_eq!(h.u64(0x1408), 0x1200);
    assert_eq!(h.u64(0x1410), 0x1300);
    assert_eq!(
        h.security("GetSecurityDescriptorOwner", &[0x1400, 0x1500, 0x1510]),
        1
    );
    assert_eq!((h.u64(0x1500), h.u32(0x1510)), (0x1200, 1));
    assert_eq!(
        h.security("GetSecurityDescriptorGroup", &[0x1400, 0x1500, 0x1510]),
        1
    );
    assert_eq!((h.u64(0x1500), h.u32(0x1510)), (0x1300, 0));
    h.memory.write_u32(0x1520, 0xcafe_ffff).unwrap();
    assert_eq!(
        h.security("GetSecurityDescriptorControl", &[0x1400, 0x1520, 0x1528]),
        1
    );
    assert_eq!(h.u32(0x1520), 0xcafe_0001);
    assert_eq!(h.u32(0x1528), 1);
    // Microsoft Learn's SetSecurityDescriptorControl example explicitly
    // toggles SE_DACL_PROTECTED (0x1000). Other bits must survive.
    assert_eq!(
        h.security("SetSecurityDescriptorControl", &[0x1400, 0x1000, 0x1000]),
        1
    );
    assert_eq!(
        h.security("GetSecurityDescriptorControl", &[0x1400, 0x1520, 0x1528]),
        1
    );
    assert_eq!(h.u32(0x1520), 0xcafe_1001);
    assert_eq!(
        h.security("SetSecurityDescriptorControl", &[0x1400, 0x1000, 0]),
        1
    );
    assert_eq!(
        h.security("GetSecurityDescriptorControl", &[0x1400, 0x1520, 0x1528]),
        1
    );
    assert_eq!(h.u32(0x1520), 0xcafe_0001);

    // ACL_INFORMATION_CLASS::AclRevisionInformation is 1 and its
    // structure contains a single DWORD (ACL_REVISION_INFORMATION).
    assert_eq!(h.security("InitializeAcl", &[0x1600, 64, 2]), 1);
    h.memory.write_u32(0x1700, 4).unwrap();
    assert_eq!(h.security("SetAclInformation", &[0x1600, 0x1700, 4, 1]), 1);
    assert_eq!(h.security("GetAclInformation", &[0x1600, 0x1708, 4, 1]), 1);
    assert_eq!(h.u32(0x1708), 4);
    assert_eq!(h.memory.read_u8(0x1600).unwrap(), 4);
    assert_eq!(h.security("SetAclInformation", &[0x1600, 0x1700, 3, 1]), 0);
}

#[test]
fn token_duplicate_group_reset_privilege_check_and_statistics() {
    let mut h = Harness::new();
    const TOKEN_QUERY_ADJUST: u64 = 8 | 32 | 64;
    const PROCESS: u64 = u64::MAX;
    const THREAD: u64 = u64::MAX - 1;
    assert_eq!(
        h.security("OpenProcessToken", &[PROCESS, TOKEN_QUERY_ADJUST, 0x1100]),
        1
    );
    let original = h.u64(0x1100);
    // DuplicateHandle(DUPLICATE_SAME_ACCESS) must create another handle
    // referring to the same token instance, with shared modifications.
    assert_eq!(
        h.call(
            "kernel32.dll",
            "DuplicateHandle",
            &[PROCESS, original, PROCESS, 0x1108, 0, 0, 2]
        ),
        1
    );
    let duplicate = h.u64(0x1108);
    assert_ne!(original, duplicate);
    // TOKEN_STATISTICS fields: LUID(8), LUID(8), LARGE_INTEGER(8),
    // six DWORDs(24), LUID(8). Total 56 bytes.
    assert_eq!(
        h.security("GetTokenInformation", &[original, 10, 0x1200, 56, 0x1120]),
        1
    );
    assert_eq!(h.u32(0x1120), 56);
    let token_id = h.u64(0x1200);
    let auth_id = h.u64(0x1208);
    let before = h.u64(0x1230);
    assert_eq!(
        h.security("GetTokenInformation", &[duplicate, 10, 0x1300, 56, 0x1120]),
        1
    );
    assert_eq!(
        (h.u64(0x1300), h.u64(0x1308), h.u64(0x1330)),
        (token_id, auth_id, before)
    );
    assert_eq!(h.u32(0x1318), 1); // TokenPrimary

    // The synthetic token's World group is enabled and mandatory.
    // A reset to default changes no group, and explicit disabling of
    // that mandatory group must fail (TOKEN_GROUPS ABI is Win64).
    assert_eq!(
        h.security("AdjustTokenGroups", &[duplicate, 1, 0, 128, 0x1400, 0x1120]),
        1
    );
    assert_eq!(h.u32(0x1400), 0);
    h.memory.write_u32(0x1120, 12).unwrap();
    assert_eq!(h.security("CreateWellKnownSid", &[1, 0, 0x1500, 0x1120]), 1);
    h.memory.write_u32(0x1600, 1).unwrap();
    h.memory.write_u64(0x1608, 0x1500).unwrap();
    h.memory.write_u32(0x1610, 0).unwrap();
    assert_eq!(
        h.security("AdjustTokenGroups", &[duplicate, 0, 0x1600, 0, 0, 0]),
        0
    );
    assert_eq!(
        h.security("GetTokenInformation", &[original, 10, 0x1200, 56, 0x1120]),
        1
    );
    assert_eq!(h.u64(0x1230), before);

    // A/W privilege lookup must agree on the LUID and name. Using the
    // already enabled ChangeNotify privilege keeps this a local change
    // to the synthetic guest token (disabling and observing its state).
    h.memory
        .write_bytes(0x1700, b"SeChangeNotifyPrivilege\0")
        .unwrap();
    write_wide(&mut h, 0x1800, "SeChangeNotifyPrivilege");
    assert_eq!(h.security("LookupPrivilegeValueA", &[0, 0x1700, 0x1900]), 1);
    assert_eq!(h.security("LookupPrivilegeValueW", &[0, 0x1800, 0x1908]), 1);
    let luid = h.u64(0x1900);
    assert_eq!(h.u64(0x1908), luid);
    h.memory.write_u32(0x1910, 0).unwrap();
    assert_eq!(
        h.security("LookupPrivilegeNameW", &[0, 0x1900, 0, 0x1910]),
        0
    );
    assert_eq!(h.last_error(), 122);
    assert_eq!(h.u32(0x1910), 24);
    assert_eq!(
        h.security("LookupPrivilegeNameW", &[0, 0x1900, 0x1a00, 0x1910]),
        1
    );
    assert_eq!(read_ascii(&h, 0x1a00, 48), read_ascii(&h, 0x1800, 48));
    h.memory.write_u32(0x1910, 24).unwrap();
    assert_eq!(
        h.security("LookupPrivilegeNameA", &[0, 0x1900, 0x1b00, 0x1910]),
        1
    );
    assert_eq!(read_ascii(&h, 0x1b00, 24), b"SeChangeNotifyPrivilege\0");
    // TOKEN_PRIVILEGES: count DWORD then LUID_AND_ATTRIBUTES (12 bytes).
    h.memory.write_u32(0x1c00, 1).unwrap();
    h.memory.write_u64(0x1c04, luid).unwrap();
    h.memory.write_u32(0x1c0c, 0).unwrap();
    assert_eq!(
        h.security(
            "AdjustTokenPrivileges",
            &[duplicate, 0, 0x1c00, 16, 0x1d00, 0x1120]
        ),
        1
    );
    assert_eq!(h.u32(0x1d00), 1);
    assert_eq!(h.u64(0x1d04), luid);
    assert_ne!(h.u32(0x1d0c) & 2, 0);
    assert_eq!(
        h.security("GetTokenInformation", &[original, 10, 0x1200, 56, 0x1120]),
        1
    );
    let modified = h.u64(0x1230);
    assert_ne!(modified, before);
    assert_eq!((h.u64(0x1200), h.u64(0x1208)), (token_id, auth_id));
    assert_eq!(
        h.security("GetTokenInformation", &[duplicate, 10, 0x1300, 56, 0x1120]),
        1
    );
    assert_eq!(h.u64(0x1330), modified);
    assert_eq!(h.call("kernel32.dll", "CloseHandle", &[original]), 1);
    assert_eq!(
        h.security("GetTokenInformation", &[duplicate, 10, 0x1300, 56, 0x1120]),
        1
    );

    // ImpersonateSelf creates an impersonation token. PrivilegeCheck
    // accepts the resulting thread token and reports disabled privileges
    // through its BOOL output, independently of the function's return.
    assert_eq!(h.security("ImpersonateSelf", &[2]), 1);
    assert_eq!(h.security("OpenThreadToken", &[THREAD, 8, 1, 0x1110]), 1);
    let thread_token = h.u64(0x1110);
    assert_eq!(
        h.security(
            "GetTokenInformation",
            &[thread_token, 10, 0x1300, 56, 0x1120]
        ),
        1
    );
    assert_ne!(h.u64(0x1300), token_id);
    assert_eq!(h.u32(0x1318), 2);
    assert_eq!(h.u32(0x131c), 2);
    h.memory.write_u32(0x1e00, 1).unwrap(); // PRIVILEGE_SET.PrivilegeCount
    h.memory.write_u32(0x1e04, 1).unwrap(); // PRIVILEGE_SET_ALL_NECESSARY
    h.memory.write_u64(0x1e08, luid).unwrap();
    h.memory.write_u32(0x1e10, 0).unwrap();
    h.memory.write_u32(0x1f00, u32::MAX).unwrap();
    assert_eq!(
        h.security("PrivilegeCheck", &[thread_token, 0x1e00, 0x1f00]),
        1
    );
    assert_eq!(h.u32(0x1f00), 0);
    assert_eq!(h.u32(0x1e10) & 0x8000_0000, 0);
    assert_eq!(h.security("RevertToSelf", &[]), 1);
    assert_eq!(h.security("OpenThreadToken", &[THREAD, 8, 1, 0x1118]), 0);
    assert_eq!(h.last_error(), 1008);

    // Restore the prior privilege state in the still-open primary token.
    // A subsequent impersonation thread token reports USED_FOR_ACCESS.
    assert_eq!(
        h.security("AdjustTokenPrivileges", &[duplicate, 0, 0x1d00, 0, 0, 0]),
        1
    );
    assert_eq!(h.security("ImpersonateSelf", &[2]), 1);
    assert_eq!(h.security("OpenThreadToken", &[THREAD, 8, 1, 0x1118]), 1);
    let enabled_token = h.u64(0x1118);
    assert_eq!(
        h.security("PrivilegeCheck", &[enabled_token, 0x1e00, 0x1f00]),
        1
    );
    assert_eq!(h.u32(0x1f00), 1);
    assert_ne!(h.u32(0x1e10) & 0x8000_0000, 0);
    assert_eq!(h.security("RevertToSelf", &[]), 1);
    for handle in [enabled_token, thread_token, duplicate] {
        assert_eq!(h.call("kernel32.dll", "CloseHandle", &[handle]), 1);
    }
}

#[test]
fn manual_sid_and_acl_construction() {
    let mut h = Harness::new();
    h.memory.write_bytes(0x1100, &[0, 0, 0, 0, 0, 1]).unwrap();
    assert_eq!(h.security("InitializeSid", &[0x1200, 0x1100, 1]), 1);
    assert_eq!(
        read_ascii(&h, 0x1200, 12),
        [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]
    );
    assert_eq!(h.security("ConvertSidToStringSidW", &[0x1200, 0x1300]), 1);
    let text = h.u64(0x1300);
    assert_eq!(
        read_ascii(&h, text, 16),
        [
            b'S', 0, b'-', 0, b'1', 0, b'-', 0, b'1', 0, b'-', 0, b'0', 0, 0, 0
        ]
    );
    assert_eq!(h.call("kernel32.dll", "LocalFree", &[text]), 0);
    assert_eq!(h.security("InitializeAcl", &[0x1400, 64, 2]), 1);
    assert_eq!(
        h.security("AddAccessAllowedAce", &[0x1400, 2, 1, 0x1200]),
        1
    );
    assert_eq!(h.security("GetAce", &[0x1400, 0, 0x1500]), 1);
    let ace = h.u64(0x1500);
    assert_eq!(read_ascii(&h, ace, 8), [0, 0, 20, 0, 1, 0, 0, 0]);
}

#[test]
fn local_sddl_aliases_use_the_synthetic_machine_domain() {
    let mut h = Harness::new();
    h.memory
        .write_bytes(0x1100, b"O:LGG:LAD:(A;;GR;;;LG)\0")
        .unwrap();
    assert_eq!(
        h.security(
            "ConvertStringSecurityDescriptorToSecurityDescriptorA",
            &[0x1100, 1, 0x1200, 0x1208]
        ),
        1
    );
    let descriptor = h.u64(0x1200);
    assert_eq!(
        h.security("GetSecurityDescriptorOwner", &[descriptor, 0x1210, 0x1218]),
        1
    );
    let owner = h.u64(0x1210);
    let guest_sid = [
        1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0xf5, 1, 0, 0,
    ];
    assert_eq!(read_ascii(&h, owner, 28), guest_sid);
    h.memory.write_u32(0x1300, 28).unwrap();
    assert_eq!(
        h.security("CreateWellKnownSid", &[39, 0, 0x1400, 0x1300]),
        1
    );
    assert_eq!(h.security("EqualSid", &[owner, 0x1400]), 1);
    assert_eq!(
        h.security(
            "ConvertSecurityDescriptorToStringSecurityDescriptorA",
            &[descriptor, 1, 3, 0x1220, 0x1228]
        ),
        1
    );
    let formatted = h.u64(0x1220);
    assert_eq!(read_ascii(&h, formatted, 9), b"O:LGG:LA\0");
    for p in [formatted, descriptor] {
        assert_eq!(h.call("kernel32.dll", "LocalFree", &[p]), 0);
    }
    h.memory.write_bytes(0x1100, b"O:DA\0").unwrap();
    assert_eq!(
        h.security(
            "ConvertStringSecurityDescriptorToSecurityDescriptorA",
            &[0x1100, 1, 0x1200, 0x1208]
        ),
        0
    );
    assert_eq!(h.last_error(), 87);
}
