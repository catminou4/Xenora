// SPDX-License-Identifier: GPL-3.0-or-later
//! Definite-length, canonical DER decoding with bounded nesting.
use crate::{Error, Result};

pub const MAX_DER_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DEPTH: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub value: &'a [u8],
    pub encoded: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct Reader<'a> {
    remaining: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { remaining: bytes }
    }

    pub fn read(&mut self) -> Result<Tlv<'a>> {
        let bytes = self.remaining;
        if bytes.len() > MAX_DER_BYTES {
            return Err(Error::Limit);
        }
        let tag = *bytes.first().ok_or(Error::InvalidDer)?;
        if tag & 0x1f == 0x1f || tag == 0 {
            return Err(Error::InvalidDer);
        }
        let length = *bytes.get(1).ok_or(Error::InvalidDer)?;
        let (header, size) = if length < 128 {
            (2usize, usize::from(length))
        } else {
            let count = usize::from(length & 127);
            if count == 0 || count > 4 {
                return Err(Error::InvalidDer);
            }
            let digits = bytes.get(2..2 + count).ok_or(Error::InvalidDer)?;
            if digits[0] == 0 {
                return Err(Error::InvalidDer);
            }
            let mut size = 0usize;
            for digit in digits {
                size = size
                    .checked_mul(256)
                    .and_then(|n| n.checked_add(usize::from(*digit)))
                    .ok_or(Error::Limit)?;
            }
            if size < 128 {
                return Err(Error::InvalidDer);
            }
            (2 + count, size)
        };
        let end = header.checked_add(size).ok_or(Error::Limit)?;
        let encoded = bytes.get(..end).ok_or(Error::InvalidDer)?;
        let value = &encoded[header..];
        check_primitive(tag, value)?;
        self.remaining = &bytes[end..];
        Ok(Tlv {
            tag,
            value,
            encoded,
        })
    }

    pub fn expect(&mut self, tag: u8) -> Result<Tlv<'a>> {
        let tlv = self.read()?;
        if tlv.tag != tag {
            return Err(Error::InvalidDer);
        }
        Ok(tlv)
    }

    pub fn finish(self) -> Result<()> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidDer)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.remaining.is_empty()
    }
}

fn check_primitive(tag: u8, value: &[u8]) -> Result<()> {
    if tag & 0xc0 != 0 {
        return Ok(());
    }
    // DER universal constructed forms used by these protocols.
    let kind = tag & 31;
    let constructed = tag & 32 != 0;
    if constructed != matches!(kind, 16 | 17) || kind == 0 {
        return Err(Error::InvalidDer);
    }
    match kind {
        1 if !matches!(value, [0] | [255]) => return Err(Error::InvalidDer),
        2 | 10 => {
            let first = *value.first().ok_or(Error::InvalidDer)?;
            if value.get(1).is_some_and(|second| {
                (first == 0 && second & 128 == 0) || (first == 255 && second & 128 != 0)
            }) {
                return Err(Error::InvalidDer);
            }
        }
        3 => {
            let (unused, data) = value.split_first().ok_or(Error::InvalidDer)?;
            if *unused > 7
                || (data.is_empty() && *unused != 0)
                || data
                    .last()
                    .is_some_and(|byte| byte & ((1u8 << unused) - 1) != 0)
            {
                return Err(Error::InvalidDer);
            }
        }
        5 if !value.is_empty() => return Err(Error::InvalidDer),
        6 => {
            if value.is_empty() || value.last().is_some_and(|byte| byte & 128 != 0) {
                return Err(Error::InvalidDer);
            }
            let mut start = true;
            for &byte in value {
                if start && byte == 128 {
                    return Err(Error::InvalidDer);
                }
                start = byte & 128 == 0;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validate one complete DER object and every nested constructed element.
pub fn validate(bytes: &[u8]) -> Result<()> {
    let mut reader = Reader::new(bytes);
    let root = reader.read()?;
    reader.finish()?;
    validate_children(root, 0)
}

fn validate_children(tlv: Tlv<'_>, depth: usize) -> Result<()> {
    if tlv.tag & 32 == 0 {
        return Ok(());
    }
    if depth >= MAX_DEPTH {
        return Err(Error::Limit);
    }
    let mut reader = Reader::new(tlv.value);
    let mut previous: Option<&[u8]> = None;
    while !reader.is_empty() {
        let child = reader.read()?;
        if tlv.tag == 0x31 {
            if previous.is_some_and(|before| before > child.encoded) {
                return Err(Error::InvalidDer);
            }
            previous = Some(child.encoded);
        }
        validate_children(child, depth + 1)?;
    }
    Ok(())
}

/// Return the magnitude of a canonical nonnegative INTEGER.
pub fn unsigned_integer(value: &[u8]) -> Result<&[u8]> {
    check_primitive(2, value)?;
    if value[0] & 128 != 0 {
        return Err(Error::InvalidDer);
    }
    Ok(if value.len() > 1 && value[0] == 0 {
        &value[1..]
    } else {
        value
    })
}

pub fn integer_u64(value: &[u8]) -> Result<u64> {
    let value = unsigned_integer(value)?;
    if value.len() > 8 {
        return Err(Error::Limit);
    }
    Ok(value
        .iter()
        .fold(0u64, |n, &digit| n * 256 + u64::from(digit)))
}
