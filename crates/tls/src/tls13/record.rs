// SPDX-License-Identifier: GPL-3.0-or-later
//! The TLS 1.3 record protection of RFC 8446 section 5.
use super::schedule::hkdf_expand_label;
use super::{MAX_INNER, MAX_PLAINTEXT, Suite};
use crate::{Error, Result};
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes128Gcm, Aes256Gcm, KeyInit, Nonce};
use xenora_cng::chacha;

pub(super) const CHANGE_CIPHER_SPEC: u8 = 20;
pub(super) const ALERT: u8 = 21;
pub(super) const HANDSHAKE: u8 = 22;
pub(super) const APPLICATION: u8 = 23;
pub(super) const HEADER: usize = 5;
const TAG: usize = 16;

/// AEAD records protected under one traffic secret before the sender must have
/// sent a KeyUpdate. RFC 8446 section 5.5 gives about 2^24.5 full-size AES-GCM
/// records; the same bound is applied to every suite.
pub(super) const RECORD_LIMIT: u64 = 1 << 24;

/// One direction's traffic secret and the keys derived from it.
#[derive(Clone)]
pub(super) struct Protection {
    suite: Suite,
    secret: Vec<u8>,
    key: Vec<u8>,
    iv: [u8; 12],
    sequence: u64,
}

impl Protection {
    pub fn new(suite: Suite, secret: Vec<u8>) -> Result<Self> {
        let hash = suite.hash();
        let key = hkdf_expand_label(hash, &secret, "key", &[], suite.key_len())?;
        let iv = hkdf_expand_label(hash, &secret, "iv", &[], 12)?
            .try_into()
            .map_err(|_| Error::InvalidKey)?;
        Ok(Self {
            suite,
            secret,
            key,
            iv,
            sequence: 0,
        })
    }

    #[cfg(test)]
    pub fn key_and_iv(&self) -> (&[u8], &[u8]) {
        (&self.key, &self.iv)
    }

    /// Records processed under these keys.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// The keys of `application_traffic_secret_N+1` (RFC 8446 section 7.2).
    pub fn next(&self) -> Result<Self> {
        let hash = self.suite.hash();
        let secret = hkdf_expand_label(
            hash,
            &self.secret,
            "traffic upd",
            &[],
            hash.digest(&[]).len(),
        )?;
        Self::new(self.suite, secret)
    }

    fn nonce(&self) -> [u8; 12] {
        let mut nonce = self.iv;
        for (byte, sequence) in nonce[4..].iter_mut().zip(self.sequence.to_be_bytes()) {
            *byte ^= sequence;
        }
        nonce
    }

    fn aead(&self, seal: bool, aad: &[u8], input: &[u8]) -> Result<Vec<u8>> {
        let nonce = self.nonce();
        let payload = Payload { msg: input, aad };
        let result = match self.suite {
            Suite::Aes128GcmSha256 => {
                let cipher = Aes128Gcm::new_from_slice(&self.key).map_err(|_| Error::InvalidKey)?;
                if seal {
                    cipher.encrypt(Nonce::from_slice(&nonce), payload)
                } else {
                    cipher.decrypt(Nonce::from_slice(&nonce), payload)
                }
            }
            Suite::Aes256GcmSha384 => {
                let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| Error::InvalidKey)?;
                if seal {
                    cipher.encrypt(Nonce::from_slice(&nonce), payload)
                } else {
                    cipher.decrypt(Nonce::from_slice(&nonce), payload)
                }
            }
            Suite::Chacha20Poly1305Sha256 => {
                let result = if seal {
                    chacha::seal(&self.key, &nonce, aad, input)
                } else {
                    chacha::open(&self.key, &nonce, aad, input)
                };
                return result.map_err(|_| Error::BadDigest);
            }
        };
        result.map_err(|_| Error::BadDigest)
    }

    /// Build one `TLSCiphertext`: content, its real type, `padding` zero
    /// octets, then the AEAD tag, behind an opaque `application_data` header.
    pub fn seal(&mut self, kind: u8, content: &[u8], padding: usize) -> Result<Vec<u8>> {
        let inner = content
            .len()
            .checked_add(1)
            .and_then(|length| length.checked_add(padding))
            .ok_or(Error::Limit)?;
        if content.len() > MAX_PLAINTEXT || inner > MAX_INNER {
            return Err(Error::Limit);
        }
        if self.sequence > RECORD_LIMIT {
            return Err(Error::Limit);
        }
        let mut plain = Vec::with_capacity(inner);
        plain.extend_from_slice(content);
        plain.push(kind);
        plain.resize(inner, 0);
        let mut record = vec![APPLICATION, 3, 3];
        record.extend_from_slice(&((inner + TAG) as u16).to_be_bytes());
        let sealed = self.aead(true, &record, &plain)?;
        record.extend_from_slice(&sealed);
        self.sequence += 1;
        Ok(record)
    }

    /// Open one `TLSCiphertext` and return its inner content type and content.
    pub fn open(&mut self, header: &[u8], body: &[u8]) -> Result<(u8, Vec<u8>)> {
        if header.first() != Some(&APPLICATION) || body.len() <= TAG {
            return Err(Error::InvalidRecord);
        }
        if body.len() > MAX_INNER + TAG || self.sequence == u64::MAX {
            return Err(Error::Limit);
        }
        let mut plain = self.aead(false, header, body)?;
        self.sequence += 1;
        while let Some(byte) = plain.pop() {
            if byte != 0 {
                if plain.len() > MAX_PLAINTEXT {
                    return Err(Error::Limit);
                }
                return Ok((byte, plain));
            }
        }
        // A record made only of padding has no content type.
        Err(Error::InvalidState)
    }
}

/// Split the next record off `input`: its header, body and total length.
pub(crate) fn split(input: &[u8]) -> Result<(&[u8], &[u8], usize)> {
    let header = input.get(..HEADER).ok_or(Error::IncompleteMessage)?;
    if !(CHANGE_CIPHER_SPEC..=APPLICATION).contains(&header[0]) || header[1] != 3 {
        return Err(Error::InvalidRecord);
    }
    let length = usize::from(u16::from_be_bytes([header[3], header[4]]));
    if length > MAX_PLAINTEXT + 256 {
        return Err(Error::Limit);
    }
    let total = HEADER + length;
    let body = input.get(HEADER..total).ok_or(Error::IncompleteMessage)?;
    Ok((header, body, total))
}

/// Unprotected records, used before handshake keys exist.
pub(super) fn plaintext(kind: u8, version: u8, content: &[u8], out: &mut Vec<u8>) {
    for chunk in content.chunks(MAX_PLAINTEXT) {
        out.extend_from_slice(&[kind, 3, version]);
        out.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
        out.extend_from_slice(chunk);
    }
}
