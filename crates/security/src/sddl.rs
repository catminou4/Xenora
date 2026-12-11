// SPDX-License-Identifier: GPL-3.0-or-later

use crate::*;
use std::fmt::Write;

// Public Microsoft Learn SID Strings and Well-known SIDs, with MS-DTYP 2.4.2.4.
const SID_ALIASES: &[(&str, &str)] = &[
    ("WD", "S-1-1-0"),
    ("CO", "S-1-3-0"),
    ("CG", "S-1-3-1"),
    ("OW", "S-1-3-4"),
    ("NU", "S-1-5-2"),
    ("IU", "S-1-5-4"),
    ("SU", "S-1-5-6"),
    ("AN", "S-1-5-7"),
    ("ED", "S-1-5-9"),
    ("PS", "S-1-5-10"),
    ("AU", "S-1-5-11"),
    ("RC", "S-1-5-12"),
    ("SY", "S-1-5-18"),
    ("LS", "S-1-5-19"),
    ("NS", "S-1-5-20"),
    ("BA", "S-1-5-32-544"),
    ("BU", "S-1-5-32-545"),
    ("BG", "S-1-5-32-546"),
    ("PU", "S-1-5-32-547"),
    ("AO", "S-1-5-32-548"),
    ("SO", "S-1-5-32-549"),
    ("PO", "S-1-5-32-550"),
    ("BO", "S-1-5-32-551"),
    ("RE", "S-1-5-32-552"),
    ("RU", "S-1-5-32-554"),
    ("RD", "S-1-5-32-555"),
    ("NO", "S-1-5-32-556"),
    ("MU", "S-1-5-32-558"),
    ("LU", "S-1-5-32-559"),
    ("IS", "S-1-5-32-568"),
    ("CY", "S-1-5-32-569"),
    ("ER", "S-1-5-32-573"),
    ("CD", "S-1-5-32-574"),
    ("RA", "S-1-5-32-575"),
    ("ES", "S-1-5-32-576"),
    ("MS", "S-1-5-32-577"),
    ("HA", "S-1-5-32-578"),
    ("AA", "S-1-5-32-579"),
    ("RM", "S-1-5-32-580"),
    ("HO", "S-1-5-32-584"),
    ("SH", "S-1-5-32-585"),
    ("UD", "S-1-5-84-0-0-0-0-0"),
    ("AC", "S-1-15-2-1"),
    ("LW", "S-1-16-4096"),
    ("ME", "S-1-16-8192"),
    ("MP", "S-1-16-8448"),
    ("HI", "S-1-16-12288"),
    ("SI", "S-1-16-16384"),
    ("WR", "S-1-5-33"),
    ("SS", "S-1-18-2"),
];
/// Explicit guest SID prefixes for resolving domain-relative SDDL aliases.
///
/// Each supplied prefix has the form `S-1-5-21-X-Y-Z`.
/// Missing prefixes leave their respective aliases unresolved.
#[derive(Debug, Clone, Copy, Default)]
pub struct SddlContext<'a> {
    /// Local machine account domain for LA and LG.
    pub local_domain: Option<&'a Sid>,
    /// Account domain for domain-relative groups.
    pub account_domain: Option<&'a Sid>,
    /// Forest root domain for forest-wide groups.
    pub root_domain: Option<&'a Sid>,
}

#[derive(Clone, Copy)]
enum Domain {
    Local,
    Account,
    Root,
}

const DOMAIN_ALIASES: &[(&str, Domain, u32)] = &[
    ("LA", Domain::Local, 500),
    ("LG", Domain::Local, 501),
    ("DA", Domain::Account, 512),
    ("DU", Domain::Account, 513),
    ("DG", Domain::Account, 514),
    ("DC", Domain::Account, 515),
    ("DD", Domain::Account, 516),
    ("CA", Domain::Account, 517),
    ("PA", Domain::Account, 520),
    ("CN", Domain::Account, 522),
    ("AP", Domain::Account, 525),
    ("KA", Domain::Account, 526),
    ("RS", Domain::Account, 553),
    ("RO", Domain::Root, 498),
    ("SA", Domain::Root, 518),
    ("EA", Domain::Root, 519),
    ("EK", Domain::Root, 527),
];

