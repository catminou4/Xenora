// SPDX-License-Identifier: GPL-3.0-or-later

//! DCE UUIDs and string bindings. UUID bytes use the Win64 GUID layout.

use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Uuid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingError {
    InvalidUuid,
    InvalidBinding,
    UnsupportedProtocol,
}

impl Uuid {
    pub const NIL: Self = Self {
        data1: 0,
        data2: 0,
        data3: 0,
        data4: [0; 8],
    };

    pub fn from_guest_bytes(bytes: [u8; 16]) -> Self {
        Self {
            data1: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            data2: u16::from_le_bytes([bytes[4], bytes[5]]),
            data3: u16::from_le_bytes([bytes[6], bytes[7]]),
            data4: bytes[8..].try_into().expect("eight bytes"),
        }
    }

    pub fn guest_bytes(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&self.data1.to_le_bytes());
        bytes[4..6].copy_from_slice(&self.data2.to_le_bytes());
        bytes[6..8].copy_from_slice(&self.data3.to_le_bytes());
        bytes[8..].copy_from_slice(&self.data4);
        bytes
    }

    pub fn v4(entropy: [u8; 16]) -> Self {
        let mut uuid = Self::from_guest_bytes(entropy);
        uuid.data3 = uuid.data3 & 0x0fff | 0x4000;
        uuid.data4[0] = uuid.data4[0] & 0x3f | 0x80;
        uuid
    }

    /// Synthetic monotonic version-1 identifiers, with a local multicast node.
    pub fn sequential(sequence: u64) -> Self {
        Self {
            data1: sequence as u32,
            data2: (sequence >> 32) as u16,
            data3: ((sequence >> 48) as u16 & 0x0fff) | 0x1000,
            data4: [0x80, 0, 1, 0, 0, 0, 0, 0],
        }
    }

    pub fn is_nil(self) -> bool {
        self == Self::NIL
    }

    /// Deterministic 16-bit checksum over the canonical network-order UUID.
    pub fn dce_hash(self) -> u16 {
        let mut bytes = self.guest_bytes();
        bytes[..4].reverse();
        bytes[4..6].reverse();
        bytes[6..8].reverse();
        let mut c0 = 0u32;
        let mut c1 = 0u32;
        for byte in bytes {
            c0 = (c0 + u32::from(byte)) % 255;
            c1 = (c1 + c0) % 255;
        }
        let x = (255 + c0 - c1) % 255;
        let y = (510 - c0 - x) % 255;
        ((x << 8) | y) as u16
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-",
            self.data1, self.data2, self.data3, self.data4[0], self.data4[1]
        )?;
        for byte in &self.data4[2..] {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl FromStr for Uuid {
    type Err = BindingError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() != 36
            || !s.is_ascii()
            || s.bytes().enumerate().any(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c != b'-'
                } else {
                    !c.is_ascii_hexdigit()
                }
            })
        {
            return Err(BindingError::InvalidUuid);
        }
        let field = |start, end| {
            u32::from_str_radix(&s[start..end], 16).map_err(|_| BindingError::InvalidUuid)
        };
        let mut data4 = [0; 8];
        for (i, start) in [19, 21, 24, 26, 28, 30, 32, 34].into_iter().enumerate() {
            data4[i] = field(start, start + 2)? as u8;
        }
        Ok(Self {
            data1: field(0, 8)?,
            data2: field(9, 13)? as u16,
            data3: field(14, 18)? as u16,
            data4,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct StringBinding {
    pub object: Option<Uuid>,
    pub protseq: String,
    pub network_address: String,
    pub endpoint: Option<String>,
    pub options: Vec<(String, String)>,
}

pub fn escape(s: &str) -> String {
    let mut result = String::new();
    for c in s.chars() {
        if matches!(c, '\\' | '[' | ']' | ',' | ':' | '@' | '=') {
            result.push('\\');
        }
        result.push(c);
    }
    result
}

fn split(s: &str, delimiter: char) -> Result<Vec<&str>, BindingError> {
    let mut result = Vec::new();
    let mut escaped = false;
    let mut start = 0;
    for (index, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
        } else if c == delimiter {
            result.push(&s[start..index]);
            start = index + c.len_utf8();
        }
    }
    if escaped {
        return Err(BindingError::InvalidBinding);
    }
    result.push(&s[start..]);
    Ok(result)
}

fn unescape(s: &str) -> Result<String, BindingError> {
    let mut result = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let escaped = chars.next().ok_or(BindingError::InvalidBinding)?;
            if !matches!(escaped, '\\' | '[' | ']' | ',' | ':' | '@' | '=') {
                return Err(BindingError::InvalidBinding);
            }
            result.push(escaped);
        } else if c.is_control() {
            return Err(BindingError::InvalidBinding);
        } else {
            result.push(c);
        }
    }
    Ok(result)
}

