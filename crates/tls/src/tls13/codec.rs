// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded decoding and encoding of TLS handshake structures.
use crate::{Error, Result};

pub(super) const CLIENT_HELLO: u8 = 1;
pub(super) const SERVER_HELLO: u8 = 2;
pub(super) const NEW_SESSION_TICKET: u8 = 4;
pub(super) const ENCRYPTED_EXTENSIONS: u8 = 8;
pub(super) const CERTIFICATE: u8 = 11;
pub(super) const CERTIFICATE_REQUEST: u8 = 13;
pub(super) const CERTIFICATE_VERIFY: u8 = 15;
pub(super) const FINISHED: u8 = 20;
pub(super) const KEY_UPDATE: u8 = 24;
pub(super) const MESSAGE_HASH: u8 = 254;

pub(super) const EXT_SERVER_NAME: u16 = 0;
pub(super) const EXT_SUPPORTED_GROUPS: u16 = 10;
pub(super) const EXT_EC_POINT_FORMATS: u16 = 11;
pub(super) const EXT_SIGNATURE_ALGORITHMS: u16 = 13;
pub(super) const EXT_ALPN: u16 = 16;
pub(super) const EXT_PADDING: u16 = 21;
pub(super) const EXT_PRE_SHARED_KEY: u16 = 41;
pub(super) const EXT_EARLY_DATA: u16 = 42;
pub(super) const EXT_SUPPORTED_VERSIONS: u16 = 43;
pub(super) const EXT_COOKIE: u16 = 44;
pub(super) const EXT_PSK_KEY_EXCHANGE_MODES: u16 = 45;
pub(super) const EXT_KEY_SHARE: u16 = 51;

/// The `random` that marks a ServerHello as a HelloRetryRequest.
pub(super) const RETRY_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
    0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

/// The last eight octets a TLS 1.3 server writes into `random` when it
/// negotiates TLS 1.2 (RFC 8446 section 4.1.3).
pub(crate) const DOWNGRADE_TLS12: [u8; 8] = *b"DOWNGRD\x01";
/// The same sentinel for TLS 1.1 and below.
pub(super) const DOWNGRADE_TLS11: [u8; 8] = *b"DOWNGRD\x00";

#[derive(Clone, Copy)]
pub(super) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(count).ok_or(Error::InvalidRecord)?;
        self.0 = tail;
        Ok(head)
    }

    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    pub fn u24(&mut self) -> Result<usize> {
        let bytes = self.take(3)?;
        Ok((usize::from(bytes[0]) << 16) | (usize::from(bytes[1]) << 8) | usize::from(bytes[2]))
    }

    pub fn u32(&mut self) -> Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn vec8(&mut self) -> Result<&'a [u8]> {
        let length = usize::from(self.byte()?);
        self.take(length)
    }

    pub fn vec16(&mut self) -> Result<&'a [u8]> {
        let length = usize::from(self.u16()?);
        self.take(length)
    }

    pub fn vec24(&mut self) -> Result<&'a [u8]> {
        let length = self.u24()?;
        self.take(length)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn end(&self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidRecord)
        }
    }
}

pub(super) fn put8(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    out.push(u8::try_from(bytes.len()).map_err(|_| Error::Limit)?);
    out.extend_from_slice(bytes);
    Ok(())
}

pub(super) fn put16(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    out.extend_from_slice(
        &u16::try_from(bytes.len())
            .map_err(|_| Error::Limit)?
            .to_be_bytes(),
    );
    out.extend_from_slice(bytes);
    Ok(())
}

pub(super) fn put24(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    let length = u32::try_from(bytes.len()).map_err(|_| Error::Limit)?;
    if length >= 1 << 24 {
        return Err(Error::Limit);
    }
    out.extend_from_slice(&length.to_be_bytes()[1..]);
    out.extend_from_slice(bytes);
    Ok(())
}

pub(super) fn extension(out: &mut Vec<u8>, kind: u16, bytes: &[u8]) -> Result<()> {
    out.extend_from_slice(&kind.to_be_bytes());
    put16(out, bytes)
}

/// A handshake message: type, 24-bit length, body.
pub(super) fn message(kind: u8, body: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![kind];
    put24(&mut out, body)?;
    Ok(out)
}

/// A list of unique extensions. Unknown types are kept so the caller can decide.
pub(super) fn extensions(bytes: &[u8]) -> Result<Vec<(u16, &[u8])>> {
    let mut reader = Reader(bytes);
    let mut found: Vec<(u16, &[u8])> = Vec::new();
    while !reader.is_empty() {
        let kind = reader.u16()?;
        let data = reader.vec16()?;
        if found.iter().any(|(seen, _)| *seen == kind) {
            return Err(Error::IllegalParameter);
        }
        if found.len() >= 64 {
            return Err(Error::Limit);
        }
        found.push((kind, data));
    }
    Ok(found)
}

pub(super) fn find<'a>(extensions: &[(u16, &'a [u8])], kind: u16) -> Option<&'a [u8]> {
    extensions
        .iter()
        .find(|(seen, _)| *seen == kind)
        .map(|(_, data)| *data)
}

/// A non-empty list of 16-bit values filling `bytes` after a 16-bit length.
pub(super) fn u16_list(bytes: &[u8]) -> Result<Vec<u16>> {
    let mut outer = Reader(bytes);
    let values = outer.vec16()?;
    outer.end()?;
    words(values)
}

pub(super) fn words(values: &[u8]) -> Result<Vec<u16>> {
    let (pairs, rest) = values.as_chunks::<2>();
    if pairs.is_empty() || !rest.is_empty() {
        return Err(Error::InvalidRecord);
    }
    Ok(pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect())
}

/// RFC 7301 `ProtocolNameList`.
pub(super) fn protocol_names(bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut outer = Reader(bytes);
    let mut list = Reader(outer.vec16()?);
    outer.end()?;
    let mut names = Vec::new();
    while !list.is_empty() {
        let name = list.vec8()?;
        if name.is_empty() {
            return Err(Error::InvalidRecord);
        }
        if names.len() >= 32 {
            return Err(Error::Limit);
        }
        names.push(name.to_vec());
    }
    if names.is_empty() {
        return Err(Error::InvalidRecord);
    }
    Ok(names)
}

pub(super) fn encode_protocol_names(names: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut list = Vec::new();
    for name in names {
        if name.is_empty() {
            return Err(Error::InvalidInput);
        }
        put8(&mut list, name)?;
    }
    let mut out = Vec::new();
    put16(&mut out, &list)?;
    Ok(out)
}

pub(super) fn valid_dns_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}
