// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{Error, GenericMapping};
use std::{fmt, str::FromStr};

/// Object inherit flag.
pub const OBJECT_INHERIT_ACE: u8 = 1;
/// Container inherit flag.
pub const CONTAINER_INHERIT_ACE: u8 = 2;
/// No propagation flag.
pub const NO_PROPAGATE_INHERIT_ACE: u8 = 4;
/// Inherit only flag.
pub const INHERIT_ONLY_ACE: u8 = 8;
/// Inherited entry flag.
pub const INHERITED_ACE: u8 = 16;
/// Audit success flag.
pub const SUCCESSFUL_ACCESS_ACE_FLAG: u8 = 64;
/// Audit failure flag.
pub const FAILED_ACCESS_ACE_FLAG: u8 = 128;
/// Owner was defaulted.
pub const SE_OWNER_DEFAULTED: u16 = 1;
/// Group was defaulted.
pub const SE_GROUP_DEFAULTED: u16 = 2;
/// Discretionary ACL present (possibly null).
pub const SE_DACL_PRESENT: u16 = 4;
/// Discretionary ACL defaulted.
pub const SE_DACL_DEFAULTED: u16 = 8;
/// System ACL present (possibly null).
pub const SE_SACL_PRESENT: u16 = 16;
/// System ACL defaulted.
pub const SE_SACL_DEFAULTED: u16 = 32;
/// Request DACL inheritance.
pub const SE_DACL_AUTO_INHERIT_REQ: u16 = 0x100;
/// Request SACL inheritance.
pub const SE_SACL_AUTO_INHERIT_REQ: u16 = 0x200;
/// DACL automatically inherited.
pub const SE_DACL_AUTO_INHERITED: u16 = 0x400;
/// SACL automatically inherited.
pub const SE_SACL_AUTO_INHERITED: u16 = 0x800;
/// DACL protected from inheritance.
pub const SE_DACL_PROTECTED: u16 = 0x1000;
/// SACL protected from inheritance.
pub const SE_SACL_PROTECTED: u16 = 0x2000;
/// Self-relative descriptor.
pub const SE_SELF_RELATIVE: u16 = 0x8000;

fn word(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn dword(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// Revision-one security identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Sid {
    /// Six-byte identifier authority.
    pub authority: u64,
    /// Up to fifteen little-endian subauthorities.
    pub subauthorities: Vec<u32>,
}
impl Sid {
    /// Construct a validated identifier.
    pub fn new(authority: u64, subauthorities: Vec<u32>) -> Result<Self, Error> {
        if authority > 0xffff_ffff_ffff || subauthorities.len() > 15 {
            return Err(Error::InvalidSid);
        }
        Ok(Self {
            authority,
            subauthorities,
        })
    }
    /// Parse the first SID, returning its consumed size.
    pub fn parse_prefix(bytes: &[u8]) -> Result<(Self, usize), Error> {
        let header = bytes.get(..8).ok_or(Error::InvalidSid)?;
        if header[0] != 1 || header[1] > 15 {
            return Err(Error::InvalidSid);
        }
        let size = 8 + usize::from(header[1]) * 4;
        let body = bytes.get(8..size).ok_or(Error::InvalidSid)?;
        let mut authority = [0; 8];
        authority[2..].copy_from_slice(&header[2..8]);
        let subauthorities = body
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| u32::from_le_bytes(*chunk))
            .collect();
        Ok((
            Self::new(u64::from_be_bytes(authority), subauthorities)?,
            size,
        ))
    }
    /// Parse an exact binary SID.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let (sid, size) = Self::parse_prefix(bytes)?;
        if size != bytes.len() {
            return Err(Error::InvalidSid);
        }
        Ok(sid)
    }
    /// Encode the binary SID.
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        Self::new(self.authority, self.subauthorities.clone())?;
        let mut bytes = vec![1, self.subauthorities.len() as u8];
        bytes.extend_from_slice(&self.authority.to_be_bytes()[2..]);
        for sub in &self.subauthorities {
            bytes.extend_from_slice(&sub.to_le_bytes());
        }
        Ok(bytes)
    }
    /// Compare all but the final subauthority.
    pub fn equal_prefix(&self, other: &Self) -> bool {
        self.authority == other.authority
            && self.subauthorities.len() == other.subauthorities.len()
            && self
                .subauthorities
                .iter()
                .take(self.subauthorities.len().saturating_sub(1))
                .eq(other
                    .subauthorities
                    .iter()
                    .take(other.subauthorities.len().saturating_sub(1)))
    }
}
impl fmt::Display for Sid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.authority > u64::from(u32::MAX) {
            write!(f, "S-1-0x{:012x}", self.authority)?;
        } else {
            write!(f, "S-1-{}", self.authority)?;
        }
        for sub in &self.subauthorities {
            write!(f, "-{sub}")?;
        }
        Ok(())
    }
}
impl FromStr for Sid {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self, Error> {
        let mut parts = s.split('-');
        if parts.next() != Some("S") || parts.next() != Some("1") {
            return Err(Error::InvalidSid);
        }
        let authority = parts.next().ok_or(Error::InvalidSid)?;
        let authority = if let Some(hex) = authority.strip_prefix("0x") {
            u64::from_str_radix(hex, 16)
        } else {
            if authority.is_empty() || !authority.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::InvalidSid);
            }
            authority.parse()
        }
        .map_err(|_| Error::InvalidSid)?;
        let mut subs = Vec::new();
        for part in parts {
            if subs.len() == 15 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::InvalidSid);
            }
            subs.push(part.parse().map_err(|_| Error::InvalidSid)?);
        }
        Self::new(authority, subs)
    }
}

