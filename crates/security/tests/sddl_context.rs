// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_security::{Error, SddlContext, SecurityDescriptor, Sid};

#[test]
fn contextual_aliases_cover_local_account_and_root_prefixes() {
    let local: Sid = "S-1-5-21-1-2-3".parse().unwrap();
    let account: Sid = "S-1-5-21-4-5-6".parse().unwrap();
    let root: Sid = "S-1-5-21-7-8-9".parse().unwrap();
    let ctx = SddlContext {
        local_domain: Some(&local),
        account_domain: Some(&account),
        root_domain: Some(&root),
    };
    // Independent literal expected SIDs from MS-DTYP and Win32 SID Strings.
    let cases = [
        ("LA", "S-1-5-21-1-2-3-500"),
        ("LG", "S-1-5-21-1-2-3-501"),
        ("DA", "S-1-5-21-4-5-6-512"),
        ("DU", "S-1-5-21-4-5-6-513"),
        ("DG", "S-1-5-21-4-5-6-514"),
        ("DC", "S-1-5-21-4-5-6-515"),
        ("DD", "S-1-5-21-4-5-6-516"),
        ("CA", "S-1-5-21-4-5-6-517"),
        ("PA", "S-1-5-21-4-5-6-520"),
        ("CN", "S-1-5-21-4-5-6-522"),
        ("AP", "S-1-5-21-4-5-6-525"),
        ("KA", "S-1-5-21-4-5-6-526"),
        ("RS", "S-1-5-21-4-5-6-553"),
        ("RO", "S-1-5-21-7-8-9-498"),
        ("SA", "S-1-5-21-7-8-9-518"),
        ("EA", "S-1-5-21-7-8-9-519"),
        ("EK", "S-1-5-21-7-8-9-527"),
    ];
    for (alias, numeric) in cases {
        let expected: Sid = numeric.parse().unwrap();
        assert_eq!(Sid::from_sddl_with_context(alias, &ctx).unwrap(), expected);
        assert_eq!(expected.to_sddl_with_context(&ctx).unwrap(), alias);
        assert_eq!(Sid::from_sddl(alias), Err(Error::InvalidSid));
        assert_eq!(expected.to_sddl().unwrap(), numeric);
    }
    assert_eq!(
        Sid::from_sddl_with_context("WD", &ctx).unwrap().to_string(),
        "S-1-1-0"
    );
    for numeric in [
        "S-1-5-21-1-2-3-512",
        "S-1-5-21-4-5-6-519",
        "S-1-5-21-4-5-6-527",
        "S-1-5-21-7-8-9-500",
        "S-1-5-21-4-5-6-999",
    ] {
        let sid: Sid = numeric.parse().unwrap();
        assert_eq!(sid.to_sddl_with_context(&ctx).unwrap(), numeric);
    }
}

#[test]
fn contextual_descriptor_resolves_each_sid_position() {
    let local: Sid = "S-1-5-21-1-2-3".parse().unwrap();
    let account: Sid = "S-1-5-21-4-5-6".parse().unwrap();
    let root: Sid = "S-1-5-21-7-8-9".parse().unwrap();
    let ctx = SddlContext {
        local_domain: Some(&local),
        account_domain: Some(&account),
        root_domain: Some(&root),
    };
    let compact = "O:LAG:DUD:(A;;0x1;;;EA)S:(AU;SA;0x2;;;LG)";
    let numeric = concat!(
        "O:S-1-5-21-1-2-3-500G:S-1-5-21-4-5-6-513",
        "D:(A;;0x1;;;S-1-5-21-7-8-9-519)",
        "S:(AU;SA;0x2;;;S-1-5-21-1-2-3-501)"
    );
    let actual = SecurityDescriptor::from_sddl_with_context(compact, &ctx).unwrap();
    let expected = SecurityDescriptor::from_sddl(numeric).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(actual.to_sddl_with_context(&ctx).unwrap(), compact);
    assert_eq!(actual.to_sddl().unwrap(), numeric);
    assert_eq!(actual.to_bytes().unwrap(), expected.to_bytes().unwrap());
    assert!(SecurityDescriptor::from_sddl(compact).is_err());
    assert!(
        SecurityDescriptor::from_sddl_with_context("D:(XA;;0x1;;;DU;(@User.X == 1))", &ctx)
            .is_err()
    );
}

#[test]
fn missing_or_malformed_prefixes_are_rejected() {
    let domain: Sid = "S-1-5-21-4-5-6".parse().unwrap();
    let ctx = SddlContext {
        account_domain: Some(&domain),
        ..Default::default()
    };
    for alias in ["LA", "LG", "EA", "EK", "RO", "SA"] {
        assert_eq!(
            Sid::from_sddl_with_context(alias, &ctx),
            Err(Error::InvalidSid)
        );
    }
    assert!(SecurityDescriptor::from_sddl_with_context("O:DAG:EA", &ctx).is_err());
    let sid: Sid = "S-1-5-21-1-2-3-500".parse().unwrap();
    assert_eq!(sid.to_sddl_with_context(&ctx).unwrap(), sid.to_string());
    for prefix in ["S-1-5-32", "S-1-15-21-1-2-3", "S-1-5-21-1-2-3-500"] {
        let bad: Sid = prefix.parse().unwrap();
        let ctx = SddlContext {
            local_domain: Some(&bad),
            ..Default::default()
        };
        assert_eq!(
            Sid::from_sddl_with_context("LA", &ctx),
            Err(Error::InvalidSid)
        );
        assert_eq!(sid.to_sddl_with_context(&ctx), Err(Error::InvalidSid));
        assert!(SecurityDescriptor::from_sddl_with_context("O:LA", &ctx).is_err());
    }
}

#[test]
fn modern_fixed_aliases_and_well_known_types() {
    // Microsoft Learn SID Strings and Well-known SIDs, MS-DTYP 2.4.2.4.
    for (alias, text, kind) in [
        ("HO", "S-1-5-32-584", 120),
        ("SH", "S-1-5-32-585", 121),
        ("UD", "S-1-5-84-0-0-0-0-0", 98),
    ] {
        let expected: Sid = text.parse().unwrap();
        assert_eq!(Sid::from_sddl(alias).unwrap(), expected);
        assert_eq!(expected.to_sddl().unwrap(), alias);
        assert_eq!(Sid::well_known(kind, None).unwrap(), expected);
    }
    let domain: Sid = "S-1-5-21-1-2-3".parse().unwrap();
    assert_eq!(
        Sid::well_known(100, Some(&domain)).unwrap().to_string(),
        "S-1-5-21-1-2-3-522"
    );
    assert!(Sid::well_known(38, Some(&"S-1-1-0".parse().unwrap())).is_err());
}
