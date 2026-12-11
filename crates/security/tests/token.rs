// SPDX-License-Identifier: GPL-3.0-or-later

//! Hand-derived expected access masks from the public MS-DTYP access check
//! ordering rules and Microsoft Learn Mandatory Integrity Control documentation.
use xenora_security::*;

const MAPPING: GenericMapping = GenericMapping {
    generic_read: 1 | 0x20000,
    generic_write: 2 | 0x20000,
    generic_execute: 4 | 0x20000,
    generic_all: 7 | 0xf0000,
};

fn sid(value: &str) -> Sid {
    value.parse().unwrap()
}
fn token() -> SecurityToken {
    SecurityToken::synthetic(Luid::from_raw(100))
        .duplicate(
            2,
            Luid::from_raw(101),
            TokenType::Impersonation,
            ImpersonationLevel::Identification,
        )
        .unwrap()
}
fn ace(kind: AceKind, flags: u8, mask: u32, who: &str) -> Ace {
    Ace {
        kind,
        flags,
        mask,
        sid: sid(who),
        object_type: None,
        inherited_object_type: None,
    }
}
fn sd(aces: Vec<Ace>) -> SecurityDescriptor {
    SecurityDescriptor {
        control: 4,
        dacl: Some(Acl { revision: 2, aces }),
        ..SecurityDescriptor::default()
    }
}
fn grant(token: &SecurityToken, sd: &SecurityDescriptor, requested: u32) -> u32 {
    access_check(token, sd, requested, MAPPING)
        .unwrap()
        .granted_access
}

#[test]
fn absent_null_empty_and_ordered_dacl() {
    let token = token();
    assert_eq!(grant(&token, &SecurityDescriptor::default(), 7), 7);
    assert_eq!(
        grant(
            &token,
            &SecurityDescriptor {
                control: 4,
                ..SecurityDescriptor::default()
            },
            7
        ),
        7
    );
    assert_eq!(grant(&token, &sd(vec![]), 7), 0);
    let deny = ace(AceKind::Deny, 0, 2, "S-1-1-0");
    let allow = ace(AceKind::Allow, 0, 7, "S-1-1-0");
    let inherit_only = ace(AceKind::Deny, 8, 4, "S-1-1-0");
    assert_eq!(
        grant(
            &token,
            &sd(vec![inherit_only, deny.clone(), allow.clone()]),
            0x02000000
        ),
        5
    );
    assert_eq!(grant(&token, &sd(vec![allow, deny]), 2), 2);
}

#[test]
fn mandatory_integrity_applies_before_null_dacl() {
    let mut token = token();
    let mut descriptor = SecurityDescriptor {
        control: 16,
        sacl: Some(Acl {
            revision: 2,
            aces: vec![ace(AceKind::MandatoryLabel, 0, 1, "S-1-16-12288")],
        }),
        ..SecurityDescriptor::default()
    };
    assert_eq!(grant(&token, &descriptor, 0x80000000), 0x20001);
    assert_eq!(grant(&token, &descriptor, 0x40000000), 0);
    assert_eq!(grant(&token, &descriptor, 0x10000), 0);
    assert_eq!(grant(&token, &descriptor, 0x02000000), 0x20005);
    token.integrity_level = IntegrityLevel::High;
    assert_eq!(grant(&token, &descriptor, 0x40000000), 0x20002);
    token.integrity_level = IntegrityLevel::Medium;
    descriptor.sacl.as_mut().unwrap().aces[0].mask = 7;
    assert_eq!(grant(&token, &descriptor, 0x80000000), 0);
    assert_eq!(grant(&token, &descriptor, 0x20000000), 0);
}

