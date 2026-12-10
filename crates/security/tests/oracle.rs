// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_security::{Acl, SE_SELF_RELATIVE, SecurityDescriptor, Sid};

fn decode_hex(encoded: &str) -> Vec<u8> {
    assert_eq!(encoded.len() % 2, 0);
    (0..encoded.len())
        .step_by(2)
        .map(|offset| u8::from_str_radix(&encoded[offset..offset + 2], 16).unwrap())
        .collect()
}

#[test]
fn independent_wire_fixtures() {
    for (index, row) in include_str!("dtyp_sddl_oracle.tsv").lines().enumerate() {
        let (sddl, hex) = row.split_once('\t').unwrap();
        let expected = decode_hex(hex);
        let descriptor = SecurityDescriptor::from_sddl(sddl)
            .unwrap_or_else(|error| panic!("fixture {index}: {sddl}: {error:?}"));
        assert_eq!(
            descriptor.make_self_relative().unwrap(),
            expected,
            "fixture {index}: {sddl}"
        );
        let parsed = SecurityDescriptor::from_bytes(&expected).unwrap();
        for (field, sid) in [(4, &parsed.owner), (8, &parsed.group)] {
            let offset =
                u32::from_le_bytes(expected[field..field + 4].try_into().unwrap()) as usize;
            if let Some(sid) = sid {
                let size = 8 + 4 * usize::from(expected[offset + 1]);
                let wire = &expected[offset..offset + size];
                assert_eq!(Sid::from_bytes(wire).unwrap(), *sid);
                assert_eq!(sid.to_bytes().unwrap(), wire);
            } else {
                assert_eq!(offset, 0);
            }
        }
        for (field, acl) in [(12, &parsed.sacl), (16, &parsed.dacl)] {
            let offset =
                u32::from_le_bytes(expected[field..field + 4].try_into().unwrap()) as usize;
            if let Some(acl) = acl {
                let size = usize::from(u16::from_le_bytes(
                    expected[offset + 2..offset + 4].try_into().unwrap(),
                ));
                let wire = &expected[offset..offset + size];
                assert_eq!(Acl::from_bytes(wire).unwrap(), *acl);
                assert_eq!(acl.to_bytes().unwrap(), wire);
            } else {
                assert_eq!(offset, 0);
            }
        }
        let absolute = parsed.to_absolute();
        assert_eq!(absolute.control & SE_SELF_RELATIVE, 0);
        assert_eq!(absolute.make_self_relative().unwrap(), expected);
        let formatted = parsed.to_sddl().unwrap();
        assert_eq!(
            SecurityDescriptor::from_sddl(&formatted)
                .unwrap()
                .make_self_relative()
                .unwrap(),
            expected,
            "fixture {index}: {formatted}"
        );
    }
}

#[test]
fn bounded_invalid_input_validation() {
    // Each iteration uses values already present in the independent oracle
    // corpus. Reject known-invalid structural variants and ensure that
    // truncations from all four parser families finish without panic.
    let rows: Vec<_> = include_str!("dtyp_sddl_oracle.tsv")
        .lines()
        .map(|row| row.split_once('\t').unwrap())
        .collect();
    let mut tested = 0;
    for sample in 0..4096usize {
        let (sddl, hex) = rows[9 + sample % 24];
        let expected = decode_hex(hex);

        let mut sid = expected[20..32].to_vec();
        sid[1] = 16 + (sample % 240) as u8;
        sid[8..12].copy_from_slice(&(sample as u32).to_le_bytes());
        assert!(Sid::from_bytes(&sid).is_err());
        tested += 1;

        let dacl_offset = u32::from_le_bytes(expected[16..20].try_into().unwrap()) as usize;
        let mut acl = expected[dacl_offset..].to_vec();
        let invalid_size = [0u16, 1, 7, u16::MAX][sample % 4];
        acl[10..12].copy_from_slice(&invalid_size.to_le_bytes());
        acl[12..16].copy_from_slice(&(sample as u32).to_le_bytes());
        assert!(Acl::from_bytes(&acl).is_err());
        tested += 1;

        let mut descriptor = expected.clone();
        let invalid_offset = [4u32, 20, 21, u32::MAX][sample % 4];
        descriptor[8..12].copy_from_slice(&invalid_offset.to_le_bytes());
        descriptor[28..32].copy_from_slice(&(sample as u32).to_le_bytes());
        assert!(SecurityDescriptor::from_bytes(&descriptor).is_err());
        tested += 1;

        let invalid_text = match sample % 4 {
            0 => format!("{sddl}(A;;GR;;;S-1-5-{sample}"),
            1 => format!(
                "D:{}(A;;GR;;;S-1-5-{sample}){sddl}",
                "(".repeat(1 + sample % 128)
            ),
            2 => format!(
                "D:(A;;0x{:x};;;WD)",
                u64::from(u32::MAX) + sample as u64 + 1
            ),
            _ => format!("{sddl}D:(A;;GR;;;S-1-5-{sample})"),
        };
        assert!(SecurityDescriptor::from_sddl(&invalid_text).is_err());
        tested += 1;

        let original_sid = &expected[20..32];
        let original_acl = &expected[dacl_offset..];
        assert!(Sid::from_bytes(&original_sid[..sample % original_sid.len()]).is_err());
        assert!(Acl::from_bytes(&original_acl[..sample % original_acl.len()]).is_err());
        assert!(SecurityDescriptor::from_bytes(&expected[..sample % expected.len()]).is_err());
        let _ = SecurityDescriptor::from_sddl(&sddl[..sample % sddl.len()]);
    }
    assert_eq!(tested, 16_384);
}