impl<'a> SddlContext<'a> {
    fn domain(&self, domain: Domain) -> Option<&'a Sid> {
        match domain {
            Domain::Local => self.local_domain,
            Domain::Account => self.account_domain,
            Domain::Root => self.root_domain,
        }
    }

    fn validate(&self) -> Result<(), Error> {
        for sid in [self.local_domain, self.account_domain, self.root_domain]
            .into_iter()
            .flatten()
        {
            if sid.authority != 5 || !matches!(sid.subauthorities.as_slice(), [21, _, _, _]) {
                return Err(Error::InvalidSid);
            }
        }
        Ok(())
    }
}

impl Sid {
    /// Parse a numeric SID or context-independent SDDL alias.
    pub fn from_sddl(s: &str) -> Result<Self, Error> {
        SID_ALIASES
            .iter()
            .find_map(|(alias, sid)| (*alias == s).then_some(*sid))
            .unwrap_or(s)
            .parse()
    }
    /// Parse a SID, resolving domain-relative aliases using the supplied guest prefixes.
    pub fn from_sddl_with_context(s: &str, context: &SddlContext<'_>) -> Result<Self, Error> {
        context.validate()?;
        if let Some((_, domain, rid)) = DOMAIN_ALIASES.iter().find(|(alias, _, _)| *alias == s) {
            let prefix = context.domain(*domain).ok_or(Error::InvalidSid)?;
            let mut subauthorities = prefix.subauthorities.clone();
            subauthorities.push(*rid);
            return Self::new(prefix.authority, subauthorities);
        }
        Self::from_sddl(s)
    }
    /// Format a SID using an exact domain alias match against the supplied guest prefixes.
    pub fn to_sddl_with_context(&self, context: &SddlContext<'_>) -> Result<String, Error> {
        context.validate()?;
        self.to_bytes()?;
        if let Some((rid, prefix)) = self.subauthorities.split_last() {
            for &(alias, domain, alias_rid) in DOMAIN_ALIASES {
                if *rid == alias_rid
                    && context.domain(domain).is_some_and(|sid| {
                        self.authority == sid.authority && prefix == sid.subauthorities.as_slice()
                    })
                {
                    return Ok(alias.into());
                }
            }
        }
        self.to_sddl()
    }
    /// Format a SID using a context-independent alias when available.
    pub fn to_sddl(&self) -> Result<String, Error> {
        self.to_bytes()?;
        let s = self.to_string();
        Ok(SID_ALIASES
            .iter()
            .find_map(|(alias, sid)| (*sid == s).then_some(*alias))
            .unwrap_or(&s)
            .into())
    }
    /// Resolve a supported WELL_KNOWN_SID_TYPE value, optionally using a domain SID.
    pub fn well_known(kind: u32, domain: Option<&Sid>) -> Result<Self, Error> {
        let text = match kind {
            0 => "S-1-0-0",
            1 => "S-1-1-0",
            2 => "S-1-2-0",
            3 => "CO",
            4 => "CG",
            5 => "S-1-3-2",
            6 => "S-1-3-3",
            7 => "S-1-5",
            8 => "S-1-5-1",
            9 => "NU",
            10 => "S-1-5-3",
            11 => "IU",
            12 => "SU",
            13 => "AN",
            14 => "S-1-5-8",
            15 => "ED",
            16 => "PS",
            17 => "AU",
            18 => "RC",
            19 => "S-1-5-13",
            20 => "S-1-5-14",
            22 => "SY",
            23 => "LS",
            24 => "NS",
            25 => "S-1-5-32",
            26 => "BA",
            27 => "BU",
            28 => "BG",
            29 => "PU",
            30 => "AO",
            31 => "SO",
            32 => "PO",
            33 => "BO",
            34 => "RE",
            35 => "RU",
            36 => "RD",
            37 => "NO",
            38..=50 | 75 | 100 | 107 | 113 | 114 => {
                let rid = match kind {
                    75 => 521,
                    100 => 522,
                    107 => 525,
                    113 => 526,
                    114 => 527,
                    _ => [
                        500, 501, 502, 512, 513, 514, 515, 516, 517, 518, 519, 520, 553,
                    ][(kind - 38) as usize],
                };
                let mut sid = domain.ok_or(Error::Unsupported)?.clone();
                if sid.authority != 5 || !matches!(sid.subauthorities.as_slice(), [21, _, _, _]) {
                    return Err(Error::InvalidSid);
                }
                sid.subauthorities.push(rid);
                return Self::new(sid.authority, sid.subauthorities);
            }
            51 => "S-1-5-64-10",
            52 => "S-1-5-64-21",
            53 => "S-1-5-64-14",
            54 => "S-1-5-15",
            55 => "S-1-5-1000",
            56 => "S-1-5-32-557",
            57 => "MU",
            58 => "LU",
            59 => "S-1-5-32-560",
            60 => "S-1-5-32-561",
            61 => "S-1-5-32-562",
            62 => "IS",
            63 => "S-1-5-17",
            64 => "CY",
            65 => "S-1-16-0",
            66 => "LW",
            67 => "ME",
            68 => "HI",
            69 => "SI",
            70 => "S-1-5-33",
            71 => "OW",
            72 => "S-1-5-32-571",
            73 => "S-1-5-32-572",
            76 => "ER",
            78 => "CD",
            79 => "MP",
            80 | 81 => "S-1-2-1",
            82 => "S-1-5-65-1",
            83 => "S-1-15",
            84 => "AC",
            85..=94 => return Self::new(15, vec![3, kind - 84]),
            95 => "RA",
            96 => "ES",
            97 => "MS",
            98 => "UD",
            99 => "HA",
            101 => "AA",
            102 => "RM",
            103 => "S-1-18-1",
            104 => "S-1-18-2",
            105 => "S-1-5-113",
            106 => "S-1-5-114",
            111 => "S-1-5-32-581",
            112 => "S-1-5-32-582",
            115 => "S-1-18-4",
            116 => "S-1-18-5",
            117 => "S-1-18-6",
            118 => "S-1-18-3",
            119 => "S-1-5-32-583",
            120 => "HO",
            121 => "SH",
            _ => return Err(Error::Unsupported),
        };
        Self::from_sddl(text)
    }
}

