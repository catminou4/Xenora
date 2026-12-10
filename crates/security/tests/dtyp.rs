// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_security::{Acl, SE_DACL_PRESENT, SecurityDescriptor, Sid};

#[test]
fn sid_wire_and_limits() {
    let sid: Sid = "S-1-5-32-544".parse().unwrap();
    let bytes = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0];
    assert_eq!(sid.to_bytes().unwrap(), bytes);
    assert_eq!(Sid::from_bytes(&bytes).unwrap(), sid);
    assert_eq!(Sid::well_known(26, None).unwrap(), sid);
    assert_eq!(Sid::well_known(84, None).unwrap().to_string(), "S-1-15-2-1");
    assert!(Sid::from_bytes(&bytes[..15]).is_err());
    assert!("S-1-281474976710656-0".parse::<Sid>().is_err());
    assert!(Sid::from_bytes(&[1, 16, 0, 0, 0, 0, 0, 5]).is_err());
}

#[test]
fn descriptor_round_trip() {
    let text = "O:SYG:BUD:PAI(D;;GW;;;WD)(A;OICI;FR;;;BU)S:(ML;;NW;;;HI)";
    let descriptor = SecurityDescriptor::from_sddl(text).unwrap();
    let bytes = descriptor.to_bytes().unwrap();
    assert_eq!(SecurityDescriptor::from_bytes(&bytes).unwrap(), descriptor);
    let formatted = descriptor.to_sddl().unwrap();
    assert_eq!(
        SecurityDescriptor::from_sddl(&formatted).unwrap(),
        descriptor
    );
    assert!(descriptor.dacl.as_ref().unwrap().is_canonical());
    let inherited = descriptor.dacl.unwrap().inherited(false, None);
    assert_eq!(inherited.aces.len(), 1);
    assert_eq!(inherited.aces[0].flags, 16);
}

#[test]
fn null_empty_and_absent_are_distinct() {
    let null = SecurityDescriptor::from_sddl("D:NO_ACCESS_CONTROL").unwrap();
    let empty = SecurityDescriptor::from_sddl("D:").unwrap();
    let absent = SecurityDescriptor::from_sddl("O:SY").unwrap();
    assert!(null.dacl.is_none());
    assert_ne!(null.control & SE_DACL_PRESENT, 0);
    assert!(empty.dacl.unwrap().aces.is_empty());
    assert_eq!(absent.control & SE_DACL_PRESENT, 0);
}

#[test]
fn invalid_descriptors_and_acl() {
    let mut bytes = SecurityDescriptor::from_sddl("O:SYG:SY")
        .unwrap()
        .to_bytes()
        .unwrap();
    let owner = bytes[4..8].to_vec();
    bytes[8..12].copy_from_slice(&owner);
    assert!(SecurityDescriptor::from_bytes(&bytes).is_err());
    assert!(
        Acl::from_bytes(&[
            2, 0, 24, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 5
        ])
        .is_err()
    );
    for text in [
        "D:(A;;GR;;;WD",
        "D:((A;;GR;;;WD))",
        "D:(A;;0x100000000;;;WD)",
        "D:(A;;GR;;;ZZ)",
        "D:D:",
        "D:(XA;;GR;;;WD)",
    ] {
        assert!(SecurityDescriptor::from_sddl(text).is_err());
    }
}

#[test]
fn object_guid_layout() {
    let descriptor =
        SecurityDescriptor::from_sddl("D:(OA;;GR;00112233-4455-6677-8899-aabbccddeeff;;WD)")
            .unwrap();
    let acl = descriptor.dacl.unwrap();
    assert_eq!(acl.revision, 4);
    assert_eq!(
        acl.aces[0].object_type,
        Some([
            0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff
        ])
    );
    assert_eq!(Acl::from_bytes(&acl.to_bytes().unwrap()).unwrap(), acl);
}
