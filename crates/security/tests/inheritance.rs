// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_security::{
    CONTAINER_INHERIT_ACE, Error, GenericMapping, INHERIT_ONLY_ACE, INHERITED_ACE,
    OBJECT_INHERIT_ACE, SecurityDescriptor,
};

const MAPPING: GenericMapping = GenericMapping {
    generic_read: 1,
    generic_write: 2,
    generic_execute: 4,
    generic_all: 7,
};

#[test]
fn container_creator_entries_rebind_for_each_generation() {
    let parent = SecurityDescriptor::from_sddl("D:(A;OICI;GR;;;CO)(A;CI;GW;;;CG)").unwrap();
    let mut child = SecurityDescriptor::from_sddl("O:SYG:BUD:(D;;0x4;;;WD)").unwrap();
    child
        .inherit_from_with_mapping(&parent, true, None, MAPPING)
        .unwrap();
    let entries = &child.dacl.as_ref().unwrap().aces;
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[0].flags, 0);
    assert_eq!(entries[1].flags, INHERITED_ACE);
    assert_eq!(entries[1].sid, *child.owner.as_ref().unwrap());
    assert_eq!(entries[1].mask, 1);
    assert_eq!(
        entries[2].flags,
        INHERITED_ACE | INHERIT_ONLY_ACE | OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
    );
    assert_eq!(entries[2].sid.to_string(), "S-1-3-0");
    assert_eq!(entries[2].mask, 0x8000_0000);
    assert_eq!(entries[3].flags, INHERITED_ACE);
    assert_eq!(entries[3].sid, *child.group.as_ref().unwrap());
    assert_eq!(entries[3].mask, 2);
    assert_eq!(
        entries[4].flags,
        INHERITED_ACE | INHERIT_ONLY_ACE | CONTAINER_INHERIT_ACE
    );
    assert_eq!(entries[4].sid.to_string(), "S-1-3-1");
    assert_eq!(entries[4].mask, 0x4000_0000);

    let mut leaf = SecurityDescriptor::from_sddl("O:BUG:SY").unwrap();
    leaf.inherit_from_with_mapping(&child, false, None, MAPPING)
        .unwrap();
    let entries = &leaf.dacl.as_ref().unwrap().aces;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].sid, *leaf.owner.as_ref().unwrap());
    assert_eq!(entries[0].mask, 1);
    assert_eq!(entries[0].flags, INHERITED_ACE);
}

#[test]
fn inheritance_only_no_propagate_and_generic_rights() {
    let parent =
        SecurityDescriptor::from_sddl("D:(A;OI;GR;;;CO)(A;CINP;GW;;;CG)(A;CI;GX;;;WD)").unwrap();
    let mut child = SecurityDescriptor::from_sddl("G:SY").unwrap();
    child
        .inherit_from_with_mapping(&parent, true, None, MAPPING)
        .unwrap();
    let entries = &child.dacl.as_ref().unwrap().aces;
    assert_eq!(entries.len(), 4);
    assert_eq!(
        entries[0].flags,
        INHERITED_ACE | INHERIT_ONLY_ACE | OBJECT_INHERIT_ACE
    );
    assert_eq!(entries[0].sid.to_string(), "S-1-3-0");
    assert_eq!(entries[0].mask, 0x8000_0000);
    assert_eq!(entries[1].flags, INHERITED_ACE);
    assert_eq!(entries[1].sid.to_string(), "S-1-5-18");
    assert_eq!(entries[1].mask, 2);
    assert_eq!(entries[2].mask, 4);
    assert_eq!(entries[2].flags, INHERITED_ACE);
    assert_eq!(entries[3].mask, 0x2000_0000);
    assert_eq!(
        entries[3].flags,
        INHERITED_ACE | INHERIT_ONLY_ACE | CONTAINER_INHERIT_ACE
    );
}

#[test]
fn missing_context_and_protected_acl() {
    let parent = SecurityDescriptor::from_sddl("D:(A;OI;GR;;;CO)").unwrap();
    let mut child = SecurityDescriptor::from_sddl("D:(A;;GR;;;WD)").unwrap();
    let before = child.clone();
    assert_eq!(
        child.inherit_from_with_mapping(&parent, false, None, MAPPING),
        Err(Error::InvalidDescriptor),
    );
    assert_eq!(child, before);

    let mut protected = SecurityDescriptor::from_sddl("D:P(A;;GR;;;WD)").unwrap();
    let before = protected.clone();
    protected
        .inherit_from_with_mapping(&parent, false, None, MAPPING)
        .unwrap();
    assert_eq!(protected, before);
}

#[test]
fn inheritance_expansion_respects_acl_size_limit() {
    let parent = SecurityDescriptor::from_sddl("D:(A;CI;GR;;;CO)").unwrap();
    let mut parent = parent;
    let acl = parent.dacl.as_mut().unwrap();
    acl.aces = vec![acl.aces[0].clone(); 2000];
    assert!(parent.to_bytes().is_ok());
    let mut child = SecurityDescriptor::from_sddl("O:SY").unwrap();
    let before = child.clone();
    assert_eq!(
        child.inherit_from_with_mapping(&parent, true, None, MAPPING),
        Err(Error::Overflow),
    );
    assert_eq!(child, before);
}

#[test]
fn sacl_audit_flags_survive_the_split() {
    let parent = SecurityDescriptor::from_sddl("S:(AU;OICISAFA;GR;;;CO)").unwrap();
    let mut child = SecurityDescriptor::from_sddl("O:SY").unwrap();
    child
        .inherit_from_with_mapping(&parent, true, None, MAPPING)
        .unwrap();
    let entries = &child.sacl.as_ref().unwrap().aces;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].flags, 0xc0 | INHERITED_ACE);
    assert_eq!(
        entries[1].flags,
        0xc0 | INHERITED_ACE | INHERIT_ONLY_ACE | OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
    );
}

#[test]
fn refuses_effective_creator_server_without_server_context() {
    let parent = SecurityDescriptor::from_sddl("D:(A;OI;GR;;;S-1-3-2)").unwrap();
    let mut child = SecurityDescriptor::from_sddl("O:SY").unwrap();
    let before = child.clone();
    assert_eq!(
        child.inherit_from_with_mapping(&parent, false, None, MAPPING),
        Err(Error::Unsupported),
    );
    assert_eq!(child, before);
}