/// Supported access-control entry types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AceKind {
    /// Discretionary allow.
    Allow = 0,
    /// Discretionary deny.
    Deny = 1,
    /// System audit.
    Audit = 2,
    /// Object-specific allow.
    AllowObject = 5,
    /// Object-specific deny.
    DenyObject = 6,
    /// Object-specific audit.
    AuditObject = 7,
    /// Integrity label.
    MandatoryLabel = 17,
}
impl AceKind {
    /// Whether the entry carries object GUID fields.
    pub fn is_object(self) -> bool {
        matches!(
            self,
            Self::AllowObject | Self::DenyObject | Self::AuditObject
        )
    }
}

/// Access-control entry with optional object-specific GUIDs in wire byte order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ace {
    /// Entry type.
    pub kind: AceKind,
    /// Inheritance and audit flags.
    pub flags: u8,
    /// Access mask or integrity policy.
    pub mask: u32,
    /// Trustee identifier.
    pub sid: Sid,
    /// Object type GUID, in Windows binary layout.
    pub object_type: Option<[u8; 16]>,
    /// Inherited object type GUID, in Windows binary layout.
    pub inherited_object_type: Option<[u8; 16]>,
}
impl Ace {
    /// Encode a validated ACE.
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        if self.flags & 0x20 != 0
            || (!matches!(self.kind, AceKind::Audit | AceKind::AuditObject)
                && self.flags & 0xc0 != 0)
            || (!self.kind.is_object()
                && (self.object_type.is_some() || self.inherited_object_type.is_some()))
            || (self.kind == AceKind::MandatoryLabel
                && (self.sid.authority != 16
                    || self.sid.subauthorities.len() != 1
                    || self.mask & !7 != 0))
        {
            return Err(Error::InvalidAce);
        }
        let mut bytes = vec![self.kind as u8, self.flags, 0, 0];
        bytes.extend_from_slice(&self.mask.to_le_bytes());
        if self.kind.is_object() {
            let flags = u32::from(self.object_type.is_some())
                | (u32::from(self.inherited_object_type.is_some()) << 1);
            bytes.extend_from_slice(&flags.to_le_bytes());
            bytes.extend(self.object_type.iter().flatten());
            bytes.extend(self.inherited_object_type.iter().flatten());
        }
        bytes.extend_from_slice(&self.sid.to_bytes()?);
        let size = u16::try_from(bytes.len()).map_err(|_| Error::Overflow)?;
        bytes[2..4].copy_from_slice(&size.to_le_bytes());
        Ok(bytes)
    }
    /// Parse the first ACE, returning consumed bytes.
    pub fn parse_prefix(bytes: &[u8]) -> Result<(Self, usize), Error> {
        let size = usize::from(word(bytes, 2).ok_or(Error::InvalidAce)?);
        if size < 16 || size % 4 != 0 {
            return Err(Error::InvalidAce);
        }
        let bytes = bytes.get(..size).ok_or(Error::InvalidAce)?;
        let kind = match bytes[0] {
            0 => AceKind::Allow,
            1 => AceKind::Deny,
            2 => AceKind::Audit,
            5 => AceKind::AllowObject,
            6 => AceKind::DenyObject,
            7 => AceKind::AuditObject,
            17 => AceKind::MandatoryLabel,
            _ => return Err(Error::Unsupported),
        };
        let mut offset = 8;
        let mut object_type = None;
        let mut inherited_object_type = None;
        if kind.is_object() {
            let flags = dword(bytes, offset).ok_or(Error::InvalidAce)?;
            if flags & !3 != 0 {
                return Err(Error::InvalidAce);
            }
            offset += 4;
            for (flag, output) in [(1, &mut object_type), (2, &mut inherited_object_type)] {
                if flags & flag != 0 {
                    *output = Some(
                        bytes
                            .get(offset..offset + 16)
                            .ok_or(Error::InvalidAce)?
                            .try_into()
                            .map_err(|_| Error::InvalidAce)?,
                    );
                    offset += 16;
                }
            }
        }
        let ace = Self {
            kind,
            flags: bytes[1],
            mask: dword(bytes, 4).ok_or(Error::InvalidAce)?,
            sid: Sid::from_bytes(bytes.get(offset..).ok_or(Error::InvalidAce)?)?,
            object_type,
            inherited_object_type,
        };
        ace.to_bytes()?;
        Ok((ace, size))
    }
    /// Parse an exact binary entry.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let (ace, size) = Self::parse_prefix(bytes)?;
        if size != bytes.len() {
            return Err(Error::InvalidAce);
        }
        Ok(ace)
    }
}