const ACE_FLAGS: &[(&str, u8)] = &[
    ("OI", 1),
    ("CI", 2),
    ("NP", 4),
    ("IO", 8),
    ("ID", 16),
    ("SA", 64),
    ("FA", 128),
];
const RIGHTS: &[(&str, u32)] = &[
    ("GA", 0x10000000),
    ("GX", 0x20000000),
    ("GW", 0x40000000),
    ("GR", 0x80000000),
    ("SD", 0x10000),
    ("RC", 0x20000),
    ("WD", 0x40000),
    ("WO", 0x80000),
    ("CC", 1),
    ("DC", 2),
    ("LC", 4),
    ("SW", 8),
    ("RP", 16),
    ("WP", 32),
    ("DT", 64),
    ("LO", 128),
    ("CR", 256),
    ("FA", 0x1f01ff),
    ("FR", 0x120089),
    ("FW", 0x120116),
    ("FX", 0x1200a0),
    ("KA", 0xf003f),
    ("KR", 0x20019),
    ("KW", 0x20006),
    ("KE", 0x20019),
    ("KX", 0x20019),
    ("NW", 1),
    ("NR", 2),
    ("NX", 4),
];
fn mask(s: &str) -> Result<u32, Error> {
    if let Some(hex) = s.strip_prefix("0x") {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidSddl);
        }
        return u32::from_str_radix(hex, 16).map_err(|_| Error::InvalidSddl);
    }
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse().map_err(|_| Error::InvalidSddl);
    }
    let mut value = 0;
    for code in s.as_bytes().chunks(2) {
        value |= RIGHTS
            .iter()
            .find(|(r, _)| r.as_bytes() == code)
            .ok_or(Error::InvalidSddl)?
            .1;
    }
    Ok(value)
}
fn parse_guid(s: &str) -> Result<Option<[u8; 16]>, Error> {
    if s.is_empty() {
        return Ok(None);
    }
    let s = if let Some(s) = s.strip_prefix('{') {
        s.strip_suffix('}').ok_or(Error::InvalidSddl)?
    } else {
        s
    };
    if s.len() != 36 || !s.is_ascii() || [8, 13, 18, 23].iter().any(|&i| s.as_bytes()[i] != b'-') {
        return Err(Error::InvalidSddl);
    }
    let mut raw = [0; 16];
    let digits: Vec<_> = s.bytes().filter(|&b| b != b'-').collect();
    if digits.len() != 32 {
        return Err(Error::InvalidSddl);
    }
    for (i, pair) in digits.as_chunks::<2>().0.iter().enumerate() {
        raw[i] = u8::from_str_radix(
            std::str::from_utf8(pair).map_err(|_| Error::InvalidSddl)?,
            16,
        )
        .map_err(|_| Error::InvalidSddl)?;
    }
    raw[..4].reverse();
    raw[4..6].reverse();
    raw[6..8].reverse();
    Ok(Some(raw))
}
fn guid_text(guid: Option<[u8; 16]>) -> String {
    let Some(mut guid) = guid else {
        return String::new();
    };
    guid[..4].reverse();
    guid[4..6].reverse();
    guid[6..8].reverse();
    let mut text = String::new();
    for (i, byte) in guid.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        let _ = write!(text, "{byte:02x}");
    }
    text
}
fn parse_ace(text: &str, context: &SddlContext<'_>) -> Result<Ace, Error> {
    let fields: Vec<_> = text.split(';').collect();
    if fields.len() != 6 {
        return Err(Error::Unsupported);
    }
    let kind = match fields[0] {
        "A" => AceKind::Allow,
        "D" => AceKind::Deny,
        "AU" => AceKind::Audit,
        "OA" => AceKind::AllowObject,
        "OD" => AceKind::DenyObject,
        "OU" => AceKind::AuditObject,
        "ML" => AceKind::MandatoryLabel,
        _ => return Err(Error::Unsupported),
    };
    let mut flags = 0;
    for code in fields[1].as_bytes().chunks(2) {
        flags |= ACE_FLAGS
            .iter()
            .find(|(flag, _)| flag.as_bytes() == code)
            .ok_or(Error::InvalidSddl)?
            .1;
    }
    let object_type = parse_guid(fields[3])?;
    let inherited_object_type = parse_guid(fields[4])?;
    let kind =
        if kind == AceKind::AllowObject && object_type.is_none() && inherited_object_type.is_none()
        {
            AceKind::Allow
        } else {
            kind
        };
    let ace = Ace {
        kind,
        flags,
        mask: mask(fields[2])?,
        object_type,
        inherited_object_type,
        sid: Sid::from_sddl_with_context(fields[5], context)?,
    };
    ace.to_bytes()?;
    Ok(ace)
}
fn format_ace(ace: &Ace, context: &SddlContext<'_>) -> Result<String, Error> {
    ace.to_bytes()?;
    let kind = match ace.kind {
        AceKind::Allow => "A",
        AceKind::Deny => "D",
        AceKind::Audit => "AU",
        AceKind::AllowObject => "OA",
        AceKind::DenyObject => "OD",
        AceKind::AuditObject => "OU",
        AceKind::MandatoryLabel => "ML",
    };
    let flags = ACE_FLAGS
        .iter()
        .filter(|(_, flag)| ace.flags & flag != 0)
        .map(|(s, _)| *s)
        .collect::<String>();
    Ok(format!(
        "({kind};{flags};0x{:x};{};{};{})",
        ace.mask,
        guid_text(ace.object_type),
        guid_text(ace.inherited_object_type),
        ace.sid.to_sddl_with_context(context)?
    ))
}