impl FromStr for StringBinding {
    type Err = BindingError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let segments = split(s, ':')?;
        if segments.len() < 2 {
            return Err(BindingError::InvalidBinding);
        }
        let prefix = split(segments[0], '@')?;
        let (object, protseq) = match prefix.as_slice() {
            [protseq] => (None, *protseq),
            [uuid, protseq] => (Some(uuid.parse()?), *protseq),
            _ => return Err(BindingError::InvalidBinding),
        };
        let protseq = protseq.to_ascii_lowercase();
        if !matches!(protseq.as_str(), "ncalrpc" | "ncacn_ip_tcp") {
            return Err(BindingError::UnsupportedProtocol);
        }
        // Subsequent literal colons can occur in IPv6 addresses and option
        // values. Display always normalizes them to escaped delimiters.
        let suffix_text = &s[segments[0].len() + 1..];
        let suffix = split(suffix_text, '[')?;
        let (address, endpoint, options) = match suffix.as_slice() {
            [address] => (*address, None, Vec::new()),
            [address, bracket] => {
                let end = split(bracket, ']')?;
                if end.len() != 2 || !end[1].is_empty() {
                    return Err(BindingError::InvalidBinding);
                }
                let entries = split(end[0], ',')?;
                let mut options = Vec::new();
                let mut endpoint = None;
                for (index, entry) in entries.into_iter().enumerate() {
                    let fields = split(entry, '=')?;
                    match fields.as_slice() {
                        [value] if index == 0 => {
                            let value = unescape(value)?;
                            if !value.is_empty() {
                                endpoint = Some(value);
                            }
                        }
                        ["endpoint", value] if index == 0 && !value.is_empty() => {
                            endpoint = Some(unescape(value)?);
                        }
                        [key, value] if !key.is_empty() && !value.is_empty() => {
                            let key = unescape(key)?;
                            let value = unescape(value)?;
                            if key.chars().any(char::is_whitespace) {
                                return Err(BindingError::InvalidBinding);
                            }
                            if options.iter().any(|(existing, _)| existing == &key) {
                                return Err(BindingError::InvalidBinding);
                            }
                            options.push((key, value));
                        }
                        _ => return Err(BindingError::InvalidBinding),
                    }
                }
                (*address, endpoint, options)
            }
            _ => return Err(BindingError::InvalidBinding),
        };
        if split(address, ']')?.len() != 1 {
            return Err(BindingError::InvalidBinding);
        }
        let network_address = unescape(address)?;
        if (protseq == "ncalrpc" && segments.len() > 2 && suffix.len() == 1)
            || network_address.chars().any(char::is_whitespace)
            || endpoint
                .as_deref()
                .is_some_and(|value| value.chars().any(char::is_whitespace))
            || endpoint.as_deref().is_some_and(|value| {
                protseq == "ncacn_ip_tcp"
                    && (!value.bytes().all(|c| c.is_ascii_digit()) || value.parse::<u16>().is_err())
            })
        {
            return Err(BindingError::InvalidBinding);
        }
        Ok(Self {
            object,
            protseq,
            network_address,
            endpoint,
            options,
        })
    }
}

impl fmt::Display for StringBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(object) = self.object {
            write!(f, "{object}@")?;
        }
        write!(f, "{}:{}", self.protseq, escape(&self.network_address))?;
        if self.endpoint.is_some() || !self.options.is_empty() {
            write!(f, "[")?;
            if let Some(endpoint) = &self.endpoint {
                write!(f, "{}", escape(endpoint))?;
            }
            for (key, value) in &self.options {
                write!(f, ",{}={}", escape(key), escape(value))?;
            }
            write!(f, "]")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_fields_and_canonical_spelling() {
        let uuid: Uuid = "8A885D04-1CEB-11C9-9FE8-08002B104860".parse().unwrap();
        assert_eq!(
            uuid.guest_bytes(),
            [
                4, 93, 136, 138, 235, 28, 201, 17, 159, 232, 8, 0, 43, 16, 72, 96
            ]
        );
        assert_eq!(uuid.to_string(), "8a885d04-1ceb-11c9-9fe8-08002b104860");
        assert_eq!(Uuid::from_guest_bytes(uuid.guest_bytes()), uuid);
        assert_eq!(Uuid::v4([0xff; 16]).data3, 0x4fff);
        assert_ne!(Uuid::sequential(1), Uuid::sequential(2));
        assert!(
            "8a885d04-1ceb-11c9-9fe8-08002b10486g"
                .parse::<Uuid>()
                .is_err()
        );
    }

    #[test]
    fn binding_round_trip() {
        let binding: StringBinding = r"NCALRPC:[foo\,bar,k=v\:w]".parse().unwrap();
        assert_eq!(binding.endpoint.as_deref(), Some("foo,bar"));
        assert_eq!(binding.to_string(), r"ncalrpc:[foo\,bar,k=v\:w]");
        assert_eq!(
            binding.to_string().parse::<StringBinding>().unwrap(),
            binding
        );
        assert_eq!(
            "ncacn_ip_tcp:2001:db8::1[endpoint=135]"
                .parse::<StringBinding>()
                .unwrap()
                .endpoint
                .as_deref(),
            Some("135")
        );
        assert!("ncacn_ip_tcp:host[65536]".parse::<StringBinding>().is_err());
        for invalid in [
            "ncalrpc:[foo",
            "ncalrpc:[foo]x",
            "ncalrpc:[foo,k=v,k=w]",
            "ncalrpc:[foo,,]",
        ] {
            assert!(invalid.parse::<StringBinding>().is_err());
        }
    }
}
