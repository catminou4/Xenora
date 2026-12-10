// SPDX-License-Identifier: GPL-3.0-or-later

//! Win64 token information layouts for synthetic guest tokens. Embedded
//! pointers name data in the caller's guest output buffer. No host pointers
//! or operating-system token handles are used.

use xenora_security::{
    ElevationType, LuidAndAttributes, SE_GROUP_INTEGRITY, SE_GROUP_INTEGRITY_ENABLED,
    SE_GROUP_USE_FOR_DENY_ONLY, SecurityToken, Sid, SidAndAttributes, TokenType,
};

const INVALID_PARAMETER: u32 = 87;
const NOT_SUPPORTED: u32 = 50;
const MAX_ENTRIES: usize = 1024;

fn dword(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn qword(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn append_pointer(
    bytes: &mut Vec<u8>,
    output: u64,
    pointer_offset: usize,
    data: &[u8],
) -> Result<(), u32> {
    let target = output
        .checked_add(bytes.len() as u64)
        .ok_or(INVALID_PARAMETER)?;
    target
        .checked_add(data.len() as u64)
        .ok_or(INVALID_PARAMETER)?;
    qword(bytes, pointer_offset, target);
    bytes.extend_from_slice(data);
    Ok(())
}
fn sid_bytes(sid: &Sid) -> Result<Vec<u8>, u32> {
    sid.to_bytes().map_err(|_| INVALID_PARAMETER)
}
fn sid_record(sid: &Sid, attributes: Option<u32>, output: u64) -> Result<Vec<u8>, u32> {
    let mut bytes = vec![0; if attributes.is_some() { 16 } else { 8 }];
    if let Some(attributes) = attributes {
        dword(&mut bytes, 8, attributes);
    }
    append_pointer(&mut bytes, output, 0, &sid_bytes(sid)?)?;
    Ok(bytes)
}
fn groups(entries: &[SidAndAttributes], output: u64) -> Result<Vec<u8>, u32> {
    if entries.len() > MAX_ENTRIES {
        return Err(INVALID_PARAMETER);
    }
    let mut bytes = vec![0; 8 + 16 * entries.len()];
    dword(&mut bytes, 0, entries.len() as u32);
    for (index, entry) in entries.iter().enumerate() {
        let offset = 8 + 16 * index;
        dword(&mut bytes, offset + 8, entry.attributes);
        append_pointer(&mut bytes, output, offset, &sid_bytes(&entry.sid)?)?;
    }
    Ok(bytes)
}
fn privileges(entries: &[LuidAndAttributes]) -> Result<Vec<u8>, u32> {
    if entries.len() > MAX_ENTRIES {
        return Err(INVALID_PARAMETER);
    }
    let mut bytes = vec![0; 4 + 12 * entries.len()];
    dword(&mut bytes, 0, entries.len() as u32);
    for (index, entry) in entries.iter().enumerate() {
        let offset = 4 + 12 * index;
        qword(&mut bytes, offset, entry.luid.to_raw());
        dword(&mut bytes, offset + 8, entry.attributes);
    }
    Ok(bytes)
}

/// Construct one `TOKEN_INFORMATION_CLASS` result. Passing zero as `output`
/// computes the same required length for a size query. The caller must check
/// the complete output range before performing a write.
pub(super) fn encode_information(
    token: &SecurityToken,
    class: u32,
    output: u64,
) -> Result<Vec<u8>, u32> {
    if token.groups.len() > MAX_ENTRIES
        || token.privileges.len() > MAX_ENTRIES
        || token.restricted_sids.len() > MAX_ENTRIES
    {
        return Err(INVALID_PARAMETER);
    }
    let has_restrictions = token.is_restricted()
        || token.restriction_flags != 0
        || token
            .groups
            .iter()
            .any(|group| group.attributes & SE_GROUP_USE_FOR_DENY_ONLY != 0);
    let value = match class {
        1 => sid_record(&token.user, Some(0), output)?, // TokenUser
        2 => groups(&token.groups, output)?,            // TokenGroups
        3 => privileges(&token.privileges)?,            // TokenPrivileges
        4 => sid_record(&token.owner, None, output)?,   // TokenOwner
        5 => sid_record(&token.primary_group, None, output)?, // TokenPrimaryGroup
        6 => {
            // TokenDefaultDacl
            let mut bytes = vec![0; 8];
            if let Some(acl) = &token.default_dacl {
                let data = acl.to_bytes().map_err(|_| INVALID_PARAMETER)?;
                append_pointer(&mut bytes, output, 0, &data)?;
            }
            bytes
        }
        7 => {
            // TokenSource: eight-character source name and LUID
            let mut bytes = vec![0; 16];
            bytes[..6].copy_from_slice(b"XENORA");
            qword(&mut bytes, 8, token.authentication_id.to_raw());
            bytes
        }
        8 => (token.token_type as u32).to_le_bytes().to_vec(),
        9 => {
            // TokenImpersonationLevel
            if token.token_type != TokenType::Impersonation {
                return Err(INVALID_PARAMETER);
            }
            (token.impersonation_level as u32).to_le_bytes().to_vec()
        }
        10 => {
            // TokenStatistics
            let mut bytes = vec![0; 56];
            qword(&mut bytes, 0, token.token_id.to_raw());
            qword(&mut bytes, 8, token.authentication_id.to_raw());
            qword(&mut bytes, 16, i64::MAX as u64); // synthetic token has no expiration
            dword(&mut bytes, 24, token.token_type as u32);
            dword(&mut bytes, 28, token.impersonation_level as u32);
            // DynamicCharged and DynamicAvailable are zero, as the guest
            // token model has no token-owned dynamic kernel allocation pool.
            dword(&mut bytes, 40, token.groups.len() as u32);
            dword(&mut bytes, 44, token.privileges.len() as u32);
            qword(&mut bytes, 48, token.modified_id.to_raw());
            bytes
        }
        11 => groups(&token.restricted_sids, output)?,
        12 => token.session_id.to_le_bytes().to_vec(),
        18 => (token.elevation as u32).to_le_bytes().to_vec(),
        20 => u32::from(token.elevation == ElevationType::Full)
            .to_le_bytes()
            .to_vec(),
        21 => u32::from(has_restrictions).to_le_bytes().to_vec(),
        // VirtualizationAllowed, VirtualizationEnabled and UIAccess. These
        // facilities do not exist in the local guest runtime.
        23 | 24 | 26 => 0u32.to_le_bytes().to_vec(),
        25 => sid_record(
            &token.integrity_level.sid(),
            Some(SE_GROUP_INTEGRITY | SE_GROUP_INTEGRITY_ENABLED),
            output,
        )?,
        27 => 1u32.to_le_bytes().to_vec(), // TokenMandatoryPolicy (NO_WRITE_UP)
        29 => u32::from(token.app_container_sid.is_some())
            .to_le_bytes()
            .to_vec(),
        31 => {
            // TokenAppContainerSid
            match &token.app_container_sid {
                Some(sid) => sid_record(sid, None, output)?,
                None => vec![0; 8],
            }
        }
        // TokenAccessInformation includes implementation-specific SID hash
        // tables. Linked tokens and account/session policy objects are also
        // outside this synthetic representation.
        13..=17 | 19 | 22 | 28 | 30 | 32..=49 => return Err(NOT_SUPPORTED),
        _ => return Err(INVALID_PARAMETER),
    };
    output
        .checked_add(value.len() as u64)
        .ok_or(INVALID_PARAMETER)?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xenora_security::{ImpersonationLevel, Luid, TOKEN_DUPLICATE};

    #[test]
    fn token_user_and_statistics_win64_offsets() {
        let primary = SecurityToken::synthetic(Luid::from_raw(0x1234));
        let user = encode_information(&primary, 1, 0x5000).unwrap();
        assert_eq!(
            user,
            [
                0x10, 0x50, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 5, 0xe8,
                3, 0, 0
            ]
        );
        let duplicate = primary
            .duplicate(
                TOKEN_DUPLICATE,
                Luid::from_raw(0x2345),
                TokenType::Impersonation,
                ImpersonationLevel::Identification,
            )
            .unwrap();
        let stats = encode_information(&duplicate, 10, 0).unwrap();
        assert_eq!(stats.len(), 56);
        assert_eq!(&stats[..8], &0x2345u64.to_le_bytes());
        assert_eq!(&stats[8..16], &0x1234u64.to_le_bytes());
        assert_eq!(&stats[24..32], &[2, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(&stats[48..56], &0x2345u64.to_le_bytes());
        assert!(encode_information(&primary, 1, u64::MAX).is_err());
    }

    #[test]
    fn token_groups_and_privilege_buffers() {
        let token = SecurityToken::synthetic(Luid::from_raw(7));
        let data = encode_information(&token, 2, 0x1000).unwrap();
        assert_eq!(&data[..8], &[4, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&data[8..16], &0x1048u64.to_le_bytes());
        assert_eq!(&data[72..84], &[1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        let privileges = encode_information(&token, 3, 0).unwrap();
        assert_eq!(privileges.len(), 28);
        assert_eq!(&privileges[..4], &[2, 0, 0, 0]);
        assert_eq!(encode_information(&token, 22, 0), Err(NOT_SUPPORTED));
    }
}