#[test]
fn deny_only_and_restricted_access_require_both_passes() {
    let token = token();
    let restricted = token
        .create_restricted(
            2,
            Luid::from_raw(102),
            0,
            &[sid("S-1-5-32-545")],
            &[],
            &[sid("S-1-5-12")],
        )
        .unwrap();
    assert!(!restricted.is_member(&sid("S-1-5-32-545")));
    let denied = ace(AceKind::Deny, 0, 2, "S-1-5-32-545");
    let ordinary = ace(AceKind::Allow, 0, 7, "S-1-1-0");
    let restricting = ace(AceKind::Allow, 0, 3, "S-1-5-12");
    assert_eq!(
        grant(
            &restricted,
            &sd(vec![denied, ordinary.clone(), restricting.clone()]),
            0x02000000
        ),
        1
    );
    assert_eq!(grant(&restricted, &sd(vec![ordinary]), 1), 0);
    assert_eq!(grant(&restricted, &sd(vec![restricting]), 1), 0);
    assert!(
        restricted
            .create_restricted(2, Luid::from_raw(103), 0, &[], &[], &[sid("S-1-5-11")])
            .is_err()
    );
    let write_only = token
        .create_restricted(2, Luid::from_raw(104), 8, &[], &[], &[sid("S-1-5-12")])
        .unwrap();
    assert_eq!(
        grant(
            &write_only,
            &sd(vec![ace(AceKind::Allow, 0, 7, "S-1-1-0")]),
            0x02000000
        ),
        5
    );
}

#[test]
fn owner_and_privilege_access() {
    let mut token = token();
    let mut descriptor = sd(vec![]);
    descriptor.owner = Some(sid("S-1-5-1000"));
    assert_eq!(grant(&token, &descriptor, 0x60000), 0x60000);
    descriptor
        .dacl
        .as_mut()
        .unwrap()
        .aces
        .push(ace(AceKind::Deny, 0, 0x40000, "S-1-3-4"));
    assert_eq!(grant(&token, &descriptor, 0x40000), 0);
    assert_eq!(grant(&token, &descriptor, 0x80000), 0);
    let take = lookup_privilege_value("SeTakeOwnershipPrivilege").unwrap();
    token
        .privileges
        .iter_mut()
        .find(|p| p.luid == take)
        .unwrap()
        .attributes = 2;
    let answer = access_check(&token, &descriptor, 0x80000, MAPPING).unwrap();
    assert_eq!(answer.granted_access, 0x80000);
    assert_eq!(answer.privileges_used, vec![take]);
    assert_eq!(
        access_check(&token, &descriptor, 0x1000000, MAPPING),
        Err(TokenError::PrivilegeNotHeld)
    );
    let filtered = token
        .create_restricted(2, Luid::from_raw(104), 1, &[], &[], &[])
        .unwrap();
    assert!(!filtered.has_privilege(take));
    assert!(filtered.has_privilege(lookup_privilege_value("SeChangeNotifyPrivilege").unwrap()));
}

#[test]
fn invalid_impersonation_and_mapping_are_errors() {
    let token = token();
    assert_eq!(
        token.duplicate(
            0,
            Luid::from_raw(102),
            TokenType::Impersonation,
            ImpersonationLevel::Identification
        ),
        Err(TokenError::AccessDenied)
    );
    assert_eq!(
        token.duplicate(
            2,
            Luid::from_raw(102),
            TokenType::Impersonation,
            ImpersonationLevel::Delegation
        ),
        Err(TokenError::BadImpersonationLevel)
    );
    let anonymous = token
        .duplicate(
            2,
            Luid::from_raw(102),
            TokenType::Impersonation,
            ImpersonationLevel::Anonymous,
        )
        .unwrap();
    assert_eq!(
        access_check(&anonymous, &SecurityDescriptor::default(), 1, MAPPING),
        Err(TokenError::BadImpersonationLevel)
    );
    let invalid = GenericMapping {
        generic_all: 0x80000000,
        ..MAPPING
    };
    assert_eq!(
        access_check(&token, &SecurityDescriptor::default(), 1, invalid),
        Err(TokenError::InvalidParameter)
    );
}