/// A revision-two or revision-four ACL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acl {
    /// Binary ACL revision.
    pub revision: u8,
    /// Entries in evaluation order.
    pub aces: Vec<Ace>,
}
impl Acl {
    /// Construct an empty ACL.
    pub fn new(revision: u8) -> Result<Self, Error> {
        if !matches!(revision, 2 | 4) {
            return Err(Error::InvalidAcl);
        }
        Ok(Self {
            revision,
            aces: Vec::new(),
        })
    }
    /// Parse an ACL allowing reserved free space inside its declared size.
    pub fn parse_prefix(bytes: &[u8]) -> Result<(Self, usize), Error> {
        let header = bytes.get(..8).ok_or(Error::InvalidAcl)?;
        let mut acl = Self::new(header[0])?;
        let size = usize::from(word(header, 2).ok_or(Error::InvalidAcl)?);
        let count = usize::from(word(header, 4).ok_or(Error::InvalidAcl)?);
        if header[1] != 0
            || header[6] != 0
            || header[7] != 0
            || size < 8
            || size % 4 != 0
            || count > (size - 8) / 16
        {
            return Err(Error::InvalidAcl);
        }
        let bytes = bytes.get(..size).ok_or(Error::InvalidAcl)?;
        let mut offset = 8;
        for _ in 0..count {
            let (ace, consumed) = Ace::parse_prefix(bytes.get(offset..).ok_or(Error::InvalidAcl)?)?;
            if ace.kind.is_object() && acl.revision != 4 {
                return Err(Error::InvalidAcl);
            }
            acl.aces.push(ace);
            offset += consumed;
        }
        Ok((acl, size))
    }
    /// Parse an exact binary ACL.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let (acl, size) = Self::parse_prefix(bytes)?;
        if size != bytes.len() {
            return Err(Error::InvalidAcl);
        }
        Ok(acl)
    }
    /// Encode a compact binary ACL without unused capacity.
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        Self::new(self.revision)?;
        let count = u16::try_from(self.aces.len()).map_err(|_| Error::Overflow)?;
        let mut bytes = vec![self.revision, 0, 0, 0];
        bytes.extend_from_slice(&count.to_le_bytes());
        bytes.extend_from_slice(&[0, 0]);
        for ace in &self.aces {
            if ace.kind.is_object() && self.revision != 4 {
                return Err(Error::InvalidAcl);
            }
            bytes.extend_from_slice(&ace.to_bytes()?);
            if bytes.len() > usize::from(u16::MAX) {
                return Err(Error::Overflow);
            }
        }
        let size = u16::try_from(bytes.len()).map_err(|_| Error::Overflow)?;
        bytes[2..4].copy_from_slice(&size.to_le_bytes());
        Ok(bytes)
    }
    /// Insert an entry transactionally.
    pub fn insert(&mut self, index: usize, ace: Ace) -> Result<(), Error> {
        if index > self.aces.len() {
            return Err(Error::InvalidAcl);
        }
        let mut updated = self.clone();
        updated.aces.insert(index, ace);
        updated.to_bytes()?;
        *self = updated;
        Ok(())
    }
    /// Append an entry transactionally.
    pub fn append(&mut self, ace: Ace) -> Result<(), Error> {
        self.insert(self.aces.len(), ace)
    }
    /// Remove the entry at an index.
    pub fn remove(&mut self, index: usize) -> Result<Ace, Error> {
        if index >= self.aces.len() {
            return Err(Error::InvalidAcl);
        }
        Ok(self.aces.remove(index))
    }
    /// Check explicit deny/allow followed by inherited deny/allow.
    pub fn is_canonical(&self) -> bool {
        self.aces
            .iter()
            .map(|ace| {
                let inherited = if ace.flags & INHERITED_ACE != 0 { 2 } else { 0 };
                inherited + u8::from(!matches!(ace.kind, AceKind::Deny | AceKind::DenyObject))
            })
            .is_sorted()
    }
    /// Derive entries applicable to a child of the specified kind and object type.
    pub fn inherited(&self, container: bool, object_type: Option<[u8; 16]>) -> Self {
        let aces = self
            .aces
            .iter()
            .filter_map(|parent| {
                if parent.inherited_object_type.is_some()
                    && parent.inherited_object_type != object_type
                {
                    return None;
                }
                let oi = parent.flags & OBJECT_INHERIT_ACE != 0;
                let ci = parent.flags & CONTAINER_INHERIT_ACE != 0;
                let np = parent.flags & NO_PROPAGATE_INHERIT_ACE != 0;
                if (!container && !oi) || (container && !ci && (!oi || np)) {
                    return None;
                }
                let mut ace = parent.clone();
                ace.flags &= !INHERIT_ONLY_ACE;
                ace.flags |= INHERITED_ACE;
                if container && !ci {
                    ace.flags |= INHERIT_ONLY_ACE;
                }
                if !container || np {
                    ace.flags &=
                        !(OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE | NO_PROPAGATE_INHERIT_ACE);
                }
                Some(ace)
            })
            .collect();
        Self {
            revision: self.revision,
            aces,
        }
    }

    fn inherited_with_mapping(
        &self,
        container: bool,
        object_type: Option<[u8; 16]>,
        owner: Option<&Sid>,
        group: Option<&Sid>,
        mapping: GenericMapping,
    ) -> Result<Self, Error> {
        let mut result = Self::new(self.revision)?;
        let mut size = 8;
        let mut append = |ace: Ace| {
            size += ace.to_bytes()?.len();
            if size > usize::from(u16::MAX) {
                return Err(Error::Overflow);
            }
            result.aces.push(ace);
            Ok(())
        };
        for ace in self.inherited(container, object_type).aces {
            if ace.flags & INHERIT_ONLY_ACE != 0 {
                append(ace)?;
                continue;
            }

            let mut effective = ace.clone();
            let replacement = match (ace.sid.authority, ace.sid.subauthorities.as_slice()) {
                (3, [0]) => Some(owner.ok_or(Error::InvalidDescriptor)?),
                (3, [1]) => Some(group.ok_or(Error::InvalidDescriptor)?),
                (3, [2 | 3]) => return Err(Error::Unsupported),
                _ => None,
            };
            if let Some(sid) = replacement {
                effective.sid = sid.clone();
            }
            const GENERIC_BITS: u32 = 0xf000_0000;
            effective.mask = mapping.map(ace.mask);
            if effective.mask & GENERIC_BITS != 0 {
                return Err(Error::Unsupported);
            }
            const PROPAGATION: u8 = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
            if (replacement.is_some() || ace.mask & GENERIC_BITS != 0)
                && ace.flags & PROPAGATION != 0
            {
                effective.flags &= !PROPAGATION;
                append(effective)?;
                let mut inheritable = ace;
                inheritable.flags |= INHERIT_ONLY_ACE;
                append(inheritable)?;
            } else {
                append(effective)?;
            }
        }
        Ok(result)
    }
}

