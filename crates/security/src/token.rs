// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic guest token state and discretionary access evaluation.
//!
//! Sources: MS-DTYP 2.4.5 (ACE) and 2.5.3 (access checks), and the public
//! Microsoft Learn documentation for TOKEN_INFORMATION_CLASS,
//! CreateRestrictedToken, DuplicateTokenEx and Mandatory Integrity Control.

use crate::{Ace, AceKind, Acl, SecurityDescriptor, Sid};

/// Token access right (`TOKEN_DUPLICATE`).
pub const TOKEN_DUPLICATE: u32 = 0x0002;
/// Group attribute (`SE_GROUP_MANDATORY`).
pub const SE_GROUP_MANDATORY: u32 = 0x0001;
/// Group attribute (`SE_GROUP_ENABLED_BY_DEFAULT`).
pub const SE_GROUP_ENABLED_BY_DEFAULT: u32 = 0x0002;
/// Group attribute (`SE_GROUP_ENABLED`).
pub const SE_GROUP_ENABLED: u32 = 0x0004;
/// Group attribute (`SE_GROUP_OWNER`).
pub const SE_GROUP_OWNER: u32 = 0x0008;
/// Group attribute (`SE_GROUP_USE_FOR_DENY_ONLY`).
pub const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x0010;
/// Group attribute (`SE_GROUP_INTEGRITY`).
pub const SE_GROUP_INTEGRITY: u32 = 0x0020;
/// Group attribute (`SE_GROUP_INTEGRITY_ENABLED`).
pub const SE_GROUP_INTEGRITY_ENABLED: u32 = 0x0040;
/// Group attribute (`SE_GROUP_LOGON_ID`).
pub const SE_GROUP_LOGON_ID: u32 = 0xc000_0000;
/// Privilege attribute (`SE_PRIVILEGE_ENABLED_BY_DEFAULT`).
pub const SE_PRIVILEGE_ENABLED_BY_DEFAULT: u32 = 0x0001;
/// Privilege attribute (`SE_PRIVILEGE_ENABLED`).
pub const SE_PRIVILEGE_ENABLED: u32 = 0x0002;
/// Privilege attribute (`SE_PRIVILEGE_REMOVED`).
pub const SE_PRIVILEGE_REMOVED: u32 = 0x0004;
/// Privilege attribute (`SE_PRIVILEGE_USED_FOR_ACCESS`).
pub const SE_PRIVILEGE_USED_FOR_ACCESS: u32 = 0x8000_0000;
/// Token filtering option (`DISABLE_MAX_PRIVILEGE`).
pub const DISABLE_MAX_PRIVILEGE: u32 = 0x0001;
/// Token filtering option (`SANDBOX_INERT`).
pub const SANDBOX_INERT: u32 = 0x0002;
/// Token filtering option (`LUA_TOKEN`).
pub const LUA_TOKEN: u32 = 0x0004;
/// Token filtering option (`WRITE_RESTRICTED`).
pub const WRITE_RESTRICTED: u32 = 0x0008;
/// Standard access right (`DELETE`).
pub const DELETE: u32 = 0x0001_0000;
/// Standard access right (`READ_CONTROL`).
pub const READ_CONTROL: u32 = 0x0002_0000;
/// Standard access right (`WRITE_DAC`).
pub const WRITE_DAC: u32 = 0x0004_0000;
/// Standard access right (`WRITE_OWNER`).
pub const WRITE_OWNER: u32 = 0x0008_0000;
/// Standard access right (`ACCESS_SYSTEM_SECURITY`).
pub const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;
/// Maximum access request (`MAXIMUM_ALLOWED`).
pub const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
/// Generic access mask (`GENERIC_ALL`).
pub const GENERIC_ALL: u32 = 0x1000_0000;
/// Generic access mask (`GENERIC_EXECUTE`).
pub const GENERIC_EXECUTE: u32 = 0x2000_0000;
/// Generic access mask (`GENERIC_WRITE`).
pub const GENERIC_WRITE: u32 = 0x4000_0000;
/// Generic access mask (`GENERIC_READ`).
pub const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_BITS: u32 = 0xf000_0000;
const MAX_TOKEN_ENTRIES: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// Token operation failure.
pub enum TokenError {
    /// AccessDenied.
    AccessDenied,
    /// BadImpersonationLevel.
    BadImpersonationLevel,
    /// InvalidParameter.
    InvalidParameter,
    /// PrivilegeNotHeld.
    PrivilegeNotHeld,
    /// Unsupported.
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
/// Guest security locally unique identifier.
pub struct Luid {
    /// Guest low part.
    pub low_part: u32,
    /// Guest high part.
    pub high_part: i32,
}
impl Luid {
    /// Create an identifier from its 64-bit value.
    pub const fn from_raw(raw: u64) -> Self {
        Self {
            low_part: raw as u32,
            high_part: (raw >> 32) as i32,
        }
    }
    /// Return the identifier as a 64-bit value.
    pub const fn to_raw(self) -> u64 {
        ((self.high_part as u32 as u64) << 32) | self.low_part as u64
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
/// Guest token category.
pub enum TokenType {
    /// Primary.
    Primary = 1,
    /// Impersonation.
    Impersonation = 2,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[repr(u32)]
/// Extent of permitted guest impersonation.
pub enum ImpersonationLevel {
    /// Anonymous.
    Anonymous = 0,
    /// Identification.
    Identification = 1,
    /// Impersonation.
    Impersonation = 2,
    /// Delegation.
    Delegation = 3,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[repr(u32)]
/// Mandatory guest integrity level.
pub enum IntegrityLevel {
    /// Untrusted.
    Untrusted = 0,
    /// Low.
    Low = 0x1000,
    /// Medium.
    Medium = 0x2000,
    /// High.
    High = 0x3000,
    /// System.
    System = 0x4000,
    /// Protected.
    Protected = 0x5000,
}
impl IntegrityLevel {
    /// Return the corresponding mandatory label SID.
    pub fn sid(self) -> Sid {
        sid(16, &[self as u32])
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
/// Guest token elevation category.
pub enum ElevationType {
    /// Default.
    Default = 1,
    /// Full.
    Full = 2,
    /// Limited.
    Limited = 3,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Guest security identifier and attributes.
pub struct SidAndAttributes {
    /// Guest sid.
    pub sid: Sid,
    /// Guest attributes.
    pub attributes: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// Guest security privilege identifier and attributes.
pub struct LuidAndAttributes {
    /// Guest luid.
    pub luid: Luid,
    /// Guest attributes.
    pub attributes: u32,
}

// Public Windows privilege names. The LUID assignments are local to Xenora;
// applications obtain them through LookupPrivilegeValue, not hardcoded IDs.
const PRIVILEGE_NAMES: &[&str] = &[
    "SeCreateTokenPrivilege",
    "SeAssignPrimaryTokenPrivilege",
    "SeLockMemoryPrivilege",
    "SeIncreaseQuotaPrivilege",
    "SeMachineAccountPrivilege",
    "SeTcbPrivilege",
    "SeSecurityPrivilege",
    "SeTakeOwnershipPrivilege",
    "SeLoadDriverPrivilege",
    "SeSystemProfilePrivilege",
    "SeSystemtimePrivilege",
    "SeProfileSingleProcessPrivilege",
    "SeIncreaseBasePriorityPrivilege",
    "SeCreatePagefilePrivilege",
    "SeCreatePermanentPrivilege",
    "SeBackupPrivilege",
    "SeRestorePrivilege",
    "SeShutdownPrivilege",
    "SeDebugPrivilege",
    "SeAuditPrivilege",
    "SeSystemEnvironmentPrivilege",
    "SeChangeNotifyPrivilege",
    "SeRemoteShutdownPrivilege",
    "SeUndockPrivilege",
    "SeSyncAgentPrivilege",
    "SeEnableDelegationPrivilege",
    "SeManageVolumePrivilege",
    "SeImpersonatePrivilege",
    "SeCreateGlobalPrivilege",
    "SeTrustedCredManAccessPrivilege",
    "SeRelabelPrivilege",
    "SeIncreaseWorkingSetPrivilege",
    "SeTimeZonePrivilege",
    "SeCreateSymbolicLinkPrivilege",
    "SeDelegateSessionUserImpersonatePrivilege",
];
const SECURITY_PRIVILEGE: Luid = Luid::from_raw(8);
const TAKE_OWNERSHIP_PRIVILEGE: Luid = Luid::from_raw(9);
const CHANGE_NOTIFY_PRIVILEGE: Luid = Luid::from_raw(23);

/// Resolve a named guest privilege.
pub fn lookup_privilege_value(name: &str) -> Option<Luid> {
    PRIVILEGE_NAMES
        .iter()
        .position(|candidate| candidate.eq_ignore_ascii_case(name))
        .map(|index| Luid::from_raw(index as u64 + 2))
}
/// Resolve a guest privilege identifier.
pub fn lookup_privilege_name(luid: Luid) -> Option<&'static str> {
    let index = usize::try_from(luid.to_raw().checked_sub(2)?).ok()?;
    PRIVILEGE_NAMES.get(index).copied()
}

fn sid(authority: u64, subauthorities: &[u32]) -> Sid {
    Sid {
        authority,
        subauthorities: subauthorities.to_vec(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Guest security token state.
pub struct SecurityToken {
    /// Guest token id.
    pub token_id: Luid,
    /// Guest authentication id.
    pub authentication_id: Luid,
    /// Guest modified id.
    pub modified_id: Luid,
    /// Guest token type.
    pub token_type: TokenType,
    /// Guest impersonation level.
    pub impersonation_level: ImpersonationLevel,
    /// Guest user.
    pub user: Sid,
    /// Guest owner.
    pub owner: Sid,
    /// Guest primary group.
    pub primary_group: Sid,
    /// Guest default dacl.
    pub default_dacl: Option<Acl>,
    /// Guest groups.
    pub groups: Vec<SidAndAttributes>,
    /// Guest restricted sids.
    pub restricted_sids: Vec<SidAndAttributes>,
    /// Guest privileges.
    pub privileges: Vec<LuidAndAttributes>,
    /// Guest integrity level.
    pub integrity_level: IntegrityLevel,
    /// Guest elevation.
    pub elevation: ElevationType,
    /// Guest app container sid.
    pub app_container_sid: Option<Sid>,
    /// Guest session id.
    pub session_id: u32,
    /// Guest restriction flags.
    pub restriction_flags: u32,
}

impl SecurityToken {
    /// Local guest identity. IDs are allocated by the caller's process table.
    pub fn synthetic(token_id: Luid) -> Self {
        let user = sid(5, &[1000]);
        let primary_group = sid(5, &[32, 545]);
        let attributes = SE_GROUP_MANDATORY | SE_GROUP_ENABLED_BY_DEFAULT | SE_GROUP_ENABLED;
        Self {
            token_id,
            authentication_id: token_id,
            modified_id: token_id,
            token_type: TokenType::Primary,
            impersonation_level: ImpersonationLevel::Impersonation,
            owner: user.clone(),
            user: user.clone(),
            primary_group: primary_group.clone(),
            default_dacl: Some(Acl {
                revision: 2,
                aces: vec![Ace {
                    kind: AceKind::Allow,
                    flags: 0,
                    mask: GENERIC_ALL,
                    sid: user,
                    object_type: None,
                    inherited_object_type: None,
                }],
            }),
            groups: [sid(1, &[0]), primary_group, sid(5, &[11]), sid(5, &[4])]
                .into_iter()
                .map(|sid| SidAndAttributes { sid, attributes })
                .collect(),
            restricted_sids: Vec::new(),
            privileges: vec![
                LuidAndAttributes {
                    luid: CHANGE_NOTIFY_PRIVILEGE,
                    attributes: SE_PRIVILEGE_ENABLED_BY_DEFAULT | SE_PRIVILEGE_ENABLED,
                },
                LuidAndAttributes {
                    luid: TAKE_OWNERSHIP_PRIVILEGE,
                    attributes: 0,
                },
            ],
            integrity_level: IntegrityLevel::Medium,
            elevation: ElevationType::Default,
            app_container_sid: None,
            session_id: 0,
            restriction_flags: 0,
        }
    }

    /// Report whether the privilege is present and enabled.
    pub fn has_privilege(&self, luid: Luid) -> bool {
        self.privileges.iter().any(|p| {
            p.luid == luid
                && p.attributes & SE_PRIVILEGE_ENABLED != 0
                && p.attributes & SE_PRIVILEGE_REMOVED == 0
        })
    }

    /// Report enabled membership, subject to restricting SIDs.
    pub fn is_member(&self, sid: &Sid) -> bool {
        let primary = self.matches(sid, false);
        primary
            && (!self.is_restricted()
                || self.restricted_sids.is_empty()
                || self.restricted_sids.iter().any(|entry| &entry.sid == sid))
    }

    fn matches(&self, sid: &Sid, deny: bool) -> bool {
        if !deny
            && self.groups.iter().any(|entry| {
                &entry.sid == sid && entry.attributes & SE_GROUP_USE_FOR_DENY_ONLY != 0
            })
        {
            return false;
        }
        let group_match = self.groups.iter().any(|g| {
            &g.sid == sid
                && (if g.attributes & SE_GROUP_USE_FOR_DENY_ONLY != 0 {
                    deny
                } else {
                    g.attributes & SE_GROUP_ENABLED != 0
                })
        });
        if &self.user == sid
            && !self
                .groups
                .iter()
                .any(|g| &g.sid == sid && g.attributes & SE_GROUP_USE_FOR_DENY_ONLY != 0)
        {
            return true;
        }
        group_match
    }

    fn owns(&self, sid: &Sid) -> bool {
        self.matches(sid, false)
            && (&self.user == sid
                || self
                    .groups
                    .iter()
                    .any(|g| &g.sid == sid && g.attributes & SE_GROUP_OWNER != 0))
    }

    /// Report whether the token has restricting SIDs.
    pub fn is_restricted(&self) -> bool {
        !self.restricted_sids.is_empty()
    }

    /// Duplicate a guest token with a distinct caller-allocated ID.
    pub fn duplicate(
        &self,
        granted_access: u32,
        new_id: Luid,
        token_type: TokenType,
        level: ImpersonationLevel,
    ) -> Result<Self, TokenError> {
        if granted_access & TOKEN_DUPLICATE == 0 {
            return Err(TokenError::AccessDenied);
        }
        if !self.bounded() {
            return Err(TokenError::InvalidParameter);
        }
        if self.token_type == TokenType::Impersonation
            && (level > self.impersonation_level
                || (token_type == TokenType::Primary
                    && self.impersonation_level < ImpersonationLevel::Impersonation))
        {
            return Err(TokenError::BadImpersonationLevel);
        }
        let mut duplicate = self.clone();
        duplicate.token_id = new_id;
        duplicate.modified_id = new_id;
        duplicate.token_type = token_type;
        duplicate.impersonation_level = level;
        Ok(duplicate)
    }

    /// Return a filtered guest token, subject to duplication rights.
    pub fn create_restricted(
        &self,
        granted_access: u32,
        new_id: Luid,
        flags: u32,
        disable: &[Sid],
        delete: &[Luid],
        restrict: &[Sid],
    ) -> Result<Self, TokenError> {
        if granted_access & TOKEN_DUPLICATE == 0 {
            return Err(TokenError::AccessDenied);
        }
        if flags & !(DISABLE_MAX_PRIVILEGE | SANDBOX_INERT | LUA_TOKEN | WRITE_RESTRICTED) != 0
            || disable.len() > MAX_TOKEN_ENTRIES
            || delete.len() > MAX_TOKEN_ENTRIES
            || restrict.len() > MAX_TOKEN_ENTRIES
            || disable
                .iter()
                .chain(restrict)
                .any(|sid| sid.to_bytes().is_err())
            || !self.bounded()
        {
            return Err(TokenError::InvalidParameter);
        }
        // The public LUA_TOKEN flag does not specify a complete deterministic
        // filtering algorithm. Refuse it rather than return an overbroad token.
        if flags & LUA_TOKEN != 0 {
            return Err(TokenError::Unsupported);
        }
        let mut result = self.clone();
        result.token_id = new_id;
        result.modified_id = new_id;
        // Preserve the stricter policy when filtering an already restricted token.
        let was_write_restricted = self.restriction_flags & WRITE_RESTRICTED != 0;
        result.restriction_flags |= flags;
        if self.is_restricted() && (!was_write_restricted || flags & WRITE_RESTRICTED == 0) {
            result.restriction_flags &= !WRITE_RESTRICTED;
        }
        for entry in &mut result.groups {
            if disable.contains(&entry.sid) {
                entry.attributes = (entry.attributes
                    & !(SE_GROUP_ENABLED | SE_GROUP_ENABLED_BY_DEFAULT | SE_GROUP_OWNER))
                    | SE_GROUP_USE_FOR_DENY_ONLY;
            }
        }
        if disable.contains(&result.user) && !result.groups.iter().any(|g| g.sid == result.user) {
            result.groups.push(SidAndAttributes {
                sid: result.user.clone(),
                attributes: SE_GROUP_USE_FOR_DENY_ONLY,
            });
        }
        if flags & DISABLE_MAX_PRIVILEGE != 0 {
            result
                .privileges
                .retain(|p| p.luid == CHANGE_NOTIFY_PRIVILEGE);
        } else {
            result.privileges.retain(|p| !delete.contains(&p.luid));
        }
        if !restrict.is_empty() {
            if self.is_restricted() {
                result
                    .restricted_sids
                    .retain(|entry| restrict.contains(&entry.sid));
                // An empty intersection must never become an unrestricted token.
                // Use a dedicated explicit refusal because this representation
                // stores only independent restricting SID sets.
                if result.restricted_sids.is_empty() {
                    return Err(TokenError::AccessDenied);
                }
            } else {
                for sid in restrict {
                    if !result.restricted_sids.iter().any(|entry| &entry.sid == sid) {
                        result.restricted_sids.push(SidAndAttributes {
                            sid: sid.clone(),
                            attributes: SE_GROUP_ENABLED
                                | SE_GROUP_MANDATORY
                                | SE_GROUP_ENABLED_BY_DEFAULT,
                        });
                    }
                }
            }
        }
        if !result.bounded() {
            return Err(TokenError::InvalidParameter);
        }
        Ok(result)
    }

    fn bounded(&self) -> bool {
        self.groups.len() <= MAX_TOKEN_ENTRIES
            && self.privileges.len() <= MAX_TOKEN_ENTRIES
            && self.restricted_sids.len() <= MAX_TOKEN_ENTRIES
            && self.user.to_bytes().is_ok()
            && self.owner.to_bytes().is_ok()
            && self.primary_group.to_bytes().is_ok()
            && self
                .groups
                .iter()
                .chain(&self.restricted_sids)
                .all(|entry| entry.sid.to_bytes().is_ok())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// Guest security generic-rights mapping.
pub struct GenericMapping {
    /// Guest generic read.
    pub generic_read: u32,
    /// Guest generic write.
    pub generic_write: u32,
    /// Guest generic execute.
    pub generic_execute: u32,
    /// Guest generic all.
    pub generic_all: u32,
}
impl GenericMapping {
    /// Replace generic access bits with object-specific access bits.
    pub fn map(self, mask: u32) -> u32 {
        let mut result = mask & !GENERIC_BITS;
        for (generic, specific) in [
            (GENERIC_READ, self.generic_read),
            (GENERIC_WRITE, self.generic_write),
            (GENERIC_EXECUTE, self.generic_execute),
            (GENERIC_ALL, self.generic_all),
        ] {
            if mask & generic != 0 {
                result |= specific;
            }
        }
        result
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
/// Guest security access decision.
pub struct AccessDecision {
    /// Guest granted access.
    pub granted_access: u32,
    /// Guest access status.
    pub access_status: bool,
    /// Guest privileges used.
    pub privileges_used: Vec<Luid>,
}

fn discretionary_pass(
    token: &SecurityToken,
    descriptor: &SecurityDescriptor,
    mapping: GenericMapping,
    candidate: u32,
    restricted: bool,
    owner: bool,
) -> Result<u32, TokenError> {
    if descriptor.control & crate::SE_DACL_PRESENT == 0 && descriptor.dacl.is_some() {
        return Err(TokenError::InvalidParameter);
    }
    let Some(dacl) = &descriptor.dacl else {
        return Ok(candidate);
    };
    let owner_rights = sid(3, &[4]);
    let mut remaining = candidate;
    let mut granted = 0;
    for ace in &dacl.aces {
        if ace.flags & 0x08 != 0 {
            continue;
        } // INHERIT_ONLY_ACE
        let deny = matches!(ace.kind, AceKind::Deny | AceKind::DenyObject);
        let allow = matches!(ace.kind, AceKind::Allow | AceKind::AllowObject);
        if !deny && !allow {
            return Err(TokenError::InvalidParameter);
        }
        if ace.object_type.is_some() {
            return Err(TokenError::Unsupported);
        }
        let applies = if ace.sid == owner_rights {
            owner && !restricted
        } else if restricted {
            token
                .restricted_sids
                .iter()
                .any(|entry| entry.sid == ace.sid)
        } else {
            token.matches(&ace.sid, deny)
        };
        if applies {
            let relevant =
                mapping.map(ace.mask) & remaining & !(ACCESS_SYSTEM_SECURITY | MAXIMUM_ALLOWED);
            remaining &= !relevant;
            if allow {
                granted |= relevant;
            }
        }
    }
    Ok(granted)
}

/// Resolve a bounded guest object's rights. Object-specific GUID evaluation
/// needs an object-type hierarchy and is refused by this untyped entry point.
pub fn access_check(
    token: &SecurityToken,
    descriptor: &SecurityDescriptor,
    desired: u32,
    mapping: GenericMapping,
) -> Result<AccessDecision, TokenError> {
    if !token.bounded()
        || descriptor.to_bytes().is_err()
        || (mapping.generic_all
            | mapping.generic_read
            | mapping.generic_write
            | mapping.generic_execute)
            & (GENERIC_BITS | MAXIMUM_ALLOWED | ACCESS_SYSTEM_SECURITY)
            != 0
    {
        return Err(TokenError::InvalidParameter);
    }
    if token.token_type != TokenType::Impersonation
        || token.impersonation_level < ImpersonationLevel::Identification
    {
        return Err(TokenError::BadImpersonationLevel);
    }
    if token.app_container_sid.is_some() {
        return Err(TokenError::Unsupported);
    }
    let explicit = mapping.map(desired) & !MAXIMUM_ALLOWED;
    let maximum = desired & MAXIMUM_ALLOWED != 0;
    let mut candidate = explicit;
    if maximum {
        candidate |= mapping.generic_all;
        if let Some(dacl) = &descriptor.dacl {
            for ace in &dacl.aces {
                candidate |= mapping.map(ace.mask) & !(ACCESS_SYSTEM_SECURITY | MAXIMUM_ALLOWED);
            }
        }
    }
    let fail = || AccessDecision {
        granted_access: 0,
        access_status: false,
        privileges_used: Vec::new(),
    };
    let write = (mapping.generic_write & !(mapping.generic_read | mapping.generic_execute))
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER;
    let read = mapping.generic_read | READ_CONTROL;
    let execute = mapping.generic_execute;
    let mut forbidden = 0;
    let mut has_label = false;
    if let Some(sacl) = &descriptor.sacl {
        for ace in &sacl.aces {
            if ace.kind != AceKind::MandatoryLabel || ace.flags & 0x08 != 0 {
                continue;
            }
            if ace.sid.authority != 16 || ace.sid.subauthorities.len() != 1 || ace.mask & !7 != 0 {
                return Err(TokenError::InvalidParameter);
            }
            has_label = true;
            if (token.integrity_level as u32) < ace.sid.subauthorities[0] {
                if ace.mask & 1 != 0 {
                    forbidden |= write;
                }
                if ace.mask & 2 != 0 {
                    forbidden |= read;
                }
                if ace.mask & 4 != 0 {
                    forbidden |= execute;
                }
            }
        }
    }
    if !has_label && token.integrity_level < IntegrityLevel::Medium {
        forbidden |= write;
    }
    if explicit & forbidden != 0 {
        return Ok(fail());
    }
    candidate &= !forbidden;
    let mut granted = 0;
    let mut privileges_used = Vec::new();
    if candidate & ACCESS_SYSTEM_SECURITY != 0 {
        if !token.has_privilege(SECURITY_PRIVILEGE) {
            return Err(TokenError::PrivilegeNotHeld);
        }
        granted |= ACCESS_SYSTEM_SECURITY;
        privileges_used.push(SECURITY_PRIVILEGE);
    }
    if candidate & WRITE_OWNER != 0 && token.has_privilege(TAKE_OWNERSHIP_PRIVILEGE) {
        granted |= WRITE_OWNER;
        privileges_used.push(TAKE_OWNERSHIP_PRIVILEGE);
    }
    let owner = descriptor
        .owner
        .as_ref()
        .is_some_and(|owner| token.owns(owner));
    let owner_rights = sid(3, &[4]);
    let has_owner_rights = descriptor.dacl.as_ref().is_some_and(|dacl| {
        dacl.aces
            .iter()
            .any(|ace| ace.sid == owner_rights && ace.flags & 0x08 == 0)
    });
    if owner && !has_owner_rights {
        granted |= candidate & (READ_CONTROL | WRITE_DAC);
    }
    let discretionary = candidate & !granted & !ACCESS_SYSTEM_SECURITY;
    granted |= discretionary_pass(token, descriptor, mapping, discretionary, false, owner)?;
    if token.is_restricted() {
        let restricted_scope = if token.restriction_flags & WRITE_RESTRICTED != 0 {
            write
        } else {
            !ACCESS_SYSTEM_SECURITY
        };
        let restricted = discretionary_pass(
            token,
            descriptor,
            mapping,
            granted & restricted_scope,
            true,
            false,
        )?;
        granted = (granted & !restricted_scope) | restricted;
    }
    if explicit & !granted != 0 || (maximum && granted == 0) {
        return Ok(fail());
    }
    Ok(AccessDecision {
        granted_access: granted,
        access_status: true,
        privileges_used,
    })
}
/// Maximum entries in the bounded guest object-type hierarchy.
pub const MAX_OBJECT_TYPES: usize = 64;

/// An object type in Windows binary GUID layout, in preorder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectType {
    /// Depth in the hierarchy (root is zero, maximum is four).
    pub level: u16,
    /// Object type GUID in Windows binary layout.
    pub guid: [u8; 16],
}

/// Evaluate an explicit access mask for every supplied object-type subtree.
///
/// Public Microsoft documentation describes ancestor ACE scope, ordered
/// evaluation, and aggregate results for the supplied subset of the object.
/// MS-DTYP 2.5.3.2 also retains independently requested ancestor rights.
/// Refuse cases where granting every descendant would be sufficient only
/// under a different interpretation of the ancestor's own rights.
///
/// The supplied list must be nonempty. The caller handles null-list API
/// behavior and validates the wire structure's reserved field and pointer.
/// Typed maximum-access requests, privilege-bearing requests, and scoped
/// OWNER RIGHTS ACEs require further independent semantic evidence.
pub fn access_check_by_type(
    token: &SecurityToken,
    descriptor: &SecurityDescriptor,
    desired: u32,
    mapping: GenericMapping,
    types: &[ObjectType],
    principal_self: Option<&Sid>,
) -> Result<Vec<AccessDecision>, TokenError> {
    if types.is_empty()
        || types.len() > MAX_OBJECT_TYPES
        || types[0].level != 0
        || descriptor.owner.is_none()
        || descriptor.group.is_none()
        || descriptor.to_bytes().is_err()
        || desired & GENERIC_BITS != 0
        || principal_self.is_some_and(|sid| sid.to_bytes().is_err())
    {
        return Err(TokenError::InvalidParameter);
    }
    if desired & (MAXIMUM_ALLOWED | WRITE_OWNER | ACCESS_SYSTEM_SECURITY) != 0 {
        return Err(TokenError::Unsupported);
    }
    for (index, node) in types.iter().enumerate().skip(1) {
        if node.level == 0
            || node.level > 4
            || node.level > types[index - 1].level + 1
            || types[..index].iter().any(|other| other.guid == node.guid)
        {
            return Err(TokenError::InvalidParameter);
        }
    }

    let self_sid = sid(5, &[10]);
    let owner_rights = sid(3, &[4]);
    if principal_self.is_some_and(|principal| principal == &owner_rights || principal == &self_sid)
    {
        return Err(TokenError::Unsupported);
    }
    let mut descriptor = descriptor.clone();
    if let Some(dacl) = &mut descriptor.dacl {
        for ace in &mut dacl.aces {
            if !matches!(
                ace.kind,
                AceKind::Allow | AceKind::Deny | AceKind::AllowObject | AceKind::DenyObject
            ) {
                return Err(TokenError::InvalidParameter);
            }
            if ace.flags & 0x08 != 0 {
                continue;
            }
            if ace.sid == self_sid {
                ace.sid = principal_self.ok_or(TokenError::Unsupported)?.clone();
            }
            if ace.object_type.is_some() && ace.sid == owner_rights {
                return Err(TokenError::Unsupported);
            }
        }
    }

    // Evaluate each node using exactly the ACEs for that node and its
    // ancestors, retaining the order in the original ACL.
    let mut path = Vec::new();
    let mut decisions = Vec::with_capacity(types.len());
    for node in types {
        path.truncate(usize::from(node.level));
        path.push(node.guid);
        let mut projected = descriptor.clone();
        if let Some(dacl) = &mut projected.dacl {
            dacl.aces.retain_mut(|ace| {
                if let Some(guid) = ace.object_type {
                    if !path.contains(&guid) {
                        return false;
                    }
                    ace.object_type = None;
                }
                true
            });
        }
        decisions.push(access_check(token, &projected, desired, mapping)?);
    }

    // A subtree cannot be granted if any requested element is denied.
    for parent in (0..types.len()).rev() {
        let descendants = types[parent + 1..]
            .iter()
            .take_while(|node| node.level > types[parent].level)
            .count();
        if descendants == 0 {
            continue;
        }
        let all_descendants_granted = decisions[parent + 1..=parent + descendants]
            .iter()
            .all(|decision| decision.access_status);
        if !decisions[parent].access_status && all_descendants_granted {
            return Err(TokenError::Unsupported);
        }
        if !all_descendants_granted {
            decisions[parent].access_status = false;
            decisions[parent].granted_access = 0;
        }
    }
    Ok(decisions)
}