fn acl_bits(sacl: bool) -> [u16; 4] {
    if sacl {
        [
            SE_SACL_PRESENT,
            SE_SACL_PROTECTED,
            SE_SACL_AUTO_INHERITED,
            SE_SACL_AUTO_INHERIT_REQ,
        ]
    } else {
        [
            SE_DACL_PRESENT,
            SE_DACL_PROTECTED,
            SE_DACL_AUTO_INHERITED,
            SE_DACL_AUTO_INHERIT_REQ,
        ]
    }
}
fn parse_acl(
    mut text: &str,
    sacl: bool,
    context: &SddlContext<'_>,
) -> Result<(Option<Acl>, u16), Error> {
    let bits = acl_bits(sacl);
    let mut control = bits[0];
    loop {
        let (prefix, bit) = [("P", bits[1]), ("AI", bits[2]), ("AR", bits[3])]
            .into_iter()
            .find(|(s, _)| text.starts_with(s))
            .unwrap_or(("", 0));
        if bit == 0 {
            break;
        }
        if control & bit != 0 {
            return Err(Error::InvalidSddl);
        }
        control |= bit;
        text = &text[prefix.len()..];
    }
    if text == "NO_ACCESS_CONTROL" {
        return Ok((None, control));
    }
    let mut acl = Acl::new(2)?;
    let mut total = 8;
    while !text.is_empty() {
        let rest = text.strip_prefix('(').ok_or(Error::InvalidSddl)?;
        let (entry, tail) = rest.split_once(')').ok_or(Error::InvalidSddl)?;
        if entry.contains('(') {
            return Err(Error::InvalidSddl);
        }
        let ace = parse_ace(entry, context)?;
        if ace.kind.is_object() {
            acl.revision = 4;
        }
        total += ace.to_bytes()?.len();
        if total > usize::from(u16::MAX) {
            return Err(Error::Overflow);
        }
        acl.aces.push(ace);
        text = tail;
    }
    Ok((Some(acl), control))
}
fn format_acl(
    acl: Option<&Acl>,
    control: u16,
    sacl: bool,
    context: &SddlContext<'_>,
) -> Result<String, Error> {
    let bits = acl_bits(sacl);
    let mut result = String::new();
    for (flag, bit) in [("P", bits[1]), ("AI", bits[2]), ("AR", bits[3])] {
        if control & bit != 0 {
            result.push_str(flag);
        }
    }
    if let Some(acl) = acl {
        acl.to_bytes()?;
        for ace in &acl.aces {
            result.push_str(&format_ace(ace, context)?);
        }
    } else {
        result.push_str("NO_ACCESS_CONTROL");
    }
    Ok(result)
}
impl SecurityDescriptor {
    /// Parse an SDDL descriptor using context-independent SID aliases.
    pub fn from_sddl(text: &str) -> Result<Self, Error> {
        Self::from_sddl_with_context(text, &SddlContext::default())
    }
    /// Parse an SDDL descriptor using explicit guest SID prefixes.
    pub fn from_sddl_with_context(text: &str, context: &SddlContext<'_>) -> Result<Self, Error> {
        context.validate()?;
        if !text.is_ascii() || text.len() > 262144 {
            return Err(Error::InvalidSddl);
        }
        let mut desc = Self {
            control: SE_SELF_RELATIVE,
            ..Default::default()
        };
        let mut seen = 0u8;
        let mut remaining = text;
        while !remaining.is_empty() {
            let section = remaining.as_bytes()[0];
            if remaining.as_bytes().get(1) != Some(&b':') {
                return Err(Error::InvalidSddl);
            }
            let bit = match section {
                b'O' => 1,
                b'G' => 2,
                b'D' => 4,
                b'S' => 8,
                _ => return Err(Error::InvalidSddl),
            };
            if seen & bit != 0 {
                return Err(Error::InvalidSddl);
            }
            seen |= bit;
            let tail = &remaining[2..];
            let mut depth = 0;
            let mut end = tail.len();
            for (i, c) in tail.bytes().enumerate() {
                if depth == 0
                    && matches!(c, b'O' | b'G' | b'D' | b'S')
                    && tail.as_bytes().get(i + 1) == Some(&b':')
                {
                    end = i;
                    break;
                }
                match c {
                    b'(' if depth == 0 => depth = 1,
                    b')' if depth == 1 => depth = 0,
                    b'(' | b')' => return Err(Error::InvalidSddl),
                    _ => {}
                }
            }
            if depth != 0 {
                return Err(Error::InvalidSddl);
            }
            let content = &tail[..end];
            match section {
                b'O' => desc.owner = Some(Sid::from_sddl_with_context(content, context)?),
                b'G' => desc.group = Some(Sid::from_sddl_with_context(content, context)?),
                b'D' | b'S' => {
                    let (acl, control) = parse_acl(content, section == b'S', context)?;
                    desc.control |= control;
                    if section == b'D' {
                        desc.dacl = acl;
                    } else {
                        desc.sacl = acl;
                    }
                }
                _ => return Err(Error::InvalidSddl),
            }
            remaining = &tail[end..];
        }
        Ok(desc)
    }
    /// Format a logical descriptor as SDDL with exact numeric masks.
    pub fn to_sddl(&self) -> Result<String, Error> {
        self.to_sddl_with_context(&SddlContext::default())
    }
    /// Format an SDDL descriptor with aliases resolved against explicit guest SID prefixes.
    pub fn to_sddl_with_context(&self, context: &SddlContext<'_>) -> Result<String, Error> {
        context.validate()?;
        self.to_bytes()?;
        let mut result = String::new();
        if let Some(owner) = &self.owner {
            result.push_str("O:");
            result.push_str(&owner.to_sddl_with_context(context)?);
        }
        if let Some(group) = &self.group {
            result.push_str("G:");
            result.push_str(&group.to_sddl_with_context(context)?);
        }
        if self.control & SE_DACL_PRESENT != 0 {
            result.push_str("D:");
            result.push_str(&format_acl(
                self.dacl.as_ref(),
                self.control,
                false,
                context,
            )?);
        }
        if self.control & SE_SACL_PRESENT != 0 {
            result.push_str("S:");
            result.push_str(&format_acl(
                self.sacl.as_ref(),
                self.control,
                true,
                context,
            )?);
        }
        Ok(result)
    }
}
impl std::str::FromStr for SecurityDescriptor {
    type Err = Error;
    fn from_str(text: &str) -> Result<Self, Error> {
        Self::from_sddl(text)
    }
}