/// Logical descriptor. Present control bits distinguish null from absent ACLs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecurityDescriptor {
    /// Descriptor control flags.
    pub control: u16,
    /// Optional owner.
    pub owner: Option<Sid>,
    /// Optional primary group.
    pub group: Option<Sid>,
    /// Optional discretionary ACL.
    pub dacl: Option<Acl>,
    /// Optional system ACL.
    pub sacl: Option<Acl>,
}
impl SecurityDescriptor {
    /// Decode a self-relative descriptor.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let header = bytes.get(..20).ok_or(Error::InvalidDescriptor)?;
        let control = word(header, 2).ok_or(Error::InvalidDescriptor)?;
        if header[0] != 1 || header[1] != 0 || control & SE_SELF_RELATIVE == 0 {
            return Err(Error::InvalidDescriptor);
        }
        let mut ranges = Vec::new();
        let mut offsets = [0; 4];
        for (index, offset) in offsets.iter_mut().enumerate() {
            *offset =
                usize::try_from(dword(header, 4 + index * 4).ok_or(Error::InvalidDescriptor)?)
                    .map_err(|_| Error::Overflow)?;
            if *offset != 0 && (*offset < 20 || *offset % 4 != 0 || *offset >= bytes.len()) {
                return Err(Error::InvalidDescriptor);
            }
        }
        let mut parse_sid = |offset| {
            if offset == 0 {
                return Ok(None);
            }
            let (sid, size) =
                Sid::parse_prefix(bytes.get(offset..).ok_or(Error::InvalidDescriptor)?)?;
            ranges.push(offset..offset + size);
            Ok(Some(sid))
        };
        let owner = parse_sid(offsets[0])?;
        let group = parse_sid(offsets[1])?;
        let mut parse_acl = |offset, flag| {
            if offset == 0 {
                return Ok(None);
            }
            if control & flag == 0 {
                return Err(Error::InvalidDescriptor);
            }
            let (acl, size) =
                Acl::parse_prefix(bytes.get(offset..).ok_or(Error::InvalidDescriptor)?)?;
            ranges.push(offset..offset + size);
            Ok(Some(acl))
        };
        let sacl = parse_acl(offsets[2], SE_SACL_PRESENT)?;
        let dacl = parse_acl(offsets[3], SE_DACL_PRESENT)?;
        ranges.sort_by_key(|r| r.start);
        if ranges.windows(2).any(|w| w[0].end > w[1].start) {
            return Err(Error::InvalidDescriptor);
        }
        Ok(Self {
            control,
            owner,
            group,
            dacl,
            sacl,
        })
    }
    /// Encode the canonical self-relative representation.
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        if (self.dacl.is_some() && self.control & SE_DACL_PRESENT == 0)
            || (self.sacl.is_some() && self.control & SE_SACL_PRESENT == 0)
        {
            return Err(Error::InvalidDescriptor);
        }
        let mut bytes = vec![0; 20];
        bytes[0] = 1;
        bytes[2..4].copy_from_slice(&(self.control | SE_SELF_RELATIVE).to_le_bytes());
        let parts = [
            self.owner.as_ref().map(Sid::to_bytes).transpose()?,
            self.group.as_ref().map(Sid::to_bytes).transpose()?,
            self.sacl.as_ref().map(Acl::to_bytes).transpose()?,
            self.dacl.as_ref().map(Acl::to_bytes).transpose()?,
        ];
        for (index, part) in parts.into_iter().enumerate() {
            if let Some(part) = part {
                let offset = u32::try_from(bytes.len()).map_err(|_| Error::Overflow)?;
                bytes[4 + index * 4..8 + index * 4].copy_from_slice(&offset.to_le_bytes());
                bytes.extend(part);
            }
        }
        Ok(bytes)
    }
    /// Encode a self-relative representation.
    pub fn make_self_relative(&self) -> Result<Vec<u8>, Error> {
        self.to_bytes()
    }
    /// Return the logical absolute descriptor, without the relative control flag.
    pub fn to_absolute(&self) -> Self {
        let mut result = self.clone();
        result.control &= !SE_SELF_RELATIVE;
        result
    }
    /// Merge inherited parent entries into an existing child descriptor.
    pub fn inherit_from(
        &mut self,
        parent: &Self,
        container: bool,
        object_type: Option<[u8; 16]>,
    ) -> Result<(), Error> {
        self.inherit_from_inner(parent, container, object_type, None)
    }

    /// Merge inherited entries using this child's owner, group and generic access mapping.
    ///
    /// Effective inherited ACEs resolve CREATOR_OWNER and CREATOR_GROUP against
    /// the child's explicit descriptor fields. A missing required SID or an
    /// unsupported creator-server placeholder fails transactionally. Inheritable
    /// generic ACEs also retain an inherit-only entry for later descendants.
    /// Explicit and protected ACL entries follow the same merge rules as
    /// [Self::inherit_from]. This does not construct a new owner's default ACL.
    pub fn inherit_from_with_mapping(
        &mut self,
        parent: &Self,
        container: bool,
        object_type: Option<[u8; 16]>,
        mapping: GenericMapping,
    ) -> Result<(), Error> {
        self.to_bytes()?;
        parent.to_bytes()?;
        self.inherit_from_inner(parent, container, object_type, Some(mapping))
    }

    fn inherit_from_inner(
        &mut self,
        parent: &Self,
        container: bool,
        object_type: Option<[u8; 16]>,
        mapping: Option<GenericMapping>,
    ) -> Result<(), Error> {
        let mut updated = self.clone();
        for (child, parent, present, protected, inherited) in [
            (
                &mut updated.dacl,
                &parent.dacl,
                SE_DACL_PRESENT,
                SE_DACL_PROTECTED,
                SE_DACL_AUTO_INHERITED,
            ),
            (
                &mut updated.sacl,
                &parent.sacl,
                SE_SACL_PRESENT,
                SE_SACL_PROTECTED,
                SE_SACL_AUTO_INHERITED,
            ),
        ] {
            if updated.control & protected != 0 {
                continue;
            }
            if let Some(acl) = parent {
                let inherited_acl = match mapping {
                    Some(mapping) => acl.inherited_with_mapping(
                        container,
                        object_type,
                        updated.owner.as_ref(),
                        updated.group.as_ref(),
                        mapping,
                    )?,
                    None => acl.inherited(container, object_type),
                };
                let child = child.get_or_insert(Acl::new(acl.revision)?);
                child.revision = child.revision.max(acl.revision);
                child.aces.retain(|ace| ace.flags & INHERITED_ACE == 0);
                child.aces.extend(inherited_acl.aces);
                child.to_bytes()?;
                updated.control |= present | inherited;
            }
        }
        *self = updated;
        Ok(())
    }
}
