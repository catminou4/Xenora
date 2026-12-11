// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_security::*;

const MAPPING: GenericMapping = GenericMapping {
    generic_read: 1,
    generic_write: 2,
    generic_execute: 4,
    generic_all: 7,
};

fn node(level: u16, byte: u8) -> ObjectType {
    ObjectType {
        level,
        guid: [byte; 16],
    }
}

fn token() -> SecurityToken {
    SecurityToken::synthetic(Luid::from_raw(100))
        .duplicate(
            TOKEN_DUPLICATE,
            Luid::from_raw(101),
            TokenType::Impersonation,
            ImpersonationLevel::Identification,
        )
        .unwrap()
}

fn object_ace(kind: AceKind, guid: u8, mask: u32, who: &str) -> Ace {
    Ace {
        kind,
        flags: 0,
        mask,
        sid: who.parse().unwrap(),
        object_type: Some([guid; 16]),
        inherited_object_type: None,
    }
}

fn descriptor(aces: Vec<Ace>) -> SecurityDescriptor {
    SecurityDescriptor {
        control: SE_DACL_PRESENT,
        owner: Some("S-1-5-1000".parse().unwrap()),
        group: Some("S-1-5-32-545".parse().unwrap()),
        dacl: Some(Acl { revision: 4, aces }),
        sacl: None,
    }
}

#[test]
fn ancestor_scope_and_ordered_sibling_decisions() {
    let descriptor = descriptor(vec![
        object_ace(AceKind::DenyObject, 3, 1, "S-1-1-0"),
        object_ace(AceKind::AllowObject, 1, 1, "S-1-1-0"),
        object_ace(AceKind::DenyObject, 9, 1, "S-1-1-0"),
    ]);
    let result = access_check_by_type(
        &token(),
        &descriptor,
        1,
        MAPPING,
        &[node(0, 1), node(1, 2), node(2, 3), node(1, 4)],
        None,
    )
    .unwrap();
    assert_eq!(
        result.iter().map(|r| r.granted_access).collect::<Vec<_>>(),
        [0, 0, 0, 1]
    );
    assert_eq!(
        result.iter().map(|r| r.access_status).collect::<Vec<_>>(),
        [false, false, false, true]
    );
}

#[test]
fn principal_self_replaces_guest_ace_sid() {
    let descriptor = descriptor(vec![object_ace(AceKind::AllowObject, 1, 2, "S-1-5-10")]);
    let types = [node(0, 1)];
    let token = token();
    assert_eq!(
        access_check_by_type(&token, &descriptor, 2, MAPPING, &types, Some(&token.user)).unwrap()
            [0]
        .granted_access,
        2
    );
    assert_eq!(
        access_check_by_type(&token, &descriptor, 2, MAPPING, &types, None),
        Err(TokenError::Unsupported)
    );
}

#[test]
fn invalid_hierarchy_and_unknown_ancestor_semantics_refused() {
    let descriptor = descriptor(vec![object_ace(AceKind::AllowObject, 2, 1, "S-1-1-0")]);
    let token = token();
    for types in [
        vec![],
        vec![node(1, 1)],
        vec![node(0, 1), node(0, 2)],
        vec![node(0, 1), node(2, 2)],
        vec![node(0, 1), node(1, 1)],
    ] {
        assert_eq!(
            access_check_by_type(&token, &descriptor, 1, MAPPING, &types, None),
            Err(TokenError::InvalidParameter)
        );
    }
    assert_eq!(
        access_check_by_type(
            &token,
            &descriptor,
            1,
            MAPPING,
            &[node(0, 1), node(1, 2)],
            None
        ),
        Err(TokenError::Unsupported)
    );
    assert_eq!(
        access_check_by_type(
            &token,
            &descriptor,
            MAXIMUM_ALLOWED,
            MAPPING,
            &[node(0, 1)],
            None
        ),
        Err(TokenError::Unsupported)
    );
}
